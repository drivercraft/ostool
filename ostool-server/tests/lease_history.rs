//! Hardware lease contracts against isolated SQLite files and PostgreSQL schemas.
#[path = "support/database.rs"]
mod test_database;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use chrono::{Duration, Utc};
use ostool_server::{
    AppState, BoardConfig, BootConfig, BuiltinTftpConfig, CustomPowerManagement,
    PowerManagementConfig, PxeProfile, ServerConfig, TftpConfig, build_app_state, build_router,
    config::Edition, persistence::leases::LeaseFilters, session::Session,
    tftp::service::build_tftp_manager,
};
use ostool_service::persistence::query::Statement;
use ostool_service::runtime::SessionHost as _;
use serde_json::{Value, json};
use tower::ServiceExt;
struct Fixture {
    state: AppState,
    app: Router,
    _root: tempfile::TempDir,
}
impl Fixture {
    async fn new(public: bool, sqlite: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut config = ServerConfig {
            runtime: ostool_service::RuntimeConfig {
                data_dir: root.path().join("data"),
                tftp: TftpConfig::Builtin(BuiltinTftpConfig {
                    enabled: false,
                    ..BuiltinTftpConfig::default_with_root(root.path().join("tftp"))
                }),
                ..Default::default()
            },
            edition: if public {
                Edition::Public
            } else {
                Edition::Local
            },
            ..Default::default()
        };
        let path = root.path().join("config.toml");
        test_database::prepare_backend(sqlite, &path, &mut config)
            .await
            .unwrap();
        let state = build_app_state(path, config.clone(), build_tftp_manager(&config.tftp))
            .await
            .unwrap();
        let board = board();
        state.board_store.write_board(&board).await.unwrap();
        state.boards.write().await.insert(board.id.clone(), board);
        Self {
            app: if public {
                build_router(state.clone())
            } else {
                test_database::authenticated_router(&state).await.unwrap()
            },
            state,
            _root: root,
        }
    }
    async fn rent(&self) -> (uuid::Uuid, uuid::Uuid, String) {
        let db = &self.state.database;
        let user = db
            .create_user(
                "lease_member",
                "lease@example.test",
                "lease-fixture-password-123",
                None,
                false,
            )
            .await
            .unwrap();
        let auth = self.state.config.read().await.auth.clone();
        let grant = db
            .issue_grant(user.clone(), "ostool", "board:operate", &auth)
            .await
            .unwrap();
        let now = Utc::now();
        let rental = db.query(Statement::common(
        "INSERT INTO board_rentals(board_id,user_id,starts_at,ends_at) VALUES($1,$2,$3,$4) RETURNING id"
    )).bind("history-board").bind(user.id).bind(now - Duration::hours(1)).bind(now + Duration::hours(1)).scalar_one().await.unwrap();
        (user.id, rental, grant.access_token)
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let data = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&data).unwrap_or(Value::Null))
    }
    async fn create(&self, token: Option<&str>) -> String {
        let (status, data) = self
            .call(
                "POST",
                "/api/v1/sessions",
                token,
                json!({"board_type":"history-fixture","client_name":"fixture_%_client"}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{data}");
        data["session_id"].as_str().unwrap().to_owned()
    }
    async fn wait_ended(&self, id: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while self.state.get_session(id).await.is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
}
fn board() -> BoardConfig {
    BoardConfig {
        allow_instant_use: false,
        reset_command: None,
        id: "history-board".into(),
        board_type: "history-fixture".into(),
        tags: vec![],
        serial: None,
        notes: None,
        disabled: false,
        network_identity: None,
        boot: BootConfig::Pxe(PxeProfile::default()),
        power_management: PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: Some(uuid::Uuid::new_v4().to_string()),
            power_on_cmd: "true".into(),
            power_off_cmd: "true".into(),
        }),
    }
}
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_local_lease_lifecycle_persists_filters_and_survives_restart() {
    local_lease_lifecycle_persists_filters_and_survives_restart(false).await;
}
#[tokio::test]
async fn sqlite_local_lease_lifecycle_persists_filters_and_survives_restart() {
    local_lease_lifecycle_persists_filters_and_survives_restart(true).await;
}
async fn local_lease_lifecycle_persists_filters_and_survives_restart(sqlite: bool) {
    let f = Fixture::new(false, sqlite).await;
    let id = f.create(None).await;
    let first = f
        .state
        .history
        .lease_page(&LeaseFilters::default())
        .await
        .unwrap();
    assert_eq!(first.total, 1);
    assert_eq!(first.items[0].session_id, id);
    assert!(first.items[0].ended_at.is_none());
    let heartbeat = f.state.heartbeat_session(&id).await.unwrap();
    let active = f
        .state
        .history
        .lease_page(&LeaseFilters::default())
        .await
        .unwrap();
    assert_eq!(
        active.items[0].last_heartbeat_at.timestamp_millis(),
        heartbeat.last_heartbeat_at.timestamp_millis()
    );
    // Serial transport refreshes in-memory leases frequently; the watchdog
    // checkpoints those updates without putting database I/O on each frame.
    let serial_heartbeat = f.state.session_state(&id).await.unwrap().heartbeat().await;
    f.state.cleanup_expired_sessions().await.unwrap();
    let checkpoint = f
        .state
        .history
        .lease_page(&LeaseFilters::default())
        .await
        .unwrap();
    assert_eq!(
        checkpoint.items[0].last_heartbeat_at.timestamp_millis(),
        serial_heartbeat.last_heartbeat_at.timestamp_millis()
    );
    let (status, _) = f
        .call(
            "DELETE",
            &format!("/api/v1/admin/sessions/{id}"),
            None,
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    f.wait_ended(&id).await;
    // Duplicate finalization must not rewrite the original reason/timestamp.
    f.state
        .history
        .finish_lease(&id, "client_released")
        .await
        .unwrap();
    let (status, page) = f
        .call(
            "GET",
            "/api/v1/admin/session-history?state=ended&q=%25_&page_size=1",
            None,
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["end_reason"], "admin_released");
    assert!(page["items"][0]["ended_at"].is_string());
    assert_eq!(page["items"][0]["release_failures"], 0);
    assert_eq!(
        f.call(
            "GET",
            "/api/v1/admin/session-history?page_size=101",
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        f.call(
            "GET",
            "/api/v1/admin/session-history?state=unknown",
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let config = f.state.config.read().await.clone();
    let restarted = build_app_state(
        (*f.state.config_path).clone(),
        config.clone(),
        build_tftp_manager(&config.tftp),
    )
    .await
    .unwrap();
    let saved = restarted
        .history
        .lease_page(&LeaseFilters::default())
        .await
        .unwrap();
    assert_eq!(saved.items[0].end_reason.as_deref(), Some("admin_released"));
    assert_eq!(saved.total, 1);
    restarted
        .board_store
        .delete_board("history-board")
        .await
        .unwrap();
    assert_eq!(
        restarted
            .history
            .lease_page(&LeaseFilters::default())
            .await
            .unwrap()
            .total,
        1
    );
}
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_rental_identity_snapshots_survive_user_deletion_and_member_cannot_read_history() {
    rental_identity_snapshots_survive_user_deletion_and_member_cannot_read_history(false).await;
}
#[tokio::test]
async fn sqlite_rental_identity_snapshots_survive_user_deletion_and_member_cannot_read_history() {
    rental_identity_snapshots_survive_user_deletion_and_member_cannot_read_history(true).await;
}
async fn rental_identity_snapshots_survive_user_deletion_and_member_cannot_read_history(
    sqlite: bool,
) {
    let f = Fixture::new(true, sqlite).await;
    let db = &f.state.database;
    let (user_id, rental, token) = f.rent().await;
    assert_eq!(
        f.call("GET", "/api/v1/admin/session-history", None, Value::Null)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.call(
            "GET",
            "/api/v1/admin/session-history",
            Some(&token),
            Value::Null
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let id = f.create(Some(&token)).await;
    let record = f
        .state
        .history
        .lease_page(&LeaseFilters::default())
        .await
        .unwrap()
        .items
        .remove(0);
    assert_eq!(record.username.as_deref(), Some("lease_member"));
    assert_eq!(record.user_id, Some(user_id));
    assert_eq!(record.rental_id, Some(rental));
    db.query(Statement::common(
        "UPDATE users SET username='renamed_member' WHERE id=$1",
    ))
    .bind(user_id)
    .execute()
    .await
    .unwrap();
    // Delete user/rental authorization, then run the same deadline enforcement as production.
    db.query(Statement::common("DELETE FROM users WHERE id=$1"))
        .bind(user_id)
        .execute()
        .await
        .unwrap();
    ostool_server::api::rentals::enforce(&f.state)
        .await
        .unwrap();
    f.wait_ended(&id).await;
    let record = f
        .state
        .history
        .lease_page(&LeaseFilters::default())
        .await
        .unwrap()
        .items
        .remove(0);
    assert_eq!(record.username.as_deref(), Some("lease_member"));
    assert_eq!(record.user_id, Some(user_id));
    assert_eq!(record.rental_id, Some(rental));
    assert_eq!(record.end_reason.as_deref(), Some("rental_revoked"));
    assert_eq!(
        db.query(Statement::common("SELECT count(*) FROM session_owners"))
            .scalar_one::<i64>()
            .await
            .unwrap(),
        0
    );
}
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_interrupted_leases_are_not_restored_and_shutdown_and_expiry_have_distinct_reasons()
 {
    interrupted_leases_are_not_restored_and_shutdown_and_expiry_have_distinct_reasons(false).await;
}
#[tokio::test]
async fn sqlite_interrupted_leases_are_not_restored_and_shutdown_and_expiry_have_distinct_reasons()
{
    interrupted_leases_are_not_restored_and_shutdown_and_expiry_have_distinct_reasons(true).await;
}
async fn interrupted_leases_are_not_restored_and_shutdown_and_expiry_have_distinct_reasons(
    sqlite: bool,
) {
    let f = Fixture::new(false, sqlite).await;
    let db = &f.state.history;
    let orphan = Session::new("history-board".into(), Some("crashed-client".into()));
    db.start_lease(&orphan, &board()).await.unwrap();
    db.lease_release_failed(&orphan.id, "client_released", "fixture cleanup error")
        .await
        .unwrap();
    let config = f.state.config.read().await.clone();
    let restarted = build_app_state(
        (*f.state.config_path).clone(),
        config.clone(),
        build_tftp_manager(&config.tftp),
    )
    .await
    .unwrap();
    assert!(restarted.sessions.read().await.is_empty());
    let record = f
        .state
        .history
        .lease_page(&LeaseFilters::default())
        .await
        .unwrap()
        .items
        .remove(0);
    assert_eq!(record.end_reason.as_deref(), Some("server_interrupted"));
    assert_eq!(record.stop_reason.as_deref(), Some("client_released"));
    assert_eq!(record.release_failures, 1);
    assert_eq!(
        record.last_release_error.as_deref(),
        Some("fixture cleanup error")
    );
    assert_eq!(
        record.last_heartbeat_at.timestamp_millis(),
        orphan.last_heartbeat_at.timestamp_millis()
    );
    let session = restarted
        .create_session("history-fixture", &[], None)
        .await
        .unwrap();
    restarted
        .session_state(&session.id)
        .await
        .unwrap()
        .bind_rental_deadline(Utc::now() - Duration::seconds(1))
        .await;
    restarted.cleanup_expired_sessions().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while restarted.get_session(&session.id).await.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let next = restarted
        .create_session("history-fixture", &[], None)
        .await
        .unwrap();
    restarted.shutdown_sessions().await.unwrap();
    let records = f
        .state
        .history
        .lease_page(&LeaseFilters {
            page_size: Some(2),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(records.total, 3);
    assert_eq!(records.items.len(), 2);
    assert_eq!(records.items[0].session_id, next.id);
    assert_eq!(
        records.items[0].end_reason.as_deref(),
        Some("server_shutdown")
    );
    assert_eq!(
        records.items[1].end_reason.as_deref(),
        Some("lease_expired")
    );
    let page = f
        .state
        .history
        .lease_page(&LeaseFilters {
            page: Some(i64::MAX),
            page_size: Some(2),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page.page, 2);
    assert_eq!(page.items.len(), 1);
}
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_failed_history_write_cannot_allocate_hardware() {
    failed_history_write_cannot_allocate_hardware(false).await;
}
#[tokio::test]
async fn sqlite_failed_history_write_cannot_allocate_hardware() {
    failed_history_write_cannot_allocate_hardware(true).await;
}
async fn failed_history_write_cannot_allocate_hardware(sqlite: bool) {
    let f = Fixture::new(false, sqlite).await;
    f.state
        .database
        .query(Statement::common("DROP TABLE session_history"))
        .execute()
        .await
        .unwrap();
    let (status, _) = f
        .call(
            "POST",
            "/api/v1/sessions",
            None,
            json!({"board_type":"history-fixture"}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(f.state.sessions.read().await.is_empty());
    assert!(
        f.state
            .board_runtime_status("history-board")
            .await
            .unwrap()
            .active_session_id
            .is_none()
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_history_deletion_only_removes_ended_records_and_keeps_the_board() {
    history_deletion_only_removes_ended_records_and_keeps_the_board(false).await;
}
#[tokio::test]
async fn sqlite_history_deletion_only_removes_ended_records_and_keeps_the_board() {
    history_deletion_only_removes_ended_records_and_keeps_the_board(true).await;
}
async fn history_deletion_only_removes_ended_records_and_keeps_the_board(sqlite: bool) {
    let f = Fixture::new(false, sqlite).await;
    let id = f.create(None).await;
    let path = format!("/api/v1/admin/session-history/{id}");
    assert_eq!(
        f.call("DELETE", &path, None, Value::Null).await.0,
        StatusCode::CONFLICT
    );
    assert!(f.state.get_session(&id).await.is_some());
    assert_eq!(
        f.state
            .history
            .lease_page(&LeaseFilters::default())
            .await
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        f.call(
            "DELETE",
            &format!("/api/v1/admin/sessions/{id}"),
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    f.wait_ended(&id).await;
    assert_eq!(
        f.call("DELETE", &path, None, Value::Null).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.state
            .history
            .lease_page(&LeaseFilters::default())
            .await
            .unwrap()
            .total,
        0
    );
    assert!(f.state.boards.read().await.contains_key("history-board"));
    assert_eq!(
        f.call("DELETE", &path, None, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_history_deletion_requires_session_management_permission() {
    history_deletion_requires_session_management_permission(false).await;
}
#[tokio::test]
async fn sqlite_history_deletion_requires_session_management_permission() {
    history_deletion_requires_session_management_permission(true).await;
}
async fn history_deletion_requires_session_management_permission(sqlite: bool) {
    let f = Fixture::new(true, sqlite).await;
    let manager = f
        .state
        .database
        .create_user(
            "history_admin",
            "history-admin@test.local",
            "history-admin-password",
            None,
            true,
        )
        .await
        .unwrap();
    let manager = f
        .state
        .database
        .issue_grant(
            manager,
            "admin-web",
            "board:operate",
            &f.state.config.read().await.auth,
        )
        .await
        .unwrap();
    let session = Session::new("history-board".into(), None);
    f.state
        .history
        .start_lease(&session, &board())
        .await
        .unwrap();
    f.state
        .history
        .finish_lease(&session.id, "admin_released")
        .await
        .unwrap();
    assert_eq!(f.call("POST", "/api/v1/admin/roles", Some(&manager.access_token), json!({"code":"history_reader","name":"History reader","enabled":true,"description":"","permissions":["sessions.read"]})).await.0, StatusCode::CREATED);
    let role: String = f
        .state
        .database
        .query(Statement::common(
            "SELECT id FROM roles WHERE code='history_reader'",
        ))
        .scalar_one()
        .await
        .unwrap();
    let user = f
        .state
        .database
        .create_user(
            "history_reader",
            "history-reader@test.local",
            "history-reader-password",
            None,
            false,
        )
        .await
        .unwrap();
    f.state
        .database
        .query(Statement::common("UPDATE users SET role_id=$1 WHERE id=$2"))
        .bind(role)
        .bind(user.id)
        .execute()
        .await
        .unwrap();
    let user = f
        .state
        .database
        .find_user("history-reader@test.local")
        .await
        .unwrap()
        .unwrap();
    let grant = f
        .state
        .database
        .issue_grant(
            user,
            "admin-web",
            "board:operate",
            &f.state.config.read().await.auth,
        )
        .await
        .unwrap();
    assert_eq!(
        f.call(
            "GET",
            "/api/v1/admin/session-history",
            Some(&grant.access_token),
            Value::Null
        )
        .await
        .0,
        StatusCode::OK
    );
    let path = format!("/api/v1/admin/session-history/{}", session.id);
    assert_eq!(
        f.call("DELETE", &path, Some(&grant.access_token), Value::Null)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.state
            .history
            .lease_page(&LeaseFilters::default())
            .await
            .unwrap()
            .total,
        1
    );
}

#[tokio::test]
async fn sqlite_recovers_completed_sessions_after_storage_outage() {
    storage_outage(true).await;
}
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_recovers_completed_sessions_after_storage_outage() {
    storage_outage(false).await;
}
async fn storage_outage(sqlite: bool) {
    for (public, instant) in [(false, false), (true, false), (true, true)] {
        let mut f = Fixture::new(public, sqlite).await;
        let rental = if public { Some(f.rent().await) } else { None };
        let token = rental.as_ref().map(|(_, _, token)| token.as_str());
        let config = f.state.config.read().await.clone();
        let path = (*f.state.config_path).clone();
        let id = f.create(token).await;
        if instant {
            let rental_id = rental.as_ref().unwrap().1;
            f.state
                .database
                .query(Statement::common(
                    "UPDATE board_rentals SET source='instant' WHERE id=$1",
                ))
                .bind(rental_id)
                .execute()
                .await
                .unwrap();
            // A confirmed cleanup awaiting reconciliation keeps its owner on restart.
            f.state
                .history
                .recover_interrupted_leases(std::slice::from_ref(&id))
                .await
                .unwrap();
            let owner: uuid::Uuid = f.state.database.query(Statement::common(
                "SELECT rental_id FROM session_owners o JOIN board_rentals r ON r.id=o.rental_id
                WHERE o.session_id=$1 AND r.released_at IS NULL"))
                .bind(&id).scalar_one().await.unwrap();
            assert_eq!(owner, rental_id);
        }
        f.state.database.close().await;
        if public {
            let _ = f.state.cleanup_expired_sessions().await;
            f.wait_ended(&id).await;
        } else {
            f.state.remove_session(&id).await.unwrap();
        }
        assert!(f.state.sessions.read().await.is_empty());
        let pending =
            ostool_core::scheduler::Completion::pending(&config.data_dir.join("recovery")).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].1.session_id, id);
        let (status, _) = f
            .call(
                "POST",
                "/api/v1/sessions",
                token,
                json!({"board_type":"history-fixture"}),
            )
            .await;
        assert!(!status.is_success());
        assert!(f.state.sessions.read().await.is_empty());
        drop(f.app);
        drop(f.state);
        let state = build_app_state(path, config.clone(), build_tftp_manager(&config.tftp))
            .await
            .unwrap();
        let page = state
            .history
            .lease_page(&LeaseFilters::default())
            .await
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].session_id, id);
        assert_eq!(
            page.items[0].end_reason.as_deref(),
            Some(if public {
                "authorization_unavailable"
            } else {
                "client_released"
            })
        );
        assert!(
            ostool_core::scheduler::Completion::pending(&config.data_dir.join("recovery"))
                .unwrap()
                .is_empty()
        );
        if instant {
            let ended = pending[0].1.ended_at.timestamp_micros();
            assert_eq!(page.items[0].ended_at.unwrap().timestamp_micros(), ended);
            let row = state
                .database
                .query(Statement::common(
                    "SELECT released_at,ends_at FROM board_rentals WHERE id=$1",
                ))
                .bind(rental.as_ref().unwrap().1)
                .fetch_one()
                .await
                .unwrap();
            for column in ["released_at", "ends_at"] {
                let time: chrono::DateTime<Utc> = row.try_get(column).unwrap();
                assert_eq!(time.timestamp_micros(), ended);
            }
            continue;
        }
        f.app = build_router(state.clone());
        f.state = state;
        let next = f.create(token).await;
        f.state.remove_session(&next).await.unwrap();
    }
}
