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
    pub incarnation: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub dtb_disabled: Option<bool>,
}

#[derive(schemars::JsonSchema, Debug, Clone, PartialEq, Eq, serde::Serialize, sqlx::FromRow)]
pub struct BoardVersion {
    pub revision: i64,
    pub incarnation: String,
}

type BoardRow = (sqlx::types::Json<BoardConfig>, i64, String);

fn snapshot((board, revision, incarnation): BoardRow) -> (BoardConfig, BoardVersion) {
    (
        board.0,
        BoardVersion {
            revision,
            incarnation,
        },
    )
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
            .query(Statement::common(
                "SELECT b.id,b.payload,b.revision,b.incarnation,b.created_at,b.updated_at,d.disabled AS dtb_disabled
                 FROM board_records b LEFT JOIN dtb_records d ON d.name=b.dtb_name
                 ORDER BY b.id",
            ))
            .typed_all()
            .await
    }

    pub async fn record(
        &self,
        id: &str,
    ) -> Result<Option<(BoardConfig, BoardVersion)>, sqlx::Error> {
        let row = self
            .database
            .query(Statement::common(
                "SELECT payload,revision,incarnation FROM board_records WHERE id=$1",
            ))
            .bind(id)
            .typed_optional::<BoardRow>()
            .await?;
        Ok(row.map(snapshot))
    }

    const VERSION: Statement<'static> =
        Statement::common("SELECT revision,incarnation FROM board_records WHERE id=$1");

    pub async fn version(&self, id: &str) -> Result<Option<BoardVersion>, sqlx::Error> {
        self.database
            .query(Self::VERSION)
            .bind(id)
            .typed_optional()
            .await
    }

    pub async fn version_in(
        tx: &mut Transaction,
        id: &str,
    ) -> Result<Option<BoardVersion>, sqlx::Error> {
        tx.query(Statement::dialect(
            "SELECT revision,incarnation FROM board_records WHERE id=$1 FOR UPDATE",
            "SELECT revision,incarnation FROM board_records WHERE id=$1",
        ))
        .bind(id)
        .typed_optional()
        .await
    }

    /// Reject stale editors before applying business rules to the current board.
    pub async fn check_parent(&self, id: &str, expected: &str) -> anyhow::Result<()> {
        Self::check_parent_version(self.version(id).await?, id, expected)
    }

    /// Lock the parent before any child record or revision allocator. SQLite
    /// already holds the write lock through BEGIN IMMEDIATE.
    pub async fn check_parent_in(
        tx: &mut Transaction,
        id: &str,
        expected: &str,
    ) -> anyhow::Result<()> {
        Self::check_parent_version(Self::version_in(tx, id).await?, id, expected)
    }

    fn check_parent_version(
        current: Option<BoardVersion>,
        id: &str,
        expected: &str,
    ) -> anyhow::Result<()> {
        let current = current.ok_or_else(|| BoardWriteError::NotFound(id.to_owned()))?;
        if current.incarnation != expected {
            return Err(BoardWriteError::IncarnationConflict.into());
        }
        Ok(())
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

    pub async fn insert_board(
        &self,
        board: &BoardConfig,
    ) -> anyhow::Result<(BoardConfig, BoardVersion)> {
        let incarnation = uuid::Uuid::new_v4().to_string();
        self.database
            .query(Statement::common(
                "INSERT INTO board_records(id,payload,incarnation) VALUES($1,$2,$3) RETURNING payload,revision,incarnation",
            ))
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .bind(&incarnation)
            .typed_optional::<BoardRow>()
            .await?
            .map(snapshot)
            .context("board insert returned no record")
    }

    pub async fn write_board(&self, board: &BoardConfig) -> anyhow::Result<()> {
        self.database
            .query(Statement::common(
                "INSERT INTO board_records(id,payload,incarnation) VALUES($1,$2,$3)
             ON CONFLICT(id) DO UPDATE SET payload=excluded.payload,revision=board_records.revision+1,updated_at=$4",
            ))
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(Utc::now())
            .execute()
            .await?;
        Ok(())
    }

    pub(crate) async fn checked_config(
        &self,
        id: &str,
        expected: &BoardVersion,
    ) -> anyhow::Result<BoardConfig> {
        let (board, version) = self
            .record(id)
            .await?
            .ok_or_else(|| BoardWriteError::NotFound(id.to_owned()))?;
        if &version != expected {
            return Err(BoardWriteError::RevisionConflict(id.to_owned()).into());
        }
        Ok(board)
    }

    pub async fn replace_board_if_revision(
        &self,
        previous_id: &str,
        board: &BoardConfig,
        expected: &BoardVersion,
    ) -> anyhow::Result<(BoardConfig, BoardVersion)> {
        let mut tx = self.database.begin().await?;
        if previous_id != board.id {
            Self::check_parent_in(&mut tx, previous_id, &expected.incarnation).await?;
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
                "UPDATE board_records SET id=$2,payload=$3,revision=revision+1,updated_at=$4
             WHERE id=$1 AND revision=$5 AND incarnation=$6 RETURNING payload,revision,incarnation",
            ))
            .bind(previous_id)
            .bind(&board.id)
            .bind(sqlx::types::Json(board))
            .bind(Utc::now())
            .bind(expected.revision)
            .bind(&expected.incarnation)
            .typed_optional::<BoardRow>()
            .await?;
        let Some(row) = updated else {
            return Err(Self::write_failure(&mut tx, previous_id).await?);
        };
        tx.commit().await?;
        Ok(snapshot(row))
    }

    pub async fn delete_board(&self, id: &str, expected: &BoardVersion) -> anyhow::Result<()> {
        let mut tx = self.database.begin().await?;
        Self::delete_in(&mut tx, id, expected).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_in(
        tx: &mut Transaction,
        id: &str,
        expected: &BoardVersion,
    ) -> anyhow::Result<()> {
        let deleted = tx
            .query(Statement::common(
                "DELETE FROM board_records WHERE id=$1 AND revision=$2 AND incarnation=$3",
            ))
            .bind(id)
            .bind(expected.revision)
            .bind(&expected.incarnation)
            .execute()
            .await?;
        if deleted.rows_affected() == 1 {
            return Ok(());
        }
        Err(Self::write_failure(tx, id).await?)
    }

    async fn write_failure(tx: &mut Transaction, id: &str) -> Result<anyhow::Error, sqlx::Error> {
        Ok(match Self::version_in(tx, id).await? {
            Some(_) => BoardWriteError::RevisionConflict(id.to_owned()),
            None => BoardWriteError::NotFound(id.to_owned()),
        }
        .into())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BoardWriteError {
    #[error("board `{0}` not found")]
    NotFound(String),
    #[error("board revision conflict: {0}")]
    RevisionConflict(String),
    #[error("原设备已被替换，请重新打开设备")]
    IncarnationConflict,
}
