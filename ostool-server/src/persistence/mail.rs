use super::{Database, accounts::User, sql};
use crate::{
    api::error::ApiError,
    security::{crypto, mail::registration_error},
};
use chrono::{DateTime, Utc};
use uuid::Uuid;

fn proof_table(purpose: &str) -> &'static str {
    if purpose == "email:reset" {
        "password_reset_tokens"
    } else {
        "email_verification_tokens"
    }
}
/// Final consumption shares the account-creation transaction, so failed account setup can be retried.
pub(crate) async fn consume_registration(
    connection: &mut ostool_service::persistence::query::Transaction,
    email: &str,
    id: Option<Uuid>,
    code: Option<&str>,
    max_attempts: u32,
) -> Result<(), ApiError> {
    let (Some(id), Some(code)) = (id, code) else {
        return Err(registration_error());
    };
    let count = connection
        .query(sql::mail::CONSUME_REGISTRATION)
        .bind(id)
        .bind(crypto::hash(email))
        .bind(crypto::proof_hash("email:register", id, code.trim()))
        .bind(max_attempts as i32)
        .execute()
        .await?
        .rows_affected();
    if count != 1 {
        return Err(registration_error());
    }
    Ok(())
}
pub(crate) struct VerifiedEmail {
    pub user_id: Option<Uuid>,
    pub security_version: Option<i64>,
}

pub(crate) struct PendingProof<'a> {
    pub id: Uuid,
    pub purpose: &'a str,
    pub user: Option<&'a User>,
    pub email: &'a str,
    pub code_hash: String,
    pub ip_hash: String,
    pub ttl_secs: u32,
    pub deliver: bool,
    pub development: bool,
}
impl Database {
    pub(crate) async fn email_taken(&self, email: &str) -> Result<bool, sqlx::Error> {
        self.query(sql::mail::EMAIL_TAKEN)
            .bind(email)
            .scalar_one()
            .await
    }
    pub(crate) async fn create_proof(
        &self,
        proof: PendingProof<'_>,
    ) -> Result<(DateTime<Utc>, Option<Uuid>), ApiError> {
        let PendingProof {
            id,
            purpose,
            user,
            email,
            code_hash,
            ip_hash,
            ttl_secs,
            deliver,
            development,
        } = proof;
        let table = proof_table(purpose);
        let subject = crypto::hash(email);
        let mut tx = self.begin().await?;
        tx.postgres_only("SELECT pg_advisory_xact_lock(29992027)")
            .await?;
        let active: i64 = tx.query(sql::mail::PROOF_COUNT).scalar_one().await?;
        if active >= 10000 {
            return Err(ApiError::service_unavailable("验证服务繁忙，请稍后重试"));
        }
        tx.query(sql::mail::invalidate_old(table))
            .bind(purpose)
            .bind(&subject)
            .execute()
            .await?;
        let expires_at: DateTime<Utc> = tx
            .query(sql::mail::create_proof(table))
            .bind(id)
            .bind(purpose)
            .bind(user.as_ref().map(|u| u.id))
            .bind(&subject)
            .bind(code_hash)
            .bind(user.as_ref().map(|u| u.security_version))
            .bind(ip_hash)
            .bind(ttl_secs as f64)
            .scalar_one()
            .await?;
        let delivery = if deliver {
            Some(
                tx.query(sql::mail::MAIL_START)
                    .bind(id)
                    .bind(user.as_ref().map(|u| u.id))
                    .bind(purpose)
                    .bind(email)
                    .bind(&subject)
                    .bind(if development { "development" } else { "smtp" })
                    .bind(if development { "sent" } else { "sending" })
                    .bind(development)
                    .scalar_one::<Uuid>()
                    .await?,
            )
        } else {
            tx.query(sql::mail::invalidate_proof(table))
                .bind(id)
                .execute()
                .await?;
            None
        };
        if development && deliver {
            tx.query(sql::mail::EMAIL_SENT).bind(id).execute().await?;
        }
        tx.commit().await?;
        Ok((expires_at, delivery))
    }
    pub(crate) async fn finish_delivery(
        &self,
        delivery: Uuid,
        id: Uuid,
        purpose: &str,
        sent: bool,
    ) -> Result<(), sqlx::Error> {
        let table = proof_table(purpose);
        let mut tx = self.begin().await?;
        tx.query(sql::mail::MAIL_FINISH)
            .bind(delivery)
            .bind(if sent { "sent" } else { "failed" })
            .bind(if sent {
                None
            } else {
                Some("smtp_delivery_failed")
            })
            .execute()
            .await?;
        tx.query(sql::mail::mark_sent(table))
            .bind(id)
            .bind(sent)
            .execute()
            .await?;
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn check_proof(
        &self,
        id: Uuid,
        purpose: &str,
        email: Option<&str>,
        code: &str,
        max_attempts: i32,
        verify: Option<&User>,
    ) -> Result<Option<VerifiedEmail>, ApiError> {
        let consume_on_success = verify.is_some();
        let mut tx = self.begin().await?;
        if let Some(user) = verify {
            let active: Option<bool> = tx
                .query(sql::mail::VALIDATE_USER)
                .bind(user.id)
                .bind(user.security_version)
                .scalar_optional()
                .await?;
            if active != Some(true) {
                return Err(ApiError::bad_request("验证码已失效，请重新申请"));
            }
        }
        let table = proof_table(purpose);
        let row = tx
            .query(sql::mail::proof_for_update(table))
            .bind(id)
            .fetch_optional()
            .await?;
        let Some(row) = row else { return Ok(None) };
        let valid_format = if purpose == "email:reset" {
            code.len() == 43
                && code
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        } else {
            code.len() == 6 && code.bytes().all(|c| c.is_ascii_digit())
        };
        let valid = valid_format
            && row.try_get::<String, _>("purpose")? == purpose
            && row.try_get::<DateTime<Utc>, _>("expires_at")? > Utc::now()
            && row
                .try_get::<Option<DateTime<Utc>>, _>("consumed_at")?
                .is_none()
            && row
                .try_get::<Option<DateTime<Utc>>, _>("invalidated_at")?
                .is_none()
            && row.try_get::<i32, _>("attempts")? < max_attempts
            && email.is_none_or(|value| {
                row.try_get::<String, _>("email_hash")
                    .is_ok_and(|h| h == crypto::hash(value))
            })
            && crypto::equal(
                &row.try_get::<String, _>("code_hash")?,
                &crypto::proof_hash(purpose, id, code),
            );
        tx.query(sql::mail::check_proof(table))
            .bind(id)
            .bind(valid)
            .bind(max_attempts)
            .bind(consume_on_success)
            .execute()
            .await?;
        if valid && let Some(user) = verify {
            if row.try_get::<Option<Uuid>, _>("user_id")? != Some(user.id)
                || row.try_get::<Option<i64>, _>("security_version")? != Some(user.security_version)
            {
                return Err(ApiError::bad_request("验证码不匹配"));
            }
            if tx
                .query(sql::mail::VERIFY_EMAIL)
                .bind(user.id)
                .bind(&user.email)
                .execute()
                .await?
                .rows_affected()
                != 1
            {
                return Err(ApiError::bad_request("验证码已失效，请重新申请"));
            }
        }
        tx.commit().await?;
        Ok(if valid {
            Some(VerifiedEmail {
                user_id: row.try_get("user_id")?,
                security_version: row.try_get("security_version")?,
            })
        } else {
            None
        })
    }
    pub(crate) async fn reset_password(
        &self,
        user: Uuid,
        version: i64,
        id: Uuid,
        proof: String,
        hash: String,
        max_attempts: i32,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await?;
        // Match account mutations' user-before-proof lock order. A failed password write
        // must leave the link retryable, and concurrent requests must consume it once.
        let valid: Option<bool> = tx
            .query(sql::mail::VALIDATE_USER)
            .bind(user)
            .bind(version)
            .scalar_optional()
            .await?;
        if valid != Some(true) {
            return Err(ApiError::bad_request("重置链接已失效，请重新申请"));
        }
        let consumed = tx
            .query(sql::mail::CONSUME_RESET)
            .bind(id)
            .bind(user)
            .bind(proof)
            .bind(version)
            .bind(max_attempts)
            .execute()
            .await?
            .rows_affected();
        if consumed != 1 {
            return Err(ApiError::bad_request(
                "重置链接无效、已使用或已过期，请重新申请",
            ));
        }
        let count = tx
            .query(sql::mail::RESET_PASSWORD)
            .bind(user)
            .bind(hash)
            .bind(version)
            .execute()
            .await?
            .rows_affected();
        if count != 1 {
            return Err(ApiError::bad_request("重置链接已失效，请重新申请"));
        }
        tx.commit().await?;
        Ok(())
    }
}
