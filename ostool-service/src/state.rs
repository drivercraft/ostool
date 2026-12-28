use std::sync::Arc;

use ostool_core::scheduler::ResourceScheduler;
use tokio::sync::RwLock;

use crate::{
    config::RuntimeConfig,
    policy::SessionPolicy,
    runtime::{Runtime, SessionHost},
    tftp::service::TftpManager,
    virtual_qemu::VirtualBoardManager,
};

#[cfg(test)]
use crate::release::{
    RELEASE_COMPLETION_TIMEOUT, RELEASE_RETRY_ATTEMPTS, ZHONGSHENG_RELEASE_SETTLE_DELAY,
    release_settle_delay,
};

pub use crate::runtime::TouchSessionError;
pub use ostool_core::resource::{
    BoardLeaseState, BoardPowerStatusSnapshot, BoardRuntimeState, BoardRuntimeStatusSnapshot,
};

#[derive(Clone)]
pub struct AppState {
    pub runtime: Runtime,
    pub config: Arc<RwLock<RuntimeConfig>>,
    pub settings_revision: Arc<std::sync::atomic::AtomicI64>,
}

#[cfg(test)]
pub(crate) async fn build_lab_fixture(
    config: RuntimeConfig,
    tftp_manager: Arc<dyn TftpManager>,
) -> anyhow::Result<AppState> {
    build_with_policy(config, tftp_manager, SessionPolicy::LAB).await
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct StoredSettings {
    #[serde(default)]
    pub audit_retention_days: Option<u32>,
    pub network: crate::config::TftpNetworkConfig,
    pub upload_limits: crate::config::UploadLimitsConfig,
    pub tftp: crate::config::TftpConfig,
}

impl From<&RuntimeConfig> for StoredSettings {
    fn from(config: &RuntimeConfig) -> Self {
        Self {
            audit_retention_days: None,
            network: config.network.clone(),
            upload_limits: config.upload_limits.clone(),
            tftp: config.tftp.clone(),
        }
    }
}
pub(crate) async fn build_with_policy(
    mut config: RuntimeConfig,
    tftp_manager: Arc<dyn TftpManager>,
    policy: SessionPolicy,
) -> anyhow::Result<AppState> {
    tokio::fs::create_dir_all(&config.data_dir).await?;
    let path = config.data_dir.join("ostool.sqlite3");
    if !tokio::fs::try_exists(&path).await? {
        for (directory, extension) in [
            (&config.data_dir.join("boards"), "toml"),
            (&config.data_dir.join("dtbs"), "dtb"),
        ] {
            if !tokio::fs::try_exists(directory).await? {
                continue;
            }
            let mut entries = tokio::fs::read_dir(directory).await?;
            while let Some(entry) = entries.next_entry().await? {
                if entry.path().extension().is_some_and(|ext| ext == extension) {
                    anyhow::bail!(
                        "legacy inventory found in {}; stop the service and run ostool-server-migrate-boards --sqlite {} before starting",
                        directory.display(),
                        path.display()
                    );
                }
            }
        }
    }
    let database = crate::persistence::Database::sqlite(&path).await?;
    let local = policy.is_local();
    let (settings, settings_revision) = database
        .initialize_record_with_revision("settings", &StoredSettings::from(&config))
        .await?;
    settings.upload_limits.validate(false)?;
    config.upload_limits = settings.upload_limits;
    config.network = settings.network;
    // A private Local service cannot enable a network listener from stored settings.
    let tftp_manager =
        if !local && serde_json::to_value(&settings.tftp)? != serde_json::to_value(&config.tftp)? {
            config.tftp = settings.tftp;
            crate::tftp::service::build_tftp_manager(&config.tftp)
        } else {
            tftp_manager
        };
    let scheduler = if cfg!(test) {
        ResourceScheduler::default()
    } else if local {
        ResourceScheduler::machine()?.with_recovery(config.data_dir.join("recovery"))?
    } else {
        ResourceScheduler::machine()?
    };
    let virtual_boards = VirtualBoardManager::new(config.virtual_qemu.clone());
    #[cfg(test)]
    let virtual_boards = virtual_boards.with_serial_ip(std::net::Ipv4Addr::LOCALHOST);
    let runtime = Runtime::new(
        policy,
        scheduler,
        crate::runtime::Storage::Local(database),
        virtual_boards,
        tftp_manager,
        config.data_dir.clone(),
    )
    .await?;
    let mut state = AppState {
        runtime,
        config: Arc::new(RwLock::new(config)),
        settings_revision: Arc::new(std::sync::atomic::AtomicI64::new(settings_revision)),
    };

    state.refresh_serial_exclusions().await?;
    state.runtime.workers = Arc::new(Runtime::background_tasks(state.clone()));
    Ok(state)
}

impl std::ops::Deref for AppState {
    type Target = Runtime;
    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

#[async_trait::async_trait]
impl SessionHost for AppState {}

impl Runtime {
    pub async fn ensure_data_dirs(&self) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(&self.data_dir).await?;
        let root = self.tftp_manager.read().await.root_dir().to_owned();
        tokio::fs::create_dir_all(root).await?;
        Ok(())
    }
    pub async fn persist_settings(
        &self,
        config: &RuntimeConfig,
        audit_retention_days: Option<u32>,
        public: bool,
        expected_revision: i64,
    ) -> Result<i64, crate::api::error::ApiError> {
        use crate::api::error::ApiError;
        config
            .network
            .validate(true)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        config
            .upload_limits
            .validate(public)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        let (tx, revision) = self
            .database
            .stage_settings(expected_revision, |settings| {
                settings.network = config.network.clone();
                settings.upload_limits = config.upload_limits.clone();
                settings.audit_retention_days = audit_retention_days;
            })
            .await?;
        tx.commit().await?;
        Ok(revision)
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
    use ostool_core::relay_test::spawn_relay_test_server;
    use tempfile::tempdir;

    use super::{
        BoardLeaseState, RELEASE_COMPLETION_TIMEOUT, RELEASE_RETRY_ATTEMPTS, TouchSessionError,
        ZHONGSHENG_RELEASE_SETTLE_DELAY, build_lab_fixture, release_settle_delay,
    };
    use crate::{
        RuntimeConfig,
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
        let config = RuntimeConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            data_dir: root.join("data"),
            tftp: crate::TftpConfig::Builtin(crate::BuiltinTftpConfig::default_with_root(
                root.join("tftp"),
            )),
            network: crate::TftpNetworkConfig {
                interface: "lo".into(),
            },
            ..RuntimeConfig::default()
        };
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        super::build_with_policy(config, manager, policy)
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
    async fn sqlite_restart_closes_only_unfinished_history_and_preserves_filters() {
        use crate::persistence::leases::{LeaseDeletion, LeaseFilters};
        let temp = tempdir().unwrap();
        let policy = super::SessionPolicy::local(chrono::Duration::minutes(2));
        let state = test_state_with_policy(temp.path(), policy).await;
        let board = sample_board("persisted");
        state.board_store.write_board(&board).await.unwrap();
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        let session = state
            .create_session("demo", &[], Some("client_100%".into()))
            .await
            .unwrap();
        assert!(matches!(
            state.history.delete_ended_lease(&session.id).await.unwrap(),
            LeaseDeletion::Active
        ));
        state.heartbeat_session(&session.id).await.unwrap();
        state.remove_session(&session.id).await.unwrap();
        let orphan = crate::session::Session::new(board.id.clone(), Some("client_1000".into()));
        state.history.start_lease(&orphan, &board).await.unwrap();
        drop(state);
        let state = test_state_with_policy(temp.path(), policy).await;
        assert!(state.sessions.read().await.is_empty());
        let filter = LeaseFilters {
            q: Some("CLIENT_100%".into()),
            board: Some(board.id),
            state: Some("ended".into()),
            ..Default::default()
        };
        let records = state.history.lease_page(&filter).await.unwrap();
        assert_eq!(records.total, 1);
        assert_eq!(
            records.items[0].end_reason.as_deref(),
            Some("client_released")
        );
        let records = state
            .history
            .lease_page(&LeaseFilters {
                reason: Some("server_interrupted".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(records.total, 1);
        assert_eq!(records.items[0].session_id, orphan.id);
        assert!(matches!(
            state.history.delete_ended_lease(&orphan.id).await.unwrap(),
            LeaseDeletion::Deleted
        ));
    }

    #[tokio::test]
    async fn stale_reservation_reselects_without_admitting_a_disabled_board() {
        let temp = tempdir().unwrap();
        let state = test_state_with_policy(
            temp.path(),
            super::SessionPolicy::local(chrono::Duration::minutes(1)),
        )
        .await;
        let gate = state.board_inventory_gate.lock().await;
        let mut first = sample_board("a");
        first.power_management = PowerManagementConfig::Manual;
        state.save_board_locked(&first, None).await.unwrap();
        let keys = ostool_core::resource::board_resources(&first);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let pending = crate::runtime::admit(&state, "demo", None, &[], None, None, Some(deadline));
        let change = async {
            tokio::time::timeout_at(deadline, async {
                while !state.scheduler.busy(&keys) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            first.disabled = true;
            let version = state.board_store.version("a").await.unwrap().unwrap();
            state
                .save_board_locked(&first, Some(("a", &version)))
                .await
                .unwrap();
            state
                .save_board_locked(&sample_board("b"), None)
                .await
                .unwrap();
            drop(gate);
        };
        let (session, ()) = tokio::join!(pending, change);
        let session = session.unwrap();
        assert_eq!(session.board_id, "b");
        assert!(!state.scheduler.busy(&keys));
        state.remove_session(&session.id).await.unwrap();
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
            Err(crate::board_pool::BoardAllocationWithIdStatus::NoAvailableBoard)
        ));
        let snapshots = state.runtime_snapshots(None).await.unwrap();
        assert_eq!(snapshots["b"].lease_state, BoardLeaseState::Using);
        assert!(!snapshots["a"].shared_resource_busy);
        assert!(snapshots["b"].shared_resource_busy);
        assert!(snapshots["b"].active_session_id.is_none());
        let detail = crate::api::router::get_board_runtime_status(
            axum::extract::Path("b".to_owned()),
            axum::extract::State(state.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(detail.lease_state, snapshots["b"].lease_state);
        assert!(detail.shared_resource_busy);
        assert!(detail.active_session_id.is_none());
        assert_eq!(snapshots["c"].lease_state, BoardLeaseState::Idle);
        let c = state.create_session("demo", &[], None).await.unwrap();
        assert_eq!(c.board_id, "c");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let (b, removed) = tokio::join!(
            crate::runtime::admit(&state, "demo", Some("b"), &[], None, None, Some(deadline)),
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

    async fn wait_for_pending(state: &super::AppState, board: &str, pending: bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while state.completions.pending(board) != pending {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_marker_write_retains_lease_and_reports_storage_error() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        state
            .boards
            .write()
            .await
            .insert("board".into(), sample_board("board"));
        let session = state.create_session("demo", &[], None).await.unwrap();
        let root = state.data_dir.join("recovery");
        fs::write(&root, "not a directory").unwrap();
        state
            .request_session_stop(&session.id, SessionStopReason::ApiDelete)
            .await
            .unwrap();
        wait_for_pending(&state, "board", true).await;
        let status = state.board_runtime_status("board").await.unwrap();
        assert_eq!(status.lease_state, BoardLeaseState::Releasing);
        assert!(status.persistence_pending && status.persistence_error.is_some());
        assert!(status.last_release_error.is_none());
        assert!(state.create_session("demo", &[], None).await.is_err());
        fs::remove_file(root).unwrap();
        state
            .wait_for_session_removed(&session.id, Duration::from_secs(5))
            .await
            .unwrap();
        let status = state.board_runtime_status("board").await.unwrap();
        assert_eq!(status.lease_state, BoardLeaseState::Idle);
        assert!(!status.persistence_pending && status.persistence_error.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn locked_database_does_not_block_physical_cleanup_retry() {
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        state
            .boards
            .write()
            .await
            .insert("board".into(), sample_board("board"));
        let session = state.create_session("demo", &[], None).await.unwrap();
        *state.tftp_manager.write().await = Arc::new(FailingRemoveTftpManager {
            root_dir: temp.path().join("tftp"),
            failures_remaining: Some(AtomicUsize::new(RELEASE_RETRY_ATTEMPTS)),
        });
        let lock = state.database.begin().await.unwrap();
        state
            .request_session_stop(&session.id, SessionStopReason::ApiDelete)
            .await
            .unwrap();
        state
            .wait_for_session_removed(&session.id, Duration::from_secs(3))
            .await
            .unwrap();
        let status = state.board_runtime_status("board").await.unwrap();
        assert_eq!(status.lease_state, BoardLeaseState::Idle);
        assert!(status.persistence_pending);
        let reserve = |duration| {
            crate::runtime::admit(
                &state,
                "demo",
                None,
                &[],
                None,
                None,
                Some(tokio::time::Instant::now() + duration),
            )
        };
        let short = Duration::from_millis(50);
        let started = tokio::time::Instant::now();
        assert!(matches!(
            reserve(short).await,
            Err(crate::board_pool::BoardAllocationWithIdStatus::NoAvailableBoard)
        ));
        assert!(started.elapsed() >= short);
        let mut busy = sample_board("busy");
        busy.power_management = PowerManagementConfig::Manual;
        let _reservation = state
            .scheduler
            .maintenance(crate::serial::ports::BoardPorts::default().board_resources(&busy))
            .await
            .unwrap();
        state.boards.write().await.insert(busy.id.clone(), busy);
        let waiting = reserve(Duration::from_secs(5));
        tokio::pin!(waiting);
        assert!(futures::poll!(&mut waiting).is_pending());
        lock.rollback().await.unwrap();
        let next = waiting.await.unwrap();
        assert_eq!(next.board_id, "board");
        state.remove_session(&next.id).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn completed_hardware_is_not_quarantined_when_metadata_fails() {
        use crate::persistence::query::Statement;
        let temp = tempdir().unwrap();
        let root = temp.path();
        let state = test_state(root).await;
        let mut board = sample_board("offline");
        let power = root.join("power");
        board.power_management = PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: None,
            power_on_cmd: "true".into(),
            power_off_cmd: format!("echo off >> '{}'", power.display()),
        });
        state.board_store.write_board(&board).await.unwrap();
        state.boards.write().await.insert(board.id.clone(), board);
        let old = state.create_session("demo", &[], None).await.unwrap();
        let file = state
            .session_files
            .write_bytes(&old.id, "kernel", b"old")
            .await
            .unwrap();
        let materialized = state
            .session_files
            .materialize(&file, &root.join("tftp"))
            .await
            .unwrap();
        state.database.query(Statement::common("CREATE TRIGGER fail_cleanup BEFORE DELETE ON session_files BEGIN SELECT RAISE(ABORT,'unavailable'); END")).execute().await.unwrap();
        state.remove_session(&old.id).await.unwrap();
        assert!(state.completions.pending("offline"));
        assert_eq!(
            state
                .board_runtime_status("offline")
                .await
                .unwrap()
                .lease_state,
            BoardLeaseState::Idle
        );
        assert!(!materialized.disk_path.exists());
        assert_eq!(fs::read_to_string(&power).unwrap(), "off\n");
        assert!(state.create_session("demo", &[], None).await.is_err());
        let backlog =
            ostool_core::scheduler::Completion::pending(&root.join("data/recovery")).unwrap();
        assert_eq!(backlog.len(), 1);
        drop(state);
        // The failed record must survive startup without blocking another board of the same type.
        let state = test_state(root).await;
        assert!(state.completions.pending("offline"));
        let history = state.history.lease_page(&Default::default()).await.unwrap();
        assert!(history.items[0].ended_at.is_none());
        state
            .boards
            .write()
            .await
            .insert("other".into(), sample_board("other"));
        let overview = crate::api::router::get_admin_overview(axum::extract::State(state.clone()))
            .await
            .unwrap();
        assert_eq!(overview.board_count_available, 1);
        assert!(
            crate::runtime::admit(&state, "demo", Some("offline"), &[], None, None, None)
                .await
                .is_err()
        );
        let other = state.create_session("demo", &[], None).await.unwrap();
        assert_eq!(other.board_id, "other");
        state.remove_session(&other.id).await.unwrap();
        state
            .database
            .query(Statement::common("DROP TRIGGER fail_cleanup"))
            .execute()
            .await
            .unwrap();
        wait_for_pending(&state, "offline", false).await;
        assert!(state.session_files.list(&old.id).await.unwrap().is_empty());
        assert!(
            ostool_core::scheduler::Completion::pending(&root.join("data/recovery"))
                .unwrap()
                .is_empty()
        );
        let new = state.create_session("demo", &[], None).await.unwrap();
        state
            .session_files
            .write_bytes(&new.id, "kernel", b"new")
            .await
            .unwrap();
        state.history.reconcile(&backlog[0].1).await.unwrap();
        assert_eq!(state.session_files.list(&new.id).await.unwrap().len(), 1);
        assert_eq!(fs::read_to_string(&power).unwrap(), "off\n");
        state.remove_session(&new.id).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_history_checkpoints_do_not_revoke_or_quarantine_a_trusted_session() {
        use crate::persistence::{leases::LeaseFilters, query::Statement};
        let temp = tempdir().unwrap();
        let state = test_state(temp.path()).await;
        state
            .boards
            .write()
            .await
            .insert("offline".into(), sample_board("offline"));
        let session = state.create_session("demo", &[], None).await.unwrap();
        state.database.query(Statement::common(
            "CREATE TRIGGER fail_history BEFORE UPDATE ON session_history BEGIN SELECT RAISE(ABORT,'offline'); END"
        )).execute().await.unwrap();
        state.heartbeat_session(&session.id).await.unwrap();
        assert!(state.cleanup_expired_sessions().await.is_err());
        assert!(
            !state
                .session_state(&session.id)
                .await
                .unwrap()
                .is_stop_requested()
        );
        state.remove_session(&session.id).await.unwrap();
        assert!(state.completions.pending("offline"));
        state
            .database
            .query(Statement::common("DROP TRIGGER fail_history"))
            .execute()
            .await
            .unwrap();
        wait_for_pending(&state, "offline", false).await;
        let page = state
            .history
            .lease_page(&LeaseFilters::default())
            .await
            .unwrap();
        assert_eq!(page.total, 1);
        assert!(page.items[0].ended_at.is_some());
        let next = state.create_session("demo", &[], None).await.unwrap();
        state.remove_session(&next.id).await.unwrap();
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
                vec![ostool_core::resource::board_resources(&board)],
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
        let config = RuntimeConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            data_dir: root.join("data"),
            network: crate::TftpNetworkConfig {
                interface: "lo".into(),
            },
            ..RuntimeConfig::default()
        };
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        let state = build_lab_fixture(config, manager).await.unwrap();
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
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![ostool_core::resource::board_resources(&board)],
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
        // Quarantine is visible before the failure checkpoint commits.
        let history = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let page = state
                    .history
                    .lease_page(&crate::persistence::leases::LeaseFilters::default())
                    .await
                    .unwrap();
                if page.items[0].release_failures > 0 {
                    break page;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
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
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![ostool_core::resource::board_resources(&board)],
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
        let (_, lease) = state
            .scheduler
            .acquire(
                "session-1".into(),
                vec![ostool_core::resource::board_resources(&board)],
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
                vec![ostool_core::resource::board_resources(&board)],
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
