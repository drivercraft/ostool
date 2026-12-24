//! State owned by one hardware controller. Each deployment supplies its own
//! authentication, persistence and cleanup policy to the shared session actor.
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Deref,
    sync::Arc,
    time::Duration,
};

use anyhow::Context;
use ostool_core::{
    resource::{BoardPowerStatusSnapshot, BoardRuntimeState, BoardRuntimeStatusSnapshot},
    scheduler::ResourceScheduler,
};
use tokio::sync::{Mutex, RwLock};

use crate::{
    BoardConfig, PowerManagementConfig,
    board_pool::{
        BoardAllocationStatus, BoardAllocationWithIdStatus as AllocationError, candidates,
    },
    persistence::{
        Database,
        boards::BoardStore,
        dtbs::{DtbStore, board_preset_dtb_name},
        leases::{Admission, Decision},
    },
    policy::SessionPolicy,
    serial::ports::BoardPorts,
    session::{Session, SessionState, SessionStopReason},
    virtual_qemu::VirtualBoardManager,
};

pub enum Storage {
    Local(Database),
    Lab(
        Database,
        Arc<dyn crate::persistence::leases::LeaseLifecycle>,
    ),
}

#[derive(Clone)]
pub struct Runtime {
    /// Attach after cloning state for the workers, so they cannot own the
    /// handles that cancel them when the last external runtime is dropped.
    pub workers: Arc<tokio::task::JoinSet<()>>,
    pub database: Database,
    pub uploads: crate::uploads::Uploads,
    pub admission_gate: Arc<Mutex<()>>,
    pub session_files: crate::persistence::files::SessionFileStore,
    pub ota: crate::ota::OtaStore,
    pub policy: SessionPolicy,
    pub loader_registry: ostool_core::loader::LoaderRegistry,
    pub scheduler: ResourceScheduler,
    pub jobs: ostool_core::job::Jobs,
    pub serial_manager: ostool_serial::SerialManager,
    pub tftp_manager: Arc<RwLock<Arc<dyn crate::tftp::service::TftpManager>>>,
    pub virtual_boards: VirtualBoardManager,
    pub(crate) completions: crate::release::Completions,
    pub history: crate::persistence::leases::LeaseStore,
    pub board_store: BoardStore,
    pub dtb_store: DtbStore,
    pub boards: Arc<RwLock<BTreeMap<String, BoardConfig>>>,
    pub sessions: Arc<RwLock<BTreeMap<String, Arc<SessionState>>>>,
    pub board_inventory_gate: Arc<Mutex<()>>,
    pub admin_events: crate::admin_events::AdminEvents,
    pub admin_power: crate::admin_power::AdminPower,
    pub data_dir: std::path::PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchSessionError {
    NotFound,
    Releasing,
}

pub struct ReleaseJob {
    pub session: Arc<SessionState>,
    pub reason: SessionStopReason,
}

#[async_trait::async_trait]
pub trait SessionHost: Clone + Deref<Target = Runtime> + Send + Sync + 'static {
    const RETRY_DELAY: Duration = if cfg!(test) {
        Duration::from_millis(100)
    } else {
        Duration::from_secs(5)
    };

    async fn create_session(
        &self,
        board_type: &str,
        required_tags: &[String],
        client_name: Option<String>,
    ) -> Result<Session, BoardAllocationStatus> {
        admit(
            self,
            board_type,
            None,
            required_tags,
            client_name,
            None,
            None,
        )
        .await
        .map_err(|status| match status {
            AllocationError::BoardTypeNotFound => BoardAllocationStatus::BoardTypeNotFound,
            AllocationError::AccessDenied | AllocationError::NoAvailableBoard => {
                BoardAllocationStatus::NoAvailableBoard
            }
            AllocationError::DatabaseUnavailable => BoardAllocationStatus::DatabaseUnavailable,
            AllocationError::BoardNotFound | AllocationError::BoardTypeMismatch { .. } => {
                unreachable!("board ID errors are impossible without a requested board ID")
            }
        })
    }

    async fn create_session_with_board_id(
        &self,
        board_type: &str,
        board_id: &str,
        required_tags: &[String],
        client_name: Option<String>,
    ) -> Result<Session, AllocationError> {
        admit(
            self,
            board_type,
            Some(board_id),
            required_tags,
            client_name,
            None,
            None,
        )
        .await
    }

    fn release_failed(&self, _snapshot: &Session) {}
    fn released(&self, _snapshot: &Session) {}
}

impl Runtime {
    pub fn background_tasks<T: crate::admin_events::EventSource>(
        state: T,
    ) -> tokio::task::JoinSet<()> {
        let mut tasks = tokio::task::JoinSet::new();
        if !state.policy.is_local() {
            tasks.spawn(state.loader_registry.clone().run_deadlines());
        }
        state.admin_events.clone().start(state, &mut tasks);
        tasks
    }

    pub(crate) async fn blocked_boards(
        &self,
        boards: &[BoardConfig],
    ) -> Result<BTreeSet<String>, sqlx::Error> {
        let mut blocked = self.blocked_by_dtb(boards).await?;
        blocked.extend(self.completions.blocked_boards());
        Ok(blocked)
    }

    async fn blocked_by_dtb(
        &self,
        boards: &[BoardConfig],
    ) -> Result<BTreeSet<String>, sqlx::Error> {
        let names: Vec<_> = boards.iter().filter_map(board_preset_dtb_name).collect();
        let mut blocked = BTreeSet::new();
        if names.is_empty() {
            return Ok(blocked);
        }
        let disabled = self.dtb_store.disabled_names(&names).await?;
        blocked.extend(
            boards
                .iter()
                .filter(|board| {
                    board_preset_dtb_name(board).is_some_and(|name| disabled.contains(name))
                })
                .map(|board| board.id.clone()),
        );
        Ok(blocked)
    }

    async fn filter_dtbs(&self, choices: &mut Vec<BoardConfig>) -> Result<(), AllocationError> {
        let blocked = self.blocked_by_dtb(choices).await.map_err(|error| {
            log::error!("failed to read DTB availability: {error:#}");
            AllocationError::DatabaseUnavailable
        })?;
        choices.retain(|board| !blocked.contains(&board.id));
        Ok(())
    }

    pub async fn new(
        policy: SessionPolicy,
        scheduler: ResourceScheduler,
        storage: Storage,
        mut virtual_boards: VirtualBoardManager,
        tftp_manager: Arc<dyn crate::tftp::service::TftpManager>,
        data_dir: std::path::PathBuf,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            policy.heartbeat_ttl > chrono::Duration::zero(),
            "heartbeat TTL must be positive"
        );
        let (database, lifecycle) = match storage {
            Storage::Local(db) => (db, None),
            Storage::Lab(db, hooks) => (db, Some(hooks)),
        };
        let ota = crate::ota::OtaStore::open(database.clone(), lifecycle.is_some()).await?;
        let history = crate::persistence::leases::LeaseStore::new(database.clone(), lifecycle);
        let session_files = crate::persistence::files::SessionFileStore::new(database.clone());
        let tftp_manager: Arc<dyn crate::tftp::service::TftpManager> = Arc::new(
            crate::tftp::service::DatabaseTftpManager::new(tftp_manager, session_files.clone()),
        );
        let events = crate::admin_events::AdminEvents::default();
        let completions = crate::release::Completions::start(
            history.clone(),
            events.clone(),
            data_dir.join("recovery"),
        )
        .await?;
        let board_store = BoardStore::new(database.clone());
        let dtb_store = DtbStore::new(database.clone());
        let boards = board_store.load_all().await?;
        let admin_power = crate::admin_power::AdminPower::load(&database).await?;
        virtual_boards.set_events(events.clone());
        if virtual_boards.enabled() {
            for board in boards.values() {
                if let PowerManagementConfig::Qemu { virtual_device_id } = &board.power_management {
                    let mac_address = board
                        .network_identity
                        .as_ref()
                        .expect("validated QEMU boards have a MAC")
                        .mac_address;
                    virtual_boards
                        .ensure_device(virtual_device_id, mac_address)
                        .await
                        .with_context(|| {
                            format!("failed to restore virtual device for board `{}`", board.id)
                        })?;
                }
            }
        }
        let serial_manager = ostool_serial::SerialManager::new(Arc::new(
            crate::serial::backend::ServerSerialBackend {
                virtual_boards: virtual_boards.clone(),
            },
        ));

        let mut serial_snapshot = serial_manager.subscribe();
        let serial_events = events.clone();
        tokio::spawn(async move {
            while serial_snapshot.changed().await.is_ok() {
                serial_events.invalidate(&["serial_manager"]);
            }
        });
        let loader_events = events.clone();
        let loader_registry = ostool_core::loader::LoaderRegistry::on_change(move || {
            loader_events.invalidate(&["loaders"])
        });
        Ok(Self {
            workers: Arc::default(),
            database,
            ota,
            uploads: Default::default(),
            admission_gate: Default::default(),
            session_files,
            tftp_manager: Arc::new(RwLock::new(tftp_manager)),
            loader_registry,
            policy,
            scheduler,
            serial_manager,
            virtual_boards,
            completions,
            history,
            board_store,
            dtb_store,
            boards: Arc::new(RwLock::new(boards)),
            jobs: Default::default(),
            sessions: Default::default(),
            board_inventory_gate: Default::default(),
            admin_events: events,
            admin_power,
            data_dir,
        })
    }

    pub(crate) fn invalidate(&self, topics: &[&'static str]) {
        self.admin_events.invalidate(topics)
    }

    pub async fn board_power_status(&self, board_id: &str) -> Option<BoardPowerStatusSnapshot> {
        let board = self.boards.read().await.get(board_id).cloned()?;
        if let PowerManagementConfig::Qemu { virtual_device_id } = &board.power_management {
            let snapshot = self.virtual_boards.snapshot(virtual_device_id).await;
            return Some(BoardPowerStatusSnapshot {
                available: snapshot.is_some(),
                powered: snapshot.as_ref().map(|snapshot| snapshot.powered),
                last_action: None,
                updated_at: None,
            });
        }
        Some(BoardPowerStatusSnapshot {
            available: false,
            powered: None,
            last_action: None,
            updated_at: None,
        })
    }

    /// Only the lease owned by this board can be a target for mutations.
    pub async fn board_runtime_status(&self, board_id: &str) -> Option<BoardRuntimeStatusSnapshot> {
        if !self.boards.read().await.contains_key(board_id) {
            return None;
        }
        let mut states = self
            .scheduler
            .board_states(std::iter::once(board_id.to_owned()));
        self.completions.annotate(&mut states);
        states.remove(board_id)
    }

    /// The caller holds the inventory gate across validation and publication.
    pub async fn save_board_locked(
        &self,
        board: &BoardConfig,
        previous: Option<&str>,
    ) -> anyhow::Result<i64> {
        self.save_board_locked_with_revision(board, previous, None)
            .await
    }

    pub async fn save_board_locked_with_revision(
        &self,
        board: &BoardConfig,
        previous: Option<&str>,
        expected_revision: Option<i64>,
    ) -> anyhow::Result<i64> {
        self.prepare_board_serial_exclusions(board, previous)
            .await?;
        let result = match previous {
            Some(id) => {
                self.board_store
                    .replace_board_if_revision(id, board, expected_revision)
                    .await
            }
            None => self.board_store.insert_board(board).await,
        };
        let revision = match result {
            Ok(revision) => revision,
            Err(error) => {
                self.refresh_serial_exclusions().await?;
                return Err(error);
            }
        };
        let mut boards = self.boards.write().await;
        if let Some(id) = previous {
            boards.remove(id);
        }
        boards.insert(board.id.clone(), board.clone());
        Ok(revision)
    }

    pub async fn dtb_in_use(&self, name: &str) -> bool {
        self.sessions
            .read()
            .await
            .values()
            .any(|s| board_preset_dtb_name(s.board()) == Some(name))
    }

    pub async fn rename_dtb_locked(
        &self,
        current: &str,
        target: &str,
        content: Option<&[u8]>,
    ) -> anyhow::Result<Option<(crate::DtbFile, Vec<String>)>> {
        let Some(file) = self
            .dtb_store
            .rename_with_content(current, target, content)
            .await?
        else {
            return Ok(None);
        };
        let mut changed = Vec::new();
        if current != target {
            let mut boards = self.boards.write().await;
            for board in boards.values_mut() {
                if let crate::config::BootConfig::Uboot(profile) = &mut board.boot
                    && profile.dtb_name.as_deref() == Some(current)
                {
                    profile.dtb_name = Some(target.to_owned());
                    changed.push(board.id.clone());
                }
            }
        }
        Ok(Some((file, changed)))
    }

    pub async fn refresh_serial_exclusions(&self) -> anyhow::Result<()> {
        let selectors = self
            .boards
            .read()
            .await
            .values()
            .filter(|b| !b.disabled)
            .filter_map(|b| crate::serial::backend::relay_selector(&b.power_management))
            .collect();
        self.serial_manager.exclude(selectors).await?;
        Ok(())
    }

    async fn prepare_board_serial_exclusions(
        &self,
        board: &BoardConfig,
        replaced: Option<&str>,
    ) -> anyhow::Result<()> {
        let boards = self.boards.read().await;
        let mut selectors: Vec<_> = boards
            .iter()
            .filter(|(id, b)| Some(id.as_str()) != replaced && !b.disabled)
            .filter_map(|(_, b)| crate::serial::backend::relay_selector(&b.power_management))
            .collect();
        if !board.disabled {
            selectors.extend(crate::serial::backend::relay_selector(
                &board.power_management,
            ));
        }
        drop(boards);
        self.serial_manager.exclude(selectors).await?;
        Ok(())
    }

    pub async fn reserve_power_serial(
        &self,
        power: &PowerManagementConfig,
    ) -> anyhow::Result<Option<ostool_serial::PortReservation>> {
        if let PowerManagementConfig::ZhongshengRelay(relay) = power {
            let locator = crate::serial::backend::locator_for_key(&relay.key)?;
            return Ok(Some(self.serial_manager.reserve(locator).await?));
        }
        Ok(None)
    }

    pub async fn cleanup_expired_sessions(&self) -> anyhow::Result<Vec<String>> {
        let sessions = self
            .sessions
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut expired_ids = Vec::new();

        let mut checkpoints = Vec::with_capacity(sessions.len());
        for session in &sessions {
            let snapshot = session.snapshot().await;
            if session.expire_if_due() {
                expired_ids.push(snapshot.id.clone());
            }
            checkpoints.push(snapshot);
        }

        if self.history.touch_leases(&checkpoints).await? > 0 {
            self.admin_events
                .invalidate(&["sessions", "session_history"]);
        }
        Ok(expired_ids)
    }

    pub async fn complete_session_release(
        &self,
        board_id: &str,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let mut sessions = self.sessions.write().await;
        let session = sessions
            .get(session_id)
            .context("session missing during cleanup")?;
        anyhow::ensure!(
            session.board().id == board_id && session.is_releasing(),
            "invalid session release"
        );
        session.finish_release()?;
        sessions.remove(session_id);
        self.invalidate(&["sessions", "runtimes"]);
        Ok(())
    }

    /// Read-only status also reflects contention on shared hardware.
    pub(crate) async fn runtime_snapshots(
        &self,
        board_id: Option<&str>,
    ) -> anyhow::Result<BTreeMap<String, BoardRuntimeState>> {
        let boards: Vec<_> = {
            let inventory = self.boards.read().await;
            match board_id {
                Some(id) => inventory.get(id).cloned().into_iter().collect(),
                None => inventory.values().cloned().collect(),
            }
        };
        let scheduler = self.scheduler.clone();
        let mut states = tokio::task::spawn_blocking(move || {
            let ports = BoardPorts::default();
            let inventory = boards
                .into_iter()
                .map(|board| {
                    let resources = ports.board_resources(&board);
                    (board.id, resources)
                })
                .collect();
            scheduler.inventory_states(inventory)
        })
        .await?;
        self.completions.annotate(&mut states);
        Ok(states)
    }

    pub async fn shutdown(&self) {
        if let Err(error) = self.shutdown_sessions().await {
            log::error!("service shutdown failed: {error:#}");
        }
        self.virtual_boards.shutdown().await;
    }

    pub async fn shutdown_sessions(&self) -> anyhow::Result<()> {
        self.scheduler.stop();
        self.jobs.cancel_all();
        let sessions = self.sessions.read().await.clone();
        for session in sessions.values() {
            session.request_stop(SessionStopReason::ServerShutdown);
        }
        let timeout = crate::release::RELEASE_COMPLETION_TIMEOUT;
        tokio::time::timeout(timeout, async {
            for id in sessions.keys() {
                self.wait_for_session_removed(id, timeout).await?;
            }
            self.scheduler.drained().await;
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("shutdown timed out waiting for hardware cleanup")?
    }

    /// Resolve aliases and check relay holds against the same discovery snapshot.
    pub(crate) async fn maintenance_resources(
        &self,
        board: BoardConfig,
    ) -> anyhow::Result<Option<(BoardConfig, ostool_core::scheduler::Resources)>> {
        let power = self.admin_power.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let ports = BoardPorts::default();
            if power.is_busy_with_ports(&board.power_management, &ports) {
                return None;
            }
            let resources = ports.board_resources(&board);
            Some((board, resources))
        })
        .await?)
    }

    pub async fn power_off_all_boards_on_startup(&self) -> Vec<(String, String)> {
        self.admin_power.release_interrupted_contacts(self).await;
        if self.policy.startup == crate::policy::PowerPolicy::Preserve {
            return Vec::new();
        }
        let boards: Vec<_> = self.boards.read().await.values().cloned().collect();
        let mut failures = Vec::new();
        for board in boards {
            let reset = board.reset_command.is_some();
            let managed = !matches!(board.power_management, PowerManagementConfig::Manual);
            if !reset && !managed {
                continue;
            }
            let id = board.id.clone();
            let result = async {
                let Some((board, resources)) = self.maintenance_resources(board).await? else {
                    // The relay hold already prevents admission. A skipped reset
                    // must also block the board after that contact is released.
                    anyhow::ensure!(!reset, "board restore skipped while relay awaits recovery");
                    return Ok(());
                };
                let mut lease = self.scheduler.maintenance(resources).await?;
                lease.activate();
                let outcome = async {
                    if managed {
                        self.recover_board_power(&board).await?;
                    }
                    self.restore_board(&board).await
                }
                .await;
                if let Err(error) = outcome {
                    lease.quarantine(error.to_string());
                    return Err(error);
                }
                lease.cleaned();
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(err) = result {
                self.scheduler.block_board(id.clone(), err.to_string());
                failures.push((id, err.to_string()));
            }
        }
        failures
    }

    pub(crate) async fn restore_board(&self, board: &BoardConfig) -> anyhow::Result<()> {
        let Some(command) = board.reset_command.as_deref() else {
            return Ok(());
        };
        let result = crate::process::run_admin_shell_command(command).await;
        result.map_err(|_| anyhow::anyhow!("设备恢复命令执行失败"))
    }

    pub async fn board_summaries(
        &self,
    ) -> anyhow::Result<Vec<crate::api::models::AdminBoardSummary>> {
        use crate::api::models::AdminBoardSummary;
        let mut boards: Vec<_> =
            match tokio::time::timeout(Duration::from_secs(2), self.board_store.records()).await {
                Ok(Ok(records)) => records
                    .into_iter()
                    .map(|record| {
                        let mut summary = AdminBoardSummary::from_board(
                            &record.config,
                            Some((record.created_at, record.updated_at)),
                        );
                        summary.revision = record.revision;
                        summary.dtb_disabled = record.dtb_disabled.or(summary.dtb_disabled);
                        summary
                    })
                    .collect(),
                error => {
                    log::warn!("failed to load inventory metadata: {error:?}");
                    // Keep the inventory visible, but never report an unverified DTB as enabled.
                    self.boards
                        .read()
                        .await
                        .values()
                        .map(|board| AdminBoardSummary::from_board(board, None))
                        .collect()
                }
            };
        let boards = tokio::task::spawn_blocking(move || {
            BoardPorts::default().resolve_list(&mut boards);
            boards
        })
        .await
        .map_err(anyhow::Error::from)?;
        Ok(boards)
    }

    pub async fn board_detail(&self, board_id: &str) -> anyhow::Result<Option<(BoardConfig, i64)>> {
        let Some(record) = self.board_store.record(board_id).await? else {
            return Ok(None);
        };
        let mut board = record.config;
        if let Some(mut serial) = board.serial {
            let resolved = tokio::task::spawn_blocking(move || {
                BoardPorts::default().resolve_serial(&mut serial);
                serial
            })
            .await
            .map_err(anyhow::Error::from)?;
            board.serial = Some(resolved);
        }
        Ok(Some((board, record.revision)))
    }

    pub async fn get_session(&self, session_id: &str) -> Option<Session> {
        let session = self.sessions.read().await.get(session_id).cloned()?;
        Some(session.snapshot().await)
    }

    pub async fn session_board(&self, session_id: &str) -> Option<BoardConfig> {
        let session = self.sessions.read().await.get(session_id).cloned()?;
        Some(session.board().clone())
    }

    pub async fn session_state(&self, session_id: &str) -> Option<Arc<SessionState>> {
        self.sessions.read().await.get(session_id).cloned()
    }

    pub async fn heartbeat_session(&self, session_id: &str) -> Result<Session, TouchSessionError> {
        let session = self
            .sessions
            .read()
            .await
            .get(session_id)
            .cloned()
            .ok_or(TouchSessionError::NotFound)?;
        if session.is_releasing() {
            return Err(TouchSessionError::Releasing);
        }
        let snapshot = session.heartbeat().await;
        if session.is_stop_requested() {
            return Err(TouchSessionError::Releasing);
        }
        if let Err(error) = self.history.touch_lease(&snapshot).await {
            log::warn!("failed to persist lease heartbeat: {error:#}");
        }
        Ok(snapshot)
    }

    pub async fn remove_session(&self, session_id: &str) -> anyhow::Result<Option<Session>> {
        let snapshot = self
            .request_session_stop(session_id, SessionStopReason::ApiDelete)
            .await;
        if snapshot.is_none() {
            return Ok(None);
        }
        self.wait_for_session_removed(session_id, crate::release::RELEASE_COMPLETION_TIMEOUT)
            .await?;
        Ok(snapshot)
    }

    pub async fn request_session_stop(
        &self,
        session_id: &str,
        reason: SessionStopReason,
    ) -> Option<Session> {
        let session = self.sessions.read().await.get(session_id).cloned()?;
        session.request_stop(reason);
        Some(session.snapshot().await)
    }

    pub async fn wait_for_session_removed(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> anyhow::Result<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if !self.sessions.read().await.contains_key(session_id) {
                return Ok(());
            }

            if tokio::time::Instant::now() >= deadline {
                anyhow::bail!("timed out waiting for session `{session_id}` removal");
            }

            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

// Dropping the HTTP request while history is being committed must not orphan
// a session or cancel an in-flight database commit.
struct PendingSession(Option<Arc<SessionState>>);
impl Drop for PendingSession {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            session.request_stop(SessionStopReason::Dropped);
        }
    }
}

pub async fn admit(
    host: &impl SessionHost,
    board_type: &str,
    board_id: Option<&str>,
    required_tags: &[String],
    client_name: Option<String>,
    access: Option<Box<dyn Admission>>,
    deadline: Option<tokio::time::Instant>,
) -> Result<Session, AllocationError> {
    use AllocationError::NoAvailableBoard;
    let id = uuid::Uuid::new_v4().to_string();
    let (board, lease, admission, inventory) = loop {
        if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
            return Err(NoAvailableBoard);
        }
        let mut choices = {
            let boards = host.boards.read().await;
            candidates(&boards, board_type, board_id.map(str::trim), required_tags)?
        };
        if let Some(policy) = &access {
            choices.retain(|board| policy.eligible(&board.id));
            if choices.is_empty() {
                return Err(AllocationError::AccessDenied);
            }
        }
        host.filter_dtbs(&mut choices).await?;
        if choices.is_empty() {
            return Err(NoAvailableBoard);
        }
        let pending = host.completions.blocked_boards();
        let waiting: BTreeSet<_> = choices
            .extract_if(.., |board| pending.contains(&board.id))
            .map(|board| board.id)
            .collect();
        let policy = host.clone();
        let (mut choices, sets) = tokio::task::spawn_blocking(move || {
            let ports = BoardPorts::default();
            choices.retain(|board| {
                !policy
                    .admin_power
                    .is_busy_with_ports(&board.power_management, &ports)
            });
            let sets = choices
                .iter()
                .map(|board| ports.board_resources(board))
                .collect();
            (choices, sets)
        })
        .await
        .map_err(|_| NoAvailableBoard)?;
        if choices.is_empty() {
            if waiting.is_empty() {
                return Err(NoAvailableBoard);
            }
            let end = deadline.ok_or(AllocationError::DatabaseUnavailable)?;
            tokio::time::timeout_at(end, host.completions.wait_for_any(&waiting))
                .await
                .map_err(|_| NoAvailableBoard)?;
            continue;
        }
        // A pending board can become available before a busy alternative.
        let reservation = tokio::select! {
            biased;
            result = host.scheduler.acquire(id.clone(), sets, deadline) => result,
            _ = host.completions.wait_for_any(&waiting),
                if !waiting.is_empty() && deadline.is_some() => continue,
        };
        let (index, lease) = reservation.map_err(|error| {
            if matches!(error, ostool_core::scheduler::AcquireError::Unavailable) {
                log::error!("failed to reserve hardware: {error}");
            }
            NoAvailableBoard
        })?;
        let board = choices.swap_remove(index);
        // Waiting for a busy device must never prevent inventory changes.
        let admission = if access.is_some() {
            Some(host.admission_gate.clone().lock_owned().await)
        } else {
            None
        };
        let inventory = host.board_inventory_gate.clone().lock_owned().await;
        if host.completions.pending(&board.id) {
            // A cleanup completed while we were queued. Rebuild the candidate set.
            continue;
        }
        let unchanged = host.boards.read().await.get(&board.id) == Some(&board);
        if unchanged {
            let mut selected = vec![board];
            host.filter_dtbs(&mut selected).await?;
            if let Some(board) = selected.pop() {
                let power = host.admin_power.clone();
                let reserved = lease.resources();
                let verified = tokio::task::spawn_blocking(move || {
                    let ports = BoardPorts::default();
                    (!power.is_busy_with_ports(&board.power_management, &ports)
                        && ports.board_resources(&board) == reserved)
                        .then_some(board)
                })
                .await
                .map_err(|_| NoAvailableBoard)?;
                if let Some(board) = verified {
                    break (board, lease, admission, inventory);
                }
            }
        }
        // The candidate or physical binding changed while queued. Rebuild the
        // complete set without holding any part of the obsolete reservation.
        drop((inventory, admission, lease));
        let Some(end) = deadline else {
            return Err(NoAvailableBoard);
        };
        tokio::time::sleep_until(end.min(tokio::time::Instant::now() + Duration::from_millis(10)))
            .await;
    };
    let host = host.clone();
    let (info, mut pending) = tokio::spawn(async move {
        let _admission = admission;
        let _inventory = inventory;
        if host.scheduler.is_stopped() || deadline.is_some_and(|d| tokio::time::Instant::now() >= d)
        {
            return Err(NoAvailableBoard);
        }
        let mut info = Session::with_ttl(
            id.clone(),
            board.id.clone(),
            client_name,
            host.policy.heartbeat_ttl,
        );
        let decision = host
            .history
            .admit(&info, &board, access.as_deref())
            .await
            .map_err(|error| {
                log::error!("failed to record lease allocation: {error:#}");
                AllocationError::DatabaseUnavailable
            })?;
        let Decision::Granted(expires) = decision else {
            return Err(AllocationError::AccessDenied);
        };
        if let Some(end) = expires {
            info.expires_at = info.expires_at.min(end);
        }
        let mut sessions = host.sessions.write().await;
        let session = SessionState::start_actor(info.clone(), board, host.clone());
        session.install_lease(lease);
        if let Some(end) = expires {
            session.bind_rental_deadline(end).await;
        }
        sessions.insert(id, session.clone());
        let pending = PendingSession(Some(session));
        drop(sessions);
        host.invalidate(&["sessions", "runtimes", "session_history"]);
        if host.scheduler.is_stopped() || deadline.is_some_and(|d| tokio::time::Instant::now() >= d)
        {
            return Err(NoAvailableBoard);
        }
        Ok((info, pending))
    })
    .await
    .map_err(|_| NoAvailableBoard)??;
    pending.0.take();
    Ok(info)
}
