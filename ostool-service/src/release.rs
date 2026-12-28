//! One release path for every session, including retries and forced cancellation.
use crate::{
    config::{BoardConfig, PowerManagementConfig},
    persistence::boards::{BoardVersion, BoardWriteError},
    policy::PowerPolicy,
    power::PowerAction,
    runtime::{ReleaseJob, Runtime, SessionHost},
    session::{Session, SessionState, SessionStopReason},
};
use anyhow::Context;
use futures_util::{StreamExt, stream};
use std::{sync::Arc, time::Duration};
pub const RELEASE_RETRY_ATTEMPTS: usize = 3;
const CHECKPOINT_TIMEOUT: Duration = Duration::from_millis(250);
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
    let reason = job.reason.as_str();
    tokio::select! {
        biased;
        _ = forced.wait_for(|forced| *forced) => return,
        _ = process_release_job_inner(host, job) => {},
    }
    // Once cleanup is confirmed, forced cancellation must not race publication.
    let snapshot = session.snapshot().await;
    host.persist_completion(&session, &snapshot, reason, None)
        .await;
    if let Err(error) = host
        .complete_session_release(&snapshot.board_id, &snapshot.id)
        .await
    {
        log::error!("could not retire cleaned lease: {error:#}");
        return;
    }
    host.released(&snapshot);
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

        if errors.is_empty()
            && session_tasks_stopped
            && board_powered_off
            && board_restored
            && release_settled
            && tftp_cleaned
        {
            return;
        }
        let message = errors.join("; ");
        session.quarantine(message.clone());
        host.invalidate(&["runtimes"]);
        let retry_at = tokio::time::Instant::now() + H::RETRY_DELAY;
        let checkpoint =
            host.history
                .lease_release_failed(&snapshot.id, job.reason.as_str(), &message);
        match tokio::time::timeout(H::RETRY_DELAY.min(CHECKPOINT_TIMEOUT), checkpoint).await {
            Ok(Ok(())) => host.invalidate(&["session_history"]),
            error => log::warn!("failed to record lease release error: {error:?}"),
        }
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
        tokio::time::sleep_until(retry_at).await;
    }
}

impl Runtime {
    async fn cleanup_session_files(&self, session: &SessionState, id: &str) -> anyhow::Result<()> {
        let _files = session.file_gate.lock().await;
        let manager = self.tftp_manager.read().await.clone();
        manager.remove_session_dir(id).await
    }
    pub async fn force_end_session(&self, id: &str) -> anyhow::Result<Option<Session>> {
        Ok(self
            .force_end_owned_session(id, None)
            .await?
            .map(|(snapshot, _)| snapshot))
    }

    /// An explicit session ID and the session Arc identify one lease, even if
    /// another session is admitted on the same board while the request waits.
    pub async fn force_end_owned_session(
        &self,
        id: &str,
        target: Option<(&str, &BoardVersion)>,
    ) -> anyhow::Result<Option<(Session, BoardVersion)>> {
        let inventory = self.board_inventory_gate.clone().lock_owned().await;
        let Some(session) = self.sessions.read().await.get(id).cloned() else {
            return Ok(None);
        };
        let snapshot = session.snapshot().await;
        let board_id = &snapshot.board_id;
        let (mut board, expected) = self
            .board_store
            .record(board_id)
            .await?
            .ok_or_else(|| BoardWriteError::NotFound(board_id.clone()))?;
        if let Some((requested, version)) = target {
            if requested != board_id || *version != expected {
                return Err(BoardWriteError::RevisionConflict(requested.to_owned()).into());
            }
            let Some(status) = self.board_runtime_status(board_id).await else {
                return Ok(None);
            };
            if status.active_session_id.as_deref() != Some(id)
                || ostool_core::resource::board_operation_denial(
                    &status,
                    ostool_core::resource::BoardOperation::ForceDelete,
                )
                .is_some()
                || self.admin_power.is_busy(&board.power_management)
            {
                return Ok(None);
            }
        }
        board.disabled = true;
        // Finish both the inventory publication and quarantine after disconnect.
        let runtime = self.clone();
        tokio::spawn(async move {
            let (board, version) = runtime
                .save_board_locked(&board, Some((&board.id, &expected)))
                .await?;
            drop(inventory);
            runtime.admin_events.boards_changed(&[&board.id]);
            Ok(runtime
                .force_release(session, snapshot)
                .await?
                .map(|session| (session, version)))
        })
        .await?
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
        self.persist_completion(&session, &snapshot, "admin_forced", Some(message.clone()))
            .await;
        session.abandon_lease(message.clone());
        self.sessions.write().await.remove(id);
        self.admin_events.boards_changed(&[&snapshot.board_id]);
        self.admin_events
            .invalidate(&["sessions", "runtimes", "session_history", "rentals"]);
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

use crate::{admin_events::AdminEvents, persistence::leases::LeaseStore};
use ostool_core::scheduler::Completion;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
use tokio::sync::watch;

// A missing path means the marker write is still retrying under the hardware lease.
type Backlog = BTreeMap<String, (Option<PathBuf>, Completion)>;

/// One outstanding completion per board. The durable marker survives cancellation
/// and the receiver exits when the last runtime handle is dropped.
#[derive(Clone)]
pub(crate) struct Completions(Arc<watch::Sender<Backlog>>);

async fn reconcile(
    history: &LeaseStore,
    path: &std::path::Path,
    record: &Completion,
    timeout: Duration,
) -> anyhow::Result<()> {
    // A recovery path can be replaced while a retry is sleeping. Never apply
    // an older record to the newer marker that now occupies that path.
    ensure_marker_matches(path, record).await?;
    tokio::time::timeout(timeout, history.reconcile(record)).await??;
    // The marker may be replaced while the database write is waiting. Keep a
    // newer generation on disk and let its own retry reconcile it.
    ensure_marker_matches(path, record).await?;
    if let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error.into());
    }
    Ok(())
}

async fn ensure_marker_matches(path: &std::path::Path, record: &Completion) -> anyhow::Result<()> {
    let bytes = tokio::fs::read(path).await?;
    let current: Completion = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid recovery marker `{}`", path.display()))?;
    anyhow::ensure!(
        completion_matches(&current, record),
        "recovery marker changed while reconciliation was pending"
    );
    Ok(())
}

fn completion_matches(current: &Completion, expected: &Completion) -> bool {
    current.session_id == expected.session_id
        && current.board_id == expected.board_id
        && current.generation == expected.generation
        && current.ended_at == expected.ended_at
}

type Reconciled = (String, PathBuf, Completion, anyhow::Result<()>);

async fn publish_results(
    mut results: impl futures_util::Stream<Item = Reconciled> + Unpin,
    pending: &std::sync::Weak<watch::Sender<Backlog>>,
    events: &AdminEvents,
) {
    while let Some((id, path, record, result)) = results.next().await {
        if let Err(error) = result {
            log::warn!("session {id} persistence pending: {error:#}");
            continue;
        }
        let Some(sender) = pending.upgrade() else {
            return;
        };
        let removed = sender.send_if_modified(|entries| {
            if entries.get(&id).is_some_and(|(current_path, current)| {
                current_path.as_deref() == Some(path.as_path())
                    && completion_matches(current, &record)
            }) {
                entries.remove(&id);
                return true;
            }
            false
        });
        if removed {
            events.invalidate(&["session_history", "runtimes", "rentals"]);
        }
    }
}

fn reconcile_batch(
    history: &LeaseStore,
    entries: Vec<(String, PathBuf, Completion)>,
    timeout: Duration,
    concurrency: usize,
) -> impl futures_util::Stream<Item = Reconciled> + '_ {
    stream::iter(entries)
        .map(move |(id, path, record)| async move {
            let result = reconcile(history, &path, &record, timeout).await;
            (id, path, record, result)
        })
        .buffer_unordered(concurrency.max(1))
}

impl Completions {
    pub(crate) async fn start(
        history: LeaseStore,
        events: AdminEvents,
        root: PathBuf,
    ) -> anyhow::Result<Self> {
        let mut backlog = Backlog::new();
        let saved = tokio::task::spawn_blocking(move || Completion::pending(&root)).await??;
        let reconcile_concurrency = history.reconcile_concurrency();
        let entries = saved
            .into_iter()
            .map(|(path, record)| (record.session_id.clone(), path, record))
            .collect();
        let mut results =
            reconcile_batch(&history, entries, CHECKPOINT_TIMEOUT, reconcile_concurrency);
        while let Some((id, path, record, result)) = results.next().await {
            if let Err(error) = result {
                log::warn!("session {} recovery pending: {error:#}", record.session_id);
                backlog.insert(id, (Some(path), record));
            }
        }
        drop(results);
        // Never reclassify a confirmed cleanup as an interrupted lease.
        let pending = backlog.keys().cloned().collect::<Vec<_>>();
        history.recover_interrupted_leases(&pending).await?;
        let (sender, mut receiver) = watch::channel(backlog);
        let sender = Arc::new(sender);
        let weak = Arc::downgrade(&sender);
        tokio::spawn(async move {
            loop {
                if receiver.borrow().is_empty() && receiver.changed().await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                if receiver.has_changed().is_err() {
                    return;
                }
                let work = receiver.borrow_and_update().clone();
                let entries = work
                    .into_iter()
                    .filter_map(|(id, (path, record))| path.map(|path| (id, path, record)))
                    .collect();
                let results = reconcile_batch(
                    &history,
                    entries,
                    Duration::from_secs(5),
                    history.reconcile_concurrency(),
                );
                publish_results(results, &weak, &events).await;
            }
        });
        Ok(Self(sender))
    }

    pub(crate) fn annotate(
        &self,
        states: &mut BTreeMap<String, ostool_core::resource::BoardRuntimeState>,
    ) {
        for (path, record) in self.0.borrow().values() {
            if let Some(state) = states.get_mut(&record.board_id) {
                state.persistence_pending = true;
                if path.is_none() {
                    state.persistence_error =
                        Some("释放凭据写入失败，已保留设备，请检查服务器存储");
                }
            }
        }
    }

    pub(crate) fn blocked_boards(&self) -> BTreeSet<String> {
        self.0
            .borrow()
            .values()
            .map(|(_, record)| record.board_id.clone())
            .collect()
    }

    pub(crate) async fn wait_for_any(&self, boards: &BTreeSet<String>) {
        // Check the current value after subscribing. Only a newly eligible board
        // should make a waiting request give up its place in the scheduler.
        let mut changes = self.0.subscribe();
        let _ = changes
            .wait_for(|entries| {
                let pending: BTreeSet<_> = entries
                    .values()
                    .map(|(_, record)| &record.board_id)
                    .collect();
                boards.iter().any(|id| !pending.contains(id))
            })
            .await;
    }

    pub(crate) fn pending(&self, board: &str) -> bool {
        self.0
            .borrow()
            .values()
            .any(|(_, record)| record.board_id == board)
    }
}
impl Runtime {
    async fn persist_completion(
        &self,
        session: &Arc<SessionState>,
        snapshot: &Session,
        reason: &str,
        failure: Option<String>,
    ) {
        let record = Completion {
            session_id: snapshot.id.clone(),
            board_id: snapshot.board_id.clone(),
            generation: 0,
            reason: reason.to_owned(),
            ended_at: chrono::Utc::now(),
            heartbeat: snapshot.last_heartbeat_at,
            expires_at: snapshot.expires_at,
            failure,
        };
        let mut writing_failed = false;
        let (path, record) = loop {
            let root = self.data_dir.join("recovery");
            let current = session.clone();
            let attempt = record.clone();
            match tokio::task::spawn_blocking(move || current.record_completion(&root, attempt))
                .await
            {
                Ok(Ok(saved)) => break saved,
                error => {
                    log::error!(
                        "cannot persist completion for {}, retaining lease: {error:?}",
                        snapshot.id
                    );
                    if !writing_failed {
                        writing_failed = true;
                        self.completions.0.send_modify(|pending| {
                            pending.insert(snapshot.id.clone(), (None, record.clone()));
                        });
                        self.invalidate(&["runtimes"]);
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        // A slow database must not indefinitely hold the scheduler reservation.
        match reconcile(&self.history, &path, &record, CHECKPOINT_TIMEOUT).await {
            Ok(()) => {
                if writing_failed {
                    self.completions.0.send_modify(|pending| {
                        pending.remove(&snapshot.id);
                    });
                }
                self.invalidate(&["session_history", "rentals"]);
            }
            Err(error) => {
                log::warn!("session {} persistence pending: {error:#}", snapshot.id);
                self.completions.0.send_modify(|pending| {
                    pending.insert(record.session_id.clone(), (Some(path), record));
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fast_completion_releases_waiters_before_slow_and_ignores_replaced_entry() {
        let now = chrono::Utc::now();
        let record = |id: &str| Completion {
            session_id: id.into(),
            board_id: id.into(),
            generation: 1,
            reason: "released".into(),
            ended_at: now,
            heartbeat: now,
            expires_at: now,
            failure: None,
        };
        let records = ["slow", "fast", "replaced"].map(record);
        let mut backlog = Backlog::new();
        for r in &records {
            backlog.insert(
                r.session_id.clone(),
                (Some(PathBuf::from(&r.session_id)), r.clone()),
            );
        }
        backlog.get_mut("replaced").unwrap().1.generation += 1;
        let (sender, _) = watch::channel(backlog);
        let completions = Completions(Arc::new(sender));
        let pending = Arc::downgrade(&completions.0);
        let gate = Arc::new(tokio::sync::Notify::new());
        let slow = gate.clone();
        let task = tokio::spawn(async move {
            let results = stream::iter(records)
                .map(|r| {
                    let gate = slow.clone();
                    async move {
                        if r.session_id == "slow" {
                            gate.notified().await;
                        }
                        (
                            r.session_id.clone(),
                            PathBuf::from(&r.session_id),
                            r,
                            Ok(()),
                        )
                    }
                })
                .buffer_unordered(3);
            publish_results(results, &pending, &AdminEvents::default()).await;
        });
        tokio::time::timeout(
            Duration::from_secs(2),
            completions.wait_for_any(&BTreeSet::from(["fast".into()])),
        )
        .await
        .unwrap();
        assert!(!completions.pending("fast"));
        assert!(completions.pending("slow"));
        gate.notify_one();
        task.await.unwrap();
        assert!(!completions.pending("slow"));
        assert!(completions.pending("replaced"));
    }
}
