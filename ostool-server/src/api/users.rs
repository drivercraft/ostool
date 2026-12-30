//! Administrator user and role management. Read projections share admin SSE.
use super::{auth::CurrentUser, error::ApiError};
use crate::AppState;
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::{get, put},
};
use uuid::Uuid;

pub use crate::persistence::roles::{Role, RoleInput, UserInput};
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/admin/users", get(list_users).post(create_user))
        .route(
            "/api/v1/admin/users/{id}",
            put(update_user)
                .patch(set_user_disabled)
                .delete(delete_user),
        )
        .route("/api/v1/admin/roles", get(list_roles).post(create_role))
        .route(
            "/api/v1/admin/roles/{id}",
            put(update_role).delete(delete_role),
        )
        .route("/api/v1/admin/deployment", get(deployment))
        .route(
            "/api/v1/admin/permissions",
            get(crate::security::permissions::catalog),
        )
}

pub async fn list_users(
    State(state): State<AppState>,
    axum::extract::Query(mut filters): axum::extract::Query<super::listing::Filters>,
) -> Result<Json<serde_json::Value>, ApiError> {
    filters.view = "users".into();
    super::listing::page(&state, &filters).await.map(Json)
}
pub async fn list_roles(State(state): State<AppState>) -> Result<Json<Vec<Role>>, ApiError> {
    state.database.list_roles().await.map(Json)
}
fn validate(input: &UserInput) -> Result<(), ApiError> {
    crate::persistence::accounts::normalize_username(&input.username)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    crate::persistence::accounts::normalize_email(&input.email)
        .map_err(|_| ApiError::bad_request("邮箱格式无效"))?;
    crate::security::names::normalize_display_name(input.display_name.as_deref())?;
    if let Some(password) = input.password.as_deref() {
        crate::security::crypto::validate_password(password)
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
    }
    Ok(())
}
async fn create_user(
    State(state): State<AppState>,
    Extension(CurrentUser(actor)): Extension<CurrentUser>,
    Json(input): Json<UserInput>,
) -> Result<(StatusCode, axum::extract::Extension<crate::audit::Target>), ApiError> {
    validate(&input)?;
    state
        .config
        .read()
        .await
        .security
        .name_policy
        .check_change(&input.username, input.display_name.as_deref(), None)?;
    let display_name =
        crate::security::names::normalize_display_name(input.display_name.as_deref())?;
    let password = input
        .password
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("新用户需要初始密码"))?;
    let hash = crate::persistence::accounts::hash_password_async(password.to_owned()).await?;
    let id = state
        .database
        .add_user(actor.id, input, display_name, hash)
        .await?;
    state.admin_events.invalidate(&["users"]);
    Ok((
        StatusCode::CREATED,
        axum::extract::Extension(crate::audit::Target(id.to_string())),
    ))
}
async fn update_user(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Extension(CurrentUser(actor)): Extension<CurrentUser>,
    Json(input): Json<UserInput>,
) -> Result<StatusCode, ApiError> {
    validate(&input)?;
    let hash = match input.password {
        Some(ref p) => Some(crate::persistence::accounts::hash_password_async(p.clone()).await?),
        None => None,
    };
    let names = state.config.read().await.security.name_policy.clone();
    state
        .database
        .update_user(actor.id, id, input, hash, &names)
        .await?;
    state.admin_events.invalidate(&["users"]);
    Ok(StatusCode::NO_CONTENT)
}
async fn set_user_disabled(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Extension(CurrentUser(actor)): Extension<CurrentUser>,
    Json(input): Json<super::models::SetDisabledRequest>,
) -> Result<StatusCode, ApiError> {
    if id == actor.id && input.disabled {
        return Err(ApiError::conflict("不能禁用当前账号"));
    }
    state
        .database
        .set_user_disabled(actor.id, id, input.disabled)
        .await?;
    state.admin_events.invalidate(&["users"]);
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_user(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Extension(CurrentUser(actor)): Extension<CurrentUser>,
) -> Result<StatusCode, ApiError> {
    if id == actor.id {
        return Err(ApiError::conflict("不能删除当前账号"));
    }
    state.database.delete_user(actor.id, id).await?;
    state.admin_events.invalidate(&["users"]);
    Ok(StatusCode::NO_CONTENT)
}
fn validate_role(input: &RoleInput) -> Result<(), ApiError> {
    let code = input.code.as_bytes();
    if !(3..=64).contains(&code.len())
        || !code[0].is_ascii_lowercase()
        || !code
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
    {
        return Err(ApiError::bad_request(
            "角色编码为 3–64 位小写字母、数字、下划线或连字符，以字母开头",
        ));
    }
    if input.name.trim().is_empty() || input.name.len() > 80 || input.description.len() > 500 {
        return Err(ApiError::bad_request(
            "角色名称需要 1 至 80 个字符，描述不超过 500 个字符",
        ));
    }
    Ok(())
}
async fn create_role(
    State(state): State<AppState>,
    Extension(CurrentUser(actor)): Extension<CurrentUser>,
    Json(mut input): Json<RoleInput>,
) -> Result<(StatusCode, Extension<crate::audit::Target>), ApiError> {
    validate_role(&input)?;
    input.allocation_policy = input.allocation_policy.normalized()?;
    let permissions = crate::security::permissions::expand(&input.permissions)?;
    let id = state
        .database
        .create_role(actor.id, input, permissions)
        .await?;
    state.admin_events.invalidate(&["roles"]);
    Ok((StatusCode::CREATED, Extension(crate::audit::Target(id))))
}
async fn update_role(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Extension(CurrentUser(actor)): Extension<CurrentUser>,
    Json(mut input): Json<RoleInput>,
) -> Result<StatusCode, ApiError> {
    validate_role(&input)?;
    input.allocation_policy = input.allocation_policy.normalized()?;
    let permissions = crate::security::permissions::expand(&input.permissions)?;
    let _gate = state.admission_gate.lock().await;
    state
        .database
        .update_role(actor.id, id, input, permissions)
        .await?;
    super::rentals::enforce(&state).await?;
    state
        .admin_events
        .invalidate(&["roles", "users", "rentals", "security_revision"]);
    state.rental_changed.notify_one();
    Ok(StatusCode::NO_CONTENT)
}
async fn delete_role(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Extension(CurrentUser(actor)): Extension<CurrentUser>,
) -> Result<StatusCode, ApiError> {
    state.database.delete_role(actor.id, id).await?;
    state.admin_events.invalidate(&["roles"]);
    Ok(StatusCode::NO_CONTENT)
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct DeploymentInfo {
    edition: crate::config::Edition,
    database_connected: bool,
    security: std::collections::BTreeMap<&'static str, serde_json::Value>,
    auth_enabled: bool,
    allow_registration: bool,
    public_base_url: Option<String>,
    access_token_ttl_secs: u64,
    storage: std::collections::BTreeMap<&'static str, String>,
}

pub async fn deployment(State(state): State<AppState>) -> Json<DeploymentInfo> {
    let config = state.config.read().await;
    let security = std::collections::BTreeMap::from([
        (
            "图形验证方式",
            serde_json::json!(config.security.captcha_provider),
        ),
        (
            "注册要求邮箱验证",
            config.security.registration_email_verification.into(),
        ),
        ("登录失败阈值", config.security.login_max_failures.into()),
        ("登录锁定秒数", config.security.login_lock_secs.into()),
        (
            "管理员强制双重验证",
            config.security.require_admin_mfa.into(),
        ),
        (
            "SMTP 密码已配置",
            config.security.credentials().password.is_some().into(),
        ),
        (
            "双重验证加密密钥已配置",
            config.security.mfa_encryption_key.is_some().into(),
        ),
    ]);
    let persistent = state.database.backend_name();
    let mut storage: std::collections::BTreeMap<_, _> =
        ["boards", "dtbs", "ota", "users", "roles", "rentals"]
            .into_iter()
            .map(|key| (key, persistent.to_owned()))
            .collect();
    storage.insert(
        "configuration",
        format!("{persistent}（仅启动依赖来自 .env）"),
    );
    storage.insert(
        "active_sessions",
        "进程状态（重启释放，不恢复硬件连接）".into(),
    );
    storage.insert(
        "artifacts",
        format!("{persistent} 分块存储（磁盘仅为可重建缓存）"),
    );
    Json(DeploymentInfo {
        edition: config.edition,
        database_connected: true,
        security,
        auth_enabled: config.edition.is_public(),
        allow_registration: config.edition.is_public() && config.auth.allow_registration,
        public_base_url: config.auth.public_base_url.clone(),
        access_token_ttl_secs: config.auth.access_token_ttl_secs,
        storage,
    })
}
