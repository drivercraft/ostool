use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use axum::{
    Router,
    body::{Bytes, to_bytes},
    extract::{Path, Request, State, WebSocketUpgrade},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use futures_util::future::join_all;
use httpboot_protocol::{
    BootFile, DEVICE_PROTOCOL_VERSION_HEADER, LoaderStatusResponse, MAX_HTTP_BOOT_INITRAMFS_BYTES,
    MacAddress, UNSUPPORTED_PROTOCOL_CODE, UNSUPPORTED_PROTOCOL_MESSAGE, valid_host_cmdline,
    validate_device_protocol_version_header,
};
use url::Url;

use crate::{
    api::{
        error::ApiError,
        models::{
            ActionResponse, AdminBoardSummary, AdminBoardUpsertRequest, AdminOverviewResponse,
            AdminServerConfigReadonly, AdminSessionsResponse, AdminTftpStatusResponse,
            BoardPowerAction, BoardPowerStatusResponse, BoardRuntimeStatusResponse,
            BoardTypeSummary, BootProfileResponse, CreateSessionRequestWithBoardId,
            CreateVirtualDeviceRequest, DtbFileResponse, HeartbeatResponse, HttpBootFileResponse,
            KernelPublishResponse, LoaderDeviceSummary, NetworkInterfaceSummary, SerialPortSummary,
            SerialStatusResponse, SessionCreatedResponse, SessionDetailResponse,
            SessionDtbResponse, SharedSessionFileResponse, TftpSessionResponse,
            VirtualDeviceSummary, VirtualDevicesResponse,
        },
    },
    board_pool::BoardAllocationWithIdStatus,
    config::{BoardConfig, BootConfig, PowerManagementConfig, ServerConfig, UbootNetworkMode},
    http_boot::publish::{KernelPublishInput, publish_kernel},
    persistence::dtbs::{board_preset_dtb_name, normalize_dtb_name},
    power::{PowerAction, PowerActionError},
    serial::{
        discovery::list_serial_ports as discover_serial_ports,
        discovery::resolve_serial_config,
        network::{
            default_non_loopback_interface_name,
            list_network_interfaces as discover_network_interfaces,
        },
        ws::run_serial_ws,
    },
    session::SessionStopReason,
    session::{SessionBootCommand, SessionState},
    state::{AppState, BoardLeaseState, TouchSessionError},
    tftp::{
        files::{TftpFileRef, normalize_relative_path},
        status::resolve_interface_ipv4,
    },
    uploads::{UploadHost, read_session_file_response},
};

pub const DTB_UPLOAD_MAX_MIB: u32 = 10;

pub fn shared_routes<T: BoardHost + FileHost + SerialHost + crate::admin_power::PowerHost>()
-> Router<T> {
    Router::new()
        .merge(crate::jobs::routes::<T>())
        .route(
            "/api/v1/capabilities",
            get(|State(state): State<T>| async move { axum::Json(state.capabilities().await) }),
        )
        .route("/api/v1/board-types", get(list_board_types::<T>))
        .route("/api/v1/sessions", post(create_session::<T>))
        .route("/api/v1/admin/overview", get(get_admin_overview::<T>))
        .route(
            "/api/v1/sessions/{session_id}/boot-profile",
            get(get_boot_profile::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/tftp",
            get(get_session_tftp_status::<T>),
        )
        .route("/api/v1/admin/sessions", get(list_admin_sessions::<T>))
        .route(
            "/api/v1/admin/sessions/{session_id}",
            delete(delete_admin_session::<T>),
        )
        .route(
            "/api/v1/admin/power-actions",
            post(crate::admin_power::create::<T>),
        )
        .route(
            "/api/v1/admin/power-actions/{id}",
            get(crate::admin_power::get::<T>),
        )
        .route(
            "/api/v1/admin/power-actions/{id}/recover",
            post(crate::admin_power::recover::<T>),
        )
        .route(
            "/boot/sessions/{session_id}/{*path}",
            get(get_http_boot_file::<T>),
        )
        .route(
            "/share/sessions/{session_id}/{*path}",
            get(get_shared_session_file::<T>),
        )
        .route(
            "/api/v1/admin/boards",
            get(list_boards::<T>).post(create_board::<T>),
        )
        .route(
            "/api/v1/admin/loader-devices",
            get(list_loader_devices::<T>),
        )
        .route(
            "/api/v1/admin/dtbs",
            get(list_dtbs::<T>).post(create_dtb::<T>),
        )
        .route("/api/v1/admin/serial-ports", get(list_serial_ports))
        .route(
            "/api/v1/admin/network-interfaces",
            get(list_network_interfaces),
        )
        .route(
            "/api/v1/admin/boards/{board_id}/power-status",
            get(get_board_power_status::<T>),
        )
        .route(
            "/api/v1/admin/boards/{board_id}/runtime-status",
            get(get_board_runtime_status::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/loader-status",
            get(get_loader_status::<T>),
        )
        .route(
            "/api/v1/admin/boards/{board_id}",
            get(get_board::<T>)
                .put(update_board::<T>)
                .patch(set_board_disabled::<T>)
                .delete(delete_board::<T>),
        )
        .route(
            "/api/v1/admin/dtbs/{dtb_name}",
            get(get_dtb::<T>)
                .put(update_dtb::<T>)
                .patch(set_dtb_disabled::<T>)
                .delete(delete_dtb::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}",
            get(get_session::<T>).delete(delete_session::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/heartbeat",
            post(heartbeat_session::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/http-boot/files",
            put(put_http_boot_file::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/http-boot/kernel",
            put(put_http_boot_kernel::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/dtb",
            get(get_session_dtb::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/dtb/download",
            get(download_session_dtb::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/serial",
            get(get_serial_status::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/serial/ws",
            get(serial_ws::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/uboot/ws",
            get(serial_ws::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/board/power-on",
            post(power_on_board::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/board/power-off",
            post(power_off_board::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/files",
            get(list_session_files::<T>).put(put_session_file::<T>),
        )
        .route(
            "/api/v1/sessions/{session_id}/files/{*path}",
            get(get_session_file::<T>).delete(delete_session_file::<T>),
        )
}

pub fn virtual_routes<T: crate::runtime::SessionHost>() -> Router<T> {
    Router::new()
        .route(
            "/api/v1/admin/virtual-devices",
            get(list_virtual_devices::<T>).post(create_virtual_device::<T>),
        )
        .route(
            "/api/v1/admin/virtual-devices/{device_id}",
            delete(delete_virtual_device::<T>),
        )
}

pub fn build_router(state: AppState) -> Router {
    let router = if state.policy.is_local() {
        Router::new()
    } else {
        Router::new()
            .merge(virtual_routes())
            .merge(super::ota::routes())
    };
    router
        .merge(shared_routes())
        .route("/api/v1/jobs/{kind}/ws", get(crate::jobs::attach))
        .route(
            "/api/v1/console/uboot/ws",
            get(crate::serial::attachment::open),
        )
        .route("/api/v1/admin/live", get(crate::admin_events::live))
        .route("/api/v1/admin/events", get(crate::admin_events::subscribe))
        .route("/api/v1/sessions/{session_id}/retain", post(retain_session))
        .route(
            "/api/v1/sessions/{session_id}/files/{*path}",
            put(reject_legacy_put_session_file),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            notify_admin_changes::<AppState>,
        ))
        .with_state(state)
}

pub async fn get_admin_overview<T: BoardHost>(
    State(state): State<T>,
) -> Result<axum::Json<AdminOverviewResponse>, ApiError> {
    let (server, tftp_status) = state.overview_config().await?;
    let boards = state
        .boards
        .read()
        .await
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let board_count_total = boards.len();
    let disabled_board_count = boards.iter().filter(|board| board.disabled).count();
    let board_types = summarize_board_types(&state, boards).await?;
    let board_count_available = board_types.iter().map(|kind| kind.available).sum();

    Ok(axum::Json(AdminOverviewResponse {
        board_count_total,
        board_count_available,
        disabled_board_count,
        active_session_count: session_snapshots(&state)
            .await
            .into_iter()
            .filter(|session| session.state == crate::session::SessionLifecycleState::Active)
            .count(),
        board_types,
        tftp_status,
        server,
    }))
}

pub async fn list_boards<T: crate::runtime::SessionHost>(
    State(state): State<T>,
) -> Result<axum::Json<Vec<AdminBoardSummary>>, ApiError> {
    Ok(axum::Json(state.board_summaries().await?))
}

pub async fn list_dtbs<T: crate::runtime::SessionHost>(
    State(state): State<T>,
) -> Result<axum::Json<Vec<DtbFileResponse>>, ApiError> {
    let files = state.dtb_store.list_all().await?;
    Ok(axum::Json(
        files.into_iter().map(DtbFileResponse::from_dtb).collect(),
    ))
}

pub async fn list_network_interfaces() -> Result<axum::Json<Vec<NetworkInterfaceSummary>>, ApiError>
{
    Ok(axum::Json(discover_network_interfaces().map_err(
        |err| {
            ApiError::service_unavailable(format!(
                "failed to enumerate network interfaces: {err:#}"
            ))
        },
    )?))
}

pub async fn list_serial_ports() -> Result<axum::Json<Vec<SerialPortSummary>>, ApiError> {
    let ports = tokio::task::spawn_blocking(discover_serial_ports)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|err| {
            ApiError::service_unavailable(format!("failed to enumerate serial ports: {err:#}"))
        })?;
    Ok(axum::Json(ports))
}

pub async fn get_board<T: crate::runtime::SessionHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<BoardConfig>, ApiError> {
    state
        .board_detail(&board_id)
        .await?
        .map(axum::Json)
        .ok_or_else(|| ApiError::not_found(format!("board `{board_id}` not found")))
}

pub async fn get_board_power_status<T: crate::runtime::SessionHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<BoardPowerStatusResponse>, ApiError> {
    let status = state
        .board_power_status(&board_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("board `{board_id}` not found")))?;
    Ok(axum::Json(BoardPowerStatusResponse {
        available: status.available,
        powered: status.powered,
        last_action: status.last_action.map(board_power_action),
        updated_at: status.updated_at,
    }))
}

pub async fn get_board_runtime_status<T: crate::runtime::SessionHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<BoardRuntimeStatusResponse>, ApiError> {
    let status = state
        .runtime_snapshots(Some(&board_id))
        .await?
        .remove(&board_id)
        .ok_or_else(|| ApiError::not_found(format!("board `{board_id}` not found")))?;
    Ok(axum::Json(status.into()))
}

pub async fn get_dtb<T: crate::runtime::SessionHost>(
    Path(dtb_name): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<DtbFileResponse>, ApiError> {
    let dtb_name =
        normalize_dtb_name(&dtb_name).map_err(|err| ApiError::bad_request(err.to_string()))?;
    let file = state
        .dtb_store
        .get(&dtb_name)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("DTB `{dtb_name}` not found")))?;
    Ok(axum::Json(DtbFileResponse::from_dtb(file)))
}

pub async fn create_dtb<T: crate::runtime::SessionHost>(
    State(state): State<T>,
    request: Request,
) -> Result<
    (
        StatusCode,
        axum::extract::Extension<crate::api::Target>,
        axum::Json<DtbFileResponse>,
    ),
    ApiError,
> {
    let headers = request.headers();
    let dtb_name = dtb_name_header(headers, "X-Dtb-Name")?;
    let body = read_limited_body(request, DTB_UPLOAD_MAX_MIB, "DTB").await?;
    if body.is_empty() {
        return Err(ApiError::bad_request("DTB upload body must not be empty"));
    }
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    commit_inventory(guard, async move {
        let file = state
            .dtb_store
            .create(&dtb_name, &body)
            .await?
            .ok_or_else(|| ApiError::conflict(format!("DTB `{dtb_name}` already exists")))?;
        state.admin_events.invalidate(&["dtbs"]);
        Ok((
            StatusCode::CREATED,
            axum::extract::Extension(crate::api::Target(dtb_name)),
            axum::Json(DtbFileResponse::from_dtb(file)),
        ))
    })
    .await
}

fn serial_exclusion_error(error: anyhow::Error) -> ApiError {
    if error
        .downcast_ref::<ostool_serial::BindError>()
        .is_some_and(|error| matches!(error, ostool_serial::BindError::Busy))
    {
        ApiError::conflict("relay port is already leased by a session or manual operation")
    } else {
        error.into()
    }
}

pub async fn set_dtb_disabled<T: crate::runtime::SessionHost>(
    Path(dtb_name): Path<String>,
    State(state): State<T>,
    axum::Json(request): axum::Json<super::models::SetDisabledRequest>,
) -> Result<axum::Json<DtbFileResponse>, ApiError> {
    let name = normalize_dtb_name(&dtb_name).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    commit_inventory(guard, async move {
        if request.disabled && state.dtb_in_use(&name).await {
            return Err(ApiError::conflict("DTB 正在被活动会话使用，请先释放会话"));
        }
        let file = state
            .dtb_store
            .set_disabled(&name, request.disabled)
            .await?
            .ok_or_else(|| ApiError::not_found("DTB 不存在"))?;
        state.admin_events.invalidate(&["dtbs"]);
        Ok(axum::Json(DtbFileResponse::from_dtb(file)))
    })
    .await
}
#[async_trait::async_trait]
pub trait BoardHost: UploadHost {
    async fn capabilities(&self) -> serde_json::Value {
        self.policy.deployment.capabilities()
    }
    async fn network_interface(&self) -> String;
    fn security_changed(&self) {}
    async fn visible_jobs(
        &self,
        actor: Option<Self::Actor>,
        jobs: Vec<ostool_core::job::Snapshot>,
    ) -> Result<Vec<ostool_core::job::Snapshot>, ApiError>;
    async fn allowed_boards(
        &self,
        actor: Option<Self::Actor>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, ApiError>;
    async fn admission(
        &self,
        credential: Option<Self::Credential>,
        request: &CreateSessionRequestWithBoardId,
    ) -> Result<Option<Box<dyn crate::persistence::leases::Admission>>, ApiError>;
    async fn boot_profile(&self, board: BoardConfig) -> Result<BootProfileResponse, ApiError>;
    async fn tftp_network(
        &self,
        board: &BoardConfig,
    ) -> Result<(Option<String>, Option<String>), ApiError>;
    async fn overview_config(
        &self,
    ) -> Result<(AdminServerConfigReadonly, crate::tftp::status::TftpStatus), ApiError>;

    async fn force_end(&self, _id: &str) -> Result<(), ApiError> {
        Err(ApiError::bad_request(
            "force release is unavailable locally",
        ))
    }
    async fn attach_owners(
        &self,
        _sessions: &mut [super::models::AdminSession],
    ) -> Result<(), ApiError> {
        Ok(())
    }
    fn board_deleted(&self) {}
    type Actor: Clone + Send + Sync + 'static;
    async fn delete_board_record(
        &self,
        board_id: &str,
        force: bool,
        active: Option<&str>,
        actor: Option<Self::Actor>,
    ) -> Result<(), ApiError>;
    const REQUIRE_DISCOVERY: bool = false;
    async fn validate_edit(
        &self,
        _board: &mut BoardConfig,
        _previous: Option<&str>,
    ) -> Result<(), ApiError> {
        Ok(())
    }
    fn validate_ports(
        _boards: &BTreeMap<String, BoardConfig>,
        candidate: &BoardConfig,
        _previous: Option<&str>,
    ) -> Result<(), ApiError> {
        // Local boards can share a scheduled resource, but one board cannot
        // use the same physical port for communication and power control.
        ensure_unique_serial_ports(&BTreeMap::new(), candidate, None)
    }
}

pub fn ensure_unique_serial_ports(
    boards: &BTreeMap<String, BoardConfig>,
    candidate: &BoardConfig,
    replaced_board_id: Option<&str>,
) -> Result<(), ApiError> {
    use crate::{config::SerialPortKey, serial::ports::BoardPorts};
    fn ports(board: &BoardConfig) -> Vec<&SerialPortKey> {
        let mut keys = Vec::new();
        if !matches!(board.boot, BootConfig::UefiHttp(_))
            && let Some(serial) = &board.serial
        {
            keys.push(&serial.key);
        }
        if let PowerManagementConfig::ZhongshengRelay(relay) = &board.power_management {
            keys.push(&relay.key);
        }
        keys
    }
    if candidate.disabled {
        return Ok(());
    }
    let keys = ports(candidate);
    if keys.is_empty() {
        return Ok(());
    }
    let devices = BoardPorts::default();
    let path = |key: &SerialPortKey| devices.resolve(key).map(|port| port.current_device_path);
    let mut paths = BTreeMap::new();
    let mut same = |a: &SerialPortKey, b: &SerialPortKey| {
        if a == b {
            return true;
        }
        let Some(device) = paths.entry(a.clone()).or_insert_with(|| path(a)) else {
            return false;
        };
        path(b).as_ref() == Some(device)
    };
    if keys.len() == 2 && same(keys[0], keys[1]) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "serial_port_conflict",
            "通信端口和控制端口不能使用同一串口",
        ));
    }
    for (id, board) in boards {
        if board.disabled || Some(id.as_str()) == replaced_board_id {
            continue;
        }
        let other_ports = ports(board);
        for key in &keys {
            if other_ports.iter().any(|other| same(key, other)) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "serial_port_conflict",
                    format!("串口 {} 已被开发板 `{id}` 占用，请修改端口配置", key.value),
                ));
            }
        }
    }
    Ok(())
}

#[async_trait::async_trait]
impl BoardHost for AppState {
    async fn network_interface(&self) -> String {
        self.config.read().await.network.interface.clone()
    }

    type Actor = ();
    async fn visible_jobs(
        &self,
        _actor: Option<Self::Actor>,
        jobs: Vec<ostool_core::job::Snapshot>,
    ) -> Result<Vec<ostool_core::job::Snapshot>, ApiError> {
        Ok(jobs)
    }
    async fn allowed_boards(
        &self,
        _actor: Option<Self::Actor>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, ApiError> {
        Ok(None)
    }
    async fn admission(
        &self,
        _credential: Option<Self::Credential>,
        _request: &CreateSessionRequestWithBoardId,
    ) -> Result<Option<Box<dyn crate::persistence::leases::Admission>>, ApiError> {
        Ok(None)
    }
    async fn boot_profile(&self, board: BoardConfig) -> Result<BootProfileResponse, ApiError> {
        let network = resolved_shared_network(self, &board).await?;
        let http_base_url = match network
            .as_ref()
            .and_then(|network| network.server_ip.as_deref())
        {
            Some(server_ip) => Some(shared_http_base_url(self, server_ip).await?),
            None => None,
        };
        Ok(BootProfileResponse {
            server_side_operations: false,
            boot: boot_profile_with_resolved_network(board.boot, network.as_ref()),
            server_ip: network.as_ref().and_then(|item| item.server_ip.clone()),
            netmask: network.as_ref().and_then(|item| item.netmask.clone()),
            interface: network.as_ref().and_then(|item| item.interface.clone()),
            http_base_url,
        })
    }
    async fn tftp_network(
        &self,
        board: &BoardConfig,
    ) -> Result<(Option<String>, Option<String>), ApiError> {
        let network = resolved_board_network(self, board).await?;
        Ok((
            network.as_ref().and_then(|n| n.server_ip.clone()),
            network.and_then(|n| n.netmask),
        ))
    }
    async fn overview_config(
        &self,
    ) -> Result<(AdminServerConfigReadonly, crate::tftp::status::TftpStatus), ApiError> {
        let status = get_tftp_status(State(self.clone())).await?.0.status;
        let config = self.config.read().await;
        Ok((readonly_server_config(&config), status))
    }
    async fn delete_board_record(
        &self,
        board_id: &str,
        force: bool,
        _active: Option<&str>,
        _actor: Option<Self::Actor>,
    ) -> Result<(), ApiError> {
        if force {
            return Err(ApiError::bad_request("force delete is unavailable locally"));
        }
        self.board_store.delete_board(board_id).await?;
        Ok(())
    }
    const REQUIRE_DISCOVERY: bool = true;
}
async fn validate_board_dtb(
    state: &crate::runtime::Runtime,
    board: &BoardConfig,
    previous: Option<&BoardConfig>,
) -> Result<(), ApiError> {
    if let Some(name) = board_preset_dtb_name(board) {
        let changed = previous.and_then(board_preset_dtb_name) != Some(name);
        if (changed || !board.disabled)
            && state.dtb_store.get(name).await?.is_some_and(|d| d.disabled)
        {
            return Err(ApiError::conflict(format!(
                "DTB `{name}` 已禁用，请选择其他 DTB"
            )));
        }
    }
    Ok(())
}

// Once a write starts, a disconnected caller must not interrupt publication
// of committed state. The task retains the inventory lock until both finish.
async fn commit_inventory<R: Send + 'static>(
    guard: tokio::sync::OwnedMutexGuard<()>,
    write: impl std::future::Future<Output = Result<R, ApiError>> + Send + 'static,
) -> Result<R, ApiError> {
    tokio::spawn(async move {
        let _inventory = guard;
        write.await
    })
    .await
    .map_err(anyhow::Error::from)?
}

pub async fn create_board<T: BoardHost>(
    State(state): State<T>,
    axum::Json(request): axum::Json<AdminBoardUpsertRequest>,
) -> Result<
    (
        StatusCode,
        axum::extract::Extension<crate::api::Target>,
        axum::Json<BoardConfig>,
    ),
    ApiError,
> {
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    let mut board = build_board_config_for_create(&state, request).await?;
    state.validate_edit(&mut board, None).await?;
    validate_board_config(&board)?;
    validate_board_dtb(&state, &board, None).await?;
    if state.admin_power.is_busy(&board.power_management) {
        return Err(ApiError::conflict("power resource has a running action"));
    }
    validate_virtual_binding(&state, &board, T::REQUIRE_DISCOVERY).await?;

    {
        let boards = state.boards.read().await;
        if boards.contains_key(&board.id) {
            return Err(ApiError::conflict(format!(
                "board `{}` already exists",
                board.id
            )));
        }
        ensure_unique_network_identity(&boards, &board, None)?;
        T::validate_ports(&boards, &board, None)?;
    }

    commit_inventory(guard, async move {
        state
            .save_board_locked(&board, None)
            .await
            .map_err(serial_exclusion_error)?;
        state.admin_events.boards_changed(&[&board.id]);
        Ok((
            StatusCode::CREATED,
            axum::extract::Extension(crate::api::Target(board.id.clone())),
            axum::Json(board),
        ))
    })
    .await
}

pub async fn update_board<T: BoardHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
    axum::Json(request): axum::Json<AdminBoardUpsertRequest>,
) -> Result<axum::Json<BoardConfig>, ApiError> {
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    update_board_locked(state, guard, board_id, request).await
}

pub async fn set_board_disabled<T: BoardHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
    axum::Json(request): axum::Json<super::models::SetDisabledRequest>,
) -> Result<axum::Json<BoardConfig>, ApiError> {
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    let board = state
        .boards
        .read()
        .await
        .get(&board_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("board `{board_id}` not found")))?;
    let request = AdminBoardUpsertRequest {
        id: Some(board.id),
        board_type: board.board_type,
        tags: board.tags,
        notes: board.notes,
        disabled: request.disabled,
        serial: board.serial,
        power_management: board.power_management,
        boot: board.boot,
        network_identity: board.network_identity,
        allow_instant_use: board.allow_instant_use,
        reset_command: board.reset_command,
    };
    update_board_locked(state, guard, board_id, request).await
}

// Both full edits and status-only edits hold board_inventory_gate.
async fn update_board_locked<T: BoardHost>(
    state: T,
    guard: tokio::sync::OwnedMutexGuard<()>,
    board_id: String,
    request: AdminBoardUpsertRequest,
) -> Result<axum::Json<BoardConfig>, ApiError> {
    let mut board = build_board_config_for_update(&state, &board_id, request).await?;
    state.validate_edit(&mut board, Some(&board_id)).await?;
    validate_board_config(&board)?;
    if state.admin_power.is_busy(&board.power_management) {
        return Err(ApiError::conflict("power resource has a running action"));
    }
    let existing_board = state.boards.read().await.get(&board_id).cloned();
    validate_board_dtb(&state, &board, existing_board.as_ref()).await?;
    if existing_board
        .as_ref()
        .is_some_and(|b| state.admin_power.is_busy(&b.power_management))
    {
        return Err(ApiError::conflict("power resource has a running action"));
    }
    let changes = existing_board
        .as_ref()
        .is_none_or(|old| virtual_binding(old) != virtual_binding(&board));
    validate_virtual_binding(&state, &board, T::REQUIRE_DISCOVERY && changes).await?;

    {
        let boards = state.boards.read().await;
        if !boards.contains_key(&board_id) {
            return Err(ApiError::not_found(format!("board `{board_id}` not found")));
        }
        if board.id != board_id && boards.contains_key(&board.id) {
            return Err(ApiError::conflict(format!(
                "board `{}` already exists",
                board.id
            )));
        }
        ensure_unique_network_identity(&boards, &board, Some(&board_id))?;
        T::validate_ports(&boards, &board, Some(&board_id))?;
    }

    let runtime = state
        .board_runtime_status(&board_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("board `{board_id}` not found")))?;
    if runtime.lease_state != BoardLeaseState::Idle {
        return Err(ApiError::conflict(format!(
            "board `{board_id}` is not idle"
        )));
    }

    commit_inventory(guard, async move {
        state
            .save_board_locked(&board, Some(&board_id))
            .await
            .map_err(serial_exclusion_error)?;
        state.admin_events.boards_changed(&[&board_id, &board.id]);

        Ok(axum::Json(board))
    })
    .await
}

fn ensure_unique_network_identity(
    boards: &BTreeMap<String, BoardConfig>,
    candidate: &BoardConfig,
    replaced_board_id: Option<&str>,
) -> Result<(), ApiError> {
    let Some(identity) = candidate.network_identity.as_ref() else {
        return Ok(());
    };
    if let Some((board_id, _)) = boards.iter().find(|(board_id, board)| {
        Some(board_id.as_str()) != replaced_board_id
            && board
                .network_identity
                .as_ref()
                .is_some_and(|existing| existing.mac_address == identity.mac_address)
    }) {
        return Err(ApiError::mac_already_bound(format!(
            "MAC {} is already bound to board `{board_id}`",
            identity.mac_address
        )));
    }
    Ok(())
}

fn validate_board_config(board: &BoardConfig) -> Result<(), ApiError> {
    if board.id.eq_ignore_ascii_case("new") || matches!(board.id.as_str(), "." | "..") {
        return Err(ApiError::bad_request("板子 ID 不能使用保留值 new、. 或 .."));
    }
    board
        .validate()
        .map_err(|error| ApiError::bad_request(format!("{error:#}")))
}

async fn validate_virtual_binding(
    state: &crate::runtime::Runtime,
    board: &BoardConfig,
    require_discovery: bool,
) -> Result<(), ApiError> {
    let PowerManagementConfig::Qemu { virtual_device_id } = &board.power_management else {
        return Ok(());
    };
    let device = state
        .virtual_boards
        .snapshot(virtual_device_id)
        .await
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "virtual device `{virtual_device_id}` does not exist"
            ))
        })?;
    let board_mac = board
        .network_identity
        .as_ref()
        .expect("validated QEMU board has a network identity")
        .mac_address;
    if device.mac_address != board_mac {
        return Err(ApiError::bad_request(format!(
            "virtual device `{virtual_device_id}` has MAC {}, not {board_mac}",
            device.mac_address
        )));
    }
    if require_discovery
        && !state
            .loader_registry
            .snapshots()
            .await
            .iter()
            .any(|loader| virtual_loader_is_bindable(loader, board_mac))
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "virtual_device_not_discovered",
            format!(
                "virtual device `{virtual_device_id}` has not completed real UDP/HTTP discovery"
            ),
        ));
    }
    Ok(())
}

fn virtual_loader_is_bindable(
    loader: &crate::loader::LoaderDeviceSnapshot,
    board_mac: MacAddress,
) -> bool {
    loader.mac_address == board_mac && loader.online && !loader.conflict
}

fn virtual_binding(board: &BoardConfig) -> Option<(&str, MacAddress)> {
    let PowerManagementConfig::Qemu { virtual_device_id } = &board.power_management else {
        return None;
    };
    Some((
        virtual_device_id,
        board.network_identity.as_ref()?.mac_address,
    ))
}

pub async fn list_loader_devices<T: crate::runtime::SessionHost>(
    State(state): State<T>,
) -> Result<axum::Json<Vec<LoaderDeviceSummary>>, ApiError> {
    let boards = state.boards.read().await;
    let snapshots = state.loader_registry.snapshots().await;
    Ok(axum::Json(
        snapshots
            .into_iter()
            .map(|device| LoaderDeviceSummary {
                bound_board_id: board_id_for_mac(&boards, device.mac_address),
                mac_address: device.mac_address,
                current_mac_address: device.current_mac_address,
                ip_address: device.ip_address,
                arch: device.arch,
                loader_version: device.loader_version,
                hardware: device.hardware,
                last_seen_at: device.last_seen_at,
                online: device.online,
                conflict: device.conflict,
                boot_epoch: device.boot_epoch,
            })
            .collect(),
    ))
}

pub async fn list_virtual_devices<T: crate::runtime::SessionHost>(
    State(state): State<T>,
) -> axum::Json<VirtualDevicesResponse> {
    let devices = state
        .virtual_boards
        .snapshots()
        .await
        .into_iter()
        .map(virtual_device_summary)
        .collect();
    axum::Json(VirtualDevicesResponse {
        enabled: state.virtual_boards.enabled(),
        devices,
    })
}

pub async fn create_virtual_device<T: crate::runtime::SessionHost>(
    State(state): State<T>,
    axum::Json(request): axum::Json<CreateVirtualDeviceRequest>,
) -> Result<(StatusCode, axum::Json<VirtualDeviceSummary>), ApiError> {
    let device = state
        .virtual_boards
        .create_device(request.mac_address)
        .await
        .map_err(|error| ApiError::service_unavailable(format!("{error:#}")))?;
    Ok((
        StatusCode::CREATED,
        axum::Json(virtual_device_summary(device)),
    ))
}

pub async fn delete_virtual_device<T: crate::runtime::SessionHost>(
    Path(device_id): Path<String>,
    State(state): State<T>,
) -> Result<StatusCode, ApiError> {
    let _inventory_guard = state.board_inventory_gate.lock().await;
    if state.admin_power.is_busy(&PowerManagementConfig::Qemu {
        virtual_device_id: device_id.clone(),
    }) {
        return Err(ApiError::conflict("power resource has a running action"));
    }
    let boards = state.boards.read().await;
    if let Some(board) = boards.values().find(|board| {
        matches!(
            &board.power_management,
            PowerManagementConfig::Qemu { virtual_device_id } if virtual_device_id == &device_id
        )
    }) {
        return Err(ApiError::conflict(format!(
            "virtual device `{device_id}` is bound to board `{}`",
            board.id
        )));
    }
    drop(boards);
    state
        .virtual_boards
        .delete_device(&device_id)
        .await
        .map_err(|error| ApiError::not_found(format!("{error:#}")))?;
    Ok(StatusCode::NO_CONTENT)
}

fn virtual_device_summary(
    snapshot: crate::virtual_qemu::VirtualDeviceSnapshot,
) -> VirtualDeviceSummary {
    VirtualDeviceSummary {
        created_at: snapshot.created_at,
        id: snapshot.id,
        mac_address: snapshot.mac_address,
        tap: snapshot.tap,
        powered: snapshot.powered,
        serial_connected: snapshot.serial_connected,
        generation: snapshot.generation,
    }
}

pub async fn get_loader_status<T: crate::runtime::SessionHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<LoaderStatusResponse>, ApiError> {
    let session = state
        .session_state(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("session `{session_id}` not found")))?;
    let mut status = session
        .loader_status()
        .await
        .ok_or_else(|| ApiError::not_found("session has no published boot command"))?;
    if matches!(state.policy.deployment, crate::policy::Deployment::Lab)
        && let Some(httpboot_protocol::LoaderStatusPhase::Failed { message, .. }) =
            &mut status.status
    {
        *message = "设备启动失败，请联系管理员".into();
    }
    Ok(axum::Json(status))
}

pub fn board_id_for_mac(boards: &BTreeMap<String, BoardConfig>, mac: MacAddress) -> Option<String> {
    boards.iter().find_map(|(board_id, board)| {
        board
            .network_identity
            .as_ref()
            .filter(|identity| identity.mac_address == mac)
            .map(|_| board_id.clone())
    })
}

async fn build_board_config_for_create(
    state: &crate::runtime::Runtime,
    request: AdminBoardUpsertRequest,
) -> Result<BoardConfig, ApiError> {
    let mut request = normalize_board_upsert_request(request)?;
    let boards = state.boards.read().await;
    let board_id = request
        .id
        .take()
        .unwrap_or_else(|| allocate_board_id(&boards, &request.board_type));
    Ok(request.into_board_config(board_id))
}

async fn build_board_config_for_update(
    _state: &crate::runtime::Runtime,
    current_board_id: &str,
    request: AdminBoardUpsertRequest,
) -> Result<BoardConfig, ApiError> {
    let mut request = normalize_board_upsert_request(request)?;
    let board_id = request
        .id
        .take()
        .unwrap_or_else(|| current_board_id.to_string());
    Ok(request.into_board_config(board_id))
}

pub fn normalize_board_upsert_request(
    mut request: AdminBoardUpsertRequest,
) -> Result<AdminBoardUpsertRequest, ApiError> {
    normalize_optional_string(&mut request.id);
    normalize_required_string(&mut request.board_type, "board_type")?;
    normalize_optional_string(&mut request.notes);
    normalize_tags(&mut request.tags);
    if matches!(request.boot, BootConfig::UefiHttp(_)) {
        request.serial = None;
    }
    normalize_serial_config(request.serial.as_mut())?;
    normalize_power_management_config(&mut request.power_management)?;
    normalize_boot_config(&mut request.boot)?;

    if matches!(request.boot, BootConfig::UefiHttp(_)) && request.network_identity.is_none() {
        return Err(ApiError::bad_request(
            "network_identity.mac_address is required for httpboot boards",
        ));
    }

    if let Some(id) = request.id.as_ref()
        && (id.contains('/') || id.contains('\\'))
    {
        return Err(ApiError::bad_request(
            "board id must not contain path separators",
        ));
    }
    if let BootConfig::Uboot(profile) = &request.boot
        && let Some(dtb_name) = profile.dtb_name.as_deref()
    {
        normalize_dtb_name(dtb_name).map_err(|err| ApiError::bad_request(err.to_string()))?;
    }

    Ok(request)
}

fn normalize_required_string(value: &mut String, field_name: &str) -> Result<(), ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request(format!(
            "{field_name} must not be empty"
        )));
    }
    if trimmed.len() != value.len() {
        *value = trimmed.to_string();
    }
    Ok(())
}

fn normalize_optional_string(value: &mut Option<String>) {
    if let Some(raw) = value {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            *value = None;
        } else if trimmed.len() != raw.len() {
            *raw = trimmed.to_string();
        }
    }
}

fn normalize_tags(tags: &mut Vec<String>) {
    *tags = tags
        .iter()
        .map(|tag| tag.trim())
        .filter(|tag| !tag.is_empty())
        .map(ToOwned::to_owned)
        .collect();
}

fn normalize_serial_config(
    serial: Option<&mut crate::config::SerialConfig>,
) -> Result<(), ApiError> {
    let Some(serial) = serial else {
        return Ok(());
    };

    normalize_serial_key_value(&mut serial.key, "serial.key.value")?;
    if serial.baud_rate == 0 {
        return Err(ApiError::bad_request(
            "serial.baud_rate must be > 0 when serial is configured",
        ));
    }
    serial.resolved_device_path = None;
    serial.resolved_usb_path = None;
    Ok(())
}

fn normalize_serial_key_value(
    key: &mut crate::config::SerialPortKey,
    field: &str,
) -> Result<(), ApiError> {
    let trimmed = key.value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request(format!("{field} must not be empty")));
    }
    if trimmed.len() != key.value.len() {
        key.value = trimmed.to_string();
    }
    Ok(())
}

fn normalize_power_management_config(
    power_management: &mut PowerManagementConfig,
) -> Result<(), ApiError> {
    match power_management {
        PowerManagementConfig::Manual => {}
        PowerManagementConfig::Custom(custom) => {
            normalize_optional_string(&mut custom.resource_id);
            normalize_required_string(&mut custom.power_on_cmd, "power_management.power_on_cmd")?;
            normalize_required_string(&mut custom.power_off_cmd, "power_management.power_off_cmd")?;
        }
        PowerManagementConfig::ZhongshengRelay(relay) => {
            normalize_serial_key_value(&mut relay.key, "power_management.key.value")?;
            relay.control.validate().map_err(ApiError::bad_request)?;
        }
        PowerManagementConfig::Qemu { virtual_device_id } => {
            normalize_required_string(virtual_device_id, "power_management.virtual_device_id")?;
        }
    }

    Ok(())
}

fn normalize_boot_config(boot: &mut BootConfig) -> Result<(), ApiError> {
    match boot {
        BootConfig::Uboot(profile) => {
            normalize_optional_string(&mut profile.dtb_name);
            normalize_optional_string(&mut profile.kernel_load_addr);
            normalize_optional_string(&mut profile.fit_load_addr);
            normalize_optional_string(&mut profile.bootm_addr);
            normalize_optional_string(&mut profile.board_ip);
            normalize_optional_string(&mut profile.server_ip);
            normalize_optional_string(&mut profile.netmask);
            normalize_optional_string(&mut profile.gatewayip);
            if !profile.use_tftp {
                profile.network_mode = UbootNetworkMode::Dhcp;
            }
            if profile.network_mode == UbootNetworkMode::Dhcp {
                profile.board_ip = None;
                profile.server_ip = None;
                profile.netmask = None;
                profile.gatewayip = None;
            }
            profile
                .validate()
                .map_err(|err| ApiError::bad_request(format!("{err:#}")))?;
        }
        BootConfig::Pxe(profile) => {
            normalize_optional_string(&mut profile.notes);
        }
        BootConfig::UefiHttp(profile) => {
            if let Some(parameters) = profile.serial_parameters {
                parameters
                    .validate()
                    .map_err(|err| ApiError::bad_request(format!("{err:#}")))?;
            }
        }
    }
    Ok(())
}

fn allocate_board_id(boards: &BTreeMap<String, BoardConfig>, board_type: &str) -> String {
    let mut num = 1usize;
    loop {
        let candidate = format!("{board_type}-{num}");
        if !boards.contains_key(&candidate) {
            return candidate;
        }
        num += 1;
    }
}

impl AdminBoardUpsertRequest {
    pub fn into_board_config(self, board_id: String) -> BoardConfig {
        BoardConfig {
            allow_instant_use: self.allow_instant_use,
            reset_command: self.reset_command,
            id: board_id,
            board_type: self.board_type,
            tags: self.tags,
            serial: self.serial,
            power_management: self.power_management,
            boot: self.boot,
            network_identity: self.network_identity,
            notes: self.notes,
            disabled: self.disabled,
        }
    }
}

pub async fn update_dtb<T: crate::runtime::SessionHost>(
    Path(dtb_name): Path<String>,
    State(state): State<T>,
    request: Request,
) -> Result<axum::Json<DtbFileResponse>, ApiError> {
    let headers = request.headers();
    let current_name =
        normalize_dtb_name(&dtb_name).map_err(|err| ApiError::bad_request(err.to_string()))?;
    let requested_name = headers
        .get("X-Dtb-Name")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            normalize_dtb_name(value).map_err(|err| ApiError::bad_request(err.to_string()))
        })
        .transpose()?;
    let body = read_limited_body(request, DTB_UPLOAD_MAX_MIB, "DTB").await?;
    if requested_name.is_none() && body.is_empty() {
        return Err(ApiError::bad_request(
            "DTB update requires a new name or replacement file body",
        ));
    }
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    commit_inventory(guard, async move {
        let missing = || ApiError::not_found(format!("DTB `{current_name}` not found"));
        let file = if let Some(new_name) = requested_name.as_deref()
            && new_name != current_name
        {
            if state.dtb_in_use(&current_name).await {
                return Err(ApiError::conflict(
                    "DTB 正在被活动会话使用，请先释放会话再重命名",
                ));
            }
            let (file, changed) = state
                .rename_dtb_locked(
                    &current_name,
                    new_name,
                    (!body.is_empty()).then_some(body.as_ref()),
                )
                .await
                .map_err(|err| {
                    if err
                        .downcast_ref::<sqlx::Error>()
                        .and_then(sqlx::Error::as_database_error)
                        .is_some_and(|e| e.is_unique_violation())
                    {
                        ApiError::conflict(format!("DTB `{new_name}` already exists"))
                    } else {
                        ApiError::from(err)
                    }
                })?
                .ok_or_else(missing)?;
            if !changed.is_empty() {
                let ids = changed.iter().map(String::as_str).collect::<Vec<_>>();
                state.admin_events.boards_changed(&ids);
            }
            file
        } else if body.is_empty() {
            state
                .dtb_store
                .get(&current_name)
                .await?
                .ok_or_else(missing)?
        } else {
            state.dtb_store.write(&current_name, &body).await?
        };
        state.admin_events.invalidate(&["dtbs"]);
        Ok(axum::Json(DtbFileResponse::from_dtb(file)))
    })
    .await
}

pub async fn delete_dtb<T: crate::runtime::SessionHost>(
    Path(dtb_name): Path<String>,
    State(state): State<T>,
) -> Result<StatusCode, ApiError> {
    let dtb_name =
        normalize_dtb_name(&dtb_name).map_err(|err| ApiError::bad_request(err.to_string()))?;
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    commit_inventory(guard, async move {
        let boards = state.boards.read().await;
        let referenced_by = boards_referencing_dtb(&boards, &dtb_name);
        drop(boards);
        if !referenced_by.is_empty() {
            return Err(ApiError::conflict(format!(
                "DTB `{dtb_name}` is referenced by boards: {}",
                referenced_by.join(", ")
            )));
        }
        if !state.dtb_store.delete_if_present(&dtb_name).await? {
            return Err(ApiError::not_found(format!("DTB `{dtb_name}` not found")));
        }
        state.admin_events.invalidate(&["dtbs"]);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ForceDelete {
    #[serde(default)]
    force: bool,
}

async fn delete_board<T: BoardHost>(
    Path(board_id): Path<String>,
    State(state): State<T>,
    axum::extract::Query(options): axum::extract::Query<ForceDelete>,
    actor: Option<axum::Extension<T::Actor>>,
) -> Result<StatusCode, ApiError> {
    let rentals = state.rental_gate.clone().lock_owned().await;
    let guard = state.board_inventory_gate.clone().lock_owned().await;
    commit_inventory(guard, async move {
        let _rentals = rentals;
        if let Some(board) = state.boards.read().await.get(&board_id)
            && state.admin_power.is_busy(&board.power_management)
        {
            return Err(ApiError::conflict("power resource has a running action"));
        }
        let runtime = state
            .board_runtime_status(&board_id)
            .await
            .ok_or_else(|| ApiError::not_found(format!("board `{board_id}` not found")))?;
        if runtime.lease_state == BoardLeaseState::Using && runtime.active_session_id.is_none() {
            return Err(ApiError::conflict("board is undergoing maintenance"));
        }
        // Removing an abandoned entry leaves its recovery marker intact.
        let abandoned =
            runtime.lease_state == BoardLeaseState::Error && runtime.active_session_id.is_none();
        if !options.force && runtime.lease_state != BoardLeaseState::Idle && !abandoned {
            return Err(ApiError::conflict(format!(
                "board `{board_id}` is not idle"
            )));
        }

        state
            .delete_board_record(
                &board_id,
                options.force,
                runtime.active_session_id.as_deref(),
                actor.map(|v| v.0),
            )
            .await?;
        state.boards.write().await.remove(&board_id);
        state.refresh_serial_exclusions().await?;
        state.admin_events.boards_changed(&[&board_id]);
        state
            .admin_events
            .invalidate(&["sessions", "runtimes", "rentals", "session_history"]);
        state.board_deleted();
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub async fn list_admin_sessions<T: BoardHost>(
    State(state): State<T>,
) -> Result<axum::Json<AdminSessionsResponse>, ApiError> {
    let mut sessions: Vec<_> = session_snapshots(&state)
        .await
        .into_iter()
        .map(|mut session| {
            session.serial_runtime = session.serial_runtime.management_view();
            super::models::AdminSession {
                session,
                owner_username: None,
                owner_user_id: None,
                rental_id: None,
                rental_starts_at: None,
                rental_ends_at: None,
            }
        })
        .collect();
    if !sessions.is_empty() {
        state.attach_owners(&mut sessions).await?;
    }
    Ok(axum::Json(AdminSessionsResponse { sessions }))
}

async fn delete_admin_session<T: BoardHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
    axum::extract::Query(options): axum::extract::Query<ForceDelete>,
) -> Result<StatusCode, ApiError> {
    if options.force {
        let _inventory = state.board_inventory_gate.lock().await;
        state.force_end(&session_id).await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    let removed = state
        .request_session_stop(&session_id, SessionStopReason::AdminRelease)
        .await;
    if removed.is_none() {
        return Err(ApiError::not_found(format!(
            "session `{session_id}` not found"
        )));
    }
    Ok(StatusCode::ACCEPTED)
}

pub async fn get_tftp_status<T: BoardHost>(
    State(state): State<T>,
) -> Result<axum::Json<AdminTftpStatusResponse>, ApiError> {
    let mut status = state
        .tftp_manager
        .read()
        .await
        .status()
        .await
        .map_err(|err| {
            ApiError::service_unavailable(format!("failed to get TFTP status: {err}"))
        })?;
    let network = resolve_server_network(&state.network_interface().await)?;
    status.resolved_server_ip = network.as_ref().and_then(|n| n.server_ip.clone());
    status.resolved_netmask = network.and_then(|n| n.netmask);
    Ok(axum::Json(AdminTftpStatusResponse { status }))
}

async fn list_board_types<T: BoardHost>(
    State(state): State<T>,
    actor: Option<axum::Extension<T::Actor>>,
) -> Result<axum::Json<Vec<BoardTypeSummary>>, ApiError> {
    let allowed = state.allowed_boards(actor.map(|v| v.0)).await?;
    let visible = state
        .boards
        .read()
        .await
        .iter()
        .filter(|(id, _)| allowed.as_ref().is_none_or(|a| a.contains(*id)))
        .map(|(_, board)| board.clone())
        .collect();
    Ok(axum::Json(summarize_board_types(&state, visible).await?))
}

async fn create_session<T: BoardHost>(
    State(state): State<T>,
    credential: Option<axum::Extension<T::Credential>>,
    axum::Json(request): axum::Json<CreateSessionRequestWithBoardId>,
) -> Result<
    (
        StatusCode,
        axum::Extension<crate::api::Target>,
        axum::Json<SessionCreatedResponse>,
    ),
    ApiError,
> {
    let access = state.admission(credential.map(|v| v.0), &request).await?;
    let (status, session) = allocate(&state, request, access).await?;
    Ok((
        status,
        axum::Extension(crate::api::Target(session.session_id.clone())),
        session,
    ))
}

async fn allocate(
    state: &impl crate::runtime::SessionHost,
    request: CreateSessionRequestWithBoardId,
    access: Option<Box<dyn crate::persistence::leases::Admission>>,
) -> Result<(StatusCode, axum::Json<SessionCreatedResponse>), ApiError> {
    if request.board_type.trim().is_empty() {
        return Err(ApiError::bad_request("board_type must not be empty"));
    }
    let board_id = request.board_id.as_deref().map(str::trim);
    if board_id == Some("") {
        return Err(ApiError::bad_request(
            "board_id must not be empty when provided",
        ));
    }

    let deadline = match request.wait_timeout_ms {
        None | Some(0) => None,
        Some(ms) => Some(
            tokio::time::Instant::now()
                .checked_add(std::time::Duration::from_millis(ms))
                .ok_or_else(|| ApiError::bad_request("wait_timeout_ms out of range"))?,
        ),
    };
    let session = crate::runtime::admit(
        state,
        &request.board_type,
        board_id,
        &request.required_tags,
        request.client_name,
        access,
        deadline,
    )
    .await
    .map_err(|error| match error {
        BoardAllocationWithIdStatus::AccessDenied => {
            ApiError::forbidden("当前凭证或租赁无权使用该开发板")
        }
        BoardAllocationWithIdStatus::DatabaseUnavailable => {
            ApiError::service_unavailable("board inventory unavailable")
        }
        BoardAllocationWithIdStatus::BoardTypeNotFound => {
            ApiError::not_found(format!("board type `{}` not found", request.board_type))
        }
        BoardAllocationWithIdStatus::BoardNotFound => ApiError::not_found(format!(
            "board `{}` not found",
            board_id.unwrap_or_default()
        )),
        BoardAllocationWithIdStatus::BoardTypeMismatch {
            board_id,
            board_type,
            actual_board_type,
        } => ApiError::bad_request(format!(
            "board `{board_id}` has type `{actual_board_type}`, not `{board_type}`"
        )),
        BoardAllocationWithIdStatus::NoAvailableBoard
            if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) =>
        {
            ApiError::new(
                StatusCode::REQUEST_TIMEOUT,
                "wait_timeout",
                "resource wait timed out",
            )
        }
        BoardAllocationWithIdStatus::NoAvailableBoard => ApiError::conflict(match board_id {
            Some(id) => format!("board `{id}` is not available"),
            None => format!("no available board for type `{}`", request.board_type),
        }),
    })?;

    let board = state
        .session_board(&session.id)
        .await
        .ok_or_else(|| ApiError::not_found("allocated board disappeared"))?;
    let ws_url = board
        .serial_available()
        .then(|| format!("/api/v1/sessions/{}/serial/ws", session.id));

    Ok((
        StatusCode::CREATED,
        axum::Json(SessionCreatedResponse {
            session_id: session.id,
            board_id: board.id.clone(),
            lease_expires_at: session.expires_at,
            serial_available: board.serial_available(),
            boot_mode: board.boot.kind_name().to_string(),
            ws_url,
        }),
    ))
}

pub async fn get_session<T: FileHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<SessionDetailResponse>, ApiError> {
    let mut session = get_session_or_404(&state, &session_id).await?;

    if state.redact_details() {
        session.serial_runtime = session.serial_runtime.public_view();
    }

    let board = state
        .session_board(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;
    let files = session_file_responses(&state, &session_id).await?;
    let connected = session.serial_connected;

    Ok(axum::Json(SessionDetailResponse {
        session,
        board: (&board).into(),
        serial_available: board.serial_available(),
        serial_connected: connected,
        files,
    }))
}

pub async fn heartbeat_session<T: crate::runtime::SessionHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<HeartbeatResponse>, ApiError> {
    let session = state
        .heartbeat_session(&session_id)
        .await
        .map_err(|err| match err {
            TouchSessionError::NotFound => {
                ApiError::not_found(format!("session `{session_id}` not found"))
            }
            TouchSessionError::Releasing => {
                ApiError::conflict(format!("session `{session_id}` is releasing"))
            }
        })?;
    Ok(axum::Json(HeartbeatResponse {
        session_id: session.id,
        lease_expires_at: session.expires_at,
    }))
}

pub async fn delete_session<T: crate::runtime::SessionHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<StatusCode, ApiError> {
    let removed = state
        .request_session_stop(&session_id, SessionStopReason::ApiDelete)
        .await;
    if removed.is_none() {
        return Err(ApiError::not_found(format!(
            "session `{session_id}` not found"
        )));
    }
    Ok(StatusCode::ACCEPTED)
}

async fn get_boot_profile<T: BoardHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<BootProfileResponse>, ApiError> {
    let board = state
        .session_board(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;
    state.boot_profile(board).await.map(axum::Json)
}

async fn ensure_dtb_enabled(state: &crate::runtime::Runtime, name: &str) -> Result<(), ApiError> {
    let file = state
        .dtb_store
        .get(name)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("DTB `{name}` not found")))?;
    if file.disabled {
        return Err(ApiError::conflict(format!("DTB `{name}` 已禁用")));
    }
    Ok(())
}

pub async fn get_session_dtb<T: FileHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<SessionDtbResponse>, ApiError> {
    get_session_or_404(&state, &session_id).await?;
    let board = state
        .session_board(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;
    let Some(dtb_name) = board_preset_dtb_name(&board).map(str::to_string) else {
        return Ok(axum::Json(SessionDtbResponse {
            dtb_name: None,
            relative_path: None,
            session_file_path: None,
            tftp_url: None,
        }));
    };

    let file = ensure_session_preset_dtb_file(&state, &session_id, &board).await?;
    let tftp_url = if let Some(file) = file {
        state.describe(&session_id, file).await?.tftp_url
    } else {
        None
    };

    Ok(axum::Json(SessionDtbResponse {
        dtb_name: Some(dtb_name.clone()),
        relative_path: Some(session_dtb_relative_path(&session_id, &dtb_name)),
        session_file_path: Some(session_dtb_file_path(&dtb_name)),
        tftp_url,
    }))
}

pub async fn download_session_dtb<T: FileHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<Response, ApiError> {
    get_session_or_404(&state, &session_id).await?;
    let board = state
        .session_board(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;
    let dtb_name = board_preset_dtb_name(&board)
        .ok_or_else(|| ApiError::not_found("board has no preset DTB configured"))?;
    ensure_dtb_enabled(&state, dtb_name).await?;
    let bytes = state.dtb_store.read(dtb_name).await.map_err(|err| {
        let message = err.to_string();
        if message.contains("No such file") || message.contains("not found") {
            ApiError::not_found(format!("preset DTB `{dtb_name}` not found"))
        } else {
            ApiError::from(err)
        }
    })?;

    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"{dtb_name}\""))
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            ),
        ],
        bytes,
    )
        .into_response())
}

pub async fn get_serial_status<T: crate::runtime::SessionHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<SerialStatusResponse>, ApiError> {
    let board = state
        .session_board(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;
    let connected = state
        .get_session(&session_id)
        .await
        .map(|session| session.serial_connected)
        .unwrap_or(false);
    let runtime = state
        .session_state(&session_id)
        .await
        .map(|s| s.serial_runtime.snapshot())
        .unwrap_or_default();
    let manager = *state.serial_manager.subscribe().borrow();
    let mut response = if matches!(board.boot, BootConfig::UefiHttp(_)) {
        SerialStatusResponse {
            available: true,
            connected,
            port: runtime.port.clone(),
            baud_rate: runtime
                .parameters
                .and_then(|p| u32::try_from(p.baud_rate).ok()),
            ws_url: Some(format!("/api/v1/sessions/{session_id}/serial/ws")),
            runtime,
            manager,
        }
    } else if let Some(serial) = board.serial {
        let port = if serial.key.kind == crate::config::SerialPortKeyKind::Qemu {
            if state
                .virtual_boards
                .snapshot(&serial.key.value)
                .await
                .is_none()
            {
                return Err(ApiError::service_unavailable(format!(
                    "virtual device `{}` is unavailable",
                    serial.key.value
                )));
            }
            format!("qemu:{}", serial.key.value)
        } else {
            resolve_serial_config(&serial)
                .map_err(|err| {
                    log::warn!("session {session_id} serial unavailable: {err:#}");
                    ApiError::service_unavailable("设备串口暂时不可用")
                })?
                .current_device_path
        };
        SerialStatusResponse {
            runtime,
            manager,
            available: true,
            connected,
            port: Some(port),
            baud_rate: Some(serial.baud_rate),
            ws_url: Some(format!("/api/v1/sessions/{session_id}/serial/ws")),
        }
    } else {
        SerialStatusResponse {
            runtime,
            manager,
            available: false,
            connected: false,
            port: None,
            baud_rate: None,
            ws_url: None,
        }
    };
    if matches!(state.policy.deployment, crate::policy::Deployment::Lab) {
        response.port = None;
        response.baud_rate = None;
        response.runtime = response.runtime.public_view().management_view();
        response.manager = Default::default();
    }
    Ok(axum::Json(response))
}

async fn retain_session(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> Result<axum::Json<crate::session::Session>, ApiError> {
    if !state.policy.is_local() {
        return Err(ApiError::bad_request(
            "retained sessions require local mode",
        ));
    }
    let session = active_session_state_or_404(&state, &id).await?;
    Ok(axum::Json(session.retain().await))
}

#[async_trait::async_trait]
pub trait SerialHost: UploadHost {
    fn managed(&self) -> Option<&dyn crate::serial::ManagedSerial> {
        None
    }
    async fn wait_for_revocation(&self, c: Self::Credential);
}
#[async_trait::async_trait]
impl SerialHost for AppState {
    async fn wait_for_revocation(&self, c: Self::Credential) {
        match c {}
    }
}
pub async fn serial_ws<T: SerialHost>(
    uri: axum::http::Uri,
    Path(session_id): Path<String>,
    State(state): State<T>,
    credential: Option<axum::Extension<T::Credential>>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let session = state
        .session_state(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    let board = session.board().clone();
    if !board.serial_available() {
        return Err(ApiError::conflict("board has no serial configuration"));
    }
    if session.is_releasing()
        || session.is_stop_requested()
        || session.snapshot().await.expires_at <= chrono::Utc::now()
    {
        return Err(ApiError::conflict("session is releasing"));
    }

    let uboot = uri.path().ends_with("/uboot/ws");
    if uboot && !matches!(board.boot, BootConfig::Uboot(_)) {
        return Err(ApiError::bad_request("session has no U-Boot backend"));
    }
    let operation = session.boot_operation.lock().await;
    active_session_state_or_404(&state, &session_id).await?;
    let prepared = session.uboot.request.lock().await;
    if uboot && prepared.is_some() {
        return Err(ApiError::conflict("U-Boot preparation already submitted"));
    }
    if !session.try_set_serial_connected() {
        return Err(ApiError::conflict("serial websocket already connected"));
    }

    drop(prepared);
    drop(operation);
    let failed = session.clone();
    Ok(ws
        .on_failed_upgrade(move |_| failed.clear_serial_connected())
        .on_upgrade(move |socket| async move {
            let transfer=run_serial_ws(socket,(*state).clone(),session,uboot,state.managed());
            tokio::pin!(transfer);
            if let Some(axum::Extension(c))=credential{
                tokio::select!{
                    _=&mut transfer=>return,
                    _=state.wait_for_revocation(c)=>{
                        state.request_session_stop(&session_id,SessionStopReason::SerialClosed).await;
                    }
                }
            }
            transfer.await;
        }))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPowerRequest {
    request_id: Option<String>,
}

pub async fn power_on_board<T: crate::runtime::SessionHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
    payload: Option<axum::Json<SessionPowerRequest>>,
) -> Result<axum::Json<ActionResponse>, ApiError> {
    run_board_power_action(
        &state,
        &session_id,
        true,
        payload.as_ref().and_then(|body| body.request_id.as_deref()),
    )
    .await
}

pub async fn power_off_board<T: crate::runtime::SessionHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
    payload: Option<axum::Json<SessionPowerRequest>>,
) -> Result<axum::Json<ActionResponse>, ApiError> {
    run_board_power_action(
        &state,
        &session_id,
        false,
        payload.as_ref().and_then(|body| body.request_id.as_deref()),
    )
    .await
}

pub async fn get_http_boot_file<T: FileHost>(
    Path((session_id, path)): Path<(String, String)>,
    State(state): State<T>,
    request: Request,
) -> Result<Response, ApiError> {
    let relative_path = parse_relative_path(&path)?;
    let session = active_session_state_or_404(&state, &session_id).await?;
    ensure_httpboot_board(session.board())?;
    read_http_boot_session_file(&state, &session_id, &relative_path, request.headers()).await
}

pub async fn get_shared_session_file<T: UploadHost>(
    Path((session_id, path)): Path<(String, String)>,
    State(state): State<T>,
    request: Request,
) -> Result<Response, ApiError> {
    let relative_path = parse_relative_path(&path)?;
    active_shared_session_or_404(&state, &session_id).await?;
    read_session_file_response(&state, &session_id, &relative_path, request.headers()).await
}

async fn read_http_boot_session_file(
    state: &impl FileHost,
    session_id: &str,
    relative_path: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if !state.boot_enabled().await {
        return Err(ApiError::not_found("HTTP Boot is disabled"));
    }
    read_session_file_response(state, session_id, relative_path, headers).await
}

pub async fn put_http_boot_file<T: UploadHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
    request: Request,
) -> Result<(StatusCode, axum::Json<HttpBootFileResponse>), ApiError> {
    require_device_protocol_version_header(request.headers())?;
    let session = active_session_state_or_404(&state, &session_id).await?;
    ensure_httpboot_board(session.board())?;

    let path = required_relative_path_header(request.headers(), "X-File-Path")?;
    let url = state.boot_url(&session_id, &path).await?;
    let (file, _, _) =
        crate::uploads::store(&state, &session_id, &path, request, "HTTP Boot file").await?;
    let response = HttpBootFileResponse::from_file(file, url);
    Ok((StatusCode::CREATED, axum::Json(response)))
}

pub async fn put_http_boot_kernel<T: UploadHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
    request: Request,
) -> Result<(StatusCode, axum::Json<KernelPublishResponse>), ApiError> {
    require_device_protocol_version_header(request.headers())?;
    let session = active_session_state_or_404(&state, &session_id).await?;
    let board = session.board().clone();
    ensure_httpboot_board(&board)?;
    let headers = request.headers();
    let remote_name = optional_header(headers, "X-HttpBoot-Remote-Name")?
        .unwrap_or_else(|| "kernel.elf".to_string());
    let remote_name = parse_relative_path(&remote_name)?;
    let initramfs_path = optional_header(headers, "X-HttpBoot-Initramfs-Path")?
        .map(|path| parse_relative_path(&path))
        .transpose()?;
    let cmdline = optional_header(headers, "X-HttpBoot-Cmdline")?;
    if cmdline
        .as_deref()
        .is_some_and(|value| !valid_host_cmdline(value))
    {
        return Err(ApiError::bad_request("invalid host kernel command line"));
    }

    let kernel_url = state.boot_url(&session_id, &remote_name).await?;
    let upload = crate::uploads::receive(&state, &session_id, request, "HTTP Boot kernel").await?;
    let _boot_operation = upload
        .within_deadline(session.boot_operation.lock())
        .await?;
    // The lease can stop while this request waits for another publication.
    active_session_state_or_404(&state, &session_id).await?;

    let initramfs = upload
        .within_deadline(async {
            Ok::<_, ApiError>(if let Some(path) = initramfs_path.as_deref() {
                let file = state
                    .session_files
                    .get(&session_id, path)
                    .await?
                    .ok_or_else(|| {
                        ApiError::bad_request("host initramfs not uploaded to this session")
                    })?;
                let size = file.size;
                if size == 0 {
                    return Err(ApiError::bad_request("host initramfs is empty"));
                }
                if size > MAX_HTTP_BOOT_INITRAMFS_BYTES as u64 {
                    return Err(ApiError::bad_request(
                        "host initramfs exceeds HTTP Boot loader limit",
                    ));
                }
                let url = state.boot_url(&session_id, path).await?;
                Some(BootFile {
                    path: url.path().into(),
                    size,
                    sha256: file.sha256,
                })
            } else {
                None
            })
        })
        .await??;

    let (_, kernel_size, kernel_sha256) = upload.commit(&state, &session_id, &remote_name).await?;
    let response = publish_kernel(KernelPublishInput {
        kernel_url: kernel_url.to_string(),
        kernel_size,
        kernel_sha256: Some(kernel_sha256),
    });
    let kernel_path = kernel_url.path().to_string();
    session
        .publish_boot_command(SessionBootCommand {
            boot_id: response.boot_id.clone(),
            kernel_path,
            kernel_size,
            kernel_sha256: response
                .kernel_sha256
                .clone()
                .expect("kernel upload always computes SHA-256"),
            initramfs,
            cmdline,
        })
        .await;

    Ok((StatusCode::CREATED, axum::Json(response)))
}

fn optional_header(headers: &HeaderMap, name: &'static str) -> Result<Option<String>, ApiError> {
    headers
        .get(name)
        .map(|value| {
            value
                .to_str()
                .map(str::to_string)
                .map_err(|_| ApiError::bad_request(format!("invalid {name} header")))
        })
        .transpose()
}

fn require_device_protocol_version_header(headers: &HeaderMap) -> Result<(), ApiError> {
    let value = headers
        .get(DEVICE_PROTOCOL_VERSION_HEADER)
        .map(HeaderValue::to_str)
        .transpose()
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                UNSUPPORTED_PROTOCOL_CODE,
                UNSUPPORTED_PROTOCOL_MESSAGE,
            )
        })?;
    validate_device_protocol_version_header(value).map_err(|error| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            UNSUPPORTED_PROTOCOL_CODE,
            error.message,
        )
    })
}

pub async fn list_session_files<T: FileHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<Vec<SharedSessionFileResponse>>, ApiError> {
    get_session_or_404(&state, &session_id).await?;
    Ok(axum::Json(
        session_file_responses(&state, &session_id).await?,
    ))
}

pub async fn put_session_file<T: FileHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
    request: Request,
) -> Result<(StatusCode, axum::Json<SharedSessionFileResponse>), ApiError> {
    active_session_state_or_404(&state, &session_id).await?;
    let (_relative_path, file) =
        put_session_file_from_request(&state, &session_id, request, "session file").await?;
    let response = state.describe(&session_id, file).await?;
    Ok((StatusCode::CREATED, axum::Json(response)))
}

pub async fn get_session_file<T: FileHost>(
    Path((session_id, path)): Path<(String, String)>,
    State(state): State<T>,
) -> Result<axum::Json<SharedSessionFileResponse>, ApiError> {
    let relative_path = parse_relative_path(&path)?;
    get_session_or_404(&state, &session_id).await?;
    let manager = state.tftp_manager.read().await.clone();
    let stored = state
        .session_files
        .get(&session_id, &relative_path)
        .await?
        .ok_or_else(|| ApiError::not_found("session file not found"))?;
    let file = stored.reference(manager.root_dir())?;
    Ok(axum::Json(state.describe(&session_id, file).await?))
}

async fn reject_legacy_put_session_file(
    Path((_session_id, _path)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    Err(ApiError::not_found(
        "upload files via PUT /api/v1/sessions/{session_id}/files with X-File-Path",
    ))
}

pub async fn delete_session_file<T: FileHost>(
    Path((session_id, path)): Path<(String, String)>,
    State(state): State<T>,
) -> Result<StatusCode, ApiError> {
    let relative_path = parse_relative_path(&path)?;
    let session = state
        .session_state(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("session `{session_id}` not found")))?;
    if session.is_releasing() || session.is_stop_requested() {
        return Err(ApiError::conflict(format!(
            "session `{session_id}` is releasing"
        )));
    }
    let _files = session.file_gate.lock().await;
    if session.is_stop_requested() {
        return Err(ApiError::conflict("会话已结束"));
    }
    let manager = state.tftp_manager.read().await.clone();
    manager
        .remove_session_file(&session_id, &relative_path)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_session_tftp_status<T: BoardHost + FileHost>(
    Path(session_id): Path<String>,
    State(state): State<T>,
) -> Result<axum::Json<TftpSessionResponse>, ApiError> {
    get_session_or_404(&state, &session_id).await?;
    let board = state
        .session_board(&session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;
    let status = state.tftp_manager.read().await.status().await?;
    let (server_ip, netmask) = if status.enabled {
        state.tftp_network(&board).await?
    } else {
        (None, None)
    };
    let files = session_file_responses(&state, &session_id).await?;

    Ok(axum::Json(TftpSessionResponse {
        available: status.enabled && status.healthy && status.writable && server_ip.is_some(),
        provider: status.provider,
        server_ip,
        netmask,
        writable: status.writable,
        files,
    }))
}

pub async fn get_session_or_404(
    state: &crate::runtime::Runtime,
    session_id: &str,
) -> Result<crate::session::Session, ApiError> {
    state
        .get_session(session_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("session `{session_id}` not found")))
}

pub async fn put_session_file_from_request(
    state: &impl UploadHost,
    session_id: &str,
    request: Request,
    body_label: &'static str,
) -> Result<(String, TftpFileRef), ApiError> {
    let relative_path = required_relative_path_header(request.headers(), "X-File-Path")?;
    let (file, _, _) =
        crate::uploads::store(state, session_id, &relative_path, request, body_label).await?;
    Ok((relative_path, file))
}

fn required_relative_path_header(
    headers: &HeaderMap,
    name: &'static str,
) -> Result<String, ApiError> {
    let relative_path = headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::bad_request(format!("missing {name} header")))?;
    parse_relative_path(relative_path)
}

pub async fn session_file_responses(
    state: &impl FileHost,
    session_id: &str,
) -> Result<Vec<SharedSessionFileResponse>, ApiError> {
    let manager = state.tftp_manager.read().await.clone();
    let files = manager.list_session_files(session_id).await?;
    let mut responses = Vec::with_capacity(files.len());
    for file in files {
        responses.push(state.describe(session_id, file).await?);
    }
    Ok(responses)
}

#[async_trait::async_trait]
pub trait FileHost: UploadHost {
    async fn describe(
        &self,
        session_id: &str,
        file: TftpFileRef,
    ) -> Result<SharedSessionFileResponse, ApiError>;
    async fn boot_enabled(&self) -> bool;
    fn redact_details(&self) -> bool;
}
#[async_trait::async_trait]
impl FileHost for AppState {
    async fn boot_enabled(&self) -> bool {
        self.config.read().await.http_boot.enabled
    }
    fn redact_details(&self) -> bool {
        false
    }
    async fn describe(
        &self,
        session_id: &str,
        file: TftpFileRef,
    ) -> Result<SharedSessionFileResponse, ApiError> {
        let board = self
            .session_board(session_id)
            .await
            .ok_or_else(|| ApiError::not_found("session board not found"))?;
        file_response_for_board(self, &board, file).await
    }
}
async fn file_response_for_board(
    state: &AppState,
    board: &BoardConfig,
    file: TftpFileRef,
) -> Result<SharedSessionFileResponse, ApiError> {
    let tftp_url = resolved_board_network(state, board)
        .await?
        .and_then(|network| network.server_ip)
        .map(|server_ip| session_tftp_url(&server_ip, &file.relative_path))
        .transpose()?;
    let shared_network = resolved_shared_network(state, board).await?;
    let http_url = match shared_network.and_then(|network| network.server_ip) {
        Some(server_ip) => Some(shared_http_url(state, &server_ip, &file.relative_path).await?),
        None => None,
    };
    Ok(SharedSessionFileResponse::from_file(
        file, tftp_url, http_url,
    ))
}

async fn run_board_power_action(
    state: &crate::runtime::Runtime,
    session_id: &str,
    power_on: bool,
    request_id: Option<&str>,
) -> Result<axum::Json<ActionResponse>, ApiError> {
    let session = state
        .session_state(session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;
    if session.is_releasing() || session.is_stop_requested() {
        return Err(ApiError::conflict(format!(
            "session `{session_id}` is releasing"
        )));
    }
    let board = state
        .session_board(session_id)
        .await
        .ok_or_else(|| ApiError::not_found("session board not found"))?;

    let action = if power_on {
        PowerAction::On
    } else {
        PowerAction::Off
    };
    if board.power_management.is_power_button() {
        let id = request_id
            .ok_or_else(|| ApiError::bad_request("power button actions require request_id"))?;
        state
            .execute_session_power_action(
                session,
                crate::power_session::Request::Explicit { id, action },
            )
            .await
            .map_err(|error| match error.kind {
                crate::power_session::ErrorKind::BadRequest => ApiError::bad_request(error.message),
                crate::power_session::ErrorKind::Conflict => ApiError::conflict(error.message),
                crate::power_session::ErrorKind::Execution => match error.release_confirmed {
                    Some(released) => ApiError::power_button_failed(error.message, released),
                    None => ApiError::internal(error.message),
                },
            })?;
        return Ok(axum::Json(ActionResponse {
            ok: true,
            message: "按键动作完成；实际电源状态未确认".into(),
        }));
    }
    let _operation = session.boot_operation.lock().await;
    active_session_state_or_404(state, session_id).await?;
    if session.is_serial_connected() {
        return Err(ApiError::conflict("serial controller is active"));
    }
    state
        .execute_board_power_action(&board, action)
        .await
        .map_err(|err| match err {
            PowerActionError::NotConfigured | PowerActionError::InvalidConfig(_) => {
                ApiError::bad_request(err.to_string())
            }
            PowerActionError::Execution(err) => ApiError::from(err),
        })?;

    let message = format!("{} completed", action.label());
    Ok(axum::Json(ActionResponse { ok: true, message }))
}

fn board_power_action(action: PowerAction) -> BoardPowerAction {
    match action {
        PowerAction::On => BoardPowerAction::PowerOn,
        PowerAction::Off => BoardPowerAction::PowerOff,
    }
}

pub fn parse_relative_path(raw: &str) -> Result<String, ApiError> {
    normalize_relative_path(raw).map_err(|err| ApiError::bad_request(err.to_string()))
}

pub async fn active_session_state_or_404(
    state: &crate::runtime::Runtime,
    session_id: &str,
) -> Result<Arc<SessionState>, ApiError> {
    let session = state
        .session_state(session_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("session `{session_id}` not found")))?;
    if session.is_releasing()
        || session.is_stop_requested()
        || session.snapshot().await.expires_at <= chrono::Utc::now()
    {
        return Err(ApiError::conflict(format!(
            "session `{session_id}` is releasing"
        )));
    }
    Ok(session)
}

async fn active_shared_session_or_404(
    state: &crate::runtime::Runtime,
    session_id: &str,
) -> Result<Arc<SessionState>, ApiError> {
    let session = state
        .session_state(session_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("session `{session_id}` not found")))?;
    if session.is_releasing()
        || session.is_stop_requested()
        || session.snapshot().await.expires_at <= chrono::Utc::now()
    {
        return Err(ApiError::not_found(format!(
            "session `{session_id}` not found"
        )));
    }
    Ok(session)
}

pub fn ensure_httpboot_board(board: &BoardConfig) -> Result<(), ApiError> {
    if matches!(board.boot, BootConfig::UefiHttp(_)) {
        Ok(())
    } else {
        Err(ApiError::bad_request(format!(
            "board `{}` does not use `httpboot` boot",
            board.id
        )))
    }
}

pub fn http_boot_url(mut url: Url, session_id: &str, relative_path: &str) -> Result<Url, ApiError> {
    let relative_path = normalize_relative_path(relative_path)
        .map_err(|err| ApiError::bad_request(err.to_string()))?;
    append_url_path(&mut url, &["boot", "sessions", session_id], &relative_path)?;
    Ok(url)
}

pub(crate) fn http_boot_public_base_url(config: &ServerConfig) -> Result<Url, ApiError> {
    if let Some(public_base_url) = config.http_boot.public_base_url.as_deref()
        && !public_base_url.trim().is_empty()
    {
        return Url::parse(public_base_url.trim())
            .map_err(|err| ApiError::bad_request(format!("invalid HTTP Boot public URL: {err}")));
    }

    if let Some(network) = resolve_server_network(&config.network.interface)?
        && let Some(server_ip) = network.server_ip
    {
        return server_http_base_url(&server_ip, config.listen_addr.port());
    }

    server_http_base_url(
        &config.listen_addr.ip().to_string(),
        config.listen_addr.port(),
    )
}

async fn summarize_board_types(
    state: &crate::runtime::Runtime,
    boards: Vec<BoardConfig>,
) -> Result<Vec<BoardTypeSummary>, ApiError> {
    let blocked = state.dtb_blocked(&boards).await?;
    // Relay discovery can scan USB devices. Release inventory locks before offloading it.
    let power = state.admin_power.clone();
    let scheduler = state.scheduler.clone();
    let summaries = tokio::task::spawn_blocking(move || {
        let ports = crate::serial::ports::BoardPorts::default();
        let mut aggregate = BTreeMap::<String, (BTreeSet<String>, usize, usize)>::new();
        for board in boards.into_iter().filter(|board| !board.disabled) {
            let available = !blocked.contains(&board.id)
                && !scheduler.busy(&ports.board_resources(&board))
                && !power.is_busy_with_ports(&board.power_management, &ports);
            let entry = aggregate.entry(board.board_type).or_default();
            entry.0.extend(board.tags);
            entry.1 += 1;
            if available {
                entry.2 += 1;
            }
        }

        aggregate
            .into_iter()
            .map(|(board_type, (tags, total, available))| BoardTypeSummary {
                board_type,
                tags: tags.into_iter().collect(),
                total,
                available,
                leases: None,
            })
            .collect()
    })
    .await
    .map_err(anyhow::Error::from)?;
    Ok(summaries)
}

pub async fn session_snapshots(state: &crate::runtime::Runtime) -> Vec<crate::session::Session> {
    let sessions = state
        .sessions
        .read()
        .await
        .values()
        .cloned()
        .collect::<Vec<_>>();
    join_all(
        sessions
            .into_iter()
            .map(|session| async move { session.snapshot().await }),
    )
    .await
}

fn boards_referencing_dtb(boards: &BTreeMap<String, BoardConfig>, dtb_name: &str) -> Vec<String> {
    boards
        .values()
        .filter(|board| board_preset_dtb_name(board) == Some(dtb_name))
        .map(|board| board.id.clone())
        .collect()
}

fn readonly_server_config(config: &crate::config::ServerConfig) -> AdminServerConfigReadonly {
    AdminServerConfigReadonly {
        listen_addr: config.listen_addr.to_string(),
        data_dir: config.data_dir.display().to_string(),
        http_boot_public_base_url: config.http_boot.public_base_url.clone(),
        dtb_upload_max_mib: DTB_UPLOAD_MAX_MIB,
    }
}

pub fn mib_to_bytes(limit_mib: u32) -> usize {
    (limit_mib as usize) * 1024 * 1024
}

fn payload_too_large_message(label: &str, max_mib: u32) -> String {
    format!("{label} upload body exceeds limit of {max_mib} MiB")
}

async fn read_limited_body(request: Request, max_mib: u32, label: &str) -> Result<Bytes, ApiError> {
    let limit_bytes = mib_to_bytes(max_mib);
    let headers = request.headers();
    if let Some(content_length) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        && content_length > limit_bytes as u64
    {
        return Err(ApiError::payload_too_large(payload_too_large_message(
            label, max_mib,
        )));
    }

    to_bytes(request.into_body(), limit_bytes)
        .await
        .map_err(|err| {
            let message = err.to_string();
            if message.contains("length limit exceeded") {
                ApiError::payload_too_large(payload_too_large_message(label, max_mib))
            } else {
                ApiError::bad_request(format!("failed to read {label} upload body: {message}"))
            }
        })
}

#[derive(Debug, Clone)]
pub struct ResolvedNetwork {
    interface: Option<String>,
    pub server_ip: Option<String>,
    pub netmask: Option<String>,
}

fn resolve_server_network(interface: &str) -> Result<Option<ResolvedNetwork>, ApiError> {
    let interface = if interface.trim().is_empty() {
        default_non_loopback_interface_name()
    } else {
        Some(interface.trim().to_string())
    };
    if interface.as_deref() == Some("lo") {
        return Ok(Some(ResolvedNetwork {
            interface,
            server_ip: Some("127.0.0.1".into()),
            netmask: Some("255.0.0.0".into()),
        }));
    }
    let interfaces = discover_network_interfaces().map_err(|err| {
        ApiError::service_unavailable(format!("failed to enumerate network interfaces: {err:#}"))
    })?;
    let matched = interfaces
        .into_iter()
        .find(|item| interface.as_deref() == Some(item.name.as_str()));
    let server_ip = if let Some(interface_name) = interface.as_deref() {
        resolve_interface_ipv4(interface_name).map_err(|err| {
            ApiError::service_unavailable(format!("failed to resolve interface IP: {err}"))
        })?
    } else {
        None
    };
    let netmask = matched.and_then(|item| item.netmask);

    Ok(Some(ResolvedNetwork {
        interface,
        server_ip,
        netmask,
    }))
}

pub async fn resolved_board_network(
    state: &impl BoardHost,
    board: &BoardConfig,
) -> Result<Option<ResolvedNetwork>, ApiError> {
    let BootConfig::Uboot(profile) = &board.boot else {
        return Ok(None);
    };
    if !profile.use_tftp {
        return Ok(None);
    }

    if profile.network_mode == UbootNetworkMode::StaticIp
        && profile.server_ip.is_some()
        && profile.netmask.is_some()
    {
        return Ok(Some(ResolvedNetwork {
            interface: None,
            server_ip: profile.server_ip.clone(),
            netmask: profile.netmask.clone(),
        }));
    }

    let mut network = resolve_server_network(&state.network_interface().await)?;
    if profile.network_mode == UbootNetworkMode::StaticIp
        && let Some(network) = network.as_mut()
    {
        if let Some(server_ip) = profile.server_ip.as_ref() {
            network.server_ip = Some(server_ip.clone());
        }
        if let Some(netmask) = profile.netmask.as_ref() {
            network.netmask = Some(netmask.clone());
        }
    }
    Ok(network)
}

async fn resolved_shared_network(
    state: &AppState,
    board: &BoardConfig,
) -> Result<Option<ResolvedNetwork>, ApiError> {
    if let Some(network) = resolved_board_network(state, board).await? {
        return Ok(Some(network));
    }
    let config = state.config.read().await.clone();
    resolve_server_network(&config.network.interface)
}

async fn shared_http_base_url(state: &AppState, server_ip: &str) -> Result<Url, ApiError> {
    let port = state.config.read().await.listen_addr.port();
    server_http_base_url(server_ip, port)
}

fn server_http_base_url(server_ip: &str, port: u16) -> Result<Url, ApiError> {
    let mut url = Url::parse("http://localhost/")
        .map_err(|error| ApiError::service_unavailable(error.to_string()))?;
    url.set_host(Some(server_ip))
        .map_err(|_| ApiError::service_unavailable("invalid shared HTTP server address"))?;
    url.set_port(Some(port))
        .map_err(|_| ApiError::service_unavailable("invalid shared HTTP server port"))?;
    Ok(url)
}

fn session_tftp_url(server_ip: &str, relative_path: &str) -> Result<Url, ApiError> {
    let mut url = Url::parse("tftp://localhost/")
        .map_err(|error| ApiError::service_unavailable(error.to_string()))?;
    url.set_host(Some(server_ip))
        .map_err(|_| ApiError::service_unavailable("invalid TFTP server address"))?;
    append_url_path(&mut url, &[], relative_path)?;
    Ok(url)
}

async fn shared_http_url(
    state: &AppState,
    server_ip: &str,
    stored_relative_path: &str,
) -> Result<Url, ApiError> {
    let relative_path = stored_relative_path
        .split_once("/sessions/")
        .map(|(_, relative)| relative)
        .ok_or_else(|| ApiError::service_unavailable("invalid stored session file path"))?;
    let mut url = shared_http_base_url(state, server_ip).await?;
    append_url_path(&mut url, &["share", "sessions"], relative_path)?;
    Ok(url)
}

pub fn append_url_path(
    url: &mut Url,
    prefix_segments: &[&str],
    relative_path: &str,
) -> Result<(), ApiError> {
    let mut segments = url
        .path_segments_mut()
        .map_err(|_| ApiError::service_unavailable("HTTP base URL cannot contain path segments"))?;
    segments.pop_if_empty();
    for segment in prefix_segments {
        segments.push(segment);
    }
    for segment in relative_path.split('/') {
        segments.push(segment);
    }
    Ok(())
}

fn boot_profile_with_resolved_network(
    boot: BootConfig,
    network: Option<&ResolvedNetwork>,
) -> BootConfig {
    let BootConfig::Uboot(mut profile) = boot else {
        return boot;
    };
    if profile.network_mode == UbootNetworkMode::StaticIp {
        if profile.server_ip.is_none() {
            profile.server_ip = network.and_then(|item| item.server_ip.clone());
        }
        if profile.netmask.is_none() {
            profile.netmask = network.and_then(|item| item.netmask.clone());
        }
    }
    BootConfig::Uboot(profile)
}

fn dtb_name_header(headers: &HeaderMap, name: &str) -> Result<String, ApiError> {
    let value = headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::bad_request(format!("missing {name} header")))?;
    normalize_dtb_name(value).map_err(|err| ApiError::bad_request(err.to_string()))
}

pub fn session_dtb_file_path(dtb_name: &str) -> String {
    format!("boot/dtb/{dtb_name}")
}

pub fn session_dtb_relative_path(session_id: &str, dtb_name: &str) -> String {
    format!(
        "ostool/sessions/{session_id}/{}",
        session_dtb_file_path(dtb_name)
    )
}

async fn ensure_session_preset_dtb_file(
    state: &impl FileHost,
    session_id: &str,
    board: &BoardConfig,
) -> Result<Option<TftpFileRef>, ApiError> {
    let Some(dtb_name) = board_preset_dtb_name(board) else {
        return Ok(None);
    };
    ensure_dtb_enabled(state, dtb_name).await?;
    let file_path = session_dtb_file_path(dtb_name);
    let manager = state.tftp_manager.read().await.clone();
    if let Some(existing) = manager.get_session_file(session_id, &file_path).await? {
        return Ok(Some(existing));
    }

    let bytes = state.dtb_store.read(dtb_name).await.map_err(|err| {
        let message = err.to_string();
        if message.contains("No such file") || message.contains("not found") {
            ApiError::not_found(format!("preset DTB `{dtb_name}` not found"))
        } else {
            ApiError::from(err)
        }
    })?;
    let file = manager
        .put_session_file(session_id, &file_path, &bytes)
        .await
        .map_err(|err| ApiError::service_unavailable(format!("{err:#}")))?;
    Ok(Some(file))
}

pub async fn notify_admin_changes<T: BoardHost>(
    State(state): State<T>,
    request: Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    if matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) {
        return next.run(request).await;
    }
    // Match the route template so a filename or board ID cannot select another topic.
    let path = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|route| route.as_str())
        .unwrap_or_else(|| request.uri().path());
    if path == "/api/v1/sessions/{session_id}/heartbeat" {
        let response = next.run(request).await;
        if response.status().is_success() {
            state.admin_events.session_heartbeat();
        }
        return response;
    }
    let security_change = path.starts_with("/api/v1/auth/")
        || path.starts_with("/api/v1/admin/auth/")
        || path.starts_with("/oauth/")
        || path.starts_with("/api/v1/admin/users")
        || path.starts_with("/api/v1/admin/roles");
    let topics: &[&str] = if path.contains("/auth/") {
        &["mail_deliveries"]
    } else if path.contains("/loaders/") {
        &["loaders"]
    } else if path.contains("/sessions") {
        &["sessions", "virtual"]
    } else if path.contains("/virtual-devices") {
        &["virtual", "serial"]
    } else if path.contains("/tftp") {
        &["tftp"]
    } else if path.contains("/server-config") {
        &["server"]
    } else {
        &[]
    };
    let response = next.run(request).await;
    if security_change && response.status().is_success() {
        state.security_changed();
    }
    state.admin_events.invalidate(topics);
    response
}

#[async_trait::async_trait]
impl crate::admin_events::EventSource for AppState {}

#[cfg(test)]
mod tests {
    use crate::runtime::SessionHost as _;
    use std::future;
    use std::sync::Arc;

    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use httpboot_protocol::{DEVICE_PROTOCOL_VERSION, DEVICE_PROTOCOL_VERSION_HEADER};
    use serde::Serialize;
    use serde_json::json;
    #[cfg(unix)]
    use serialport::{SerialPort, TTYPort};
    use tempfile::tempdir;
    use tokio::sync::{mpsc, oneshot};
    #[cfg(unix)]
    use tokio_modbus::{
        ExceptionCode, Request as ModbusRequest, Response as ModbusResponse, SlaveRequest,
        server::{Service, rtu::Server},
    };
    use tower::util::ServiceExt;

    use super::{
        ResolvedNetwork, boot_profile_with_resolved_network, build_router,
        http_boot_public_base_url, http_boot_url, resolve_server_network,
    };
    use crate::{
        api::models::{
            AdminBoardUpsertRequest, BoardRuntimeStatusResponse, BootProfileResponse,
            CreateSessionRequest, SessionCreatedResponse, SessionDetailResponse,
            SharedSessionFileResponse,
        },
        build_app_state,
        config::{
            BoardConfig, BootConfig, BuiltinTftpConfig, CustomPowerManagement,
            PowerManagementConfig, SerialConfig, SerialPortKey, SerialPortKeyKind, ServerConfig,
            TftpConfig, UbootNetworkMode, UefiHttpProfile, UploadLimitsConfig,
            ZhongshengRelayPowerManagement,
        },
        session::SessionLifecycleState,
        state::BoardLeaseState,
        tftp::service::{TftpManager, build_tftp_manager},
    };

    #[cfg(unix)]
    type RelayServerHandle =
        tokio::task::JoinHandle<std::io::Result<tokio_modbus::server::Terminated>>;
    #[cfg(unix)]
    type RelayRequestRx = mpsc::UnboundedReceiver<(u8, u16, bool)>;
    #[cfg(unix)]
    type RelayTestServer = (
        String,
        TTYPort,
        RelayServerHandle,
        RelayRequestRx,
        oneshot::Sender<()>,
    );

    fn test_server_config(root: &std::path::Path) -> ServerConfig {
        ServerConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            network_test: crate::config::NetworkTestConfig::default(),
            data_dir: root.join("data"),
            board_dir: root.join("boards"),
            dtb_dir: root.join("dtbs"),
            tftp: TftpConfig::Builtin(BuiltinTftpConfig::default_with_root(root.join("tftp"))),
            http_boot: crate::config::HttpBootConfig::default_with_root(root.join("http-boot")),
            loader_network: crate::config::LoaderNetworkConfig::default(),
            virtual_qemu: crate::config::VirtualQemuConfig::default_with_runtime_dir(
                root.join("qemu"),
            ),
            network: crate::TftpNetworkConfig {
                interface: "lo".into(),
            },
            upload_limits: UploadLimitsConfig::default(),
        }
    }

    #[tokio::test]
    async fn unbound_power_action_requires_neither_board_nor_mac() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let path = state
            .config
            .read()
            .await
            .data_dir
            .join("power-presets.json");
        let preset = json!({"power_on_cmd":"true","power_off_cmd":"true"});
        let untrusted = json!({"request_id":"untrusted","action":"on","power_management":{"kind":"custom","power_on_cmd":"true","power_off_cmd":"true"}});
        assert_eq!(
            post_power(&app, untrusted).await.status(),
            StatusCode::BAD_REQUEST
        );
        tokio::fs::write(path, json!([preset]).to_string())
            .await
            .unwrap();
        let response = app.oneshot(Request::builder()
            .method("POST").uri("/api/v1/admin/power-actions")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::json!({
                "request_id": "unbound-regression", "action": "on",
                "power_management": {"kind": "custom", "power_on_cmd": "true", "power_off_cmd": "true"}
            }).to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert!(state.boards.read().await.is_empty());
        assert!(state.sessions.read().await.is_empty());
    }

    async fn post_power(app: &Router, request: serde_json::Value) -> axum::response::Response {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/power-actions")
                    .header("content-type", "application/json")
                    .body(Body::from(request.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn power_action_is_idempotent_and_completion_is_pushed_to_all_subscribers() {
        use futures_util::StreamExt;
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let path = state.config.read().await.data_dir.join("power-count");
        let mut streams = Vec::new();
        for _ in 0..2 {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/admin/events")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let mut stream = response.into_body().into_data_stream();
            let first = stream.next().await.unwrap().unwrap();
            assert!(String::from_utf8_lossy(&first).contains("snapshot"));
            streams.push(stream);
        }
        let request = json!({"request_id":"repeat", "action":"on", "power_management":{"kind":"custom","power_on_cmd":format!("printf x >> '{}'", path.display()),"power_off_cmd":"true"}});
        tokio::fs::write(path.with_file_name("power-presets.json"),json!([{"power_on_cmd":request["power_management"]["power_on_cmd"],"power_off_cmd":"true"}]).to_string()).await.unwrap();
        assert_eq!(
            post_power(&app, request.clone()).await.status(),
            StatusCode::ACCEPTED
        );
        assert_eq!(
            post_power(&app, request.clone()).await.status(),
            StatusCode::ACCEPTED
        );
        for mut stream in streams {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while let Some(chunk) = stream.next().await {
                    let text = String::from_utf8(chunk.unwrap().to_vec()).unwrap();
                    if text.contains("succeeded") {
                        return;
                    }
                }
                panic!("SSE ended before completion");
            })
            .await
            .expect("power completion event");
        }
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"x");
        let mut changed = request.clone();
        changed["action"] = json!("off");
        assert_eq!(
            post_power(&app, changed).await.status(),
            StatusCode::CONFLICT
        );
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/power-actions/repeat")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["state"], "succeeded");
        assert!(state.boards.read().await.is_empty());
    }

    #[tokio::test]
    async fn unbound_power_rejects_busy_board() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let board = json!({"id":"busy", "board_type":"test", "tags":[], "disabled":false, "serial":null, "notes":null, "network_identity":null, "boot":{"kind":"pxe","notes":null}, "power_management":{"kind":"custom","power_on_cmd":"true","power_off_cmd":"true"}});
        assert_eq!(create_board(&app, board.clone()).await, StatusCode::CREATED);
        let session = state.create_session("test", &[], None).await.unwrap();
        for action in ["on", "off"] {
            let response = post_power(&app, json!({"request_id": action, "action":action, "power_management":board["power_management"]})).await;
            assert_eq!(response.status(), StatusCode::CONFLICT);
        }
        tokio::fs::write(
            state
                .config
                .read()
                .await
                .data_dir
                .join("power-presets.json"),
            json!([{"power_on_cmd":"echo on","power_off_cmd":"echo off"}]).to_string(),
        )
        .await
        .unwrap();
        let different_command = post_power(&app, json!({
            "request_id":"different", "action":"on",
            "power_management":{"kind":"custom","power_on_cmd":"echo on","power_off_cmd":"echo off"}
        })).await;
        assert_eq!(different_command.status(), StatusCode::CONFLICT);
        assert_eq!(state.get_session(&session.id).await.unwrap().id, session.id);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unbound_relay_action_uses_real_modbus_transport() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let (relay_port, _handle, server, mut requests, stop_tx) = spawn_relay_test_server();
        let response = post_power(&app, json!({"request_id":"relay", "action":"on", "power_management":{"kind":"zhongsheng_relay","key":{"kind":"usb_path","value":relay_port}}})).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let write = tokio::time::timeout(std::time::Duration::from_secs(2), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(write, (1, 0, true));
        assert!(state.boards.read().await.is_empty());
        let _ = stop_tx.send(());
        let _ = server.await.unwrap();
    }

    #[tokio::test]
    async fn sse_reconnect_replays_and_failed_power_is_observable() {
        use futures_util::StreamExt;
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        tokio::fs::write(
            state
                .config
                .read()
                .await
                .data_dir
                .join("power-presets.json"),
            json!([{"power_on_cmd":"exit 17","power_off_cmd":"true"}]).to_string(),
        )
        .await
        .unwrap();

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/events")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut stream = response.into_body().into_data_stream();
        let first = String::from_utf8(stream.next().await.unwrap().unwrap().to_vec()).unwrap();
        let cursor = first
            .lines()
            .find_map(|line| line.strip_prefix("id:"))
            .unwrap()
            .trim()
            .to_string();
        drop(stream);
        assert_eq!(post_power(&app, json!({"request_id":"failure", "action":"on", "power_management":{"kind":"custom","power_on_cmd":"exit 17","power_off_cmd":"true"}})).await.status(), StatusCode::ACCEPTED);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/events")
                    .header("last-event-id", cursor)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut stream = response.into_body().into_data_stream();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while let Some(chunk) = stream.next().await {
                let text = String::from_utf8(chunk.unwrap().to_vec()).unwrap();
                assert!(!text.contains("event: snapshot"));
                if text.contains("failed") {
                    return;
                }
            }
            panic!("stream closed before failed result");
        })
        .await
        .unwrap();
    }

    async fn test_router() -> Router {
        test_router_with_config(|_| {}).await
    }

    async fn test_router_with_config(update: impl FnOnce(&mut ServerConfig)) -> Router {
        let (router, _) = test_router_and_state_with_config(update).await;
        router
    }

    async fn test_router_and_state_with_config(
        update: impl FnOnce(&mut ServerConfig),
    ) -> (Router, crate::AppState) {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        std::mem::forget(temp);
        let config_path = root.join(".ostool-server.toml");
        let mut config = test_server_config(&root);
        update(&mut config);
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        let state = build_app_state(config_path, config, manager).await.unwrap();
        state.ensure_data_dirs().await.unwrap();
        (build_router(state.clone()), state)
    }

    #[tokio::test]
    async fn job_log_reports_actual_byte_offset_after_truncation() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let job = state.jobs.submit("session".into(), "console").unwrap();
        let path = format!("/api/v1/jobs/{}/log", job.snapshot().id);
        job.output(&vec![0; 256 * 1024]);
        job.output(b"abc");
        for (query, start, len) in [
            ("", "3", 256 * 1024),
            ("?offset=1", "3", 256 * 1024),
            ("?offset=262145", "262145", 2),
            ("?offset=262147", "262147", 0),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::get(format!("{path}{query}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["x-log-offset"], start);
            let bytes = to_bytes(response.into_body(), 256 * 1024).await.unwrap();
            assert_eq!(bytes.len(), len);
            if len > 0 {
                assert!(bytes.ends_with(b"bc"));
            }
        }
    }

    async fn create_board(app: &Router, request: impl Serialize) -> StatusCode {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/boards")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&request).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    async fn create_session(app: &Router, board_type: &str) -> String {
        let request = CreateSessionRequest {
            board_type: board_type.to_string(),
            required_tags: Vec::new(),
            client_name: Some("test".to_string()),
        };
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&request).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let response: SessionCreatedResponse = serde_json::from_slice(&body).unwrap();
        response.session_id
    }

    async fn upload_dtb(app: &Router, name: &str, body: &'static str) -> StatusCode {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/dtbs")
                    .header("X-Dtb-Name", name)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    fn sample_board(board_id: &str) -> BoardConfig {
        BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: board_id.into(),
            board_type: "rk3568".into(),
            tags: vec!["lab".into(), "usb".into()],
            serial: Some(SerialConfig {
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: "/dev/serial/by-path/pci-0000:00:14.0-usb-0:10.4:1.0-port0".into(),
                },
                baud_rate: 115_200,
                resolved_device_path: None,
                resolved_usb_path: None,
            }),
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "echo on".into(),
                power_off_cmd: "echo off".into(),
            }),
            boot: BootConfig::Uboot(crate::config::UbootProfile {
                use_tftp: true,
                ..Default::default()
            }),
            network_identity: None,
            notes: Some("rack-a".into()),
            disabled: false,
        }
    }

    fn sample_httpboot_board(board_id: &str) -> BoardConfig {
        let mut board = sample_board(board_id);
        board.board_type = "x86_64-uefi-http".into();
        board.tags = vec!["uefi-http".into()];
        board.boot = BootConfig::UefiHttp(UefiHttpProfile {
            serial_parameters: None,
        });
        board.network_identity = Some(crate::config::BoardNetworkIdentity {
            mac_address: "02:00:00:00:00:01".parse().unwrap(),
        });
        board
    }

    #[cfg(unix)]
    #[derive(Clone)]
    struct RecordingRelayService {
        requests: mpsc::UnboundedSender<(u8, u16, bool)>,
    }

    #[cfg(unix)]
    impl Service for RecordingRelayService {
        type Request = SlaveRequest<'static>;
        type Response = ModbusResponse;
        type Exception = ExceptionCode;
        type Future = future::Ready<std::result::Result<Self::Response, Self::Exception>>;

        fn call(&self, req: Self::Request) -> Self::Future {
            match req.request {
                ModbusRequest::WriteSingleCoil(address, coil) => {
                    self.requests.send((req.slave, address, coil)).unwrap();
                    future::ready(Ok(ModbusResponse::WriteSingleCoil(address, coil)))
                }
                _ => future::ready(Err(ExceptionCode::IllegalFunction)),
            }
        }
    }

    #[cfg(unix)]
    fn spawn_relay_test_server() -> RelayTestServer {
        let (master, mut slave) = TTYPort::pair().unwrap();
        slave.set_exclusive(false).unwrap();
        let slave_path = slave.name().unwrap();

        let server_stream = tokio_serial::SerialStream::try_from(master).unwrap();
        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            Server::new(server_stream)
                .serve_until(
                    RecordingRelayService {
                        requests: request_tx,
                    },
                    async move {
                        let _ = stop_rx.await;
                    },
                )
                .await
        });

        (slave_path, slave, task, request_rx, stop_tx)
    }

    #[test]
    fn resolve_server_network_uses_configured_interface() {
        let mut config = ServerConfig::default();
        config.network.interface = "lo".into();

        let resolved = resolve_server_network(&config.network.interface)
            .unwrap()
            .unwrap();
        assert_eq!(resolved.interface.as_deref(), Some("lo"));
        assert_eq!(resolved.server_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(resolved.netmask.as_deref(), Some("255.0.0.0"));
    }

    #[test]
    fn http_boot_url_uses_configured_public_base_url_first() {
        let mut config = ServerConfig {
            listen_addr: "0.0.0.0:2999".parse().unwrap(),
            ..ServerConfig::default()
        };
        config.network.interface = "lo".into();
        config.http_boot.public_base_url = Some("http://10.3.10.192:2999/".into());

        let url = http_boot_url(
            http_boot_public_base_url(&config).unwrap(),
            "asus-1",
            "kernel.bin",
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "http://10.3.10.192:2999/boot/sessions/asus-1/kernel.bin"
        );
    }

    #[test]
    fn http_boot_url_defaults_to_resolved_server_ip() {
        let mut config = ServerConfig {
            listen_addr: "0.0.0.0:2999".parse().unwrap(),
            ..ServerConfig::default()
        };
        config.network.interface = "lo".into();
        config.http_boot.public_base_url = None;

        let url = http_boot_url(
            http_boot_public_base_url(&config).unwrap(),
            "asus-1",
            "kernel.elf",
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:2999/boot/sessions/asus-1/kernel.elf"
        );
    }

    #[test]
    fn board_config_new_uboot_profile_supports_use_tftp() {
        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "demo".into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "echo on".into(),
                power_off_cmd: "echo off".into(),
            }),
            boot: BootConfig::Uboot(crate::config::UbootProfile {
                use_tftp: true,
                ..Default::default()
            }),
            network_identity: None,
            notes: None,
            disabled: false,
        };

        match board.boot {
            BootConfig::Uboot(profile) => assert!(profile.use_tftp),
            BootConfig::Pxe(_) => panic!("expected uboot"),
            BootConfig::UefiHttp(_) => panic!("expected uboot"),
        }
    }

    #[tokio::test]
    async fn virtual_device_list_reports_disabled_without_starting_qemu() {
        let app = test_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/virtual-devices")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let virtual_devices: crate::api::models::VirtualDevicesResponse =
            serde_json::from_slice(&body).unwrap();
        assert!(!virtual_devices.enabled);
        assert!(virtual_devices.devices.is_empty());
    }

    #[tokio::test]
    async fn update_board_allows_explicit_rename() {
        let app = test_router().await;
        let board = sample_board("demo-board");
        assert_eq!(
            create_board(&app, serde_json::to_value(&board).unwrap()).await,
            StatusCode::CREATED
        );

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/boards/demo-board")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "id": "demo-board-renamed",
                            "board_type": "rk3568",
                            "tags": ["lab"],
                            "serial": null,
                            "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                            "boot": { "kind": "pxe", "notes": "pxe" },
                            "notes": null,
                            "disabled": false
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let updated: BoardConfig = serde_json::from_slice(&body).unwrap();
        assert_eq!(updated.id, "demo-board-renamed");

        let boards_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/boards")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let boards_body = to_bytes(boards_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let boards: Vec<crate::api::models::AdminBoardSummary> =
            serde_json::from_slice(&boards_body).unwrap();
        assert!(boards[0].created_at.is_some() && boards[0].updated_at.is_some());
        let summary: serde_json::Value = serde_json::from_slice(&boards_body).unwrap();
        assert!(summary[0]["power_management"].get("power_on_cmd").is_none());
        assert!(summary[0].get("reset_command").is_none());
        assert_eq!(boards[0].id, "demo-board-renamed");
    }

    #[tokio::test]
    async fn serial_controller_excludes_concurrent_power_requests() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let board = sample_board("controlled");
        assert_eq!(
            create_board(&app, serde_json::to_value(&board).unwrap()).await,
            StatusCode::CREATED
        );
        let session = state
            .create_session(&board.board_type, &[], None)
            .await
            .unwrap();
        let controller = state.session_state(&session.id).await.unwrap();
        assert!(controller.try_set_serial_connected());
        assert!(!controller.try_set_serial_connected());
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/sessions/{}/board/power-off", session.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        controller.clear_serial_connected();
    }

    #[tokio::test]
    async fn delete_session_returns_accepted_and_marks_session_releasing() {
        let app = test_router().await;
        let mut board = sample_board("release-board");
        board.serial = None;
        board.power_management = PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: None,
            power_on_cmd: "printf power-on >/dev/null".into(),
            power_off_cmd: "sh -c 'sleep 1'".into(),
        });
        assert_eq!(
            create_board(&app, serde_json::to_value(&board).unwrap()).await,
            StatusCode::CREATED
        );

        let session_id = create_session(&app, "rk3568").await;
        let delete_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/sessions/{session_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(delete_response.status(), StatusCode::ACCEPTED);

        let mut state = SessionLifecycleState::Active;
        for _ in 0..10 {
            let session_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/v1/sessions/{session_id}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(session_response.status(), StatusCode::OK);
            let session_body = to_bytes(session_response.into_body(), usize::MAX)
                .await
                .unwrap();
            let detail: SessionDetailResponse = serde_json::from_slice(&session_body).unwrap();
            state = detail.session.state;
            if state == SessionLifecycleState::Releasing {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(state, SessionLifecycleState::Releasing);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn delete_session_keeps_zhongsheng_session_releasing_before_final_removal() {
        let app = test_router().await;
        let (relay_port, _relay_handle, server, _requests, stop_tx) = spawn_relay_test_server();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let mut board = sample_board("relay-release-board");
        board.serial = None;
        board.power_management =
            PowerManagementConfig::ZhongshengRelay(ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: relay_port,
                },
            });
        assert_eq!(
            create_board(&app, serde_json::to_value(&board).unwrap()).await,
            StatusCode::CREATED
        );

        let session_id = create_session(&app, "rk3568").await;

        let delete_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/sessions/{session_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(delete_response.status(), StatusCode::ACCEPTED);

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let session_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/sessions/{session_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(session_response.status(), StatusCode::OK);
        let session_body = to_bytes(session_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let detail: SessionDetailResponse = serde_json::from_slice(&session_body).unwrap();
        assert_eq!(detail.session.state, SessionLifecycleState::Releasing);

        let runtime_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/boards/relay-release-board/runtime-status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(runtime_response.status(), StatusCode::OK);
        let runtime_body = to_bytes(runtime_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let runtime: BoardRuntimeStatusResponse = serde_json::from_slice(&runtime_body).unwrap();
        assert_eq!(runtime.lease_state, BoardLeaseState::Releasing);
        assert_eq!(
            runtime.active_session_id.as_deref(),
            Some(session_id.as_str())
        );

        let zhongsheng_release_settle_delay = std::time::Duration::from_secs(10);
        tokio::time::sleep(zhongsheng_release_settle_delay + std::time::Duration::from_millis(300))
            .await;

        let session_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/sessions/{session_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(session_response.status(), StatusCode::NOT_FOUND);

        let runtime_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/boards/relay-release-board/runtime-status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(runtime_response.status(), StatusCode::OK);
        let runtime_body = to_bytes(runtime_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let runtime: BoardRuntimeStatusResponse = serde_json::from_slice(&runtime_body).unwrap();
        assert_eq!(runtime.lease_state, BoardLeaseState::Idle);
        assert!(runtime.active_session_id.is_none());

        let _ = stop_tx.send(());
        let _ = server.await.unwrap();
    }

    #[tokio::test]
    async fn renaming_dtb_updates_board_references_and_referenced_dtb_cannot_be_deleted() {
        let app = test_router().await;
        assert_eq!(
            upload_dtb(&app, "board.dtb", "dtb").await,
            StatusCode::CREATED
        );
        assert_eq!(
            create_board(
                &app,
                json!({
                    "id": "rk3568-dtb",
                    "board_type": "rk3568",
                    "tags": [],
                    "serial": null,
                    "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                    "boot": { "kind": "uboot", "use_tftp": true, "dtb_name": "board.dtb" },
                    "notes": null,
                    "disabled": false
                }),
            )
            .await,
            StatusCode::CREATED
        );

        let delete_referenced = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/admin/dtbs/board.dtb")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(delete_referenced.status(), StatusCode::CONFLICT);

        let rename_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/dtbs/board.dtb")
                    .header("X-Dtb-Name", "board-renamed.dtb")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rename_response.status(), StatusCode::OK);

        let board_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/admin/boards/rk3568-dtb")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let board_body = to_bytes(board_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let board: BoardConfig = serde_json::from_slice(&board_body).unwrap();
        match board.boot {
            BootConfig::Uboot(profile) => {
                assert_eq!(profile.dtb_name.as_deref(), Some("board-renamed.dtb"))
            }
            BootConfig::Pxe(_) => panic!("expected uboot"),
            BootConfig::UefiHttp(_) => panic!("expected uboot"),
        }
    }

    #[tokio::test]
    async fn disconnected_writer_finishes_inventory_publication_before_unlocking() {
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let guard = gate.clone().lock_owned().await;
        let (finish, pending) = tokio::sync::oneshot::channel();
        let (published, result) = tokio::sync::oneshot::channel();
        {
            let mut request = std::pin::pin!(super::commit_inventory(guard, async move {
                pending.await.unwrap();
                published.send(()).unwrap();
                Ok(())
            }));
            assert!(futures::poll!(&mut request).is_pending());
        }
        assert!(gate.try_lock().is_err());
        finish.send(()).unwrap();
        let _guard = gate.lock().await;
        result.await.unwrap();
    }

    #[tokio::test]
    async fn disabled_dtb_blocks_availability_without_disabling_the_board() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        assert!(upload_dtb(&app, "case.dtb", "dtb").await.is_success());
        assert!(
            create_board(
                &app,
                json!({
                    "id":"audit1", "board_type":"audit",
                    "power_management":{"kind":"manual"},
                    "boot":{"kind":"uboot","dtb_name":"case.dtb"}
                })
            )
            .await
            .is_success()
        );
        for disabled in [false, true, false] {
            state
                .dtb_store
                .set_disabled("case.dtb", disabled)
                .await
                .unwrap();
            let overview = super::get_admin_overview(axum::extract::State(state.clone()))
                .await
                .unwrap()
                .0;
            assert_eq!(overview.board_count_total, 1);
            assert_eq!(overview.board_count_available, usize::from(!disabled));
            assert_eq!(overview.board_types[0].available, usize::from(!disabled));
            let boards = state.board_summaries().await.unwrap();
            assert_eq!(boards[0].dtb_disabled, Some(disabled));
            assert!(!boards[0].disabled);
        }
        state.database.close().await;
        let boards = state.board_summaries().await.unwrap();
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].dtb_disabled, None);
        assert!(
            super::get_admin_overview(axum::extract::State(state))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn board_types_endpoint_returns_aggregated_counts() {
        let app = test_router().await;
        let board_a = json!({
            "id": "rk3568-01",
            "board_type": "rk3568",
            "tags": ["lab-a", "usbboot"],
            "serial": {
                "key": {
                    "kind": "usb_path",
                    "value": "/dev/serial/by-path/pci-0000:00:14.0-usb-0:10.4:1.0-port0"
                },
                "baud_rate": 115200
            },
            "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
            "boot": { "kind": "uboot", "use_tftp": false },
            "notes": null,
            "disabled": false
        });
        let board_b = json!({
            "id": "rk3568-02",
            "board_type": "rk3568",
            "tags": ["lab-b"],
            "serial": {
                "key": {
                    "kind": "serial_number",
                    "value": "BG02M9TR"
                },
                "baud_rate": 115200
            },
            "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
            "boot": { "kind": "uboot", "use_tftp": false },
            "notes": null,
            "disabled": false
        });

        assert_eq!(create_board(&app, board_a).await, StatusCode::CREATED);
        assert_eq!(create_board(&app, board_b).await, StatusCode::CREATED);

        let session_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "board_type": "rk3568",
                            "required_tags": [],
                            "client_name": "test",
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(session_response.status(), StatusCode::CREATED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/board-types")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value[0]["board_type"], "rk3568");
        assert_eq!(value[0]["total"], 2);
        // Both boards refer to the same legacy power channel.
        assert_eq!(value[0]["available"], 0);
        assert_eq!(value[0]["tags"], json!(["lab-a", "lab-b", "usbboot"]));
    }

    #[tokio::test]
    async fn http_boot_upload_file_and_public_download_use_session_file_path() {
        let app = test_router().await;
        assert_eq!(
            create_board(
                &app,
                serde_json::to_value(sample_httpboot_board("uefi-http-01")).unwrap()
            )
            .await,
            StatusCode::CREATED
        );
        let session_id = create_session(&app, "x86_64-uefi-http").await;

        let upload = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/http-boot/files"))
                    .header(
                        DEVICE_PROTOCOL_VERSION_HEADER,
                        DEVICE_PROTOCOL_VERSION.to_string(),
                    )
                    .header("X-File-Path", "kernel.bin")
                    .body(Body::from("kernel-image"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(upload.status(), StatusCode::CREATED);
        let upload_body = to_bytes(upload.into_body(), usize::MAX).await.unwrap();
        let uploaded: serde_json::Value = serde_json::from_slice(&upload_body).unwrap();
        assert_eq!(uploaded["filename"], "kernel.bin");
        assert_eq!(
            uploaded["relative_path"],
            format!("ostool/sessions/{session_id}/kernel.bin")
        );
        assert_eq!(
            uploaded["http_url"],
            format!("http://127.0.0.1:0/boot/sessions/{session_id}/kernel.bin")
        );

        let download_kernel = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/boot/sessions/{session_id}/kernel.bin"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(download_kernel.status(), StatusCode::OK);
        assert_eq!(download_kernel.headers()[header::CONTENT_LENGTH], "12");
        let kernel_body = to_bytes(download_kernel.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(kernel_body.as_ref(), b"kernel-image");

        let range_kernel = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/boot/sessions/{session_id}/kernel.bin"))
                    .header(header::RANGE, "bytes=0-5")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(range_kernel.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            range_kernel.headers()[header::CONTENT_RANGE],
            "bytes 0-5/12"
        );
        let range_body = to_bytes(range_kernel.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(range_body.as_ref(), b"kernel");

        let delete_session = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/sessions/{session_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(delete_session.status(), StatusCode::ACCEPTED);

        let download_after_release = app
            .oneshot(
                Request::builder()
                    .uri(format!("/boot/sessions/{session_id}/kernel.bin"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(download_after_release.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn httpboot_payload_matrix_accepts_opaque_future_arch_bytes() {
        for (with_initramfs, with_cmdline) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let (app, state) = test_router_and_state_with_config(|_| {}).await;
            let board_id = format!("payload-{with_initramfs}-{with_cmdline}");
            assert_eq!(
                create_board(
                    &app,
                    serde_json::to_value(sample_httpboot_board(&board_id)).unwrap()
                )
                .await,
                StatusCode::CREATED
            );
            let session_id = create_session(&app, "x86_64-uefi-http").await;
            if with_initramfs {
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("PUT")
                            .uri(format!("/api/v1/sessions/{session_id}/http-boot/files"))
                            .header(
                                DEVICE_PROTOCOL_VERSION_HEADER,
                                DEVICE_PROTOCOL_VERSION.to_string(),
                            )
                            .header("X-File-Path", "initramfs.cpio")
                            .body(Body::from("future initramfs"))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::CREATED);
            }
            let mut request = Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/sessions/{session_id}/http-boot/kernel"))
                .header(
                    DEVICE_PROTOCOL_VERSION_HEADER,
                    DEVICE_PROTOCOL_VERSION.to_string(),
                )
                .header("X-HttpBoot-Remote-Name", "future.image");
            if with_initramfs {
                request = request.header("X-HttpBoot-Initramfs-Path", "initramfs.cpio");
            }
            if with_cmdline {
                request = request.header("X-HttpBoot-Cmdline", "console=ttyS0");
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::from("not an ELF; future ISA")).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
            let session = state.session_state(&session_id).await.unwrap();
            let command = session.boot_command().await.unwrap();
            assert_eq!(command.initramfs.is_some(), with_initramfs);
            assert_eq!(
                command.cmdline.as_deref(),
                with_cmdline.then_some("console=ttyS0")
            );
            assert_eq!(
                command.kernel_path,
                format!("/boot/sessions/{session_id}/future.image")
            );
            let stored = state
                .tftp_manager
                .read()
                .await
                .get_session_file(&session_id, "future.image")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                tokio::fs::read(stored.disk_path).await.unwrap(),
                b"not an ELF; future ISA"
            );
        }
    }

    #[tokio::test]
    async fn httpboot_version_gate_precedes_body_and_file_side_effects() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        assert_eq!(
            create_board(
                &app,
                serde_json::to_value(sample_httpboot_board("version-gate")).unwrap()
            )
            .await,
            StatusCode::CREATED
        );
        let session_id = create_session(&app, "x86_64-uefi-http").await;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/http-boot/kernel"))
                    .header("X-HttpBoot-Remote-Name", "kernel.elf")
                    .body(Body::from("must not be read"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            json!({
                "code": "unsupported_protocol",
                "message": "axloader protocol 7 is required"
            })
        );
        let session = state.session_state(&session_id).await.unwrap();
        assert!(session.boot_command().await.is_none());
        assert!(!session.is_stop_requested());
        assert!(
            state
                .tftp_manager
                .read()
                .await
                .list_session_files(&session_id)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn obsolete_loader_routes_do_not_exist() {
        let app = test_router().await;
        for (method, uri) in [
            ("POST", "/api/v1/loaders/poll"),
            ("POST", "/api/v1/loaders/status"),
            ("POST", "/api/v1/loaders/ota-status"),
            (
                "GET",
                "/api/v1/loader-updates/01234567-89ab-cdef-0123-456789abcdef/image",
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        }
    }

    #[tokio::test]
    async fn session_file_endpoints_support_nested_paths() {
        let app = test_router().await;
        assert_eq!(
            create_board(
                &app,
                serde_json::to_value(sample_board("nested-files")).unwrap()
            )
            .await,
            StatusCode::CREATED
        );
        let session_id = create_session(&app, "rk3568").await;

        let upload = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/files"))
                    .header("X-File-Path", "boot/Image")
                    .body(Body::from("kernel-image"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(upload.status(), StatusCode::CREATED);
        let upload_body = to_bytes(upload.into_body(), usize::MAX).await.unwrap();
        let uploaded: serde_json::Value = serde_json::from_slice(&upload_body).unwrap();
        assert_eq!(uploaded["filename"], "Image");
        assert_eq!(
            uploaded["relative_path"],
            format!("ostool/sessions/{session_id}/boot/Image")
        );
        assert_eq!(
            uploaded["tftp_url"],
            format!("tftp://127.0.0.1/ostool/sessions/{session_id}/boot/Image")
        );

        let get_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/sessions/{session_id}/files/boot/Image"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_response.status(), StatusCode::OK);

        let delete_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/sessions/{session_id}/files/boot/Image"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(delete_response.status(), StatusCode::NO_CONTENT);

        let missing_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/sessions/{session_id}/files/boot/Image"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn shared_session_http_works_without_tftp_and_expires_with_session() {
        let app = test_router_with_config(|config| {
            let TftpConfig::Builtin(tftp) = &mut config.tftp else {
                panic!("expected builtin TFTP test configuration");
            };
            tftp.enabled = false;
        })
        .await;
        let mut board = sample_board("shared-http");
        let BootConfig::Uboot(profile) = &mut board.boot else {
            panic!("expected U-Boot board");
        };
        profile.use_tftp = false;
        assert_eq!(create_board(&app, board).await, StatusCode::CREATED);
        let session_id = create_session(&app, "rk3568").await;

        let profile_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/sessions/{session_id}/boot-profile"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(profile_response.status(), StatusCode::OK);
        let profile_body = to_bytes(profile_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let profile: BootProfileResponse = serde_json::from_slice(&profile_body).unwrap();
        assert_eq!(profile.server_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(
            profile.http_base_url.unwrap().as_str(),
            "http://127.0.0.1:0/"
        );

        let relative_path = "tools/network/probe script.sh";
        let upload = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/files"))
                    .header("X-File-Path", relative_path)
                    .body(Body::from("0123456789"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(upload.status(), StatusCode::CREATED);
        let upload_body = to_bytes(upload.into_body(), usize::MAX).await.unwrap();
        let uploaded: SharedSessionFileResponse = serde_json::from_slice(&upload_body).unwrap();
        assert_eq!(uploaded.filename, "probe script.sh");
        assert_eq!(
            uploaded.relative_path,
            format!("ostool/sessions/{session_id}/{relative_path}")
        );
        assert_eq!(uploaded.tftp_url, None);
        let http_url = uploaded.http_url.unwrap();
        assert_eq!(
            http_url.as_str(),
            format!(
                "http://127.0.0.1:0/share/sessions/{session_id}/tools/network/probe%20script.sh"
            )
        );

        let download_path = format!("/share/sessions/{session_id}/tools/network/probe%20script.sh");
        let download = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&download_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(download.status(), StatusCode::OK);
        let body = to_bytes(download.into_body(), usize::MAX).await.unwrap();
        assert_eq!(body.as_ref(), b"0123456789");

        let range = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&download_path)
                    .header(header::RANGE, "bytes=2-5")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(range.headers()[header::CONTENT_RANGE], "bytes 2-5/10");
        let body = to_bytes(range.into_body(), usize::MAX).await.unwrap();
        assert_eq!(body.as_ref(), b"2345");

        let escape = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/files"))
                    .header("X-File-Path", "../escape.sh")
                    .body(Body::from("escape"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(escape.status(), StatusCode::BAD_REQUEST);

        let release = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/sessions/{session_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(release.status(), StatusCode::ACCEPTED);

        let expired = app
            .oneshot(
                Request::builder()
                    .uri(download_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(expired.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn boot_profile_returns_static_uboot_network_with_resolved_fallbacks() {
        let app = test_router().await;
        assert_eq!(
            create_board(
                &app,
                json!({
                    "id": "static-profile",
                    "board_type": "rk3568",
                    "tags": [],
                    "serial": null,
                    "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                    "boot": {
                        "kind": "uboot",
                        "use_tftp": true,
                        "network_mode": "static_ip",
                        "board_ip": "192.168.10.20",
                        "server_ip": "192.168.10.2",
                        "netmask": "255.255.255.0",
                        "gatewayip": "192.168.10.1"
                    },
                    "notes": null,
                    "disabled": false
                }),
            )
            .await,
            StatusCode::CREATED
        );
        let session_id = create_session(&app, "rk3568").await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/sessions/{session_id}/boot-profile"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "response body: {}",
            String::from_utf8_lossy(&body)
        );
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(value["boot"]["network_mode"], "static_ip");
        assert_eq!(value["boot"]["board_ip"], "192.168.10.20");
        assert_eq!(value["boot"]["server_ip"], "192.168.10.2");
        assert_eq!(value["boot"]["netmask"], "255.255.255.0");
        assert_eq!(value["boot"]["gatewayip"], "192.168.10.1");
        assert_eq!(value["server_ip"], "192.168.10.2");
        assert_eq!(value["netmask"], "255.255.255.0");
    }

    #[test]
    fn boot_profile_fills_static_uboot_network_from_resolved_server_network() {
        let boot = BootConfig::Uboot(crate::config::UbootProfile {
            use_tftp: true,
            network_mode: UbootNetworkMode::StaticIp,
            board_ip: Some("192.168.10.20".into()),
            ..Default::default()
        });
        let resolved = ResolvedNetwork {
            interface: Some("eth0".into()),
            server_ip: Some("192.168.10.2".into()),
            netmask: Some("255.255.255.0".into()),
        };

        let BootConfig::Uboot(profile) = boot_profile_with_resolved_network(boot, Some(&resolved))
        else {
            panic!("expected uboot profile");
        };

        assert_eq!(profile.server_ip.as_deref(), Some("192.168.10.2"));
        assert_eq!(profile.netmask.as_deref(), Some("255.255.255.0"));
    }

    #[test]
    fn normalize_board_upsert_request_trims_uboot_load_addresses() {
        let request = AdminBoardUpsertRequest {
            allow_instant_use: false,
            reset_command: None,
            id: Some("demo".into()),
            board_type: "demo".into(),
            tags: vec![],
            network_identity: None,
            notes: None,
            disabled: false,
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "echo on".into(),
                power_off_cmd: "echo off".into(),
            }),
            boot: BootConfig::Uboot(crate::config::UbootProfile {
                kernel_load_addr: Some(" 0x80200000 ".into()),
                fit_load_addr: Some(" ".into()),
                bootm_addr: Some(" 0x82200000 ".into()),
                ..Default::default()
            }),
        };

        let request = super::normalize_board_upsert_request(request).unwrap();
        let BootConfig::Uboot(profile) = request.boot else {
            panic!("expected uboot profile");
        };

        assert_eq!(profile.kernel_load_addr.as_deref(), Some("0x80200000"));
        assert_eq!(profile.fit_load_addr, None);
        assert_eq!(profile.bootm_addr.as_deref(), Some("0x82200000"));
    }

    #[tokio::test]
    async fn legacy_slot_file_route_is_removed() {
        let app = test_router().await;
        assert_eq!(
            create_board(
                &app,
                serde_json::to_value(sample_board("legacy-files")).unwrap()
            )
            .await,
            StatusCode::CREATED
        );
        let session_id = create_session(&app, "rk3568").await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/files/kernel"))
                    .body(Body::from("legacy"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn create_session_allocates_requested_board_id() {
        let app = test_router().await;
        for board_id in ["demo-01", "demo-02"] {
            let mut board = sample_board(board_id);
            board.board_type = "demo".to_string();
            assert_eq!(
                create_board(&app, serde_json::to_value(board).unwrap()).await,
                StatusCode::CREATED
            );
        }

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sessions")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "board_type": "demo",
                            "board_id": " demo-02 ",
                            "required_tags": [],
                            "client_name": "test",
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["board_id"], "demo-02");
    }

    #[tokio::test]
    async fn loader_image_routes_validate_size_and_delete_unreferenced_image() {
        let (app, _) = test_router_and_state_with_config(|_| {}).await;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/loader-images")
                    .header(header::CONTENT_LENGTH, 0)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(error["code"], "bad_request");
        assert_eq!(error["message"], "empty OTA image");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/loader-images")
                    .header(header::CONTENT_LENGTH, crate::ota::MAX_IMAGE_BYTES + 1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/admin/loader-images/not-a-digest")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        for (declared_length, version) in [(1, "v1".to_owned()), (4, "x".repeat(97))] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/loader-images")
                        .header(header::CONTENT_LENGTH, declared_length)
                        .header("X-Image-Version", version)
                        .body(Body::from("data"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }

        let image = b"opaque loader image".to_vec();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/loader-images")
                    .header(header::CONTENT_LENGTH, image.len())
                    .body(Body::from(image))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let uploaded: crate::ota::Image =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let delete = || {
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/admin/loader-images/{}", uploaded.sha256))
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(
            app.clone().oneshot(delete()).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.oneshot(delete()).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
}
