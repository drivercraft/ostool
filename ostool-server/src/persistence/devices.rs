use super::{BoardStore, Database, sql::devices};
use crate::api::error::ApiError;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct DeviceCredentials {
    pub endpoint: String,
    pub ca_pem: Option<String>,
    pub token_ciphertext: Option<String>,
}

impl Database {
    pub(crate) async fn connected_devices(
        &self,
    ) -> Result<BTreeMap<String, DateTime<Utc>>, sqlx::Error> {
        Ok(self
            .query(devices::CONNECTED_DEVICES)
            .typed_all::<(String, DateTime<Utc>)>()
            .await?
            .into_iter()
            .collect())
    }

    pub(crate) async fn connection_info(
        &self,
        id: &str,
    ) -> Result<Option<crate::device_security::ConnectionView>, sqlx::Error> {
        self.query(devices::CONNECTION_INFO)
            .bind(id)
            .typed_optional()
            .await
    }
    pub(crate) async fn device_credentials(
        &self,
        id: &str,
    ) -> Result<Option<DeviceCredentials>, sqlx::Error> {
        self.query(devices::CONNECTION)
            .bind(id)
            .typed_optional()
            .await
    }
    pub async fn save_device_connection(
        &self,
        id: &str,
        incarnation: &str,
        endpoint: &str,
        ca: &Option<String>,
        token: Option<String>,
        expected_revision: Option<i64>,
    ) -> Result<i64, ApiError> {
        let mut tx = self.begin().await?;
        BoardStore::check_parent_in(&mut tx, id, incarnation).await?;
        // The allocator row also serializes admission at the connection cap.
        let revision = tx.query(devices::NEXT_REVISION).scalar_one::<i64>().await?;
        if expected_revision.is_none() {
            let count = tx
                .query(devices::OTHER_CONNECTIONS)
                .bind(id)
                .scalar_one::<i64>()
                .await?;
            if count >= 4096 {
                return Err(ApiError::conflict("设备认证配置数量已达上限"));
            }
        }
        let statement = if expected_revision.is_some() {
            devices::UPDATE_CONNECTION
        } else {
            devices::INSERT_CONNECTION
        };
        let query = tx
            .query(statement)
            .bind(id)
            .bind(endpoint)
            .bind(ca)
            .bind(token)
            .bind(revision);
        let changed = match expected_revision {
            Some(expected) => query.bind(Utc::now()).bind(expected).execute().await?,
            None => query.execute().await?,
        };
        if changed.rows_affected() != 1 {
            return Err(ApiError::revision_conflict(
                "device_connection_revision_conflict",
            ));
        }
        tx.commit().await?;
        Ok(revision)
    }
    pub(crate) async fn remove_device_connection(
        &self,
        id: &str,
        incarnation: &str,
        expected_revision: i64,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await?;
        BoardStore::check_parent_in(&mut tx, id, incarnation).await?;
        let deleted = tx
            .query(devices::DELETE_CONNECTION)
            .bind(id)
            .bind(expected_revision)
            .execute()
            .await?;
        if deleted.rows_affected() != 1 {
            return Err(ApiError::revision_conflict(
                "device_connection_revision_conflict",
            ));
        }
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn grant_device_file(
        &self,
        id: Uuid,
        hash: String,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.begin().await?;
        tx.query(devices::PRUNE_GRANTS).execute().await?;
        tx.query(devices::GRANT_FILE)
            .bind(hash)
            .bind(id)
            .execute()
            .await?;
        tx.commit().await
    }
    pub(crate) async fn authorized_file_session(
        &self,
        id: Uuid,
        hash: String,
        public: bool,
    ) -> Result<Option<String>, sqlx::Error> {
        self.query(devices::VERIFY_FILE)
            .bind(id)
            .bind(hash)
            .bind(public)
            .scalar_optional()
            .await
    }
}
