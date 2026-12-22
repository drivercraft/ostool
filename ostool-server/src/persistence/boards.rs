//! PostgreSQL development-board repository.
use super::postgres::Database;
use crate::config::BoardConfig;
use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug)]
pub struct BoardStore {
    database: Database,
}
impl BoardStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    pub(crate) async fn timestamps(
        &self,
    ) -> Result<HashMap<String, (DateTime<Utc>, DateTime<Utc>)>, sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, DateTime<Utc>, DateTime<Utc>)>(
            "SELECT id,created_at,updated_at FROM board_records",
        )
        .fetch_all(self.database.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, created, updated)| (id, (created, updated)))
            .collect())
    }

    pub async fn load_all(&self) -> anyhow::Result<BTreeMap<String, BoardConfig>> {
        let database = &self.database;
        use sqlx::Row;
        let mut boards = BTreeMap::new();
        let mut macs = BTreeSet::new();
        for row in sqlx::query("SELECT id,payload FROM board_records ORDER BY id")
            .fetch_all(database.pool())
            .await?
        {
            let id: String = row.try_get("id")?;
            let board: BoardConfig = serde_json::from_value(row.try_get("payload")?)
                .with_context(|| format!("invalid PostgreSQL board record `{id}`"))?;
            board
                .validate()
                .with_context(|| format!("invalid PostgreSQL board record `{id}`"))?;
            if board.id != id {
                bail!("board database id mismatch: {id}");
            }
            if let Some(identity) = &board.network_identity
                && !macs.insert(identity.mac_address)
            {
                bail!("duplicate board MAC in PostgreSQL");
            }
            boards.insert(id, board);
        }
        Ok(boards)
    }

    pub async fn write_board(&self, board: &BoardConfig) -> anyhow::Result<()> {
        sqlx::query("INSERT INTO board_records (id,payload) VALUES ($1,$2) ON CONFLICT (id) DO UPDATE SET payload=excluded.payload,updated_at=now()")
            .bind(&board.id)
            .bind(serde_json::to_value(board)?)
            .execute(self.database.pool())
            .await?;
        Ok(())
    }
    /// Preserve the public document when an administrator renames a board.
    pub async fn replace_board(
        &self,
        previous_id: &str,
        board: &BoardConfig,
    ) -> anyhow::Result<()> {
        let mut tx = self.database.begin().await?;
        if previous_id != board.id {
            // Credentials are bound to the old ID. Documents follow the ID
            // via ON UPDATE CASCADE and need a new revision.
            sqlx::query("DELETE FROM device_connections WHERE board_id=$1")
                .bind(previous_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE device_documents SET revision=revision+1,updated_at=now() WHERE board_id=$1")
                .bind(previous_id).execute(&mut *tx).await?;
        }
        // Updating in place keeps the MAC unique throughout the rename.
        let updated =
            sqlx::query("UPDATE board_records SET id=$2,payload=$3,updated_at=now() WHERE id=$1")
                .bind(previous_id)
                .bind(&board.id)
                .bind(serde_json::to_value(board)?)
                .execute(&mut *tx)
                .await?;
        anyhow::ensure!(
            updated.rows_affected() == 1,
            "board not found: {previous_id}"
        );
        tx.commit().await?;
        Ok(())
    }
    pub async fn delete_board(&self, id: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM board_records WHERE id=$1")
            .bind(id)
            .execute(self.database.pool())
            .await?;
        Ok(())
    }
}
