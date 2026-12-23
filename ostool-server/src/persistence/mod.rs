//! Lab storage configuration and repositories.
use std::{path::Path, time::Duration};

use anyhow::{Context, bail};
use ostool_service::persistence::Database as Backend;
use sqlx::postgres::PgPoolOptions;

use crate::config::DatabaseConfig;

pub mod accounts;
mod admission;
mod audit;
pub(crate) mod auto_approval;
mod devices;
pub(crate) mod mail;
mod mfa;
mod pages;
pub(crate) mod rentals;
mod risk;
pub(crate) mod roles;
pub(crate) mod sessions;
pub(crate) mod site;
pub(crate) mod sql;

pub(crate) use admission::{LabLeases, SessionAccess};
pub use boards::BoardStore;
pub use dtbs::{DtbFile, DtbStore};
pub use ostool_service::persistence::{boards, documents, dtbs, files, leases};

#[derive(Clone, Debug)]
pub struct Database(pub(crate) Backend);
impl std::ops::Deref for Database {
    type Target = Backend;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<Database> for Backend {
    fn from(database: Database) -> Self {
        database.0
    }
}

impl Database {
    pub(crate) async fn check_health(&self) -> Result<(), sqlx::Error> {
        self.query(sql::audit::HEALTH).execute().await?;
        Ok(())
    }
    pub fn backend_name(&self) -> &'static str {
        match self.0 {
            Backend::Sqlite(_) => "SQLite",
            Backend::Postgres(_) => "PostgreSQL",
        }
    }

    pub async fn open(config: &DatabaseConfig, root: &Path) -> anyhow::Result<Self> {
        if config.url.is_some() {
            return Self::connect(config).await;
        }
        config.validate()?;
        tokio::fs::create_dir_all(root).await?;
        Self::sqlite(
            sqlx::sqlite::SqliteConnectOptions::new().filename(root.join("ostool.sqlite3")),
            config,
        )
        .await
    }

    pub async fn sqlite(
        options: sqlx::sqlite::SqliteConnectOptions,
        config: &DatabaseConfig,
    ) -> anyhow::Result<Self> {
        let mut migrations = ostool_service::persistence::sqlite_migrations();
        migrations
            .migrations
            .to_mut()
            .extend(sqlx::migrate!("./sqlite").iter().cloned());
        let backend = Backend::open_sqlite(
            options,
            config.max_connections,
            config.migrate.then_some(&migrations),
        )
        .await?;
        Ok(Self(backend))
    }

    pub async fn connect(config: &DatabaseConfig) -> anyhow::Result<Self> {
        config.validate()?;
        if let Some(url) = config.url.as_deref().filter(|s| s.starts_with("sqlite:")) {
            let options = url.parse::<sqlx::sqlite::SqliteConnectOptions>()?;
            return Self::sqlite(options, config).await;
        }
        let Some(url) = config.url.as_deref().filter(|url| !url.trim().is_empty()) else {
            bail!("database URL is required (OSTOOL_DATABASE_URL)");
        };
        if let Some(schema) = &config.schema
            && (schema.is_empty()
                || schema.len() > 63
                || !schema
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            bail!("database schema must contain 1..63 ASCII letters, digits or underscores");
        }
        let schema = config.schema.clone();
        let migrate = config.migrate;
        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections)
            .acquire_timeout(Duration::from_secs(10))
            .after_connect(move |connection, _| {
                let schema = schema.clone();
                Box::pin(async move {
                    if let Some(schema) = schema {
                        if migrate {
                            sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
                                .execute(&mut *connection)
                                .await?;
                        }
                        sqlx::query("SELECT set_config('search_path',$1,false)")
                            .bind(format!("\"{schema}\",public"))
                            .execute(connection)
                            .await?;
                    }
                    Ok(())
                })
            })
            .connect(url)
            .await
            .context("failed to connect to PostgreSQL")?;
        if config.migrate {
            sqlx::migrate!("./migrations")
                .run(&pool)
                .await
                .context("failed to run PostgreSQL migrations")?;
        }
        Ok(Self(Backend::Postgres(pool)))
    }
}

impl Database {
    pub async fn audit_import(
        tx: &mut ostool_service::persistence::query::Transaction,
        counts: &ostool_service::persistence::import::Counts,
    ) -> anyhow::Result<()> {
        tx.query(ostool_service::persistence::query::Statement::common(
            "INSERT INTO audit_events(id,request_id,finished_at,actor_name,actor_kind,source,
             action,summary,resource,result,details)
             VALUES($1,$1,$2,'迁移工具','system','cli','board.import','导入开发板及关联 DTB','boards','success',$3)"
        )).bind(uuid::Uuid::new_v4()).bind(chrono::Utc::now()).bind(serde_json::json!({
            "boards":counts.boards,"dtbs":counts.dtbs
        })).execute().await?;
        Ok(())
    }
}
