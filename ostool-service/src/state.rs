use std::{collections::BTreeMap, future::Future, path::PathBuf, sync::Arc, time::Duration};

use crate::policy::{PowerPolicy, SessionPolicy};
use anyhow::Context;

use ostool_core::{resource::board_resources, scheduler::ResourceScheduler};
use tokio::sync::{Mutex, RwLock, mpsc};

use crate::{
    board_pool::{BoardAllocationStatus, BoardAllocationWithIdStatus, candidates},
    board_store::fs::FileBoardStore,
    config::{BoardConfig, PowerManagementConfig, ServerConfig},
    dtb_store::DtbStore,
    loader::LoaderRegistry,
    ota::OtaStore,
    power::{PowerAction, PowerActionError, execute_power_action_for_board},
    session::{Session, SessionState, SessionStopReason},
    tftp::service::TftpManager,
    virtual_qemu::VirtualBoardManager,
};

const RELEASE_RETRY_ATTEMPTS: usize = 3;
const RELEASE_RETRY_DELAY: Duration = Duration::from_millis(200);
const RELEASE_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
const RELEASE_COMPLETION_TIMEOUT: Duration = Duration::from_secs(12);
#[cfg(not(test))]
const RELEASE_RECOVERY_RETRY_DELAY: Duration = Duration::from_secs(5);
#[cfg(test)]
const RELEASE_RECOVERY_RETRY_DELAY: Duration = Duration::from_millis(100);
const ZHONGSHENG_RELEASE_SETTLE_DELAY: Duration = Duration::from_secs(10);

pub use ostool_core::resource::{
    BoardLeaseState, BoardPowerStatusSnapshot, BoardRuntimeState, BoardRuntimeStatusSnapshot,
};

#[derive(Debug, Clone)]
struct ReleaseJob {
    session: Arc<SessionState>,
    reason: SessionStopReason,
}

fn release_settle_delay(board: &BoardConfig) -> Option<Duration> {
    match board.power_management {
        // Zhongsheng relay boards need a short settle window after power-off
        // before we consider the session fully released.
        PowerManagementConfig::ZhongshengRelay(_) => Some(ZHONGSHENG_RELEASE_SETTLE_DELAY),
        _ => None,
    }
}

#[derive(Clone)]
pub struct AppState {
    pub(crate) local: bool,
    pub jobs: ostool_core::job::Jobs,
    pub(crate) policy: SessionPolicy,
    pub serial_manager: ostool_serial::SerialManager,
    pub admin_events: crate::admin_events::AdminEvents,
    pub admin_power: crate::admin_power::AdminPower,
    pub config_path: Arc<PathBuf>,
    pub config: Arc<RwLock<ServerConfig>>,
    pub boards: Arc<RwLock<BTreeMap<String, BoardConfig>>>,
    pub scheduler: ResourceScheduler,
    pub sessions: Arc<RwLock<BTreeMap<String, Arc<SessionState>>>>,
    pub loader_registry: LoaderRegistry,
    pub ota: OtaStore,
    pub virtual_boards: VirtualBoardManager,
    pub(crate) board_inventory_gate: Arc<Mutex<()>>,
    pub board_store: Arc<FileBoardStore>,
    pub dtb_store: Arc<DtbStore>,
    pub tftp_manager: Arc<RwLock<Arc<dyn TftpManager>>>,
    release_tx: mpsc::UnboundedSender<ReleaseJob>,
}

pub async fn build_app_state(
    config_path: PathBuf,
    config: ServerConfig,
    tftp_manager: Arc<dyn TftpManager>,
) -> anyhow::Result<AppState> {
    build_with_policy(config_path, config, tftp_manager, SessionPolicy::LAB).await
}

pub(crate) async fn build_with_policy(
    config_path: PathBuf,
    config: ServerConfig,
    tftp_manager: Arc<dyn TftpManager>,
    policy: SessionPolicy,
) -> anyhow::Result<AppState> {
    anyhow::ensure!(
        policy.heartbeat_ttl > chrono::Duration::zero(),
        "heartbeat TTL must be positive"
    );
    let board_store = Arc::new(FileBoardStore::new(config.board_dir.clone()));
    board_store.ensure_dir().await?;
    let dtb_store = Arc::new(DtbStore::new(config.dtb_dir.clone()));
    dtb_store.ensure_dir().await?;
    let boards = board_store.load_all().await?;

    let (release_tx, release_rx) = mpsc::unbounded_channel();

    let admin_events = crate::admin_events::AdminEvents::default();
    let local = matches!(policy.deployment, crate::policy::Deployment::Local);
    let ota = if local {
        OtaStore::inactive(&config.data_dir)
    } else {
        OtaStore::open(&config.data_dir)?
    };
    let scheduler = if cfg!(test) {
        ResourceScheduler::default()
    } else if local {
        ResourceScheduler::machine()?.with_recovery(config.data_dir.join("recovery"))?
    } else {
        ResourceScheduler::machine()?
    };
    let mut virtual_boards = VirtualBoardManager::new(config.virtual_qemu.clone());
    virtual_boards.set_events(admin_events.clone());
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
    let serial_manager =
        ostool_serial::SerialManager::new(Arc::new(crate::serial::backend::ServerSerialBackend {
            virtual_boards: virtual_boards.clone(),
        }));
    let state = AppState {
        local,
        jobs: Default::default(),
        policy,
        serial_manager,
        admin_events: admin_events.clone(),
        admin_power: crate::admin_power::AdminPower::default(),
        config_path: Arc::new(config_path),
        config: Arc::new(RwLock::new(config)),
        boards: Arc::new(RwLock::new(boards)),
        scheduler,
        sessions: Arc::new(RwLock::new(BTreeMap::new())),
        loader_registry: LoaderRegistry::on_change(move || admin_events.invalidate(&["loaders"])),
        ota,
        virtual_boards,
        board_inventory_gate: Arc::new(Mutex::new(())),
        board_store,
        dtb_store,
        tftp_manager: Arc::new(RwLock::new(tftp_manager)),
        release_tx,
    };

    state.refresh_serial_exclusions().await?;
    let mut serial_snapshot = state.serial_manager.subscribe();
    let serial_events = state.admin_events.clone();
    tokio::spawn(async move {
        while serial_snapshot.changed().await.is_ok() {
            serial_events.invalidate(&["serial_manager"]);
        }
    });

    tokio::spawn(run_release_coordinator(state.clone(), release_rx));

    if !state.local {
        state.loader_registry.start_deadlines();
    }
    Ok(state)
}

async fn run_release_coordinator(
    state: AppState,
    mut release_rx: mpsc::UnboundedReceiver<ReleaseJob>,
) {
    while let Some(job) = release_rx.recv().await {
        let state = state.clone();
        tokio::spawn(async move {
            state.process_release_job(job).await;
        });
    }
}

impl AppState {
    pub async fn shutdown(&self) {
        self.scheduler.stop();
        self.jobs.cancel_all();
        let ids = self
            .sessions
            .read()
            .await
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in &ids {
            self.request_session_stop(id, SessionStopReason::Dropped)
                .await;
        }
        for id in ids {
            if let Err(e) = self
                .wait_for_session_removed(&id, RELEASE_COMPLETION_TIMEOUT)
                .await
            {
                log::error!("session {id} still needs recovery: {e:#}");
            }
        }
        if tokio::time::timeout(RELEASE_COMPLETION_TIMEOUT, self.scheduler.drained())
            .await
            .is_err()
        {
            log::error!("service shutdown timed out waiting for hardware cleanup");
        }
        self.virtual_boards.shutdown().await;
    }

    pub async fn create_session(
        &self,
        board_type: &str,
        required_tags: &[String],
        client_name: Option<String>,
    ) -> Result<Session, BoardAllocationStatus> {
        self.create_session_inner(board_type, None, required_tags, client_name, None)
            .await
            .map_err(|status| match status {
                BoardAllocationWithIdStatus::BoardTypeNotFound => {
                    BoardAllocationStatus::BoardTypeNotFound
                }
                BoardAllocationWithIdStatus::NoAvailableBoard => {
                    BoardAllocationStatus::NoAvailableBoard
                }
                BoardAllocationWithIdStatus::BoardNotFound
                | BoardAllocationWithIdStatus::BoardTypeMismatch { .. } => {
                    unreachable!("board ID errors are impossible without a requested board ID")
                }
            })
    }

    pub async fn create_session_with_board_id(
        &self,
        board_type: &str,
        board_id: &str,
        required_tags: &[String],
        client_name: Option<String>,
    ) -> Result<Session, BoardAllocationWithIdStatus> {
        self.create_session_inner(board_type, Some(board_id), required_tags, client_name, None)
            .await
    }

    pub(crate) async fn create_session_inner(
        &self,
        board_type: &str,
        board_id: Option<&str>,
        required_tags: &[String],
        client_name: Option<String>,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<Session, BoardAllocationWithIdStatus> {
        use BoardAllocationWithIdStatus as Error;
        let choices = {
            let boards = self.boards.read().await;
            candidates(&boards, board_type, board_id.map(str::trim), required_tags)?
        };
        let (choices, sets) = tokio::task::spawn_blocking(move || {
            let sets = choices.iter().map(board_resources).collect();
            (choices, sets)
        })
        .await
        .map_err(|_| Error::NoAvailableBoard)?;
        let id = uuid::Uuid::new_v4().to_string();
        let (index, lease) = self
            .scheduler
            .acquire(id.clone(), sets, deadline)
            .await
            .map_err(|_| Error::NoAvailableBoard)?;
        let board = &choices[index];
        // Inventory can change while queued. Do not start I/O against stale bindings.
        let _inventory = self.board_inventory_gate.lock().await;
        let boards = self.boards.read().await;
        let current = boards.get(&board.id).ok_or(Error::NoAvailableBoard)?;
        if serde_json::to_value(current).unwrap() != serde_json::to_value(board).unwrap()
            || board_resources(current) != lease.resources()
        {
            return Err(Error::NoAvailableBoard);
        }
        let mut sessions = self.sessions.write().await;
        if self.scheduler.is_stopped() || deadline.is_some_and(|d| tokio::time::Instant::now() >= d)
        {
            return Err(Error::NoAvailableBoard);
        }
        let session =
            SessionState::new_with_actor(id.clone(), board.clone(), client_name, self.clone());
        session.install_lease(lease);
        sessions.insert(id, session.clone());
        self.admin_events.invalidate(&["runtimes", "sessions"]);
        drop(sessions);
        Ok(session.snapshot().await)
    }

    pub async fn get_session(&self, session_id: &str) -> Option<Session> {
        let session = self.sessions.read().await.get(session_id).cloned()?;
        Some(session.snapshot().await)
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
        Ok(session.heartbeat().await)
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

    pub async fn remove_session(&self, session_id: &str) -> anyhow::Result<Option<Session>> {
        let snapshot = self
            .request_session_stop(session_id, SessionStopReason::ApiDelete)
            .await;
        if snapshot.is_none() {
            return Ok(None);
        }
        self.wait_for_session_removed(session_id, RELEASE_COMPLETION_TIMEOUT)
            .await?;
        Ok(snapshot)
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

        for session in sessions {
            let snapshot = session.snapshot().await;
            if snapshot.state == crate::session::SessionLifecycleState::Releasing {
                continue;
            }
            if session.expire_if_due() {
                expired_ids.push(snapshot.id);
            }
        }

        Ok(expired_ids)
    }

    pub async fn session_board(&self, session_id: &str) -> Option<BoardConfig> {
        let session = self.sessions.read().await.get(session_id).cloned()?;
        Some(session.board().clone())
    }

    pub async fn session_state(&self, session_id: &str) -> Option<Arc<SessionState>> {
        self.sessions.read().await.get(session_id).cloned()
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

    pub async fn board_runtime_status(&self, board_id: &str) -> Option<BoardRuntimeStatusSnapshot> {
        if !self.boards.read().await.contains_key(board_id) {
            return None;
        }
        self.scheduler
            .board_states(std::iter::once(board_id.to_owned()))
            .remove(board_id)
    }

    pub async fn refresh_serial_exclusions(&self) -> anyhow::Result<()> {
        let selectors = self
            .boards
            .read()
            .await
            .values()
            .filter_map(|b| crate::serial::backend::relay_selector(&b.power_management))
            .collect();
        self.serial_manager.exclude(selectors).await?;
        Ok(())
    }
    pub async fn prepare_board_serial_exclusions(
        &self,
        board: &BoardConfig,
        replaced: Option<&str>,
    ) -> anyhow::Result<()> {
        let boards = self.boards.read().await;
        let mut selectors: Vec<_> = boards
            .iter()
            .filter(|(id, _)| Some(id.as_str()) != replaced)
            .filter_map(|(_, b)| crate::serial::backend::relay_selector(&b.power_management))
            .collect();
        selectors.extend(crate::serial::backend::relay_selector(
            &board.power_management,
        ));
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
    pub async fn execute_board_power_action(
        &self,
        board: &BoardConfig,
        action: PowerAction,
    ) -> Result<String, PowerActionError> {
        if matches!(board.boot, crate::config::BootConfig::UefiHttp(_))
            && let Some(runtime) = self.board_runtime_status(&board.id).await
            && let Some(id) = runtime.active_session_id
            && let Some(session) = self.session_state(&id).await
        {
            session.change_power(action == PowerAction::On).await;
        }
        if let PowerManagementConfig::Qemu { virtual_device_id } = &board.power_management {
            return match action {
                PowerAction::On => {
                    let mac = board
                        .network_identity
                        .as_ref()
                        .ok_or_else(|| {
                            PowerActionError::InvalidConfig(
                                "QEMU board has no network identity".into(),
                            )
                        })?
                        .mac_address;
                    self.virtual_boards
                        .power_on(virtual_device_id, mac)
                        .await
                        .map_err(PowerActionError::Execution)
                }
                PowerAction::Off => self
                    .virtual_boards
                    .power_off(virtual_device_id)
                    .await
                    .map_err(PowerActionError::Execution),
            };
        }
        let _reservation = self
            .reserve_power_serial(&board.power_management)
            .await
            .map_err(PowerActionError::Execution)?;
        execute_power_action_for_board(board, action).await
    }

    pub fn board_path(&self, board_id: &str) -> std::path::PathBuf {
        self.board_store.path_for_id(board_id)
    }

    pub async fn ensure_data_dirs(&self) -> anyhow::Result<()> {
        let config = self.config.read().await.clone();
        tokio::fs::create_dir_all(&config.data_dir).await?;
        tokio::fs::create_dir_all(&config.board_dir).await?;
        tokio::fs::create_dir_all(&config.dtb_dir).await?;
        tokio::fs::create_dir_all(config.tftp.root_dir()).await?;
        Ok(())
    }

    pub async fn power_off_all_boards_on_startup(&self) -> Vec<(String, String)> {
        if self.policy.startup == PowerPolicy::Preserve {
            return Vec::new();
        }
        let boards = self
            .boards
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<BoardConfig>>();
        let mut failures = Vec::new();

        for board in boards {
            if matches!(board.power_management, PowerManagementConfig::Manual) {
                continue;
            }
            let outcome = async {
                let (_, mut lease) = self
                    .scheduler
                    .acquire(
                        format!("startup:{}", board.id),
                        vec![board_resources(&board)],
                        None,
                    )
                    .await?;
                lease.activate();
                let result = self
                    .execute_board_power_action(&board, PowerAction::Off)
                    .await;
                lease.cleaned();
                result.map_err(anyhow::Error::from)
            }
            .await;
            if let Err(err) = outcome {
                failures.push((board.id.clone(), err.to_string()));
                if let Some(stored) = self.boards.write().await.get_mut(&board.id) {
                    stored.disabled = true;
                }
            }
        }

        failures
    }

    pub async fn save_config(&self) -> anyhow::Result<()> {
        let config = self.config.read().await.clone();
        tokio::fs::write(&*self.config_path, toml::to_string_pretty(&config)?).await?;
        Ok(())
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
        self.admin_events.invalidate(&["sessions", "runtimes"]);
        Ok(())
    }

    pub fn enqueue_release(
        &self,
        session: Arc<SessionState>,
        reason: SessionStopReason,
    ) -> anyhow::Result<()> {
        self.release_tx
            .send(ReleaseJob { session, reason })
            .map_err(|_| anyhow::anyhow!("release coordinator is not running"))
    }

    async fn wait_for_session_removed(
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

    async fn process_release_job(&self, job: ReleaseJob) {
        let session = job.session;
        let snapshot = session.snapshot().await;
        let board = session.board().clone();
        log::debug!(
            "processing release for session `{}` on board `{}` due to {:?}",
            snapshot.id,
            snapshot.board_id,
            job.reason
        );

        // The shutdown signal cancels pending transfers. A new owner must not
        // race the last write, even when the initiating HTTP request is gone.
        let _operation = session.boot_operation.lock().await;
        let mut session_tasks_stopped = false;
        let mut power_complete = self.policy.release == PowerPolicy::Preserve
            || matches!(board.power_management, PowerManagementConfig::Manual);
        let mut release_settled = false;
        let mut tftp_cleaned = false;

        loop {
            let mut errors = Vec::new();

            if !session_tasks_stopped {
                match self
                    .wait_for_session_tasks_to_stop(&session, RELEASE_WAIT_TIMEOUT)
                    .await
                {
                    Ok(()) => session_tasks_stopped = true,
                    Err(err) => errors.push(err),
                }
            }

            if session_tasks_stopped && !power_complete {
                match retry_release_step(RELEASE_RETRY_ATTEMPTS, RELEASE_RETRY_DELAY, || {
                    let state = self.clone();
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
                {
                    Ok(()) => power_complete = true,
                    Err(err) => errors.push(format!("power-off failed: {err}")),
                }
            }

            if !release_settled && session_tasks_stopped && power_complete {
                if self.policy.release == PowerPolicy::PowerOff
                    && let Some(delay) = release_settle_delay(&board)
                {
                    tokio::time::sleep(delay).await;
                }
                release_settled = true;
            }

            if session_tasks_stopped && !tftp_cleaned {
                match retry_release_step(RELEASE_RETRY_ATTEMPTS, RELEASE_RETRY_DELAY, || {
                    let manager = self.tftp_manager.clone();
                    let session_id = snapshot.id.clone();
                    async move {
                        manager
                            .read()
                            .await
                            .clone()
                            .remove_session_dir(&session_id)
                            .await
                            .map_err(|err| err.to_string())
                    }
                })
                .await
                {
                    Ok(()) => tftp_cleaned = true,
                    Err(err) => errors.push(format!("tftp cleanup failed: {err}")),
                }
            }

            if errors.is_empty()
                && session_tasks_stopped
                && power_complete
                && release_settled
                && tftp_cleaned
            {
                match self
                    .complete_session_release(&snapshot.board_id, &snapshot.id)
                    .await
                {
                    Ok(()) => return,
                    Err(err) => errors.push(format!("failed to mark board idle: {err:#}")),
                }
            }

            let message = errors.join("; ");
            session.quarantine(message.clone());
            self.admin_events.invalidate(&["runtimes"]);
            log::warn!(
                "release for session `{}` failed and will retry in {:?}: {}",
                snapshot.id,
                RELEASE_RECOVERY_RETRY_DELAY,
                message
            );
            tokio::time::sleep(RELEASE_RECOVERY_RETRY_DELAY).await;
        }
    }

    async fn wait_for_session_tasks_to_stop(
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchSessionError {
    NotFound,
    Releasing,
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use async_trait::async_trait;
    #[cfg(unix)]
    use serialport::{SerialPort, TTYPort};
    use tempfile::tempdir;
    #[cfg(unix)]
    use tokio::sync::{mpsc, oneshot};
    #[cfg(unix)]
    use tokio_modbus::{
        ExceptionCode, Request, Response, SlaveRequest,
        server::{Service, rtu::Server},
    };

    use super::{
        BoardLeaseState, RELEASE_COMPLETION_TIMEOUT, RELEASE_RETRY_ATTEMPTS, TouchSessionError,
        ZHONGSHENG_RELEASE_SETTLE_DELAY, build_app_state, release_settle_delay,
    };
    use crate::{
        ServerConfig,
        config::{
            BoardConfig, BootConfig, CustomPowerManagement, PowerManagementConfig, PxeProfile,
            SerialPortKey, SerialPortKeyKind, ZhongshengRelayPowerManagement,
        },
        session::{SessionState, SessionStopReason},
        tftp::{
            files::TftpFileRef,
            service::{TftpManager, build_tftp_manager},
            status::TftpStatus,
        },
    };

    fn sample_board(board_id: &str) -> BoardConfig {
        BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: board_id.into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "echo on".into(),
                power_off_cmd: "echo off".into(),
            }),
            boot: BootConfig::Pxe(PxeProfile::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        }
    }

    #[test]
    fn zhongsheng_release_settle_delay_is_ten_seconds() {
        let mut board = sample_board("relay-board");
        board.power_management =
            PowerManagementConfig::ZhongshengRelay(ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: "/dev/ttyUSB0".into(),
                },
            });

        assert_eq!(release_settle_delay(&board), Some(Duration::from_secs(10)));
    }

    #[test]
    fn release_completion_timeout_covers_zhongsheng_settle_delay() {
        assert!(RELEASE_COMPLETION_TIMEOUT > ZHONGSHENG_RELEASE_SETTLE_DELAY);
    }

    #[cfg(unix)]
    type RelayServerHandle =
        tokio::task::JoinHandle<std::io::Result<tokio_modbus::server::Terminated>>;
    #[cfg(unix)]
    type RelayRequestRx = mpsc::UnboundedReceiver<(u8, u16, bool)>;
    #[cfg(unix)]
    type RelayTestServer = (
        String,
        TTYPort,
        RelayServerHandle,
        RelayRequestRx,
        oneshot::Sender<()>,
    );

    #[cfg(unix)]
    #[derive(Clone)]
    struct RecordingRelayService {
        requests: mpsc::UnboundedSender<(u8, u16, bool)>,
    }

    #[cfg(unix)]
    impl Service for RecordingRelayService {
        type Request = SlaveRequest<'static>;
        type Response = Response;
        type Exception = ExceptionCode;
        type Future = std::future::Ready<std::result::Result<Self::Response, Self::Exception>>;

        fn call(&self, req: Self::Request) -> Self::Future {
            match req.request {
                Request::WriteSingleCoil(address, coil) => {
                    self.requests.send((req.slave, address, coil)).unwrap();
                    std::future::ready(Ok(Response::WriteSingleCoil(address, coil)))
                }
                _ => std::future::ready(Err(ExceptionCode::IllegalFunction)),
            }
        }
    }

    #[cfg(unix)]
    fn spawn_relay_test_server() -> RelayTestServer {
        let (master, mut slave) = TTYPort::pair().unwrap();
        slave.set_exclusive(false).unwrap();
        let slave_path = slave.name().unwrap();

        let server_stream = tokio_serial::SerialStream::try_from(master).unwrap();
        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            Server::new(server_stream)
                .serve_until(
                    RecordingRelayService {
                        requests: request_tx,
                    },
                    async move {
                        let _ = stop_rx.await;
                    },
                )
                .await
        });

        (slave_path, slave, task, request_rx, stop_tx)
    }

    struct FailingRemoveTftpManager {
        root_dir: std::path::PathBuf,
        failures_remaining: Option<AtomicUsize>,
    }

    #[async_trait]
    impl TftpManager for FailingRemoveTftpManager {
        async fn start_if_needed(&self) -> anyhow::Result<()> {
            Ok(())
        }

        async fn reconcile(&self) -> anyhow::Result<()> {
            Ok(())
        }

        async fn status(&self) -> anyhow::Result<TftpStatus> {
            Ok(TftpStatus {
                provider: "test".into(),
                enabled: true,
                healthy: true,
                writable: true,
                resolved_server_ip: None,
                resolved_netmask: None,
                root_dir: self.root_dir.clone(),
                bind_addr_or_address: None,
                service_state: None,
                last_error: None,
            })
        }

        async fn put_session_file(
            &self,
            _session_id: &str,
            _relative_path: &str,
            _bytes: &[u8],
        ) -> anyhow::Result<TftpFileRef> {
            anyhow::bail!("not implemented in test")
        }

        async fn get_session_file(
            &self,
            _session_id: &str,
            _relative_path: &str,
        ) -> anyhow::Result<Option<TftpFileRef>> {
            Ok(None)
        }

        async fn list_session_files(&self, _session_id: &str) -> anyhow::Result<Vec<TftpFileRef>> {
            Ok(Vec::new())
        }

        async fn remove_session_file(
            &self,
            _session_id: &str,
            _relative_path: &str,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn remove_session_dir(&self, _session_id: &str) -> anyhow::Result<()> {
            if let Some(failures_remaining) = &self.failures_remaining {
                if failures_remaining
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |remaining| {
                        remaining.checked_sub(1)
                    })
                    .is_err()
                {
                    return Ok(());
                }
                anyhow::bail!("simulated transient TFTP cleanup failure");
            }
            anyhow::bail!("simulated TFTP cleanup failure")
        }

        fn root_dir(&self) -> &Path {
            &self.root_dir
        }
    }

    async fn test_state(root: &Path) -> super::AppState {
        test_state_with_policy(root, super::SessionPolicy::LAB).await
    }

    async fn test_state_with_policy(root: &Path, policy: super::SessionPolicy) -> super::AppState {
        let config_path = root.join(".ostool-server.toml");
        let config = ServerConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            data_dir: root.join("data"),
            board_dir: root.join("boards"),
            dtb_dir: root.join("dtbs"),
            network: crate::TftpNetworkConfig {
                interface: "lo".into(),
            },
            ..ServerConfig::default()
        };
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        super::build_with_policy(config_path, config, manager, policy)
            .await
            .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn local_policy_preserves_power_through_startup_and_release() {
        let temp = tempdir().unwrap();
        let ttl = chrono::Duration::minutes(3);
        let state = test_state_with_policy(temp.path(), super::SessionPolicy::local(ttl)).await;
        let marker = temp.path().join("powered-off");
        let mut board = sample_board("local");
        board.power_management = PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: None,
            power_on_cmd: String::new(),
            power_off_cmd: format!("touch '{}'", marker.display()),
        });
        state.boards.write().await.insert(board.id.clone(), board);

        assert!(state.power_off_all_boards_on_startup().await.is_empty());
        let session = state.create_session("demo", &[], None).await.unwrap();
        assert_eq!(session.expires_at - session.created_at, ttl);
        let renewed = state
            .session_state(&session.id)
            .await
            .unwrap()
            .heartbeat()
            .await;
        assert_eq!(renewed.expires_at - renewed.last_heartbeat_at, ttl);
        state.remove_session(&session.id).await.unwrap().unwrap();
        assert_eq!(
            state
                .board_runtime_status("local")
                .await
                .unwrap()
                .lease_state,
            BoardLeaseState::Idle
        );
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn two_boards_share_one_power_channel_while_an_independent_board_runs() {
        let temp = tempdir().unwrap();
        let state = test_state_with_policy(
            temp.path(),
            super::SessionPolicy::local(chrono::Duration::minutes(2)),
        )
        .await;
        for (id, channel) in [("a", "shared"), ("b", "shared"), ("c", "other")] {
            let mut board = sample_board(id);
            let PowerManagementConfig::Custom(power) = &mut board.power_management else {
                unreachable!()
            };
            power.resource_id = Some(channel.into());
            state.boards.write().await.insert(id.into(), board);
        }
        let a = state
            .create_session_with_board_id("demo", "a", &[], None)
            .await
            .unwrap();
        assert!(matches!(
            state
                .create_session_with_board_id("demo", "b", &[], None)
                .await,
            Err(super::BoardAllocationWithIdStatus::NoAvailableBoard)
        ));
        let c = state.create_session("demo", &[], None).await.unwrap();
        assert_eq!(c.board_id, "c");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let (b, removed) = tokio::join!(
            state.create_session_inner("demo", Some("b"), &[], None, Some(deadline)),
            state.remove_session(&a.id)
        );
        assert!(removed.unwrap().is_some());
        let b = b.unwrap();
        assert_eq!(b.board_id, "b");
        state.remove_session(&c.id).await.unwrap();
        state.remove_session(&b.id).await.unwrap();
    }

    #[tokio::test]
    async fn create_session_claims_board_runtime() {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let state = test_state(&root).await;
        state
            .boards
            .write()
            .await
            .insert("board-1".into(), sample_board("board-1"));

        let session = state.create_session("demo", &[], None).await.unwrap();
        let runtime = state.board_runtime_status("board-1").await.unwrap();
        assert_eq!(runtime.lease_state, BoardLeaseState::Using);
        assert_eq!(
            runtime.active_session_id.as_deref(),
            Some(session.id.as_str())
        );
    }

    #[tokio::test]
    async fn heartbeat_rejects_releasing_session() {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let state = test_state(&root).await;
        state
            .boards
            .write()
            .await
            .insert("board-1".into(), sample_board("board-1"));

        let session = state.create_session("demo", &[], None).await.unwrap();
        let handle = state.session_state(&session.id).await.unwrap();
        handle.set_serial_connected(true);

        state
            .request_session_stop(&session.id, SessionStopReason::ApiDelete)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let err = state.heartbeat_session(&session.id).await.unwrap_err();
        assert_eq!(err, TouchSessionError::Releasing);
        handle.clear_serial_connected();
        let removed = state.remove_session(&session.id).await.unwrap();
        assert!(removed.is_some());
    }

    #[tokio::test]
    async fn remove_session_notifies_session_shutdown() {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let state = test_state(&root).await;
        let board = sample_board("board-1");
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());

        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        let mut shutdown = session.subscribe_shutdown();
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![super::board_resources(&board)],
                None,
            )
            .await
            .unwrap();
        session.install_lease(lease);
        state
            .sessions
            .write()
            .await
            .insert("session-1".into(), session);

        let removed = state.remove_session("session-1").await.unwrap();
        assert!(removed.is_some());
        shutdown.changed().await.unwrap();
        assert!(*shutdown.borrow());
    }

    #[tokio::test]
    async fn failed_release_retains_session_for_retry() {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let power_log = root.join("power.log");
        let config_path = root.join(".ostool-server.toml");
        let config = ServerConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            data_dir: root.join("data"),
            board_dir: root.join("boards"),
            dtb_dir: root.join("dtbs"),
            network: crate::TftpNetworkConfig {
                interface: "lo".into(),
            },
            ..ServerConfig::default()
        };
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        let state = build_app_state(config_path, config, manager).await.unwrap();
        *state.tftp_manager.write().await = Arc::new(FailingRemoveTftpManager {
            root_dir: root.join("tftp"),
            failures_remaining: None,
        });

        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "board-1".into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "printf on >/dev/null".into(),
                power_off_cmd: format!("printf off >> {}", power_log.display()),
            }),
            boot: BootConfig::Pxe(PxeProfile::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        };
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());

        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![super::board_resources(&board)],
                None,
            )
            .await
            .unwrap();
        session.install_lease(lease);
        state
            .sessions
            .write()
            .await
            .insert("session-1".into(), session);

        state
            .request_session_stop("session-1", SessionStopReason::ApiDelete)
            .await
            .unwrap();

        let runtime = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let runtime = state.board_runtime_status("board-1").await.unwrap();
                if runtime.lease_state == BoardLeaseState::Error {
                    break runtime;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();

        assert_eq!(fs::read_to_string(power_log).unwrap(), "off");
        assert!(state.sessions.read().await.contains_key("session-1"));
        assert_eq!(runtime.active_session_id.as_deref(), Some("session-1"));
        assert!(
            runtime
                .last_release_error
                .unwrap()
                .contains("tftp cleanup failed")
        );
    }

    #[tokio::test]
    async fn release_recovers_after_transient_tftp_cleanup_failure() {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let state = test_state(&root).await;
        *state.tftp_manager.write().await = Arc::new(FailingRemoveTftpManager {
            root_dir: root.join("tftp"),
            failures_remaining: Some(AtomicUsize::new(RELEASE_RETRY_ATTEMPTS)),
        });

        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "board-1".into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "printf on >/dev/null".into(),
                power_off_cmd: "printf off >/dev/null".into(),
            }),
            boot: BootConfig::Pxe(PxeProfile::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        };
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());

        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![super::board_resources(&board)],
                None,
            )
            .await
            .unwrap();
        session.install_lease(lease);
        state
            .sessions
            .write()
            .await
            .insert("session-1".into(), session);

        state
            .request_session_stop("session-1", SessionStopReason::ApiDelete)
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let runtime = state.board_runtime_status("board-1").await.unwrap();
                if runtime.lease_state == BoardLeaseState::Idle
                    && state.get_session("session-1").await.is_none()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn duplicate_stop_requests_only_power_off_once() {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let power_log = root.join("power.log");
        let state = test_state(&root).await;

        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "board-1".into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "printf on >/dev/null".into(),
                power_off_cmd: format!("printf 'off\\n' >> {}", power_log.display()),
            }),
            boot: BootConfig::Pxe(PxeProfile::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        };
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());

        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![super::board_resources(&board)],
                None,
            )
            .await
            .unwrap();
        session.install_lease(lease);
        state
            .sessions
            .write()
            .await
            .insert("session-1".into(), session);

        state
            .request_session_stop("session-1", SessionStopReason::SerialClosed)
            .await;
        let removed = state.remove_session("session-1").await.unwrap();
        assert!(removed.is_some());
        assert_eq!(fs::read_to_string(power_log).unwrap(), "off\n");
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn zhongsheng_release_waits_before_session_is_fully_removed() {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let state = test_state(&root).await;
        let (relay_port, _relay_handle, server, mut requests, stop_tx) = spawn_relay_test_server();

        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "board-1".into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::ZhongshengRelay(
                ZhongshengRelayPowerManagement {
                    control: Default::default(),
                    key: SerialPortKey {
                        kind: SerialPortKeyKind::UsbPath,
                        value: relay_port,
                    },
                },
            ),
            boot: BootConfig::Pxe(PxeProfile::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        };
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());

        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![super::board_resources(&board)],
                None,
            )
            .await
            .unwrap();
        session.install_lease(lease);
        state
            .sessions
            .write()
            .await
            .insert("session-1".into(), session);

        state
            .request_session_stop("session-1", SessionStopReason::ApiDelete)
            .await
            .unwrap();

        let request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request, (1, 0, false));

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(state.get_session("session-1").await.is_some());
        let runtime = state.board_runtime_status("board-1").await.unwrap();
        assert_eq!(runtime.lease_state, BoardLeaseState::Releasing);
        assert_eq!(runtime.active_session_id.as_deref(), Some("session-1"));

        tokio::time::sleep(ZHONGSHENG_RELEASE_SETTLE_DELAY + Duration::from_millis(300)).await;
        assert!(state.get_session("session-1").await.is_none());
        let runtime = state.board_runtime_status("board-1").await.unwrap();
        assert_eq!(runtime.lease_state, BoardLeaseState::Idle);
        assert!(runtime.active_session_id.is_none());

        let _ = stop_tx.send(());
        let _ = server.await.unwrap();
    }
}
