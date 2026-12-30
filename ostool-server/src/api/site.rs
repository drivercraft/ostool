//! Site configuration and versioned legal consent. Public projections contain no secrets.
use super::{auth::CurrentUser, error::ApiError};
use crate::persistence::site::Registration;
pub use crate::persistence::site::{AccountSecrets, AccountSettingsRecord, load_account_settings};
pub use crate::persistence::site::{
    LegalConsent, LegalDocument, LegalVersion, MailDelivery, SiteSettings, SiteUpdate, SiteView,
};
use crate::{AppState, security::store::ClientContext};
use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/site", get(public))
        .route("/api/v1/site/devices", get(devices))
        .route(
            "/api/v1/site/events",
            get(crate::admin_events::subscribe_site),
        )
        .route("/api/v1/site/legal/{kind}/{version}", get(document))
        .route("/api/v1/admin/site-settings", get(public).put(update))
        .route("/api/v1/admin/legal-history", get(history))
        .route(
            "/api/v1/admin/account-settings",
            get(account_settings).put(update_account_settings),
        )
        .route("/api/v1/admin/mail-deliveries", get(mail_deliveries))
}
pub async fn view(state: &AppState) -> Result<SiteView, ApiError> {
    let auth = public_auth(&*state.config.read().await);
    state.database.site_view(auth).await
}
async fn public(State(state): State<AppState>) -> Result<Json<SiteView>, ApiError> {
    Ok(Json(view(&state).await?))
}

pub(crate) async fn device_catalog(state: &AppState) -> Vec<super::models::PublicDevice> {
    state
        .boards
        .read()
        .await
        .values()
        .map(super::models::PublicDevice::from)
        .collect()
}

async fn devices(State(state): State<AppState>) -> Json<Vec<super::models::PublicDevice>> {
    Json(device_catalog(&state).await)
}
fn validate(s: &SiteSettings) -> Result<(), ApiError> {
    for (text, max) in [
        (&s.name, 80),
        (&s.short_name, 20),
        (&s.tagline, 80),
        (&s.description, 500),
        (&s.support_phone, 40),
        (&s.support_work_hours, 80),
        (&s.operator, 120),
        (&s.address, 300),
        (&s.copyright, 200),
        (&s.icp_number, 64),
        (&s.police_number, 64),
        (&s.maintenance_message, 500),
        (&s.terms_title, 80),
        (&s.privacy_title, 80),
    ] {
        if text.chars().count() > max || text.contains(char::from(0)) {
            return Err(ApiError::bad_request(format!(
                "配置文本不得超过 {max} 个字符或包含非法字符"
            )));
        }
    }
    if s.terms_title.trim().is_empty() || s.privacy_title.trim().is_empty() {
        return Err(ApiError::bad_request("协议和隐私政策标题不能为空"));
    }
    if s.maintenance && s.maintenance_message.trim().is_empty() {
        return Err(ApiError::bad_request("开启维护提示时请填写提示内容"));
    }
    if s.name.trim().is_empty() || s.short_name.trim().is_empty() {
        return Err(ApiError::bad_request("站点名称和简称不能为空"));
    }
    for body in [&s.terms_body, &s.privacy_body] {
        if body.trim().is_empty() || body.len() > 100_000 || body.contains('\0') {
            return Err(ApiError::bad_request("协议正文不能为空，且不超过 100 KB"));
        }
    }
    for value in [&s.logo_url, &s.favicon_url] {
        if !value.is_empty()
            && (!value.starts_with('/')
                || value.starts_with("//")
                || value.contains(['\\', '\r', '\n'])
                || value.len() > 1000)
        {
            return Err(ApiError::bad_request("品牌图片请使用同源的绝对路径"));
        }
    }
    for value in [&s.support_url, &s.icp_url, &s.police_url, &s.github_url] {
        if !value.is_empty() {
            let url = url::Url::parse(value)
                .map_err(|_| ApiError::bad_request("链接必须是 HTTP(S) 地址"))?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || value.len() > 1000
            {
                return Err(ApiError::bad_request("链接必须是无凭据的 HTTP(S) 地址"));
            }
        }
    }
    for email in [&s.support_email, &s.privacy_contact_email] {
        if !email.is_empty() {
            crate::persistence::accounts::normalize_email(email)
                .map_err(|_| ApiError::bad_request("邮箱格式无效"))?;
        }
    }
    Ok(())
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct SavedSite {
    saved: bool,
    revision: i64,
}
async fn update(
    State(state): State<AppState>,
    actor: Option<Extension<CurrentUser>>,
    Json(input): Json<SiteUpdate>,
) -> Result<Json<Value>, ApiError> {
    validate(&input.settings)?;
    let actor = actor.map(|Extension(CurrentUser(user))| user.id);
    let revision = state.database.update_site(input, actor).await?;
    state.admin_events.invalidate(&["site", "legal_history"]);
    Ok(Json(json!(SavedSite {
        saved: true,
        revision
    })))
}
async fn document(
    State(state): State<AppState>,
    Path((kind, version)): Path<(String, i64)>,
) -> Result<Json<LegalDocument>, ApiError> {
    state.database.legal_text(kind, version).await.map(Json)
}
pub async fn history(State(state): State<AppState>) -> Result<Json<Vec<LegalVersion>>, ApiError> {
    state.database.legal_history().await.map(Json)
}
pub async fn mail_deliveries(
    State(state): State<AppState>,
) -> Result<Json<Vec<MailDelivery>>, ApiError> {
    let preview = if state.config.read().await.security.dev_registration_codes {
        state.dev_registration_codes.snapshot().await
    } else {
        Default::default()
    };
    state.database.mail_deliveries(preview).await.map(Json)
}
pub async fn register(
    state: &AppState,
    request: &super::auth::RegisterRequest,
    client: &ClientContext,
    email: &str,
    verified: bool,
) -> Result<crate::persistence::accounts::User, ApiError> {
    let consent = &request.legal;
    if !consent.accepted {
        return Err(ApiError::bad_request("请阅读并同意用户协议和隐私政策"));
    }
    state
        .config
        .read()
        .await
        .security
        .name_policy
        .check_change(&request.username, request.display_name.as_deref(), None)?;
    let display_name =
        crate::security::names::normalize_display_name(request.display_name.as_deref())?;
    let username = crate::persistence::accounts::normalize_username(&request.username)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let hash = crate::persistence::accounts::hash_password_async(request.password.clone()).await?;
    let max_attempts = state
        .config
        .read()
        .await
        .security
        .registration_email_policy
        .max_attempts;
    state
        .database
        .register_account(
            Registration {
                email,
                username,
                display_name,
                hash,
                consent,
                verified,
                challenge: request.email_challenge_id,
                code: request.email_code.as_deref(),
                max_attempts,
            },
            client,
        )
        .await
}

#[derive(schemars::JsonSchema, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MailCredentialUpdates {
    pub username: Option<String>,
    pub password: Option<String>,
    pub clear_username: bool,
    pub clear_password: bool,
}
#[derive(schemars::JsonSchema, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecretUpdates {
    pub mail_credentials:
        std::collections::BTreeMap<crate::security::config::MailProvider, MailCredentialUpdates>,
    pub turnstile_secret: Option<String>,
    pub clear_turnstile_secret: bool,
}
fn update_secret(
    target: &mut Option<String>,
    value: &Option<String>,
    clear: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !(clear && value.as_ref().is_some_and(|s| !s.is_empty())),
        "不能同时设置和清除同一密钥"
    );
    if clear {
        *target = None;
    } else if let Some(value) = value.as_ref().filter(|s| !s.is_empty()) {
        anyhow::ensure!(value.len() <= 4096, "密钥过长");
        *target = Some(value.clone());
    }
    Ok(())
}
impl SecretUpdates {
    pub(crate) fn apply(&self, config: &mut crate::ServerConfig) -> anyhow::Result<()> {
        for (provider, update) in &self.mail_credentials {
            let target = config
                .security
                .mail_credentials
                .entry(*provider)
                .or_default();
            update_secret(
                &mut target.username,
                &update.username,
                update.clear_username,
            )?;
            update_secret(
                &mut target.password,
                &update.password,
                update.clear_password,
            )?;
        }
        update_secret(
            &mut config.security.turnstile_secret,
            &self.turnstile_secret,
            self.clear_turnstile_secret,
        )
    }
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSettingsInput {
    pub revision: i64,
    pub settings: crate::security::config::AccountSettings,
    #[serde(default)]
    pub secret_updates: SecretUpdates,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, schemars::JsonSchema)]
pub struct SiteAuth {
    allow_registration: bool,
    registration_email_verification: bool,
    email_security_available: bool,
    password_reset_available: bool,
}

fn public_auth(config: &crate::ServerConfig) -> SiteAuth {
    let public = config.edition.is_public();
    let email = public && config.security.smtp_available();
    SiteAuth {
        allow_registration: public && config.auth.allow_registration,
        registration_email_verification: public && config.security.registration_email_verification,
        email_security_available: email,
        password_reset_available: email && config.security.password_reset_enabled,
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct AccountSettingsView {
    revision: i64,
    settings: crate::security::config::AccountSettings,
    secrets: SecretStatus,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct SecretStatus {
    mail_credentials:
        std::collections::BTreeMap<crate::security::config::MailProvider, MailCredentialStatus>,
    turnstile_secret: bool,
    mfa_key: bool,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct MailCredentialStatus {
    username: bool,
    password: bool,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct SavedAccountSettings {
    saved: bool,
    revision: i64,
    settings: crate::security::config::AccountSettings,
}

pub async fn account_settings(
    State(state): State<AppState>,
) -> Result<Json<AccountSettingsView>, ApiError> {
    let config = state.config.read().await;
    let record: AccountSettingsRecord = state
        .database
        .record("account-settings")
        .await?
        .ok_or_else(|| ApiError::not_found("账号策略尚未初始化"))?;
    let mail_credentials = crate::security::config::MailProvider::ALL
        .into_iter()
        .map(|provider| {
            let value = config.security.mail_credentials.get(&provider);
            (
                provider,
                MailCredentialStatus {
                    username: value.is_some_and(|value| value.username.is_some()),
                    password: value.is_some_and(|value| value.password.is_some()),
                },
            )
        })
        .collect();
    Ok(Json(AccountSettingsView {
        revision: record.revision,
        settings: crate::security::config::AccountSettings::from_config(&config),
        secrets: SecretStatus {
            mail_credentials,
            turnstile_secret: config.security.turnstile_secret.is_some(),
            mfa_key: config.security.mfa_encryption_key.is_some(),
        },
    }))
}
async fn update_account_settings(
    State(state): State<AppState>,
    Extension(client): Extension<ClientContext>,
    Json(input): Json<AccountSettingsInput>,
) -> Result<Json<SavedAccountSettings>, ApiError> {
    let mut config = state.config.write().await;
    let (next, revision) = state
        .database
        .save_account_settings(input.revision, || {
            let mut next = config.clone();
            input
                .secret_updates
                .apply(&mut next)
                .map_err(|error| ApiError::bad_request(error.to_string()))?;
            input
                .settings
                .apply(&mut next)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
            if next.security.admin_allowed_networks != config.security.admin_allowed_networks
                && !next.security.admin_allowed_networks.is_empty()
            {
                let ip = client
                    .ip
                    .parse::<std::net::IpAddr>()
                    .map_err(|_| ApiError::bad_request("无法确认当前管理员来源 IP"))?;
                if !next.security.admin_allowed_networks.iter().any(|network| {
                    network
                        .parse::<ipnet::IpNet>()
                        .is_ok_and(|network| network.contains(&ip))
                }) {
                    return Err(ApiError::bad_request(
                        "允许的管理网段须包含当前管理员来源，避免锁定后台访问",
                    ));
                }
            }
            Ok(next)
        })
        .await?;
    let settings = crate::security::config::AccountSettings::from_config(&next);
    *config = next;
    drop(config);
    state
        .admin_events
        .invalidate(&["account_settings", "site", "deployment", "mail_deliveries"]);
    Ok(Json(SavedAccountSettings {
        saved: true,
        revision,
        settings,
    }))
}
