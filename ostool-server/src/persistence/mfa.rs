use super::{Database, accounts::User, sql};
use crate::{
    api::error::ApiError,
    security::mfa::{Verifier, invalid},
};
use chrono::{DateTime, Utc};
use ostool_service::persistence::query::Transaction;
use serde_json::Value;
use uuid::Uuid;
impl Database {
    pub(crate) async fn mfa_enabled(&self, user: Uuid) -> Result<bool, ApiError> {
        Ok(self
            .query(sql::mfa::HAS_MFA)
            .bind(user)
            .scalar_one()
            .await?)
    }
    pub(crate) async fn mfa_status(&self, user: Uuid) -> Result<(Option<i32>, bool), sqlx::Error> {
        let row = self
            .query(sql::mfa::MFA_STATUS)
            .bind(user)
            .fetch_one()
            .await?;
        Ok((
            row.try_get("recovery_count")?,
            row.try_get("email_verified")?,
        ))
    }
    pub(crate) async fn challenge_owner(&self, id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
        Ok(self
            .query(sql::mfa::CHALLENGE_OWNER)
            .bind(id)
            .scalar_optional()
            .await?
            .flatten())
    }
    pub(crate) async fn consume_mfa(
        &self,
        user: Uuid,
        challenge_id: Uuid,
        subject: String,
        verifier: Verifier<'_>,
    ) -> Result<(i64, Value), ApiError> {
        let mut tx = self.begin().await?;
        let version: Option<i64> = tx
            .query(sql::mfa::LOCK_VERSION)
            .bind(user)
            .scalar_optional()
            .await?;
        let Some(version) = version else {
            return Err(invalid());
        };
        let challenge = tx
            .query(sql::mfa::CHALLENGE)
            .bind(challenge_id)
            .fetch_optional()
            .await?
            .ok_or_else(invalid)?;
        let payload: Value = challenge.try_get("payload")?;
        let valid = challenge.try_get::<DateTime<Utc>, _>("expires_at")? > Utc::now()
            && challenge.try_get::<i32, _>("attempts")? < 5
            && challenge.try_get::<String, _>("subject")? == subject
            && payload["version"].as_i64() == Some(version);
        tx.query(sql::mfa::ATTEMPT)
            .bind(challenge_id)
            .execute()
            .await?;
        if !valid || !verify_mfa(&mut tx, user, verifier).await? {
            tx.commit().await?;
            return Err(invalid());
        }
        tx.query(sql::mfa::DELETE_CHALLENGE)
            .bind(challenge_id)
            .execute()
            .await?;
        tx.commit().await?;
        Ok((version, payload["surface"].clone()))
    }
    pub(crate) async fn step_up(
        &self,
        user: &User,
        id: Uuid,
        verifier: Verifier<'_>,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await?;
        tx.query(sql::mfa::VERIFY_VERSION)
            .bind(user.id)
            .bind(user.security_version)
            .fetch_one()
            .await?;
        let mfa_enabled: bool = tx
            .query(sql::mfa::HAS_MFA)
            .bind(user.id)
            .scalar_one()
            .await?;
        if mfa_enabled && !verify_mfa(&mut tx, user.id, verifier).await? {
            return Err(invalid());
        }
        let count = tx
            .query(sql::mfa::STEP_UP)
            .bind(id)
            .bind(user.id)
            .bind(user.security_version)
            .execute()
            .await?
            .rows_affected();
        tx.commit().await?;
        if count != 1 {
            return Err(ApiError::unauthorized("登录已失效"));
        }
        Ok(())
    }
    pub(crate) async fn confirm_mfa(
        &self,
        user: &User,
        current: Uuid,
        challenge_id: Uuid,
        subject: String,
        verifier: Verifier<'_>,
        hashes: Vec<String>,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await?;
        let version: i64 = tx
            .query(sql::mfa::LOCK_VERSION)
            .bind(user.id)
            .scalar_one()
            .await?;
        let challenge = tx
            .query(sql::mfa::ENROLL_CHALLENGE)
            .bind(challenge_id)
            .bind(user.id)
            .fetch_optional()
            .await?
            .ok_or_else(invalid)?;
        let payload: Value = challenge.try_get("payload")?;
        let valid = challenge.try_get::<DateTime<Utc>, _>("expires_at")? > Utc::now()
            && challenge.try_get::<i32, _>("attempts")? < 5
            && challenge.try_get::<String, _>("subject")? == subject
            && payload["version"].as_i64() == Some(version);
        tx.query(sql::mfa::ATTEMPT)
            .bind(challenge_id)
            .execute()
            .await?;
        let ciphertext = payload["secret"].as_str().ok_or_else(invalid)?;
        let step = verifier.totp(user.id, ciphertext, -1)?;
        if !valid || step.is_none() {
            tx.commit().await?;
            return Err(invalid());
        }

        tx.query(sql::mfa::ENROLL)
            .bind(user.id)
            .bind(ciphertext)
            .bind(step)
            .bind_strings(hashes)
            .execute()
            .await?;
        restore_current(&mut tx, user.id, current, false).await?;
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn disable_mfa(&self, user: &User, current: Uuid) -> Result<(), ApiError> {
        let mut tx = self.begin().await?;
        tx.query(sql::mfa::VERIFY_VERSION)
            .bind(user.id)
            .bind(user.security_version)
            .fetch_one()
            .await?;
        tx.query(sql::mfa::REMOVE_MFA)
            .bind(user.id)
            .execute()
            .await?;
        restore_current(&mut tx, user.id, current, true).await?;
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn replace_recovery_codes(
        &self,
        user: &User,
        hashes: Vec<String>,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await?;
        tx.query(sql::mfa::VERIFY_VERSION)
            .bind(user.id)
            .bind(user.security_version)
            .fetch_one()
            .await?;

        let count = tx
            .query(sql::mfa::UPDATE_RECOVERY)
            .bind(user.id)
            .bind_strings(hashes)
            .execute()
            .await?
            .rows_affected();
        if count != 1 {
            return Err(ApiError::conflict("请先启用双重验证"));
        }
        tx.commit().await?;
        Ok(())
    }
}
async fn restore_current(
    tx: &mut Transaction,
    user: Uuid,
    current: Uuid,
    step_up: bool,
) -> Result<(), ApiError> {
    let alive: bool = tx
        .query(sql::mfa::CURRENT_LOGIN)
        .bind(current)
        .scalar_one()
        .await?;
    if !alive {
        return Err(ApiError::unauthorized("登录会话已变化，请重新尝试"));
    }
    tx.query(sql::mfa::INVALIDATE_USER)
        .bind(user)
        .execute()
        .await?;

    tx.query(if step_up {
        sql::mfa::RESTORE_STEP_UP
    } else {
        sql::mfa::RESTORE_LOGIN
    })
    .bind(current)
    .bind(user)
    .execute()
    .await?;
    Ok(())
}
async fn verify_mfa(
    tx: &mut Transaction,
    user: Uuid,
    verifier: Verifier<'_>,
) -> Result<bool, ApiError> {
    let row = tx
        .query(sql::mfa::MFA_FOR_UPDATE)
        .bind(user)
        .fetch_optional()
        .await?;
    let Some(row) = row else { return Ok(false) };
    if let Some(step) = verifier.totp(
        user,
        &row.try_get::<String, _>("secret_ciphertext")?,
        row.try_get("last_step")?,
    )? {
        tx.query(sql::mfa::ADVANCE_STEP)
            .bind(user)
            .bind(step)
            .execute()
            .await?;
        return Ok(true);
    }
    let mut hashes: Vec<String> = row.strings("recovery_hashes")?;
    if let Some(index) = verifier.recovery_index(user, &hashes) {
        hashes.remove(index);
        tx.query(sql::mfa::UPDATE_RECOVERY)
            .bind(user)
            .bind_strings(hashes)
            .execute()
            .await?;
        return Ok(true);
    }
    Ok(false)
}
