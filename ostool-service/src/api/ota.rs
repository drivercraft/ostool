//! Administrator endpoints for explicit axloader upgrades.

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{Request, StatusCode, header},
    routing::get,
};
use serde::Deserialize;

use crate::{
    api::error::ApiError,
    config::BootConfig,
    ota::{DeleteImageError, Image, Job, MAX_IMAGE_BYTES},
    state::BoardLeaseState,
};

pub fn routes<T: crate::runtime::SessionHost>() -> Router<T> {
    Router::new()
        .route(
            "/api/v1/admin/loader-images",
            get(list_images::<T>).post(upload_image::<T>),
        )
        .route(
            "/api/v1/admin/loader-images/{sha256}",
            axum::routing::delete(delete_image::<T>),
        )
        .route(
            "/api/v1/admin/boards/{board_id}/loader-updates",
            get(get_job::<T>).post(queue_job::<T>),
        )
        .route(
            "/api/v1/admin/boards/{board_id}/loader-updates/{update_id}",
            axum::routing::delete(cancel_job::<T>),
        )
}
async fn list_images<T: crate::runtime::SessionHost>(
    State(state): State<T>,
) -> Result<Json<Vec<Image>>, ApiError> {
    Ok(Json(state.ota.images().await?))
}

async fn upload_image<T: crate::runtime::SessionHost>(
    State(state): State<T>,
    request: Request<Body>,
) -> Result<
    (
        StatusCode,
        axum::extract::Extension<crate::api::Target>,
        Json<Image>,
    ),
    ApiError,
> {
    let length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or_else(|| ApiError::bad_request("Content-Length required"))?;
    if length == 0 {
        return Err(ApiError::bad_request("empty OTA image"));
    }
    if length > MAX_IMAGE_BYTES {
        return Err(ApiError::payload_too_large("OTA image exceeds 32 MiB"));
    }
    let version = request
        .headers()
        .get("X-Image-Version")
        .map(|value| value.to_str().map(str::to_owned))
        .transpose()
        .map_err(|_| ApiError::bad_request("invalid image version"))?;
    // Stage before opening a write transaction so a slow upload cannot
    // monopolize the SQLite writer or keep a PostgreSQL connection busy.
    use futures_util::StreamExt;
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
    let temp = tempfile::tempfile().map_err(anyhow::Error::from)?;
    let mut file = tokio::fs::File::from_std(temp);
    let mut digest = Sha256::new();
    let mut received = 0;
    let mut body = request.into_body().into_data_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| ApiError::bad_request("incomplete OTA image"))?;
        received += chunk.len();
        if received > length {
            return Err(ApiError::bad_request("incorrect Content-Length"));
        }
        digest.update(&chunk);
        file.write_all(&chunk).await.map_err(anyhow::Error::from)?;
    }
    if received != length {
        return Err(ApiError::bad_request("incorrect Content-Length"));
    }
    file.rewind().await.map_err(anyhow::Error::from)?;
    let image = state
        .ota
        .store_image(file, length, format!("{:x}", digest.finalize()), version)
        .await
        .map_err(|error| {
            ApiError::operation(
                error,
                StatusCode::BAD_REQUEST,
                "镜像校验失败，请检查文件格式",
            )
        })?;
    state.admin_events.invalidate(&["ota"]);
    Ok((
        StatusCode::CREATED,
        axum::extract::Extension(crate::api::Target(image.sha256.clone())),
        Json(image),
    ))
}

async fn delete_image<T: crate::runtime::SessionHost>(
    Path(sha256): Path<String>,
    State(state): State<T>,
) -> Result<StatusCode, ApiError> {
    state
        .ota
        .delete_image(&sha256)
        .await
        .map_err(|error| match error {
            DeleteImageError::InvalidDigest => ApiError::bad_request(error.to_string()),
            DeleteImageError::NotFound => ApiError::not_found(error.to_string()),
            DeleteImageError::InUse => ApiError::conflict(error.to_string()),
            DeleteImageError::Database(_) => ApiError::internal(error.to_string()),
        })?;
    state.admin_events.invalidate(&["ota"]);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(schemars::JsonSchema, Deserialize)]
#[schemars(rename = "QueueLoaderRequest")]
pub struct QueueRequest {
    image_sha256: String,
}

async fn queue_job<T: crate::runtime::SessionHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
    Json(request): Json<QueueRequest>,
) -> Result<(StatusCode, Json<Job>), ApiError> {
    let _inventory = state.board_inventory_gate.lock().await;
    let board = state
        .boards
        .read()
        .await
        .get(&board_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("board not found"))?;
    if board.disabled {
        return Err(ApiError::conflict("board is disabled"));
    }
    if !matches!(&board.boot, BootConfig::UefiHttp(_)) {
        return Err(ApiError::conflict("loader OTA requires a UEFI HTTP board"));
    }
    let mac = board
        .network_identity
        .as_ref()
        .ok_or_else(|| ApiError::conflict("board lacks a configured MAC"))?
        .mac_address;
    if state
        .loader_registry
        .snapshots()
        .await
        .into_iter()
        .any(|device| device.mac_address == mac && device.online && device.conflict)
    {
        return Err(ApiError::conflict(
            "loader OTA requires a device without identity conflicts",
        ));
    }
    let runtime = state
        .board_runtime_status(&board_id)
        .await
        .ok_or_else(|| ApiError::not_found("board runtime not found"))?;
    if runtime.active_session_id.is_some() || runtime.lease_state != BoardLeaseState::Idle {
        return Err(ApiError::conflict("board has an active session"));
    }
    let job = state
        .ota
        .queue(board_id, mac, &request.image_sha256)
        .await
        .map_err(|error| {
            ApiError::operation(
                error,
                StatusCode::CONFLICT,
                "当前设备或任务状态不允许此操作",
            )
        })?;
    state.admin_events.invalidate(&["ota"]);
    Ok((StatusCode::CREATED, Json(job.management_view())))
}

async fn get_job<T: crate::runtime::SessionHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
) -> Result<Json<Option<Job>>, ApiError> {
    if !state.boards.read().await.contains_key(&board_id) {
        return Err(ApiError::not_found("board not found"));
    }
    Ok(Json(
        state.ota.job(&board_id).await.map(Job::management_view),
    ))
}

async fn cancel_job<T: crate::runtime::SessionHost>(
    Path((board_id, update_id)): Path<(String, String)>,
    State(state): State<T>,
) -> Result<Json<Job>, ApiError> {
    let job = state
        .ota
        .cancel(&board_id, &update_id)
        .await
        .map_err(|error| {
            ApiError::operation(
                error,
                StatusCode::CONFLICT,
                "当前设备或任务状态不允许此操作",
            )
        })?;
    state.admin_events.invalidate(&["ota"]);
    Ok(Json(job.management_view()))
}
