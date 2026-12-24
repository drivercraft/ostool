//! Shared development-board repository.
use super::{
    Database,
    query::{Statement, Transaction},
};
use crate::config::BoardConfig;
use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct BoardRecord {
    pub id: String,
    #[sqlx(json, rename = "payload")]
    pub config: BoardConfig,
    pub revision: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub dtb_disabled: Option<bool>,
}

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

    /// Read configuration, timestamps and DTB availability from one committed snapshot.
    pub(crate) async fn records(&self) -> Result<Vec<BoardRecord>, sqlx::Error> {
        self.database
            .query(Statement::dialect(
                "SELECT b.id,b.payload,b.created_at,b.updated_at,d.disabled AS dtb_disabled
                 ,b.revision
                 FROM board_records b LEFT JOIN dtb_records d
                   ON b.boot_kind='uboot' AND d.name=b.payload#>>'{boot,dtb_name}'
                 ORDER BY b.id",
                "SELECT b.id,b.payload,b.revision,b.created_at,b.updated_at,d.disabled AS dtb_disabled
                 FROM board_records b LEFT JOIN dtb_records d ON d.name=b.dtb_name
                 ORDER BY b.id",
            ))
            .typed_all()
            .await
    }

    pub(crate) async fn record(&self, id: &str) -> Result<Option<BoardRecord>, sqlx::Error> {
        self.database
            .query(Statement::dialect(
                "SELECT b.id,b.payload,b.revision,b.created_at,b.updated_at,d.disabled AS dtb_disabled
                 FROM board_records b LEFT JOIN dtb_records d
                   ON b.boot_kind='uboot' AND d.name=b.payload#>>'{boot,dtb_name}'
                 WHERE b.id=$1",
                "SELECT b.id,b.payload,b.revision,b.created_at,b.updated_at,d.disabled AS dtb_disabled
                 FROM board_records b LEFT JOIN dtb_records d ON d.name=b.dtb_name
                 WHERE b.id=$1",
            ))
            .bind(id)
            .typed_optional()
            .await
    }

    pub async fn load_all(&self) -> anyhow::Result<BTreeMap<String, BoardConfig>> {
        let mut boards = BTreeMap::new();
        let mut macs = BTreeSet::new();
        for BoardRecord {
            id, config: board, ..
        } in self.records().await?
        {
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

    pub async fn insert_board(&self, board: &BoardConfig) -> anyhow::Result<i64> {
        self.database
            .query(Statement::common(
                "INSERT INTO board_records(id,payload) VALUES($1,$2) RETURNING revision",
            ))
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .scalar_one()
            .await
            .map_err(Into::into)
    }

    pub async fn write_board(&self, board: &BoardConfig) -> anyhow::Result<()> {
        self.database
            .query(Statement::common(
                "INSERT INTO board_records(id,payload) VALUES($1,$2)
             ON CONFLICT(id) DO UPDATE SET payload=excluded.payload,revision=board_records.revision+1,updated_at=$3",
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
        self.replace_board_if_revision(previous_id, board, None)
            .await
            .map(|_| ())
    }

    pub async fn replace_board_if_revision(
        &self,
        previous_id: &str,
        board: &BoardConfig,
        expected_revision: Option<i64>,
    ) -> anyhow::Result<i64> {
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
            .query(Statement::common(if expected_revision.is_some() {
                "UPDATE board_records SET id=$2,payload=$3,revision=revision+1,updated_at=$4 WHERE id=$1 AND revision=$5 RETURNING revision"
            } else {
                "UPDATE board_records SET id=$2,payload=$3,revision=revision+1,updated_at=$4 WHERE id=$1 RETURNING revision"
            }))
            .bind(previous_id)
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .bind(Utc::now());
        let updated: Option<(i64,)> = if let Some(revision) = expected_revision {
            updated.bind(revision).typed_optional().await?
        } else {
            updated.typed_optional().await?
        };
        let Some((revision,)) = updated else {
            if expected_revision.is_some() {
                let exists: Option<(i64,)> = tx
                    .query(Statement::common(
                        "SELECT revision FROM board_records WHERE id=$1",
                    ))
                    .bind(previous_id)
                    .typed_optional()
                    .await?;
                if exists.is_some() {
                    return Err(BoardWriteError::RevisionConflict(previous_id.to_owned()).into());
                }
            }
            return Err(BoardWriteError::NotFound(previous_id.to_owned()).into());
        };
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn revision(&self, id: &str) -> Result<Option<i64>, sqlx::Error> {
        self.database
            .query(Statement::common(
                "SELECT revision FROM board_records WHERE id=$1",
            ))
            .bind(id)
            .typed_optional::<(i64,)>()
            .await
            .map(|row| row.map(|(revision,)| revision))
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

#[derive(Debug, thiserror::Error)]
pub enum BoardWriteError {
    #[error("board `{0}` not found")]
    NotFound(String),
    #[error("board revision conflict: {0}")]
    RevisionConflict(String),
}
