//! One release path for every session, including retries and forced cancellation.
use crate::{
    config::{BoardConfig, PowerManagementConfig},
    policy::PowerPolicy,
    power::PowerAction,
    runtime::{ReleaseJob, Runtime, SessionHost},
    session::{Session, SessionState, SessionStopReason},
};
use anyhow::Context;
use std::{sync::Arc, time::Duration};
pub const RELEASE_RETRY_ATTEMPTS: usize = 3;
const RELEASE_RETRY_DELAY: Duration = Duration::from_millis(200);
pub const RELEASE_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
pub const RELEASE_COMPLETION_TIMEOUT: Duration = Duration::from_secs(20);
pub const ZHONGSHENG_RELEASE_SETTLE_DELAY: Duration = Duration::from_secs(10);

pub fn release_settle_delay(board: &BoardConfig) -> Option<Duration> {
    match board.power_management {
        // Zhongsheng relay boards need a short settle window after power-off
        // before we consider the session fully released.
        PowerManagementConfig::ZhongshengRelay(_) => Some(ZHONGSHENG_RELEASE_SETTLE_DELAY),
        _ => None,
    }
}

pub async fn release(host: &impl SessionHost, job: ReleaseJob) {
    let session = job.session.clone();
    let _release = session.release_gate.lock().await;
    let mut forced = session.force_end.subscribe();
    if *forced.borrow()
        || !host
            .session_state(&session.snapshot().await.id)
            .await
            .is_some_and(|active| Arc::ptr_eq(&active, &session))
    {
        return;
    }
    tokio::select! {
        biased;
        _ = forced.wait_for(|forced| *forced) => {},
        _ = process_release_job_inner(host, job) => {},
    }
}

async fn process_release_job_inner<H: SessionHost>(host: &H, job: ReleaseJob) {
    let session = job.session;
    let snapshot = session.snapshot().await;
    let board = session.board().clone();
    log::debug!(
        "processing release for session `{}` on board `{}` due to {:?}",
        snapshot.id,
        snapshot.board_id,
        job.reason
    );

    // Shutdown cancels in-flight transfers. Do not power off or hand over
    // while a boot operation can still write to this board.
    let _operation = session.boot_operation.lock().await;
    let mut session_tasks_stopped = false;
    let preserve = host.policy.release == PowerPolicy::Preserve;
    let mut board_powered_off =
        preserve || matches!(board.power_management, PowerManagementConfig::Manual);
    let mut board_restored = preserve || board.reset_command.is_none();
    let mut release_settled = false;
    let mut tftp_cleaned = false;
    let mut failure_audited = false;

    loop {
        let mut errors = Vec::new();
        if !session_tasks_stopped {
            match host
                .wait_for_session_tasks_to_stop(&session, RELEASE_WAIT_TIMEOUT)
                .await
            {
                Ok(()) => session_tasks_stopped = true,
                Err(err) => errors.push(err),
            }
        }

        if session_tasks_stopped && !board_powered_off {
            let outcome = if board.power_management.is_power_button() {
                host.execute_session_power_action(
                    session.clone(),
                    crate::power_session::Request::Cleanup,
                )
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
            } else {
                retry_release_step(RELEASE_RETRY_ATTEMPTS, RELEASE_RETRY_DELAY, || {
                    let state = host;
                    let board = board.clone();
                    async move {
                        state
                            .execute_board_power_action(&board, PowerAction::Off)
                            .await
                            .map(|_| ())
                            .map_err(|err| err.to_string())
                    }
                })
                .await
            };
            match outcome {
                Ok(()) => board_powered_off = true,
                Err(err) => errors.push(format!("power-off failed: {err}")),
            }
        }

        if !release_settled && session_tasks_stopped && board_powered_off {
            if !preserve && let Some(delay) = release_settle_delay(&board) {
                tokio::time::sleep(delay).await;
            }
            release_settled = true;
        }

        if !board_restored && release_settled {
            match host.restore_board(&board).await {
                Ok(()) => board_restored = true,
                Err(error) => errors.push(error.to_string()),
            }
        }
        if session_tasks_stopped && !tftp_cleaned {
            match retry_release_step(RELEASE_RETRY_ATTEMPTS, RELEASE_RETRY_DELAY, || async {
                host.cleanup_session_files(&session, &snapshot.id)
                    .await
                    .map_err(|err| err.to_string())
            })
            .await
            {
                Ok(()) => tftp_cleaned = true,
                Err(err) => errors.push(format!("tftp cleanup failed: {err}")),
            }
        }

        let checkpoint = async {
            host.history
                .stopping_lease(&snapshot.id, job.reason.as_str())
                .await?;
            host.history.touch_lease(&session.snapshot().await).await
        }
        .await;
        if let Err(error) = checkpoint {
            errors.push(format!("failed to checkpoint lease: {error:#}"));
        }
        host.invalidate(&["session_history"]);
        if errors.is_empty()
            && session_tasks_stopped
            && board_powered_off
            && board_restored
            && release_settled
            && tftp_cleaned
        {
            let completion = async {
                host.history
                    .finish_lease(&snapshot.id, job.reason.as_str())
                    .await?;
                host.complete_session_release(&snapshot.board_id, &snapshot.id)
                    .await
            }
            .await;
            match completion {
                Ok(()) => {
                    host.released(&snapshot);
                    return;
                }
                Err(err) => errors.push(format!("failed to mark board idle: {err:#}")),
            }
        }

        let message = errors.join("; ");
        // Readers can query the failure history as soon as the lease enters Error.
        if let Err(error) = host
            .history
            .lease_release_failed(&snapshot.id, &message)
            .await
        {
            log::warn!("failed to record lease release error: {error:#}");
        }
        session.quarantine(message.clone());
        host.invalidate(&["runtimes", "session_history"]);
        if !failure_audited {
            host.release_failed(&snapshot);
            failure_audited = true;
        }
        log::warn!(
            "release for session `{}` failed and will retry in {:?}: {}",
            snapshot.id,
            H::RETRY_DELAY,
            message
        );
        tokio::time::sleep(H::RETRY_DELAY).await;
    }
}

impl Runtime {
    async fn cleanup_session_files(&self, session: &SessionState, id: &str) -> anyhow::Result<()> {
        let _files = session.file_gate.lock().await;
        let manager = self.tftp_manager.read().await.clone();
        manager.remove_session_dir(id).await
    }
    /// The caller holds board_inventory_gate so a new owner cannot be admitted
    /// while the previous release worker is being cancelled.
    pub async fn force_end_session_locked(&self, id: &str) -> anyhow::Result<Option<Session>> {
        let Some(session) = self.sessions.read().await.get(id).cloned() else {
            return Ok(None);
        };
        let snapshot = session.snapshot().await;
        let mut board = self
            .boards
            .read()
            .await
            .get(&snapshot.board_id)
            .cloned()
            .context("board disappeared during forced session termination")?;
        // Hardware cleanup was bypassed. Keep the device out of allocation until
        // an administrator verifies it or explicitly deletes it.
        board.disabled = true;
        self.save_board_locked(&board, Some(&board.id)).await?;
        // Persist the disable before cancelling retries. A failed write must
        // leave the original release worker intact.
        // A disconnected administrator must not leave force_end set without
        // a worker to quarantine the device and close the history record.
        let runtime = self.clone();
        tokio::spawn(async move { runtime.force_release(session, snapshot).await }).await?
    }

    async fn force_release(
        &self,
        session: Arc<SessionState>,
        snapshot: Session,
    ) -> anyhow::Result<Option<Session>> {
        let id = snapshot.id.as_str();
        session.force_end.send_replace(true);
        let _release = session.release_gate.lock().await;
        if !self
            .sessions
            .read()
            .await
            .get(id)
            .is_some_and(|s| Arc::ptr_eq(s, &session))
        {
            self.admin_events.boards_changed(&[&snapshot.board_id]);
            return Ok(None);
        }
        session.request_stop(SessionStopReason::AdminRelease);
        session.begin_release();
        session.signal_shutdown();
        let mut errors = self
            .board_runtime_status(&snapshot.board_id)
            .await
            .and_then(|runtime| runtime.last_release_error)
            .into_iter()
            .collect::<Vec<_>>();
        errors.push("管理员强制结束会话，设备断电和恢复结果未确认".to_string());
        if let Err(error) = self
            .wait_for_session_tasks_to_stop(&session, RELEASE_WAIT_TIMEOUT)
            .await
        {
            errors.push(error);
        }
        let cleanup = self.cleanup_session_files(&session, id);
        match tokio::time::timeout(RELEASE_WAIT_TIMEOUT, cleanup).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => errors.push(format!("file cleanup failed: {error:#}")),
            Err(_) => errors.push("file cleanup timed out".into()),
        }
        let message = errors.join("; ");
        session.abandon_lease(message.clone());
        self.sessions.write().await.remove(id);
        self.admin_events.boards_changed(&[&snapshot.board_id]);
        self.admin_events
            .invalidate(&["sessions", "runtimes", "session_history", "rentals"]);
        // Never undo a hardware quarantine when persistence is unavailable.
        // Persist the failure and final state independently of client lifetime.
        if let Err(error) = self.history.finish_forced(id, &message).await {
            log::warn!("failed to finish forced session {id}: {error:#}");
            let runtime = self.clone();
            let id = id.to_owned();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if runtime.history.finish_forced(&id, &message).await.is_ok() {
                        runtime.invalidate(&["session_history", "rentals"]);
                        break;
                    }
                }
            });
        }
        Ok(Some(snapshot))
    }

    pub async fn wait_for_session_tasks_to_stop(
        &self,
        session: &SessionState,
        timeout: Duration,
    ) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if !session.is_serial_connected() {
                let owner = session.snapshot().await.id;
                return tokio::time::timeout_at(
                    deadline,
                    self.serial_manager.wait_owner_released(&owner),
                )
                .await
                .map_err(|_| "timed out waiting for actual serial lease release".to_string())?
                .map_err(|e| e.to_string());
            }

            if tokio::time::Instant::now() >= deadline {
                return Err("timed out waiting for session tasks to stop".to_string());
            }

            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

async fn retry_release_step<F, Fut>(
    attempts: usize,
    delay: Duration,
    mut operation: F,
) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let mut last_error = None;
    for attempt in 1..=attempts {
        match operation().await {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_error = Some(err);
                if attempt < attempts {
                    tokio::time::sleep(delay * attempt as u32).await;
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| "release step failed".to_string()))
}
