use std::{path::PathBuf, sync::Arc, time::Duration};

#[cfg(test)]
use ostool_service::release::{
    RELEASE_COMPLETION_TIMEOUT, RELEASE_RETRY_ATTEMPTS, ZHONGSHENG_RELEASE_SETTLE_DELAY,
};
use ostool_service::{
    runtime::{Runtime, SessionHost},
    state::StoredSettings,
};
use tokio::sync::RwLock;

use crate::{
    config::ServerConfig,
    persistence::Database,
    session::{Session, SessionStopReason},
    tftp::service::TftpManager,
    virtual_qemu::VirtualBoardManager,
};

pub use ostool_service::runtime::TouchSessionError;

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

pub use ostool_core::resource::{
    BoardLeaseState, BoardPowerStatusSnapshot, BoardRuntimeState, BoardRuntimeStatusSnapshot,
};

#[derive(Clone)]
pub struct AppState {
    pub runtime: Runtime,
    pub security_cache: Option<crate::security::cache::SecurityCache>,
    pub(crate) dev_registration_codes: Arc<crate::security::mail::DevRegistrationCodes>,
    pub security_revision: Arc<std::sync::atomic::AtomicU64>,
    pub audit: crate::audit::AuditHealth,
    pub monitor: crate::dashboard::Monitor,
    pub database: Database,
    pub config_path: Arc<PathBuf>,
    pub config: Arc<RwLock<ServerConfig>>,
    pub(crate) rental_changed: Arc<tokio::sync::Notify>,
}

pub async fn build_app_state(
    config_path: PathBuf,
    mut config: ServerConfig,
    mut tftp_manager: Arc<dyn TftpManager>,
) -> anyhow::Result<AppState> {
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
    let database = Database::open(&config.database, &config.data_dir).await?;
    crate::api::site::initialize(&database).await?;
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
    let policy = ostool_service::policy::SessionPolicy::LAB;
    let scheduler = if cfg!(test) {
        Default::default()
    } else {
        ostool_core::scheduler::ResourceScheduler::machine()?
            .with_recovery(config.data_dir.join("recovery"))?
    };
    let virtual_boards = VirtualBoardManager::new(config.virtual_qemu.clone());
    #[cfg(test)]
    let virtual_boards = virtual_boards.with_serial_ip(std::net::Ipv4Addr::LOCALHOST);
    let runtime = Runtime::new(
        policy,
        scheduler,
        ostool_service::runtime::Storage::Lab(database.clone().into()),
        virtual_boards,
        tftp_manager,
        config.data_dir.clone(),
    )
    .await?;
    let state = AppState {
        runtime,
        security_cache,
        dev_registration_codes: Arc::new(crate::security::mail::DevRegistrationCodes::default()),
        security_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        audit: crate::audit::AuditHealth::default(),
        monitor: crate::dashboard::Monitor::default(),
        database,
        config_path: Arc::new(config_path),
        config: Arc::new(RwLock::new(config)),
        rental_changed: Arc::new(tokio::sync::Notify::new()),
    };

    state.refresh_serial_exclusions().await?;
    state.admin_events.start(state.clone());
    state.loader_registry.start_deadlines();

    if state.config.read().await.edition.is_public() {
        crate::api::rentals::start_deadlines(state.clone());
    }

    Ok(state)
}

impl std::ops::Deref for AppState {
    type Target = Runtime;
    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

#[async_trait::async_trait]
impl SessionHost for AppState {
    const RETRY_DELAY: Duration = if cfg!(test) {
        Duration::from_millis(100)
    } else {
        Duration::from_secs(5)
    };

    fn release_failed(&self, snapshot: &Session) {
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

    fn released(&self, snapshot: &Session) {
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
    }
}

impl AppState {
    pub async fn cleanup_expired_sessions(&self) -> anyhow::Result<Vec<String>> {
        if self.config.read().await.edition.is_public() && !self.sessions.read().await.is_empty() {
            let _gate = self.rental_gate.lock().await;
            if let Err(error) = crate::api::rentals::enforce(self).await {
                // Never leave active member serial streams running after a
                // failed authorization lookup. Local/admin sessions are exempt.
                for session in self.sessions.read().await.values() {
                    if session.has_rental() {
                        session.request_stop(SessionStopReason::AuthorizationUnavailable);
                    }
                }
                log::warn!("failed to validate active rentals: {}", error.message);
            }
        }
        self.runtime.cleanup_expired_sessions().await
    }

    pub async fn ensure_data_dirs(&self) -> anyhow::Result<()> {
        let config = self.config.read().await.clone();
        tokio::fs::create_dir_all(&config.data_dir).await?;
        tokio::fs::create_dir_all(config.tftp.root_dir()).await?;
        Ok(())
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
}

#[cfg(test)]
mod tests {
    use super::SessionHost;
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
        ZHONGSHENG_RELEASE_SETTLE_DELAY,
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
            crate::serial::ports::BoardPorts::default().board_resources(&board),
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
        let session = SessionState::new_with_actor(
            "button-session".into(),
            board.clone(),
            None,
            state.clone(),
        );
        session.install_lease(
            state
                .scheduler
                .acquire(
                    "button-session".into(),
                    vec![ostool_core::resource::board_resources(&board)],
                    None,
                )
                .await
                .unwrap()
                .1,
        );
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
        let session = SessionState::new_with_actor(
            "button-api-session".into(),
            board.clone(),
            None,
            state.clone(),
        );
        session.install_lease(
            state
                .scheduler
                .acquire(
                    "button-api-session".into(),
                    vec![ostool_core::resource::board_resources(&board)],
                    None,
                )
                .await
                .unwrap()
                .1,
        );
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
    async fn create_session_reserves_board_in_scheduler() {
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
        session.install_lease(
            state
                .scheduler
                .acquire(
                    "session-1".into(),
                    vec![ostool_core::resource::board_resources(&board)],
                    None,
                )
                .await
                .unwrap()
                .1,
        );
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
        assert_eq!(runtime.lease_state, BoardLeaseState::Error);
        assert!(
            state
                .scheduler
                .busy(&ostool_core::resource::board_resources(&board))
        );
        assert!(runtime.active_session_id.is_none());
        assert!(
            state
                .create_session(&board.board_type, &[], None)
                .await
                .is_err()
        );
        let history = state
            .history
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
        // Re-enabling alone must not bypass hardware quarantine.
        state
            .boards
            .write()
            .await
            .get_mut(&board.id)
            .unwrap()
            .disabled = false;
        assert!(
            state
                .create_session(&board.board_type, &[], None)
                .await
                .is_err()
        );
        // Simulate restart after offline verification and removal of the recovery marker.
        let mut state = state;
        state.runtime.scheduler = Default::default();
        let replacement = state
            .create_session(&board.board_type, &[], None)
            .await
            .unwrap();
        ostool_service::release::release(
            &state,
            ostool_service::runtime::ReleaseJob {
                session: old,
                reason: SessionStopReason::Expired,
            },
        )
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
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        state
            .history
            .start_lease(&session.snapshot().await, &board)
            .await
            .unwrap();
        session.install_lease(
            state
                .scheduler
                .acquire(
                    "session-1".into(),
                    vec![ostool_core::resource::board_resources(&board)],
                    None,
                )
                .await
                .unwrap()
                .1,
        );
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
            .history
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
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        state
            .history
            .start_lease(&session.snapshot().await, &board)
            .await
            .unwrap();
        session.install_lease(
            state
                .scheduler
                .acquire(
                    "session-1".into(),
                    vec![ostool_core::resource::board_resources(&board)],
                    None,
                )
                .await
                .unwrap()
                .1,
        );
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
            .history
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
        let session =
            SessionState::new_with_actor("session-1".into(), board.clone(), None, state.clone());
        session.install_lease(
            state
                .scheduler
                .acquire(
                    "session-1".into(),
                    vec![ostool_core::resource::board_resources(&board)],
                    None,
                )
                .await
                .unwrap()
                .1,
        );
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
        session.install_lease(
            state
                .scheduler
                .acquire(
                    "session-1".into(),
                    vec![ostool_core::resource::board_resources(&board)],
                    None,
                )
                .await
                .unwrap()
                .1,
        );
        state
            .sessions
            .write()
            .await
            .insert("session-1".into(), session);

        let started = tokio::time::Instant::now();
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

        // The settle interval is a minimum. History and file cleanup also
        // have to finish before the scheduler can hand the board over.
        state
            .wait_for_session_removed("session-1", RELEASE_COMPLETION_TIMEOUT)
            .await
            .unwrap();
        assert!(started.elapsed() >= ZHONGSHENG_RELEASE_SETTLE_DELAY);
        let runtime = state.board_runtime_status("board-1").await.unwrap();
        assert_eq!(runtime.lease_state, BoardLeaseState::Idle);
        assert!(runtime.active_session_id.is_none());

        let _ = stop_tx.send(());
        let _ = server.await.unwrap();
    }
}
