//! One synchronous ownership boundary. No I/O or await occurs under its lock.
use crate::resource::{BoardLeaseState, BoardRuntimeState, ResourceId};
use chrono::Utc;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio::{sync::watch, time::Instant};

pub type Resources = BTreeSet<ResourceId>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AcquireError {
    #[error("machine resource lock unavailable")]
    Unavailable,
    #[error("resources busy")]
    Busy,
    #[error("resource wait timed out")]
    Timeout,
    #[error("scheduler stopped")]
    Stopped,
    #[error("empty resource request")]
    Empty,
}

#[derive(Debug)]
struct Held {
    _locks: Vec<std::fs::File>,
    resources: Resources,
    runtime: BoardRuntimeState,
}

#[derive(Debug, Default)]
struct State {
    next: u64,
    waiting: BTreeMap<u64, Resources>,
    held: BTreeMap<u64, Held>,
    stopped: bool,
}

impl State {
    fn blocked(&self, id: u64, keys: &Resources) -> bool {
        self.held
            .values()
            .any(|held| !held.resources.is_disjoint(keys))
            || self
                .waiting
                .range(..id)
                .any(|(_, earlier)| !earlier.is_disjoint(keys))
    }
}

#[derive(Debug, Clone)]
pub struct ResourceScheduler {
    lock_root: Option<std::path::PathBuf>,
    recovery: Option<std::path::PathBuf>,
    state: Arc<Mutex<State>>,
    changes: watch::Sender<()>,
}

impl Default for ResourceScheduler {
    fn default() -> Self {
        Self {
            lock_root: None,
            recovery: None,
            state: Default::default(),
            changes: watch::channel(()).0,
        }
    }
}

struct Waiter {
    scheduler: ResourceScheduler,
    id: u64,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if self
            .scheduler
            .state
            .lock()
            .unwrap()
            .waiting
            .remove(&self.id)
            .is_some()
        {
            self.scheduler.changes.send_replace(());
        }
    }
}

/// Never unlink lock files. A new inode would split ownership across processes.
fn lock_resources(
    root: &std::path::Path,
    keys: &Resources,
) -> Result<Vec<std::fs::File>, AcquireError> {
    use sha2::{Digest, Sha256};
    let mut locks = Vec::new();
    for key in keys {
        // Inventory IDs and generated instance IDs are private to their service.
        if matches!(key, ResourceId::Board(_) | ResourceId::Qemu(_)) {
            continue;
        }
        let hash = Sha256::digest(serde_json::to_vec(key).expect("serializable resource key"));
        let path = root.join(format!("ostool-resource-{hash:x}.lock"));
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(false).write(true).read(true);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
        }
        let file = options.open(&path).map_err(|_| AcquireError::Unavailable)?;
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err(AcquireError::Unavailable);
        }
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => AcquireError::Busy,
            _ => AcquireError::Unavailable,
        })?;
        locks.push(file);
    }
    Ok(locks)
}

impl ResourceScheduler {
    pub fn machine() -> std::io::Result<Self> {
        #[cfg(unix)]
        let root = std::path::PathBuf::from("/tmp");
        #[cfg(windows)]
        let root = std::path::PathBuf::from(
            std::env::var_os("ProgramData")
                .ok_or_else(|| std::io::Error::other("ProgramData is missing"))?,
        )
        .join("ostool/locks");
        std::fs::create_dir_all(&root)?;
        Ok(Self {
            lock_root: Some(root),
            ..Default::default()
        })
    }

    /// Restore incomplete operations as quarantined sets, never as runnable work.
    pub fn with_recovery(mut self, root: std::path::PathBuf) -> anyhow::Result<Self> {
        if !root.try_exists()? {
            self.recovery = Some(root);
            return Ok(self);
        }
        for entry in std::fs::read_dir(&root)? {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let RecoveryRecord::Active(resources) = serde_json::from_slice(&std::fs::read(&path)?)?
            else {
                // Durable history work owns no physical resources.
                continue;
            };
            // Re-establish machine ownership before advertising recovery. A
            // different service may have acquired the device during downtime.
            let locks = match &self.lock_root {
                Some(root) => lock_resources(root, &resources).map_err(|e| {
                    anyhow::anyhow!("cannot quarantine resources from {}: {e}", path.display())
                })?,
                None => Vec::new(),
            };
            let mut state = self.state.lock().unwrap();
            state.next += 1;
            let id = state.next;
            state.held.insert(
                id,
                Held {
                    resources,
                    _locks: locks,
                    runtime: BoardRuntimeState {
                        lease_state: BoardLeaseState::Error,
                        last_release_error: Some(format!(
                            "verify hardware before clearing {}",
                            path.display()
                        )),
                        ..Default::default()
                    },
                },
            );
        }
        self.recovery = Some(root);
        Ok(self)
    }

    pub fn busy(&self, keys: &Resources) -> bool {
        self.state.lock().unwrap().blocked(u64::MAX, keys)
    }

    pub fn board_states(
        &self,
        ids: impl Iterator<Item = String>,
    ) -> BTreeMap<String, BoardRuntimeState> {
        let state = self.state.lock().unwrap();
        ids.map(|id| {
            let key = ResourceId::Board(id.clone());
            let runtime = state
                .held
                .values()
                .find(|held| held.resources.contains(&key))
                .map(|held| held.runtime.clone())
                .unwrap_or_default();
            (id, runtime)
        })
        .collect()
    }

    /// A board sharing hardware is unavailable but does not own the other
    /// board's session. Never expose that session as a target for commands.
    pub fn inventory_states(
        &self,
        inventory: Vec<(String, Resources)>,
    ) -> BTreeMap<String, BoardRuntimeState> {
        let state = self.state.lock().unwrap();
        inventory
            .into_iter()
            .map(|(id, resources)| {
                let key = ResourceId::Board(id.clone());
                let runtime = state
                    .held
                    .values()
                    .filter(|hold| !hold.resources.is_disjoint(&resources))
                    .max_by_key(|hold| {
                        (
                            hold.resources.contains(&key),
                            hold.runtime.lease_state == BoardLeaseState::Error,
                        )
                    })
                    .map(|hold| {
                        let mut snapshot = hold.runtime.clone();
                        if !hold.resources.contains(&key) {
                            snapshot.active_session_id = None;
                            snapshot.shared_resource_busy = true;
                        }
                        snapshot
                    })
                    .unwrap_or_default();
                (id, runtime)
            })
            .collect()
    }

    /// Wait for cleanup, including upgraded WebSockets outside the HTTP server.
    pub async fn drained(&self) {
        let mut events = self.changes.subscribe();
        loop {
            if self
                .state
                .lock()
                .unwrap()
                .held
                .values()
                .all(|h| h.runtime.lease_state == BoardLeaseState::Error)
            {
                return;
            }
            if events.changed().await.is_err() {
                return;
            }
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.state.lock().unwrap().stopped
    }
    pub fn stop(&self) {
        self.state.lock().unwrap().stopped = true;
        self.changes.send_replace(());
    }

    /// The candidate sets are alternatives. Only the chosen set is reserved.
    pub async fn acquire(
        &self,
        owner: String,
        choices: Vec<Resources>,
        until: Option<Instant>,
    ) -> Result<(usize, ResourceLease), AcquireError> {
        self.acquire_inner(Some(owner), choices, until).await
    }

    /// Reserve hardware without exposing a maintenance operation as a user session.
    pub async fn maintenance(&self, resources: Resources) -> Result<ResourceLease, AcquireError> {
        self.acquire_inner(None, vec![resources], None)
            .await
            .map(|(_, lease)| lease)
    }

    /// Startup could not establish a safe baseline. Block local admission for
    /// this process without changing the administrator's saved configuration.
    pub fn block_board(&self, board: String, reason: String) {
        let key = ResourceId::Board(board);
        let mut state = self.state.lock().unwrap();
        if state
            .held
            .values()
            .any(|held| held.resources.contains(&key))
        {
            return;
        }
        state.next += 1;
        let id = state.next;
        state.held.insert(
            id,
            Held {
                resources: Resources::from([key]),
                _locks: Vec::new(),
                runtime: BoardRuntimeState {
                    lease_state: BoardLeaseState::Error,
                    last_release_error: Some(reason),
                    ..Default::default()
                },
            },
        );
        self.changes.send_replace(());
    }

    async fn acquire_inner(
        &self,
        owner: Option<String>,
        choices: Vec<Resources>,
        until: Option<Instant>,
    ) -> Result<(usize, ResourceLease), AcquireError> {
        if choices.is_empty() || choices.iter().any(Resources::is_empty) {
            return Err(AcquireError::Empty);
        }
        let mut events = self.changes.subscribe();
        let waiter = {
            let mut state = self.state.lock().unwrap();
            state.next = state
                .next
                .checked_add(1)
                .expect("lease generation exhausted");
            let id = state.next;
            state
                .waiting
                .insert(id, choices.iter().flatten().cloned().collect());
            Waiter {
                scheduler: self.clone(),
                id,
            }
        };
        loop {
            let mut external_busy = false;
            for (index, keys) in choices.iter().enumerate() {
                {
                    let state = self.state.lock().unwrap();
                    if state.stopped {
                        return Err(AcquireError::Stopped);
                    }
                    if until.is_some_and(|d| Instant::now() >= d) {
                        return Err(AcquireError::Timeout);
                    }
                    if state.blocked(waiter.id, keys) {
                        continue;
                    }
                }
                // The FIFO waiter protects this set locally while OS locks are
                // tried outside the mutex. Never hold a subset across retries.
                let locks = if let Some(root) = self.lock_root.clone() {
                    let keys = keys.clone();
                    match tokio::task::spawn_blocking(move || lock_resources(&root, &keys))
                        .await
                        .map_err(|_| AcquireError::Unavailable)?
                    {
                        Ok(locks) => locks,
                        Err(AcquireError::Busy) => {
                            external_busy = true;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                } else {
                    Vec::new()
                };
                let marker = if let Some(root) = &self.recovery
                    && keys
                        .iter()
                        .any(|k| !matches!(k, ResourceId::Qemu(_) | ResourceId::Network(_)))
                {
                    let path = root.join(format!("{}.json", uuid::Uuid::new_v4()));
                    let keys = keys.clone();
                    Some(
                        tokio::task::spawn_blocking(move || Recovery::publish(path, &keys))
                            .await
                            .map_err(|_| AcquireError::Unavailable)?
                            .map_err(|_| AcquireError::Unavailable)?,
                    )
                } else {
                    None
                };
                let mut state = self.state.lock().unwrap();
                if state.stopped {
                    return Err(AcquireError::Stopped);
                }
                if until.is_some_and(|d| Instant::now() >= d) {
                    return Err(AcquireError::Timeout);
                }
                if state.blocked(waiter.id, keys) {
                    continue;
                }
                state.held.insert(
                    waiter.id,
                    Held {
                        _locks: locks,
                        resources: keys.clone(),
                        runtime: BoardRuntimeState {
                            active_session_id: owner,
                            lease_state: BoardLeaseState::Using,
                            ..Default::default()
                        },
                    },
                );
                return Ok((
                    index,
                    ResourceLease {
                        scheduler: self.clone(),
                        id: waiter.id,
                        marker,
                        active: false,
                    },
                ));
            }
            let Some(deadline) = until else {
                return Err(AcquireError::Busy);
            };
            // File locks in another process cannot notify this watch channel.
            tokio::select! {
                _=tokio::time::sleep_until(deadline)=>return Err(AcquireError::Timeout),
                _=tokio::time::sleep(std::time::Duration::from_millis(100)), if external_busy=>{},
                event=events.changed()=>event.map_err(|_|AcquireError::Stopped)?,
            }
        }
    }
}

/// A completed lease has no hardware claims. Forced termination leaves the
/// original active marker intact until the operator verifies the hardware.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Completion {
    pub session_id: String,
    pub board_id: String,
    pub generation: u64,
    pub reason: String,
    pub ended_at: chrono::DateTime<Utc>,
    pub heartbeat: chrono::DateTime<Utc>,
    pub expires_at: chrono::DateTime<Utc>,
    pub failure: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RecoveryRecord {
    Active(Resources),
    Completed(Completion),
}

impl Completion {
    pub fn pending(root: &std::path::Path) -> anyhow::Result<Vec<(std::path::PathBuf, Self)>> {
        let mut pending = Vec::new();
        if root.try_exists()? {
            for entry in std::fs::read_dir(root)? {
                let path = entry?.path();
                if path.extension().is_some_and(|ext| ext == "json")
                    && let RecoveryRecord::Completed(record) =
                        serde_json::from_slice(&std::fs::read(&path)?)?
                {
                    pending.push((path, record));
                }
            }
        }
        Ok(pending)
    }
}

#[derive(Debug)]
struct Recovery {
    path: std::path::PathBuf,
    preserve: bool,
}
impl Recovery {
    fn publish(path: std::path::PathBuf, keys: &Resources) -> std::io::Result<Self> {
        Self::write(&path, keys)?;
        Ok(Self {
            path,
            preserve: false,
        })
    }

    fn write(path: &std::path::Path, record: &impl serde::Serialize) -> std::io::Result<()> {
        if let Some(root) = path.parent() {
            std::fs::create_dir_all(root)?;
        }
        let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let file = std::fs::File::create_new(&temp)?;
        let pending = Self {
            path: temp,
            preserve: false,
        };
        serde_json::to_writer(&file, record)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&pending.path, path)?;
        #[cfg(unix)]
        if let Some(root) = path.parent() {
            std::fs::File::open(root)?.sync_all()?;
        }
        Ok(())
    }
}
impl Drop for Recovery {
    fn drop(&mut self) {
        if !self.preserve {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A reservation rolls back on cancellation before activation. Once I/O may
/// have started, only confirmed cleanup can make these resources available.
#[derive(Debug)]
pub struct ResourceLease {
    scheduler: ResourceScheduler,
    id: u64,
    marker: Option<Recovery>,
    active: bool,
}

impl ResourceLease {
    pub fn resources(&self) -> Resources {
        self.scheduler.state.lock().unwrap().held[&self.id]
            .resources
            .clone()
    }
    pub fn generation(&self) -> u64 {
        self.id
    }
    pub fn activate(&mut self) {
        self.active = true;
    }
    pub fn releasing(&self) {
        self.update(BoardLeaseState::Releasing, None);
    }
    pub fn quarantine(&self, reason: String) {
        self.update(BoardLeaseState::Error, Some(reason));
    }
    fn update(&self, phase: BoardLeaseState, error: Option<String>) {
        let mut state = self.scheduler.state.lock().unwrap();
        if let Some(held) = state.held.get_mut(&self.id) {
            held.runtime.lease_state = phase;
            if held.runtime.last_release_error.is_none() {
                held.runtime.last_release_error = error;
            }
            held.runtime.updated_at = Utc::now();
            self.scheduler.changes.send_replace(());
        }
    }
    /// Atomically replace this generation's active marker only after physical cleanup.
    pub fn record_completion(
        &mut self,
        root: &std::path::Path,
        record: &Completion,
    ) -> anyhow::Result<std::path::PathBuf> {
        anyhow::ensure!(
            self.active && record.generation == self.id,
            "stale lease completion"
        );
        if record.failure.is_none()
            && let Some(marker) = self.marker.as_mut()
        {
            Recovery::write(&marker.path, record)?;
            marker.preserve = true;
            return Ok(marker.path.clone());
        }
        let path = root.join(format!("{}.json", uuid::Uuid::new_v4()));
        Recovery::write(&path, record)?;
        Ok(path)
    }
    pub fn cleaned(mut self) {
        self.active = false;
    }
}

impl Drop for ResourceLease {
    fn drop(&mut self) {
        if self.active {
            if let Some(marker) = self.marker.as_mut() {
                // Leave the file for diagnosis after process restart.
                marker.preserve = true;
            }
            self.quarantine("owner dropped without confirmed cleanup".into());
            if let Some(held) = self.scheduler.state.lock().unwrap().held.get_mut(&self.id) {
                held.runtime.active_session_id = None;
            }
        } else {
            drop(self.marker.take());
            let held = self.scheduler.state.lock().unwrap().held.remove(&self.id);
            drop(held);
            self.scheduler.changes.send_replace(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[tokio::test]
    async fn only_unconfirmed_hardware_is_quarantined_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let restart = || {
            ResourceScheduler::default()
                .with_recovery(dir.path().into())
                .unwrap()
        };
        let s = restart();
        let (_, mut held) = s
            .acquire("x".into(), vec![keys(&["a"])], None)
            .await
            .unwrap();
        held.activate();
        let (_, mut done) = s
            .acquire("y".into(), vec![keys(&["b"])], None)
            .await
            .unwrap();
        done.activate();
        let now = Utc::now();
        let mut record = Completion {
            session_id: "y".into(),
            board_id: "b".into(),
            generation: done.id + 1,
            reason: "client_released".into(),
            ended_at: now,
            heartbeat: now,
            expires_at: now,
            failure: None,
        };
        assert!(done.record_completion(dir.path(), &record).is_err());
        record.generation = done.id;
        done.record_completion(dir.path(), &record).unwrap();
        done.cleaned();
        drop(held);
        drop(s);
        let s = restart();
        assert!(s.busy(&keys(&["a"])));
        assert!(!s.busy(&keys(&["b"])));
        let backlog = Completion::pending(dir.path()).unwrap();
        assert_eq!(backlog.len(), 1);
        assert_eq!(backlog[0].1.session_id, "y");
    }

    #[tokio::test]
    async fn restored_quarantine_excludes_other_services() {
        let dir = tempfile::tempdir().unwrap();
        let scheduler = || ResourceScheduler {
            lock_root: Some(dir.path().to_owned()),
            ..Default::default()
        };
        let recovery = dir.path().join("recovery");
        let keys = Resources::from([ResourceId::Power("shared".into())]);
        let first = scheduler().with_recovery(recovery.clone()).unwrap();
        let (_, mut lease) = first
            .acquire("old".into(), vec![keys.clone()], None)
            .await
            .unwrap();
        lease.activate();
        drop(lease);
        drop(first);

        let restored = scheduler().with_recovery(recovery.clone()).unwrap();
        let other = scheduler();
        assert!(matches!(
            other
                .acquire("other".into(), vec![keys.clone()], None)
                .await,
            Err(AcquireError::Busy)
        ));
        drop(restored);
        let (_, held) = other
            .acquire("other".into(), vec![keys], None)
            .await
            .unwrap();
        assert!(scheduler().with_recovery(recovery).is_err());
        drop(held);
    }

    #[tokio::test]
    async fn services_cannot_lease_the_same_channel_and_failed_sets_roll_back() {
        let root = tempfile::tempdir().unwrap();
        let service = || ResourceScheduler {
            lock_root: Some(root.path().to_owned()),
            ..Default::default()
        };
        let (a, b) = (service(), service());
        let power = |id: &str| ResourceId::Power(id.into());
        let (_, held) = a
            .acquire("a".into(), vec![[power("z")].into()], None)
            .await
            .unwrap();
        assert_eq!(
            b.acquire("b".into(), vec![[power("a"), power("z")].into()], None)
                .await
                .unwrap_err(),
            AcquireError::Busy
        );
        let (index, alternative) = b
            .acquire(
                "b".into(),
                vec![[power("z")].into(), [power("b")].into()],
                None,
            )
            .await
            .unwrap();
        assert_eq!(index, 1);
        drop(alternative);
        let (_, other) = a
            .acquire("c".into(), vec![[power("a")].into()], None)
            .await
            .unwrap();
        drop((held, other));
        b.acquire("b".into(), vec![[power("a"), power("z")].into()], None)
            .await
            .unwrap();
    }
    fn keys(ids: &[&str]) -> Resources {
        ids.iter()
            .map(|id| ResourceId::Board(id.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn shared_resource_contention_does_not_grant_ownership() {
        let scheduler = ResourceScheduler::default();
        let mut owner = keys(&["a"]);
        let mut peer = keys(&["b"]);
        let shared = ResourceId::UnidentifiedCustomPower;
        owner.insert(shared.clone());
        peer.insert(shared);
        let (_, mut lease) = scheduler
            .acquire("session-a".into(), vec![owner.clone()], None)
            .await
            .unwrap();
        lease.activate();
        let inventory = || {
            scheduler.inventory_states(vec![
                ("a".into(), owner.clone()),
                ("b".into(), peer.clone()),
            ])
        };
        let states = inventory();
        assert!(!states["a"].shared_resource_busy);
        assert_eq!(states["a"].active_session_id.as_deref(), Some("session-a"));
        assert!(states["b"].shared_resource_busy);
        assert_eq!(states["b"].lease_state, BoardLeaseState::Using);
        assert!(states["b"].active_session_id.is_none());
        lease.cleaned();
        let states = inventory();
        assert!(!states["b"].shared_resource_busy);
        assert_eq!(states["b"].lease_state, BoardLeaseState::Idle);
    }

    #[tokio::test]
    async fn contention_is_fifo_and_cancel_drops_only_the_waiter() {
        let scheduler = ResourceScheduler::default();
        let acquire =
            |ids: &[&str], until| scheduler.acquire("client".into(), vec![keys(ids)], until);
        let (_, mut a) = acquire(&["a", "probe"], None).await.unwrap();
        a.activate();
        let deadline = Some(Instant::now() + Duration::from_secs(60));
        let mut first = Box::pin(acquire(&["probe", "b"], deadline));
        tokio::select! {biased; _=&mut first=>panic!(), _=std::future::ready(())=>{}}
        assert_eq!(acquire(&["b"], None).await.unwrap_err(), AcquireError::Busy);
        let (_, c) = acquire(&["c"], None).await.unwrap();
        drop(first);
        let (_, b) = acquire(&["b"], None).await.unwrap();
        drop((b, c));
        let old = a.generation();
        a.releasing();
        assert_eq!(
            acquire(&["probe"], None).await.unwrap_err(),
            AcquireError::Busy
        );
        a.cleaned();
        let (_, next) = acquire(&["probe"], deadline).await.unwrap();
        assert!(next.generation() > old);
    }

    #[tokio::test]
    async fn cleanup_failure_retains_all_keys_and_first_error() {
        let s = ResourceScheduler::default();
        let (_, mut lease) = s
            .acquire("one".into(), vec![keys(&["board", "relay"])], None)
            .await
            .unwrap();
        lease.activate();
        lease.quarantine("first".into());
        drop(lease);
        assert!(s.busy(&keys(&["relay"])));
        let state = s.board_states(["board".into()].into_iter());
        assert_eq!(state["board"].last_release_error.as_deref(), Some("first"));
        assert_eq!(
            s.acquire("two".into(), vec![keys(&["relay"])], Some(Instant::now()))
                .await
                .unwrap_err(),
            AcquireError::Timeout
        );
        assert!(s.state.lock().unwrap().waiting.is_empty());
    }
}
