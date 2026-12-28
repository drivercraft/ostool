use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

use chrono::{DateTime, Duration, Utc};
use httpboot_protocol::{LoaderStatusPhase, LoaderStatusResponse};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, mpsc, watch};

use crate::{
    config::BoardConfig,
    runtime::{ReleaseJob, SessionHost},
};

pub const SESSION_TTL: Duration = crate::policy::SessionPolicy::LAB.heartbeat_ttl;

const SESSION_STATE_ACTIVE: u8 = 0;
const SESSION_STATE_RELEASING: u8 = 1;

#[derive(schemars::JsonSchema, Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionLifecycleState {
    Active,
    Releasing,
}

fn default_session_state() -> SessionLifecycleState {
    SessionLifecycleState::Active
}

impl SessionLifecycleState {
    fn as_u8(self) -> u8 {
        match self {
            Self::Active => SESSION_STATE_ACTIVE,
            Self::Releasing => SESSION_STATE_RELEASING,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            SESSION_STATE_RELEASING => Self::Releasing,
            _ => Self::Active,
        }
    }
}

pub use ostool_core::session::SessionStopReason;
#[derive(Debug)]
enum SessionCommand {
    Stop(SessionStopReason),
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub board_id: String,
    pub client_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_heartbeat_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub serial_connected: bool,
    #[serde(default)]
    pub serial_runtime: crate::serial::runtime::SerialRuntimeStatus,
    #[serde(default = "default_session_state")]
    pub state: SessionLifecycleState,
}

impl Session {
    pub fn new(board_id: String, client_name: Option<String>) -> Self {
        Self::new_with_id(uuid::Uuid::new_v4().to_string(), board_id, client_name)
    }

    pub fn new_with_id(id: String, board_id: String, client_name: Option<String>) -> Self {
        Self::with_ttl(id, board_id, client_name, SESSION_TTL)
    }

    pub(crate) fn with_ttl(
        id: String,
        board_id: String,
        client_name: Option<String>,
        ttl: Duration,
    ) -> Self {
        let now = Utc::now();
        Self {
            id,
            board_id,
            client_name,
            created_at: now,
            last_heartbeat_at: now,
            expires_at: now + ttl,
            serial_connected: false,
            serial_runtime: Default::default(),
            state: SessionLifecycleState::Active,
        }
    }

    pub fn touch(&mut self) {
        self.renew(SESSION_TTL);
    }

    fn renew(&mut self, ttl: Duration) {
        let now = Utc::now();
        self.last_heartbeat_at = now;
        self.expires_at = now + ttl;
    }
}

// Heartbeat TTL measures elapsed time. Rental grants end at a UTC timestamp
// and a renewal of one deadline must never extend the other.
#[derive(Debug)]
struct Deadlines {
    heartbeat: tokio::time::Instant,
    rental: Option<DateTime<Utc>>,
}
impl Deadlines {
    fn expired(&self) -> bool {
        tokio::time::Instant::now() >= self.heartbeat
            || self.rental.is_some_and(|end| end <= Utc::now())
    }
}

#[derive(Debug)]
pub struct SessionState {
    lease: std::sync::Mutex<Option<ostool_core::scheduler::ResourceLease>>,
    pub power_actions: Arc<crate::power_session::SessionPower>,
    pub uboot: crate::uboot::session::UbootSession,
    pub shell_commands: RwLock<std::collections::BTreeMap<uuid::Uuid, String>>,
    pub upload_gate: Arc<Mutex<()>>,
    pub file_gate: Mutex<()>,
    pub downloads: Arc<tokio::sync::Semaphore>,
    pub serial_runtime: Arc<crate::serial::runtime::SessionSerialRuntime>,
    pub release_gate: Mutex<()>,
    pub force_end: watch::Sender<bool>,
    boot_generation: watch::Sender<u64>,
    info: RwLock<Session>,
    heartbeat_ttl: Duration,
    deadlines: std::sync::Mutex<Deadlines>,
    retained: AtomicBool,
    board: BoardConfig,
    shutdown_tx: watch::Sender<bool>,
    lifecycle_state: AtomicU8,
    stop_requested: AtomicBool,
    serial_connected: AtomicBool,
    // Kernel storage and publication must not overlap another upload or handoff.
    pub boot_operation: Mutex<()>,
    loader: RwLock<SessionLoaderState>,
    handoff_observation: Mutex<Option<HandoffObservation>>,
    command_tx: Option<mpsc::UnboundedSender<SessionCommand>>,
}

#[derive(Debug, Default)]
struct SessionLoaderState {
    boot_command: Option<SessionBootCommand>,
    status: Option<LoaderStatusResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffObservation {
    generation: u64,
    boot_epoch: String,
    boot_id: String,
}

pub use ostool_core::session::{LoaderStatusUpdateError, SessionBootCommand};

impl SessionState {
    pub fn new(board: BoardConfig, client_name: Option<String>) -> Arc<Self> {
        Self::new_inner(
            Session::new(board.id.clone(), client_name),
            board,
            SESSION_TTL,
            None,
        )
    }

    pub fn new_with_actor(
        session_id: String,
        board: BoardConfig,
        client_name: Option<String>,
        app_state: impl SessionHost,
    ) -> Arc<Self> {
        let info = Session::with_ttl(
            session_id,
            board.id.clone(),
            client_name,
            app_state.policy.heartbeat_ttl,
        );
        Self::start_actor(info, board, app_state)
    }

    pub(crate) fn start_actor(
        info: Session,
        board: BoardConfig,
        app_state: impl SessionHost,
    ) -> Arc<Self> {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let session = Self::new_inner(
            info,
            board,
            app_state.policy.heartbeat_ttl,
            Some(command_tx),
        );
        tokio::spawn(run_session_actor(app_state, session.clone(), command_rx));
        session
    }

    fn new_inner(
        info: Session,
        board: BoardConfig,
        ttl: Duration,
        command_tx: Option<mpsc::UnboundedSender<SessionCommand>>,
    ) -> Arc<Self> {
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        Arc::new(Self {
            power_actions: Arc::default(),
            lease: Default::default(),
            uboot: Default::default(),
            shell_commands: Default::default(),
            upload_gate: Arc::new(Mutex::new(())),
            file_gate: Mutex::new(()),
            downloads: Arc::new(tokio::sync::Semaphore::new(2)),
            serial_runtime: Arc::default(),
            release_gate: Mutex::new(()),
            force_end: watch::channel(false).0,
            boot_generation: watch::channel(0).0,
            heartbeat_ttl: ttl,
            deadlines: std::sync::Mutex::new(Deadlines {
                heartbeat: tokio::time::Instant::now() + ttl.to_std().expect("positive TTL"),
                rental: None,
            }),
            retained: AtomicBool::new(false),
            info: RwLock::new(info),
            board,
            shutdown_tx,
            lifecycle_state: AtomicU8::new(SessionLifecycleState::Active.as_u8()),
            stop_requested: AtomicBool::new(false),
            serial_connected: AtomicBool::new(false),
            boot_operation: Mutex::new(()),
            loader: RwLock::new(SessionLoaderState::default()),
            handoff_observation: Mutex::new(None),
            command_tx,
        })
    }

    pub fn install_lease(&self, mut lease: ostool_core::scheduler::ResourceLease) {
        let mut slot = self.lease.lock().unwrap();
        assert!(slot.is_none());
        lease.activate();
        *slot = Some(lease);
    }
    pub fn quarantine(&self, reason: String) {
        if let Some(lease) = self.lease.lock().unwrap().as_ref() {
            lease.quarantine(reason);
        }
    }
    pub fn abandon_lease(&self, reason: String) {
        if let Some(lease) = self.lease.lock().unwrap().take() {
            lease.quarantine(reason);
            // Dropping an active lease keeps its resources quarantined across restarts.
        }
    }
    pub(crate) fn record_completion(
        &self,
        root: &std::path::Path,
        mut record: ostool_core::scheduler::Completion,
    ) -> anyhow::Result<(std::path::PathBuf, ostool_core::scheduler::Completion)> {
        let mut slot = self.lease.lock().unwrap();
        let lease = slot
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("lease already released"))?;
        record.generation = lease.generation();
        let path = lease.record_completion(root, &record)?;
        Ok((path, record))
    }

    pub fn finish_release(&self) -> anyhow::Result<()> {
        self.lease
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| anyhow::anyhow!("lease already released"))?
            .cleaned();
        Ok(())
    }
    pub fn subscribe_boot_generation(&self) -> watch::Receiver<u64> {
        self.boot_generation.subscribe()
    }
    pub async fn change_power(&self, powered: bool) {
        self.clear_handoff_observation().await;
        self.boot_generation
            .send_modify(|g| *g = g.checked_add(1).expect("boot generation exhausted"));
        self.serial_runtime.restart(powered).await;
    }
    pub fn board(&self) -> &BoardConfig {
        &self.board
    }

    pub fn lifecycle_state(&self) -> SessionLifecycleState {
        SessionLifecycleState::from_u8(self.lifecycle_state.load(Ordering::Acquire))
    }

    pub async fn snapshot(&self) -> Session {
        let mut info = self.info.read().await.clone();
        info.serial_connected = self.serial_connected.load(Ordering::Acquire);
        info.state = self.lifecycle_state();
        info.serial_runtime = self.serial_runtime.snapshot();
        info
    }

    pub fn has_rental(&self) -> bool {
        self.deadlines.lock().unwrap().rental.is_some()
    }

    fn ttl(&self) -> Duration {
        if self.is_retained() {
            Duration::hours(1)
        } else {
            self.heartbeat_ttl
        }
    }

    pub async fn bind_rental_deadline(&self, deadline: DateTime<Utc>) {
        let mut info = self.info.write().await;
        self.deadlines.lock().unwrap().rental = Some(deadline);
        info.expires_at = (info.last_heartbeat_at + self.ttl()).min(deadline);
    }

    pub async fn heartbeat(&self) -> Session {
        let mut info = self.info.write().await;
        let mut deadlines = self.deadlines.lock().unwrap();
        if deadlines.expired() {
            self.request_stop(SessionStopReason::Expired);
        } else if !self.is_stop_requested() && !self.is_releasing() {
            let ttl = self.ttl();
            info.renew(ttl);
            if let Some(end) = deadlines.rental {
                info.expires_at = info.expires_at.min(end);
            }
            deadlines.heartbeat = tokio::time::Instant::now() + ttl.to_std().expect("positive TTL");
        }
        info.serial_connected = self.serial_connected.load(Ordering::Acquire);
        info.state = self.lifecycle_state();
        info.serial_runtime = self.serial_runtime.snapshot();
        info.clone()
    }

    pub fn is_retained(&self) -> bool {
        self.retained.load(Ordering::Acquire)
    }
    pub async fn retain(&self) -> Session {
        self.retained.store(true, Ordering::Release);
        self.heartbeat().await
    }
    pub fn expire_if_due(&self) -> bool {
        let deadlines = self.deadlines.lock().unwrap();
        if self.is_stop_requested() || self.is_releasing() || !deadlines.expired() {
            return false;
        }
        self.request_stop(SessionStopReason::Expired);
        true
    }
    pub fn begin_release(&self) -> bool {
        let started = self
            .lifecycle_state
            .compare_exchange(
                SessionLifecycleState::Active.as_u8(),
                SessionLifecycleState::Releasing.as_u8(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok();
        if started && let Some(lease) = self.lease.lock().unwrap().as_ref() {
            lease.releasing();
        }
        started
    }

    pub fn is_releasing(&self) -> bool {
        self.lifecycle_state() == SessionLifecycleState::Releasing
    }

    pub fn is_stop_requested(&self) -> bool {
        self.stop_requested.load(Ordering::Acquire)
    }

    pub fn request_stop(&self, reason: SessionStopReason) {
        if self.is_releasing() {
            return;
        }

        if self
            .stop_requested
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        if let Some(command_tx) = &self.command_tx {
            let _ = command_tx.send(SessionCommand::Stop(reason));
        }
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    pub fn signal_shutdown(&self) {
        self.shutdown_tx.send_replace(true);
    }

    pub fn try_set_serial_connected(&self) -> bool {
        self.serial_connected
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn clear_serial_connected(&self) {
        self.serial_connected.store(false, Ordering::Release);
    }

    pub fn set_serial_connected(&self, connected: bool) {
        self.serial_connected.store(connected, Ordering::Release);
    }

    pub fn is_serial_connected(&self) -> bool {
        self.serial_connected.load(Ordering::Acquire)
    }

    pub async fn publish_boot_command(&self, command: SessionBootCommand) {
        self.clear_handoff_observation().await;
        let mut loader = self.loader.write().await;
        loader.boot_command = Some(command);
        loader.status = None;
    }

    pub async fn boot_command(&self) -> Option<SessionBootCommand> {
        self.loader.read().await.boot_command.clone()
    }

    pub async fn update_loader_status(
        &self,
        boot_epoch: String,
        boot_id: &str,
        status: LoaderStatusPhase,
    ) -> Result<(), LoaderStatusUpdateError> {
        let session_id = self.info.read().await.id.clone();
        let mut loader = self.loader.write().await;
        let Some(command) = loader.boot_command.as_ref() else {
            return Err(LoaderStatusUpdateError::NoBootCommand);
        };
        if command.boot_id != boot_id {
            return Err(LoaderStatusUpdateError::StaleBoot);
        }
        if loader.status.as_ref().is_some_and(|status| {
            status.boot_id == boot_id
                && matches!(
                    status.status.as_ref(),
                    Some(LoaderStatusPhase::Failed { .. })
                )
        }) {
            return Ok(());
        }
        loader.status = Some(LoaderStatusResponse {
            session_id,
            boot_id: boot_id.to_string(),
            boot_epoch: Some(boot_epoch),
            status: Some(status),
        });
        Ok(())
    }

    pub async fn loader_status(&self) -> Option<LoaderStatusResponse> {
        let loader = self.loader.read().await;
        let command = loader.boot_command.clone();
        let status = loader.status.clone();
        drop(loader);
        if status.is_some() {
            return status;
        }
        let command = command?;
        Some(LoaderStatusResponse {
            session_id: self.info.read().await.id.clone(),
            boot_id: command.boot_id,
            boot_epoch: None,
            status: None,
        })
    }

    pub async fn handoff_was_submitted(&self, boot_id: &str) -> bool {
        self.loader
            .read()
            .await
            .status
            .as_ref()
            .is_some_and(|status| {
                status.boot_id == boot_id
                    && matches!(
                        status.status.as_ref(),
                        Some(LoaderStatusPhase::ReadyToHandoff)
                    )
            })
    }

    pub async fn observed_handoff_for_generation(
        &self,
        generation: u64,
    ) -> Option<(String, String)> {
        let mut observation = self.handoff_observation.lock().await;
        if observation
            .as_ref()
            .is_some_and(|current| current.generation != generation)
        {
            *observation = None;
        }
        observation
            .as_ref()
            .map(|current| (current.boot_epoch.clone(), current.boot_id.clone()))
    }

    pub async fn mark_handoff_unconfirmed(
        &self,
        generation: u64,
        boot_epoch: String,
        boot_id: String,
    ) {
        *self.handoff_observation.lock().await = Some(HandoffObservation {
            generation,
            boot_epoch,
            boot_id,
        });
    }

    async fn clear_handoff_observation(&self) {
        *self.handoff_observation.lock().await = None;
    }
}

impl Drop for SessionState {
    fn drop(&mut self) {
        if self.lifecycle_state() != SessionLifecycleState::Active {
            return;
        }

        if let Some(command_tx) = &self.command_tx {
            let _ = command_tx.send(SessionCommand::Stop(SessionStopReason::Dropped));
        }
    }
}

async fn run_session_actor(
    app_state: impl SessionHost,
    session: Arc<SessionState>,
    mut command_rx: mpsc::UnboundedReceiver<SessionCommand>,
) {
    if let Some(SessionCommand::Stop(reason)) = command_rx.recv().await {
        if !session.begin_release() {
            return;
        }

        session.signal_shutdown();
        app_state.invalidate(&["runtimes"]);
        crate::release::release(&app_state, ReleaseJob { session, reason }).await;
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use httpboot_protocol::LoaderStatusPhase;

    use super::{SESSION_TTL, Session, SessionBootCommand, SessionLifecycleState, SessionState};
    use crate::config::{
        BoardConfig, BootConfig, CustomPowerManagement, PowerManagementConfig, PxeProfile,
    };

    fn sample_board() -> BoardConfig {
        BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "demo".into(),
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
    fn session_new_uses_fixed_ttl() {
        let session = Session::new("demo".into(), Some("client".into()));
        assert_eq!(session.expires_at - session.created_at, SESSION_TTL);
        assert!(SESSION_TTL >= chrono::Duration::seconds(10));
        assert_eq!(session.last_heartbeat_at, session.created_at);
        assert_eq!(session.state, SessionLifecycleState::Active);
    }

    #[tokio::test]
    async fn session_state_heartbeat_updates_expiry() {
        let state = SessionState::new(sample_board(), Some("client".into()));
        let first = state.snapshot().await;
        thread::sleep(std::time::Duration::from_millis(10));
        let updated = state.heartbeat().await;
        assert!(updated.last_heartbeat_at > first.last_heartbeat_at);
        assert!(updated.expires_at > first.expires_at);
    }

    #[tokio::test]
    async fn rental_extension_is_bounded_by_heartbeat_and_expiry_cannot_be_renewed() {
        let state = SessionState::new(sample_board(), None);
        let original = state.snapshot().await;
        let end = original.created_at + chrono::Duration::seconds(5);
        state.bind_rental_deadline(end).await;
        assert_eq!(state.snapshot().await.expires_at, end);
        state
            .bind_rental_deadline(original.expires_at + SESSION_TTL)
            .await;
        assert_eq!(state.snapshot().await.expires_at, original.expires_at);
        state.bind_rental_deadline(original.created_at).await;
        assert_eq!(state.heartbeat().await.expires_at, original.created_at);
        assert!(state.is_stop_requested());
        assert!(!state.expire_if_due());
    }

    #[test]
    fn session_state_release_is_idempotent() {
        let state = SessionState::new(sample_board(), None);
        assert!(state.begin_release());
        assert!(!state.begin_release());
        assert!(state.is_releasing());
    }

    #[tokio::test]
    async fn publishing_a_new_boot_atomically_discards_the_old_generation_status() {
        let state = SessionState::new(sample_board(), None);
        let command = |boot_id: &str| SessionBootCommand {
            dtb: None,
            boot_id: boot_id.into(),
            kernel_path: "/kernel.elf".into(),
            kernel_size: 4096,
            kernel_sha256: "00".repeat(32),
            initramfs: None,
            cmdline: None,
        };
        state.publish_boot_command(command("boot-1")).await;
        state
            .update_loader_status("epoch-1".into(), "boot-1", LoaderStatusPhase::Verified)
            .await
            .unwrap();

        state.publish_boot_command(command("boot-2")).await;
        let status = state.loader_status().await.unwrap();
        assert_eq!(status.boot_id, "boot-2");
        assert_eq!(status.boot_epoch, None);
        assert_eq!(status.status, None);
    }

    #[tokio::test]
    async fn failed_status_is_not_cleared_by_a_later_update_for_the_same_boot() {
        let state = SessionState::new(sample_board(), None);
        let command = SessionBootCommand {
            dtb: None,
            boot_id: "boot-1".into(),
            kernel_path: "/kernel.elf".into(),
            kernel_size: 4096,
            kernel_sha256: "00".repeat(32),
            initramfs: None,
            cmdline: None,
        };
        state.publish_boot_command(command).await;
        state
            .update_loader_status(
                "epoch-1".into(),
                "boot-1",
                LoaderStatusPhase::Failed {
                    code: "invalid_elf".into(),
                    message: "bad entry".into(),
                },
            )
            .await
            .unwrap();
        state
            .update_loader_status("epoch-1".into(), "boot-1", LoaderStatusPhase::Verified)
            .await
            .unwrap();
        assert!(matches!(
            state.loader_status().await.unwrap().status,
            Some(LoaderStatusPhase::Failed { code, message })
                if code == "invalid_elf" && message == "bad entry"
        ));
    }
}
