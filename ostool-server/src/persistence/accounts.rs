//! Authentication and account repository for Lab.
use anyhow::{Context, bail};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use chrono::{DateTime, Utc};
use rand::RngCore;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Database, sql};
use crate::{api::error::ApiError, config::AuthConfig, security::store::ClientContext};

#[derive(Debug, Clone)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    pub display_name: Option<String>,
    pub is_admin: bool,
    pub security_version: i64,
}

#[derive(Debug, Clone)]
pub struct AccessGrant {
    pub session_id: Uuid,
    pub user: User,
    pub access_token: String,
    pub refresh_token: String,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_expires_at: DateTime<Utc>,
    pub scope: String,
}

#[derive(Clone, Debug)]
pub struct Credential {
    pub user: User,
    pub session_id: Option<Uuid>,
    pub client_id: String,
    pub scope: String,
    pub step_up_until: Option<DateTime<Utc>>,
    pub token_hash: String,
}

#[derive(Debug, Clone)]
pub enum DevicePoll {
    Pending,
    Authorized(Box<AccessGrant>),
    Denied,
    Expired,
}

#[derive(Debug, Clone)]
pub struct PersonalAccessToken {
    pub id: Uuid,
    pub token: String,
    pub name: String,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(schemars::JsonSchema, serde::Serialize, sqlx::FromRow)]
#[schemars(rename = "PersonalTokenSummary")]
pub(crate) struct TokenSummary {
    id: Uuid,
    name: String,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

pub(crate) fn db_error(error: sqlx::Error) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation())
    {
        return ApiError::conflict("该邮箱已被使用");
    }
    log::error!("account database operation failed: {error}");
    ApiError::service_unavailable("账号数据库暂时不可用")
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub(crate) struct AccountSummary {
    active: i64,
    scheduled: i64,
    pending: i64,
}

impl Database {
    pub(crate) async fn has_mfa(&self, user: Uuid) -> Result<bool, sqlx::Error> {
        self.query(sql::accounts::HAS_MFA)
            .bind(user)
            .scalar_one()
            .await
    }

    pub(crate) async fn session_access(
        &self,
        user: Uuid,
        session: &str,
    ) -> Result<bool, sqlx::Error> {
        self.query(sql::accounts::SESSION_ACCESS)
            .bind(session)
            .bind(user)
            .scalar_one()
            .await
    }

    pub(crate) async fn owned_job_sessions(
        &self,
        user: Uuid,
        sessions: Vec<&str>,
    ) -> Result<std::collections::BTreeSet<String>, sqlx::Error> {
        let owned = self
            .query(sql::accounts::OWNED_JOBS)
            .bind(user)
            .bind_strings(sessions)
            .scalar_all::<String>()
            .await?;
        Ok(owned.into_iter().collect())
    }

    pub(crate) async fn device_code_status(
        &self,
        code: &str,
    ) -> Result<Option<(bool, DateTime<Utc>)>, sqlx::Error> {
        let Some(row) = self
            .query(sql::accounts::DEVICE_CODE)
            .bind(code.to_uppercase())
            .fetch_optional()
            .await?
        else {
            return Ok(None);
        };
        let authorized = row
            .try_get::<Option<DateTime<Utc>>, _>("authorized_at")?
            .is_some();
        Ok(Some((authorized, row.try_get("expires_at")?)))
    }

    pub(crate) async fn account_totals(
        &self,
        user: Uuid,
    ) -> Result<sqlx::types::Json<AccountSummary>, sqlx::Error> {
        self.query(sql::accounts::ACCOUNT_TOTALS)
            .bind(user)
            .scalar_one()
            .await
    }
    pub(crate) async fn update_profile(
        &self,
        user: Uuid,
        email: String,
        display_name: Option<String>,
        password: Option<String>,
        names: &crate::security::names::NamePolicy,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await.map_err(db_error)?;
        let current = tx
            .query(sql::accounts::PROFILE)
            .bind(user)
            .fetch_optional()
            .await
            .map_err(db_error)?
            .ok_or_else(|| ApiError::unauthorized("账号不可用"))?;
        let current_username: String = current.try_get("username").map_err(db_error)?;
        let current_name: Option<String> = current.try_get("display_name").map_err(db_error)?;
        names.check_change(
            &current_username,
            display_name.as_deref(),
            Some((&current_username, current_name.as_deref())),
        )?;
        if email != current.try_get::<String, _>("email").map_err(db_error)? {
            let hash = current
                .try_get::<String, _>("password_hash")
                .map_err(db_error)?;
            let password = password.unwrap_or_default();
            if password.len() > 1024
                || !verify_password_async(password, hash)
                    .await
                    .map_err(ApiError::from)?
            {
                return Err(ApiError::bad_request("修改邮箱需要正确的当前密码"));
            }
        }
        tx.query(sql::accounts::UPDATE_PROFILE)
            .bind(user)
            .bind(email)
            .bind(display_name)
            .execute()
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(())
    }
    pub(crate) async fn change_password(
        &self,
        user: Uuid,
        current_password: String,
        new_password: String,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await.map_err(db_error)?;
        let hash: String = tx
            .query(sql::accounts::PASSWORD)
            .bind(user)
            .scalar_one()
            .await
            .map_err(db_error)?;
        if !verify_password_async(current_password, hash)
            .await
            .map_err(ApiError::from)?
        {
            return Err(ApiError::bad_request("当前密码不正确"));
        }
        let new_hash = hash_password_async(new_password)
            .await
            .map_err(ApiError::from)?;
        tx.query(sql::accounts::CHANGE_PASSWORD)
            .bind(user)
            .bind(new_hash)
            .execute()
            .await
            .map_err(db_error)?;
        tx.query(sql::accounts::REVOKE_LOGINS)
            .bind(user)
            .execute()
            .await
            .map_err(db_error)?;
        tx.query(sql::accounts::DELETE_TOKENS)
            .bind(user)
            .execute()
            .await
            .map_err(db_error)?;
        tx.query(sql::accounts::DELETE_CODES)
            .bind(user)
            .execute()
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(())
    }

    pub(crate) async fn token_summaries(
        &self,
        user: Uuid,
    ) -> Result<Vec<TokenSummary>, sqlx::Error> {
        self.query(sql::accounts::TOKENS)
            .bind(user)
            .typed_all()
            .await
    }

    pub async fn bootstrap_admin(&self, auth: &AuthConfig) -> anyhow::Result<()> {
        let Some((email, password)) = auth.bootstrap_credentials()? else {
            return Ok(());
        };
        let email = normalize_email(email)?;
        let exists: bool = self
            .query(sql::credentials::EMAIL_TAKEN)
            .bind(&email)
            .scalar_one()
            .await?;
        if !exists {
            self.create_user(
                auth.bootstrap_admin_username.as_deref().unwrap_or("admin"),
                &email,
                password,
                Some("Administrator"),
                true,
            )
            .await?;
        }
        Ok(())
    }

    pub async fn create_user(
        &self,
        username: &str,
        email: &str,
        password: &str,
        display_name: Option<&str>,
        is_admin: bool,
    ) -> anyhow::Result<User> {
        let username = normalize_username(username)?;
        let email = normalize_email(email)?;
        crate::security::crypto::validate_password(password)?;
        let password_hash = hash_password_async(password.to_owned()).await?;
        let row = self
            .query(sql::credentials::CREATE_USER)
            .bind(email)
            .bind(password_hash)
            .bind(display_name)
            .bind(is_admin)
            .bind(username)
            .fetch_one()
            .await
            .context("failed to create user")?;
        Ok(user_from_row(&row))
    }

    pub async fn find_user(&self, email: &str) -> anyhow::Result<Option<User>> {
        let email = normalize_email(email)?;
        let row = self
            .query(sql::credentials::USER_BY_EMAIL)
            .bind(email)
            .fetch_optional()
            .await
            .context("failed to query user")?;
        Ok(row.as_ref().map(user_from_row))
    }

    pub async fn user_by_id(&self, id: Uuid) -> anyhow::Result<Option<User>> {
        let row = self
            .query(sql::credentials::USER_BY_ID)
            .bind(id)
            .fetch_optional()
            .await
            .context("failed to query user")?;
        Ok(row.as_ref().map(user_from_row))
    }

    pub async fn login_subject(&self, identifier: &str) -> anyhow::Result<String> {
        let identifier = identifier.trim().to_lowercase();
        let id: Option<Uuid> = self
            .query(sql::credentials::FIND_LOGIN)
            .bind(&identifier)
            .scalar_optional()
            .await?;
        Ok(id.map_or_else(
            || format!("identifier:{identifier}"),
            |id| format!("user:{id}"),
        ))
    }

    pub async fn authenticate_password(
        &self,
        email: &str,
        password: &str,
    ) -> anyhow::Result<Option<User>> {
        const DUMMY: &str = "$argon2id$v=19$m=19456,p=1,t=2$JQJyPZZI+mzpA7cCcrNBZg$vJ/LwJ+M2FACLdPhhSHhklaajIlQueOj55VYf7nL604";
        if password.len() > 1024 {
            return Ok(None);
        }
        let identifier = email.trim().to_lowercase();
        let row = self
            .query(sql::credentials::LOGIN_USER)
            .bind(identifier)
            .fetch_optional()
            .await?;
        let hash = row
            .as_ref()
            .map(|row| row.try_get::<String, _>("password_hash"))
            .transpose()?
            .unwrap_or_else(|| DUMMY.into());
        let valid = verify_password_async(password.to_owned(), hash).await?;
        Ok(if valid {
            row.as_ref().map(user_from_row)
        } else {
            None
        })
    }

    pub async fn issue_grant(
        &self,
        user: User,
        client_id: &str,
        scope: &str,
        auth: &AuthConfig,
    ) -> anyhow::Result<AccessGrant> {
        self.issue_grant_with_context(user, client_id, scope, auth, None)
            .await
    }

    pub(crate) async fn issue_grant_with_context(
        &self,
        user: User,
        client_id: &str,
        scope: &str,
        auth: &AuthConfig,
        client: Option<&ClientContext>,
    ) -> anyhow::Result<AccessGrant> {
        anyhow::ensure!(
            (1..=100).contains(&auth.max_active_sessions),
            "invalid session limit"
        );
        let access_token = random_token();
        let refresh_token = random_token();
        let now = Utc::now();
        let access_expires_at = now + chrono::Duration::seconds(auth.access_token_ttl_secs as i64);
        let refresh_expires_at =
            now + chrono::Duration::seconds(auth.refresh_token_ttl_secs as i64);
        let mut tx = self.begin().await?;
        let exists: Option<Uuid> = tx
            .query(sql::credentials::LOCK_LOGIN)
            .bind(user.id)
            .bind(user.security_version)
            .scalar_optional()
            .await?;
        anyhow::ensure!(
            exists.is_some(),
            "credentials changed during authentication"
        );
        tx.query(sql::credentials::REVOKE_CLIENT)
            .bind(user.id)
            .bind(client_id)
            .bind((auth.max_active_sessions - 1) as i64)
            .execute()
            .await?;
        let session_id: Uuid = tx
            .query(sql::credentials::ISSUE_GRANT)
            .bind(user.id)
            .bind(client_id)
            .bind(scope)
            .bind(token_hash(&access_token))
            .bind(token_hash(&refresh_token))
            .bind(access_expires_at)
            .bind(refresh_expires_at)
            .bind(user.security_version)
            .scalar_one()
            .await?;
        // Browser login metadata and session rotation must succeed together.
        if let Some(client) = client {
            tx.query(sql::sessions::LOGIN_META)
                .bind(user.id)
                .bind(&client.ip)
                .execute()
                .await?;
            tx.query(sql::sessions::SESSION_META)
                .bind(session_id)
                .bind(&client.ip)
                .bind(&client.user_agent)
                .execute()
                .await?;
        }
        tx.commit().await?;
        Ok(AccessGrant {
            session_id,
            user,
            access_token,
            refresh_token,
            access_expires_at,
            refresh_expires_at,
            scope: scope.to_owned(),
        })
    }

    pub async fn authenticate_token(&self, token: &str) -> anyhow::Result<Option<User>> {
        Ok(self
            .authenticate_credential(token)
            .await?
            .map(|credential| credential.user))
    }

    pub async fn authenticate_credential(&self, token: &str) -> anyhow::Result<Option<Credential>> {
        if token.len() > 256 {
            return Ok(None);
        }
        let row = self
            .query(sql::credentials::CREDENTIAL)
            .bind(token_hash(token))
            .fetch_optional()
            .await?;
        let Some(row) = row else { return Ok(None) };
        let session_id: Option<Uuid> = row.try_get("session_id")?;
        if let Some(id) = session_id {
            self.query(sql::credentials::TOUCH_LOGIN)
                .bind(id)
                .execute()
                .await?;
        }
        if session_id.is_none() {
            self.query(sql::credentials::TOUCH_PAT)
                .bind(token_hash(token))
                .execute()
                .await?;
        }
        Ok(Some(Credential {
            user: user_from_row(&row),
            session_id,
            client_id: row.try_get("client_id")?,
            scope: row.try_get("scope")?,
            step_up_until: row.try_get("step_up_until")?,
            token_hash: token_hash(token),
        }))
    }

    pub async fn credential_active(&self, credential: &Credential) -> anyhow::Result<bool> {
        if let Some(session) = credential.session_id {
            // A rotated family keeps an established socket alive only while its
            // current access grant is valid. An unrefreshed expired token must not
            // become a day-long credential merely by holding a WebSocket open.
            Ok(self
                .query(sql::credentials::VALID_GRANT)
                .bind(session)
                .scalar_one()
                .await?)
        } else {
            Ok(self
                .query(sql::credentials::VALID_PAT)
                .bind(&credential.token_hash)
                .scalar_one()
                .await?)
        }
    }

    pub async fn create_personal_access_token(
        &self,
        user_id: Uuid,
        name: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> anyhow::Result<PersonalAccessToken> {
        let expires_at =
            Some(expires_at.unwrap_or_else(|| Utc::now() + chrono::Duration::days(90)));
        let name = name.trim();
        if name.is_empty() || name.len() > 120 {
            bail!("personal access token name must contain 1 to 120 characters");
        }
        let token = format!("ostool_pat_{}", random_token());
        let row = self
            .query(sql::credentials::CREATE_TOKEN)
            .bind(user_id)
            .bind(token_hash(&token))
            .bind(name)
            .bind(expires_at)
            .fetch_one()
            .await
            .context("failed to create personal access token")?;
        Ok(PersonalAccessToken {
            id: row.try_get("id")?,
            token,
            name: name.to_string(),
            expires_at,
        })
    }

    pub async fn revoke_personal_access_token(
        &self,
        user_id: Uuid,
        id: Uuid,
    ) -> anyhow::Result<bool> {
        let result = self
            .query(sql::credentials::DELETE_TOKEN)
            .bind(id)
            .bind(user_id)
            .execute()
            .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn refresh(
        &self,
        token: &str,
        auth: &AuthConfig,
    ) -> anyhow::Result<Option<AccessGrant>> {
        self.refresh_for_client(token, auth, None).await
    }

    pub async fn refresh_for_client(
        &self,
        token: &str,
        auth: &AuthConfig,
        client: Option<&str>,
    ) -> anyhow::Result<Option<AccessGrant>> {
        let mut tx = self.begin().await?;
        let owner: Option<Uuid> = tx
            .query(sql::credentials::REFRESH_OWNER)
            .bind(token_hash(token))
            .scalar_optional()
            .await?;
        let Some(owner) = owner else { return Ok(None) };
        let alive: Option<Uuid> = tx
            .query(sql::credentials::ACTIVE_USER)
            .bind(owner)
            .scalar_optional()
            .await?;
        if alive.is_none() {
            return Ok(None);
        }
        let row = tx
            .query(sql::credentials::REFRESH_SESSION)
            .bind(token_hash(token))
            .fetch_optional()
            .await?;
        let Some(row) = row else { return Ok(None) };
        if client.is_some_and(|client| {
            row.try_get::<String, _>("client_id")
                .is_ok_and(|value| value != client)
        }) {
            return Ok(None);
        }
        let family: Uuid = row.try_get("family_id")?;
        if row
            .try_get::<Option<DateTime<Utc>>, _>("revoked_at")?
            .is_some()
        {
            Self::revoke_family(&mut tx, owner, family).await?;
            tx.commit().await?;
            return Ok(None);
        }
        let now = Utc::now();
        if row.try_get::<DateTime<Utc>, _>("refresh_expires_at")? <= now
            || row.try_get::<DateTime<Utc>, _>("absolute_expires_at")? <= now
            || row.try_get::<DateTime<Utc>, _>("last_seen_at")? < now - chrono::Duration::days(1)
            || row.try_get::<i64, _>("security_version")?
                != row.try_get::<i64, _>("current_version")?
        {
            return Ok(None);
        }
        let user = User {
            id: row.try_get("user_id")?,
            username: row.try_get("username")?,
            email: row.try_get("email")?,
            display_name: row.try_get("display_name")?,
            is_admin: row.try_get("is_admin")?,
            security_version: row.try_get("current_version")?,
        };
        let scope: String = row.try_get("scope")?;
        let access_token = random_token();
        let refresh_token = random_token();
        let access_expires_at = now + chrono::Duration::seconds(auth.access_token_ttl_secs as i64);
        let refresh_expires_at: DateTime<Utc> = row.try_get("absolute_expires_at")?;
        tx.query(sql::credentials::REVOKE)
            .bind(row.try_get::<Uuid, _>("id")?)
            .execute()
            .await?;
        let session_id: Uuid = tx
            .query(sql::credentials::ROTATE)
            .bind(token_hash(&access_token))
            .bind(token_hash(&refresh_token))
            .bind(access_expires_at)
            .bind(row.try_get::<Uuid, _>("id")?)
            .scalar_one()
            .await?;
        tx.query(sql::credentials::SET_REFRESHED)
            .bind(session_id)
            .execute()
            .await?;
        tx.commit().await?;
        Ok(Some(AccessGrant {
            session_id,
            user,
            scope,
            access_token,
            refresh_token,
            access_expires_at,
            refresh_expires_at,
        }))
    }

    /// The caller holds the owner's row lock, shared with grant issuance and rotation.
    pub(crate) async fn revoke_family(
        tx: &mut ostool_service::persistence::query::Transaction,
        user: Uuid,
        family: Uuid,
    ) -> Result<(), sqlx::Error> {
        tx.query(sql::credentials::REVOKE_FAMILY)
            .bind(user)
            .bind(family)
            .execute()
            .await?;
        Ok(())
    }

    pub async fn revoke_refresh(&self, token: &str) -> anyhow::Result<()> {
        let mut tx = self.begin().await?;
        // Issue and refresh take the same owner lock. Run the update as a
        // separate statement so it sees any rotation committed while waiting.
        let session: Option<(Uuid, Uuid)> = tx
            .query(sql::credentials::REFRESH_FAMILY)
            .bind(token_hash(token))
            .typed_optional()
            .await?;
        if let Some((user, family)) = session {
            Self::revoke_family(&mut tx, user, family)
                .await
                .context("failed to revoke OAuth session")?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn refresh_owner(&self, token: &str) -> anyhow::Result<Option<User>> {
        let id: Option<Uuid> = self
            .query(sql::credentials::TOKEN_USER)
            .bind(token_hash(token))
            .scalar_optional()
            .await?;
        match id {
            Some(id) => self.user_by_id(id).await,
            None => Ok(None),
        }
    }

    pub async fn create_device_code(
        &self,
        client_id: &str,
        scope: &str,
        auth: &AuthConfig,
    ) -> anyhow::Result<(String, String, DateTime<Utc>, u64)> {
        let device_code = random_token();
        let user_code = format!(
            "{}-{}",
            &random_token()[..4].to_uppercase(),
            &random_token()[..4].to_uppercase()
        );
        let expires_at =
            Utc::now() + chrono::Duration::seconds(auth.device_code_ttl_secs.max(60) as i64);
        self.query(sql::credentials::CREATE_DEVICE_CODE)
            .bind(token_hash(&device_code))
            .bind(&user_code)
            .bind(client_id)
            .bind(scope)
            .bind(expires_at)
            .execute()
            .await
            .context("failed to create device code")?;
        Ok((device_code, user_code, expires_at, 5))
    }

    pub async fn authorize_device_code(
        &self,
        user_code: &str,
        user_id: Uuid,
    ) -> anyhow::Result<bool> {
        let result = self
            .query(sql::credentials::AUTHORIZE_DEVICE)
            .bind(user_id)
            .bind(user_code.trim().to_uppercase())
            .execute()
            .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn poll_device_code(
        &self,
        device_code: &str,
        auth: &AuthConfig,
    ) -> anyhow::Result<DevicePoll> {
        let row = self
            .query(sql::credentials::POLL_DEVICE)
            .bind(token_hash(device_code))
            .fetch_optional()
            .await?;
        let Some(row) = row else {
            return Ok(DevicePoll::Expired);
        };
        let expires_at: DateTime<Utc> = row.try_get("expires_at")?;
        if expires_at <= Utc::now() {
            return Ok(DevicePoll::Expired);
        }
        if row
            .try_get::<Option<DateTime<Utc>>, _>("denied_at")?
            .is_some()
        {
            return Ok(DevicePoll::Denied);
        }
        if row
            .try_get::<Option<DateTime<Utc>>, _>("consumed_at")?
            .is_some()
        {
            return Ok(DevicePoll::Expired);
        }
        let Some(user_id) = row.try_get::<Option<Uuid>, _>("uid")? else {
            return Ok(DevicePoll::Pending);
        };
        let consumed = self
            .query(sql::credentials::CONSUME_DEVICE)
            .bind(token_hash(device_code))
            .execute()
            .await?;
        if consumed.rows_affected() != 1 {
            return Ok(DevicePoll::Expired);
        }
        let user = User {
            id: user_id,
            username: row.try_get("username")?,
            email: row.try_get("email")?,
            display_name: row.try_get("display_name")?,
            is_admin: row.try_get("is_admin")?,
            security_version: row.try_get("security_version")?,
        };
        let scope: String = row.try_get("scope")?;
        Ok(DevicePoll::Authorized(Box::new(
            self.issue_grant(user, &row.try_get::<String, _>("client_id")?, &scope, auth)
                .await?,
        )))
    }
}

fn user_from_row(row: &ostool_service::persistence::query::Record) -> User {
    User {
        id: row.try_get("id").expect("user id"),
        username: row.try_get("username").expect("username"),
        email: row.try_get("email").expect("user email"),
        display_name: row.try_get("display_name").ok(),
        is_admin: row.try_get("is_admin").unwrap_or(false),
        security_version: row
            .try_get("security_version")
            .expect("user security version"),
    }
}

pub fn normalize_username(value: &str) -> anyhow::Result<String> {
    let value = value.trim().to_ascii_lowercase();
    anyhow::ensure!(
        (3..=40).contains(&value.len())
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            && value.as_bytes()[0].is_ascii_alphanumeric(),
        "用户名需为 3–40 个字母、数字、下划线或短横线，并以字母或数字开头"
    );
    Ok(value)
}

pub(crate) fn normalize_email(email: &str) -> anyhow::Result<String> {
    let email = email.trim().to_lowercase();
    if email.len() > 320
        || email.chars().any(char::is_whitespace)
        || email.split('@').count() != 2
        || email.split('@').any(str::is_empty)
        || email.parse::<lettre::Address>().is_err()
    {
        bail!("invalid email address");
    }
    Ok(email)
}

fn hash_password(password: &str) -> anyhow::Result<String> {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    let salt =
        SaltString::encode_b64(&bytes).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    Ok(Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|error| anyhow::anyhow!(error.to_string()))?
        .to_string())
}

fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
        .unwrap_or(false)
}

fn random_token() -> String {
    crate::security::crypto::random_token()
}

fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) async fn hash_password_async(password: String) -> anyhow::Result<String> {
    crate::security::crypto::validate_password(&password)?;
    let permit = password_slot().await?;
    tokio::task::spawn_blocking(move || {
        // Keep the permit even if the HTTP request is cancelled while Argon2 runs.
        let _permit = permit;
        hash_password(&password)
    })
    .await?
}

pub(crate) async fn verify_password_async(password: String, hash: String) -> anyhow::Result<bool> {
    if password.contains(char::is_whitespace) {
        return Ok(false);
    }
    let permit = password_slot().await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify_password(&password, &hash)
    })
    .await
    .map_err(Into::into)
}

async fn password_slot() -> anyhow::Result<tokio::sync::SemaphorePermit<'static>> {
    static SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(4));
    Ok(tokio::time::timeout(std::time::Duration::from_secs(3), SLOTS.acquire()).await??)
}

pub(crate) async fn transaction_credential_active(
    tx: &mut ostool_service::persistence::query::Transaction,
    credential: &Credential,
) -> anyhow::Result<bool> {
    let query = if let Some(id) = credential.session_id {
        tx.query(sql::files::ACTIVE_LOGIN).bind(id)
    } else {
        tx.query(sql::files::ACTIVE_TOKEN)
            .bind(&credential.token_hash)
    };
    Ok(query
        .bind(credential.user.id)
        .bind(credential.user.security_version)
        .scalar_one()
        .await?)
}

#[cfg(test)]
mod tests {
    use super::{hash_password, normalize_username, verify_password_async};

    #[tokio::test]
    async fn password_with_whitespace_cannot_authenticate_even_if_its_hash_matches() {
        let password = "existing account password";
        let hash = hash_password(password).unwrap();
        assert!(!verify_password_async(password.into(), hash).await.unwrap());
    }

    #[tokio::test]
    async fn failed_login_metadata_rolls_back_session_rotation() -> anyhow::Result<()> {
        use super::{AuthConfig, ClientContext};
        use ostool_service::persistence::query::Statement;

        let root = tempfile::tempdir()?;
        let db = crate::test_support::database(root.path()).await?;
        let auth = AuthConfig {
            max_active_sessions: 1,
            ..Default::default()
        };
        let user = db
            .create_user(
                "member",
                "member@test.local",
                "test-password-123",
                None,
                false,
            )
            .await?;
        let first = db
            .issue_grant(user.clone(), "web", "profile", &auth)
            .await?;
        db.query(Statement::common(
            "CREATE TRIGGER fail_meta BEFORE UPDATE OF user_agent ON oauth_sessions
             BEGIN SELECT RAISE(ABORT, 'metadata unavailable'); END",
        ))
        .execute()
        .await?;
        let client = ClientContext::new("127.0.0.1".into(), &Default::default());
        let failed = db
            .issue_grant_with_context(user.clone(), "web", "profile", &auth, Some(&client))
            .await;
        assert!(
            failed
                .unwrap_err()
                .to_string()
                .contains("metadata unavailable")
        );
        assert!(
            db.authenticate_credential(&first.access_token)
                .await?
                .is_some()
        );
        let unchanged: bool = db.query(Statement::common(
            "SELECT last_login_at IS NULL AND (SELECT count(*) FROM oauth_sessions)=1 FROM users WHERE id=$1",
        )).bind(user.id).scalar_one().await?;
        assert!(unchanged);
        Ok(())
    }

    #[test]
    fn usernames_have_a_single_case_and_reject_invalid_identifiers() {
        assert_eq!(normalize_username(" Alice_01 ").unwrap(), "alice_01");
        for invalid in [
            "",
            "ab",
            "bad name",
            "bad@email",
            "../user",
            "_user",
            "张三",
            "a/b",
        ] {
            assert!(normalize_username(invalid).is_err(), "{invalid}");
        }
        assert!(normalize_username(&"a".repeat(41)).is_err());
    }
}
