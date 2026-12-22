use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, mpsc};

use crate::{
    board_pool::{BoardAllocationStatus, BoardAllocationWithIdStatus, candidates},
    config::{BoardConfig, BootConfig, PowerManagementConfig, ServerConfig},
    loader::LoaderRegistry,
    ota::OtaStore,
    persistence::boards::BoardStore,
    persistence::dtbs::DtbStore,
    persistence::postgres::Database,
    power::{
        PowerAction, PowerActionError, RelayButtonExecutionError, execute_power_action_for_board,
        execute_power_recovery_for_board,
    },
    serial::ports::BoardPorts,
    session::{Session, SessionState, SessionStopReason},
    tftp::service::TftpManager,
    virtual_qemu::VirtualBoardManager,
};

const RELEASE_RETRY_ATTEMPTS: usize = 3;
const RELEASE_RETRY_DELAY: Duration = Duration::from_millis(200);
const RELEASE_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
const RELEASE_COMPLETION_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(not(test))]
const RELEASE_RECOVERY_RETRY_DELAY: Duration = Duration::from_secs(5);
#[cfg(test)]
const RELEASE_RECOVERY_RETRY_DELAY: Duration = Duration::from_millis(100);
const ZHONGSHENG_RELEASE_SETTLE_DELAY: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct StoredSettings {
    #[serde(default)]
    audit_retention_days: Option<u32>,
    network: crate::TftpNetworkConfig,
    upload_limits: crate::UploadLimitsConfig,
    tftp: crate::TftpConfig,
}
impl From<&ServerConfig> for StoredSettings {
    fn from(config: &ServerConfig) -> Self {
        Self {
            audit_retention_days: config.audit.retention_days,
            network: config.network.clone(),
            upload_limits: config.upload_limits.clone(),
            tftp: config.tftp.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BoardLeaseState {
    Idle,
    Using,
    Releasing,
    Error,
}

#[derive(Debug, Clone)]
pub struct BoardRuntimeState {
    pub lease_state: BoardLeaseState,
    pub active_session_id: Option<String>,
    pub last_release_error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl Default for BoardRuntimeState {
    fn default() -> Self {
        Self {
            lease_state: BoardLeaseState::Idle,
            active_session_id: None,
            last_release_error: None,
            updated_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BoardRuntimeStatusSnapshot {
    pub lease_state: BoardLeaseState,
    pub active_session_id: Option<String>,
    pub last_release_error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct BoardPowerStatusSnapshot {
    pub available: bool,
    pub powered: Option<bool>,
    pub last_action: Option<PowerAction>,
    pub updated_at: Option<DateTime<Utc>>,
}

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
    pub session_files: crate::persistence::files::SessionFileStore,
    pub(crate) uploads: crate::uploads::Uploads,
    pub security_cache: Option<crate::security::cache::SecurityCache>,
    pub(crate) dev_registration_codes: Arc<crate::security::mail::DevRegistrationCodes>,
    pub security_revision: Arc<std::sync::atomic::AtomicU64>,
    pub audit: crate::audit::AuditHealth,
    pub monitor: crate::dashboard::Monitor,
    pub database: Database,
    pub serial_manager: ostool_serial::SerialManager,
    pub admin_events: crate::admin_events::AdminEvents,
    pub admin_power: crate::admin_power::AdminPower,
    pub(crate) scheduler: ostool_core::scheduler::ResourceScheduler,
    pub(crate) jobs: ostool_core::job::Jobs,
    pub config_path: Arc<PathBuf>,
    pub config: Arc<RwLock<ServerConfig>>,
    pub boards: Arc<RwLock<BTreeMap<String, BoardConfig>>>,
    pub board_runtimes: Arc<RwLock<BTreeMap<String, BoardRuntimeState>>>,
    pub sessions: Arc<RwLock<BTreeMap<String, Arc<SessionState>>>>,
    pub loader_registry: LoaderRegistry,
    pub ota: OtaStore,
    pub virtual_boards: VirtualBoardManager,
    pub(crate) board_inventory_gate: Arc<Mutex<()>>,
    pub(crate) rental_gate: Arc<Mutex<()>>,
    pub(crate) rental_changed: Arc<tokio::sync::Notify>,
    pub board_store: Arc<BoardStore>,
    pub dtb_store: Arc<DtbStore>,
    pub tftp_manager: Arc<RwLock<Arc<dyn TftpManager>>>,
    release_tx: mpsc::UnboundedSender<ReleaseJob>,
}

pub async fn build_app_state(
    config_path: PathBuf,
    mut config: ServerConfig,
    mut tftp_manager: Arc<dyn TftpManager>,
) -> anyhow::Result<AppState> {
    anyhow::ensure!(
        config
            .database
            .url
            .as_ref()
            .is_some_and(|url| !url.trim().is_empty()),
        "both local and public editions require PostgreSQL (OSTOOL_DATABASE_URL)"
    );
    config.auth.enabled = config.edition.is_public();
    config.security.validate_deployment(config.auth.enabled)?;

    if config.edition.is_public() {
        anyhow::ensure!(
            config.auth.public_base_url.is_some(),
            "public edition requires OSTOOL_PUBLIC_BASE_URL"
        );
    } else if config.auth.public_base_url.is_none() {
        config.auth.public_base_url = Some(format!("http://{}", config.listen_addr));
    }

    config.validate()?;
    let security_cache = if config.edition.is_public() {
        Some(crate::security::cache::SecurityCache::connect(&config).await?)
    } else {
        None
    };
    let database = Database::connect(&config.database).await?;
    crate::api::site::initialize(&database).await?;
    database.recover_interrupted_leases().await?;
    {
        let settings = database
            .initialize_record("settings", &StoredSettings::from(&config))
            .await?;
        let tftp_changed =
            serde_json::to_value(&config.tftp)? != serde_json::to_value(&settings.tftp)?;
        config.audit.retention_days = settings.audit_retention_days;
        config.network = settings.network;
        config.upload_limits = settings.upload_limits;
        config.tftp = settings.tftp;
        config.validate()?;
        if tftp_changed {
            tftp_manager = crate::tftp::service::build_tftp_manager(&config.tftp);
        }
        if config.edition.is_public() {
            crate::api::site::load_account_settings(&database, &mut config).await?;
            database.bootstrap_admin(&config.auth).await?;
        }
    }
    let board_store = Arc::new(BoardStore::new(database.clone()));
    let dtb_store = Arc::new(DtbStore::new(database.clone()));
    let boards = board_store.load_all().await?;
    let board_runtimes = initial_board_runtimes(&boards);
    let (release_tx, release_rx) = mpsc::unbounded_channel();

    let admin_events = crate::admin_events::AdminEvents::default();
    let ota = OtaStore::open(database.clone()).await?;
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
    let session_files = crate::persistence::files::SessionFileStore::new(database.clone());
    tftp_manager = Arc::new(crate::tftp::service::DatabaseTftpManager::new(
        tftp_manager,
        session_files.clone(),
    ));
    let admin_power = crate::admin_power::AdminPower::load(&database).await?;
    let state = AppState {
        session_files,
        uploads: crate::uploads::Uploads::default(),
        security_cache,
        dev_registration_codes: Arc::new(crate::security::mail::DevRegistrationCodes::default()),
        security_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        audit: crate::audit::AuditHealth::default(),
        monitor: crate::dashboard::Monitor::default(),
        database,
        serial_manager,
        admin_events: admin_events.clone(),
        admin_power,
        scheduler: if cfg!(test) {
            Default::default()
        } else {
            ostool_core::scheduler::ResourceScheduler::machine()?
        },
        jobs: Default::default(),
        config_path: Arc::new(config_path),
        config: Arc::new(RwLock::new(config)),
        boards: Arc::new(RwLock::new(boards)),
        board_runtimes: Arc::new(RwLock::new(board_runtimes)),
        sessions: Arc::new(RwLock::new(BTreeMap::new())),
        loader_registry: LoaderRegistry::with_events(admin_events),
        ota,
        virtual_boards,
        board_inventory_gate: Arc::new(Mutex::new(())),
        rental_gate: Arc::new(Mutex::new(())),
        rental_changed: Arc::new(tokio::sync::Notify::new()),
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

    state.admin_events.start(state.clone());
    state.loader_registry.start_deadlines();

    if state.config.read().await.edition.is_public() {
        crate::api::rentals::start_deadlines(state.clone());
    }

    Ok(state)
}

fn initial_board_runtimes(
    boards: &BTreeMap<String, BoardConfig>,
) -> BTreeMap<String, BoardRuntimeState> {
    boards
        .keys()
        .map(|board_id| (board_id.clone(), BoardRuntimeState::default()))
        .collect()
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
                BoardAllocationWithIdStatus::DatabaseUnavailable => {
                    BoardAllocationStatus::DatabaseUnavailable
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

    pub async fn create_session_for_rental(
        &self,
        board_type: &str,
        board_id: Option<&str>,
        required_tags: &[String],
        client_name: Option<String>,
        allowed: &BTreeSet<String>,
    ) -> Result<Session, BoardAllocationWithIdStatus> {
        self.create_session_inner(
            board_type,
            board_id,
            required_tags,
            client_name,
            Some(allowed),
        )
        .await
    }

    pub(crate) async fn create_session_inner(
        &self,
        board_type: &str,
        board_id: Option<&str>,
        required_tags: &[String],
        client_name: Option<String>,
        allowed_boards: Option<&BTreeSet<String>>,
    ) -> Result<Session, BoardAllocationWithIdStatus> {
        loop {
            let _inventory_guard = self.board_inventory_gate.lock().await;
            let mut choices = {
                let boards = self.boards.read().await;
                candidates(&boards, board_type, board_id.map(str::trim), required_tags)?
            };
            let runtimes = self.board_runtimes.read().await;
            choices.retain(|board| {
                allowed_boards.is_none_or(|allowed| allowed.contains(&board.id))
                    && runtimes
                        .get(&board.id)
                        .is_none_or(|runtime| runtime.lease_state == BoardLeaseState::Idle)
            });
            drop(runtimes);
            if choices
                .iter()
                .any(|b| matches!(&b.boot, BootConfig::Uboot(p) if p.dtb_name.is_some()))
            {
                let disabled_dtbs = self
                    .dtb_store
                    .list_all()
                    .await
                    .map_err(|error| {
                        log::error!("failed to read DTB availability: {error:#}");
                        BoardAllocationWithIdStatus::DatabaseUnavailable
                    })?
                    .into_iter()
                    .filter(|d| d.disabled)
                    .map(|d| d.name)
                    .collect::<BTreeSet<_>>();
                choices.retain(|board| match &board.boot {
                    BootConfig::Uboot(profile) => profile
                        .dtb_name
                        .as_ref()
                        .is_none_or(|name| !disabled_dtbs.contains(name)),
                    _ => true,
                });
            }
            // The inventory gate keeps the bindings stable until the lease is recorded.
            let power = self.admin_power.clone();
            let (mut choices, sets) = tokio::task::spawn_blocking(move || {
                let ports = BoardPorts::default();
                choices.retain(|board| !power.is_busy_with_ports(&board.power_management, &ports));
                let sets = choices
                    .iter()
                    .map(|board| ports.board_resources(board))
                    .collect();
                (choices, sets)
            })
            .await
            .map_err(|error| {
                log::error!("failed to discover board resources: {error}");
                BoardAllocationWithIdStatus::NoAvailableBoard
            })?;
            if choices.is_empty() {
                return Err(BoardAllocationWithIdStatus::NoAvailableBoard);
            }
            let session_id = uuid::Uuid::new_v4().to_string();
            let (index, mut lease) = self
                .scheduler
                .acquire(session_id.clone(), sets, None)
                .await
                .map_err(|error| {
                    if !matches!(error, ostool_core::scheduler::AcquireError::Busy) {
                        log::error!("failed to reserve hardware: {error}");
                    }
                    BoardAllocationWithIdStatus::NoAvailableBoard
                })?;
            let board = choices.swap_remove(index);
            if !self.claim_board_for_session(&board.id, &session_id).await {
                continue;
            }

            let info =
                Session::new_with_id(session_id.clone(), board.id.clone(), client_name.clone());
            if let Err(error) = self.database.start_lease(&info, &board).await {
                // No actor or hardware task exists yet; undo only the reservation.
                self.board_runtimes
                    .write()
                    .await
                    .insert(board.id.clone(), BoardRuntimeState::default());
                self.admin_events.invalidate(&["runtimes"]);
                log::error!("failed to record lease allocation: {error:#}");
                return Err(BoardAllocationWithIdStatus::DatabaseUnavailable);
            }
            let session =
                SessionState::new_with_actor(session_id, board, client_name.clone(), self.clone());
            lease.activate();
            *session.lease.lock().unwrap() = Some(lease);
            let info = session.snapshot().await;
            self.sessions.write().await.insert(info.id.clone(), session);
            self.admin_events
                .invalidate(&["sessions", "session_history"]);
            return Ok(info);
        }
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
        let snapshot = session.heartbeat().await;
        if let Err(error) = self.database.touch_lease(&snapshot).await {
            log::warn!("failed to persist lease heartbeat: {error:#}");
            session.request_stop(SessionStopReason::AuthorizationUnavailable);
            return Err(TouchSessionError::Releasing);
        }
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

    pub async fn shutdown_sessions(&self) -> anyhow::Result<()> {
        let sessions = self
            .sessions
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut ids = Vec::new();
        for session in sessions {
            ids.push(session.snapshot().await.id);
            session.request_stop(SessionStopReason::ServerShutdown);
        }
        for id in ids {
            self.wait_for_session_removed(&id, RELEASE_COMPLETION_TIMEOUT)
                .await?;
        }
        Ok(())
    }

    pub async fn cleanup_expired_sessions(&self) -> anyhow::Result<Vec<String>> {
        if self.config.read().await.edition.is_public() && !self.sessions.read().await.is_empty() {
            let _gate = self.rental_gate.lock().await;
            if let Err(error) = crate::api::rentals::enforce(self).await {
                // Never leave active member serial streams running after a
                // failed authorization lookup. Local/admin sessions are exempt.
                for session in self.sessions.read().await.values() {
                    if session.rental_deadline.read().await.is_some() {
                        session.request_stop(SessionStopReason::AuthorizationUnavailable);
                    }
                }
                log::warn!("failed to validate active rentals: {}", error.message);
            }
        }
        let now = Utc::now();
        let sessions = self
            .sessions
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut expired_ids = Vec::new();

        let mut checkpoints = Vec::new();
        for session in &sessions {
            let snapshot = session.snapshot().await;
            checkpoints.push(snapshot.clone());
            if snapshot.state == crate::session::SessionLifecycleState::Releasing {
                continue;
            }
            if snapshot.expires_at <= now {
                session.request_stop(SessionStopReason::Expired);
                expired_ids.push(snapshot.id);
            }
        }

        match self.database.touch_leases(&checkpoints).await {
            Ok(changed) => {
                if changed > 0 {
                    self.admin_events
                        .invalidate(&["sessions", "session_history"]);
                }
            }
            Err(error) => {
                for session in sessions {
                    session.request_stop(SessionStopReason::AuthorizationUnavailable);
                }
                return Err(error);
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
        let runtime = self.board_runtimes.read().await.get(board_id).cloned()?;
        Some(BoardRuntimeStatusSnapshot {
            lease_state: runtime.lease_state,
            active_session_id: runtime.active_session_id,
            last_release_error: runtime.last_release_error,
            updated_at: runtime.updated_at,
        })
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
    pub async fn prepare_board_serial_exclusions(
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
    pub async fn execute_board_power_action(
        &self,
        board: &BoardConfig,
        action: PowerAction,
    ) -> Result<String, PowerActionError> {
        if board.power_management.is_power_button() {
            // Own the reservation until the pulse has attempted its final release,
            // even if an HTTP/WebSocket caller stops waiting for the result.
            let state = self.clone();
            let board = board.clone();
            return tokio::spawn(async move {
                state.execute_board_power_action_inner(&board, action).await
            })
            .await
            .map_err(|error| {
                PowerActionError::Execution(
                    RelayButtonExecutionError {
                        press_attempted: true,
                        release_confirmed: false,
                        message: format!("power button worker stopped: {error}"),
                    }
                    .into(),
                )
            })?;
        }
        self.execute_board_power_action_inner(board, action).await
    }

    async fn execute_board_power_action_inner(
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
        if board.power_management.is_power_button()
            && action == PowerAction::On
            && let Some(runtime) = self.board_runtime_status(&board.id).await
            && let Some(id) = runtime.active_session_id
            && let Some(session) = self.session_state(&id).await
            && session.is_stop_requested()
        {
            return Err(PowerActionError::InvalidConfig(
                "session is stopping before power button press".into(),
            ));
        }
        execute_power_action_for_board(board, action).await
    }

    pub(crate) async fn recover_board_power(
        &self,
        board: &BoardConfig,
    ) -> Result<String, PowerActionError> {
        if !board.power_management.is_power_button() {
            return self
                .execute_board_power_action(board, PowerAction::Off)
                .await;
        }
        let state = self.clone();
        let board = board.clone();
        tokio::spawn(async move {
            let _reservation = state
                .reserve_power_serial(&board.power_management)
                .await
                .map_err(PowerActionError::Execution)?;
            execute_power_recovery_for_board(&board).await
        })
        .await
        .map_err(|error| {
            PowerActionError::Execution(anyhow::anyhow!("power recovery worker stopped: {error}"))
        })?
    }

    pub async fn ensure_data_dirs(&self) -> anyhow::Result<()> {
        let config = self.config.read().await.clone();
        tokio::fs::create_dir_all(&config.data_dir).await?;
        tokio::fs::create_dir_all(config.tftp.root_dir()).await?;
        Ok(())
    }

    pub async fn power_off_all_boards_on_startup(&self) -> Vec<(String, String)> {
        self.admin_power.release_interrupted_contacts(self).await;
        let boards = self
            .boards
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<BoardConfig>>();
        let mut failures = Vec::new();

        for board in boards {
            if self.admin_power.is_busy(&board.power_management) {
                // Do not run a board's baseline command while the relay is
                // quarantined. Keep the board disabled until baseline recovery.
                if board.reset_command.is_some() {
                    if let Some(stored) = self.boards.write().await.get_mut(&board.id) {
                        stored.disabled = true;
                    }
                    failures.push((
                        board.id,
                        "board restore skipped while relay awaits recovery".into(),
                    ));
                }
                continue;
            }
            let result = async {
                let resources = ostool_core::resource::board_resources(&board);
                let (_, mut lease) = self
                    .scheduler
                    .acquire(board.id.clone(), vec![resources], None)
                    .await?;
                lease.activate();
                let outcome = async {
                    if !matches!(board.power_management, PowerManagementConfig::Manual) {
                        self.recover_board_power(&board).await?;
                    }
                    self.restore_board(&board).await
                }
                .await;
                lease.cleaned();
                outcome?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(err) = result {
                failures.push((board.id.clone(), err.to_string()));
                if let Some(stored) = self.boards.write().await.get_mut(&board.id) {
                    stored.disabled = true;
                }
            }
        }

        failures
    }
    async fn restore_board(&self, board: &BoardConfig) -> anyhow::Result<()> {
        let Some(command) = board.reset_command.as_deref() else {
            return Ok(());
        };
        let result = crate::process::run_admin_shell_command(command).await;
        result.map_err(|_| anyhow::anyhow!("设备恢复命令执行失败"))
    }

    pub async fn update_runtime_settings(
        &self,
        network: crate::TftpNetworkConfig,
        upload_limits: crate::UploadLimitsConfig,
        audit_retention_days: Option<u32>,
        can_manage_audit: bool,
    ) -> Result<(), crate::api::error::ApiError> {
        let mut config = self.config.write().await;
        let retention = audit_retention_days.unwrap_or(config.audit.retention_days.unwrap_or(0));
        if config.edition.is_public()
            && retention != config.audit.retention_days.unwrap_or(0)
            && !can_manage_audit
        {
            return Err(crate::api::error::ApiError::forbidden(
                "修改审计保留策略需要审计管理权限",
            ));
        }
        let mut next = config.clone();
        next.network = network;
        next.upload_limits = upload_limits;
        next.audit.retention_days = (retention > 0).then_some(retention);
        next.validate()
            .map_err(|error| crate::api::error::ApiError::bad_request(error.to_string()))?;
        self.database
            .save_record("settings", &StoredSettings::from(&next))
            .await?;
        *config = next;
        drop(config);
        self.admin_events.invalidate(&["server", "audit"]);
        Ok(())
    }
    pub async fn save_config(&self) -> anyhow::Result<()> {
        let config = self.config.read().await;

        self.database
            .save_record("settings", &StoredSettings::from(&*config))
            .await
    }

    pub async fn sync_board_runtime_states(&self) {
        let boards = self.boards.read().await;
        let mut runtimes = self.board_runtimes.write().await;
        let mut next = BTreeMap::new();
        for board_id in boards.keys() {
            let runtime = runtimes.remove(board_id).unwrap_or_default();
            next.insert(board_id.clone(), runtime);
        }
        *runtimes = next;
    }

    pub async fn claim_board_for_session(&self, board_id: &str, session_id: &str) -> bool {
        let mut runtimes = self.board_runtimes.write().await;
        let Some(runtime) = runtimes.get_mut(board_id) else {
            return false;
        };
        if runtime.lease_state != BoardLeaseState::Idle {
            return false;
        }

        runtime.lease_state = BoardLeaseState::Using;
        runtime.active_session_id = Some(session_id.to_string());
        runtime.last_release_error = None;
        runtime.updated_at = Utc::now();
        self.admin_events.invalidate(&["runtimes"]);
        true
    }

    pub async fn transition_board_to_releasing(
        &self,
        board_id: &str,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let mut runtimes = self.board_runtimes.write().await;
        let runtime = runtimes
            .get_mut(board_id)
            .ok_or_else(|| anyhow::anyhow!("board runtime `{board_id}` not found"))?;

        if runtime.lease_state == BoardLeaseState::Releasing
            && runtime.active_session_id.as_deref() == Some(session_id)
        {
            return Ok(());
        }

        if runtime.lease_state != BoardLeaseState::Using
            || runtime.active_session_id.as_deref() != Some(session_id)
        {
            anyhow::bail!(
                "board `{board_id}` is not owned by session `{session_id}` during release transition"
            );
        }

        runtime.lease_state = BoardLeaseState::Releasing;
        runtime.updated_at = Utc::now();
        self.admin_events.invalidate(&["runtimes"]);
        Ok(())
    }

    pub async fn complete_session_release(
        &self,
        board_id: &str,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let mut runtimes = self.board_runtimes.write().await;
        let runtime = runtimes
            .get_mut(board_id)
            .ok_or_else(|| anyhow::anyhow!("board runtime `{board_id}` not found"))?;

        if runtime.active_session_id.as_deref() != Some(session_id) {
            anyhow::bail!("board `{board_id}` is no longer associated with session `{session_id}`");
        }

        let mut sessions = self.sessions.write().await;
        if !sessions.contains_key(session_id) {
            anyhow::bail!("session `{session_id}` disappeared before board release completed");
        }

        runtime.lease_state = BoardLeaseState::Idle;
        runtime.active_session_id = None;
        runtime.last_release_error = None;
        runtime.updated_at = Utc::now();
        self.admin_events.invalidate(&["runtimes"]);
        if let Some(session) = sessions.remove(session_id)
            && let Some(lease) = session.lease.lock().unwrap().take()
        {
            lease.cleaned();
        }
        Ok(())
    }

    pub async fn mark_board_error(
        &self,
        board_id: &str,
        session_id: &str,
        error: String,
    ) -> anyhow::Result<()> {
        let mut runtimes = self.board_runtimes.write().await;
        let runtime = runtimes
            .get_mut(board_id)
            .ok_or_else(|| anyhow::anyhow!("board runtime `{board_id}` not found"))?;

        if runtime.active_session_id.as_deref() != Some(session_id) {
            anyhow::bail!("board `{board_id}` is no longer associated with session `{session_id}`");
        }

        runtime.lease_state = BoardLeaseState::Error;
        runtime.last_release_error = Some(error);
        runtime.updated_at = Utc::now();
        self.admin_events.invalidate(&["runtimes"]);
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
        let session = job.session.clone();
        let _release = session.release_gate.lock().await;
        let mut forced = session.force_end.subscribe();
        if *forced.borrow() {
            return;
        }
        tokio::select! {
            biased;
            _ = forced.wait_for(|forced| *forced) => {},
            _ = self.process_release_job_inner(job) => {},
        }
    }

    /// The caller holds board_inventory_gate so a new owner cannot be admitted
    /// while the previous release worker is being cancelled.
    pub(crate) async fn force_end_session_locked(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<Session>> {
        let Some(session) = self.sessions.read().await.get(id).cloned() else {
            return Ok(None);
        };
        session.force_end.send_replace(true);
        let _release = session.release_gate.lock().await;
        if !self.sessions.read().await.contains_key(id) {
            return Ok(None);
        }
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
        self.board_store.write_board(&board).await?;
        self.boards.write().await.insert(board.id.clone(), board);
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
        let cleanup = async {
            let _files = session.file_gate.lock().await;
            self.tftp_manager
                .read()
                .await
                .clone()
                .remove_session_dir(id)
                .await
        };
        match tokio::time::timeout(RELEASE_WAIT_TIMEOUT, cleanup).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => errors.push(format!("file cleanup failed: {error:#}")),
            Err(_) => errors.push("file cleanup timed out".into()),
        }
        self.database
            .lease_release_failed(id, &errors.join("; "))
            .await?;
        self.database.finish_lease(id, "admin_forced").await?;
        self.complete_session_release(&snapshot.board_id, id)
            .await?;
        self.admin_events.boards_changed(&[&snapshot.board_id]);
        self.admin_events
            .invalidate(&["sessions", "runtimes", "session_history", "rentals"]);
        self.rental_changed.notify_one();
        crate::audit::system_event(
            self,
            "session.force_ended",
            "管理员强制结束会话，设备已禁用",
            "sessions",
            Some(id),
            true,
            serde_json::json!({"board_id":snapshot.board_id,"hardware_cleanup_confirmed":false}),
        )
        .await;
        Ok(Some(snapshot))
    }

    async fn process_release_job_inner(&self, job: ReleaseJob) {
        let session = job.session;
        let snapshot = session.snapshot().await;
        let board = session.board().clone();
        log::debug!(
            "processing release for session `{}` on board `{}` due to {:?}",
            snapshot.id,
            snapshot.board_id,
            job.reason
        );

        let mut session_tasks_stopped = false;
        let mut board_powered_off = matches!(board.power_management, PowerManagementConfig::Manual);
        let mut board_restored = board.reset_command.is_none();
        let mut release_settled = false;
        let mut tftp_cleaned = false;
        let mut failure_audited = false;

        loop {
            let mut errors = Vec::new();
            if let Err(error) = self
                .database
                .stopping_lease(&snapshot.id, job.reason.as_str())
                .await
            {
                errors.push(format!("failed to record lease stop: {error:#}"));
            }
            self.admin_events.invalidate(&["session_history"]);

            if !session_tasks_stopped {
                match self
                    .wait_for_session_tasks_to_stop(&session, RELEASE_WAIT_TIMEOUT)
                    .await
                {
                    Ok(()) => session_tasks_stopped = true,
                    Err(err) => errors.push(err),
                }
            }

            if session_tasks_stopped
                && let Err(error) = self.database.touch_lease(&session.snapshot().await).await
            {
                errors.push(format!("failed to checkpoint lease: {error:#}"));
            }

            if !board_powered_off {
                let outcome = if board.power_management.is_power_button() {
                    self.execute_session_power_action(
                        session.clone(),
                        crate::power_session::Request::Cleanup,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|error| error.to_string())
                } else {
                    retry_release_step(RELEASE_RETRY_ATTEMPTS, RELEASE_RETRY_DELAY, || {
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
                };
                match outcome {
                    Ok(()) => board_powered_off = true,
                    Err(err) => errors.push(format!("power-off failed: {err}")),
                }
            }

            if !release_settled && session_tasks_stopped && board_powered_off {
                if let Some(delay) = release_settle_delay(&board) {
                    tokio::time::sleep(delay).await;
                }
                release_settled = true;
            }

            if !board_restored && release_settled {
                match self.restore_board(&board).await {
                    Ok(()) => board_restored = true,
                    Err(error) => errors.push(error.to_string()),
                }
            }
            if !tftp_cleaned {
                let _files = session.file_gate.lock().await;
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
                && board_powered_off
                && board_restored
                && release_settled
                && tftp_cleaned
            {
                let completion = async {
                    self.database
                        .finish_lease(&snapshot.id, job.reason.as_str())
                        .await?;
                    self.complete_session_release(&snapshot.board_id, &snapshot.id)
                        .await
                }
                .await;
                match completion {
                    Ok(()) => {
                        self.admin_events
                            .invalidate(&["sessions", "session_history", "rentals"]);
                        self.rental_changed.notify_one();
                        let state = self.clone();
                        let id = snapshot.id.clone();
                        let board = snapshot.board_id.clone();
                        tokio::spawn(async move {
                            crate::audit::system_event(
                                &state,
                                "session.released",
                                "会话释放完成",
                                "sessions",
                                Some(&id),
                                true,
                                serde_json::json!({"board_id":board}),
                            )
                            .await;
                        });
                        return;
                    }
                    Err(err) => errors.push(format!("failed to mark board idle: {err:#}")),
                }
            }

            let message = errors.join("; ");
            if let Err(error) = self
                .database
                .lease_release_failed(&snapshot.id, &message)
                .await
            {
                log::warn!("failed to record lease release error: {error:#}");
            }
            self.admin_events.invalidate(&["session_history"]);
            if let Err(err) = self
                .mark_board_error(&snapshot.board_id, &snapshot.id, message.clone())
                .await
            {
                log::warn!(
                    "failed to mark board `{}` error after releasing session `{}`: {err:#}",
                    snapshot.board_id,
                    snapshot.id
                );
            }
            if !failure_audited {
                failure_audited = true;
                let state = self.clone();
                let id = snapshot.id.clone();
                let board = snapshot.board_id.clone();
                tokio::spawn(async move {
                    crate::audit::system_event(
                        &state,
                        "session.release_failed",
                        "会话释放失败，将继续重试",
                        "sessions",
                        Some(&id),
                        false,
                        serde_json::json!({"board_id":board}),
                    )
                    .await;
                });
            }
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
        ZHONGSHENG_RELEASE_SETTLE_DELAY, release_settle_delay,
    };
    use crate::test_support::build_test_app_state as build_app_state;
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

    fn button_board(port: String) -> BoardConfig {
        let mut board = sample_board("button-board");
        board.power_management =
            PowerManagementConfig::ZhongshengRelay(ZhongshengRelayPowerManagement {
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: port,
                },
                control: crate::RelayControl::PowerButton {
                    power_on_press_ms: 200,
                    power_off_press_ms: 200,
                },
            });
        board
    }

    #[test]
    #[cfg(unix)]
    fn candidate_resources_match_individual_discovery() {
        let relay = tempfile::NamedTempFile::new().unwrap();
        let mut board = button_board(relay.path().display().to_string());
        board.serial = Some(crate::config::SerialConfig {
            key: SerialPortKey {
                kind: SerialPortKeyKind::Qemu,
                value: "demo".into(),
            },
            baud_rate: 115200,
            resolved_device_path: None,
            resolved_usb_path: None,
        });
        assert_eq!(
            super::BoardPorts::default().board_resources(&board),
            ostool_core::resource::board_resources(&board)
        );
    }

    #[test]
    fn button_board_validation_rejects_out_of_range_duration() {
        let mut board = button_board("relay".into());
        for (on, off) in [(49, 200), (200, 1001)] {
            if let PowerManagementConfig::ZhongshengRelay(relay) = &mut board.power_management {
                relay.control = crate::RelayControl::PowerButton {
                    power_on_press_ms: on,
                    power_off_press_ms: off,
                };
            }
            assert!(board.validate().is_err());
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn button_startup_only_releases_even_when_disabled() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        let (port, _slave, server, mut requests, stop) = spawn_relay_test_server();
        let mut board = button_board(port);
        board.disabled = true;
        state.boards.write().await.insert(board.id.clone(), board);
        assert!(state.power_off_all_boards_on_startup().await.is_empty());
        let mut coils = Vec::new();
        while let Ok((_, _, coil)) = requests.try_recv() {
            coils.push(coil);
        }
        assert_eq!(coils, vec![false]);
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn button_cancelled_caller_still_releases() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        let (port, _slave, server, mut requests, stop) = spawn_relay_test_server();
        let board = button_board(port);
        let task = tokio::spawn(async move {
            state
                .execute_board_power_action(&board, crate::power::PowerAction::On)
                .await
        });
        loop {
            let (_, _, coil) = tokio::time::timeout(Duration::from_secs(3), requests.recv())
                .await
                .unwrap()
                .unwrap();
            if coil {
                break;
            }
        }
        task.abort();
        assert!(
            !tokio::time::timeout(Duration::from_secs(2), requests.recv())
                .await
                .unwrap()
                .unwrap()
                .2
        );
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn button_unopened_session_cleanup_never_presses() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        let (port, _slave, server, mut requests, stop) = spawn_relay_test_server();
        let board = button_board(port);
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        state.sync_board_runtime_states().await;
        let session = SessionState::new_with_actor(
            "button-session".into(),
            board.clone(),
            None,
            state.clone(),
        );
        state
            .claim_board_for_session(&board.id, "button-session")
            .await;
        state
            .sessions
            .write()
            .await
            .insert("button-session".into(), session);
        state
            .request_session_stop("button-session", SessionStopReason::SerialClosed)
            .await
            .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(3), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(!first.2);
        assert!(
            tokio::time::timeout(Duration::from_millis(600), requests.recv())
                .await
                .is_err(),
            "cleanup pressed a board that was never powered on"
        );
        state.remove_session("button-session").await.unwrap();
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn button_api_replay_and_cleanup_do_not_press_again() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        let (port, _slave, server, mut requests, stop) = spawn_relay_test_server();
        let board = button_board(port);
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        state.sync_board_runtime_states().await;
        let session = SessionState::new_with_actor(
            "button-api-session".into(),
            board.clone(),
            None,
            state.clone(),
        );
        state
            .claim_board_for_session(&board.id, "button-api-session")
            .await;
        state
            .sessions
            .write()
            .await
            .insert("button-api-session".into(), session.clone());
        let app = crate::test_support::authenticated_router(&state)
            .await
            .unwrap();
        let post = |action: &str, body: Option<&str>| {
            let mut request = Request::builder().method("POST").uri(format!(
                "/api/v1/sessions/button-api-session/board/power-{action}"
            ));
            if body.is_some() {
                request = request.header("content-type", "application/json");
            }
            request
                .body(Body::from(body.unwrap_or_default().to_owned()))
                .unwrap()
        };
        assert_eq!(
            app.clone()
                .oneshot(post("on", None))
                .await
                .unwrap()
                .status(),
            axum::http::StatusCode::BAD_REQUEST
        );
        assert!(requests.try_recv().is_err());
        assert_eq!(
            app.clone()
                .oneshot(post("on", Some("{}")))
                .await
                .unwrap()
                .status(),
            axum::http::StatusCode::BAD_REQUEST,
        );
        for (action, body, expected) in [
            ("on", r#"{"request_id":"on"}"#, axum::http::StatusCode::OK),
            ("on", r#"{"request_id":"on"}"#, axum::http::StatusCode::OK),
            (
                "off",
                r#"{"request_id":"on"}"#,
                axum::http::StatusCode::CONFLICT,
            ),
            ("off", r#"{"request_id":"off"}"#, axum::http::StatusCode::OK),
            ("off", r#"{"request_id":"off"}"#, axum::http::StatusCode::OK),
        ] {
            assert_eq!(
                app.clone()
                    .oneshot(post(action, Some(body)))
                    .await
                    .unwrap()
                    .status(),
                expected
            );
        }
        state
            .execute_session_power_action(session, crate::power_session::Request::AutomaticOn)
            .await
            .unwrap();
        state.remove_session("button-api-session").await.unwrap();
        let mut coils = Vec::new();
        while let Ok((_, _, coil)) = requests.try_recv() {
            coils.push(coil);
        }
        assert_eq!(coils, vec![false, true, false, false, true, false, false]);
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn button_cancelled_session_waiter_retains_the_action_and_reservation() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        let (port, _slave, server, mut requests, stop) = spawn_relay_test_server();
        let board = button_board(port);
        let session = SessionState::new(board.clone(), None);
        let worker_state = state.clone();
        let worker_session = session.clone();
        let task = tokio::spawn(async move {
            worker_state
                .execute_session_power_action(
                    worker_session,
                    crate::power_session::Request::Explicit {
                        id: "one",
                        action: crate::power::PowerAction::On,
                    },
                )
                .await
        });
        loop {
            if tokio::time::timeout(Duration::from_secs(3), requests.recv())
                .await
                .unwrap()
                .unwrap()
                .2
            {
                break;
            }
        }
        task.abort();
        let error = state
            .execute_session_power_action(
                session.clone(),
                crate::power_session::Request::Explicit {
                    id: "two",
                    action: crate::power::PowerAction::Off,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind, crate::power_session::ErrorKind::Conflict);
        assert!(
            state
                .reserve_power_serial(&board.power_management)
                .await
                .is_err()
        );
        assert!(
            !tokio::time::timeout(Duration::from_secs(2), requests.recv())
                .await
                .unwrap()
                .unwrap()
                .2
        );
        state
            .execute_session_power_action(
                session,
                crate::power_session::Request::Explicit {
                    id: "one",
                    action: crate::power::PowerAction::On,
                },
            )
            .await
            .unwrap();
        assert!(requests.try_recv().is_err());
        let _ = stop.send(());
        server.await.unwrap().unwrap();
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
        let config_path = root.join(".ostool-server.toml");
        let config = ServerConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            data_dir: root.join("data"),
            network: crate::TftpNetworkConfig {
                interface: "lo".into(),
            },
            ..ServerConfig::default()
        };
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        build_app_state(config_path, config, manager).await.unwrap()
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
        state.sync_board_runtime_states().await;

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
        state.sync_board_runtime_states().await;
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
        state.sync_board_runtime_states().await;
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        let mut shutdown = session.subscribe_shutdown();
        state.claim_board_for_session(&board.id, "session-1").await;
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
    async fn force_end_removes_failed_session_and_prevents_stale_release_jobs() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        let log = temp.path().join("power-off.log");
        let mut board = sample_board("force-board");
        board.power_management = PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: None,
            power_on_cmd: "true".into(),
            power_off_cmd: format!("printf off >> '{}'; exit 1", log.display()),
        });
        state.board_store.write_board(&board).await.unwrap();
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        state.sync_board_runtime_states().await;
        let snapshot = state
            .create_session(&board.board_type, &[], None)
            .await
            .unwrap();
        let old = state
            .sessions
            .read()
            .await
            .get(&snapshot.id)
            .cloned()
            .unwrap();
        let shutdown = old.subscribe_shutdown();
        state
            .request_session_stop(&snapshot.id, SessionStopReason::ApiDelete)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if state
                    .board_runtime_status(&board.id)
                    .await
                    .unwrap()
                    .lease_state
                    == BoardLeaseState::Error
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        {
            let _inventory = state.board_inventory_gate.lock().await;
            assert!(
                state
                    .force_end_session_locked(&snapshot.id)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        assert!(*shutdown.borrow());
        assert!(state.get_session(&snapshot.id).await.is_none());
        let disabled = state.board_store.load_all().await.unwrap();
        assert!(disabled[&board.id].disabled);
        let runtime = state.board_runtime_status(&board.id).await.unwrap();
        assert_eq!(runtime.lease_state, BoardLeaseState::Idle);
        assert!(runtime.active_session_id.is_none());
        assert!(
            state
                .create_session(&board.board_type, &[], None)
                .await
                .is_err()
        );
        let history = state
            .database
            .lease_page(&crate::persistence::leases::LeaseFilters::default())
            .await
            .unwrap();
        let record = history
            .items
            .iter()
            .find(|record| record.session_id == snapshot.id)
            .unwrap();
        assert!(record.ended_at.is_some());
        assert_eq!(record.end_reason.as_deref(), Some("admin_forced"));
        assert!(
            record
                .last_release_error
                .as_deref()
                .unwrap()
                .contains("power-off failed")
        );
        assert!(
            record
                .last_release_error
                .as_deref()
                .unwrap()
                .contains("管理员强制结束")
        );
        let before = fs::read_to_string(&log).unwrap();
        // Explicitly admit a new owner and then deliver a delayed old release job.
        state
            .boards
            .write()
            .await
            .get_mut(&board.id)
            .unwrap()
            .disabled = false;
        let replacement = state
            .create_session(&board.board_type, &[], None)
            .await
            .unwrap();
        state
            .process_release_job(super::ReleaseJob {
                session: old,
                reason: SessionStopReason::Expired,
            })
            .await;
        assert_eq!(fs::read_to_string(&log).unwrap(), before);
        assert_eq!(
            state
                .board_runtime_status(&board.id)
                .await
                .unwrap()
                .active_session_id
                .as_deref(),
            Some(replacement.id.as_str())
        );
        let _inventory = state.board_inventory_gate.lock().await;
        state
            .force_end_session_locked(&replacement.id)
            .await
            .unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn force_end_interrupts_a_blocked_power_command_without_waiting_for_recovery() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        let marker = temp.path().join("blocked-power.log");
        let mut board = sample_board("blocked-force-board");
        board.power_management = PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: None,
            power_on_cmd: "true".into(),
            power_off_cmd: format!("printf started > '{}'; sleep 60", marker.display()),
        });
        state.board_store.write_board(&board).await.unwrap();
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        state.sync_board_runtime_states().await;
        let session = state
            .create_session(&board.board_type, &[], None)
            .await
            .unwrap();
        state
            .request_session_stop(&session.id, SessionStopReason::ApiDelete)
            .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !marker.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let _inventory = state.board_inventory_gate.lock().await;
        tokio::time::timeout(
            Duration::from_secs(3),
            state.force_end_session_locked(&session.id),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(state.get_session(&session.id).await.is_none());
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
        state.sync_board_runtime_states().await;
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        state
            .database
            .start_lease(&session.snapshot().await, &board)
            .await
            .unwrap();
        state.claim_board_for_session(&board.id, "session-1").await;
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
        let history = state
            .database
            .lease_page(&crate::persistence::leases::LeaseFilters::default())
            .await
            .unwrap();
        assert!(history.items[0].ended_at.is_none());
        assert!(history.items[0].stop_requested_at.is_some());
        assert!(history.items[0].release_failures > 0);
        assert!(
            history.items[0]
                .last_release_error
                .as_deref()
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
        state.sync_board_runtime_states().await;
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        state
            .database
            .start_lease(&session.snapshot().await, &board)
            .await
            .unwrap();
        state.claim_board_for_session(&board.id, "session-1").await;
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
        let history = state
            .database
            .lease_page(&crate::persistence::leases::LeaseFilters::default())
            .await
            .unwrap();
        assert_eq!(
            history.items[0].end_reason.as_deref(),
            Some("client_released")
        );
        assert!(history.items[0].release_failures > 0);
        assert!(history.items[0].last_release_error.is_some());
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
        state.sync_board_runtime_states().await;
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        state.claim_board_for_session(&board.id, "session-1").await;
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
        state.sync_board_runtime_states().await;
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        state.claim_board_for_session(&board.id, "session-1").await;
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
