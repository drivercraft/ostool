//! Job inspection and interactive QEMU attachments. The local-only launch
//! capability accepts local paths. Lab deployments never run client arguments.
use crate::{AppState, api::error::ApiError};
use anyhow::{Context, ensure};
use axum::{
    Json, Router,
    extract::{
        Path, Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::IntoResponse,
    routing::get,
};
use ostool_core::{
    job::{Job, Phase, Snapshot},
    qemu::{ManagedQemu, QemuSpec},
};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Started { id: String },
    Flushed,
    Notice { message: String },
    Exit { code: Option<i32> },
    Failed { message: String },
}

use crate::api::router::BoardHost;
pub(crate) fn routes<T: BoardHost>() -> Router<T> {
    Router::new()
        .route("/api/v1/jobs", get(list::<T>))
        .route("/api/v1/jobs/{id}", get(status::<T>).delete(cancel::<T>))
        .route("/api/v1/jobs/{id}/log", get(log::<T>))
}
async fn find<T: BoardHost>(state: &T, actor: Option<T::Actor>, id: &str) -> Result<Job, ApiError> {
    let missing = || ApiError::not_found("job not found");
    let job = state.jobs.get(id).ok_or_else(missing)?;
    if state
        .visible_jobs(actor, vec![job.snapshot()])
        .await?
        .is_empty()
    {
        return Err(missing());
    }
    Ok(job)
}

async fn list<T: BoardHost>(
    State(state): State<T>,
    actor: Option<axum::Extension<T::Actor>>,
) -> Result<Json<Vec<Snapshot>>, ApiError> {
    Ok(Json(
        state
            .visible_jobs(actor.map(|v| v.0), state.jobs.snapshots())
            .await?,
    ))
}
async fn status<T: BoardHost>(
    State(state): State<T>,
    Path(id): Path<String>,
    actor: Option<axum::Extension<T::Actor>>,
) -> Result<Json<Snapshot>, ApiError> {
    Ok(Json(
        find(&state, actor.map(|v| v.0), &id).await?.snapshot(),
    ))
}

#[derive(Deserialize)]
struct LogQuery {
    #[serde(default)]
    offset: u64,
}

async fn log<T: BoardHost>(
    State(state): State<T>,
    Path(id): Path<String>,
    Query(query): Query<LogQuery>,
    actor: Option<axum::Extension<T::Actor>>,
) -> Result<impl IntoResponse, ApiError> {
    let job = find(&state, actor.map(|v| v.0), &id).await?;
    let (start, bytes) = job.read_from(query.offset);
    Ok(([("x-log-offset", start.to_string())], bytes))
}

async fn cancel<T: BoardHost>(
    State(state): State<T>,
    Path(id): Path<String>,
    actor: Option<axum::Extension<T::Actor>>,
) -> Result<Json<Snapshot>, ApiError> {
    let job = find(&state, actor.map(|v| v.0), &id).await?;
    job.cancel();
    Ok(Json(job.snapshot()))
}

pub(crate) async fn attach(
    Path(kind): Path<String>,
    State(state): State<AppState>,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, ApiError> {
    if !state.policy.is_local() || !matches!(kind.as_str(), "axloader" | "qemu") {
        return Err(ApiError::bad_request("unsupported local job"));
    }
    Ok(ws
        .max_message_size(1024 * 1024)
        .on_upgrade(move |mut socket| async move {
            let result = if kind == "axloader" {
                crate::axloader::run(&state, &mut socket).await
            } else {
                run(&state, &mut socket).await
            };
            let event = match result {
                Ok(code) => Event::Exit { code },
                Err(e) => Event::Failed {
                    message: format!("{e:#}"),
                },
            };
            let _ = send(&mut socket, event).await;
        }))
}

pub(crate) async fn send(socket: &mut WebSocket, event: Event) -> anyhow::Result<()> {
    timeout(
        Duration::from_secs(5),
        socket.send(Message::Text(serde_json::to_string(&event)?.into())),
    )
    .await??;
    Ok(())
}

async fn run(state: &AppState, socket: &mut WebSocket) -> anyhow::Result<Option<i32>> {
    let Message::Text(request) = timeout(Duration::from_secs(5), socket.recv())
        .await?
        .context("attachment closed")??
    else {
        anyhow::bail!("expected QEMU request")
    };
    let spec: QemuSpec = serde_json::from_str(&request)?;
    let checks = Checks::new(&spec.shell_check_steps, &spec.fail_regex, "QEMU")?;
    let session = uuid::Uuid::new_v4().to_string();
    let resources = spec.resources(&session)?;
    let (_, mut lease) = state
        .scheduler
        .acquire(session.clone(), vec![resources], None)
        .await?;
    let job = state.jobs.submit(session, "qemu")?;
    let mut qemu = start_qemu(&job, || spec.spawn())?;
    lease.activate();
    let result = async {
        send(
            socket,
            Event::Started {
                id: job.snapshot().id,
            },
        )
        .await?;
        let run = pump(socket, &job, &mut qemu, checks);
        if let Some(secs) = spec.timeout_secs.filter(|s| *s > 0) {
            timeout(Duration::from_secs(secs), run)
                .await
                .context("QEMU timeout")?
        } else {
            run.await
        }
    }
    .await;
    lease.releasing();
    let status = qemu.reap(!matches!(result, Ok(Completion::Exited))).await;
    let code = status.as_ref().ok().and_then(|s| s.code());
    let cleanup_error = status.as_ref().err().map(|e| format!("{e:#}"));
    if let Some(reason) = &cleanup_error {
        lease.quarantine(reason.clone())
    } else {
        lease.cleaned()
    }
    let phase = match &result {
        Ok(Completion::Exited) if code != Some(0) => Phase::Failed,
        Ok(_) if cleanup_error.is_some() => Phase::Failed,
        Ok(Completion::Canceled) => Phase::Canceled,
        Ok(_) => Phase::Succeeded,
        Err(e) if e.is::<tokio::time::error::Elapsed>() => Phase::TimedOut,
        Err(_) => Phase::Failed,
    };
    job.finish(
        phase,
        code,
        result.as_ref().err().map(|e| format!("{e:#}")),
        cleanup_error,
    );
    let completion = result?;
    status?;
    match completion {
        Completion::Passed => Ok(Some(0)),
        Completion::Canceled => anyhow::bail!("QEMU job canceled"),
        Completion::Exited => Ok(code),
    }
}

use ostool_core::{
    output_matcher::{FailStreamMatcher, MATCH_DRAIN_DURATION, compile_fail_regexes},
    shell_check::{
        SHELL_CHECK_CHUNK_DELAY, SHELL_CHECK_CHUNK_SIZE, SHELL_CHECK_DELAY, ShellCheckEvent,
        ShellCheckMatcher, normalize_shell_check_steps,
    },
};
use tokio::time::{Instant, sleep, sleep_until};

pub(crate) enum Completion {
    Exited,
    Passed,
    Canceled,
}

pub(crate) struct Checks {
    fail: FailStreamMatcher,
    sequence: Option<ShellCheckMatcher>,
    step: Option<(usize, Instant)>,
    drain: Option<Instant>,
}
impl Checks {
    pub(crate) fn new(
        steps: &[ostool_core::shell_check::ShellCheckStep],
        fail: &[String],
        label: &str,
    ) -> anyhow::Result<Self> {
        let steps = normalize_shell_check_steps(&mut steps.to_vec(), label)?;
        Ok(Self {
            fail: FailStreamMatcher::new(compile_fail_regexes(fail)?),
            sequence: if steps.is_empty() {
                None
            } else {
                Some(ShellCheckMatcher::from_steps(steps)?)
            },
            step: None,
            drain: None,
        })
    }
    pub(crate) async fn observe(
        &mut self,
        bytes: &[u8],
        stdin: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> anyhow::Result<()> {
        for byte in bytes {
            if let Some(matched) = self.fail.observe_byte(*byte) {
                return Err(matched.into_error());
            }
        }
        let Some(sequence) = self.sequence.as_mut() else {
            return Ok(());
        };
        let mut event = sequence.observe_chunk(bytes);
        loop {
            match event {
                ShellCheckEvent::Send(command) => {
                    sleep(SHELL_CHECK_DELAY).await;
                    for (i, chunk) in command.chunks(SHELL_CHECK_CHUNK_SIZE).enumerate() {
                        if i > 0 {
                            sleep(SHELL_CHECK_CHUNK_DELAY).await;
                        }
                        stdin.write_all(chunk).await?;
                    }
                    stdin.flush().await?;
                    event = sequence.command_flushed();
                }
                ShellCheckEvent::SequenceCompleted => {
                    self.drain = Some(Instant::now() + MATCH_DRAIN_DURATION);
                    self.step = None;
                    break;
                }
                ShellCheckEvent::Failed { step, pattern } => {
                    anyhow::bail!("shell_check_steps[{step}] matched fail_regex `{pattern}`")
                }
                ShellCheckEvent::PendingOutputLimitExceeded {
                    step,
                    buffered,
                    limit,
                } => anyhow::bail!(
                    "shell_check_steps[{step}] buffered {buffered} bytes, limit {limit}"
                ),
                _ => {
                    match sequence.pending_result() {
                        Some((step, Some(secs))) if self.step.map(|v| v.0) != Some(step) => {
                            self.step = Some((
                                step,
                                Instant::now()
                                    .checked_add(Duration::from_secs(secs))
                                    .context("invalid step timeout")?,
                            ));
                        }
                        Some((_, Some(_))) => {}
                        _ => self.step = None,
                    }
                    break;
                }
            }
        }
        Ok(())
    }
    pub(crate) async fn deadline(&self) -> anyhow::Result<Completion> {
        if let Some(end) = self.drain {
            sleep_until(end).await;
            return Ok(Completion::Passed);
        }
        if let Some((step, end)) = self.step {
            timeout_at_step(end)
                .await
                .with_context(|| format!("shell_check_steps[{step}] timed out"))?;
        }
        std::future::pending().await
    }
}
async fn timeout_at_step(end: Instant) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout_at(end, std::future::pending::<()>()).await
}

async fn pump(
    socket: &mut WebSocket,
    job: &Job,
    qemu: &mut ManagedQemu,
    mut checks: Checks,
) -> anyhow::Result<Completion> {
    let mut stdin = qemu.child.stdin.take().context("missing QEMU stdin")?;
    let mut stdout = qemu.child.stdout.take().context("missing QEMU stdout")?;
    let mut stderr = qemu.child.stderr.take().context("missing QEMU stderr")?;
    let mut cancel = job.subscribe_cancel();
    let (mut out, mut err) = ([0u8; 8192], [0u8; 8192]);
    let (mut a, mut b) = (true, true);
    while a || b {
        let (stream, bytes) = tokio::select! {
            _=async {let _=cancel.wait_for(|v|*v).await;}=>return Ok(Completion::Canceled),
            completion=checks.deadline()=>return completion,
            n=stdout.read(&mut out),if a=>{let n=n?;a=n>0;(1,&out[..n])},
            n=stderr.read(&mut err),if b=>{let n=n?;b=n>0;(2,&err[..n])},
            input=socket.recv()=>match input.transpose()?{
                Some(Message::Binary(bytes))=>{
                    ensure!(checks.sequence.is_none(),"interactive input while shell check owns the console");
                    timeout(Duration::from_secs(5),async{
                        stdin.write_all(&bytes).await?;
                        stdin.flush().await
                    }).await??;
                    send(socket,Event::Flushed).await?;
                    continue
                }
                Some(Message::Ping(_)|Message::Pong(_))=>continue,
                _=>return Ok(Completion::Canceled),
            }
        };
        if !bytes.is_empty() {
            job.output(bytes);
            timeout(Duration::from_secs(10), checks.observe(bytes, &mut stdin)).await??;
            let mut frame = Vec::with_capacity(1 + bytes.len());
            frame.push(stream);
            frame.extend_from_slice(bytes);
            timeout(
                Duration::from_secs(5),
                socket.send(Message::Binary(frame.into())),
            )
            .await
            .context("QEMU output consumer stalled")??;
        }
    }
    ensure!(
        checks.sequence.is_none() || checks.drain.is_some(),
        "QEMU exited before shell check completed"
    );
    Ok(Completion::Exited)
}

pub(crate) fn start_qemu(
    job: &Job,
    spawn: impl FnOnce() -> anyhow::Result<ManagedQemu>,
) -> anyhow::Result<ManagedQemu> {
    if !job.running() {
        job.finish(Phase::Canceled, None, None, None);
        anyhow::bail!("QEMU job canceled before startup");
    }
    spawn().inspect_err(|e| job.finish(Phase::Failed, None, Some(format!("{e:#}")), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_cancellation_prevents_qemu_spawn() {
        let jobs = ostool_core::job::Jobs::default();
        let job = jobs.submit("session".into(), "qemu").unwrap();
        jobs.cancel_all();
        assert!(start_qemu(&job, || panic!("canceled job started QEMU")).is_err());
        assert_eq!(job.snapshot().phase, Phase::Canceled);
    }
}
