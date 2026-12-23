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
        let manager = build_tftp_manager(&config.tftp);
        build_app_state(dir.path().join("unused.env"), config, manager)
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
#[tokio::test]
#[ignore = "requires OSTOOL_TEST_DATABASE_URL and disposable PostgreSQL"]
async fn postgres_survives_restart_and_edition_switch_without_file_storage() {
    restart(false).await;
}
#[tokio::test]
async fn sqlite_survives_restart_and_edition_switch() {
    restart(true).await;
}
async fn restart(sqlite: bool) {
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
    } else {
        test_database::prepare_postgres(&path, &mut config)
            .await
            .unwrap();
    }
    // Leftover old data is never discovered or imported by the running service.
    let old_boards = config.data_dir.join("boards");
    std::fs::create_dir_all(&old_boards).unwrap();
    std::fs::write(
        old_boards.join("ignored.toml"),
        toml::to_string(&board()).unwrap(),
    )
    .unwrap();
    let state = build_app_state(
        path.clone(),
        config.clone(),
        build_tftp_manager(&config.tftp),
    )
    .await
    .unwrap();
    assert!(state.boards.read().await.is_empty());
    state.board_store.write_board(&board()).await.unwrap();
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
        .update_runtime_settings(config.network.clone(), limits, None, false)
        .await
        .unwrap();
    assert!(!path.exists());
    std::fs::remove_dir_all(&config.data_dir).unwrap();
    config.edition = Edition::Public;
    config.auth.public_base_url = Some("http://127.0.0.1:2999".into());
    config.auth.bootstrap_admin_email = Some("storage-admin@test.local".into());
    config.auth.bootstrap_admin_password = Some("storage-password-123".into());
    let public = build_app_state(
        path.clone(),
        config.clone(),
        build_tftp_manager(&config.tftp),
    )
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
    public.board_store.delete_board("board-one").await.unwrap();
    public.dtb_store.delete("board.dtb").await.unwrap();
    public
        .ota
        .cancel("board-one", &job.update_id)
        .await
        .unwrap();
    public.ota.delete_image(&ota_image.sha256).await.unwrap();
    config.edition = Edition::Local;
    let local = build_app_state(path, config.clone(), build_tftp_manager(&config.tftp))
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
}
