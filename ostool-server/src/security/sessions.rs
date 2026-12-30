use super::web::{self, CurrentCredential};
use crate::persistence::sessions;
use crate::{AppState, api::error::ApiError};
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    routing::{delete, get, post},
};
use serde_json::{Value, json};
use uuid::Uuid;
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct RevokedSession {
    revoked: bool,
    current: bool,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/security/sessions", get(list))
        .route("/api/v1/auth/security/sessions/others", post(revoke_others))
        .route("/api/v1/auth/security/sessions/{id}", delete(revoke))
}
async fn list(
    State(state): State<AppState>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
) -> Result<Json<sessions::SecuritySessions>, ApiError> {
    Ok(Json(
        sessions::active_sessions(&state.database, credential.user.id, credential.session_id)
            .await?,
    ))
}
async fn revoke_others(
    State(state): State<AppState>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
) -> Result<Json<Value>, ApiError> {
    web::require_step_up(&credential)?;
    let count = sessions::revoke_others(&state.database, &credential).await?;
    Ok(Json(json!({"revoked":count})))
}
async fn revoke(
    State(state): State<AppState>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    web::require_step_up(&credential)?;
    let current = sessions::revoke(&state.database, &credential, id).await?;
    Ok(Json(json!(RevokedSession {
        revoked: true,
        current
    })))
}
