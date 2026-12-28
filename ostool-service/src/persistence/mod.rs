//! Shared inventory repositories. Domain operations dispatch to a concrete
//! SQLx driver so transactions and row types remain checked per backend.
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::{path::Path, time::Duration};

#[derive(Clone, Debug)]
pub enum Database {
    Sqlite(SqlitePool),
    #[cfg(feature = "postgres")]
    Postgres(sqlx::PgPool),
}

macro_rules! with_pool {
    ($db:expr, $pool:ident, $body:expr) => {
        match &$db {
            Database::Sqlite($pool) => $body,
            #[cfg(feature = "postgres")]
            Database::Postgres($pool) => $body,
        }
    };
}

pub fn sqlite_migrations() -> sqlx::migrate::Migrator {
    sqlx::migrate!("./src/persistence/sqlite")
}

impl Database {
    pub async fn close(&self) {
        with_pool!(self, pool, pool.close().await)
    }

    pub fn stats(&self) -> (u32, usize) {
        with_pool!(self, pool, (pool.size(), pool.num_idle()))
    }

    pub async fn sqlite(path: &Path) -> anyhow::Result<Self> {
        let memory = path == Path::new(":memory:");
        let options = SqliteConnectOptions::new().in_memory(memory).filename(path);
        Self::open_sqlite(options, 4, Some(&sqlite_migrations())).await
    }

    pub async fn open_sqlite(
        options: SqliteConnectOptions,
        max: u32,
        migrations: Option<&sqlx::migrate::Migrator>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(max > 0, "database.max_connections must be greater than 0");
        let memory = options.get_filename() == Path::new(":memory:")
            || options
                .get_filename()
                .to_string_lossy()
                .starts_with("file:sqlx-in-memory-");
        let options = options
            .create_if_missing(migrations.is_some())
            .pragma("recursive_triggers", "OFF")
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(if memory { 1 } else { max })
            .connect_with(options)
            .await?;
        if let Some(migrations) = migrations {
            migrations.run(&pool).await?;
        }
        Ok(Self::Sqlite(pool))
    }
}

pub mod boards;
pub mod documents;
pub mod dtbs;
pub mod files;
#[cfg(feature = "postgres")]
pub mod import;
pub mod leases;
pub mod query;
mod settings;
pub use settings::SettingsRevisionError;
pub(crate) mod sql;
