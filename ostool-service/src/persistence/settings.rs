//! Runtime settings and named state records. Deployment secrets stay in the host.
use super::{Database, sql};
use anyhow::Context;
use serde_json::Value;

impl Database {
    pub async fn record<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
    ) -> anyhow::Result<Option<T>> {
        let value: Option<Value> = self
            .query(sql::settings::RECORD)
            .bind(name)
            .scalar_optional()
            .await?;
        value
            .map(serde_json::from_value)
            .transpose()
            .map_err(Into::into)
    }
    pub async fn initialize_record<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        name: &str,
        initial: &T,
    ) -> anyhow::Result<T> {
        self.query(sql::settings::INITIALIZE_RECORD)
            .bind(name)
            .bind(serde_json::to_value(initial)?)
            .execute()
            .await?;
        self.record(name)
            .await?
            .context("missing initialized record")
    }
    pub async fn save_record<T: serde::Serialize + ?Sized>(
        &self,
        name: &str,
        value: &T,
    ) -> anyhow::Result<()> {
        self.query(sql::settings::SAVE_RECORD)
            .bind(name)
            .bind(serde_json::to_value(value)?)
            .execute()
            .await?;
        Ok(())
    }
    pub async fn records_with_prefix<T: serde::de::DeserializeOwned>(
        &self,
        prefix: &str,
    ) -> anyhow::Result<Vec<T>> {
        let records: Vec<Value> = self
            .query(sql::settings::RECORDS_WITH_PREFIX)
            .bind(prefix)
            .scalar_all()
            .await?;
        records
            .into_iter()
            .map(|record| serde_json::from_value(record).map_err(Into::into))
            .collect()
    }

    pub async fn delete_record(&self, name: &str) -> anyhow::Result<()> {
        self.query(sql::settings::DELETE_RECORD)
            .bind(name)
            .execute()
            .await?;
        Ok(())
    }
}
