//! Run the actual importer in a temporary directory with an isolated database.
#[path = "support/database.rs"]
mod test_database;
use ostool_server::{ServerConfig, persistence::Database};
use ostool_service::persistence::query::Statement;

async fn seed_database(
    root: &std::path::Path,
    sqlite: bool,
) -> anyhow::Result<(ServerConfig, Database)> {
    let path = root.join("seed.env");
    let mut config = ServerConfig::default_for_path(&path);
    config.data_dir = root.to_path_buf();
    let db = test_database::prepare_backend(sqlite, &path, &mut config).await?;
    Ok((config, db))
}

fn importer(config: &ServerConfig) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ostool-server-seed-demo"));
    cmd.current_dir(&config.data_dir)
        .env("OSTOOL_EDITION", "public")
        .env("OSTOOL_PUBLIC_BASE_URL", "https://boards.example.test")
        .env("OSTOOL_DATA_DIR", &config.data_dir)
        .env_remove("OSTOOL_DATABASE_URL")
        .env_remove("OSTOOL_DATABASE_SCHEMA");
    if let Some(url) = &config.database.url {
        cmd.env("OSTOOL_DATABASE_URL", url);
    }
    if let Some(schema) = &config.database.schema {
        cmd.env("OSTOOL_DATABASE_SCHEMA", schema);
    }
    cmd
}

test_database::contracts! {
    public_import_creates_configured_admin_and_preserves_changed_passwords,
    simulated_import_upgrades_only_untouched_drafts_and_keeps_real_connections,
}

async fn public_import_creates_configured_admin_and_preserves_changed_passwords(
    sqlite: bool,
) -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (config, db) = seed_database(root.path(), sqlite).await?;
    for password in [
        "initial-admin-password-123",
        "different-bootstrap-password-123",
    ] {
        let result = importer(&config)
            .env("OSTOOL_ADMIN_USERNAME", "lab_admin")
            .env("OSTOOL_ADMIN_EMAIL", "admin@example.test")
            .env("OSTOOL_ADMIN_PASSWORD", password)
            .output()
            .await?;
        anyhow::ensure!(
            result.status.success(),
            "import failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let user = db
            .authenticate_password("admin@example.test", "initial-admin-password-123")
            .await?
            .expect("configured administrator can log in");
        assert!(user.is_admin);
        assert_eq!(user.username, "lab_admin");
        assert!(
            db.authenticate_password("lab_admin", "initial-admin-password-123")
                .await?
                .is_some()
        );
        let count: i64 = db
            .query(Statement::common(
                "SELECT count(*) FROM users WHERE email='admin@example.test'",
            ))
            .scalar_one()
            .await?;
        assert_eq!(count, 1);
    }
    assert!(
        db.authenticate_password("lab_admin", "different-bootstrap-password-123")
            .await?
            .is_none()
    );
    Ok(())
}

async fn simulated_import_upgrades_only_untouched_drafts_and_keeps_real_connections(
    sqlite: bool,
) -> anyhow::Result<()> {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;
    let root = tempfile::tempdir()?;
    let (mut config, db) = seed_database(root.path(), sqlite).await?;
    let import = |simulate| {
        let mut command = importer(&config);
        command.env("OSTOOL_LOADER_NETWORK_ENABLED", "false");
        if simulate {
            command.arg("--simulate-devices");
        }
        command
    };
    let first = import(false).output().await?;
    anyhow::ensure!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let boards = ostool_server::persistence::BoardStore::new(db.clone());
    let mut draft = boards.load_all().await?.remove("rk3588-a-01").unwrap();
    draft.notes = Some("user modification".into());
    boards.write_board(&draft).await?;
    let id = "raspberry-pi-4-a-01";
    let version = boards.version(id).await?.unwrap();
    db.save_device_connection(
        id,
        &version.incarnation,
        "http://127.0.0.1:31999",
        &None,
        None,
        None,
    )
    .await
    .map_err(|err| anyhow::anyhow!("{}", err.message))?;
    for _ in 0..2 {
        let result = import(true).output().await?;
        anyhow::ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let inventory = boards.load_all().await?;
        // Four maintenance boards and two edited drafts remain disabled.
        assert_eq!(inventory.values().filter(|b| !b.disabled).count(), 42);
        assert_eq!(inventory["rk3588-a-01"].notes, draft.notes);
        let endpoint: String = db
            .query(Statement::common(
                "SELECT endpoint FROM device_connections WHERE board_id='raspberry-pi-4-a-01'",
            ))
            .scalar_one()
            .await?;
        assert_eq!(endpoint, "http://127.0.0.1:31999");
        let endpoint: String = db
            .query(Statement::common(
                "SELECT endpoint FROM device_connections WHERE board_id='visionfive2-b-01'",
            ))
            .scalar_one()
            .await?;
        assert_eq!(endpoint, "http://127.0.0.1:31002");
        let permissions = db
            .query(Statement::common(
                "SELECT permissions FROM roles WHERE id='kernel-engineer'",
            ))
            .fetch_one()
            .await?
            .strings("permissions")?;
        assert!(permissions.iter().any(|p| p == "board.instant"));
    }
    // Simulated inventory must pass the real public enable checks, not a demo bypass.
    config.edition = ostool_server::config::Edition::Public;
    config.security.mfa_encryption_key =
        Some("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=".into());
    config.tftp = ostool_server::TftpConfig::Builtin(
        ostool_server::BuiltinTftpConfig::default_with_root(root.path().join("cache")),
    );
    let state = ostool_server::build_app_state(
        root.path().join("seed.env"),
        config.clone(),
        ostool_server::tftp::service::build_tftp_manager,
    )
    .await?;
    let app = test_database::authenticated_router(&state).await?;
    for disabled in [true, false] {
        let version = state
            .board_store
            .version("visionfive2-b-01")
            .await?
            .expect("seed board version");
        let revision = version.revision;
        let incarnation = version.incarnation;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/api/v1/admin/boards/visionfive2-b-01")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"disabled":disabled,"expected_revision":revision,"expected_incarnation":incarnation})
                            .to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
    }
    Ok(())
}
