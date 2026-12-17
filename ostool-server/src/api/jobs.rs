//! Lab job history follows session ownership, including after the lease ends.
use super::{auth::CurrentUser, error::ApiError};
use crate::AppState;
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::get,
};
use ostool_core::job::{Job, Snapshot};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/capabilities",
            get(async || {
                Json(serde_json::json!({
                    "mode":"lab", "jobs":true, "host_qemu":false, "lab_admin":true
                }))
            }),
        )
        .route("/api/v1/jobs", get(list))
        .route("/api/v1/jobs/{id}", get(status).delete(cancel))
        .route("/api/v1/jobs/{id}/log", get(log))
}

type Actor = Option<Extension<CurrentUser>>;

async fn visible(
    state: &AppState,
    actor: Actor,
    mut jobs: Vec<Snapshot>,
) -> Result<Vec<Snapshot>, ApiError> {
    if !state.config.read().await.edition.is_public() {
        return Ok(jobs);
    }
    let Extension(CurrentUser(user)) =
        actor.ok_or_else(|| ApiError::unauthorized("请登录后继续操作"))?;
    if user.is_admin
        || crate::security::permissions::access(&state.database, &user)
            .await?
            .allows("system.admin")
    {
        return Ok(jobs);
    }
    let sessions = jobs
        .iter()
        .map(|j| j.session_id.as_str())
        .collect::<Vec<_>>();
    let owned: Vec<String> = sqlx::query_scalar(
        "SELECT session_id FROM session_history WHERE user_id=$1 AND session_id=ANY($2)",
    )
    .bind(user.id)
    .bind(sessions)
    .fetch_all(state.database.pool())
    .await?;
    jobs.retain(|job| owned.contains(&job.session_id));
    Ok(jobs)
}

async fn find(state: &AppState, actor: Actor, id: &str) -> Result<Job, ApiError> {
    let missing = || ApiError::not_found("job not found");
    let job = state.jobs.get(id).ok_or_else(missing)?;
    if visible(state, actor, vec![job.snapshot()])
        .await?
        .is_empty()
    {
        return Err(missing());
    }
    Ok(job)
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<Vec<Snapshot>>, ApiError> {
    Ok(Json(visible(&state, actor, state.jobs.snapshots()).await?))
}
async fn status(
    State(state): State<AppState>,
    Path(id): Path<String>,
    actor: Actor,
) -> Result<Json<Snapshot>, ApiError> {
    Ok(Json(find(&state, actor, &id).await?.snapshot()))
}
async fn log(
    State(state): State<AppState>,
    Path(id): Path<String>,
    actor: Actor,
) -> Result<Vec<u8>, ApiError> {
    Ok(find(&state, actor, &id).await?.log())
}
async fn cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
    actor: Actor,
) -> Result<Json<Snapshot>, ApiError> {
    let job = find(&state, actor, &id).await?;
    job.cancel();
    Ok(Json(job.snapshot()))
}
