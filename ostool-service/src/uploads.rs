//! Bounded streaming uploads. A session's file lock orders commits and release cleanup.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    response::Response,
};
use futures_util::StreamExt;
use mime_guess::from_path;
use sha2::{Digest, Sha256};
use tokio::{io::AsyncWriteExt, sync::Mutex};

use crate::{
    api::error::ApiError,
    config::UploadLimitsConfig,
    persistence::{query::Transaction, sql},
    tftp::files::TftpFileRef,
};

#[async_trait::async_trait]
pub trait UploadHost: crate::runtime::SessionHost {
    type Credential: Clone + Send + Sync + 'static;
    async fn upload_limits(&self) -> UploadLimitsConfig;
    async fn boot_base(&self) -> Result<url::Url, ApiError>;
    async fn boot_url(&self, sid: &str, path: &str) -> Result<url::Url, ApiError> {
        crate::api::router::http_boot_url(self.boot_base().await?, sid, path)
    }
    fn user_id(credential: &Self::Credential) -> uuid::Uuid;
    async fn authorize_upload(
        &self,
        credential: &Self::Credential,
        sid: &str,
        tx: Option<&mut Transaction>,
    ) -> Result<(), ApiError>;
}

#[async_trait::async_trait]
impl UploadHost for crate::AppState {
    type Credential = std::convert::Infallible;
    async fn upload_limits(&self) -> UploadLimitsConfig {
        self.config.read().await.upload_limits.clone()
    }
    async fn boot_base(&self) -> Result<url::Url, ApiError> {
        let config = self.config.read().await;
        if !config.http_boot.enabled {
            return Err(ApiError::conflict("HTTP Boot is disabled"));
        }
        crate::api::router::http_boot_public_base_url(&config)
    }
    fn user_id(c: &Self::Credential) -> uuid::Uuid {
        match *c {}
    }
    async fn authorize_upload(
        &self,
        c: &Self::Credential,
        _sid: &str,
        _tx: Option<&mut Transaction>,
    ) -> Result<(), ApiError> {
        match *c {}
    }
}

#[derive(Clone)]
pub struct Uploads {
    active: Arc<AtomicUsize>,
    commits: Arc<Mutex<()>>,
    users: Arc<StdMutex<BTreeMap<uuid::Uuid, u32>>>,
    pub(crate) downloads: Arc<tokio::sync::Semaphore>,
}
impl Default for Uploads {
    fn default() -> Self {
        Self {
            active: Arc::default(),
            commits: Arc::default(),
            users: Arc::default(),
            downloads: Arc::new(tokio::sync::Semaphore::new(16)),
        }
    }
}
struct Slot {
    active: Arc<AtomicUsize>,
    users: Arc<StdMutex<BTreeMap<uuid::Uuid, u32>>>,
    owner: Option<uuid::Uuid>,
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
        if let Some(owner) = self.owner {
            let mut users = self.users.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(count) = users.get_mut(&owner) {
                *count -= 1;
                if *count == 0 {
                    users.remove(&owner);
                }
            }
        }
    }
}

/// Called before serving requests; interrupted uploads are never published session files.
pub async fn cleanup_interrupted(state: &crate::runtime::Runtime) -> anyhow::Result<()> {
    state.session_files.cleanup_ended().await?;
    let root = state
        .tftp_manager
        .read()
        .await
        .root_dir()
        .join("ostool/.incoming");
    tokio::fs::create_dir_all(&root).await?;
    let mut entries = tokio::fs::read_dir(&root).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_type().await?.is_file()
            && entry.file_name().to_string_lossy().starts_with("upload-")
        {
            tokio::fs::remove_file(entry.path()).await?;
        }
    }
    let sessions = state
        .tftp_manager
        .read()
        .await
        .root_dir()
        .join("ostool/sessions");
    if let Ok(mut entries) = tokio::fs::read_dir(&sessions).await {
        let mut ids = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            let id = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().await?.is_dir() && uuid::Uuid::parse_str(&id).is_ok() {
                ids.push(id);
            }
        }
        let ended: Vec<String> = state
            .database
            .query(sql::files::ENDED_SESSIONS)
            .bind_strings(ids)
            .scalar_all()
            .await?;
        for id in ended {
            tokio::fs::remove_dir_all(sessions.join(id)).await?;
        }
    }
    Ok(())
}
pub async fn store<T: UploadHost>(
    state: &T,
    sid: &str,
    path: &str,
    request: Request<Body>,
    label: &str,
) -> Result<(TftpFileRef, u64, String), ApiError> {
    receive(state, sid, request, label)
        .await?
        .commit(state, sid, path)
        .await
}

/// Holds admission slots and the session upload gate until publication or drop.
/// A rejected or cancelled upload never becomes a published session file.
pub(crate) struct PendingUpload<T: UploadHost> {
    temp: tempfile::NamedTempFile,
    deadline: tokio::time::Instant,
    size: u64,
    sha256: String,
    credential: Option<T::Credential>,
    limits: crate::config::UploadLimitsConfig,
    session: Arc<crate::session::SessionState>,
    manager: Arc<dyn crate::tftp::service::TftpManager>,
    _slot: Slot,
    _upload: tokio::sync::OwnedMutexGuard<()>,
}
impl<T: UploadHost> PendingUpload<T> {
    pub async fn within_deadline<F: std::future::Future>(
        &self,
        future: F,
    ) -> Result<F::Output, ApiError> {
        if self.session.is_stop_requested() || self.session.is_releasing() {
            return Err(ApiError::conflict("会话已结束，上传已取消"));
        }
        if tokio::time::Instant::now() >= self.deadline {
            return Err(upload_timeout());
        }
        let mut shutdown = self.session.subscribe_shutdown();
        tokio::select! {biased;
            _=shutdown.wait_for(|value|*value)=>Err(ApiError::conflict("会话已结束，上传已取消")),
            result=tokio::time::timeout_at(self.deadline,future)=>result.map_err(|_|upload_timeout()),
        }
    }
    pub async fn commit(
        self,
        state: &T,
        sid: &str,
        path: &str,
    ) -> Result<(TftpFileRef, u64, String), ApiError> {
        let deadline = self.deadline;
        if self.session.is_stop_requested() || self.session.is_releasing() {
            return Err(ApiError::conflict("会话已结束，上传已取消"));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(upload_timeout());
        }
        let mut shutdown = self.session.subscribe_shutdown();
        tokio::select! {biased;
            _=shutdown.wait_for(|value|*value)=>Err(ApiError::conflict("会话已结束，上传已取消")),
            result=tokio::time::timeout_at(deadline,self.publish(state,sid,path))=>result.map_err(|_|upload_timeout())?,
        }
    }
    async fn publish(
        self,
        state: &T,
        sid: &str,
        path: &str,
    ) -> Result<(TftpFileRef, u64, String), ApiError> {
        let Self {
            temp,
            deadline: _,
            size,
            sha256,
            credential,
            limits,
            session,
            manager,
            _slot,
            _upload,
        } = self;
        let _commit = state.uploads.commits.lock().await;
        let _rental = state.admission_gate.lock().await;
        let _files = session.file_gate.lock().await;
        let snapshot = session.snapshot().await;
        if session.is_stop_requested()
            || session.is_releasing()
            || snapshot.expires_at <= chrono::Utc::now()
        {
            return Err(ApiError::conflict("会话已结束，上传已取消"));
        }
        if let Some(c) = &credential {
            state.authorize_upload(c, sid, None).await?;
        }
        crate::api::router::ensure_session_file_writable(session.board(), path)?;
        let owner = credential.as_ref().map(T::user_id);
        let exists = state.session_files.get(sid, path).await?.is_some();
        let (total, own, count, old, user_total) =
            state.session_files.usage(sid, path, owner).await?;
        if own.saturating_sub(old) + size > limits.session_total_max_mib as u64 * 1024 * 1024
            || count + u64::from(!exists) > limits.session_max_files as u64
        {
            return Err(ApiError::payload_too_large("会话文件数量或总容量超出限制"));
        }
        if credential.is_some()
            && user_total.saturating_sub(old) + size
                > limits.user_total_max_mib as u64 * 1024 * 1024
        {
            return Err(ApiError::payload_too_large("账号文件总容量超出限制"));
        }
        if total.saturating_sub(old) + size > limits.storage_max_mib as u64 * 1024 * 1024 {
            return Err(ApiError::payload_too_large("会话文件存储总容量超出限制"));
        }
        if fs4::available_space(manager.root_dir()).map_err(anyhow::Error::from)? < 64 * 1024 * 1024
        {
            return Err(ApiError::service_unavailable("文件存储可用空间不足"));
        }
        if session.is_stop_requested() || session.snapshot().await.expires_at <= chrono::Utc::now()
        {
            return Err(ApiError::conflict("会话已结束，上传已取消"));
        }
        let mut staged = state
            .session_files
            .stage_path(sid, path, temp.path())
            .await?;
        if staged.file.size != size || staged.file.sha256 != sha256 {
            return Err(ApiError::internal("上传内容在提交期间发生变化"));
        }
        // Recheck against the same transaction after writing content, using the
        // database's real clock rather than the transaction start timestamp.
        if let Some(c) = &credential {
            state.authorize_upload(c, sid, Some(&mut staged.tx)).await?;
        }
        let (total, own, count, user_total) = staged.usage(owner).await?;
        if own > limits.session_total_max_mib as u64 * 1024 * 1024
            || count > limits.session_max_files as u64
            || total > limits.storage_max_mib as u64 * 1024 * 1024
            || (owner.is_some() && user_total > limits.user_total_max_mib as u64 * 1024 * 1024)
        {
            return Err(ApiError::payload_too_large("文件存储数量或容量超出限制"));
        }
        if session.is_stop_requested()
            || session.is_releasing()
            || session.snapshot().await.expires_at <= chrono::Utc::now()
        {
            return Err(ApiError::conflict("会话已结束，上传已取消"));
        }
        let stored = staged.commit().await?;
        // UART caches are materialized from the database only when a transport
        // needs a path. A cache failure cannot change the committed upload.
        Ok((stored.reference(manager.root_dir())?, size, sha256))
    }
}

pub(crate) async fn receive<T: UploadHost>(
    state: &T,
    sid: &str,
    request: Request<Body>,
    label: &str,
) -> Result<PendingUpload<T>, ApiError> {
    let limits = state.upload_limits().await;
    let deadline =
        tokio::time::Instant::now() + Duration::from_secs(limits.upload_timeout_secs as u64);
    if request
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > limits.session_file_max_mib as u64 * 1024 * 1024)
    {
        return Err(ApiError::payload_too_large(format!(
            "{label} upload body exceeds limit of {} MiB",
            limits.session_file_max_mib
        )));
    }
    let mut active = state.uploads.active.load(Ordering::Acquire);
    loop {
        if active >= limits.max_concurrent_uploads as usize {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "upload_busy",
                "上传并发已满，请稍后重试",
            )
            .with_retry_after(2));
        }
        match state.uploads.active.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(current) => active = current,
        }
    }
    let credential = request.extensions().get::<T::Credential>().cloned();
    let mut slot = Slot {
        active: state.uploads.active.clone(),
        users: state.uploads.users.clone(),
        owner: None,
    };
    if let Some(credential) = &credential {
        let mut users = state
            .uploads
            .users
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let count = users.entry(T::user_id(credential)).or_default();
        if *count >= limits.user_max_concurrent_uploads {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "upload_busy",
                "该账号上传并发已满",
            )
            .with_retry_after(2));
        }
        *count += 1;
        slot.owner = Some(T::user_id(credential));
    }
    let session = state
        .session_state(sid)
        .await
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    let _upload = session
        .upload_gate
        .clone()
        .try_lock_owned()
        .map_err(|_| ApiError::conflict("该会话已有上传正在进行"))?;
    let manager = state.tftp_manager.read().await.clone();
    tokio::fs::create_dir_all(manager.root_dir())
        .await
        .map_err(anyhow::Error::from)?;
    let reserved = state.uploads.active.load(Ordering::Acquire) as u64
        * limits.session_file_max_mib as u64
        * 1024
        * 1024;
    if fs4::available_space(manager.root_dir()).map_err(anyhow::Error::from)?
        < reserved + 64 * 1024 * 1024
    {
        return Err(ApiError::service_unavailable("文件存储可用空间不足"));
    }
    let incoming = manager.root_dir().join("ostool/.incoming");
    tokio::fs::create_dir_all(&incoming)
        .await
        .map_err(anyhow::Error::from)?;
    let temp = tempfile::Builder::new()
        .prefix(&format!("upload-{}-", uuid::Uuid::new_v4()))
        .tempfile_in(&incoming)
        .map_err(anyhow::Error::from)?;
    let mut file = tokio::fs::File::from_std(temp.reopen().map_err(anyhow::Error::from)?);
    let mut body = request.into_body().into_data_stream();
    let mut size = 0u64;
    let mut digest = Sha256::new();
    let max = limits.session_file_max_mib as u64 * 1024 * 1024;
    let mut shutdown = session.subscribe_shutdown();
    let receive = async {
        loop {
            let chunk = tokio::time::timeout(Duration::from_secs(15), body.next())
                .await
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::REQUEST_TIMEOUT,
                        "upload_timeout",
                        "上传数据等待超时",
                    )
                })?;
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|_| ApiError::bad_request("读取上传数据失败"))?;
            size = size
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| ApiError::payload_too_large("上传文件过大"))?;
            if size > max {
                return Err(ApiError::payload_too_large(format!(
                    "{label} upload body exceeds limit of {} MiB",
                    limits.session_file_max_mib
                )));
            }
            digest.update(&chunk);
            file.write_all(&chunk).await.map_err(anyhow::Error::from)?;
        }
        file.flush().await.map_err(anyhow::Error::from)?;
        Ok::<_, ApiError>(())
    };
    tokio::select! {
        biased;
        _=shutdown.wait_for(|stopped|*stopped)=>return Err(ApiError::conflict("会话已结束，上传已取消")),
        result=tokio::time::timeout_at(deadline,receive)=>{
            result.map_err(|_|ApiError::new(StatusCode::REQUEST_TIMEOUT,"upload_timeout","上传总时间超出限制"))??;
        }
    }
    drop(file);
    Ok(PendingUpload {
        temp,
        deadline,
        size,
        sha256: format!("{:x}", digest.finalize()),
        credential,
        limits,
        session,
        manager,
        _slot: slot,
        _upload,
    })
}

fn upload_timeout() -> ApiError {
    ApiError::new(
        StatusCode::REQUEST_TIMEOUT,
        "upload_timeout",
        "上传总时间超出限制",
    )
}
pub async fn read_session_file_response(
    state: &impl UploadHost,
    session_id: &str,
    relative_path: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let stored = state
        .session_files
        .get(session_id, relative_path)
        .await?
        .ok_or_else(|| ApiError::not_found("session file not found"))?;
    read_stored_file_response(state, stored, headers).await
}

pub async fn read_stored_file_response(
    state: &impl UploadHost,
    stored: crate::persistence::files::StoredFile,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let file_len =
        usize::try_from(stored.size).map_err(|_| ApiError::internal("session file too large"))?;
    let content_type = from_path(&stored.path).first_or_octet_stream().to_string();
    let content_type = HeaderValue::from_str(&content_type).map_err(|err| {
        ApiError::service_unavailable(format!("invalid content type `{content_type}`: {err}"))
    })?;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| parse_single_byte_range(v, file_len));
    let (start, length) = range
        .map(|(start, end)| (start, end - start + 1))
        .unwrap_or((0, file_len));
    let files = state.session_files.clone();
    let session = state
        .session_state(&stored.session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    let global = state
        .uploads
        .downloads
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "download_busy",
                "下载并发已满",
            )
            .with_retry_after(2)
        })?;
    let own = session.downloads.clone().try_acquire_owned().map_err(|_| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "download_busy",
            "该会话下载并发已满",
        )
        .with_retry_after(2)
    })?;
    let mut shutdown = session.subscribe_shutdown();
    let timeout =
        std::time::Duration::from_secs(state.upload_limits().await.upload_timeout_secs as u64);
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        let _slots = (global, own);
        let transfer = async {
            let mut remaining = length;
            let mut position = start;
            while remaining > 0 {
                let chunk = files
                    .chunk(
                        stored.id,
                        (position / crate::persistence::files::CHUNK_SIZE) as u64,
                    )
                    .await
                    .map_err(std::io::Error::other)?;
                let offset = position % crate::persistence::files::CHUNK_SIZE;
                let n = remaining.min(chunk.len().saturating_sub(offset));
                if n == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "file changed during download",
                    ));
                }
                let bytes = Bytes::from(chunk).slice(offset..offset + n);
                position += n;
                remaining -= n;
                sender.send(Ok(bytes)).await.map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::BrokenPipe, "download closed")
                })?;
            }
            Ok::<_, std::io::Error>(())
        };
        let result = tokio::select! {
            biased;
            _=shutdown.wait_for(|stopped|*stopped)=>Err(std::io::Error::other("session ended")),
            result=tokio::time::timeout(timeout,transfer)=>result.unwrap_or_else(|_|Err(std::io::Error::new(std::io::ErrorKind::TimedOut,"download timed out"))),
        };
        if let Err(error) = result {
            let _ = sender.try_send(Err(error));
        }
    });
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|chunk| (chunk, receiver))
    });
    let mut response = Response::new(Body::from_stream(stream));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&length.to_string()).expect("numeric length"),
    );
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some((start, end)) = range {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{file_len}"))
                .expect("numeric byte range"),
        );
    }
    Ok(response)
}

fn parse_single_byte_range(range: &str, len: usize) -> Option<(usize, usize)> {
    let value = range.strip_prefix("bytes=")?;
    if value.contains(',') {
        return None;
    }
    let (start, end) = value.split_once('-')?;
    if start.is_empty() {
        return None;
    }
    let start = start.parse::<usize>().ok()?;
    let mut end = if end.is_empty() {
        len.checked_sub(1)?
    } else {
        end.parse::<usize>().ok()?
    };
    if start >= len {
        return None;
    }
    end = end.min(len - 1);
    if start > end {
        return None;
    }
    Some((start, end))
}
