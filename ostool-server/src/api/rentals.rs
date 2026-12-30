//! Scheduled exclusive board access. All mutations and session admission share
//! a process gate, with transaction locks serializing overlap checks.

pub use crate::persistence::rentals::RentalInput;
use crate::{AppState, api::error::ApiError, session::SessionStopReason};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, put},
};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/admin/rentals", get(list).post(create))
        .route("/api/v1/admin/rentals/editor", get(editor))
        .route("/api/v1/admin/rentals/{id}", put(update).delete(cancel))
}

async fn editor(
    State(state): State<AppState>,
    axum::extract::Query(filters): axum::extract::Query<super::listing::EditorFilters>,
) -> Result<Json<serde_json::Value>, ApiError> {
    filters.validate()?;
    super::listing::editor(&state, &filters).await.map(Json)
}

pub async fn list(
    State(state): State<AppState>,
    axum::extract::Query(mut filters): axum::extract::Query<super::listing::Filters>,
) -> Result<Json<serde_json::Value>, ApiError> {
    filters.view = "rentals".into();
    super::listing::page(&state, &filters).await.map(Json)
}

async fn create(
    State(state): State<AppState>,
    Json(input): Json<RentalInput>,
) -> Result<(StatusCode, axum::extract::Extension<crate::audit::Target>), ApiError> {
    let id = save(&state, None, input, None).await?;
    Ok((
        StatusCode::CREATED,
        axum::extract::Extension(crate::audit::Target(id.to_string())),
    ))
}

async fn update(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Json(input): Json<RentalInput>,
) -> Result<StatusCode, ApiError> {
    save(&state, Some(id), input, None).await?;
    Ok(StatusCode::NO_CONTENT)
}
pub(crate) async fn save(
    state: &AppState,
    id: Option<Uuid>,
    input: RentalInput,
    approval: Option<(Uuid, Uuid, String)>,
) -> Result<Uuid, ApiError> {
    if input.starts_at >= input.ends_at || input.ends_at <= Utc::now() {
        return Err(ApiError::bad_request(
            "开始时间必须早于结束时间，且结束时间必须在未来",
        ));
    }
    if input.notes.encode_utf16().count() > 2000 {
        return Err(ApiError::bad_request("备注不能超过 2000 字符"));
    }
    let _gate = state.admission_gate.lock().await;
    let _inventory = state.board_inventory_gate.lock().await;
    let disabled = state
        .boards
        .read()
        .await
        .get(&input.board_id)
        .ok_or_else(|| ApiError::not_found("开发板不存在"))?
        .disabled;
    if disabled {
        return Err(ApiError::conflict("已禁用的开发板不能分配租赁"));
    }
    let rental_id = state.database.save_rental(id, input, approval).await?;
    // New/shortened time ranges immediately revoke invalid member sessions.
    enforce(state).await?;
    state
        .admin_events
        .invalidate(&["rentals", "rental_requests"]);
    state.rental_changed.notify_one();
    Ok(rental_id)
}

async fn cancel(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    let _gate = state.admission_gate.lock().await;
    state.database.cancel_rental(id).await?;
    enforce(&state).await?;
    state.admin_events.invalidate(&["rentals"]);
    state.rental_changed.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

/// Returns active, enabled-user allocations for a member at database time.
pub async fn active(
    state: &AppState,
    user: Uuid,
) -> Result<BTreeMap<String, (Uuid, DateTime<Utc>)>, ApiError> {
    state.database.active_rentals(user).await
}

/// Hardware release uses the existing coordinator, including power-off and
/// serial cleanup. Failure to validate a public member's grant fails closed.
pub async fn enforce(state: &AppState) -> Result<(), ApiError> {
    let (blocked, valid) = state.database.rental_grants().await?;
    for id in blocked {
        state
            .request_session_stop(&id, SessionStopReason::RentalRevoked)
            .await;
    }
    let sessions = state
        .sessions
        .read()
        .await
        .values()
        .cloned()
        .collect::<Vec<_>>();
    for session in sessions {
        if !session.has_rental() {
            continue;
        }
        let snapshot = session.snapshot().await;
        if let Some(deadline) = valid.get(&snapshot.id) {
            session.bind_rental_deadline(*deadline).await;
        } else {
            session.request_stop(if snapshot.expires_at <= Utc::now() {
                SessionStopReason::Expired
            } else {
                SessionStopReason::RentalRevoked
            });
        }
    }
    Ok(())
}

pub(crate) async fn run_deadlines(state: AppState) {
    let mut next = state.database.next_rental_boundary().await;
    loop {
        let delay = match next {
            Ok(Some(time)) => (time - Utc::now()).to_std().unwrap_or_default(),
            Ok(None) => std::time::Duration::from_secs(3600),
            Err(error) => {
                log::warn!("rental deadline lookup failed: {error}");
                std::time::Duration::from_secs(1)
            }
        };
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = state.rental_changed.notified() => {}
        }
        // Capture the next boundary before reading grants. If it passes during
        // enforcement, the next iteration must recheck immediately.
        next = state.database.next_rental_boundary().await;
        let _gate = state.admission_gate.lock().await;
        if let Err(error) = enforce(&state).await {
            log::warn!("rental enforcement failed: {}", error.message);
            next = Ok(Some(Utc::now() + chrono::Duration::seconds(1)));
        }
        state.admin_events.invalidate(&["rentals"]);
    }
}

pub async fn protect_board(state: &AppState, board: &str) -> Result<(), ApiError> {
    if !state.config.read().await.edition.is_public() {
        return Ok(());
    }
    state.database.protect_rented_board(board).await
}
