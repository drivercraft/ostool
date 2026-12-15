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
    state: Arc<Mutex<State>>,
    changes: watch::Sender<()>,
}

impl Default for ResourceScheduler {
    fn default() -> Self {
        Self {
            lock_root: None,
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
                            active_session_id: Some(owner),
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

/// A reservation rolls back on cancellation before activation. Once I/O may
/// have started, only confirmed cleanup can make these resources available.
#[derive(Debug)]
pub struct ResourceLease {
    scheduler: ResourceScheduler,
    id: u64,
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
    pub fn cleaned(mut self) {
        self.active = false;
    }
}

impl Drop for ResourceLease {
    fn drop(&mut self) {
        if self.active {
            self.quarantine("owner dropped without confirmed cleanup".into());
        } else {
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
