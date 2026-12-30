//! Regressions for uniform authentication, database artifacts and device credentials.
#[path = "support/database.rs"]
mod test_database;
use anyhow::Result;
use axum::{
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode},
};
use ostool_server::{
    config::Edition, persistence::accounts::AccessGrant, tftp::service::build_tftp_manager, *,
};
use ostool_service::persistence::query::Statement;
use serde_json::{Value, json};
use std::time::Duration;
use test_database::PostgresFixture as _;
use tower::ServiceExt;

test_database::contracts! {
    public_session_owner_and_artifacts_are_atomic,
    public_requires_authentication_while_local_keeps_anonymous_board_access,
    applications_share_a_form_and_auto_approval_keeps_ownership_and_time_limits,
    configured_devices_validate_optional_tls_and_ignore_udp_callback_addresses,
    removing_device_credentials_cancels_a_pending_authenticated_callback,
    automatic_approval_defaults_are_per_board_type_and_members_can_release_rentals,
    database_artifacts_survive_cache_loss_and_download_grants_are_file_scoped,
    kernel_upload_admission_and_timeout_cover_receiving_the_request_body,
}

struct Fixture {
    state: AppState,
    app: axum::Router,
    member: AccessGrant,
    admin: AccessGrant,
    _root: tempfile::TempDir,
}
impl Fixture {
    async fn new(sqlite: bool) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let mut config = ServerConfig {
            runtime: ostool_service::RuntimeConfig {
                data_dir: root.path().join("data"),
                listen_addr: "127.0.0.1:0".parse()?,
                ..Default::default()
            },
            edition: Edition::Public,
            ..Default::default()
        };
        config.security.mfa_encryption_key =
            Some("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=".into());
        config.tftp = TftpConfig::Builtin(BuiltinTftpConfig::default_with_root(
            root.path().join("cache"),
        ));
        let db =
            test_database::prepare_backend(sqlite, &root.path().join("server.env"), &mut config)
                .await?;
        let admin = db
            .create_user(
                "admin",
                "admin@completion.test",
                "completion-password-123",
                None,
                true,
            )
            .await?;
        let member = db
            .create_user(
                "member",
                "member@completion.test",
                "completion-password-123",
                None,
                false,
            )
            .await?;
        let admin = db
            .issue_grant(admin, "admin-web", "board:operate", &config.auth)
            .await?;
        let member = db
            .issue_grant(member, "ostool-cli", "board:operate", &config.auth)
            .await?;
        let state = build_app_state(
            root.path().join("server.env"),
            config.clone(),
            build_tftp_manager,
        )
        .await?;
        state.ensure_data_dirs().await?;
        Ok(Self {
            app: build_router(state.clone()),
            state,
            member,
            admin,
            _root: root,
        })
    }
    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> Result<(StatusCode, Value)> {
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
            .oneshot(request.body(Body::from(body.to_string()))?)
            .await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }
    async fn board(&self, id: &str, http: bool, instant: bool) -> Result<()> {
        // Concurrent and repeated fixtures represent distinct physical resources.
        let resource_id = format!("{}/{id}", self._root.path().display());
        let value = json!({"id":id,"allow_instant_use":instant,"board_type":"completion","tags":[],"serial":if http{Value::Null}else{json!({"key":{"kind":"serial_number","value":format!("console-{resource_id}")},"baud_rate":115200})},"notes":null,"disabled":false,
   "boot":if http{json!({"kind":"httpboot"})}else{json!({"kind":"uboot","use_tftp":false})},
   "network_identity":if http{json!({"mac_address":"02:00:00:00:11:09"})}else{Value::Null},
   "power_management":{"kind":"custom","resource_id":resource_id,"power_on_cmd":"true","power_off_cmd":"true"}});
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/admin/boards",
                Some(&self.admin.access_token),
                value,
            )
            .await?;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        Ok(())
    }
    async fn session(&self, id: &str) -> Result<String> {
        test_database::rent_board(&self.state.database, id, self.member.user.id).await?;
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/sessions",
                Some(&self.member.access_token),
                json!({"board_id":id,"board_type":"completion"}),
            )
            .await?;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        Ok(body["session_id"].as_str().unwrap().into())
    }
    async fn upload(&self, sid: &str, path: &str, bytes: Vec<u8>) -> Result<StatusCode> {
        Ok(self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{sid}/files"))
                    .header(
                        "authorization",
                        format!("Bearer {}", self.member.access_token),
                    )
                    .header("x-file-path", path)
                    .body(Body::from(bytes))?,
            )
            .await?
            .status())
    }
}
async fn public_requires_authentication_while_local_keeps_anonymous_board_access(
    sqlite: bool,
) -> Result<()> {
    let f = Fixture::new(sqlite).await?;

    for path in [
        "/api/v1/admin/boards",
        "/api/v1/account",
        "/api/v1/board-types",
    ] {
        assert_eq!(
            f.call("GET", path, None, Value::Null).await?.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        f.call(
            "GET",
            "/api/v1/admin/boards",
            Some(&f.member.access_token),
            Value::Null
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.call(
            "GET",
            "/api/v1/admin/boards",
            Some(&f.admin.access_token),
            Value::Null
        )
        .await?
        .0,
        StatusCode::OK
    );
    f.state.config.write().await.edition = Edition::Local;
    assert_eq!(
        f.call("GET", "/api/v1/admin/boards", None, Value::Null)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(
        f.call("GET", "/api/v1/board-types", None, Value::Null)
            .await?
            .0,
        StatusCode::OK
    );
    for path in [
        "/api/v1/account",
        "/api/v1/admin/users",
        "/api/v1/admin/rentals",
    ] {
        assert_eq!(
            f.call("GET", path, None, Value::Null).await?.0,
            StatusCode::NOT_FOUND
        );
    }
    f.state.config.write().await.edition = Edition::Public;
    let mut disabled = f.state.config.read().await.clone();
    disabled.auth.enabled = false;
    assert!(disabled.validate().is_err());
    if let TftpConfig::Builtin(config) = &mut disabled.tftp {
        config.enabled = true;
    }
    disabled.auth.enabled = true;
    assert!(disabled.validate().is_err());
    assert_eq!(
        f.call(
            "PUT",
            "/api/v1/admin/tftp",
            Some(&f.admin.access_token),
            serde_json::json!({
                "tftp": disabled.tftp,
                "expected_revision": 1,
            })
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert!(!f.state.config.read().await.tftp.enabled());
    Ok(())
}
async fn database_artifacts_survive_cache_loss_and_download_grants_are_file_scoped(
    sqlite: bool,
) -> Result<()> {
    let f = Fixture::new(sqlite).await?;
    f.board("files", false, false).await?;
    let sid = f.session("files").await?;
    let data: Vec<u8> = (0..3 * persistence::files::CHUNK_SIZE + 17)
        .map(|offset| (offset % 251) as u8)
        .collect();
    assert_eq!(
        f.upload(&sid, "dir/blob.bin", data.clone()).await?,
        StatusCode::CREATED
    );
    assert_eq!(
        f.upload(&sid, "second.bin", b"different".to_vec()).await?,
        StatusCode::CREATED
    );
    let cache = f.state.tftp_manager.root_dir().to_owned();
    tokio::fs::remove_dir_all(&cache).await?;
    let file = f
        .state
        .session_files
        .get(&sid, "dir/blob.bin")
        .await?
        .unwrap();
    assert_eq!(f.state.session_files.read(&file).await?, data);
    let path = format!("/share/sessions/{sid}/dir/blob.bin");
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&path)
                .header("authorization", format!("Bearer {}", f.member.access_token))
                .header("range", "bytes=262140-262155")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        to_bytes(response.into_body(), 1024).await?.as_ref(),
        &data[262140..262156]
    );
    let url = device_security::file_url(&f.state, &sid, "dir/blob.bin").await?;
    let route = format!("{}?{}", url.path(), url.query().unwrap());
    let response = f
        .app
        .clone()
        .oneshot(Request::builder().uri(&route).body(Body::empty())?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), data.len()).await?.as_ref(),
        data
    );
    assert_eq!(
        f.call("GET", url.path(), None, Value::Null).await?.0,
        StatusCode::UNAUTHORIZED
    );
    let second = f
        .state
        .session_files
        .get(&sid, "second.bin")
        .await?
        .unwrap();
    let wrong = format!("/device-files/{}?{}", second.id, url.query().unwrap());
    assert_eq!(
        f.call("GET", &wrong, None, Value::Null).await?.0,
        StatusCode::UNAUTHORIZED
    );
    test_database::expire_device_grants(&f.state.database).await?;
    assert_eq!(
        f.call("GET", &route, None, Value::Null).await?.0,
        StatusCode::UNAUTHORIZED
    );
    let old_url = device_security::file_url(&f.state, &sid, "second.bin").await?;
    assert_eq!(
        f.upload(&sid, "second.bin", b"replacement".to_vec())
            .await?,
        StatusCode::CREATED
    );
    assert!(f.state.session_files.get_by_id(second.id).await?.is_none());
    let old_route = format!("{}?{}", old_url.path(), old_url.query().unwrap());
    assert_eq!(
        f.call("GET", &old_route, None, Value::Null).await?.0,
        StatusCode::UNAUTHORIZED
    );
    let manager = f.state.tftp_manager.clone();
    let cached = manager
        .get_session_file(&sid, "dir/blob.bin")
        .await?
        .unwrap();
    assert_eq!(tokio::fs::read(&cached.disk_path).await?, data);
    #[cfg(unix)]
    {
        use ostool_server::tftp::service::{DatabaseTftpManager, TftpManager};
        use std::os::unix::fs::PermissionsExt;
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&cached.disk_path), 0o600);
        // Only materialize files under the fixture root. Never start or
        // reconfigure a host daemon.
        for (enabled, expected) in [(true, 0o644), (false, 0o600)] {
            let external = TftpConfig::SystemTftpdHpa(SystemTftpdHpaConfig {
                enabled,
                root_dir: f._root.path().join("external"),
                ..Default::default()
            });
            let manager = DatabaseTftpManager::new(
                build_tftp_manager(&external),
                f.state.session_files.clone(),
            );
            let published = manager
                .put_session_file(&sid, "boot/image.fit", b"image")
                .await?;
            assert_eq!(mode(&published.disk_path), expected);
            assert_eq!(mode(published.disk_path.parent().unwrap()), 0o755);
            tokio::fs::remove_file(&published.disk_path).await?;
            let restored = manager
                .get_session_file(&sid, "boot/image.fit")
                .await?
                .unwrap();
            assert_eq!(mode(&restored.disk_path), expected);
            assert_eq!(tokio::fs::read(&restored.disk_path).await?, b"image");
        }
    }
    // An incomplete stream must never replace a valid cache file.
    f.state
        .database
        .query(Statement::common(
            "DELETE FROM session_file_chunks WHERE file_id=$1 AND chunk_index=1",
        ))
        .bind(file.id)
        .execute()
        .await?;
    assert!(f.state.session_files.read(&file).await.is_err());
    assert!(
        f.state
            .session_files
            .materialize(&file, &cache)
            .await
            .is_err()
    );
    assert_eq!(tokio::fs::read(&cached.disk_path).await?, data);
    let chunk = persistence::files::CHUNK_SIZE;
    f.state
        .database
        .query(Statement::common(
            "INSERT INTO session_file_chunks (file_id,chunk_index,content) VALUES ($1,1,$2)",
        ))
        .bind(file.id)
        .bind(&data[chunk..2 * chunk])
        .execute()
        .await?;
    let fresh = device_security::file_url(&f.state, &sid, "dir/blob.bin").await?;
    f.state
        .request_session_stop(&sid, session::SessionStopReason::ApiDelete)
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while f.state.get_session(&sid).await.is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(
        f.state
            .session_files
            .materialize(&file, &cache)
            .await
            .is_err()
    );
    assert!(!cache.join("ostool/sessions").join(&sid).exists());
    let expired = format!("{}?{}", fresh.path(), fresh.query().unwrap());
    assert_eq!(
        f.call("GET", &expired, None, Value::Null).await?.0,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}
async fn kernel_upload_admission_and_timeout_cover_receiving_the_request_body(
    sqlite: bool,
) -> Result<()> {
    let f = Fixture::new(sqlite).await?;
    f.board("kernel", true, false).await?;
    let incarnation = f
        .state
        .board_store
        .version("kernel")
        .await?
        .unwrap()
        .incarnation;
    assert_eq!(
        f.call(
            "PUT",
            "/api/v1/admin/boards/kernel/device-connection",
            Some(&f.admin.access_token),
            json!({"expected_incarnation":incarnation,"endpoint":"https://board.test", "token":"0123456789abcdef0123456789abcdef"})
        )
        .await?
        .0,
        StatusCode::OK
    );
    let mut board = f.state.boards.read().await.get("kernel").cloned().unwrap();
    board.disabled = false;
    let mut board_request = serde_json::to_value(board)?;
    let version = f
        .state
        .board_store
        .version("kernel")
        .await?
        .expect("fixture board version");
    board_request["expected_revision"] = json!(version.revision);
    board_request["expected_incarnation"] = json!(version.incarnation);
    assert_eq!(
        f.call(
            "PUT",
            "/api/v1/admin/boards/kernel",
            Some(&f.admin.access_token),
            board_request
        )
        .await?
        .0,
        StatusCode::OK
    );
    let sid = f.session("kernel").await?;
    {
        let mut config = f.state.config.write().await;
        config.upload_limits.max_concurrent_uploads = 1;
        config.upload_limits.user_max_concurrent_uploads = 1;
        config.upload_limits.upload_timeout_secs = 1;
    }
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (mut send, _keep) = tokio::sync::oneshot::channel::<()>();
    let stream = futures_util::stream::once(async move {
        let _ = entered.send(());
        let _ = send.closed().await;
        Ok::<_, std::io::Error>(Bytes::from_static(b"pending"))
    });
    let request = |body: Body| {
        Request::builder()
            .method("PUT")
            .uri(format!("/api/v1/sessions/{sid}/http-boot/kernel"))
            .header("authorization", format!("Bearer {}", f.member.access_token))
            .header(
                httpboot_protocol::DEVICE_PROTOCOL_VERSION_HEADER,
                httpboot_protocol::DEVICE_PROTOCOL_VERSION.to_string(),
            )
            .body(body)
            .unwrap()
    };
    let first = tokio::spawn(f.app.clone().oneshot(request(Body::from_stream(stream))));
    waiting.await?;
    let second = f
        .app
        .clone()
        .oneshot(request(Body::from("another")))
        .await?;
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
    let first = tokio::time::timeout(Duration::from_secs(3), first).await???;
    assert_eq!(first.status(), StatusCode::REQUEST_TIMEOUT);
    assert!(f.state.session_files.list(&sid).await?.is_empty());
    assert_eq!(
        f.upload(&sid, "after-timeout.bin", b"ok".to_vec()).await?,
        StatusCode::CREATED
    );
    Ok(())
}
async fn applications_share_a_form_and_auto_approval_keeps_ownership_and_time_limits(
    sqlite: bool,
) -> Result<()> {
    let f = Fixture::new(sqlite).await?;
    f.board("shared-a", false, true).await?;
    f.board("shared-b", false, true).await?;
    let auth = f.state.config.read().await.auth.clone();
    let web = f
        .state
        .database
        .issue_grant(f.member.user.clone(), "web", "profile", &auth)
        .await?;
    let start = chrono::Utc::now() + chrono::Duration::days(1);
    let body = |board: &str, minutes: i64| json!({"board_id":board,"starts_at":start,"ends_at":start+chrono::Duration::minutes(minutes),"notes":"same form"});
    assert_eq!(
        f.call(
            "POST",
            "/api/v1/account/allocations",
            Some(&web.access_token),
            json!({"board_id":"shared-a"})
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, ordinary) = f
        .call(
            "POST",
            "/api/v1/account/rental-requests",
            Some(&web.access_token),
            body("shared-a", 60),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "{ordinary}");
    assert_eq!(ordinary["status"], "pending");
    // Capability dependencies apply to stored roles as well as new role edits.
    f.state
        .database
        .query(Statement::common(
            "INSERT INTO roles(id,code,name,permissions,allocation_policy)
             VALUES('instant','instant','Automatic',$1,$2)",
        ))
        .bind_strings(vec!["board.use", "board.instant"])
        .bind(json!({
            "max_duration_minutes": 30,
            "max_concurrent_sessions": 1,
            "min_available_minutes": 5,
            "board_types": [],
        }))
        .execute()
        .await?;
    f.state
        .database
        .query(Statement::common(
            "UPDATE users SET role_id='instant' WHERE id=$1",
        ))
        .bind(f.member.user.id)
        .execute()
        .await?;
    let user = f
        .state
        .database
        .user_by_id(f.member.user.id)
        .await?
        .unwrap();
    let web = f
        .state
        .database
        .issue_grant(user, "web", "profile", &auth)
        .await?;
    let (status, approved) = f
        .call(
            "POST",
            "/api/v1/account/rental-requests",
            Some(&web.access_token),
            body("shared-b", 30),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "{approved}");
    assert_eq!(approved["status"], "auto_approved");
    let (_, limited) = f
        .call(
            "POST",
            "/api/v1/account/rental-requests",
            Some(&web.access_token),
            body("shared-a", 20),
        )
        .await?;
    assert_eq!(limited["status"], "pending");
    // Automatic and manual approval share the same post-approval withdrawal rules.
    let path = format!(
        "/api/v1/account/rental-requests/{}",
        approved["id"].as_str().unwrap()
    );
    assert_eq!(
        f.call("DELETE", &path, Some(&web.access_token), Value::Null)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );

    f.state.database.query(Statement::common(
        "INSERT INTO board_rentals(board_id,user_id,starts_at,ends_at) VALUES('shared-a',$1,$2,$3)",
    ))
    .bind(f.admin.user.id)
    .bind(start)
    .bind(start + chrono::Duration::hours(1))
    .execute()
    .await?;
    assert_eq!(
        f.call(
            "POST",
            "/api/v1/account/rental-requests",
            Some(&web.access_token),
            body("shared-a", 30)
        )
        .await?
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.call(
            "POST",
            "/api/v1/account/allocations",
            Some(&web.access_token),
            json!({"board_id":"shared-b"})
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}
async fn configured_devices_validate_optional_tls_and_ignore_udp_callback_addresses(
    sqlite: bool,
) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let f = Fixture::new(sqlite).await?;
    f.board("secure-device", true, false).await?;
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/device-tls");
    let token = "a-separate-device-token-with-at-least-32-characters";
    let mut child = tokio::process::Command::new("node")
        .arg(fixture.join("server.mjs"))
        .arg(fixture.join("cert.pem"))
        .arg(fixture.join("key.pem"))
        .arg(token)
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut line = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line),
    )
    .await??;
    let port: u16 = line.trim().parse()?;
    let announcement = httpboot_protocol::LoaderAnnouncement {
        protocol_version: httpboot_protocol::DEVICE_PROTOCOL_VERSION,
        mac_address: "02:00:00:00:11:09".parse()?,
        current_mac_address: "02:00:00:00:11:09".parse()?,
        arch: "x86_64".into(),
        loader_version: "secure-test".into(),
        boot_epoch: "secure-epoch".into(),
        http_port: 1,
        serial_id: None,
        serial_ready: false,
    };
    assert!(
        device::reconcile(
            f.state.clone(),
            announcement.clone(),
            "127.0.0.1:12345".parse()?
        )
        .await
        .is_err()
    );
    let incarnation = f
        .state
        .board_store
        .version("secure-device")
        .await?
        .unwrap()
        .incarnation;
    let path = "/api/v1/admin/boards/secure-device/device-connection";
    assert_eq!(
        f.call(
            "PUT",
            path,
            Some(&f.admin.access_token),
            json!({"expected_incarnation":incarnation,"endpoint":format!("http://8.8.8.8:{port}"),"token":token})
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let ca = tokio::fs::read_to_string(fixture.join("ca.pem")).await?;
    let (status, view) = f
        .call(
            "PUT",
            path,
            Some(&f.admin.access_token),
            json!({"expected_incarnation":incarnation,"endpoint":format!("https://127.0.0.1:{port}"),"token":token,"ca_pem":ca}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert!(!view.to_string().contains(token));
    let ciphertext: String = f
        .state
        .database
        .query(Statement::common(
            "SELECT token_ciphertext FROM device_connections WHERE board_id='secure-device'",
        ))
        .fetch_one()
        .await?
        .try_get("token_ciphertext")?;
    assert!(ciphertext.starts_with("v1:"));
    assert!(!ciphertext.contains(token));
    assert_eq!(
        f.call("GET", path, Some(&f.member.access_token), Value::Null)
            .await?
            .0,
        StatusCode::FORBIDDEN
    );
    device::reconcile(
        f.state.clone(),
        announcement.clone(),
        "127.0.0.1:12345".parse()?,
    )
    .await?;
    assert_eq!(f.call("PUT",path,Some(&f.admin.access_token),json!({"expected_incarnation":incarnation,"endpoint":format!("https://127.0.0.1:{port}"),"token":"wrong-credential-with-more-than-32-characters","ca_pem":ca,"expected_revision":view["revision"]})).await?.0,StatusCode::OK);
    assert!(
        device::reconcile(f.state.clone(), announcement, "127.0.0.1:12345".parse()?)
            .await
            .is_err()
    );
    child.kill().await?;
    for oversized in [false, true] {
        let forbidden = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mode = if oversized {
            "oversized".to_string()
        } else {
            format!("redirect:{}", forbidden.local_addr()?.port())
        };
        let mut server = tokio::process::Command::new("node")
            .arg(fixture.join("server.mjs"))
            .arg(fixture.join("cert.pem"))
            .arg(fixture.join("key.pem"))
            .arg(token)
            .arg(mode)
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut port = String::new();
        tokio::time::timeout(
            Duration::from_secs(5),
            BufReader::new(server.stdout.take().unwrap()).read_line(&mut port),
        )
        .await??;
        let endpoint = format!("https://127.0.0.1:{}", port.trim());
        let (_, current_connection) = f
            .call("GET", path, Some(&f.admin.access_token), Value::Null)
            .await?;
        assert_eq!(
            f.call(
                "PUT",
                path,
                Some(&f.admin.access_token),
                json!({"expected_incarnation":incarnation,"endpoint":endpoint,"token":token,"ca_pem":ca,"expected_revision":current_connection["revision"]})
            )
            .await?
            .0,
            StatusCode::OK
        );
        let error = device::reconcile_provisioned(f.state.clone(), "secure-device")
            .await
            .unwrap_err();
        if oversized {
            assert!(format!("{error:#}").contains("too large"));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), forbidden.accept())
                .await
                .is_err()
        );
        server.kill().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn database_publication_rechecks_revocation_and_cancellation_after_staging_waits()
-> Result<()> {
    for revoke in [true, false] {
        let f = Fixture::new(false).await?;
        f.board("commit-race", false, false).await?;
        let sid = f.session("commit-race").await?;
        assert_eq!(
            f.upload(&sid, "protected.bin", b"original contents".to_vec())
                .await?,
            StatusCode::CREATED
        );
        let mut lock = f.state.database.pool().begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(current_schema()||':ostool-session-artifacts',1109))").execute(&mut *lock).await?;
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *lock)
            .await?;
        let request = Request::builder()
            .method("PUT")
            .uri(format!("/api/v1/sessions/{sid}/files"))
            .header("authorization", format!("Bearer {}", f.member.access_token))
            .header("x-file-path", "protected.bin")
            .body(Body::from("replacement that must not be published"))?;
        let upload = tokio::spawn(f.app.clone().oneshot(request));
        tokio::time::timeout(Duration::from_secs(5),async {
            loop {
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks h JOIN pg_locks w ON h.locktype=w.locktype AND h.database=w.database AND h.classid=w.classid AND h.objid=w.objid AND h.objsubid=w.objsubid WHERE h.pid=$1 AND h.locktype='advisory' AND h.granted AND NOT w.granted)").bind(pid).fetch_one(f.state.database.pool()).await?;
                if waiting {break;}
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_,anyhow::Error>(())
        }).await??;
        if revoke {
            sqlx::query("UPDATE oauth_sessions SET revoked_at=now() WHERE user_id=$1")
                .bind(f.member.user.id)
                .execute(f.state.database.pool())
                .await?;
        } else {
            f.state
                .request_session_stop(&sid, session::SessionStopReason::ApiDelete)
                .await;
        }
        lock.commit().await?;
        let response = tokio::time::timeout(Duration::from_secs(5), upload).await???;
        assert_eq!(
            response.status(),
            if revoke {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::CONFLICT
            }
        );
        if revoke {
            let file = f
                .state
                .session_files
                .get(&sid, "protected.bin")
                .await?
                .unwrap();
            assert_eq!(
                f.state.session_files.read(&file).await?,
                b"original contents"
            );
        } else {
            tokio::time::timeout(Duration::from_secs(5), async {
                while f.state.get_session(&sid).await.is_some() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            assert!(f.state.session_files.list(&sid).await?.is_empty());
        }
    }
    Ok(())
}

async fn removing_device_credentials_cancels_a_pending_authenticated_callback(
    sqlite: bool,
) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let f = Fixture::new(sqlite).await?;
    f.board("revoked-device", true, false).await?;
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/device-tls");
    let token = "independent-device-credential-for-revocation";
    let mut child = tokio::process::Command::new("node")
        .arg(fixture.join("server.mjs"))
        .arg(fixture.join("cert.pem"))
        .arg(fixture.join("key.pem"))
        .arg(token)
        .arg("pause")
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut port = String::new();
    tokio::time::timeout(Duration::from_secs(5), output.read_line(&mut port)).await??;
    let ca = tokio::fs::read_to_string(fixture.join("ca.pem")).await?;
    let incarnation = f
        .state
        .board_store
        .version("revoked-device")
        .await?
        .unwrap()
        .incarnation;
    let path = "/api/v1/admin/boards/revoked-device/device-connection";
    let (_, connection) = f.call("PUT",path,Some(&f.admin.access_token),json!({"expected_incarnation":incarnation,"endpoint":format!("https://127.0.0.1:{}",port.trim()),"token":token,"ca_pem":ca})).await?;
    let connection_revision = connection["revision"]
        .as_i64()
        .expect("connection revision");
    let mut board = f
        .state
        .boards
        .read()
        .await
        .get("revoked-device")
        .cloned()
        .unwrap();
    board.disabled = false;
    let mut board_request = serde_json::to_value(&board)?;
    let version = f
        .state
        .board_store
        .version("revoked-device")
        .await?
        .expect("fixture board version");
    board_request["expected_revision"] = json!(version.revision);
    board_request["expected_incarnation"] = json!(version.incarnation);
    assert_eq!(
        f.call(
            "PUT",
            "/api/v1/admin/boards/revoked-device",
            Some(&f.admin.access_token),
            board_request
        )
        .await?
        .0,
        StatusCode::OK
    );
    let controller = device::start_authenticated_devices(f.state.clone());
    let mut authenticated = String::new();
    tokio::time::timeout(Duration::from_secs(5), output.read_line(&mut authenticated)).await??;
    assert_eq!(authenticated.trim(), "authenticated");
    assert_eq!(
        f.call(
            "DELETE",
            &format!(
                "{path}?expected_revision={connection_revision}&expected_incarnation={incarnation}"
            ),
            Some(&f.admin.access_token),
            Value::Null
        )
        .await?
        .0,
        StatusCode::CONFLICT
    );
    board.disabled = true;
    let mut board_request = serde_json::to_value(&board)?;
    let version = f
        .state
        .board_store
        .version("revoked-device")
        .await?
        .expect("fixture board version");
    board_request["expected_revision"] = json!(version.revision);
    board_request["expected_incarnation"] = json!(version.incarnation);
    assert_eq!(
        f.call(
            "PUT",
            "/api/v1/admin/boards/revoked-device",
            Some(&f.admin.access_token),
            board_request
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        f.call(
            "DELETE",
            &format!(
                "{path}?expected_revision={connection_revision}&expected_incarnation={incarnation}"
            ),
            Some(&f.admin.access_token),
            Value::Null
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    let mut closed = String::new();
    tokio::time::timeout(Duration::from_secs(3), output.read_line(&mut closed)).await??;
    assert_eq!(closed.trim(), "closed");
    controller.abort();
    child.kill().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn upload_deadline_includes_database_publication_and_releases_admission_slots() -> Result<()>
{
    let f = Fixture::new(false).await?;
    f.board("deadline", false, false).await?;
    let sid = f.session("deadline").await?;
    assert_eq!(
        f.upload(&sid, "atomic.bin", b"original".to_vec()).await?,
        StatusCode::CREATED
    );
    {
        let mut config = f.state.config.write().await;
        config.upload_limits.upload_timeout_secs = 2;
        config.upload_limits.max_concurrent_uploads = 1;
    }
    let mut lock = f.state.database.pool().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(current_schema()||':ostool-session-artifacts',1109))").execute(&mut *lock).await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *lock)
        .await?;
    let request = Request::builder()
        .method("PUT")
        .uri(format!("/api/v1/sessions/{sid}/files"))
        .header("authorization", format!("Bearer {}", f.member.access_token))
        .header("x-file-path", "atomic.bin")
        .body(Body::from("already received body"))?;
    let upload = tokio::spawn(f.app.clone().oneshot(request));
    tokio::time::timeout(Duration::from_secs(3),async {loop {
        let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks h JOIN pg_locks w ON h.locktype=w.locktype AND h.database=w.database AND h.classid=w.classid AND h.objid=w.objid AND h.objsubid=w.objsubid WHERE h.pid=$1 AND h.locktype='advisory' AND h.granted AND NOT w.granted)").bind(pid).fetch_one(f.state.database.pool()).await?;
        if waiting{break;}tokio::time::sleep(Duration::from_millis(10)).await;
    }Ok::<_,anyhow::Error>(())}).await??;
    let response = tokio::time::timeout(Duration::from_secs(4), upload).await???;
    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    lock.commit().await?;
    let file = f
        .state
        .session_files
        .get(&sid, "atomic.bin")
        .await?
        .unwrap();
    assert_eq!(f.state.session_files.read(&file).await?, b"original");
    assert_eq!(
        f.upload(&sid, "after-deadline.bin", b"ok".to_vec()).await?,
        StatusCode::CREATED
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and Node.js"]
async fn cancelled_begin_does_not_poison_pool_or_block_subsequent_login() -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let f = Fixture::new(false).await?;
    let mut config = f.state.config.read().await.database.clone();
    let mut child = tokio::process::Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/postgres-begin-proxy.mjs"
        ))
        .arg(config.url.as_ref().unwrap())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let port = tokio::time::timeout(Duration::from_secs(5), output.next_line())
        .await??
        .unwrap()
        .parse()?;
    let mut url = url::Url::parse(config.url.as_ref().unwrap())?;
    url.set_host(Some("127.0.0.1"))?;
    url.set_port(Some(port)).unwrap();
    url.query_pairs_mut().append_pair("sslmode", "disable");
    config.url = Some(url.to_string());
    config.max_connections = 1;
    config.migrate = false;
    let db = persistence::Database::connect(&config).await?;
    let mut input = child.stdin.take().unwrap();
    // Repeat on the same single pooled connection to cover connection reuse.
    for iteration in 0..3 {
        input.write_all(b"arm\n").await?;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), output.next_line())
                .await??
                .as_deref(),
            Some("armed")
        );
        let caller_db = db.clone();
        let caller = tokio::spawn(async move { caller_db.begin().await });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), output.next_line())
                .await??
                .as_deref(),
            Some("ready-held")
        );
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        input.write_all(b"resume\n").await?;
        let display_name = format!("after-cancel-{iteration}");
        // This autocommit write would remain uncommitted in a leaked transaction,
        // holding the same users row lock that issue_grant needs during login.
        tokio::time::timeout(
            Duration::from_secs(3),
            sqlx::query("UPDATE users SET display_name=$1 WHERE id=$2")
                .bind(&display_name)
                .bind(f.member.user.id)
                .execute(db.pool()),
        )
        .await??;
        let user = f
            .state
            .database
            .find_user(&f.member.user.email)
            .await?
            .unwrap();
        assert_eq!(user.display_name.as_deref(), Some(display_name.as_str()));
        tokio::time::timeout(
            Duration::from_secs(3),
            f.state.database.issue_grant(
                user,
                "ostool-cli",
                "board:operate",
                &f.state.config.read().await.auth,
            ),
        )
        .await??;
    }
    db.pool().close().await;
    child.kill().await?;
    Ok(())
}

async fn automatic_approval_defaults_are_per_board_type_and_members_can_release_rentals(
    sqlite: bool,
) -> Result<()> {
    use chrono::{Duration, Utc};
    let mut f = Fixture::new(sqlite).await?;
    for id in ["type-a-1", "type-a-2", "type-a-3", "type-b-1", "closed"] {
        f.board(id, false, id != "closed").await?;
    }
    let mut other_type = f.state.boards.read().await["type-b-1"].clone();
    other_type.board_type = "different".into();
    f.state.board_store.write_board(&other_type).await?;
    f.state
        .boards
        .write()
        .await
        .insert(other_type.id.clone(), other_type);
    f.state
        .database
        .query(Statement::common(
            "UPDATE users SET role_id='advanced' WHERE id=$1",
        ))
        .bind(f.member.user.id)
        .execute()
        .await?;
    let auth = f.state.config.read().await.auth.clone();
    let user = f
        .state
        .database
        .user_by_id(f.member.user.id)
        .await?
        .unwrap();
    f.member = f
        .state
        .database
        .issue_grant(user.clone(), "ostool-cli", "board:operate", &auth)
        .await?;
    let web = f
        .state
        .database
        .issue_grant(user, "web", "profile", &auth)
        .await?;
    let other = f
        .state
        .database
        .create_user(
            "other",
            "other@completion.test",
            "completion-password-123",
            None,
            false,
        )
        .await?;
    let other = f
        .state
        .database
        .issue_grant(other, "web", "profile", &auth)
        .await?;
    let token = Some(web.access_token.as_str());
    let (_, account) = f.call("GET", "/api/v1/account", token, Value::Null).await?;
    assert_eq!(
        account["profile"]["allocation_policy"],
        json!({"max_duration_minutes":480,"min_available_minutes":30,"max_concurrent_sessions":2,"board_types":[]})
    );
    assert!(
        account["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["auto_approval_available"] == (b["id"] != "closed"))
    );
    let start = Utc::now() + Duration::days(1);
    let application = |board: &str, from, minutes| json!({"board_id":board,"starts_at":from,"ends_at":from+Duration::minutes(minutes),"notes":"中".repeat(2000)});
    let mut rentals = Vec::new();
    for (board, minutes, expected) in [
        ("type-a-1", 30, "auto_approved"),
        ("type-a-2", 480, "auto_approved"),
        ("type-a-3", 60, "pending"),
        ("type-b-1", 60, "auto_approved"),
    ] {
        let (status, response) = f
            .call(
                "POST",
                "/api/v1/account/rental-requests",
                token,
                application(board, start, minutes),
            )
            .await?;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        assert_eq!(response["status"], expected, "{response}");
        if let Some(id) = response["rental_id"].as_str() {
            rentals.push(id.to_owned());
        }
        if expected == "pending" {
            assert!(
                response["decision_note"]
                    .as_str()
                    .unwrap()
                    .contains("同板型")
            );
        }
    }
    // Boundary violations stay available for manual review; no silent shortening.
    for (days, minutes) in [(2, 29), (3, 481)] {
        let (status, response) = f
            .call(
                "POST",
                "/api/v1/account/rental-requests",
                token,
                application("type-a-1", start + Duration::days(days), minutes),
            )
            .await?;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        assert_eq!(response["status"], "pending");
    }
    let mut too_long = application("type-a-1", start + Duration::days(4), 60);
    too_long["notes"] = json!("中".repeat(2001));
    assert_eq!(
        f.call("POST", "/api/v1/account/rental-requests", token, too_long)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    let path = format!("/api/v1/account/rentals/{}", rentals[0]);
    assert_eq!(
        f.call("DELETE", &path, Some(&other.access_token), Value::Null)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.call("DELETE", &path, token, Value::Null).await?.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.call("DELETE", &path, token, Value::Null).await?.0,
        StatusCode::NOT_FOUND
    );
    // Releasing a reservation frees same-type capacity immediately.
    let (_, response) = f
        .call(
            "POST",
            "/api/v1/account/rental-requests",
            token,
            application("type-a-3", start, 30),
        )
        .await?;
    assert_eq!(response["status"], "auto_approved", "{response}");

    // Active hardware sessions lose authorization when their owner ends the rental.
    let sid = f.session("type-a-1").await?;
    let rental: uuid::Uuid = f
        .state
        .database
        .query(Statement::common(
            "SELECT rental_id FROM session_owners WHERE session_id=$1",
        ))
        .bind(&sid)
        .fetch_one()
        .await?
        .try_get("rental_id")?;
    let runtime = f.state.session_state(&sid).await.unwrap();
    assert!(!runtime.is_stop_requested());
    let path = format!("/api/v1/account/rentals/{rental}");
    assert_eq!(
        f.call("DELETE", &path, token, Value::Null).await?.0,
        StatusCode::NO_CONTENT
    );
    assert!(runtime.is_stop_requested());
    assert!(
        ostool_server::api::rentals::active(&f.state, web.user.id)
            .await
            .unwrap()
            .is_empty()
    );
    let (status, _) = f
        .call(
            "POST",
            "/api/v1/sessions",
            token,
            json!({"board_id":"type-a-1","board_type":"completion"}),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn approval_policy_migration_updates_old_defaults_and_preserves_custom_limits() -> Result<()>
{
    let f = Fixture::new(false).await?;
    let old = json!({"max_duration_minutes":120,"max_concurrent_sessions":1,"min_available_minutes":10,"board_types":["completion"]});
    let custom = json!({"max_duration_minutes":60,"max_concurrent_sessions":3,"min_available_minutes":5,"board_types":["custom"]});
    for (id, policy) in [("old-defaults", &old), ("custom-limits", &custom)] {
        sqlx::query("INSERT INTO roles(id,code,name,allocation_policy) VALUES($1,$1,$1,$2)")
            .bind(id)
            .bind(policy)
            .execute(f.state.database.pool())
            .await?;
    }
    sqlx::raw_sql(include_str!(
        "../migrations/20261126000000_auto_approval_policy.sql"
    ))
    .execute(f.state.database.pool())
    .await?;
    let policy: Value =
        sqlx::query_scalar("SELECT allocation_policy FROM roles WHERE id='old-defaults'")
            .fetch_one(f.state.database.pool())
            .await?;
    assert_eq!(
        policy,
        json!({"max_duration_minutes":480,"max_concurrent_sessions":2,"min_available_minutes":30,"board_types":["completion"]})
    );
    let policy: Value =
        sqlx::query_scalar("SELECT allocation_policy FROM roles WHERE id='custom-limits'")
            .fetch_one(f.state.database.pool())
            .await?;
    assert_eq!(policy, custom);
    Ok(())
}

async fn public_session_owner_and_artifacts_are_atomic(sqlite: bool) -> Result<()> {
    let f = Fixture::new(sqlite).await?;
    f.board("contract", false, false).await?;
    let db = &f.state.database;
    test_database::reject_write(db, "INSERT", "session_owners", "true").await?;
    let (status, body) = f
        .call(
            "POST",
            "/api/v1/sessions",
            Some(&f.admin.access_token),
            json!({"board_id":"contract","board_type":"completion"}),
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(f.state.sessions.read().await.is_empty());
    assert_eq!(
        db.query(Statement::common("SELECT count(*) FROM session_history"))
            .scalar_one::<i64>()
            .await?,
        0
    );
    test_database::restore_writes(db, "session_owners").await?;
    let sid = f.session("contract").await?;
    let owner: uuid::Uuid = db
        .query(Statement::common(
            "SELECT user_id FROM session_history WHERE session_id=$1",
        ))
        .bind(&sid)
        .scalar_one()
        .await?;
    assert_eq!(owner, f.member.user.id);
    let bytes = vec![0x42; 262145];
    assert_eq!(
        f.upload(&sid, "dir/data.bin", bytes.clone()).await?,
        StatusCode::CREATED
    );
    let file = f
        .state
        .session_files
        .get(&sid, "dir/data.bin")
        .await?
        .unwrap();
    assert_eq!(f.state.session_files.read(&file).await?, bytes);
    f.state
        .request_session_stop(&sid, session::SessionStopReason::ApiDelete)
        .await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while f.state.get_session(&sid).await.is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(f.state.session_files.get_by_id(file.id).await?.is_none());
    Ok(())
}
