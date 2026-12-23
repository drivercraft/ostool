//! Durable security budgets. UTC milliseconds keep the two backends identical.
use super::Database;
use crate::security::rate_limit::{CAPACITY, Window, WindowResult};
use ostool_service::persistence::query::Statement;
use sqlx::Error;

impl Database {
    pub(crate) async fn take_risk_window(
        &self,
        scope: &str,
        hash: &str,
        max: i32,
        seconds: i64,
    ) -> Result<WindowResult, Error> {
        let mut tx = self.begin().await?;
        // BEGIN IMMEDIATE already serializes SQLite writers. Serialize capacity
        // checks with inserts and clears in the current PostgreSQL schema.
        tx.postgres_only("LOCK TABLE risk_windows IN SHARE ROW EXCLUSIVE MODE")
            .await?;
        let now = chrono::Utc::now().timestamp_millis();
        let expires = now + seconds * 1000;
        let current: Option<(i32, i64)> = tx
            .query(Statement::common(
                "SELECT count,expires_at FROM risk_windows WHERE scope=$1 AND identity_hash=$2",
            ))
            .bind(scope)
            .bind(hash)
            .typed_optional()
            .await?;
        let mut window = if let Some((count, expires)) = current {
            Window { count, expires }
        } else {
            tx.query(Statement::common(
                "DELETE FROM risk_windows WHERE expires_at <= $1",
            ))
            .bind(now)
            .execute()
            .await?;
            let keys: i64 = tx
                .query(Statement::common("SELECT count(*) FROM risk_windows"))
                .scalar_one()
                .await?;
            if keys >= CAPACITY as i64 {
                tx.commit().await?;
                return Ok(WindowResult::Full);
            }
            Window { count: 0, expires }
        };
        if !window.advance(now, expires, max) {
            tx.commit().await?;
            return Ok(WindowResult::RetryAfterMillis(
                (window.expires - now) as u64,
            ));
        }
        tx.query(Statement::common(
            "INSERT INTO risk_windows(scope,identity_hash,count,expires_at) VALUES($1,$2,$3,$4)
             ON CONFLICT(scope,identity_hash) DO UPDATE SET count=excluded.count,expires_at=excluded.expires_at"
        )).bind(scope).bind(hash).bind(window.count).bind(window.expires).execute().await?;
        tx.commit().await?;
        Ok(WindowResult::Allowed)
    }
    pub(crate) async fn clear_risk_window(&self, scope: &str, hash: &str) -> Result<(), Error> {
        self.query(Statement::common(
            "DELETE FROM risk_windows WHERE scope=$1 AND identity_hash=$2",
        ))
        .bind(scope)
        .bind(hash)
        .execute()
        .await?;
        Ok(())
    }
}
