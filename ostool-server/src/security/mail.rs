//! Optional email verification/recovery. No SMTP is required for local or image-only deployments.
use super::rate_limit::Scope;
use super::{
    captcha::{self, HumanAction, HumanProof},
    config::{SecurityConfig, SmtpTls},
    crypto,
    store::{self, ClientContext},
};
use crate::persistence::mail::{PendingProof, VerifiedEmail};
use crate::{
    AppState,
    api::{auth::CurrentUser, error::ApiError},
};
use axum::{
    Json, Router,
    extract::{Extension, State},
    routing::post,
};
use chrono::{DateTime, Utc};
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    transport::smtp::authentication::Credentials,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

// Debug previews are process-local only. Persisted hashes remain the credential authority.
#[derive(Default)]
pub(crate) struct DevRegistrationCodes(
    tokio::sync::Mutex<std::collections::BTreeMap<Uuid, DevCode>>,
);
struct DevCode {
    code: String,
    expires_at: DateTime<Utc>,
}
impl DevRegistrationCodes {
    async fn insert(&self, id: Uuid, code: String, expires_at: DateTime<Utc>) {
        let mut codes = self.0.lock().await;
        codes.retain(|_, value| value.expires_at > Utc::now());
        if codes.len() >= 10000 {
            // Evict only a display copy; this never alters any authoritative proof.
            if let Some(oldest) = codes
                .iter()
                .min_by_key(|(_, value)| value.expires_at)
                .map(|(id, _)| *id)
            {
                codes.remove(&oldest);
            }
        }
        codes.insert(id, DevCode { code, expires_at });
    }
    pub(crate) async fn snapshot(&self) -> std::collections::BTreeMap<Uuid, String> {
        let mut codes = self.0.lock().await;
        codes.retain(|_, value| value.expires_at > Utc::now());
        codes
            .iter()
            .map(|(id, value)| (*id, value.code.clone()))
            .collect()
    }
    pub(crate) async fn remove(&self, id: Uuid) {
        self.0.lock().await.remove(&id);
    }
}

#[derive(schemars::JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Purpose {
    Register,
    PasswordReset,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailRequest {
    email: String,
    action: Purpose,
    verification: HumanProof,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetRequest {
    challenge_id: Uuid,
    code: String,
    new_password: String,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyEmail {
    challenge_id: Uuid,
    code: String,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyRegistrationEmail {
    email: String,
    challenge_id: Uuid,
    code: String,
}
#[cfg(test)]
pub(crate) fn request_schemas(schemas: &mut schemars::SchemaGenerator) {
    schemas.subschema_for::<EmailRequest>();
    schemas.subschema_for::<ResetRequest>();
    schemas.subschema_for::<VerifyEmail>();
    schemas.subschema_for::<VerifyRegistrationEmail>();
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/admin/account-settings/mail/test",
            post(test_connection),
        )
        .route("/api/v1/auth/email-code", post(request))
        .route(
            "/api/v1/auth/registration-email/verify",
            post(verify_registration_email),
        )
        .route("/api/v1/auth/password-reset", post(reset))
        .route("/api/v1/auth/security/email", post(send_verification))
        .route("/api/v1/auth/security/email/confirm", post(confirm_email))
}
fn transport(config: &SecurityConfig) -> Result<AsyncSmtpTransport<Tokio1Executor>, ApiError> {
    let (host, port, tls) = config.mail_endpoint();
    let mut builder = match tls {
        SmtpTls::Starttls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)
            .map_err(|_| ApiError::bad_request("SMTP 主机或 TLS 配置无效"))?,
        SmtpTls::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
            .map_err(|_| ApiError::bad_request("SMTP 主机或 TLS 配置无效"))?,
        SmtpTls::LoopbackPlaintext => {
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&host)
        }
    }
    .port(port)
    .timeout(Some(std::time::Duration::from_secs(10)));
    if let (Some(username), Some(password)) =
        (config.credentials().username, config.credentials().password)
    {
        builder = builder.credentials(Credentials::new(username, password));
    }
    Ok(builder.build())
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct MailTestResult {
    message: &'static str,
}

pub async fn test_connection(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<crate::api::site::AccountSettingsInput>,
) -> Result<Json<Value>, ApiError> {
    let mut next = {
        let config = state.config.read().await;
        let current: crate::api::site::AccountSettingsRecord = state
            .database
            .record("account-settings")
            .await?
            .ok_or_else(|| ApiError::not_found("账号策略尚未初始化"))?;
        if current.revision != input.revision {
            return Err(ApiError::conflict("配置已更新，请载入最新配置后测试"));
        }
        config.clone()
    };
    store::limit(
        &state.rate_limiter,
        Scope::MailTestUser,
        &user.id.to_string(),
        5,
        60,
    )
    .await?;
    store::limit(&state.rate_limiter, Scope::MailTestIp, &client.ip, 10, 60).await?;
    next.security.mail_provider = input.settings.mail_provider;
    next.security.smtp_host = input.settings.smtp_host;
    next.security.smtp_port = input.settings.smtp_port;
    next.security.smtp_tls = input.settings.smtp_tls;
    next.security.smtp_from = input.settings.smtp_from;
    next.security.ses_region = input.settings.ses_region;
    next.security.smtp_enabled = true;
    next.security.registration_email_verification = false;
    let updates = crate::api::site::SecretUpdates {
        mail_credentials: input
            .secret_updates
            .mail_credentials
            .into_iter()
            .filter(|(provider, _)| *provider == next.security.mail_provider)
            .collect(),
        ..Default::default()
    };
    updates
        .apply(&mut next)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    next.security
        .validate(true)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    if !next.security.smtp_available() {
        return Err(ApiError::bad_request("请填写发件人及所测服务商的完整配置"));
    }
    let ok = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        transport(&next.security)?.test_connection(),
    )
    .await
    .map_err(|_| ApiError::service_unavailable("邮件连接测试超时"))?
    .map_err(|_| ApiError::bad_request("邮件连接或认证失败，请检查主机、网络及认证凭据"))?;
    if !ok {
        return Err(ApiError::bad_request("邮件服务器未接受连接测试"));
    }
    Ok(Json(json!(MailTestResult {
        message: "邮件连接及认证测试通过"
    })))
}
async fn send(
    config: &SecurityConfig,
    email: &str,
    code: &str,
    ttl_secs: u32,
    reset_link: Option<&str>,
) -> Result<(), ApiError> {
    let from = config
        .smtp_from
        .as_deref()
        .ok_or_else(|| ApiError::service_unavailable("邮箱验证尚未配置"))?;
    let (subject, body) = if let Some(link) = reset_link {
        (
            "ostool 密码重置",
            format!(
                "请点击以下链接设置新的 ostool 登录密码：\n\n{link}\n\n链接 {ttl_secs} 秒内有效，只能使用一次。请勿向任何人提供此链接。\n如果这不是你的操作，请忽略本邮件。"
            ),
        )
    } else {
        (
            "ostool 账号安全验证码",
            format!(
                "你的 ostool 验证码是：{code}\n验证码 {ttl_secs} 秒内有效，只能使用一次。请勿向任何人提供验证码。\n如果这不是你的操作，请忽略本邮件。"
            ),
        )
    };
    let message = Message::builder()
        .from(
            from.parse()
                .map_err(|_| ApiError::service_unavailable("邮件发送配置无效"))?,
        )
        .to(email
            .parse()
            .map_err(|_| ApiError::bad_request("邮箱格式无效"))?)
        .subject(subject)
        .body(body)
        .map_err(anyhow::Error::from)?;
    let transport = transport(config)?;
    tokio::time::timeout(std::time::Duration::from_secs(15), transport.send(message))
        .await
        .map_err(|_| ApiError::service_unavailable("验证码发送超时，请稍后重试"))?
        .map_err(|_| {
            // Provider diagnostics can contain addresses or credentials; keep them out of logs.
            log::warn!("SMTP delivery failed");
            ApiError::service_unavailable("验证码发送失败，请稍后重试")
        })?;
    Ok(())
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct EmailChallenge {
    challenge_id: Uuid,
    expires_in: u32,
    resend_after: u32,
    message: &'static str,
}
async fn issue(
    state: &AppState,
    client: &ClientContext,
    email: &str,
    purpose: &str,
    user: Option<crate::persistence::accounts::User>,
) -> Result<Json<EmailChallenge>, ApiError> {
    let config = state.config.read().await.security.clone();
    let registration = purpose == "email:register";
    if registration && !state.config.read().await.auth.allow_registration {
        return Err(ApiError::forbidden("注册已关闭"));
    }
    if registration && state.database.email_taken(email).await? {
        return Err(registration_email_used());
    }
    let development = registration && config.dev_registration_codes;
    if !development && !config.smtp_available() {
        return Err(ApiError::service_unavailable("邮箱验证尚未配置"));
    }
    if purpose == "email:reset" && !config.password_reset_enabled {
        return Err(ApiError::forbidden("密码找回已关闭"));
    }
    let policy = if registration {
        &config.registration_email_policy
    } else {
        &config.email_policy
    };
    let ttl_secs = if purpose == "email:reset" {
        config.password_reset_ttl_secs
    } else {
        policy.ttl_secs
    };
    if registration {
        store::limit(
            &state.rate_limiter,
            Scope::RegistrationEmailIp,
            &client.ip,
            policy.ip_limit as i32,
            policy.window_secs as i64,
        )
        .await?;
        store::limit(
            &state.rate_limiter,
            Scope::RegistrationEmailTotal,
            email,
            policy.email_limit as i32,
            policy.window_secs as i64,
        )
        .await?;
    }
    // Shared limits prevent switching purposes to bypass a recipient's cooldown/budget.
    store::limit(
        &state.rate_limiter,
        Scope::MailRecipientCooldown,
        email,
        1,
        policy.resend_secs.max(config.email_policy.resend_secs) as i64,
    )
    .await?;
    store::limit(
        &state.rate_limiter,
        Scope::MailRecipientTotal,
        email,
        config.email_policy.email_limit as i32,
        config.email_policy.window_secs as i64,
    )
    .await?;
    store::limit(
        &state.rate_limiter,
        Scope::MailIpTotal,
        &client.ip,
        config.email_policy.ip_limit as i32,
        config.email_policy.window_secs as i64,
    )
    .await?;
    store::limit(
        &state.rate_limiter,
        Scope::MailGlobal,
        "all",
        config.mail_hourly_limit as i32,
        3600,
    )
    .await?;
    let code = if purpose == "email:reset" {
        crypto::random_token()
    } else {
        format!("{:06}", rand::random_range(0..1_000_000))
    };

    let id = Uuid::new_v4();
    let reset_link = if purpose == "email:reset" {
        let config = state.config.read().await;
        let origin = config
            .auth
            .public_base_url
            .as_deref()
            .ok_or_else(|| ApiError::service_unavailable("站点地址尚未配置"))?;
        let mut link = url::Url::parse(origin)
            .and_then(|url| url.join("/password-reset"))
            .map_err(anyhow::Error::from)?;
        // Fragments never enter HTTP request URLs or Referer headers.
        link.set_fragment(Some(
            &url::form_urlencoded::Serializer::new(String::new())
                .append_pair("challenge_id", &id.to_string())
                .append_pair("code", &code)
                .finish(),
        ));
        Some(link.to_string())
    } else {
        None
    };
    let resend_secs = policy.resend_secs.max(config.email_policy.resend_secs);
    // Recovery remains uniform for unknown/disabled accounts. Registration reports used emails.
    // Delivery runs after acceptance, keeping provider latency out of the response.
    let deliver = match purpose {
        "email:register" => !state.database.email_taken(email).await?,
        "email:reset" => user.is_some(),
        _ => true,
    };
    if registration && !deliver {
        return Err(registration_email_used());
    }
    let (expires_at, delivery) = state
        .database
        .create_proof(PendingProof {
            id,
            purpose,
            user: user.as_ref(),
            email,
            code_hash: crypto::proof_hash(purpose, id, &code),
            ip_hash: crypto::hash(&client.ip),
            ttl_secs,
            deliver,
            development,
        })
        .await?;
    if development && deliver {
        state
            .dev_registration_codes
            .insert(id, code.clone(), expires_at)
            .await;
        let state = state.clone();
        tokio::spawn(async move {
            let delay = (expires_at - Utc::now()).to_std().unwrap_or_default();
            tokio::time::sleep(delay).await;
            state.dev_registration_codes.remove(id).await;
            state.admin_events.invalidate(&["mail_deliveries"]);
        });
    }
    if let Some(delivery) = delivery.filter(|_| !development) {
        let state = state.clone();
        let email = email.to_owned();
        let purpose = purpose.to_owned();
        tokio::spawn(async move {
            let result = send(&config, &email, &code, ttl_secs, reset_link.as_deref()).await;
            let update = state
                .database
                .finish_delivery(delivery, id, &purpose, result.is_ok())
                .await;
            if update.is_err() {
                log::error!("Failed to record mail delivery outcome: {delivery}");
            }
            state.admin_events.invalidate(&["mail_deliveries"]);
        });
    }
    state.admin_events.invalidate(&["mail_deliveries"]);
    Ok(Json(EmailChallenge {
        challenge_id: id,
        expires_in: ttl_secs,
        resend_after: resend_secs,
        message: if purpose == "email:reset" {
            "如该邮箱对应可用账号，密码重置邮件将很快送达"
        } else {
            "如该邮箱可以接收验证码，邮件将很快送达"
        },
    }))
}
async fn request(
    State(state): State<AppState>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<EmailRequest>,
) -> Result<Json<EmailChallenge>, ApiError> {
    store::limit(
        &state.rate_limiter,
        Scope::MailRequestIp,
        &client.ip,
        30,
        900,
    )
    .await?;
    let action = match input.action {
        Purpose::Register => HumanAction::RegistrationEmail,
        Purpose::PasswordReset => HumanAction::PasswordReset,
    };
    captcha::verify(&state, &client, action, &input.verification).await?;
    let email = crate::persistence::accounts::normalize_email(&input.email)
        .map_err(|_| ApiError::bad_request("邮箱格式无效"))?;
    let user = match input.action {
        Purpose::Register => None,
        Purpose::PasswordReset => state.database.find_user(&email).await?,
    };
    issue(
        &state,
        &client,
        &email,
        match input.action {
            Purpose::Register => "email:register",
            Purpose::PasswordReset => "email:reset",
        },
        user,
    )
    .await
}
fn registration_email_used() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::CONFLICT,
        "registration_email_used",
        "该邮箱已被使用，请直接登录或找回密码",
    )
}
pub(crate) fn registration_error() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::BAD_REQUEST,
        "registration_email_invalid",
        "邮箱验证码错误、尝试过多或已过期，请重新验证邮箱",
    )
}
async fn verify_registration_email(
    State(state): State<AppState>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<VerifyRegistrationEmail>,
) -> Result<Json<Value>, ApiError> {
    let config = state.config.read().await;
    if !config.auth.allow_registration || !config.security.registration_email_verification {
        return Err(ApiError::forbidden("邮箱验证注册未开放"));
    }
    drop(config);
    store::limit(
        &state.rate_limiter,
        Scope::RegistrationEmailConfirm,
        &client.ip,
        10,
        900,
    )
    .await?;
    let email = crate::persistence::accounts::normalize_email(&input.email)
        .map_err(|_| ApiError::bad_request("邮箱格式无效"))?;
    check(
        &state,
        input.challenge_id,
        "email:register",
        Some(&email),
        input.code.trim(),
    )
    .await?
    .ok_or_else(registration_error)?;
    Ok(Json(json!(super::VerificationResult { verified: true })))
}
/// Each proof retains its lifecycle metadata; only code hashes are persisted.
async fn check(
    state: &AppState,
    id: Uuid,
    purpose: &str,
    email: Option<&str>,
    code: &str,
) -> Result<Option<VerifiedEmail>, ApiError> {
    let config = state.config.read().await.security.clone();
    let max_attempts = if purpose == "email:register" {
        config.registration_email_policy.max_attempts
    } else {
        config.email_policy.max_attempts
    } as i32;
    let proof = state
        .database
        .check_proof(id, purpose, email, code, max_attempts, None)
        .await?;
    if purpose == "email:register" && config.dev_registration_codes {
        state.admin_events.invalidate(&["mail_deliveries"]);
    }

    Ok(proof)
}
pub async fn registration_proof(
    state: &AppState,
    email: &str,
    id: Option<Uuid>,
    code: Option<&str>,
) -> Result<bool, ApiError> {
    if !state
        .config
        .read()
        .await
        .security
        .registration_email_verification
    {
        return Ok(false);
    }
    if let (Some(id), Some(code)) = (id, code)
        && check(state, id, "email:register", Some(email), code.trim())
            .await?
            .is_some()
    {
        return Ok(true);
    }
    Err(registration_error())
}
async fn reset(
    State(state): State<AppState>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<ResetRequest>,
) -> Result<Json<Value>, ApiError> {
    if !state.config.read().await.security.password_reset_enabled {
        return Err(ApiError::forbidden("密码找回已关闭"));
    }
    store::limit(
        &state.rate_limiter,
        Scope::ResetConfirm,
        &client.ip,
        10,
        900,
    )
    .await?;
    crypto::validate_password(&input.new_password)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let proof = check(
        &state,
        input.challenge_id,
        "email:reset",
        None,
        input.code.trim(),
    )
    .await?
    .ok_or_else(|| ApiError::bad_request("重置链接无效、已使用或已过期，请重新申请"))?;
    let user = proof
        .user_id
        .ok_or_else(|| ApiError::bad_request("重置链接无效、已使用或已过期，请重新申请"))?;
    let version = proof
        .security_version
        .ok_or_else(|| ApiError::bad_request("重置链接已失效，请重新申请"))?;
    let hash = crate::persistence::accounts::hash_password_async(input.new_password).await?;
    let max_attempts = state.config.read().await.security.email_policy.max_attempts as i32;
    let proof = crypto::proof_hash("email:reset", input.challenge_id, input.code.trim());
    state
        .database
        .reset_password(user, version, input.challenge_id, proof, hash, max_attempts)
        .await?;
    Ok(Json(json!({"reset":true})))
}
async fn send_verification(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(client): Extension<ClientContext>,
) -> Result<Json<EmailChallenge>, ApiError> {
    issue(
        &state,
        &client,
        &user.email,
        "email:verify",
        Some(user.clone()),
    )
    .await
}
async fn confirm_email(
    State(state): State<AppState>,
    Extension(CurrentUser(user)): Extension<CurrentUser>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<VerifyEmail>,
) -> Result<Json<Value>, ApiError> {
    store::limit(
        &state.rate_limiter,
        Scope::EmailConfirm,
        &client.ip,
        10,
        900,
    )
    .await?;
    let attempts = state.config.read().await.security.email_policy.max_attempts as i32;
    state
        .database
        .check_proof(
            input.challenge_id,
            "email:verify",
            Some(&user.email),
            input.code.trim(),
            attempts,
            Some(&user),
        )
        .await?
        .ok_or_else(|| ApiError::bad_request("验证码错误或已过期"))?;
    Ok(Json(json!(super::VerificationResult { verified: true })))
}
