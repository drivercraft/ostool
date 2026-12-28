use std::{path::PathBuf, sync::Arc};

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
            ..Self::from(&config.runtime)
        }
    }
}

pub use ostool_core::resource::{
    BoardLeaseState, BoardPowerStatusSnapshot, BoardRuntimeState, BoardRuntimeStatusSnapshot,
};

#[derive(Clone)]
pub struct AppState {
    pub runtime: Runtime,
    pub rate_limiter: Option<Arc<crate::security::rate_limit::RateLimiter>>,
    pub(crate) dev_registration_codes: Arc<crate::security::mail::DevRegistrationCodes>,
    pub security_revision: Arc<std::sync::atomic::AtomicU64>,
    pub audit: crate::audit::AuditHealth,
    pub monitor: crate::dashboard::Monitor,
    pub database: Database,
    pub config_path: Arc<PathBuf>,
    pub config: Arc<RwLock<ServerConfig>>,
    pub(crate) rental_changed: Arc<tokio::sync::Notify>,
    pub settings_revision: Arc<std::sync::atomic::AtomicI64>,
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
    let database = Database::open(&config.database, &config.data_dir).await?;
    let rate_limiter = config.edition.is_public().then(|| {
        Arc::new(crate::security::rate_limit::RateLimiter::new(
            database.clone(),
        ))
    });
    database.initialize_site().await?;
    let (settings, settings_revision) = database
        .initialize_record_with_revision("settings", &StoredSettings::from(&config))
        .await?;
    {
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
        ostool_service::runtime::Storage::Lab(
            database.clone().into(),
            Arc::new(crate::persistence::LabLeases),
        ),
        virtual_boards,
        tftp_manager,
        config.data_dir.clone(),
    )
    .await?;
    let mut state = AppState {
        runtime,
        rate_limiter,
        dev_registration_codes: Arc::new(crate::security::mail::DevRegistrationCodes::default()),
        security_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        audit: crate::audit::AuditHealth::default(),
        monitor: crate::dashboard::Monitor::default(),
        database,
        config_path: Arc::new(config_path),
        config: Arc::new(RwLock::new(config)),
        rental_changed: Arc::new(tokio::sync::Notify::new()),
        settings_revision: Arc::new(std::sync::atomic::AtomicI64::new(settings_revision)),
    };

    state.refresh_serial_exclusions().await?;
    let mut workers = Runtime::background_tasks(state.clone());
    if state.config.read().await.edition.is_public() {
        workers.spawn(crate::api::rentals::run_deadlines(state.clone()));
    }
    state.runtime.workers = Arc::new(workers);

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
            let _gate = self.admission_gate.lock().await;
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

    pub async fn update_runtime_settings(
        &self,
        network: crate::TftpNetworkConfig,
        upload_limits: crate::UploadLimitsConfig,
        audit_retention_days: Option<u32>,
        expected_revision: i64,
        can_manage_audit: bool,
    ) -> Result<ostool_service::api::models::AdminServerConfigResponse, crate::api::error::ApiError>
    {
        let _inventory = self.board_inventory_gate.lock().await;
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
        let revision = self
            .persist_settings(
                &next,
                next.audit.retention_days,
                next.edition.is_public(),
                expected_revision,
            )
            .await?;
        *config = next;
        self.settings_revision
            .store(revision, std::sync::atomic::Ordering::Release);
        Ok(ostool_service::api::router::server_config_response(
            &config,
            Some(retention),
            revision,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::SessionHost;
    use std::{fs, path::Path, sync::Arc, time::Duration};

    #[cfg(unix)]
    use ostool_core::relay_test::spawn_relay_test_server;
    use tempfile::tempdir;

    use super::BoardLeaseState;
    use crate::test_support::build_test_app_state as build_app_state;
    use crate::{
        ServerConfig,
        config::{
            BoardConfig, BootConfig, CustomPowerManagement, PowerManagementConfig, PxeProfile,
            SerialPortKey, SerialPortKeyKind, ZhongshengRelayPowerManagement,
        },
        session::{SessionState, SessionStopReason},
        tftp::service::{TftpManager, build_tftp_manager},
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
            ostool_service::serial::ports::BoardPorts::default().board_resources(&board),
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

    async fn test_state(root: &Path) -> super::AppState {
        let config_path = root.join(".ostool-server.toml");
        let config = ServerConfig {
            runtime: ostool_service::RuntimeConfig {
                listen_addr: "127.0.0.1:0".parse().unwrap(),
                data_dir: root.join("data"),
                network: crate::TftpNetworkConfig {
                    interface: "lo".into(),
                },

                ..Default::default()
            },
            ..ServerConfig::default()
        };
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        build_app_state(config_path, config, manager).await.unwrap()
    }

    #[tokio::test]
    async fn forced_release_storage_failure_does_not_block_other_boards() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        for id in ["a", "b"] {
            let mut board = sample_board(id);
            board.power_management = PowerManagementConfig::Manual;
            board.serial = None;
            state.board_store.write_board(&board).await.unwrap();
            state.boards.write().await.insert(id.into(), board);
        }
        let kind = state.boards.read().await["a"].board_type.clone();
        let a = state
            .create_session_with_board_id(&kind, "a", &[], None)
            .await
            .unwrap();
        let root = state.data_dir.join("recovery");
        fs::write(&root, "not a directory").unwrap();
        let other = state.clone();
        let force = tokio::spawn(async move { other.force_end_session(&a.id).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !state
                .board_runtime_status("a")
                .await
                .unwrap()
                .persistence_pending
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(state.boards.read().await["a"].disabled);
        let b = tokio::time::timeout(
            Duration::from_secs(2),
            state.create_session_with_board_id(&kind, "b", &[], None),
        )
        .await
        .unwrap()
        .unwrap();
        fs::remove_file(root).unwrap();
        tokio::time::timeout(Duration::from_secs(5), force)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            state.board_runtime_status("a").await.unwrap().lease_state,
            BoardLeaseState::Error
        );
        state.remove_session(&b.id).await.unwrap();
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
        assert!(
            state
                .force_end_session(&snapshot.id)
                .await
                .unwrap()
                .is_some()
        );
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
        let version = state.board_store.version(&board.id).await.unwrap().unwrap();
        assert!(
            state
                .force_end_owned_session(&snapshot.id, Some((&board.id, &version)))
                .await
                .unwrap()
                .is_none()
        );
        assert!(state.get_session(&replacement.id).await.is_some());
        assert_eq!(
            state.board_store.version(&board.id).await.unwrap(),
            Some(version)
        );
        state.force_end_session(&replacement.id).await.unwrap();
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
        tokio::time::timeout(Duration::from_secs(3), state.force_end_session(&session.id))
            .await
            .unwrap()
            .unwrap();
        assert!(state.get_session(&session.id).await.is_none());
    }
}
