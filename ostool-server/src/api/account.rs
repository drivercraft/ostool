//! Member workspace. Every personal query is scoped to the authenticated identity.
use super::{
    auth::CurrentUser,
    error::ApiError,
    rentals::{self, RentalInput},
};
use crate::AppState;
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::{get, post, put},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct RentalRequest {
    pub id: Uuid,
    pub user_id: Uuid,
    pub user_email: String,
    pub board_id: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub notes: String,
    pub status: String,
    pub decision_note: String,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub rental_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestInput {
    board_id: String,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    #[serde(default)]
    notes: String,
}
impl RequestInput {
    fn validate(&self, now: DateTime<Utc>) -> Result<(), ApiError> {
        if self.starts_at >= self.ends_at || self.notes.encode_utf16().count() > 2000 {
            return Err(ApiError::bad_request(
                "请选择有效的起止时间，申请说明不能超过 2000 字符",
            ));
        }
        if self.starts_at < now {
            return Err(ApiError::bad_request("开始时间已过，请重新选择未来时段"));
        }
        Ok(())
    }
}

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
    let affected = sqlx::query("UPDATE board_rentals SET cancelled_at=now(),released_at=now() WHERE id=$1 AND user_id=$2 AND cancelled_at IS NULL AND ends_at>now()")
        .bind(id).bind(user.id).execute(state.database.pool()).await.map_err(db_error)?;
    if affected.rows_affected() == 0 {
        return Err(ApiError::not_found("租赁不存在、已结束或已取消"));
    }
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
        sqlx::query_as("SELECT greatest(starts_at,$2),least(ends_at,$3) FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2 ORDER BY starts_at,ends_at LIMIT 10001")
            .bind(&filters.board).bind(from).bind(to).fetch_all(state.database.pool()).await.map_err(db_error)?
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
    let items: Vec<_> = busy.into_iter().map(|(start,end)| json!({"board_id":filters.board,"starts_at":start,"ends_at":end,"status":"reserved"})).collect();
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
        .map(|b| json!({"id":b.id,"board_type":b.board_type,"tags":b.tags,"auto_approval_available":super::auto_approval::eligible(&access,b)}))
        .collect();
    let tokens = sqlx::query("SELECT id,name,expires_at,created_at FROM personal_access_tokens WHERE user_id=$1 ORDER BY created_at DESC")
        .bind(user).fetch_all(db.pool()).await.map_err(db_error)?.into_iter().map(|r| Ok(json!({"id":r.try_get::<Uuid,_>("id")?,"name":r.try_get::<String,_>("name")?,"expires_at":r.try_get::<Option<DateTime<Utc>>,_>("expires_at")?,"created_at":r.try_get::<DateTime<Utc>,_>("created_at")?}))).collect::<Result<Vec<_>,sqlx::Error>>().map_err(db_error)?;
    let summary: Value = sqlx::query_scalar("SELECT jsonb_build_object('active',(SELECT count(*) FROM board_rentals WHERE user_id=$1 AND cancelled_at IS NULL AND starts_at<=now() AND ends_at>now()),'scheduled',(SELECT count(*) FROM board_rentals WHERE user_id=$1 AND cancelled_at IS NULL AND starts_at>now()),'pending',(SELECT count(*) FROM rental_requests WHERE user_id=$1 AND status='pending'))").bind(user).fetch_one(db.pool()).await.map_err(db_error)?;
    let access = crate::security::permissions::access(db, &profile).await?;
    Ok(
        json!({"profile":{"permissions":access.permissions,"can_access_admin":access.allows("console.access"),"allocation_policy":access.allocation_policy,"id":profile.id,"username":profile.username,"email":profile.email,"display_name":profile.display_name,"is_admin":profile.is_admin},"catalog":catalog,"account_summary":summary,"personal_tokens":tokens}),
    )
}

async fn update_profile(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(crate::security::web::CurrentCredential(credential)): Extension<
        crate::security::web::CurrentCredential,
    >,
    Json(input): Json<ProfileInput>,
) -> Result<StatusCode, ApiError> {
    let email = crate::persistence::postgres::normalize_email(&input.email)
        .map_err(|_| ApiError::bad_request("邮箱格式无效"))?;
    let display_name =
        crate::security::names::normalize_display_name(input.display_name.as_deref())?;
    if input.email.trim().to_lowercase() != user.email {
        crate::security::web::require_step_up(&credential)?;
    }
    let db = &state.database;
    let mut tx = db.begin().await.map_err(db_error)?;
    let current = sqlx::query(
        "SELECT email,password_hash,username,display_name FROM users WHERE id=$1 AND NOT disabled FOR UPDATE",
    )
    .bind(user.id)
    .fetch_optional(&mut *tx)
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
            || !crate::persistence::postgres::verify_password_async(password, hash)
                .await
                .map_err(ApiError::from)?
        {
            return Err(ApiError::bad_request("修改邮箱需要正确的当前密码"));
        }
    }
    sqlx::query("UPDATE users SET email=$2,display_name=$3 WHERE id=$1")
        .bind(user.id)
        .bind(email)
        .bind(display_name)
        .execute(&mut *tx)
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
    let hash: String = sqlx::query_scalar(
        "SELECT password_hash FROM users WHERE id=$1 AND NOT disabled FOR UPDATE",
    )
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if !crate::persistence::postgres::verify_password_async(input.current_password, hash)
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::bad_request("当前密码不正确"));
    }
    let new_hash = crate::persistence::postgres::hash_password_async(input.new_password)
        .await
        .map_err(ApiError::from)?;
    sqlx::query("UPDATE users SET password_hash=$2 WHERE id=$1")
        .bind(user.id)
        .bind(new_hash)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    sqlx::query(
        "UPDATE oauth_sessions SET revoked_at=now() WHERE user_id=$1 AND revoked_at IS NULL",
    )
    .bind(user.id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query("DELETE FROM personal_access_tokens WHERE user_id=$1")
        .bind(user.id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM oauth_device_codes WHERE user_id=$1")
        .bind(user.id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    state.admin_events.invalidate(&["users"]);
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Serialize)]
struct ApplicationResult {
    id: Uuid,
    status: &'static str,
    rental_id: Option<Uuid>,
    decision_note: String,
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
    let mut tx = state.database.begin().await.map_err(db_error)?;
    // Serialize same-user concurrency and same-board overlap checks with durable locks.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,3000))")
        .bind(user.id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,2999))")
        .bind(&input.board_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    // Match the role-update lock order, then verify the authenticated version.
    let role_enabled: Option<bool> =
        sqlx::query_scalar("SELECT enabled FROM roles WHERE id=$1 FOR SHARE")
            .bind(&access.role_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
    let valid: Option<bool> = sqlx::query_scalar(
        "SELECT NOT disabled AND security_version=$2 FROM users WHERE id=$1 FOR SHARE",
    )
    .bind(user.id)
    .bind(user.security_version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if role_enabled != Some(true) || valid != Some(true) {
        return Err(ApiError::unauthorized("账号或角色已变化，请重新登录"));
    }
    let overlap: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2)")
        .bind(&input.board_id).bind(input.starts_at).bind(input.ends_at).fetch_one(&mut *tx).await.map_err(db_error)?;
    if overlap {
        return Err(ApiError::conflict("该时段已不可用，请调整申请时间"));
    }
    let duplicate: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM rental_requests WHERE user_id=$1 AND board_id=$2 AND status='pending' AND starts_at=$3 AND ends_at=$4)")
        .bind(user.id).bind(&input.board_id).bind(input.starts_at).bind(input.ends_at).fetch_one(&mut *tx).await.map_err(db_error)?;
    if duplicate {
        return Err(ApiError::conflict("相同申请正在审核中，请勿重复提交"));
    }
    let decision = super::auto_approval::decide(
        &mut tx,
        &access,
        &board,
        user.id,
        input.starts_at,
        input.ends_at,
    )
    .await?;
    // Locks and policy queries can take time. Recheck immediately before the
    // first write so a request cannot become backdated while queued.
    input.validate(Utc::now())?;
    let approved = decision.approved;
    let rental = if approved {
        Some(sqlx::query_scalar::<_,Uuid>("INSERT INTO board_rentals(board_id,user_id,starts_at,ends_at,notes) VALUES($1,$2,$3,$4,$5) RETURNING id")
            .bind(&input.board_id).bind(user.id).bind(input.starts_at).bind(input.ends_at).bind(&input.notes).fetch_one(&mut *tx).await.map_err(db_error)?)
    } else {
        None
    };
    let status = if approved { "auto_approved" } else { "pending" };
    let id: Uuid = sqlx::query_scalar("INSERT INTO rental_requests(user_id,board_id,starts_at,ends_at,notes,status,decision_note,reviewed_at,rental_id) VALUES($1,$2,$3,$4,$5,$6,$7,CASE WHEN $8 THEN now() ELSE NULL END,$9) RETURNING id")
        .bind(user.id).bind(input.board_id).bind(input.starts_at).bind(input.ends_at).bind(input.notes)
        .bind(status).bind(&decision.note).bind(approved).bind(rental)
        .fetch_one(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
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
        Json(ApplicationResult {
            id,
            status,
            rental_id: rental,
            decision_note: decision.note,
        }),
    ))
}

async fn withdraw(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let count=sqlx::query("UPDATE rental_requests SET status='cancelled' WHERE id=$1 AND user_id=$2 AND status='pending'").bind(id).bind(user.id).execute(state.database.pool()).await.map_err(db_error)?.rows_affected();
    if count == 0 {
        return Err(ApiError::not_found("申请不存在或已处理"));
    }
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
            let request: RentalRequest=sqlx::query_as("SELECT r.*,u.email AS user_email FROM rental_requests r JOIN users u ON r.user_id=u.id WHERE r.id=$1").bind(id).fetch_optional(state.database.pool()).await.map_err(db_error)?.ok_or_else(|| ApiError::not_found("申请不存在"))?;
            rentals::save_internal(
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
            let count=sqlx::query("UPDATE rental_requests SET status='rejected',decision_note=$2,reviewed_by=$3,reviewed_at=now() WHERE id=$1 AND status='pending'").bind(id).bind(input.note).bind(user.id).execute(state.database.pool()).await.map_err(db_error)?.rows_affected();
            if count == 0 {
                return Err(ApiError::conflict("申请不存在或已处理"));
            }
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
