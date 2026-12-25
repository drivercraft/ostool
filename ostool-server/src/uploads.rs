use crate::{AppState, api::error::ApiError, security::web::CurrentCredential};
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
        self.database.authorize_upload(credential, sid, tx).await
    }
}
