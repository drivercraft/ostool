//! Shared DTB metadata and binary-content repository.
use super::{Database, query::Statement};
use crate::config::BoardConfig;
use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Component, Path},
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, sqlx::FromRow)]
pub struct DtbFile {
    pub name: String,
    #[sqlx(try_from = "i64")]
    pub size: u64,
    pub disabled: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct DtbStore {
    database: Database,
}

impl DtbStore {
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    pub async fn list_all(&self) -> anyhow::Result<Vec<DtbFile>> {
        Ok(self
            .database
            .query(Statement::common(
                "SELECT name,size,disabled,updated_at FROM dtb_records ORDER BY name",
            ))
            .typed_all()
            .await?)
    }

    pub async fn disabled_names(&self, names: &[&str]) -> Result<BTreeSet<String>, sqlx::Error> {
        let rows = self
            .database
            .query(Statement::dialect(
                "SELECT name FROM dtb_records WHERE disabled AND name = ANY($1)",
                "SELECT name FROM dtb_records WHERE disabled
             AND name IN (SELECT value FROM json_each($1))",
            ))
            .bind_strings(names)
            .scalar_all()
            .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn get(&self, name: &str) -> anyhow::Result<Option<DtbFile>> {
        Ok(self
            .database
            .query(Statement::common(
                "SELECT name,size,disabled,updated_at FROM dtb_records WHERE name=$1",
            ))
            .bind(normalize_dtb_name(name)?)
            .typed_optional()
            .await?)
    }

    pub async fn read(&self, name: &str) -> anyhow::Result<Vec<u8>> {
        let name = normalize_dtb_name(name)?;
        let (disabled, content) = self
            .database
            .query(Statement::common(
                "SELECT disabled,content FROM dtb_records WHERE name=$1",
            ))
            .bind(&name)
            .typed_optional::<(bool, Vec<u8>)>()
            .await?
            .with_context(|| format!("DTB {name} not found"))?;
        anyhow::ensure!(!disabled, "DTB {name} is disabled");
        Ok(content)
    }

    pub async fn set_disabled(
        &self,
        name: &str,
        disabled: bool,
    ) -> anyhow::Result<Option<DtbFile>> {
        Ok(self
            .database
            .query(Statement::common(
                "UPDATE dtb_records SET disabled=$2,updated_at=$3 WHERE name=$1
             RETURNING name,size,disabled,updated_at",
            ))
            .bind(normalize_dtb_name(name)?)
            .bind(disabled)
            .bind(Utc::now())
            .typed_optional()
            .await?)
    }

    pub async fn write(&self, name: &str, bytes: &[u8]) -> anyhow::Result<DtbFile> {
        self.save(name, bytes, true)
            .await?
            .context("saved DTB missing")
    }

    pub async fn create(&self, name: &str, bytes: &[u8]) -> anyhow::Result<Option<DtbFile>> {
        self.save(name, bytes, false).await
    }

    async fn save(
        &self,
        name: &str,
        bytes: &[u8],
        replace: bool,
    ) -> anyhow::Result<Option<DtbFile>> {
        let name = normalize_dtb_name(name)?;
        // The conflict predicate also protects concurrent create-only uploads.
        Ok(self
            .database
            .query(Statement::common(
                "INSERT INTO dtb_records (name,size,sha256,content) VALUES ($1,$2,$3,$4)
             ON CONFLICT (name) DO UPDATE SET size=excluded.size, sha256=excluded.sha256,
                 content=excluded.content, updated_at=$6 WHERE $5
             RETURNING name,size,disabled,updated_at",
            ))
            .bind(name)
            .bind(bytes.len() as i64)
            .bind(format!("{:x}", Sha256::digest(bytes)))
            .bind(bytes)
            .bind(replace)
            .bind(Utc::now())
            .typed_optional()
            .await?)
    }

    pub async fn rename(&self, current_name: &str, new_name: &str) -> anyhow::Result<DtbFile> {
        let current_name = normalize_dtb_name(current_name)?;
        let new_name = normalize_dtb_name(new_name)?;
        if current_name == new_name {
            return self.get(&new_name).await?.context("renamed DTB missing");
        }
        self.rename_with_content(&current_name, &new_name, None)
            .await?
            .map(|(file, _)| file)
            .with_context(|| format!("DTB {current_name} not found"))
    }

    /// Content and references are changed in one transaction, including on SQLite.
    pub async fn rename_with_content(
        &self,
        current_name: &str,
        new_name: &str,
        content: Option<&[u8]>,
    ) -> anyhow::Result<Option<(DtbFile, Vec<String>)>> {
        let current_name = normalize_dtb_name(current_name)?;
        let new_name = normalize_dtb_name(new_name)?;
        let now = Utc::now();
        let mut tx = self.database.begin().await?;
        let row = tx
            .query(Statement::common(
                "UPDATE dtb_records SET name=$2, updated_at=$6,
                    content=COALESCE($3,content), size=COALESCE($4,size), sha256=COALESCE($5,sha256)
                WHERE name=$1 RETURNING name,size,disabled,updated_at",
            ))
            .bind(&current_name)
            .bind(&new_name)
            .bind(content)
            .bind(content.map(|bytes| bytes.len() as i64))
            .bind(content.map(|bytes| format!("{:x}", Sha256::digest(bytes))))
            .bind(now)
            .typed_optional()
            .await?;
        let changed = if row.is_some() && current_name != new_name {
            tx.query(Statement::dialect(
                "UPDATE board_records
                 SET payload=jsonb_set(payload,'{boot,dtb_name}',to_jsonb($2::text)),revision=revision+1,updated_at=$3
                 WHERE dtb_name=$1 RETURNING id",
                "UPDATE board_records
                 SET payload=json_set(payload,'$.boot.dtb_name',$2),revision=revision+1,updated_at=$3 WHERE dtb_name=$1 RETURNING id",
            )).bind(current_name).bind(new_name).bind(now).scalar_all::<String>().await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        Ok(row.map(|file| (file, changed)))
    }

    pub async fn delete(&self, name: &str) -> anyhow::Result<()> {
        self.delete_if_present(name).await?;
        Ok(())
    }

    pub async fn delete_if_present(&self, name: &str) -> anyhow::Result<bool> {
        let removed = self
            .database
            .query(Statement::common("DELETE FROM dtb_records WHERE name=$1"))
            .bind(normalize_dtb_name(name)?)
            .execute()
            .await?
            .rows_affected();
        Ok(removed != 0)
    }
}

pub fn board_preset_dtb_name(board: &BoardConfig) -> Option<&str> {
    board.boot.dtb_name()
}

pub fn normalize_dtb_name(name: &str) -> anyhow::Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        bail!("DTB name must not be empty");
    }
    if Path::new(trimmed).extension() != Some(OsStr::new("dtb")) {
        bail!("DTB name must end with `.dtb`");
    }

    let path = Path::new(trimmed);
    let mut normal_count = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => normal_count += 1,
            _ => bail!("DTB name must be a plain filename"),
        }
    }
    if normal_count != 1 {
        bail!("DTB name must be a plain filename");
    }

    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::{DtbStore, normalize_dtb_name};

    #[tokio::test]
    async fn dtb_store_round_trip_and_rename() {
        let dir = tempdir().unwrap();
        let store = DtbStore::new(
            super::Database::sqlite(&dir.path().join("test.sqlite3"))
                .await
                .unwrap(),
        );

        let saved = store.write("board.dtb", b"dtb").await.unwrap();
        assert_eq!(saved.name, "board.dtb");

        let renamed = store.rename("board.dtb", "board-v2.dtb").await.unwrap();
        assert_eq!(renamed.name, "board-v2.dtb");
        assert_eq!(store.read("board-v2.dtb").await.unwrap(), b"dtb");
        assert!(store.get("board.dtb").await.unwrap().is_none());
    }

    #[test]
    fn normalize_dtb_name_rejects_nested_paths() {
        assert!(normalize_dtb_name("board.dtb").is_ok());
        assert!(normalize_dtb_name("../board.dtb").is_err());
        assert!(normalize_dtb_name("nested/board.dtb").is_err());
        assert!(normalize_dtb_name("board.bin").is_err());
    }
}
