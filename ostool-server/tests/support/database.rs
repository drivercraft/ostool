//! Disposable database fixtures. Only PostgreSQL-specific assertions use the pool.
#![allow(dead_code)]
use ostool_server::{AppState, ServerConfig, persistence::Database, tftp::service::TftpManager};
use ostool_service::persistence::query::Statement;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// Default tests require only a temporary directory. The existing --ignored CI
// invocation exercises exactly the same contracts on disposable PostgreSQL.
#[allow(unused_macros)]
macro_rules! contracts {
    ($($(#[$attr:meta])* $name:ident),+ $(,)?) => {
        mod sqlite {
            $(
                $(#[$attr])*
                #[tokio::test]
                async fn $name() -> anyhow::Result<()> {
                    super::$name(true).await
                }
            )+
        }
        mod postgres {
            $(
                $(#[$attr])*
                #[tokio::test]
                #[ignore = "requires disposable PostgreSQL"]
                async fn $name() -> anyhow::Result<()> {
                    super::$name(false).await
                }
            )+
        }
    };
}
#[allow(unused_imports)]
pub(crate) use contracts;

/// Fail one kind of write in an isolated test database. All SQL fragments are test constants.
pub async fn reject_write(
    db: &Database,
    operation: &'static str,
    table: &'static str,
    condition: &'static str,
) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    tx.postgres_only(
        "CREATE FUNCTION fail_write() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'injected write failure'; END $$",
    )
    .await?;
    let trigger = format!(
        "CREATE TRIGGER fail_write BEFORE {operation} ON {table} FOR EACH ROW WHEN ({condition})"
    );
    tx.query(Statement::dialect(
        &format!("{trigger} EXECUTE FUNCTION fail_write()"),
        &format!("{trigger} BEGIN SELECT RAISE(ABORT, 'injected write failure'); END"),
    ))
    .execute()
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn restore_writes(db: &Database, table: &'static str) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    tx.query(Statement::dialect(
        &format!("DROP TRIGGER fail_write ON {table}"),
        "DROP TRIGGER fail_write",
    ))
    .execute()
    .await?;
    tx.postgres_only("DROP FUNCTION fail_write()").await?;
    tx.commit().await?;
    Ok(())
}

pub async fn rent_board(db: &Database, board: &str, user: uuid::Uuid) -> anyhow::Result<()> {
    let now = chrono::Utc::now();
    db.query(Statement::common(
        "INSERT INTO board_rentals(board_id,user_id,starts_at,ends_at) VALUES($1,$2,$3,$4)",
    ))
    .bind(board)
    .bind(user)
    .bind(now - chrono::Duration::minutes(1))
    .bind(now + chrono::Duration::hours(1))
    .execute()
    .await?;
    Ok(())
}

pub async fn expire_device_grants(db: &Database) -> anyhow::Result<()> {
    db.query(Statement::common(
        "UPDATE device_file_grants SET expires_at=$1",
    ))
    .bind(chrono::Utc::now() - chrono::Duration::seconds(1))
    .execute()
    .await?;
    Ok(())
}

pub async fn prepare_backend(
    sqlite: bool,
    config_path: &Path,
    config: &mut ServerConfig,
) -> anyhow::Result<Database> {
    if config.auth.public_base_url.is_none() {
        config.auth.public_base_url = Some("http://127.0.0.1:2999".into());
    }
    if config.network.interface.is_empty() {
        config.network.interface = "lo".into();
    }
    if !sqlite && config.database.url.is_none() {
        config.database.url = Some(std::env::var("OSTOOL_TEST_DATABASE_URL").map_err(|_| {
            anyhow::anyhow!("tests require disposable PostgreSQL: set OSTOOL_TEST_DATABASE_URL")
        })?);
        let identity = format!("{}:{}", config_path.display(), config.data_dir.display());
        let digest = format!("{:x}", Sha256::digest(identity.as_bytes()));
        config.database.schema = Some(format!("ostool_test_{}", &digest[..32]));
        config.database.max_connections = 4;
    }
    Database::open(&config.database, &config.data_dir).await
}
pub async fn database(path: &Path) -> anyhow::Result<Database> {
    let mut config = ServerConfig {
        runtime: ostool_service::RuntimeConfig {
            data_dir: path.to_path_buf(),

            ..Default::default()
        },
        ..Default::default()
    };
    prepare_backend(true, path, &mut config).await
}
pub async fn build_test_app_state(
    path: PathBuf,
    mut config: ServerConfig,
    manager: Arc<dyn TftpManager>,
) -> anyhow::Result<AppState> {
    prepare_backend(true, &path, &mut config).await?;
    ostool_server::build_app_state(path, config, |_| manager).await
}

/// Handler unit tests use a real administrator credential. Authentication-boundary
/// tests deliberately build the unwrapped production router instead.
pub async fn authenticated_router(state: &AppState) -> anyhow::Result<axum::Router> {
    let user = match state.database.find_user("handler-admin@test.local").await? {
        Some(user) => user,
        None => {
            state
                .database
                .create_user(
                    "handler_admin",
                    "handler-admin@test.local",
                    "handler-test-password-123",
                    None,
                    true,
                )
                .await?
        }
    };
    let grant = state
        .database
        .issue_grant(
            user,
            "admin-web",
            "board:operate",
            &state.config.read().await.auth,
        )
        .await?;
    let value = axum::http::HeaderValue::from_str(&format!("Bearer {}", grant.access_token))?;
    Ok(
        ostool_server::build_router(state.clone()).layer(axum::middleware::from_fn(
            move |mut request: axum::extract::Request, next: axum::middleware::Next| {
                let value = value.clone();
                async move {
                    if !request
                        .headers()
                        .contains_key(axum::http::header::AUTHORIZATION)
                    {
                        request
                            .headers_mut()
                            .insert(axum::http::header::AUTHORIZATION, value);
                    }
                    next.run(request).await
                }
            },
        )),
    )
}

/// Provision production TLS/credential validation around a local protocol emulator.
/// The plaintext hop exists only inside the disposable fixture on loopback.
pub async fn provision_tls_proxy(
    state: &AppState,
    board_id: &str,
    target: std::net::SocketAddr,
) -> anyhow::Result<tokio::process::Child> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tower::ServiceExt;
    anyhow::ensure!(target.ip().is_loopback(), "test proxy requires loopback");
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/device-tls");
    let token = ostool_server::security::crypto::random_token();
    let mut child = tokio::process::Command::new("node")
        .arg(fixture.join("proxy.mjs"))
        .arg(fixture.join("cert.pem"))
        .arg(fixture.join("key.pem"))
        .arg(&token)
        .arg(format!("http://{target}"))
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line),
    )
    .await??;
    let port: u16 = line.trim().parse()?;
    if state
        .config
        .read()
        .await
        .security
        .mfa_encryption_key
        .is_none()
    {
        state.config.write().await.security.mfa_encryption_key =
            Some("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=".into());
    }
    let board = state
        .boards
        .read()
        .await
        .get(board_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("test board not found"))?;
    state.board_store.write_board(&board).await?;
    let incarnation = state
        .board_store
        .version(board_id)
        .await?
        .unwrap()
        .incarnation;
    let ca = tokio::fs::read_to_string(fixture.join("ca.pem")).await?;
    let app = authenticated_router(state).await?;
    let request=axum::http::Request::builder().method("PUT").uri(format!("/api/v1/admin/boards/{board_id}/device-connection")).header("content-type","application/json").body(axum::body::Body::from(serde_json::json!({"expected_incarnation":incarnation,"endpoint":format!("https://127.0.0.1:{port}"),"token":token,"ca_pem":ca}).to_string()))?;
    let response = app.oneshot(request).await?;
    anyhow::ensure!(
        response.status() == axum::http::StatusCode::OK,
        "could not provision test device authentication"
    );
    Ok(child)
}

pub trait PostgresFixture {
    fn pool(&self) -> &sqlx::PgPool;
}
impl PostgresFixture for Database {
    fn pool(&self) -> &sqlx::PgPool {
        let ostool_service::persistence::Database::Postgres(pool) = &**self else {
            panic!("expected a disposable PostgreSQL fixture")
        };
        pool
    }
}
