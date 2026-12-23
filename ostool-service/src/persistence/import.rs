//! Transactional import used only by the offline inventory migration command.
use super::Database;
use crate::config::BoardConfig;
use anyhow::{Context, bail, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::collections::BTreeMap;

pub struct Input {
    pub boards: BTreeMap<String, BoardConfig>,
    pub dtbs: BTreeMap<String, Vec<u8>>,
}
pub struct Counts {
    pub boards: usize,
    pub dtbs: usize,
    pub skipped_boards: usize,
    pub skipped_dtbs: usize,
}
impl Database {
    pub async fn import(&self, input: &Input, dry_run: bool) -> anyhow::Result<Counts> {
        let postgres = !matches!(self, Database::Sqlite(_));
        with_pool!(self, pool, {
            let mut tx = if postgres || dry_run {
                pool.begin().await?
            } else {
                pool.begin_with("BEGIN IMMEDIATE").await?
            };
            if postgres {
                sqlx::query("LOCK TABLE board_records,dtb_records IN SHARE ROW EXCLUSIVE MODE")
                    .execute(&mut *tx)
                    .await?;
            }
            let mut existing = BTreeMap::new();
            let mut macs = BTreeMap::new();
            for row in sqlx::query("SELECT id,payload FROM board_records")
                .fetch_all(&mut *tx)
                .await?
            {
                let id: String = row.try_get("id")?;
                let board: BoardConfig =
                    serde_json::from_value(row.try_get::<Value, _>("payload")?)?;
                board
                    .validate()
                    .with_context(|| format!("invalid database board {id}"))?;
                ensure!(board.id == id, "database board ID mismatch for {id}");
                if let Some(identity) = &board.network_identity
                    && let Some(other) = macs.insert(identity.mac_address, id.clone())
                {
                    bail!("database boards {other} and {id} share a MAC");
                }
                existing.insert(id, serde_json::to_value(board)?);
            }
            let mut insert_boards = Vec::new();
            let mut skipped_boards = 0;
            for (id, board) in &input.boards {
                let payload = serde_json::to_value(board)?;
                if let Some(value) = existing.get(id) {
                    ensure!(
                        value == &payload,
                        "board {id} already exists with different contents; no records were imported"
                    );
                    skipped_boards += 1;
                    continue;
                }
                if let Some(identity) = &board.network_identity
                    && let Some(other) = macs.get(&identity.mac_address)
                {
                    bail!(
                        "board {id} MAC {} is already assigned to database board {other}",
                        identity.mac_address
                    );
                }
                insert_boards.push((id, payload));
            }
            let mut insert_dtbs = Vec::new();
            let mut skipped_dtbs = 0;
            for (name, content) in &input.dtbs {
                let stored: Option<Vec<u8>> =
                    sqlx::query_scalar("SELECT content FROM dtb_records WHERE name=$1")
                        .bind(name)
                        .fetch_optional(&mut *tx)
                        .await?;
                if let Some(stored) = stored {
                    ensure!(
                        &stored == content,
                        "DTB {name} already exists with different contents; no records were imported"
                    );
                    skipped_dtbs += 1;
                } else {
                    insert_dtbs.push((name, content));
                }
            }
            let counts = Counts {
                boards: insert_boards.len(),
                dtbs: insert_dtbs.len(),
                skipped_boards,
                skipped_dtbs,
            };
            if dry_run {
                tx.rollback().await?;
                return Ok(counts);
            }
            for (name, content) in &insert_dtbs {
                sqlx::query(
                    "INSERT INTO dtb_records(name,size,sha256,content) VALUES ($1,$2,$3,$4)",
                )
                .bind(name)
                .bind(content.len() as i64)
                .bind(format!("{:x}", Sha256::digest(content)))
                .bind(content)
                .execute(&mut *tx)
                .await?;
            }
            for (id, payload) in &insert_boards {
                sqlx::query("INSERT INTO board_records(id,payload) VALUES ($1,$2)")
                    .bind(id)
                    .bind(payload)
                    .execute(&mut *tx)
                    .await?;
            }
            if postgres && (!insert_boards.is_empty() || !insert_dtbs.is_empty()) {
                sqlx::query(
                    "INSERT INTO audit_events(id,request_id,finished_at,actor_name,actor_kind,source,
                         action,summary,resource,result,details)
                     VALUES($1,$1,now(),'迁移工具','system','cli','board.import','导入开发板及关联 DTB','boards','success',$2)",
                )
                .bind(uuid::Uuid::new_v4())
                .bind(serde_json::json!({
                    "boards": insert_boards.len(),
                    "dtbs": insert_dtbs.len(),
                }))
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            Ok(counts)
        })
    }
}
