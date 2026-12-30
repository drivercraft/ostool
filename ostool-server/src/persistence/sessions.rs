use super::{Database, accounts::Credential, sql};
use crate::api::error::ApiError;
use serde_json::Value;
use uuid::Uuid;
async fn family(
    db: &mut ostool_service::persistence::query::Transaction,
    user: Uuid,
    id: Option<Uuid>,
) -> Result<Uuid, ApiError> {
    let id = id.ok_or_else(|| ApiError::forbidden("请使用浏览器会话管理登录设备"))?;
    db.query(sql::sessions::FAMILY)
        .bind(id)
        .bind(user)
        .scalar_optional()
        .await?
        .ok_or_else(|| ApiError::unauthorized("登录已失效"))
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct SecuritySession {
    id: Uuid,
    client: String,
    created_at: chrono::DateTime<chrono::Utc>,
    last_seen_at: chrono::DateTime<chrono::Utc>,
    expires_at: chrono::DateTime<chrono::Utc>,
    ip: Option<String>,
    user_agent: Option<String>,
    current: bool,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct SecuritySessions {
    sessions: Vec<SecuritySession>,
}
pub(crate) async fn active_sessions(
    database: &Database,
    user: Uuid,
    current_session: Option<Uuid>,
) -> Result<SecuritySessions, ApiError> {
    let mut tx = database.begin().await?;
    let current = family(&mut tx, user, current_session).await?;
    let rows = tx
        .query(sql::sessions::ACTIVE_FAMILIES)
        .bind(user)
        .fetch_all()
        .await?;
    tx.commit().await?;
    let sessions = rows
        .iter()
        .map(|row| {
            Ok(SecuritySession {
                id: row.try_get("id")?,
                client: row.try_get("client_id")?,
                created_at: row.try_get("created_at")?,
                last_seen_at: row.try_get("last_seen_at")?,
                expires_at: row.try_get("absolute_expires_at")?,
                ip: row.try_get("ip")?,
                user_agent: row.try_get("user_agent")?,
                current: row.try_get::<Uuid, _>("family_id")? == current,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?;
    Ok(SecuritySessions { sessions })
}
// Match the owner-first lock order used by grant issuance and rotation.
// Recheck the caller after acquiring the lock, within the same transaction.
async fn begin_revocation(
    database: &Database,
    credential: &Credential,
) -> Result<(ostool_service::persistence::query::Transaction, Uuid), ApiError> {
    let user = credential.user.id;
    let mut tx = database.begin().await?;
    tx.query(sql::sessions::LOCK_USER)
        .bind(user)
        .fetch_optional()
        .await?
        .ok_or_else(|| ApiError::unauthorized("登录已失效"))?;
    let current = family(&mut tx, user, credential.session_id).await?;
    Ok((tx, current))
}

pub(crate) async fn revoke_others(
    database: &Database,
    credential: &Credential,
) -> Result<u64, ApiError> {
    let (mut tx, current) = begin_revocation(database, credential).await?;
    let result = tx
        .query(sql::sessions::REVOKE_OTHERS)
        .bind(credential.user.id)
        .bind(current)
        .execute()
        .await?;
    tx.commit().await?;
    Ok(result.rows_affected())
}
pub(crate) async fn revoke(
    database: &Database,
    credential: &Credential,
    id: Uuid,
) -> Result<bool, ApiError> {
    let (mut tx, current) = begin_revocation(database, credential).await?;
    let target: Option<Uuid> = tx
        .query(sql::sessions::TARGET_FAMILY)
        .bind(id)
        .bind(credential.user.id)
        .scalar_optional()
        .await?;
    let target = target.ok_or_else(|| ApiError::not_found("登录会话不存在"))?;
    Database::revoke_family(&mut tx, credential.user.id, target).await?;
    tx.commit().await?;
    Ok(target == current)
}
pub(crate) struct Challenge {
    pub id: Uuid,
    pub purpose: String,
    pub subject: String,
    pub hash: String,
    pub payload: Value,
    pub user: Option<Uuid>,
    pub ttl: i64,
}
impl Database {
    pub(crate) async fn issue_challenge(&self, challenge: Challenge) -> Result<(), ApiError> {
        let Challenge {
            id,
            purpose,
            subject,
            hash,
            payload,
            user,
            ttl,
        } = challenge;
        let mut tx = self.begin().await?;
        tx.postgres_only("SELECT pg_advisory_xact_lock(29992026)")
            .await?;
        tx.query(sql::sessions::PRUNE_CHALLENGES).execute().await?;
        // Security state is bounded; capacity exhaustion fails closed, never evicts active proofs.
        let count: i64 = tx
            .query(sql::sessions::CHALLENGE_COUNT)
            .scalar_one()
            .await?;
        if count >= 10000 {
            return Err(ApiError::service_unavailable("验证服务繁忙，请稍后重试"));
        }
        if purpose == "mfa-enroll" {
            tx.query(sql::mfa::CLEAR_CHALLENGES)
                .bind(user)
                .execute()
                .await?;
        }
        tx.query(sql::sessions::ADD_CHALLENGE)
            .bind(id)
            .bind(purpose)
            .bind(subject)
            .bind(hash)
            .bind(user)
            .bind(payload)
            .bind(ttl as f64)
            .execute()
            .await?;
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn take_challenge(
        &self,
        id: Uuid,
    ) -> Result<Option<(String, String, String, chrono::DateTime<chrono::Utc>, Value)>, sqlx::Error>
    {
        let Some(row) = self
            .query(sql::sessions::CONSUME_CHALLENGE)
            .bind(id)
            .fetch_optional()
            .await?
        else {
            return Ok(None);
        };
        Ok(Some((
            row.try_get("purpose")?,
            row.try_get("subject")?,
            row.try_get("secret_hash")?,
            row.try_get("expires_at")?,
            row.try_get("payload")?,
        )))
    }
}
