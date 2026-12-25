//! Local interactive QEMU sessions. Only native clients may submit a launch.
use crate::{AppState, QemuSpec, jobs::Checks};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode as Code,
    routing::{get, post},
};
use ostool_core::job::{Job, Phase};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::{Mutex, mpsc, oneshot},
    time::{Instant, timeout},
};
use uuid::Uuid;
mod display;
mod input;
mod rtc;
mod streams;
mod web;

type View = Arc<Mutex<Screen>>;
#[derive(Default)]
struct Screen {
    frame: Bytes,
    size: (u16, u16),
    generation: u64,
    sequence: u64,
    ready: bool,
    controlled: bool,
    intervened: bool,
}
#[derive(Clone)]
struct Session {
    job: Job,
    view: View,
    rfb: PathBuf,
    tx: mpsc::Sender<input::Request>,
    seen: Arc<Mutex<Instant>>,
    project: Value,
}
#[derive(Clone)]
struct Hub {
    state: AppState,
    sessions: Arc<Mutex<HashMap<String, Session>>>,
    instance: Uuid,
    listeners: web::Listeners,
}
pub(crate) fn routes(state: AppState, instance: Uuid) -> Router {
    let hub = Hub {
        state,
        sessions: Default::default(),
        instance,
        listeners: Default::default(),
    };
    Router::new()
        .route("/api/v1/service/interactive", post(start).get(capabilities))
        .route("/api/v1/service/interactive/{id}/frame", get(frame))
        .route("/api/v1/service/interactive/{id}", get(status))
        .route("/api/v1/service/interactive/{id}/uart/{offset}", get(uart))
        .route(
            "/api/v1/service/interactive/{id}/input",
            post(input::native),
        )
        .route("/api/v1/service/workbench", post(web::open))
        .with_state(hub)
}
async fn capabilities(State(h): State<Hub>) -> Json<Value> {
    Json(
        json!({"instance":h.instance,"capabilities":["managed_interactive_v1","uart_attach_v1","display_v1","input_owner_v1","manual_desktop_v1"]}),
    )
}
impl Hub {
    async fn lookup(&self, id: &str) -> Result<Session, Code> {
        let s = self.find(id).await?;
        s.observe().await;
        Ok(s)
    }

    async fn find(&self, id: &str) -> Result<Session, Code> {
        self.sessions
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or(Code::NOT_FOUND)
    }
}
impl Session {
    async fn observe(&self) {
        *self.seen.lock().await = Instant::now();
    }

    async fn info(&self) -> Value {
        let screen = self.view.lock().await;
        json!({
            "job": self.job.snapshot(),
            "ready": screen.ready,
            "size": screen.size,
            "sequence": screen.sequence,
            "generation": screen.generation,
            "controlled": screen.controlled,
            "intervened": screen.intervened,
            "project": self.project,
            "streams": {"rfb":true, "input":true, "rtc":rtc::address().is_some()},
        })
    }
}
async fn status(State(h): State<Hub>, Path(id): Path<String>) -> Result<Json<Value>, Code> {
    Ok(Json(h.lookup(&id).await?.info().await))
}
async fn uart(
    State(h): State<Hub>,
    Path((id, offset)): Path<(String, u64)>,
) -> Result<impl axum::response::IntoResponse, Code> {
    let (start, bytes) = h.lookup(&id).await?.job.read_from(offset);
    Ok(([("x-uart-offset", start.to_string())], bytes))
}
async fn frame(State(h): State<Hub>, Path(id): Path<String>) -> Result<Bytes, Code> {
    let s = h.lookup(&id).await?;
    display::snapshot(&s.view).await
}
#[derive(Deserialize)]
struct Launch {
    version: u8,
    spec: QemuSpec,
    project: Value,
}
async fn start(
    State(h): State<Hub>,
    Json(request): Json<Launch>,
) -> Result<Json<Value>, (Code, String)> {
    launch(h, request)
        .await
        .map(Json)
        .map_err(|e| (Code::BAD_REQUEST, format!("{e:#}")))
}
async fn stage(spec: &mut QemuSpec, dir: &std::path::Path) -> Result<()> {
    ensure!(
        spec.arch == "x86_64" && spec.shell_check_steps.len() <= 1,
        "expected x86_64 interactive boot check"
    );
    let mut drives = 0;
    let mut display = false;
    let mut args = spec.args.iter_mut();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-vnc" => {
                *args.next().context("missing display")? =
                    format!("unix:{}/rfb,share=force-shared,lossy=off", dir.display());
                display = true;
            }
            "-drive" => {
                let drive = args.next().context("missing drive")?;
                let (options, file) = drive.split_once("file=").context("missing drive file")?;
                let (file, suffix) = file.split_at(file.find(',').unwrap_or(file.len()));
                let target = dir.join(format!("disk{drives}"));
                drives += 1;
                if let Some(esp) = file.strip_prefix("fat:rw:") {
                    let boot = target.join("EFI/BOOT");
                    tokio::fs::create_dir_all(&boot).await?;
                    let mut entries =
                        tokio::fs::read_dir(PathBuf::from(esp).join("EFI/BOOT")).await?;
                    while let Some(entry) = entries.next_entry().await? {
                        ensure!(entry.file_type().await?.is_file(), "unsupported ESP entry");
                        tokio::fs::copy(entry.path(), boot.join(entry.file_name())).await?;
                    }
                    *drive = format!("{options}file=fat:rw:{}{suffix}", target.display());
                } else {
                    tokio::fs::copy(spec.cwd.join(file), &target)
                        .await
                        .with_context(|| format!("stage {file}"))?;
                    *drive = format!("{options}file={}{suffix}", target.display());
                }
            }
            "-kernel" | "-initrd" | "-qmp" | "-chardev" | "-monitor" | "-blockdev" => {
                bail!("unsupported detached resource {arg}")
            }
            _ => {}
        }
    }
    ensure!(display && drives >= 3, "expected graphical UEFI profile");
    spec.args.extend([
        "-qmp".into(),
        format!("unix:{}/control,server=on,wait=off", dir.display()),
    ]);
    Ok(())
}
async fn launch(
    h: Hub,
    Launch {
        version,
        mut spec,
        project,
    }: Launch,
) -> Result<Value> {
    ensure!(version == 1, "unsupported request version");
    let manual = spec.shell_check_steps.is_empty();
    let runs = crate::lifecycle::directory()?.join("runs");
    let dir = tempfile::Builder::new().prefix("ost-").tempdir_in("/tmp")?;
    let mut checks = Checks::new(
        &spec.shell_check_steps,
        &spec.fail_regex,
        "interactive boot",
    )?;
    let session = Uuid::new_v4().to_string();
    let resources = spec.resources(&session)?;
    let (_, mut lease) = h
        .state
        .scheduler
        .acquire(session.clone(), vec![resources], None)
        .await?;
    if let Err(e) = stage(&mut spec, dir.path()).await {
        lease.cleaned();
        return Err(e);
    }
    let job = match h.state.jobs.submit(session, "interactive") {
        Ok(job) => job,
        Err(error) => {
            lease.cleaned();
            return Err(error);
        }
    };
    let id = job.snapshot().id;
    let mut qemu = match crate::jobs::start_qemu(&job, || spec.spawn()) {
        Ok(q) => q,
        Err(e) => {
            lease.cleaned();
            return Err(e);
        }
    };
    lease.activate();
    let (tx, mut rx) = mpsc::channel(32);
    let s = Session {
        job: job.clone(),
        view: Default::default(),
        rfb: dir.path().join("rfb"),
        tx,
        seen: Arc::new(Mutex::new(Instant::now())),
        project,
    };
    let mut cancel = job.subscribe_cancel();
    let (started, ready) = oneshot::channel();
    let root = runs.join(&id);
    let ctl = dir.path().join("control");
    let rfb = dir.path().join("rfb");
    let view = s.view.clone();
    let seen = s.seen.clone();
    tokio::spawn(async move {
        let run = async {
            tokio::fs::create_dir_all(&root).await?;
            let mut log = tokio::fs::File::create(root.join("uart.log")).await?;
            let mut errors = tokio::fs::File::create(root.join("qemu.log")).await?;
            let mut stdout = qemu.child.stdout.take().context("stdout")?;
            let mut stdin = qemu.child.stdin.take().context("stdin")?;
            let mut stderr = qemu.child.stderr.take().context("stderr")?;
            let mut buf = [0; 8192];
            let mut err = [0; 4096];
            let mut checking = !manual;
            let graphics = async {
                let (control, screen) = tokio::try_join!(connect(ctl), connect(rfb))?;
                let mut input = input::Console::new(control).await?;
                let _ = started.send(());
                tokio::select! {r=display::read(screen,view.clone(),manual)=>r,r=input.serve(&mut rx,&view)=>r}
            };
            tokio::pin!(graphics);
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                r=&mut graphics=>{r?;return Err(anyhow::anyhow!("graphics closed"))},
                n=stdout.read(&mut buf)=>{let n=n?;ensure!(n>0,"guest stopped");job.output(&buf[..n]);
                if job.snapshot().bytes<=64*1024*1024{log.write_all(&buf[..n]).await?;}else{bail!("UART archive quota exceeded")}
                checks.observe(&buf[..n],&mut stdin).await?;},
                n=stderr.read(&mut err)=>{let n=n?;ensure!(n>0,"QEMU stopped");errors.write_all(&err[..n]).await?;},
                result=checks.deadline(),if checking=>{result?;checking=false;view.lock().await.ready=true;},
                _=tick.tick()=>{ensure!(seen.lock().await.elapsed()<Duration::from_secs(300),"observer deadline expired");}
                }
            }
        };
        let (mut phase, error) = tokio::select! {
            _ = cancel.wait_for(|c| *c) => (Phase::Canceled, None),
            _ = tokio::time::sleep(Duration::from_secs(1800)), if !manual => {
                (Phase::TimedOut, Some("interactive timeout".into()))
            }
            r = run => match r {
                Err(e) => (Phase::Failed, Some(format!("{e:#}"))),
                Ok(()) => (Phase::Succeeded, None),
            }
        };
        lease.releasing();
        let result = qemu.reap(true).await;
        let code = result.as_ref().ok().and_then(|s| s.code());
        let mut cleanup = result.err().map(|e| e.to_string());
        if let Err(e) = dir.close() {
            cleanup = Some(e.to_string())
        }
        if let Some(reason) = &cleanup {
            phase = Phase::Failed;
            lease.quarantine(reason.clone())
        } else {
            lease.cleaned()
        }
        let mut screen = view.lock().await;
        screen.ready = false;
        screen.controlled = false;
        drop(screen);
        if let Ok(png) = display::snapshot(&view).await {
            let _ = tokio::fs::write(root.join("last.png"), png).await;
        }
        job.finish(phase, code, error, cleanup);
        let _ = tokio::fs::write(root.join("status.json"), json!(job.snapshot()).to_string()).await;
    });
    if !matches!(timeout(Duration::from_secs(15), ready).await, Ok(Ok(()))) {
        s.job.cancel();
        bail!("graphics startup failed for {id}, inspect runs/{id}/qemu.log")
    }
    let mut sessions = h.sessions.lock().await;
    sessions.retain(|key, _| h.state.jobs.get(key).is_some());
    sessions.insert(id.clone(), s);
    Ok(json!({"instance":h.instance,"job_id":id,"version":1}))
}
async fn connect(path: PathBuf) -> Result<UnixStream> {
    loop {
        match UnixStream::connect(&path).await {
            Ok(s) => return Ok(s),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                tokio::time::sleep(Duration::from_millis(30)).await
            }
            Err(e) => return Err(e.into()),
        }
    }
}
