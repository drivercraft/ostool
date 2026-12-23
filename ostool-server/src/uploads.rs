use crate::{AppState, api::error::ApiError, persistence::sql, security::web::CurrentCredential};
pub use ostool_service::uploads::cleanup_interrupted;
use ostool_service::{persistence::query::Transaction, uploads::UploadHost};

#[async_trait::async_trait]
impl UploadHost for AppState {
    type Credential = CurrentCredential;
    async fn upload_limits(&self) -> crate::UploadLimitsConfig {
        self.config.read().await.upload_limits.clone()
    }
    async fn boot_base(&self) -> Result<url::Url, ApiError> {
        let config = self.config.read().await;
        if !config.http_boot.enabled {
            return Err(ApiError::conflict("HTTP Boot is disabled"));
        }
        crate::api::router::http_boot_public_base_url(&config)
    }
    fn user_id(c: &CurrentCredential) -> uuid::Uuid {
        c.0.user.id
    }
    async fn authorize_upload(
        &self,
        CurrentCredential(credential): &CurrentCredential,
        sid: &str,
        tx: Option<&mut Transaction>,
    ) -> Result<(), ApiError> {
        if let Some(tx) = tx {
            if !crate::persistence::accounts::transaction_credential_active(tx, credential).await? {
                return Err(ApiError::unauthorized("登录已失效，上传已取消"));
            }
            if !credential.user.is_admin {
                let valid: bool = tx
                    .query(sql::uploads::PUBLISH_AUTHORIZED)
                    .bind(sid)
                    .bind(credential.user.id)
                    .scalar_one()
                    .await?;
                if !valid {
                    return Err(ApiError::forbidden("租赁已结束，上传已取消"));
                }
            }
        } else {
            if !self.database.credential_active(credential).await? {
                return Err(ApiError::unauthorized("登录已失效，上传已取消"));
            }
            if !credential.user.is_admin {
                let valid: bool = self
                    .database
                    .query(sql::uploads::ALLOWED_UPLOAD)
                    .bind(sid)
                    .bind(credential.user.id)
                    .scalar_one()
                    .await?;
                if !valid {
                    return Err(ApiError::forbidden("租赁已结束，上传已取消"));
                }
            }
        }
        Ok(())
    }
}
