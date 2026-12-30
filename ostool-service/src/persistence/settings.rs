//! Runtime settings and named state records. Deployment secrets stay in the host.
use super::{Database, sql};
use anyhow::Context;
use serde_json::Value;

impl Database {
    pub async fn record<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
    ) -> anyhow::Result<Option<T>> {
        Ok(self
            .record_with_revision(name)
            .await?
            .map(|(value, _)| value))
    }

    pub async fn record_with_revision<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
    ) -> anyhow::Result<Option<(T, i64)>> {
        let Some((payload, revision)) = self
            .query(sql::settings::RECORD_WITH_REVISION)
            .bind(name)
            .typed_optional::<(Value, i64)>()
            .await?
        else {
            return Ok(None);
        };
        Ok(Some((serde_json::from_value(payload)?, revision)))
    }

    pub async fn initialize_record<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        name: &str,
        initial: &T,
    ) -> anyhow::Result<T> {
        let (value, _) = self.initialize_record_with_revision(name, initial).await?;
        Ok(value)
    }

    pub async fn initialize_record_with_revision<
        T: serde::Serialize + serde::de::DeserializeOwned,
    >(
        &self,
        name: &str,
        initial: &T,
    ) -> anyhow::Result<(T, i64)> {
        self.query(sql::settings::INITIALIZE_RECORD)
            .bind(name)
            .bind(serde_json::to_value(initial)?)
            .execute()
            .await?;
        self.record_with_revision(name)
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
    /// Merge only the edited fields into the accepted settings snapshot.
    /// Callers publish the shared revision only after committing this transaction.
    pub async fn stage_settings(
        &self,
        expected_revision: i64,
        change: impl FnOnce(&mut crate::state::StoredSettings),
    ) -> anyhow::Result<(super::query::Transaction, i64)> {
        let mut tx = self.begin().await?;
        let conflict = || SettingsRevisionError { expected_revision };
        let (payload, current) = tx
            .query(sql::settings::RECORD_WITH_REVISION)
            .bind("settings")
            .typed_optional::<(Value, i64)>()
            .await?
            .context("settings missing")?;
        if current != expected_revision {
            return Err(conflict().into());
        }
        let mut settings = serde_json::from_value(payload)?;
        change(&mut settings);
        let revision = tx
            .query(sql::settings::SAVE_RECORD_IF_REVISION)
            .bind("settings")
            .bind(serde_json::to_value(settings)?)
            .bind(expected_revision)
            .scalar_optional::<i64>()
            .await?
            .ok_or_else(conflict)?;
        Ok((tx, revision))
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

#[derive(Debug, thiserror::Error)]
#[error("settings revision conflict at {expected_revision}")]
pub struct SettingsRevisionError {
    pub expected_revision: i64,
}
