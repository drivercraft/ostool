//! Versioned site settings, registration and legal consent.
use super::{Database, accounts::User, sql};
use crate::{
    api::error::ApiError,
    security::{crypto, store::ClientContext},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SiteSettings {
    pub name: String,
    pub short_name: String,
    pub tagline: String,
    pub description: String,
    pub logo_url: String,
    pub favicon_url: String,
    pub support_email: String,
    pub support_phone: String,
    #[serde(default)]
    pub support_work_hours: String,
    #[serde(default)]
    pub privacy_contact_email: String,
    pub support_url: String,
    pub operator: String,
    pub address: String,
    pub copyright: String,
    pub icp_number: String,
    pub icp_url: String,
    pub police_number: String,
    pub police_url: String,
    pub github_url: String,
    pub maintenance: bool,
    pub maintenance_message: String,
    pub terms_title: String,
    pub terms_body: String,
    pub privacy_title: String,
    pub privacy_body: String,
}
impl Default for SiteSettings {
    fn default() -> Self {
        Self {
        name:"OSTOOL 开发板共享管理平台".into(),short_name:"OSTOOL".into(),tagline:"开发板共享管理平台".into(),
        description:"为嵌入式团队打造的开发板协作平台。".into(),
        logo_url:String::new(),favicon_url:String::new(),support_email:String::new(),
        support_phone:String::new(),support_work_hours:"工作日 09:00–18:00".into(),privacy_contact_email:String::new(),support_url:String::new(),operator:String::new(),address:String::new(),
        copyright:"ostool. Built for hardware teams.".into(),icp_number:String::new(),icp_url:String::new(),
        police_number:String::new(),police_url:String::new(),github_url:"https://github.com/drivercraft/ostool".into(),
        maintenance:false,maintenance_message:"系统正在维护，部分服务可能暂时不可用。".into(),
        terms_title:"用户协议".into(),
        terms_body:"本平台提供开发板访问、串口调试和租赁申请服务。\n请使用真实可联系的邮箱注册，妥善保管密码、验证器和访问令牌。不得共享他人的凭据或访问未获分配的开发板。\n使用开发板时应遵守运营者公布的使用规则与租赁时段，不得执行破坏设备、攻击网络或侵害他人权益的操作。\n维护、网络和硬件故障可能影响使用。遇到故障或账号问题，请通过站点公布的联系方式联系运营者。".into(),
        privacy_title:"隐私政策".into(),
        privacy_body:"本平台为账号管理保存用户名、邮箱、显示名称和密码摘要，不保存明文密码。\n为验证登录和排查异常，平台处理登录时间、来源 IP、浏览器标识、安全事件及操作审计。租赁记录用于开发板分配与使用管理。\n人机验证、邮箱验证和双重验证所需的证明会设置有效期；验证码不以明文保存，验证器密钥加密保存。浏览器会使用必要的登录 Cookie 和界面偏好存储。\n数据由本站运营者管理。请通过站点公布的联系方式咨询数据访问、更正及删除事宜。".into(),
    }
    }
}
#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
pub struct SiteView {
    pub revision: i64,
    pub terms_version: i64,
    pub privacy_version: i64,
    pub terms_published_at: chrono::DateTime<chrono::Utc>,
    pub privacy_published_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub settings: SiteSettings,
    pub auth: crate::api::site::SiteAuth,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteUpdate {
    pub revision: i64,
    pub settings: SiteSettings,
}
#[derive(schemars::JsonSchema, Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LegalConsent {
    pub accepted: bool,
    pub terms_version: i64,
    pub privacy_version: i64,
}

pub(crate) struct Registration<'a> {
    pub email: &'a str,
    pub username: String,
    pub display_name: Option<String>,
    pub hash: String,
    pub consent: &'a LegalConsent,
    pub verified: bool,
    pub challenge: Option<Uuid>,
    pub code: Option<&'a str>,
    pub max_attempts: u32,
}
// Business secrets use authenticated encryption with provider-specific contexts.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSecrets {
    pub mail_credentials: std::collections::BTreeMap<
        crate::security::config::MailProvider,
        crate::security::config::MailCredentials,
    >,
    pub turnstile_secret: Option<String>,
}
fn transform_secret(
    config: &crate::ServerConfig,
    context: &str,
    value: &Option<String>,
    encrypt: bool,
) -> anyhow::Result<Option<String>> {
    value
        .as_ref()
        .map(|value| {
            let key = config
                .security
                .mfa_encryption_key
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("敏感配置需要部署主加密密钥"))?;
            if encrypt {
                crypto::seal(key, context, value.as_bytes())
            } else {
                Ok(String::from_utf8(crypto::open(key, context, value)?)?)
            }
        })
        .transpose()
}
impl AccountSecrets {
    fn transform(
        config: &crate::ServerConfig,
        credentials: &std::collections::BTreeMap<
            crate::security::config::MailProvider,
            crate::security::config::MailCredentials,
        >,
        encrypt: bool,
    ) -> anyhow::Result<
        std::collections::BTreeMap<
            crate::security::config::MailProvider,
            crate::security::config::MailCredentials,
        >,
    > {
        credentials
            .iter()
            .map(|(provider, credentials)| {
                Ok((
                    *provider,
                    crate::security::config::MailCredentials {
                        username: transform_secret(
                            config,
                            &format!("account-settings:{}:username", provider.key()),
                            &credentials.username,
                            encrypt,
                        )?,
                        password: transform_secret(
                            config,
                            &format!("account-settings:{}:password", provider.key()),
                            &credentials.password,
                            encrypt,
                        )?,
                    },
                ))
            })
            .collect()
    }
    fn from_config(config: &crate::ServerConfig) -> anyhow::Result<Self> {
        Ok(Self {
            mail_credentials: Self::transform(config, &config.security.mail_credentials, true)?,
            turnstile_secret: transform_secret(
                config,
                "account-settings:turnstile_secret",
                &config.security.turnstile_secret,
                true,
            )?,
        })
    }
    fn apply(&self, config: &mut crate::ServerConfig) -> anyhow::Result<()> {
        config.security.mail_credentials = Self::transform(config, &self.mail_credentials, false)?;
        config.security.turnstile_secret = transform_secret(
            config,
            "account-settings:turnstile_secret",
            &self.turnstile_secret,
            false,
        )?;
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSettingsRecord {
    pub secrets: AccountSecrets,
    pub revision: i64,
    pub settings: crate::security::config::AccountSettings,
}
pub async fn load_account_settings(
    database: &crate::persistence::Database,
    config: &mut crate::ServerConfig,
) -> anyhow::Result<()> {
    let stored = if let Some(stored) = database
        .record::<AccountSettingsRecord>("account-settings")
        .await?
    {
        stored
    } else {
        let initial = AccountSettingsRecord {
            secrets: AccountSecrets::from_config(config)?,
            revision: 1,
            settings: crate::security::config::AccountSettings::from_config(config),
        };
        initial.settings.apply(config)?;
        database
            .initialize_record("account-settings", &initial)
            .await?
    };
    stored.secrets.apply(config)?;
    stored.settings.apply(config)
}
#[derive(Serialize, sqlx::FromRow, schemars::JsonSchema)]
pub struct LegalVersion {
    kind: String,
    version: i64,
    title: String,
    content_hash: String,
    published_at: chrono::DateTime<chrono::Utc>,
}
#[derive(Serialize, sqlx::FromRow, schemars::JsonSchema)]
pub struct LegalDocument {
    #[sqlx(flatten)]
    #[serde(flatten)]
    version: LegalVersion,
    body: String,
}
#[derive(Serialize, schemars::JsonSchema)]
pub struct MailDelivery {
    id: Uuid,
    purpose: String,
    recipient_email: String,
    transport: String,
    status: String,
    error_code: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
    completed_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    development_code: Option<DevelopmentCode>,
}
#[derive(Serialize, schemars::JsonSchema)]
struct DevelopmentCode {
    value: String,
    expires_at: chrono::DateTime<chrono::Utc>,
}

impl Database {
    pub(crate) async fn initialize_site(&self) -> anyhow::Result<()> {
        let settings = SiteSettings::default();
        let mut tx = self.begin().await?;
        tx.query(sql::site::INITIALIZE_SITE)
            .bind(serde_json::to_value(&settings)?)
            .execute()
            .await?;
        for (kind, title, body) in [
            ("terms", &settings.terms_title, &settings.terms_body),
            ("privacy", &settings.privacy_title, &settings.privacy_body),
        ] {
            tx.query(sql::site::INITIALIZE_LEGAL)
                .bind(kind)
                .bind(title)
                .bind(body)
                .bind(crypto::hash(&format!("{title}\n{body}")))
                .execute()
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn site_view(
        &self,
        auth: crate::api::site::SiteAuth,
    ) -> Result<SiteView, ApiError> {
        let row = self.query(sql::site::SITE).fetch_one().await?;
        Ok(SiteView {
            revision: row.try_get("revision")?,
            terms_version: row.try_get("terms_version")?,
            privacy_version: row.try_get("privacy_version")?,
            terms_published_at: row.try_get("terms_published_at")?,
            privacy_published_at: row.try_get("privacy_published_at")?,
            updated_at: row.try_get("updated_at")?,
            settings: serde_json::from_value(row.try_get("content")?)
                .map_err(anyhow::Error::from)?,
            auth,
        })
    }
    pub(crate) async fn update_site(
        &self,
        input: SiteUpdate,
        actor: Option<Uuid>,
    ) -> Result<i64, ApiError> {
        let mut tx = self.begin().await?;
        let row = tx.query(sql::site::SITE_FOR_UPDATE).fetch_one().await?;
        if input.revision != row.try_get::<i64, _>("revision")? {
            return Err(ApiError::revision_conflict("site_revision_conflict"));
        }
        let old: SiteSettings =
            serde_json::from_value(row.try_get("content")?).map_err(anyhow::Error::from)?;
        for (kind, title, body, old_title, old_body) in [
            (
                "terms",
                &input.settings.terms_title,
                &input.settings.terms_body,
                &old.terms_title,
                &old.terms_body,
            ),
            (
                "privacy",
                &input.settings.privacy_title,
                &input.settings.privacy_body,
                &old.privacy_title,
                &old.privacy_body,
            ),
        ] {
            if title != old_title || body != old_body {
                tx.query(sql::site::PUBLISH)
                    .bind(kind)
                    .bind(title)
                    .bind(body)
                    .bind(crypto::hash(&format!("{title}\n{body}")))
                    .bind(actor)
                    .execute()
                    .await?;
            }
        }
        tx.query(sql::site::UPDATE_SITE)
            .bind(serde_json::to_value(input.settings).map_err(anyhow::Error::from)?)
            .bind(actor)
            .execute()
            .await?;
        tx.commit().await?;
        Ok(input.revision + 1)
    }
    pub(crate) async fn legal_text(
        &self,
        kind: String,
        version: i64,
    ) -> Result<LegalDocument, ApiError> {
        self.query(sql::site::LEGAL_TEXT)
            .bind(kind)
            .bind(version)
            .typed_optional()
            .await?
            .ok_or_else(|| ApiError::not_found("文档版本不存在"))
    }
    pub(crate) async fn legal_history(&self) -> Result<Vec<LegalVersion>, ApiError> {
        Ok(self.query(sql::site::LEGAL_HISTORY).typed_all().await?)
    }
    pub(crate) async fn mail_deliveries(
        &self,
        preview: std::collections::BTreeMap<Uuid, String>,
    ) -> Result<Vec<MailDelivery>, ApiError> {
        let rows = self.query(sql::site::DELIVERIES).fetch_all().await?;
        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let code = row
                .try_get::<Option<Uuid>, _>("active_challenge")?
                .and_then(|id| preview.get(&id));
            result.push(MailDelivery {
                id: row.try_get("id")?,
                purpose: row.try_get("purpose")?,
                recipient_email: row.try_get("recipient_email")?,
                transport: row.try_get("transport")?,
                status: row.try_get("status")?,
                error_code: row.try_get("error_code")?,
                created_at: row.try_get("created_at")?,
                completed_at: row.try_get("completed_at")?,
                development_code: if let Some(value) = code {
                    Some(DevelopmentCode {
                        value: value.clone(),
                        expires_at: row.try_get("expires_at")?,
                    })
                } else {
                    None
                },
            });
        }
        Ok(result)
    }
    pub(crate) async fn register_account(
        &self,
        registration: Registration<'_>,
        client: &ClientContext,
    ) -> Result<User, ApiError> {
        let Registration {
            email,
            username,
            display_name,
            hash,
            consent,
            verified,
            challenge,
            code,
            max_attempts,
        } = registration;
        let mut tx = self.begin().await?;
        tx.query(sql::site::LOCK_SITE).fetch_one().await?;
        for (kind, version) in [
            ("terms", consent.terms_version),
            ("privacy", consent.privacy_version),
        ] {
            let latest: i64 = tx
                .query(sql::site::LATEST_VERSION)
                .bind(kind)
                .scalar_one()
                .await?;
            if latest != version {
                return Err(ApiError::new(
                    axum::http::StatusCode::CONFLICT,
                    "legal_changed",
                    "协议已更新，请重新阅读并同意后注册",
                ));
            }
        }
        if verified {
            super::mail::consume_registration(&mut tx, email, challenge, code, max_attempts)
                .await?;
        }
        let user: Uuid = tx
            .query(sql::site::REGISTER_USER)
            .bind(email)
            .bind(hash)
            .bind(display_name)
            .bind(verified)
            .bind(username)
            .scalar_one()
            .await
            .map_err(|error| {
                if error
                    .as_database_error()
                    .is_some_and(|error| error.is_unique_violation())
                {
                    ApiError::conflict("用户名或邮箱已被使用")
                } else {
                    log::error!("registration failed: {error}");
                    ApiError::service_unavailable("注册服务暂时不可用")
                }
            })?;
        for (kind, version) in [
            ("terms", consent.terms_version),
            ("privacy", consent.privacy_version),
        ] {
            tx.query(sql::site::RECORD_CONSENT)
                .bind(user)
                .bind(kind)
                .bind(version)
                .bind(crypto::hash(&client.ip))
                .bind(crypto::hash(&client.user_agent))
                .execute()
                .await?;
        }
        tx.commit().await?;
        self.user_by_id(user)
            .await?
            .ok_or_else(|| ApiError::unauthorized("账号状态已变化"))
    }

    pub(crate) async fn save_account_settings(
        &self,
        revision: i64,
        build: impl FnOnce() -> Result<crate::ServerConfig, ApiError>,
    ) -> Result<(crate::ServerConfig, i64), ApiError> {
        let mut tx = self.begin().await?;
        let payload: Value = tx.query(sql::site::ACCOUNT_SETTINGS).scalar_one().await?;
        let current: AccountSettingsRecord =
            serde_json::from_value(payload).map_err(anyhow::Error::from)?;
        if current.revision != revision {
            return Err(ApiError::revision_conflict(
                "account_settings_revision_conflict",
            ));
        }
        // Stale drafts must be rejected before applying secret updates.
        let next = build()?;
        let saved = AccountSettingsRecord {
            secrets: AccountSecrets::from_config(&next)
                .map_err(|error| ApiError::bad_request(error.to_string()))?,
            revision: current.revision + 1,
            settings: crate::security::config::AccountSettings::from_config(&next),
        };
        tx.query(sql::site::SAVE_ACCOUNT_SETTINGS)
            .bind(serde_json::to_value(&saved).map_err(anyhow::Error::from)?)
            .execute()
            .await?;
        tx.commit().await?;
        Ok((next, saved.revision))
    }
}
