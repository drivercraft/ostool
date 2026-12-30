use super::crypto;
use crate::api::error::ApiError;
use crate::persistence::Database;
use crate::persistence::sessions::Challenge;
use axum::http::HeaderMap;
use chrono::Utc;
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct ClientContext {
    pub ip: String,
    pub user_agent: String,
}
impl ClientContext {
    pub fn new(ip: String, headers: &HeaderMap) -> Self {
        Self {
            ip,
            user_agent: headers
                .get("user-agent")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .chars()
                .take(512)
                .collect(),
        }
    }
    pub fn binding(&self) -> String {
        crypto::hash(&serde_json::to_string(&(&self.ip, &self.user_agent)).expect("string tuple"))
    }
}
pub async fn limit(
    limiter: &Option<std::sync::Arc<super::rate_limit::RateLimiter>>,
    scope: super::rate_limit::Scope,
    identity: &str,
    max: i32,
    seconds: i64,
) -> Result<(), ApiError> {
    let limiter = limiter
        .as_ref()
        .ok_or_else(|| ApiError::service_unavailable("验证服务未配置"))?;
    limiter.limit(scope, identity, max, seconds).await
}
pub async fn clear_limit(
    limiter: &Option<std::sync::Arc<super::rate_limit::RateLimiter>>,
    scope: super::rate_limit::Scope,
    identity: &str,
) -> Result<(), ApiError> {
    limiter
        .as_ref()
        .ok_or_else(|| ApiError::service_unavailable("验证服务未配置"))?
        .clear(scope, identity)
        .await
}
pub async fn challenge(
    pool: &Database,
    purpose: &str,
    subject: &str,
    code: &str,
    payload: Value,
    user: Option<Uuid>,
    ttl: i64,
) -> Result<Uuid, ApiError> {
    let id = Uuid::new_v4();
    pool.issue_challenge(Challenge {
        id,
        purpose: purpose.into(),
        subject: subject.into(),
        hash: crypto::proof_hash(purpose, id, code),
        payload,
        user,
        ttl,
    })
    .await?;
    Ok(id)
}
/// Every CAPTCHA attempt consumes its proof, including wrong action/IP/answer.
pub async fn consume(
    pool: &Database,
    id: Uuid,
    purpose: &str,
    subject: &str,
    code: &str,
) -> Result<Option<Value>, ApiError> {
    let Some((action, binding, hash, expires, payload)) = pool.take_challenge(id).await? else {
        return Ok(None);
    };
    let valid = expires > Utc::now()
        && action == purpose
        && binding == subject
        && crypto::equal(&hash, &crypto::proof_hash(purpose, id, code));
    Ok(valid.then_some(payload))
}
