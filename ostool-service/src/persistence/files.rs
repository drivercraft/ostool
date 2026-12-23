//! Authoritative, chunked session artifacts. Disk copies are rebuildable.
use super::Database;
use crate::persistence::sql;
use crate::tftp::files::{self, TftpFileRef};
use anyhow::{Context, ensure};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

pub const CHUNK_SIZE: usize = 256 * 1024;
#[derive(Clone, Debug)]
pub struct SessionFileStore {
    database: Database,
    #[cfg(unix)]
    cache_mode: u32,
}
#[derive(Clone, Debug)]
pub struct StoredFile {
    pub id: Uuid,
    pub session_id: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub uploaded_at: DateTime<Utc>,
}
impl StoredFile {
    pub fn reference(&self, root: &Path) -> anyhow::Result<TftpFileRef> {
        Ok(TftpFileRef {
            filename: Path::new(&self.path)
                .file_name()
                .context("missing filename")?
                .to_str()
                .context("invalid filename")?
                .into(),
            disk_path: files::disk_path(root, &self.session_id, &self.path)?,
            relative_path: files::session_relative_path(&self.session_id, &self.path)?,
            size: self.size,
            uploaded_at: self.uploaded_at,
        })
    }
}
impl SessionFileStore {
    pub fn new(database: Database) -> Self {
        Self {
            database,
            #[cfg(unix)]
            cache_mode: 0o600,
        }
    }

    #[cfg(unix)]
    pub(crate) fn with_external_reader(mut self) -> Self {
        self.cache_mode = 0o644;
        self
    }
    pub async fn get(&self, sid: &str, path: &str) -> anyhow::Result<Option<StoredFile>> {
        let path = files::normalize_relative_path(path)?;
        self.database
            .query(sql::files::FILE)
            .bind(sid)
            .bind(path)
            .fetch_optional()
            .await?
            .as_ref()
            .map(from_row)
            .transpose()
    }
    pub async fn get_by_id(&self, id: Uuid) -> anyhow::Result<Option<StoredFile>> {
        self.database
            .query(sql::files::FILE_BY_ID)
            .bind(id)
            .fetch_optional()
            .await?
            .as_ref()
            .map(from_row)
            .transpose()
    }
    pub async fn list(&self, sid: &str) -> anyhow::Result<Vec<StoredFile>> {
        self.database
            .query(sql::files::LIST_FILES)
            .bind(sid)
            .fetch_all()
            .await?
            .iter()
            .map(from_row)
            .collect()
    }
    pub async fn usage(
        &self,
        sid: &str,
        path: &str,
        user: Option<Uuid>,
    ) -> anyhow::Result<(u64, u64, u64, u64, u64)> {
        let row = self
            .database
            .query(sql::files::USAGE)
            .bind(sid)
            .bind(path)
            .bind(user)
            .fetch_one()
            .await?;
        Ok((
            row.try_get::<i64, _>("total")?.try_into()?,
            row.try_get::<i64, _>("own")?.try_into()?,
            row.try_get::<i64, _>("count")?.try_into()?,
            row.try_get::<i64, _>("old")?.try_into()?,
            row.try_get::<i64, _>("user_total")?.try_into()?,
        ))
    }
    pub async fn stage_path(
        &self,
        sid: &str,
        path: &str,
        source: &Path,
    ) -> anyhow::Result<StagedFile> {
        let mut file = tokio::fs::File::open(source).await?;
        self.write(sid, path, &mut file, false).await
    }
    pub async fn write_bytes(
        &self,
        sid: &str,
        path: &str,
        bytes: &[u8],
    ) -> anyhow::Result<StoredFile> {
        self.write(sid, path, &mut &*bytes, true)
            .await?
            .commit()
            .await
    }
    async fn write(
        &self,
        sid: &str,
        path: &str,
        source: &mut (impl AsyncRead + Unpin),
        require_active: bool,
    ) -> anyhow::Result<StagedFile> {
        let path = files::normalize_relative_path(path)?;
        let mut tx = self.database.begin().await?;
        tx.lock_artifacts().await?;
        tx.lock_session(sid).await?;
        if require_active {
            ensure!(session_active(&mut tx, sid).await?, "session has ended");
        }
        tx.query(sql::files::REMOVE_FILE)
            .bind(sid)
            .bind(&path)
            .execute()
            .await?;
        let id = Uuid::new_v4();
        let uploaded_at: DateTime<Utc> = tx
            .query(sql::files::NEW_FILE)
            .bind(id)
            .bind(sid)
            .bind(&path)
            .scalar_one()
            .await?;
        let mut digest = Sha256::new();
        let mut size = 0u64;
        let mut index = 0i64;
        let mut buffer = vec![0; CHUNK_SIZE];
        loop {
            // Fill stable chunk boundaries even when AsyncRead yields short reads.
            let mut filled = 0;
            while filled < buffer.len() {
                let n = source.read(&mut buffer[filled..]).await?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                break;
            }
            digest.update(&buffer[..filled]);
            size += filled as u64;
            tx.query(sql::files::WRITE_CHUNK)
                .bind(id)
                .bind(index)
                .bind(&buffer[..filled])
                .execute()
                .await?;
            index += 1;
        }
        let sha256 = format!("{:x}", digest.finalize());
        tx.query(sql::files::SEAL_FILE)
            .bind(id)
            .bind(i64::try_from(size)?)
            .bind(&sha256)
            .execute()
            .await?;
        Ok(StagedFile {
            tx,
            file: StoredFile {
                id,
                session_id: sid.into(),
                path,
                size,
                sha256,
                uploaded_at,
            },
        })
    }
    pub async fn chunk(&self, id: Uuid, index: u64) -> anyhow::Result<Vec<u8>> {
        self.database
            .query(sql::files::CHUNK)
            .bind(id)
            .bind(i64::try_from(index)?)
            .scalar_optional()
            .await?
            .context("session file chunk not found")
    }
    pub async fn read(&self, file: &StoredFile) -> anyhow::Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(usize::try_from(file.size)?);
        let mut connection = self.database.begin().await?;
        copy_verified(&mut connection, file, &mut bytes).await?;
        connection.commit().await?;
        Ok(bytes)
    }
    pub async fn materialize(&self, file: &StoredFile, root: &Path) -> anyhow::Result<TftpFileRef> {
        let mut tx = self.database.begin().await?;
        tx.lock_session(&file.session_id).await?;
        let present: bool = tx
            .query(sql::files::FILE_EXISTS)
            .bind(file.id)
            .scalar_one()
            .await?;
        ensure!(
            present && session_active(&mut tx, &file.session_id).await?,
            "session file has ended"
        );
        let reference = file.reference(root)?;
        files::prepare_session_parent(root, &file.session_id, &file.path)?;
        let temp = tempfile::NamedTempFile::new_in(
            reference.disk_path.parent().context("invalid cache path")?,
        )?;
        let mut output = tokio::fs::File::from_std(temp.reopen()?);
        copy_verified(&mut tx, file, &mut output).await?;
        output.flush().await?;
        drop(output);
        ensure!(
            session_active(&mut tx, &file.session_id).await?,
            "session has ended"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(self.cache_mode))?;
        }
        temp.persist(&reference.disk_path)?;
        tx.commit().await?;
        Ok(reference)
    }
    pub async fn delete(&self, sid: &str, path: &str) -> anyhow::Result<()> {
        let path = files::normalize_relative_path(path)?;
        let mut tx = self.database.begin().await?;
        tx.lock_session(sid).await?;
        tx.query(sql::files::REMOVE_FILE)
            .bind(sid)
            .bind(path)
            .execute()
            .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn delete_session(&self, sid: &str) -> anyhow::Result<()> {
        let mut tx = self.database.begin().await?;
        tx.lock_session(sid).await?;
        tx.query(sql::files::DELETE_FILES)
            .bind(sid)
            .execute()
            .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn cleanup_ended(&self) -> anyhow::Result<()> {
        let ids: Vec<String> = self
            .database
            .query(sql::files::ENDED_FILES)
            .scalar_all()
            .await?;
        for id in ids {
            self.delete_session(&id).await?;
        }
        Ok(())
    }
}
// Stream complete artifacts in primary-key order. HTTP range downloads still
// release the database connection before waiting for the client to consume a chunk.
async fn copy_verified(
    connection: &mut crate::persistence::query::Transaction,
    file: &StoredFile,
    output: &mut (impl AsyncWrite + Unpin),
) -> anyhow::Result<()> {
    copy_chunks(
        connection.query(sql::files::CHUNKS).bind(file.id),
        file.size,
        &file.sha256,
        output,
    )
    .await
}

pub(crate) async fn copy_chunks(
    query: super::query::Query<'_>,
    expected_size: u64,
    sha256: &str,
    output: &mut (impl AsyncWrite + Unpin),
) -> anyhow::Result<()> {
    let mut rows = query.fetch();
    let mut digest = Sha256::new();
    let mut size = 0u64;
    let mut index = 0i64;
    while let Some(row) = rows.try_next().await? {
        ensure!(
            row.try_get::<i64, _>("chunk_index")? == index,
            "artifact chunk not found"
        );
        let chunk: &[u8] = row.try_get("content")?;
        size += chunk.len() as u64;
        ensure!(size <= expected_size, "artifact integrity check failed");
        digest.update(chunk);
        output.write_all(chunk).await?;
        index += 1;
    }
    ensure!(
        size == expected_size && format!("{:x}", digest.finalize()) == sha256,
        "artifact integrity check failed"
    );
    Ok(())
}

fn from_row(row: &crate::persistence::query::Record) -> anyhow::Result<StoredFile> {
    Ok(StoredFile {
        id: row.try_get("id")?,
        session_id: row.try_get("session_id")?,
        path: row.try_get("path")?,
        size: row.try_get::<i64, _>("size")?.try_into()?,
        sha256: row.try_get("sha256")?,
        uploaded_at: row.try_get("uploaded_at")?,
    })
}

/// Unpublished transaction; dropping it restores the previous artifact atomically.
pub struct StagedFile {
    pub tx: crate::persistence::query::Transaction,
    pub file: StoredFile,
}
impl StagedFile {
    pub async fn commit(self) -> anyhow::Result<StoredFile> {
        self.tx.commit().await?;
        Ok(self.file)
    }
    pub async fn usage(&mut self, owner: Option<Uuid>) -> anyhow::Result<(u64, u64, u64, u64)> {
        let row = self
            .tx
            .query(sql::files::STAGED_USAGE)
            .bind(&self.file.session_id)
            .bind(owner)
            .fetch_one()
            .await?;
        Ok((
            row.try_get::<i64, _>("total")?.try_into()?,
            row.try_get::<i64, _>("own")?.try_into()?,
            row.try_get::<i64, _>("count")?.try_into()?,
            row.try_get::<i64, _>("user_total")?.try_into()?,
        ))
    }
}

async fn session_active(
    tx: &mut crate::persistence::query::Transaction,
    sid: &str,
) -> anyhow::Result<bool> {
    Ok(tx
        .query(sql::files::SESSION_ACTIVE)
        .bind(sid)
        .scalar_one()
        .await?)
}
