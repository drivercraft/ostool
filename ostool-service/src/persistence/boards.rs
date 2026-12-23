//! Shared development-board repository.
use super::{
    Database,
    query::{Statement, Transaction},
};
use crate::config::BoardConfig;
use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone)]
pub struct BoardStore {
    database: Database,
}

impl BoardStore {
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    pub async fn timestamps(
        &self,
    ) -> Result<HashMap<String, (DateTime<Utc>, DateTime<Utc>)>, sqlx::Error> {
        let rows = self
            .database
            .query(Statement::common(
                "SELECT id,created_at,updated_at FROM board_records",
            ))
            .typed_all::<(String, DateTime<Utc>, DateTime<Utc>)>()
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, created, updated)| (id, (created, updated)))
            .collect())
    }

    pub async fn load_all(&self) -> anyhow::Result<BTreeMap<String, BoardConfig>> {
        let mut boards = BTreeMap::new();
        let mut macs = BTreeSet::new();
        let rows = self
            .database
            .query(Statement::common(
                "SELECT id,payload FROM board_records ORDER BY id",
            ))
            .typed_all::<(String, sqlx::types::Json<BoardConfig>)>()
            .await?;
        for (id, sqlx::types::Json(board)) in rows {
            board
                .validate()
                .with_context(|| format!("invalid board record `{id}`"))?;
            if board.id != id {
                bail!("board database id mismatch: {id}");
            }
            if let Some(identity) = &board.network_identity
                && !macs.insert(identity.mac_address)
            {
                bail!("duplicate board MAC");
            }
            boards.insert(id, board);
        }
        Ok(boards)
    }

    pub async fn insert_board(&self, board: &BoardConfig) -> anyhow::Result<()> {
        self.database
            .query(Statement::common(
                "INSERT INTO board_records(id,payload) VALUES($1,$2)",
            ))
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .execute()
            .await?;
        Ok(())
    }

    pub async fn write_board(&self, board: &BoardConfig) -> anyhow::Result<()> {
        self.database
            .query(Statement::common(
                "INSERT INTO board_records(id,payload) VALUES($1,$2)
             ON CONFLICT(id) DO UPDATE SET payload=excluded.payload,updated_at=$3",
            ))
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .bind(Utc::now())
            .execute()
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
            tx.query(Statement::common(
                "DELETE FROM device_connections WHERE board_id=$1",
            ))
            .bind(previous_id)
            .execute()
            .await?;
            tx.query(Statement::common(
                "UPDATE device_documents SET revision=revision+1,updated_at=CURRENT_TIMESTAMP
                 WHERE board_id=$1",
            ))
            .bind(previous_id)
            .execute()
            .await?;
        }
        // Updating in place keeps the MAC unique throughout the rename.
        let updated = tx
            .query(Statement::common(
                "UPDATE board_records SET id=$2,payload=$3,updated_at=$4 WHERE id=$1",
            ))
            .bind(previous_id)
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .bind(Utc::now())
            .execute()
            .await?;
        anyhow::ensure!(
            updated.rows_affected() == 1,
            "board not found: {previous_id}"
        );
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_board(&self, id: &str) -> anyhow::Result<()> {
        let mut tx = self.database.begin().await?;
        Self::delete_in(&mut tx, id).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_in(tx: &mut Transaction, id: &str) -> anyhow::Result<()> {
        let deleted = tx
            .query(Statement::common("DELETE FROM board_records WHERE id=$1"))
            .bind(id)
            .execute()
            .await?;
        anyhow::ensure!(deleted.rows_affected() == 1, "board not found: {id}");
        Ok(())
    }
}
