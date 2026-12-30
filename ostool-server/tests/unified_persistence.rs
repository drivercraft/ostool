//! Shared repository contract across database drivers and editions.
#[path = "support/database.rs"]
mod test_database;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use ostool_server::{
    BoardConfig, BootConfig, BuiltinTftpConfig, CustomPowerManagement, PowerManagementConfig,
    PxeProfile, ServerConfig, TftpConfig, build_app_state, build_router, config::Edition,
    tftp::service::build_tftp_manager,
};
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn local_defaults_to_sqlite_and_never_falls_back_from_invalid_urls() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = ServerConfig {
        runtime: ostool_service::RuntimeConfig {
            data_dir: dir.path().join("data"),
            ..Default::default()
        },
        ..Default::default()
    };
    config.network.interface = "lo".into();
    config.tftp = TftpConfig::Builtin(BuiltinTftpConfig {
        enabled: false,
        ..BuiltinTftpConfig::default_with_root(dir.path().join("cache"))
    });
    let open = |config: ServerConfig| {
        build_app_state(dir.path().join("unused.env"), config, build_tftp_manager)
    };
    let state = open(config.clone()).await.unwrap();
    assert!(config.data_dir.join("ostool.sqlite3").is_file());
    state.board_store.write_board(&board()).await.unwrap();
    drop(state);
    assert!(
        open(config.clone())
            .await
            .unwrap()
            .boards
            .read()
            .await
            .contains_key("board-one")
    );
    for url in [
        "invalid://localhost",
        "sqlite:///no-such-directory-for-ostool/invalid.sqlite3",
    ] {
        config.database.url = Some(url.into());
        assert!(open(config.clone()).await.is_err());
    }
}
fn board() -> BoardConfig {
    BoardConfig {
        allow_instant_use: false,
        reset_command: None,
        id: "board-one".into(),
        board_type: "fixture".into(),
        tags: vec![],
        serial: None,
        notes: None,
        disabled: false,
        network_identity: None,
        boot: BootConfig::Pxe(PxeProfile::default()),
        power_management: PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: None,
            power_on_cmd: "true".into(),
            power_off_cmd: "true".into(),
        }),
    }
}
fn image() -> Vec<u8> {
    let mut bytes = vec![0; ostool_service::persistence::files::CHUNK_SIZE + 37];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    bytes[0x40..0x44].copy_from_slice(b"PE\0\0");
    bytes[0x44..0x46].copy_from_slice(&[0x64, 0x86]);
    bytes[0x58..0x5a].copy_from_slice(&[0x0b, 0x02]);
    bytes[0x9c..0x9e].copy_from_slice(&[10, 0]);
    bytes
}

test_database::contracts! {
    survives_restart_and_edition_switch,
    concurrent_editors_use_one_committed_snapshot,
}

async fn survives_restart_and_edition_switch(sqlite: bool) -> anyhow::Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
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
        ..Default::default()
    };
    if sqlite {
        config.database.url = Some(format!(
            "sqlite://{}",
            dir.path().join("inventory.db").display()
        ));
    }
    test_database::prepare_backend(sqlite, &path, &mut config)
        .await
        .unwrap();
    // Leftover old data is never discovered or imported by the running service.
    let old_boards = config.data_dir.join("boards");
    std::fs::create_dir_all(&old_boards).unwrap();
    std::fs::write(
        old_boards.join("ignored.toml"),
        toml::to_string(&board()).unwrap(),
    )
    .unwrap();
    let state = build_app_state(path.clone(), config.clone(), build_tftp_manager)
        .await
        .unwrap();
    assert!(state.boards.read().await.is_empty());
    let (_, version) = state.board_store.insert_board(&board()).await?;
    state
        .dtb_store
        .write("board.dtb", b"database payload")
        .await
        .unwrap();
    let ota_image = state
        .ota
        .put_image(&image(), Some("database".into()))
        .await
        .unwrap();
    let job = state
        .ota
        .queue(
            "board-one".into(),
            "02:00:00:00:00:01".parse().unwrap(),
            &ota_image.sha256,
        )
        .await
        .unwrap();
    let mut limits = config.upload_limits.clone();
    limits.session_file_max_mib = 17;
    state
        .update_runtime_settings(config.network.clone(), limits, None, 1, false)
        .await
        .unwrap();
    assert!(!path.exists());
    std::fs::remove_dir_all(&config.data_dir).unwrap();
    config.edition = Edition::Public;
    config.auth.public_base_url = Some("http://127.0.0.1:2999".into());
    config.auth.bootstrap_admin_email = Some("storage-admin@test.local".into());
    config.auth.bootstrap_admin_password = Some("storage-password-123".into());
    let public = build_app_state(path.clone(), config.clone(), build_tftp_manager)
        .await
        .unwrap();
    assert_eq!(public.boards.read().await.len(), 1);
    assert_eq!(
        public.dtb_store.read("board.dtb").await.unwrap(),
        b"database payload"
    );
    let mut restored = Vec::new();
    public
        .ota
        .copy_image(&ota_image, &mut restored)
        .await
        .unwrap();
    assert_eq!(restored, image());
    assert_eq!(
        public.ota.job("board-one").await.unwrap().update_id,
        job.update_id
    );
    assert_eq!(
        public
            .config
            .read()
            .await
            .upload_limits
            .session_file_max_mib,
        17
    );
    assert!(!config.data_dir.exists());
    public
        .board_store
        .delete_board("board-one", &version)
        .await?;
    public.dtb_store.delete("board.dtb").await.unwrap();
    public
        .ota
        .cancel("board-one", &job.update_id)
        .await
        .unwrap();
    public.ota.delete_image(&ota_image.sha256).await.unwrap();
    config.edition = Edition::Local;
    let local = build_app_state(path, config.clone(), build_tftp_manager)
        .await
        .unwrap();
    assert!(local.boards.read().await.is_empty());
    assert!(local.dtb_store.get("board.dtb").await.unwrap().is_none());
    assert!(local.ota.images().await.unwrap().is_empty());
    let response = build_router(local.clone())
        .oneshot(
            Request::builder()
                .uri("/api/v1/board-types")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let metadata: Value = local.database.record("settings").await.unwrap().unwrap();
    for key in ["auth", "database", "edition"] {
        assert!(metadata.get(key).is_none());
    }
    local.database.close().await;
    assert!(local.dtb_store.read("board.dtb").await.is_err());
    assert!(local.board_store.load_all().await.is_err());
    assert_eq!(
        json!(public.ota.job("board-one").await.unwrap().phase),
        "cancelled"
    );
    Ok(())
}

async fn concurrent_editors_use_one_committed_snapshot(sqlite: bool) -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("server.env");
    let mut config = ServerConfig {
        edition: Edition::Local,
        ..Default::default()
    };
    config.data_dir = root.path().join("data");
    config.tftp = TftpConfig::Builtin(BuiltinTftpConfig {
        enabled: false,
        ..BuiltinTftpConfig::default_with_root(root.path().join("tftp"))
    });
    test_database::prepare_backend(sqlite, &path, &mut config).await?;
    let state = build_app_state(path, config.clone(), build_tftp_manager).await?;
    let app = build_router(state.clone());
    let call = |method: &str, path: &str, body: Value| {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1/admin/{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            let body = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            };
            (status, body)
        }
    };
    let mut first = serde_json::to_value(board())?;
    first["disabled"] = json!(true);
    let (status, created) = call("POST", "boards", first.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = "boards/board-one";
    for path in [
        id.to_owned(),
        format!("{id}?expected_revision={}", created["revision"]),
    ] {
        assert_eq!(
            call("DELETE", &path, Value::Null).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let delete_path = |board: &Value| {
        format!(
            "{id}?expected_revision={}&expected_incarnation={}",
            board["revision"],
            board["incarnation"].as_str().unwrap()
        )
    };
    let mut edit = first.clone();
    edit["expected_revision"] = created["revision"].clone();
    edit["expected_incarnation"] = created["incarnation"].clone();
    let barrier = tokio::sync::Barrier::new(3);
    let submit = |note: &'static str| {
        let mut body = edit.clone();
        body["notes"] = json!(note);
        let request = call("PUT", id, body);
        let gate = &barrier;
        async move {
            gate.wait().await;
            request.await
        }
    };
    let (a, b, read) = tokio::join!(submit("one"), submit("two"), async {
        barrier.wait().await;
        call("GET", id, Value::Null).await
    });
    let (winner, loser) = if a.0 == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(winner.0, StatusCode::OK);
    assert_eq!(loser.1["code"], "board_revision_conflict");
    assert!(
        read.1 == created || read.1 == winner.1,
        "mixed snapshot: {:?}",
        read.1
    );
    assert_eq!(
        state.boards.read().await["board-one"].notes.as_deref(),
        winner.1["notes"].as_str()
    );
    let patch = json!({"disabled":false,"expected_revision":created["revision"],"expected_incarnation":created["incarnation"]});
    assert_eq!(
        call("PATCH", id, patch).await.1["code"],
        "board_revision_conflict"
    );
    assert_eq!(
        call("DELETE", &delete_path(&winner.1), Value::Null).await.0,
        StatusCode::NO_CONTENT
    );
    let (_, new) = call("POST", "boards", first).await;
    assert_ne!(created["incarnation"], new["incarnation"]);
    assert_eq!(
        call("DELETE", &delete_path(&created), Value::Null).await.1["code"],
        "board_revision_conflict"
    );
    assert_eq!(call("GET", id, Value::Null).await.1, new);

    let (_, runtime) = call("GET", "server-config", Value::Null).await;
    let (_, tftp) = call("GET", "tftp", Value::Null).await;
    assert_eq!(runtime["revision"], tftp["revision"]);
    let mut update = runtime["editable"].clone();
    update["network"]["interface"] = json!("lo");
    update["expected_revision"] = runtime["revision"].clone();
    let mut transfer = json!({"tftp": tftp["tftp"],"expected_revision": tftp["revision"]});
    transfer["tftp"]["root_dir"] = json!(root.path().join("another"));
    let (a, b) = tokio::join!(
        call("PUT", "server-config", update),
        call("PUT", "tftp", transfer)
    );
    let (winner, loser) = if a.0 == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(winner.0, StatusCode::OK, "{winner:?}");
    assert_eq!(loser.0, StatusCode::CONFLICT, "{loser:?}");
    assert_eq!(loser.1["code"], "server_settings_revision_conflict");
    let (_, after) = call("GET", "tftp", Value::Null).await;
    let (stored, version) = state
        .database
        .record_with_revision::<Value>("settings")
        .await?
        .unwrap();
    assert_eq!(after["revision"], version);
    assert_eq!(after["tftp"], stored["tftp"]);
    let active = tftp["tftp"].clone();
    let save = |config: Value, revision: Value| {
        call(
            "PUT",
            "tftp",
            json!({"tftp":config,"expected_revision":revision}),
        )
    };
    let mut desired = active.clone();
    desired["root_dir"] = json!(root.path().join("next"));
    let manager = state.tftp_manager.clone();
    let (status, pending) = save(desired.clone(), after["revision"].clone()).await;
    assert_eq!(status, StatusCode::OK, "{pending}");
    assert!(std::sync::Arc::ptr_eq(&manager, &state.tftp_manager));
    assert_eq!(pending["active_tftp"], active);
    assert_eq!(pending["tftp"], desired);
    assert_eq!(pending["restart_required"], true);
    assert_eq!(call("GET", "tftp", Value::Null).await.1, pending);
    assert!(!root.path().join("next").exists());
    assert_eq!(
        call("POST", "tftp/reconcile", Value::Null).await.1["code"],
        "tftp_restart_required"
    );
    let mut other = runtime["editable"].clone();
    other["network"]["interface"] = json!("lo");
    other["expected_revision"] = pending["revision"].clone();
    let (status, saved) = call("PUT", "server-config", other).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (_, latest) = call("GET", "tftp", Value::Null).await;
    assert_eq!(latest["tftp"], desired);
    assert_eq!(latest["revision"], saved["revision"]);
    assert_eq!(
        save(active.clone(), pending["revision"].clone()).await.0,
        StatusCode::CONFLICT
    );
    let (_, restored) = save(active, latest["revision"].clone()).await;
    assert_eq!(restored["restart_required"], false);
    assert_eq!(restored["tftp"], restored["active_tftp"]);
    Ok(())
}
