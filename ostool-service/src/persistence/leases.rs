//! Durable session history. Only scheduler leases control access to hardware.
use super::{
    Database,
    query::{Statement, Transaction},
    sql::leases,
};
use crate::{BoardConfig, session::Session};
use chrono::{DateTime, Utc};
use ostool_core::scheduler::Completion;
use serde::{Deserialize, Serialize};
use sqlx::QueryBuilder;
use std::sync::Arc;
use uuid::Uuid;

#[async_trait::async_trait]
pub trait LeaseLifecycle: Send + Sync {
    async fn finalize(
        &self,
        tx: &mut Transaction,
        id: &str,
        ended: DateTime<Utc>,
    ) -> anyhow::Result<()>;
    async fn recover(&self, tx: &mut Transaction, ended: DateTime<Utc>) -> anyhow::Result<()>;
}

#[derive(Clone)]
pub struct LeaseStore {
    database: Database,
    lifecycle: Option<Arc<dyn LeaseLifecycle>>,
}

/// Called with the hardware reserved and before publishing a session.
#[async_trait::async_trait]
pub trait Admission: Send + Sync {
    fn eligible(&self, board_id: &str) -> bool;
    async fn attach(&self, tx: &mut Transaction, session: &Session) -> anyhow::Result<Decision>;
}

pub enum Decision {
    Granted(Option<DateTime<Utc>>),
    Denied,
}

impl LeaseStore {
    pub fn new(database: Database, lifecycle: Option<Arc<dyn LeaseLifecycle>>) -> Self {
        Self {
            database,
            lifecycle,
        }
    }

    pub(crate) fn reconcile_concurrency(&self) -> usize {
        let connections = self.database.stats().0 as usize;
        if connections <= 1 {
            1
        } else {
            (connections - 1).min(4)
        }
    }

    pub async fn start_lease(&self, session: &Session, board: &BoardConfig) -> anyhow::Result<()> {
        self.admit(session, board, None).await?;
        Ok(())
    }

    pub(crate) async fn admit(
        &self,
        session: &Session,
        board: &BoardConfig,
        policy: Option<&dyn Admission>,
    ) -> anyhow::Result<Decision> {
        let mut tx = self.database.begin().await?;
        tx.query(leases::INSERT)
            .bind(&session.id)
            .bind(&session.board_id)
            .bind(&board.board_type)
            .bind(&session.client_name)
            .bind(session.created_at)
            .bind(session.last_heartbeat_at)
            .bind(session.expires_at)
            .execute()
            .await?;
        let decision = match policy {
            Some(policy) => policy.attach(&mut tx, session).await?,
            None => Decision::Granted(None),
        };
        match decision {
            Decision::Granted(_) => tx.commit().await?,
            Decision::Denied => tx.rollback().await?,
        }
        Ok(decision)
    }

    pub async fn touch_lease(&self, session: &Session) -> anyhow::Result<()> {
        self.touch_leases(std::slice::from_ref(session)).await?;
        Ok(())
    }

    /// Checkpoint serial activity away from the data plane. Unchanged
    /// heartbeats do not write rows.
    pub async fn touch_leases(&self, sessions: &[Session]) -> anyhow::Result<u64> {
        if sessions.is_empty() {
            return Ok(0);
        }
        match &self.database {
            Database::Sqlite(pool) => {
                let mut tx = pool.begin().await?;
                let mut changed = 0;
                for session in sessions {
                    changed += sqlx::query(
                        "UPDATE session_history SET last_heartbeat_at=$2,expires_at=$3
                         WHERE session_id=$1 AND ended_at IS NULL
                           AND (last_heartbeat_at<$2 OR (last_heartbeat_at=$2 AND expires_at<>$3))",
                    )
                    .bind(&session.id)
                    .bind(session.last_heartbeat_at)
                    .bind(session.expires_at)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
                }
                tx.commit().await?;
                Ok(changed)
            }
            #[cfg(feature = "postgres")]
            Database::Postgres(pool) => {
                let ids = sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>();
                let heartbeats = sessions
                    .iter()
                    .map(|s| s.last_heartbeat_at)
                    .collect::<Vec<_>>();
                let deadlines = sessions.iter().map(|s| s.expires_at).collect::<Vec<_>>();
                let changed = sqlx::query(
                    "UPDATE session_history h SET last_heartbeat_at=v.heartbeat,expires_at=v.deadline
                     FROM unnest($1::text[],$2::timestamptz[],$3::timestamptz[]) AS v(id,heartbeat,deadline)
                     WHERE h.session_id=v.id AND h.ended_at IS NULL
                       AND (h.last_heartbeat_at<v.heartbeat OR
                            (h.last_heartbeat_at=v.heartbeat AND h.expires_at<>v.deadline))",
                )
                .bind(ids)
                .bind(heartbeats)
                .bind(deadlines)
                .execute(pool)
                .await?;
                Ok(changed.rows_affected())
            }
        }
    }

    pub async fn lease_release_failed(
        &self,
        id: &str,
        reason: &str,
        error: &str,
    ) -> anyhow::Result<()> {
        self.database
            .query(leases::RELEASE_FAILED)
            .bind(id)
            .bind(reason)
            .bind(Utc::now())
            .bind(error)
            .execute()
            .await?;
        Ok(())
    }

    pub async fn finish_lease(&self, id: &str, reason: &str) -> anyhow::Result<()> {
        self.finish(id, reason, Utc::now(), None).await
    }
    pub(crate) async fn reconcile(&self, record: &Completion) -> anyhow::Result<()> {
        self.finish(
            &record.session_id,
            &record.reason,
            record.ended_at,
            Some(record),
        )
        .await
    }
    async fn finish(
        &self,
        id: &str,
        reason: &str,
        ended: DateTime<Utc>,
        record: Option<&Completion>,
    ) -> anyhow::Result<()> {
        let mut tx = self.database.begin().await?;
        tx.lock_session(id).await?;
        if let Some(record) = record {
            tx.query(Statement::common("UPDATE session_history SET last_heartbeat_at=$2,expires_at=$3 WHERE session_id=$1 AND ended_at IS NULL AND last_heartbeat_at<=$2"))
                .bind(id).bind(record.heartbeat).bind(record.expires_at).execute().await?;
            if let Some(message) = &record.failure {
                tx.query(leases::RELEASE_FAILED)
                    .bind(id)
                    .bind(reason)
                    .bind(ended)
                    .bind(message)
                    .execute()
                    .await?;
            }
        }
        tx.query(leases::FINISH)
            .bind(id)
            .bind(reason)
            .bind(ended)
            .execute()
            .await?;
        tx.query(super::sql::files::DELETE_FILES)
            .bind(id)
            .execute()
            .await?;
        if let Some(hooks) = &self.lifecycle {
            hooks.finalize(&mut tx, id, ended).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn recover_interrupted_leases(&self, pending: &[String]) -> anyhow::Result<()> {
        let mut tx = self.database.begin().await?;
        let ended = Utc::now();
        tx.query(leases::INTERRUPT)
            .bind(ended)
            .bind_strings(pending)
            .execute()
            .await?;
        if let Some(hooks) = &self.lifecycle {
            hooks.recover(&mut tx, ended).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[derive(schemars::JsonSchema, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct LeaseRecord {
    pub session_id: String,
    pub board_id: String,
    pub board_type: String,
    pub user_id: Option<Uuid>,
    pub username: Option<String>,
    pub rental_id: Option<Uuid>,
    pub client_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_heartbeat_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub stop_requested_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub stop_reason: Option<String>,
    pub end_reason: Option<String>,
    pub release_failures: i32,
    #[serde(serialize_with = "serialize_release_error")]
    pub last_release_error: Option<String>,
}
pub(crate) const RELEASE_ERROR: &str = "设备释放失败，请检查服务器日志";

fn serialize_release_error<S: serde::Serializer>(
    value: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.as_ref().map(|_| RELEASE_ERROR).serialize(serializer)
}

#[derive(schemars::JsonSchema, Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LeaseFilters {
    pub q: Option<String>,
    pub board: Option<String>,
    pub state: Option<String>,
    pub reason: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

impl LeaseFilters {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.page.is_none_or(|p| p >= 1), "页码必须大于零");
        anyhow::ensure!(
            self.page_size.is_none_or(|s| (1..=100).contains(&s)),
            "每页数量须为 1–100"
        );
        anyhow::ensure!(
            self.from.zip(self.to).is_none_or(|(a, b)| a < b),
            "起始时间必须早于截止时间"
        );
        anyhow::ensure!(
            [&self.q, &self.board, &self.reason]
                .iter()
                .all(|v| v.as_ref().is_none_or(|s| s.len() <= 256)),
            "筛选条件过长"
        );
        anyhow::ensure!(
            self.state
                .as_deref()
                .is_none_or(|s| matches!(s, "" | "active" | "releasing" | "ended")),
            "未知租约状态"
        );
        Ok(())
    }

    fn sql<'a, DB: sqlx::Database>(&'a self, select: &str, postgres: bool) -> QueryBuilder<'a, DB>
    where
        &'a String: sqlx::Encode<'a, DB> + sqlx::Type<DB>,
        DateTime<Utc>: sqlx::Encode<'a, DB> + sqlx::Type<DB>,
    {
        let mut query = QueryBuilder::new(format!("{select} FROM session_history WHERE true"));
        if let Some(q) = self.q.as_ref().filter(|q| !q.is_empty()) {
            let predicate = if postgres {
                " AND strpos(lower(concat_ws(' ',session_id,board_id,board_type,username,client_name)),lower("
            } else {
                " AND instr(lower(concat_ws(' ',session_id,board_id,board_type,username,client_name)),lower("
            };
            query.push(predicate).push_bind(q).push("))>0");
        }
        if let Some(board) = self.board.as_ref().filter(|s| !s.is_empty()) {
            query.push(" AND board_id=").push_bind(board);
        }
        match self.state.as_deref() {
            Some("active") => {
                query.push(" AND ended_at IS NULL AND stop_requested_at IS NULL");
            }
            Some("releasing") => {
                query.push(" AND ended_at IS NULL AND stop_requested_at IS NOT NULL");
            }
            Some("ended") => {
                query.push(" AND ended_at IS NOT NULL");
            }
            _ => {}
        }
        if let Some(reason) = self.reason.as_ref().filter(|s| !s.is_empty()) {
            query.push(" AND end_reason=").push_bind(reason);
        }
        if let Some(from) = self.from {
            query.push(" AND created_at>=").push_bind(from);
        }
        if let Some(to) = self.to {
            query.push(" AND created_at<").push_bind(to);
        }
        query
    }
}

#[derive(schemars::JsonSchema, Debug, Serialize)]
pub struct LeasePage {
    pub active: bool,
    pub query: LeaseFilters,
    pub items: Vec<LeaseRecord>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

pub enum LeaseDeletion {
    Deleted,
    NotFound,
    Active,
}

impl LeaseStore {
    /// Lock the record so a concurrent lifecycle update cannot race deletion.
    pub async fn delete_ended_lease(&self, id: &str) -> anyhow::Result<LeaseDeletion> {
        let mut tx = self.database.begin().await?;
        let ended: Option<Option<DateTime<Utc>>> = tx
            .query(Statement::dialect(
                "SELECT ended_at FROM session_history WHERE session_id=$1 FOR UPDATE",
                "SELECT ended_at FROM session_history WHERE session_id=$1",
            ))
            .bind(id)
            .scalar_optional()
            .await?;
        let result = match ended {
            None => LeaseDeletion::NotFound,
            Some(None) => LeaseDeletion::Active,
            Some(Some(_)) => {
                tx.query(Statement::common(
                    "DELETE FROM session_history WHERE session_id=$1",
                ))
                .bind(id)
                .execute()
                .await?;
                LeaseDeletion::Deleted
            }
        };
        tx.commit().await?;
        Ok(result)
    }

    pub async fn lease_page(&self, filters: &LeaseFilters) -> anyhow::Result<LeasePage> {
        filters.validate()?;
        let postgres = !matches!(self.database, Database::Sqlite(_));
        with_pool!(self.database, pool, {
            let mut tx = pool.begin().await?;
            if postgres {
                sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("SET LOCAL statement_timeout='5s'")
                    .execute(&mut *tx)
                    .await?;
            }
            let total: i64 = filters
                .sql("SELECT count(*)", postgres)
                .build_query_scalar()
                .fetch_one(&mut *tx)
                .await?;
            let page_size = filters.page_size.unwrap_or(20);
            let page = filters
                .page
                .unwrap_or(1)
                .min(((total + page_size - 1) / page_size).max(1));
            let items = filters
                .sql("SELECT *", postgres)
                .push(" ORDER BY created_at DESC,session_id DESC LIMIT ")
                .push_bind(page_size)
                .push(" OFFSET ")
                .push_bind((page - 1) * page_size)
                .build_query_as()
                .fetch_all(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(LeasePage {
                active: true,
                query: filters.clone(),
                items,
                total,
                page,
                page_size,
            })
        })
    }
}
