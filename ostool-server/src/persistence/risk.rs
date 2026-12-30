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
        let mut current: Option<(i32, i64)> = tx
            .query(Statement::dialect(
                "SELECT count,expires_at FROM risk_windows WHERE scope=$1 AND identity_hash=$2 FOR UPDATE",
                "SELECT count,expires_at FROM risk_windows WHERE scope=$1 AND identity_hash=$2",
            ))
            .bind(scope)
            .bind(hash)
            .typed_optional()
            .await?;
        if current.is_none() {
            // Only new-key capacity checks need a shared PostgreSQL lock. Existing
            // keys are protected by their unique row lock above, avoiding a table
            // lock on every request.
            tx.postgres_only(
                "SELECT pg_advisory_xact_lock(hashtext('ostool:risk_windows:capacity'))",
            )
            .await?;
            current = tx
                .query(Statement::dialect(
                    "SELECT count,expires_at FROM risk_windows WHERE scope=$1 AND identity_hash=$2 FOR UPDATE",
                    "SELECT count,expires_at FROM risk_windows WHERE scope=$1 AND identity_hash=$2",
                ))
                .bind(scope)
                .bind(hash)
                .typed_optional()
                .await?;
        }
        if current.is_none() {
            // Pruning can itself wait on another transaction's row lock.
            tx.query(Statement::common(
                "DELETE FROM risk_windows WHERE expires_at <= $1",
            ))
            .bind(chrono::Utc::now().timestamp_millis())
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
        }
        let now = chrono::Utc::now().timestamp_millis();
        let expires = now + seconds * 1000;
        let (count, deadline) = current.unwrap_or((0, expires));
        let mut window = Window {
            count,
            expires: deadline,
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
        let mut tx = self.begin().await?;
        // Coordinate explicit clears with the new-key capacity check. Existing
        // key updates still use their row lock and never need this global lock.
        tx.postgres_only("SELECT pg_advisory_xact_lock(hashtext('ostool:risk_windows:capacity'))")
            .await?;
        tx.query(Statement::common(
            "DELETE FROM risk_windows WHERE scope=$1 AND identity_hash=$2",
        ))
        .bind(scope)
        .bind(hash)
        .execute()
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
