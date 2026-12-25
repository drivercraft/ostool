//! Durable audit identity, secrets exclusion, pagination/export, retention and fail-closed writes.
#[path = "support/database.rs"]
mod test_database;
#[path = "support/security.rs"]
mod test_security;
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use futures_util::StreamExt;
use ostool_server::{
    AuthConfig, BuiltinTftpConfig, ServerConfig, TftpConfig, build_app_state, build_router,
    config::Edition, persistence::Database, tftp::service::build_tftp_manager,
};
use ostool_service::persistence::query::Statement;
use serde_json::{Value, json};
use test_security::{access_cookie, refresh_cookie};
use tower::ServiceExt;
use uuid::Uuid;
async fn call(
    app: &Router,
    database: &Database,
    method: &str,
    path: &str,
    token: Option<&str>,
    mut body: Value,
) -> (StatusCode, Value, axum::http::HeaderMap) {
    if (path == "/api/v1/auth/register" || path.starts_with("/api/v1/admin/users"))
        && body.is_object()
        && body.get("username").is_none()
    {
        body["username"] = json!(
            body["email"]
                .as_str()
                .unwrap_or("fixture")
                .split('@')
                .next()
                .unwrap()
                .replace('.', "_")
        );
    }
    if method == "POST"
        && matches!(
            path,
            "/api/v1/auth/login" | "/api/v1/admin/auth/login" | "/api/v1/auth/register"
        )
    {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("user-agent", "audit integration test".parse().unwrap());
        let client =
            ostool_server::security::store::ClientContext::new("198.51.100.7".into(), &headers);
        let action = if path.ends_with("register") {
            ostool_server::security::captcha::HumanAction::Register
        } else if path.starts_with("/api/v1/admin/") {
            ostool_server::security::captcha::HumanAction::AdminLogin
        } else {
            ostool_server::security::captcha::HumanAction::Login
        };
        if path.ends_with("/register") {
            body["legal"] = json!({"accepted":true,"terms_version":1,"privacy_version":1});
        }
        body["verification"] = test_security::proof(app, database, action, &client).await;
    }
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("user-agent", "audit integration test")
        .header("x-forwarded-for", "198.51.100.7,10.0.0.1")
        .header("x-secret", "NEVER_COPY_HEADER");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let mut request = request.body(Body::from(body.to_string())).unwrap();
    request.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:43210".parse::<std::net::SocketAddr>().unwrap(),
    ));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        headers,
    )
}
fn board(id: &str) -> Value {
    json!({"id":id,"board_type":"fixture","serial":null,"network_identity":null,"notes":"NEVER_COPY_PAYLOAD","tags":[],"disabled":false,"boot":{"kind":"pxe","notes":null},"power_management":{"kind":"custom","power_on_cmd":"true # NEVER_COPY_COMMAND","power_off_cmd":"true # NEVER_COPY_COMMAND"}})
}

test_database::contracts! {
    audit_contract,
}

async fn audit_contract(sqlite: bool) -> anyhow::Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let mut config = ServerConfig {
        runtime: ostool_service::RuntimeConfig {
            data_dir: dir.path().join("data"),

            tftp: TftpConfig::Builtin(BuiltinTftpConfig {
                enabled: false,
                ..BuiltinTftpConfig::default_with_root(dir.path().join("tftp"))
            }),
            network: ostool_server::TftpNetworkConfig {
                interface: "lo".into(),
            },
            ..Default::default()
        },
        edition: Edition::Public,
        auth: AuthConfig {
            public_base_url: Some("http://127.0.0.1:2999".into()),
            bootstrap_admin_email: Some("admin@audit.test".into()),
            bootstrap_admin_password: Some("audit-admin-password-NEVER_COPY_PASSWORD".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    config.audit.trusted_proxies = vec!["127.0.0.1".parse().unwrap(), "10.0.0.1".parse().unwrap()];
    test_database::prepare_backend(sqlite, &dir.path().join("config.toml"), &mut config)
        .await
        .unwrap();
    let state = build_app_state(
        dir.path().join("config.toml"),
        config.clone(),
        build_tftp_manager(&config.tftp),
    )
    .await
    .unwrap();
    let app = build_router(state.clone());
    let db = &state.database;
    assert_eq!(
        call(
            &app,
            db,
            "POST",
            "/api/v1/auth/login",
            None,
            json!({"email":"admin@audit.test","password":"NEVER_COPY_WRONG_PASSWORD"})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _grant, _grant_headers) = call(
        &app,
        db,
        "POST",
        "/api/v1/auth/login",
        None,
        json!({"email":"admin@audit.test","password":"audit-admin-password-NEVER_COPY_PASSWORD"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let admin = access_cookie(&_grant_headers);
    let (status, _member, _member_headers) = call(
        &app,
        db,
        "POST",
        "/api/v1/auth/register",
        None,
        json!({"email":"member@audit.test","password":"member-password-NEVER_COPY_PASSWORD"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{_member}");
    let member = access_cookie(&_member_headers);
    assert_eq!(
        call(
            &app,
            db,
            "POST",
            "/api/v1/admin/auth/login",
            None,
            json!({"email":"member@audit.test","password":"member-password-NEVER_COPY_PASSWORD"})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _backend_grant, _backend_grant_headers) = call(
        &app,
        db,
        "POST",
        "/api/v1/admin/auth/login",
        None,
        json!({"email":"admin@audit.test","password":"audit-admin-password-NEVER_COPY_PASSWORD"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(
        access_cookie(&_backend_grant_headers),
        access_cookie(&_grant_headers)
    );
    assert_eq!(
        db.query(Statement::common(
            "SELECT count(*) FROM oauth_sessions WHERE client_id='admin-web'"
        ))
        .scalar_one::<i64>()
        .await
        .unwrap(),
        1
    );
    let logout = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/oauth/revoke")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("token", refresh_cookie(&_backend_grant_headers))
                        .finish(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        call(&app, db, "GET", "/api/v1/auth/me", Some(admin), Value::Null)
            .await
            .0,
        StatusCode::OK
    );
    assert!(
        state
            .database
            .authenticate_token(access_cookie(&_backend_grant_headers))
            .await
            .unwrap()
            .is_none()
    );
    let (status, active_admin, active_admin_headers) = call(
        &app,
        db,
        "POST",
        "/api/v1/admin/auth/login",
        None,
        json!({"email":"admin@audit.test","password":"audit-admin-password-NEVER_COPY_PASSWORD"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{active_admin}");
    let admin = access_cookie(&active_admin_headers);

    assert_eq!(
        call(
            &app,
            db,
            "GET",
            "/api/v1/admin/audits",
            Some(member),
            Value::Null
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            db,
            "POST",
            "/api/v1/admin/boards",
            Some(member),
            board("forbidden-board")
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert!(!state.boards.read().await.contains_key("forbidden-board"));
    assert_eq!(
        call(
            &app,
            db,
            "POST",
            "/api/v1/admin/boards",
            Some(admin),
            board("audit-board")
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let previous_revision = state.audit.revision();
    let (status, logs, _logs_headers) = call(
        &app,
        db,
        "GET",
        "/api/v1/admin/audits?action=board.create&page_size=1",
        Some(admin),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state.audit.revision(), previous_revision);
    assert_eq!(logs["items"].as_array().unwrap().len(), 1);
    let item = &logs["items"][0];
    assert_eq!(item["target_id"], "audit-board");
    assert_eq!(item["ip"], "198.51.100.7");
    assert_eq!(item["actor_kind"], "admin");
    assert_eq!(item["result"], "success");
    let first_id = item["id"].as_str().unwrap();
    let (_, detail, _detail_headers) = call(
        &app,
        db,
        "GET",
        &format!("/api/v1/admin/audits/{first_id}"),
        Some(admin),
        Value::Null,
    )
    .await;
    assert_eq!(detail["id"], first_id);
    assert!(
        detail["details"]["changed_fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "power_management")
    );
    let (_, lease, _lease_headers) = call(
        &app,
        db,
        "POST",
        "/api/v1/sessions",
        Some(admin),
        json!({"board_type":"fixture"}),
    )
    .await;
    let session_id = lease["session_id"].as_str().unwrap();
    assert_eq!(
        call(
            &app,
            db,
            "DELETE",
            &format!("/api/v1/sessions/{session_id}"),
            Some(admin),
            Value::Null
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    tokio::time::timeout(std::time::Duration::from_secs(5),async{loop{let exists:bool=db.query(Statement::common("SELECT EXISTS(SELECT 1 FROM audit_events WHERE action='session.released' AND target_id=$1 AND result='success')")).bind(session_id).scalar_one().await.unwrap();if exists{break;}tokio::time::sleep(std::time::Duration::from_millis(20)).await;}}).await.unwrap();
    let created_target:String=db.query(Statement::common("SELECT target_id FROM audit_events WHERE action='session.create' AND result='success' LIMIT 1")).scalar_one().await.unwrap();
    assert_eq!(created_target, session_id);
    // Generated identities are correlated without parsing token-bearing response bodies.
    assert_eq!(
        call(
            &app,
            db,
            "PUT",
            "/api/v1/account/profile",
            Some(admin),
            json!({"email":"admin@audit.test","display_name":"=SUM(1,2)"})
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            &app,
            db,
            "POST",
            "/api/v1/admin/boards",
            Some(admin),
            board("audit-board-two")
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let export = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/admin/audits/export?action=board.create")
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export.status(), StatusCode::OK);
    assert_eq!(export.headers()["content-type"], "text/csv; charset=utf-8");
    let csv = String::from_utf8(
        to_bytes(export.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(csv.starts_with('\u{feff}'));
    assert!(csv.contains("\"'=SUM(1,2)"));
    assert!(csv.contains("audit-board-two"));
    assert_eq!(
        call(
            &app,
            db,
            "GET",
            "/api/v1/admin/audits?from=2026-10-22T00:00:00Z&to=2026-10-21T00:00:00Z",
            Some(admin),
            Value::Null
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    // The stream announces changes without exposing audit rows.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/admin/events?topics=audit")
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let frame = String::from_utf8(frame.to_vec()).unwrap();
    let envelope: Value = serde_json::from_str(
        frame
            .lines()
            .find_map(|line| {
                line.strip_prefix("data: ")
                    .or_else(|| line.strip_prefix("data:"))
            })
            .unwrap(),
    )
    .unwrap();
    assert_eq!(envelope["data"], json!({}));
    assert_eq!(envelope["invalidated"], json!(["audit"]));
    drop(stream);
    // Durable background OTA transitions are committed with their state changes.
    let mut image = vec![0; 512];
    image[..2].copy_from_slice(b"MZ");
    image[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    image[0x40..0x44].copy_from_slice(b"PE\0\0");
    image[0x44..0x46].copy_from_slice(&[0x64, 0x86]);
    image[0x58..0x5a].copy_from_slice(&[0x0b, 0x02]);
    image[0x9c..0x9e].copy_from_slice(&[10, 0]);
    let image = state.ota.put_image(&image, None).await.unwrap();
    let mac = "02:00:00:00:01:23".parse().unwrap();
    let job = state
        .ota
        .queue("audit-board".into(), mac, &image.sha256)
        .await
        .unwrap();
    state
        .ota
        .decide("audit-board", mac, None, false, "audit-epoch")
        .await
        .unwrap();
    state
        .ota
        .record_delivery_failure(
            "audit-board",
            mac,
            &job.update_id,
            "audit-epoch",
            ostool_server::ota::DeliveryFailure::Retryable("NEVER_COPY_OTA_ERROR".into()),
        )
        .await
        .unwrap();
    state
        .ota
        .cancel("audit-board", &job.update_id)
        .await
        .unwrap();
    let records = db
        .query(Statement::common("SELECT * FROM audit_events"))
        .typed_all::<ostool_server::audit::Event>()
        .await?;
    // SQLite timestamps can tie, and random event IDs do not encode write order.
    let transitions: Vec<_> = records
        .iter()
        .filter(|event| {
            event.resource == "ota" && event.target_id.as_deref() == Some(&job.update_id)
        })
        .collect();
    assert_eq!(transitions.len(), 3);
    for (action, result, previous, phase) in [
        ("ota.phase_changed", "accepted", None, "queued"),
        (
            "ota.delivery_failed",
            "failed",
            Some("queued"),
            "downloading",
        ),
        (
            "ota.phase_changed",
            "success",
            Some("downloading"),
            "cancelled",
        ),
    ] {
        assert!(
            transitions.iter().any(|event| {
                event.action == action
                    && event.result == result
                    && event.details["previous_phase"].as_str() == previous
                    && event.details["phase"] == phase
            }),
            "missing {action} transition from {previous:?} to {phase}"
        );
    }
    let serialized = serde_json::to_string(&records)?;
    for secret in [
        "NEVER_COPY_PASSWORD",
        "NEVER_COPY_WRONG_PASSWORD",
        "NEVER_COPY_PAYLOAD",
        "NEVER_COPY_COMMAND",
        "NEVER_COPY_HEADER",
        "NEVER_COPY_OTA_ERROR",
        admin,
        refresh_cookie(&_grant_headers),
        access_cookie(&_backend_grant_headers),
        refresh_cookie(&_backend_grant_headers),
    ] {
        assert!(
            !serialized.contains(secret),
            "secret copied into audit storage"
        );
    }
    assert!(
        records
            .iter()
            .any(|item| item.action == "auth.login" && item.result == "denied")
    );
    // Audit writes must be available before business mutations are executed.
    db.query(Statement::common(
        "ALTER TABLE audit_events RENAME TO audit_events_unavailable",
    ))
    .execute()
    .await
    .unwrap();
    assert_eq!(
        call(
            &app,
            db,
            "POST",
            "/api/v1/admin/boards",
            Some(admin),
            board("must-not-exist")
        )
        .await
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(!state.boards.read().await.contains_key("must-not-exist"));
    db.query(Statement::common(
        "ALTER TABLE audit_events_unavailable RENAME TO audit_events",
    ))
    .execute()
    .await
    .unwrap();
    let old = chrono::Utc::now() - chrono::Duration::days(500);
    db.query(Statement::common(
        "UPDATE audit_events SET created_at=$2 WHERE id=$1",
    ))
    .bind(first_id.parse::<Uuid>().unwrap())
    .bind(old)
    .execute()
    .await
    .unwrap();
    let pending = Uuid::new_v4();
    db.query(Statement::common("INSERT INTO audit_events(id,request_id,created_at,actor_name,actor_kind,source,action,summary,resource,result) VALUES ($1,$1,$2,'system','system','system','pending.fixture','Pending fixture','system','pending')")).bind(pending).bind(old).execute().await.unwrap();
    let (status, cleaned, _cleaned_headers) = call(
        &app,
        db,
        "POST",
        "/api/v1/admin/audits/cleanup",
        Some(admin),
        json!({"keep_days":90}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleaned["deleted"], 1);
    assert!(
        db.query(Statement::common(
            "SELECT EXISTS(SELECT 1 FROM audit_events WHERE id=$1)"
        ))
        .bind(pending)
        .scalar_one::<bool>()
        .await
        .unwrap()
    );
    let cleanup_detail:Value=db.query(Statement::common("SELECT details FROM audit_events WHERE action='audit.cleanup' AND result='success' ORDER BY created_at DESC LIMIT 1")).scalar_one().await.unwrap();
    assert_eq!(cleanup_detail["deleted"], 1);
    assert_eq!(
        ostool_server::audit::run_retention(&state, 90)
            .await
            .unwrap(),
        0
    );
    assert_eq!(db.query(Statement::common("SELECT details FROM audit_events WHERE action='audit.retention' AND result='success' ORDER BY created_at DESC LIMIT 1")).scalar_one::<Value>().await.unwrap()["deleted"],0);
    config.edition = Edition::Local;
    let local = build_app_state(
        dir.path().join("local.toml"),
        config.clone(),
        build_tftp_manager(&config.tftp),
    )
    .await
    .unwrap();
    let local_app = build_router(local.clone());
    assert_eq!(
        call(
            &local_app,
            &local.database,
            "GET",
            "/api/v1/admin/audits",
            None,
            Value::Null
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(db.query(Statement::common("SELECT EXISTS(SELECT 1 FROM audit_events WHERE actor_kind='local' AND action='audit.view')")).scalar_one::<bool>().await.unwrap());
    Ok(())
}
