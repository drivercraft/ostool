//! Session-owned U-Boot orchestration. Device network parameters never leave the server.
use crate::{AppState, BootConfig, api::error::ApiError, session::SessionState};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::post,
};
pub use ostool_service::uboot::session::{BootRequest, PrepareRequest, Prepared};
use std::time::Duration;
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/sessions/{session_id}/uboot/prepare",
            post(prepare).get(prepared),
        )
        .route("/api/v1/sessions/{session_id}/uboot/boot", post(boot))
}
async fn active(state: &AppState, id: &str) -> Result<std::sync::Arc<SessionState>, ApiError> {
    let s = state
        .session_state(id)
        .await
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    if s.is_stop_requested()
        || s.is_releasing()
        || s.snapshot().await.expires_at <= chrono::Utc::now()
    {
        return Err(ApiError::conflict("会话已结束"));
    }
    if !matches!(s.board().boot, BootConfig::Uboot(_)) {
        return Err(ApiError::bad_request("设备不使用 U-Boot"));
    }
    Ok(s)
}
async fn prepare(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Json(request): Json<PrepareRequest>,
) -> Result<StatusCode, ApiError> {
    if request.commands.len() > 64
        || request
            .commands
            .iter()
            .any(|c| c.len() > 8192 || c.chars().any(char::is_control))
        || request.commands.iter().map(String::len).sum::<usize>() > 32768
        || request
            .timeout_secs
            .is_some_and(|t| !(1..=600).contains(&t))
    {
        return Err(ApiError::bad_request("启动命令或超时参数无效"));
    }
    let s = active(&state, &id).await?;
    if !s.board().serial_available() {
        return Err(ApiError::conflict("设备未配置串口"));
    }
    let mut slot = s.uboot.request.lock().await;
    if slot.is_some() || s.uboot.prepared.borrow().is_some() || s.snapshot().await.serial_connected
    {
        return Err(ApiError::conflict("启动准备已提交或串口已连接"));
    }
    *slot = Some(request);
    Ok(StatusCode::ACCEPTED)
}
async fn prepared(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<Prepared>, ApiError> {
    let s = active(&state, &id).await?;
    let mut ready = s.uboot.prepared.subscribe();
    let mut shutdown = s.subscribe_shutdown();
    let result = tokio::select! {
        r=tokio::time::timeout(Duration::from_secs(610),ready.wait_for(|r|r.is_some())) =>
            r.map_err(|_|ApiError::conflict("等待设备启动准备超时"))?
                .map_err(|_|ApiError::conflict("会话已结束"))?.as_ref().unwrap().clone(),
        _=shutdown.wait_for(|v|*v)=>return Err(ApiError::conflict("会话已结束")),
    };
    result
        .map(Json)
        .map_err(|_| ApiError::service_unavailable("设备启动准备失败，请联系管理员"))
}
async fn boot(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Json(mut request): Json<BootRequest>,
) -> Result<StatusCode, ApiError> {
    request.path = crate::tftp::files::normalize_relative_path(&request.path)
        .map_err(|_| ApiError::bad_request("启动文件路径无效"))?;
    if !request
        .path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b))
        || request
            .cmdline
            .as_ref()
            .is_some_and(|c| !httpboot_protocol::valid_host_cmdline(c) || c.contains('\''))
    {
        return Err(ApiError::bad_request("启动参数无效"));
    }
    let s = active(&state, &id).await?;
    if !s
        .uboot
        .prepared
        .borrow()
        .as_ref()
        .is_some_and(Result::is_ok)
    {
        return Err(ApiError::conflict("设备尚未准备好"));
    }
    let _files = s.file_gate.lock().await;
    if state
        .tftp_manager
        .read()
        .await
        .get_session_file(&id, &request.path)
        .await?
        .is_none()
    {
        return Err(ApiError::not_found("启动文件不存在"));
    }
    let mut slot = s.uboot.boot.lock().await;
    if slot.is_some() {
        return Err(ApiError::conflict("启动请求已提交"));
    }
    *slot = Some(request);
    s.uboot.changed.notify_one();
    Ok(StatusCode::ACCEPTED)
}
