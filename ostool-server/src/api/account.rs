//! Member workspace. Every personal query is scoped to the authenticated identity.
use super::{
    auth::CurrentUser,
    error::ApiError,
    rentals::{self, RentalInput},
};
use crate::AppState;
use crate::persistence::{
    auto_approval,
    rentals::{ApplicationResult, RequestInput},
    sql,
};
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::{get, post, put},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewInput {
    decision: String,
    #[serde(default)]
    note: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileInput {
    email: String,
    display_name: Option<String>,
    current_password: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordInput {
    current_password: String,
    new_password: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/account", get(snapshot))
        .route("/api/v1/account/rentals", get(member_rentals))
        .route(
            "/api/v1/account/rentals/{id}",
            axum::routing::delete(release_rental),
        )
        .route("/api/v1/account/availability", get(member_availability))
        .route(
            "/api/v1/account/events",
            get(crate::admin_events::subscribe_account),
        )
        .route("/api/v1/account/profile", put(update_profile))
        .route("/api/v1/account/password", post(change_password))
        .route(
            "/api/v1/account/rental-requests",
            get(member_requests).post(submit),
        )
        .route(
            "/api/v1/account/rental-requests/{id}",
            axum::routing::delete(withdraw),
        )
        .route("/api/v1/admin/rental-requests", get(admin_list))
        .route("/api/v1/admin/rental-requests/{id}/review", post(review))
}

fn db_error(error: sqlx::Error) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation())
    {
        return ApiError::conflict("该邮箱已被使用");
    }
    log::error!("account database operation failed: {error}");
    ApiError::service_unavailable("账号数据库暂时不可用")
}

async fn admin_list(
    State(state): State<AppState>,
    axum::extract::Query(mut filters): axum::extract::Query<super::listing::Filters>,
) -> Result<Json<Value>, ApiError> {
    filters.view = "rental_requests".into();
    super::listing::page(&state, &filters).await.map(Json)
}
async fn snapshot(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
) -> Result<Json<Value>, ApiError> {
    projection(&state, user.id).await.map(Json)
}
async fn member_rentals(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    axum::extract::Query(mut filters): axum::extract::Query<super::listing::Filters>,
) -> Result<Json<Value>, ApiError> {
    filters.view = "rentals".into();
    super::listing::scoped_page(&state, &filters, Some(user.id))
        .await
        .map(Json)
}
async fn member_requests(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    axum::extract::Query(mut filters): axum::extract::Query<super::listing::Filters>,
) -> Result<Json<Value>, ApiError> {
    filters.view = "rental_requests".into();
    super::listing::scoped_page(&state, &filters, Some(user.id))
        .await
        .map(Json)
}

async fn release_rental(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let _gate = state.rental_gate.lock().await;
    state.database.cancel_own_rental(id, user.id).await?;
    state
        .admin_events
        .invalidate(&["rentals", "rental_requests"]);
    state.rental_changed.notify_one();
    rentals::enforce(&state).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn member_availability(
    State(state): State<AppState>,
    axum::extract::Query(filters): axum::extract::Query<super::listing::EditorFilters>,
) -> Result<Json<Value>, ApiError> {
    availability(&state, &filters).await.map(Json)
}
pub(crate) async fn availability(
    state: &AppState,
    filters: &super::listing::EditorFilters,
) -> Result<Value, ApiError> {
    filters.validate()?;
    let from = filters.from.unwrap_or_else(Utc::now);
    let to = filters.to.unwrap_or(from + chrono::Duration::days(32));
    let visible = state
        .boards
        .read()
        .await
        .get(&filters.board)
        .is_some_and(|board| !board.disabled);
    let rows: Vec<(DateTime<Utc>, DateTime<Utc>)> = if visible {
        state
            .database
            .rental_windows(&filters.board, from, to)
            .await?
    } else {
        Vec::new()
    };
    if rows.len() > 10000 {
        return Err(ApiError::bad_request(
            "该日历范围的租赁过多，请缩小时间范围",
        ));
    }
    // Publish only occupied intervals. Merging also hides boundaries between tenants.
    let mut busy: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
    for (start, end) in rows {
        if let Some(last) = busy.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            busy.push((start, end));
        }
    }
    let items: Vec<_> = busy
        .into_iter()
        .map(|(start, end)| {
            json!({
                "board_id": filters.board,
                "starts_at": start,
                "ends_at": end,
                "status": "reserved",
            })
        })
        .collect();
    Ok(json!({"query":filters,"items":items}))
}

pub(crate) async fn projection(state: &AppState, user: Uuid) -> Result<Value, ApiError> {
    let db = &state.database;
    let profile = db
        .user_by_id(user)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::unauthorized("账号不可用，请重新登录"))?;
    let access = crate::security::permissions::access(db, &profile).await?;
    let catalog: Vec<_> = state
        .boards
        .read()
        .await
        .values()
        .filter(|b| !b.disabled)
        .map(|board| {
            json!({
                "id": board.id,
                "board_type": board.board_type,
                "tags": board.tags,
                "auto_approval_available": auto_approval::eligible(&access, board),
            })
        })
        .collect();
    let tokens = db.token_summaries(user).await.map_err(db_error)?;
    let summary: Value = db
        .query(sql::accounts::ACCOUNT_TOTALS)
        .bind(user)
        .scalar_one()
        .await
        .map_err(db_error)?;
    Ok(json!({
        "profile": {
            "permissions": access.permissions,
            "can_access_admin": access.allows("console.access"),
            "allocation_policy": access.allocation_policy,
            "id": profile.id,
            "username": profile.username,
            "email": profile.email,
            "display_name": profile.display_name,
            "is_admin": profile.is_admin,
        },
        "catalog": catalog,
        "account_summary": summary,
        "personal_tokens": tokens,
    }))
}

async fn update_profile(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(crate::security::web::CurrentCredential(credential)): Extension<
        crate::security::web::CurrentCredential,
    >,
    Json(input): Json<ProfileInput>,
) -> Result<StatusCode, ApiError> {
    let email = crate::persistence::accounts::normalize_email(&input.email)
        .map_err(|_| ApiError::bad_request("邮箱格式无效"))?;
    let display_name =
        crate::security::names::normalize_display_name(input.display_name.as_deref())?;
    if input.email.trim().to_lowercase() != user.email {
        crate::security::web::require_step_up(&credential)?;
    }
    let db = &state.database;
    let mut tx = db.begin().await.map_err(db_error)?;
    let current = tx
        .query(sql::accounts::PROFILE)
        .bind(user.id)
        .fetch_optional()
        .await
        .map_err(db_error)?
        .ok_or_else(|| ApiError::unauthorized("账号不可用"))?;
    let current_username: String = current.try_get("username").map_err(db_error)?;
    let current_name: Option<String> = current.try_get("display_name").map_err(db_error)?;
    state
        .config
        .read()
        .await
        .security
        .name_policy
        .check_change(
            &current_username,
            display_name.as_deref(),
            Some((&current_username, current_name.as_deref())),
        )?;
    if email != current.try_get::<String, _>("email").map_err(db_error)? {
        let hash = current
            .try_get::<String, _>("password_hash")
            .map_err(db_error)?;
        let password = input.current_password.unwrap_or_default();
        if password.len() > 1024
            || !crate::persistence::accounts::verify_password_async(password, hash)
                .await
                .map_err(ApiError::from)?
        {
            return Err(ApiError::bad_request("修改邮箱需要正确的当前密码"));
        }
    }
    tx.query(sql::accounts::UPDATE_PROFILE)
        .bind(user.id)
        .bind(email)
        .bind(display_name)
        .execute()
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    state.admin_events.invalidate(&["users", "rental_requests"]);
    Ok(StatusCode::NO_CONTENT)
}
async fn change_password(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Json(input): Json<PasswordInput>,
) -> Result<StatusCode, ApiError> {
    crate::security::crypto::validate_password(&input.new_password)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if input.current_password.len() > 1024 {
        return Err(ApiError::bad_request("当前密码过长"));
    }
    let db = &state.database;
    let mut tx = db.begin().await.map_err(db_error)?;
    let hash: String = tx
        .query(sql::accounts::PASSWORD)
        .bind(user.id)
        .scalar_one()
        .await
        .map_err(db_error)?;
    if !crate::persistence::accounts::verify_password_async(input.current_password, hash)
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::bad_request("当前密码不正确"));
    }
    let new_hash = crate::persistence::accounts::hash_password_async(input.new_password)
        .await
        .map_err(ApiError::from)?;
    tx.query(sql::accounts::CHANGE_PASSWORD)
        .bind(user.id)
        .bind(new_hash)
        .execute()
        .await
        .map_err(db_error)?;
    tx.query(sql::accounts::REVOKE_LOGINS)
        .bind(user.id)
        .execute()
        .await
        .map_err(db_error)?;
    tx.query(sql::accounts::DELETE_TOKENS)
        .bind(user.id)
        .execute()
        .await
        .map_err(db_error)?;
    tx.query(sql::accounts::DELETE_CODES)
        .bind(user.id)
        .execute()
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    state.admin_events.invalidate(&["users"]);
    Ok(StatusCode::NO_CONTENT)
}
async fn submit(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    context: Option<Extension<crate::audit::Context>>,
    Json(input): Json<RequestInput>,
) -> Result<
    (
        StatusCode,
        Extension<crate::audit::Target>,
        Json<ApplicationResult>,
    ),
    ApiError,
> {
    input.validate(Utc::now())?;
    let _gate = state.rental_gate.lock().await;
    let _inventory = state.board_inventory_gate.lock().await;
    let board = state
        .boards
        .read()
        .await
        .get(&input.board_id)
        .filter(|b| !b.disabled)
        .cloned()
        .ok_or_else(|| ApiError::bad_request("开发板不存在或已禁用"))?;
    let access = crate::security::permissions::access(&state.database, &user).await?;
    let result = state
        .database
        .apply_for_rental(&user, &access, &board, &input)
        .await?;
    let id = result.id;
    let rental = result.rental_id;
    let approved = rental.is_some();
    state.admin_events.invalidate(if approved {
        &["rental_requests", "rentals"]
    } else {
        &["rental_requests"]
    });
    if approved {
        state.rental_changed.notify_one();
    }
    if let (Some(rental), Some(Extension(context))) = (rental, context) {
        crate::audit::event(&state, &context, "rental.auto_approved", "自动通过租赁申请", "rentals", Some(&rental.to_string()), true,
            json!({"request_id":id,"board_id":board.id,"starts_at":input.starts_at,"ends_at":input.ends_at})).await;
    }

    Ok((
        StatusCode::CREATED,
        Extension(crate::audit::Target(id.to_string())),
        Json(result),
    ))
}

async fn withdraw(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    state.database.withdraw_request(id, user.id).await?;
    state.admin_events.invalidate(&["rental_requests"]);
    Ok(StatusCode::NO_CONTENT)
}
async fn review(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
    Json(input): Json<ReviewInput>,
) -> Result<StatusCode, ApiError> {
    if input.note.len() > 2000 {
        return Err(ApiError::bad_request("审核说明不能超过 2000 字符"));
    }
    match input.decision.as_str() {
        "approve" => {
            let request = state.database.rental_request(id).await?;
            rentals::save(
                &state,
                None,
                RentalInput {
                    board_id: request.board_id,
                    user_id: request.user_id,
                    starts_at: request.starts_at,
                    ends_at: request.ends_at,
                    notes: request.notes,
                },
                Some((id, user.id, input.note)),
            )
            .await?;
        }
        "reject" => {
            state
                .database
                .reject_request(id, user.id, input.note)
                .await?;
            state.admin_events.invalidate(&["rental_requests"]);
        }
        _ => return Err(ApiError::bad_request("审核结果必须为 approve 或 reject")),
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn member_request_times_reject_backdating_without_a_clock_skew_allowance() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let mut input = RequestInput {
            board_id: "test-board".into(),
            starts_at: now,
            ends_at: now + Duration::minutes(30),
            notes: String::new(),
        };
        input.validate(now).unwrap();
        let error = input.validate(now + Duration::nanoseconds(1)).unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.message.contains("开始时间"));
        input.starts_at = now - Duration::minutes(29);
        input.ends_at = now + Duration::minutes(1);
        assert!(input.validate(now).is_err());
        input.starts_at = now + Duration::hours(1);
        input.ends_at = input.starts_at + Duration::minutes(30);
        input.validate(now).unwrap();
    }

    #[test]
    fn member_request_validation_preserves_ordering_and_utf16_note_limits() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let mut input = RequestInput {
            board_id: "test-board".into(),
            starts_at: now,
            ends_at: now + Duration::hours(1),
            notes: "😀".repeat(1000),
        };
        input.validate(now).unwrap();
        input.notes.push('x');
        assert!(input.validate(now).is_err());
        input.notes.clear();
        for end in [now, now - Duration::seconds(1)] {
            input.ends_at = end;
            assert!(input.validate(now).is_err());
        }
    }
}
