use super::web::{self, CurrentCredential};
use crate::persistence::sql;
use crate::{
    AppState,
    api::error::ApiError,
    persistence::{Database, accounts::Credential},
};
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    routing::{delete, get, post},
};
use serde_json::{Value, json};
use uuid::Uuid;
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/security/sessions", get(list))
        .route("/api/v1/auth/security/sessions/others", post(revoke_others))
        .route("/api/v1/auth/security/sessions/{id}", delete(revoke))
}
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
async fn list(
    State(state): State<AppState>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        projection(&state, credential.user.id, credential.session_id).await?,
    ))
}
pub async fn projection(
    state: &AppState,
    user: Uuid,
    current_session: Option<Uuid>,
) -> Result<Value, ApiError> {
    let mut tx = state.database.begin().await?;
    let current = family(&mut tx, user, current_session).await?;
    let rows = tx
        .query(sql::sessions::ACTIVE_FAMILIES)
        .bind(user)
        .fetch_all()
        .await?;
    tx.commit().await?;
    let entries=rows.iter().map(|row|Ok(json!({"id":row.try_get::<Uuid,_>("id")?,"client":row.try_get::<String,_>("client_id")?,"created_at":row.try_get::<chrono::DateTime<chrono::Utc>,_>("created_at")?,"last_seen_at":row.try_get::<chrono::DateTime<chrono::Utc>,_>("last_seen_at")?,"expires_at":row.try_get::<chrono::DateTime<chrono::Utc>,_>("absolute_expires_at")?,"ip":row.try_get::<Option<String>,_>("ip")?,"user_agent":row.try_get::<Option<String>,_>("user_agent")?,"current":row.try_get::<Uuid,_>("family_id")?==current}))).collect::<Result<Vec<Value>,sqlx::Error>>()?;
    Ok(json!({"sessions":entries}))
}
// Match the owner-first lock order used by grant issuance and rotation.
// Recheck the caller after acquiring the lock, within the same transaction.
async fn begin_revocation(
    state: &AppState,
    credential: &Credential,
) -> Result<(ostool_service::persistence::query::Transaction, Uuid), ApiError> {
    web::require_step_up(credential)?;
    let user = credential.user.id;
    let mut tx = state.database.begin().await?;
    tx.query(sql::sessions::LOCK_USER)
        .bind(user)
        .fetch_optional()
        .await?
        .ok_or_else(|| ApiError::unauthorized("登录已失效"))?;
    let current = family(&mut tx, user, credential.session_id).await?;
    Ok((tx, current))
}

async fn revoke_others(
    State(state): State<AppState>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, current) = begin_revocation(&state, &credential).await?;
    let result = tx
        .query(sql::sessions::REVOKE_OTHERS)
        .bind(credential.user.id)
        .bind(current)
        .execute()
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"revoked":result.rows_affected()})))
}
async fn revoke(
    State(state): State<AppState>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, current) = begin_revocation(&state, &credential).await?;
    let target: Option<Uuid> = tx
        .query(sql::sessions::TARGET_FAMILY)
        .bind(id)
        .bind(credential.user.id)
        .scalar_optional()
        .await?;
    let target = target.ok_or_else(|| ApiError::not_found("登录会话不存在"))?;
    Database::revoke_family(&mut tx, credential.user.id, target).await?;
    tx.commit().await?;
    Ok(Json(json!({"revoked":true,"current":target==current})))
}
