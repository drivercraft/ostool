use super::rate_limit::Scope;
use super::{
    crypto,
    store::{self, ClientContext},
    web::{self, CurrentCredential, Surface},
};
use crate::{
    AppState,
    api::{auth::CurrentUser, error::ApiError},
    persistence::accounts::User,
};
use axum::{
    Json, Router,
    extract::{Extension, State},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};

use uuid::Uuid;

#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct MfaLogin {
    challenge_id: Uuid,
    code: String,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    challenge_id: Uuid,
    code: String,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepUp {
    password: String,
    #[serde(default)]
    code: String,
}
#[cfg(test)]
pub(crate) fn request_schemas(schemas: &mut schemars::SchemaGenerator) {
    schemas.subschema_for::<MfaLogin>();
    schemas.subschema_for::<Confirmation>();
    schemas.subschema_for::<StepUp>();
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/mfa/verify", post(complete_login))
        .route("/api/v1/auth/step-up", post(step_up))
        .route("/api/v1/auth/security", get(status))
        .route(
            "/api/v1/auth/security/events",
            get(crate::admin_events::subscribe_security),
        )
        .route("/api/v1/auth/security/enrollment", post(enroll))
        .route("/api/v1/auth/security/confirm", post(confirm))
        .route("/api/v1/auth/security/mfa", delete(disable))
        .route("/api/v1/auth/security/recovery-codes", post(recovery))
}
fn key(state: &crate::security::config::SecurityConfig) -> Result<&str, ApiError> {
    state
        .mfa_encryption_key
        .as_deref()
        .ok_or_else(|| ApiError::service_unavailable("双重验证尚未配置服务端加密密钥"))
}
pub(crate) fn invalid() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::UNAUTHORIZED,
        "mfa_invalid",
        "验证码或恢复码错误、已使用或已过期",
    )
}
pub async fn begin_login(
    state: &AppState,
    user: User,
    surface: Surface,
    client: &ClientContext,
) -> Result<Response, ApiError> {
    let config = state.config.read().await.clone();
    if state.database.has_mfa(user.id).await? {
        key(&config.security)?;
        let id = store::challenge(
            &state.database,
            "mfa-login",
            &client.binding(),
            "",
            json!({"version":user.security_version,"surface":surface}),
            Some(user.id),
            300,
        )
        .await?;
        return Ok((
            axum::http::StatusCode::ACCEPTED,
            Json(super::web::LoginResult::Challenge {
                mfa_required: true,
                challenge_id: id,
                expires_in: 300,
            }),
        )
            .into_response());
    }
    let scope = if surface == Surface::Admin && config.security.require_admin_mfa {
        "mfa:enroll"
    } else {
        "board:operate offline_access"
    };
    let grant = state
        .database
        .issue_grant_with_context(user, surface.client(), scope, &config.auth, Some(client))
        .await?;
    web::cookie_grant(state, grant, surface).await
}
pub(crate) struct Verifier<'a> {
    config: &'a super::config::SecurityConfig,
    code: &'a str,
}
impl Verifier<'_> {
    pub(crate) fn totp(
        &self,
        user: Uuid,
        ciphertext: &str,
        last: i64,
    ) -> Result<Option<i64>, ApiError> {
        let secret = crypto::open(key(self.config)?, &format!("mfa:{user}"), ciphertext).map_err(
            |error| {
                log::error!("MFA decryption failed: {error}");
                ApiError::service_unavailable("双重验证暂时不可用")
            },
        )?;
        crypto::verify_totp(&secret, self.code, Utc::now().timestamp(), last)
            .map_err(|_| ApiError::service_unavailable("双重验证暂时不可用"))
    }
    pub(crate) fn recovery_index(&self, user: Uuid, hashes: &[String]) -> Option<usize> {
        let normalized = normalize_recovery(self.code);
        let hash = crypto::hash(&format!("recovery:{user}:{normalized}"));
        hashes.iter().position(|value| crypto::equal(value, &hash))
    }
}
async fn complete_login(
    State(state): State<AppState>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<MfaLogin>,
) -> Result<Response, ApiError> {
    if input.code.len() > 128 {
        return Err(invalid());
    }
    store::limit(&state.rate_limiter, Scope::MfaIp, &client.ip, 12, 60).await?;
    let user = state
        .database
        .challenge_owner(input.challenge_id)
        .await?
        .ok_or_else(invalid)?;
    store::limit(
        &state.rate_limiter,
        Scope::MfaUser,
        &user.to_string(),
        6,
        900,
    )
    .await?;
    let config = state.config.read().await.clone();
    let (version, surface) = state
        .database
        .consume_mfa(
            user,
            input.challenge_id,
            client.binding(),
            Verifier {
                config: &config.security,
                code: input.code.trim(),
            },
        )
        .await?;
    let surface: Surface = serde_json::from_value(surface).map_err(|_| invalid())?;
    store::clear_limit(&state.rate_limiter, Scope::MfaUser, &user.to_string()).await?;
    let user = state
        .database
        .user_by_id(user)
        .await?
        .filter(|u| u.security_version == version)
        .ok_or_else(invalid)?;
    if surface == Surface::Admin
        && !crate::security::permissions::access(&state.database, &user)
            .await?
            .allows("console.access")
    {
        return Err(ApiError::forbidden("后台访问权限已撤销"));
    }
    let grant = state
        .database
        .issue_grant_with_context(
            user,
            surface.client(),
            "board:operate offline_access",
            &config.auth,
            Some(&client),
        )
        .await?;
    web::cookie_grant(&state, grant, surface).await
}
async fn step_up(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<StepUp>,
) -> Result<Response, ApiError> {
    store::limit(
        &state.rate_limiter,
        Scope::StepUp,
        &format!("{}:{}", user.id, client.ip),
        6,
        900,
    )
    .await?;
    let id = credential
        .session_id
        .ok_or_else(|| ApiError::forbidden("请使用浏览器登录会话验证身份"))?;
    let authenticated = state
        .database
        .authenticate_password(&user.email, &input.password)
        .await?
        .filter(|u| u.security_version == user.security_version);
    if authenticated.is_none() {
        return Err(ApiError::unauthorized("身份验证失败"));
    }
    let config = state.config.read().await.security.clone();
    state
        .database
        .step_up(
            &user,
            id,
            Verifier {
                config: &config,
                code: input.code.trim(),
            },
        )
        .await?;
    Ok(Json(json!({"verified":true,"expires_in":180})).into_response())
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct SecurityStatus {
    enabled: bool,
    available: bool,
    recovery_codes_remaining: i32,
    email_verified: bool,
    email_verification_available: bool,
    require_admin_mfa: bool,
}

async fn status(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
) -> Result<Json<SecurityStatus>, ApiError> {
    let (count, verified) = state.database.mfa_status(user.id).await?;
    let config = &state.config.read().await.security;
    Ok(Json(SecurityStatus {
        enabled: count.is_some(),
        available: config.mfa_encryption_key.is_some(),
        recovery_codes_remaining: count.unwrap_or(0),
        email_verified: verified,
        email_verification_available: config.smtp_available(),
        require_admin_mfa: config.require_admin_mfa,
    }))
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct MfaEnrollment {
    challenge_id: Uuid,
    secret: String,
    otpauth_uri: url::Url,
    qr_image: String,
    expires_in: u32,
}

async fn enroll(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
    Extension(client): Extension<ClientContext>,
) -> Result<Json<MfaEnrollment>, ApiError> {
    web::require_step_up(&credential)?;
    if state.database.has_mfa(user.id).await? {
        return Err(ApiError::conflict("双重验证已经启用"));
    }
    let config = state.config.read().await.security.clone();
    let encryption = key(&config)?;
    let mut secret = [0u8; 20];
    rand::rng().fill_bytes(&mut secret);
    let encoded = data_encoding::BASE32_NOPAD.encode(&secret);
    let mut uri = url::Url::parse("otpauth://totp/").expect("fixed URI");
    uri.path_segments_mut()
        .expect("totp path")
        .push(&format!("ostool:{}", user.email));
    uri.query_pairs_mut()
        .append_pair("secret", &encoded)
        .append_pair("issuer", "ostool")
        .append_pair("algorithm", "SHA1")
        .append_pair("digits", "6")
        .append_pair("period", "30");
    let ciphertext = crypto::seal(encryption, &format!("mfa:{}", user.id), &secret)?;
    let subject = format!(
        "{}:{}",
        credential.session_id.ok_or_else(invalid)?,
        client.binding()
    );
    let id = store::challenge(
        &state.database,
        "mfa-enroll",
        &subject,
        "",
        json!({"secret":ciphertext,"version":user.security_version}),
        Some(user.id),
        600,
    )
    .await?;
    let svg = qrcode::QrCode::new(uri.as_str())
        .map_err(anyhow::Error::from)?
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(180, 180)
        .build();
    Ok(Json(MfaEnrollment {
        challenge_id: id,
        secret: encoded,
        otpauth_uri: uri,
        qr_image: format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)),
        expires_in: 600,
    }))
}
fn normalize_recovery(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_uppercase()
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct RecoveryCodes {
    recovery_codes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reauthenticate: Option<bool>,
}

fn recovery_codes(user: Uuid) -> (Vec<String>, Vec<String>) {
    let codes: Vec<String> = (0..8)
        .map(|_| {
            let mut bytes = [0u8; 10];
            rand::rng().fill_bytes(&mut bytes);
            let hex = bytes.iter().map(|b| format!("{b:02X}")).collect::<String>();
            hex.as_bytes()
                .chunks(4)
                .map(|c| std::str::from_utf8(c).expect("hex"))
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect();
    let hashes = codes
        .iter()
        .map(|code| crypto::hash(&format!("recovery:{user}:{}", normalize_recovery(code))))
        .collect();
    (codes, hashes)
}
async fn confirm(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<Confirmation>,
) -> Result<Json<Value>, ApiError> {
    web::require_step_up(&credential)?;
    store::limit(
        &state.rate_limiter,
        Scope::MfaEnroll,
        &user.id.to_string(),
        6,
        900,
    )
    .await?;
    let config = state.config.read().await.security.clone();
    let current = credential.session_id.ok_or_else(invalid)?;
    let subject = format!("{}:{}", current, client.binding());
    let (codes, hashes) = recovery_codes(user.id);
    state
        .database
        .confirm_mfa(
            &user,
            current,
            input.challenge_id,
            subject,
            Verifier {
                config: &config,
                code: input.code.trim(),
            },
            hashes,
        )
        .await?;
    Ok(Json(json!(RecoveryCodes {
        recovery_codes: codes,
        reauthenticate: Some(false)
    })))
}
async fn disable(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
) -> Result<Response, ApiError> {
    web::require_step_up(&credential)?;
    let config = state.config.read().await.security.clone();
    if crate::security::permissions::access(&state.database, &user)
        .await?
        .allows("console.access")
        && config.require_admin_mfa
    {
        return Err(ApiError::forbidden("管理员必须保留双重验证"));
    }
    state
        .database
        .disable_mfa(&user, credential.session_id.ok_or_else(invalid)?)
        .await?;
    Ok(Json(json!({"reauthenticate":false})).into_response())
}
async fn recovery(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(CurrentCredential(credential)): Extension<CurrentCredential>,
) -> Result<Json<Value>, ApiError> {
    web::require_step_up(&credential)?;
    let (codes, hashes) = recovery_codes(user.id);
    state.database.replace_recovery_codes(&user, hashes).await?;
    Ok(Json(json!(RecoveryCodes {
        recovery_codes: codes,
        reauthenticate: None
    })))
}
