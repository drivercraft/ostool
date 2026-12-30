use std::collections::BTreeMap;

use axum::{
    Router,
    extract::State,
    routing::{get, post},
};
use ostool_service::persistence::boards::BoardVersion;
use url::Url;

use crate::{
    api::{
        error::ApiError,
        models::{
            AdminServerConfigResponse, AdminTftpConfigResponse, AdminTftpConfigUpdateRequest,
            AdminTftpStatusResponse, BootProfileResponse, CreateSessionRequestWithBoardId,
            SharedSessionFileResponse, UpdateServerConfigRequest,
        },
    },
    config::{BoardConfig, BootConfig, ServerConfig, TftpConfig, UbootNetworkMode},
    state::AppState,
    static_assets::{serve_admin_asset, serve_page},
    tftp::files::TftpFileRef,
};

pub(crate) use ostool_service::api::router::{append_url_path, board_id_for_mac};
use ostool_service::api::router::{
    ensure_unique_serial_ports, get_tftp_status, notify_admin_changes, resolved_board_network,
};

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .merge(ostool_service::api::router::shared_routes())
        .merge(ostool_service::api::router::virtual_routes())
        .merge(super::site::routes())
        .merge(super::documents::routes())
        .merge(crate::serial::uboot::routes())
        .merge(crate::serial::commands::routes())
        .merge(super::auth::routes())
        .merge(super::users::routes())
        .merge(super::rentals::routes())
        .merge(super::account::routes())
        .merge(crate::audit::routes())
        .route("/api/v1/admin/dashboard", get(crate::dashboard::get))
        .merge(super::ota::routes())
        .merge(crate::device_security::routes())
        .route("/device-files/{id}", get(crate::device_security::download))
        .route("/api/v1/admin/live", get(crate::admin_events::live))
        .route("/api/v1/admin/events", get(crate::admin_events::subscribe))
        .route("/", get(serve_page))
        .route("/admin", get(serve_page))
        .route("/admin/", get(serve_page))
        .route("/admin/assets/{*path}", get(serve_admin_asset))
        .route("/admin/{*path}", get(serve_page))
        .route("/qcl", get(serve_page))
        .route("/qcl/", get(serve_page))
        .route("/qcl/assets/{*path}", get(serve_admin_asset))
        .route("/assets/{*path}", get(serve_admin_asset))
        .route("/qcl/{*path}", get(serve_page))
        .route("/register", get(serve_page))
        .route("/rental-request", get(serve_page))
        .route("/password-reset", get(serve_page))
        .route("/account", get(serve_page))
        .route("/account/{*path}", get(serve_page))
        .route("/login", get(serve_page))
        .route("/login/", get(serve_page))
        .route("/login/{*path}", get(serve_page))
        .route("/devices", get(serve_page))
        .route("/devices/{*path}", get(serve_page))
        .route("/docs", get(serve_page))
        .route("/docs/{*path}", get(serve_page))
        .route("/legal/terms", get(serve_page))
        .route("/legal/privacy", get(serve_page))
        .route("/about", get(serve_page))
        .route("/about/{*path}", get(serve_page))
        .fallback(crate::static_assets::serve_not_found)
        .route(
            "/api/v1/admin/tftp",
            get(get_tftp_config).put(update_tftp_config),
        )
        .route("/api/v1/admin/tftp/reconcile", post(reconcile_tftp))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            notify_admin_changes::<AppState>,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            super::auth::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::security::web::gate,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::audit::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::security::web::transport,
        ))
        .with_state(state)
}

#[async_trait::async_trait]
impl ostool_service::api::router::BoardHost for AppState {
    async fn capabilities(&self) -> serde_json::Value {
        serde_json::json!(self.config.read().await.capabilities())
    }
    type Actor = super::auth::CurrentUser;
    async fn visible_jobs(
        &self,
        actor: Option<Self::Actor>,
        mut jobs: Vec<ostool_core::job::Snapshot>,
    ) -> Result<Vec<ostool_core::job::Snapshot>, ApiError> {
        if !self.config.read().await.edition.is_public() {
            return Ok(jobs);
        }
        let super::auth::CurrentUser(user) =
            actor.ok_or_else(|| ApiError::unauthorized("请登录后继续操作"))?;
        if user.is_admin
            || crate::security::permissions::access(&self.database, &user)
                .await?
                .allows("system.admin")
        {
            return Ok(jobs);
        }
        let sessions = jobs
            .iter()
            .map(|j| j.session_id.as_str())
            .collect::<Vec<_>>();
        let owned = self.database.owned_job_sessions(user.id, sessions).await?;
        jobs.retain(|job| owned.contains(&job.session_id));
        Ok(jobs)
    }
    async fn allowed_boards(
        &self,
        actor: Option<Self::Actor>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, ApiError> {
        let allowed = match actor {
            Some(super::auth::CurrentUser(user)) if !user.is_admin => {
                Some(super::rentals::active(self, user.id).await?)
            }
            _ => None,
        };
        Ok(allowed.map(|m| m.into_keys().collect()))
    }
    async fn admission(
        &self,
        credential: Option<Self::Credential>,
        request: &CreateSessionRequestWithBoardId,
    ) -> Result<Option<Box<dyn ostool_service::persistence::leases::Admission>>, ApiError> {
        let access = match credential {
            Some(crate::security::web::CurrentCredential(credential)) => {
                let rentals = if credential.user.is_admin {
                    None
                } else {
                    Some(super::rentals::active(self, credential.user.id).await?)
                };
                if rentals.as_ref().is_some_and(|active| {
                    active.is_empty()
                        || request
                            .board_id
                            .as_deref()
                            .is_some_and(|id| !active.contains_key(id.trim()))
                }) {
                    return Err(ApiError::forbidden(
                        "当前时间没有已通过的租赁，请先申请开发板的可用时段",
                    ));
                }
                Some(Box::new(crate::persistence::SessionAccess {
                    credential,
                    rentals,
                })
                    as Box<dyn ostool_service::persistence::leases::Admission>)
            }
            None if self.config.read().await.edition.is_public() => {
                return Err(ApiError::unauthorized("登录已失效"));
            }
            None => None,
        };
        Ok(access)
    }
    async fn boot_profile(&self, board: BoardConfig) -> Result<BootProfileResponse, ApiError> {
        let mut boot = board.boot;
        match &mut boot {
            BootConfig::UefiHttp(profile) => {
                profile.serial_parameters = None;
                profile.dtb_name = None;
            }
            BootConfig::Uboot(profile) => {
                profile.server_ip = None;
                profile.board_ip = None;
                profile.netmask = None;
                profile.gatewayip = None;
                profile.network_mode = UbootNetworkMode::Dhcp;
            }
            BootConfig::Pxe(profile) => profile.notes = None,
        }
        let config = self.config.read().await;
        Ok(BootProfileResponse {
            boot,
            server_ip: None,
            netmask: None,
            interface: None,
            http_base_url: Some(http_boot_public_base_url(&config)?),
            server_side_operations: true,
        })
    }
    async fn network_interface(&self) -> String {
        self.config.read().await.network.interface.clone()
    }
    fn security_changed(&self) {
        self.security_revision
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.admin_events.invalidate(&["security_revision"]);
    }
    async fn tftp_network(
        &self,
        board: &BoardConfig,
    ) -> Result<(Option<String>, Option<String>), ApiError> {
        if self.config.read().await.edition.is_public() {
            return Ok((None, None));
        }
        let network = resolved_board_network(self, board).await?;
        Ok((
            network.as_ref().and_then(|n| n.server_ip.clone()),
            network.and_then(|n| n.netmask),
        ))
    }
    async fn server_config(&self) -> AdminServerConfigResponse {
        let config = self.config.read().await;
        ostool_service::api::router::server_config_response(
            &config,
            Some(config.audit.retention_days.unwrap_or(0)),
            self.settings_revision
                .load(std::sync::atomic::Ordering::Acquire),
        )
    }
    async fn save_settings(
        &self,
        request: UpdateServerConfigRequest,
        actor: Option<Self::Actor>,
    ) -> Result<AdminServerConfigResponse, ApiError> {
        let audit = if let Some(actor) = actor {
            crate::security::permissions::access(&self.database, &actor.0)
                .await?
                .allows("audits.manage")
        } else {
            false
        };
        self.update_runtime_settings(
            request.network,
            request.upload_limits,
            request.audit_retention_days,
            request.expected_revision,
            audit,
        )
        .await
    }
    async fn force_end(
        &self,
        id: &str,
        target: Option<(&str, &BoardVersion)>,
    ) -> Result<Option<BoardVersion>, ApiError> {
        if let Some((snapshot, version)) = self.force_end_owned_session(id, target).await? {
            self.rental_changed.notify_one();
            crate::audit::system_event(
                self,
                "session.force_ended",
                "管理员强制结束会话，设备已禁用",
                "sessions",
                Some(id),
                true,
                serde_json::json!({"board_id":snapshot.board_id,"hardware_cleanup_confirmed":false}),
            )
            .await;
            return Ok(Some(version));
        }
        Ok(None)
    }
    async fn attach_owners(
        &self,
        sessions: &mut [super::models::AdminSession],
    ) -> Result<(), ApiError> {
        self.database.attach_session_owners(sessions).await
    }
    fn board_deleted(&self) {
        self.rental_changed.notify_one();
    }
    async fn authorize_force_delete(&self, actor: Option<Self::Actor>) -> Result<(), ApiError> {
        if self.config.read().await.edition.is_public() {
            let super::auth::CurrentUser(user) =
                actor.ok_or_else(|| ApiError::unauthorized("请先登录管理后台"))?;
            let access = crate::security::permissions::access(&self.database, &user).await?;
            if !access.allows("sessions.manage") || !access.allows("rentals.manage") {
                return Err(ApiError::forbidden(
                    "强制删除开发板还需要会话管理和租赁管理权限",
                ));
            }
        }
        Ok(())
    }
    async fn delete_board_record(
        &self,
        board_id: &str,
        force: bool,
        expected: &BoardVersion,
    ) -> Result<(), ApiError> {
        let public = self.config.read().await.edition.is_public();
        self.database
            .delete_board_record(board_id, force, public, expected)
            .await
    }

    async fn validate_edit(
        &self,
        board: &mut BoardConfig,
        previous: Option<&str>,
    ) -> Result<(), ApiError> {
        if let Some(id) = previous
            && id != board.id
        {
            super::rentals::protect_board(self, id).await?;
        }
        if !board.disabled && matches!(board.boot, BootConfig::Uboot(_)) && board.serial.is_none() {
            return Err(ApiError::bad_request(
                "启用 U-Boot 开发板前必须配置串口；未完成配置可先禁用保存",
            ));
        }
        if !board.disabled
            && matches!(board.boot, BootConfig::UefiHttp(_))
            && self.config.read().await.http_boot_requires_connection()
        {
            // A rename changes the encryption context; credentials must be provisioned
            // for the new ID before enabling it.
            let Some(board_id) = previous else {
                board.disabled = true;
                return Ok(());
            };
            if board.id != board_id {
                return Err(ApiError::bad_request(
                    "重命名 HTTPboot 开发板时请先禁用保存，再为新 ID 配置设备连接后启用",
                ));
            }
            if self
                .database
                .connection_info(&board.id)
                .await?
                .is_none_or(|v| !v.configured)
            {
                return Err(ApiError::bad_request(
                    "未配置设备地址，且服务器未启用 UDP 自动发现；请在编辑页“设备认证”中保存设备 HTTP/HTTPS 地址，或由管理员启用 UDP 自动发现后再启用开发板",
                ));
            }
            if let Err(error) = crate::device_security::connection(self, &board.id).await {
                log::warn!(
                    "cannot enable board {}: device connection is unusable: {error:#}",
                    board.id
                );
                return Err(ApiError::bad_request(
                    "设备连接配置不可用；请检查编辑页的设备地址、CA 证书及部署凭据密钥，详细原因见服务器日志",
                ));
            }
        }

        Ok(())
    }
    fn validate_ports(
        boards: &BTreeMap<String, BoardConfig>,
        candidate: &BoardConfig,
        previous: Option<&str>,
    ) -> Result<(), ApiError> {
        ensure_unique_serial_ports(boards, candidate, previous)
    }
}
async fn get_tftp_config(
    State(state): State<AppState>,
) -> Result<axum::Json<AdminTftpConfigResponse>, ApiError> {
    let (mut saved, revision) = state
        .database
        .record_with_revision::<ostool_service::state::StoredSettings>("settings")
        .await?
        .ok_or_else(|| ApiError::internal("settings missing"))?;
    saved.tftp.normalize_paths(&state.config_path)?;
    let active = state.config.read().await.tftp.clone();
    Ok(axum::Json(tftp_config_response(
        saved.tftp, active, revision,
    )))
}

async fn update_tftp_config(
    State(state): State<AppState>,
    axum::Json(request): axum::Json<AdminTftpConfigUpdateRequest>,
) -> Result<axum::Json<AdminTftpConfigResponse>, ApiError> {
    // A disconnected client must not interrupt publication after commit.
    tokio::spawn(save_tftp_config(state, request))
        .await
        .map_err(anyhow::Error::from)?
}

async fn save_tftp_config(
    state: AppState,
    request: AdminTftpConfigUpdateRequest,
) -> Result<axum::Json<AdminTftpConfigResponse>, ApiError> {
    let AdminTftpConfigUpdateRequest {
        mut tftp,
        expected_revision,
    } = request;
    let edition = state.config.read().await.edition;
    tftp.normalize_paths(&state.config_path)
        .and_then(|_| crate::config::validate_tftp(&tftp, edition))
        .map_err(|err| ApiError::bad_request(err.to_string()))?;
    validate_storage_path(tftp.root_dir()).await?;

    let (active, revision) = {
        let _inventory = state.board_inventory_gate.lock().await;
        let config = state.config.write().await;
        let (tx, revision) = state
            .database
            .stage_settings(expected_revision, |settings| settings.tftp = tftp.clone())
            .await?;
        tx.commit().await?;
        state
            .settings_revision
            .store(revision, std::sync::atomic::Ordering::Release);
        (config.tftp.clone(), revision)
    };
    state.admin_events.invalidate(&["server", "tftp"]);
    Ok(axum::Json(tftp_config_response(tftp, active, revision)))
}

// Saving a future directory must never create files. The actual write probe runs at startup.
async fn validate_storage_path(root: &std::path::Path) -> Result<(), ApiError> {
    let base = root.join("ostool");
    for path in [base.join(".incoming"), base.join("sessions")] {
        match tokio::fs::metadata(path).await {
            Ok(meta) if meta.is_dir() && !meta.permissions().readonly() => (),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
            _ => {
                return Err(ApiError::bad_request(
                    "TFTP 存储目录不可用，请检查目录权限和 systemd 的 ReadWritePaths 设置",
                ));
            }
        }
    }
    Ok(())
}

fn tftp_config_response(
    tftp: TftpConfig,
    active_tftp: TftpConfig,
    revision: i64,
) -> AdminTftpConfigResponse {
    AdminTftpConfigResponse {
        restart_required: tftp != active_tftp,
        tftp,
        active_tftp,
        revision,
    }
}

async fn reconcile_tftp(
    State(state): State<AppState>,
) -> Result<axum::Json<AdminTftpStatusResponse>, ApiError> {
    let axum::Json(config) = get_tftp_config(State(state.clone())).await?;
    if config.restart_required {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "tftp_restart_required",
            "请先重启 ostool 服务以应用已保存的 TFTP 配置",
        ));
    }
    state
        .tftp_manager
        .reconcile()
        .await
        .map_err(|err| ApiError::service_unavailable(format!("failed to reconcile TFTP: {err}")))?;
    state.admin_events.invalidate(&["tftp_status"]);
    get_tftp_status(State(state)).await
}

#[async_trait::async_trait]
impl ostool_service::api::router::SerialHost for AppState {
    fn managed(&self) -> Option<&dyn ostool_service::serial::ManagedSerial> {
        Some(self)
    }
    async fn wait_for_revocation(&self, c: Self::Credential) {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            if !self.database.credential_active(&c.0).await.unwrap_or(false) {
                return;
            }
        }
    }
}

#[async_trait::async_trait]
impl ostool_service::api::router::FileHost for AppState {
    async fn boot_enabled(&self) -> bool {
        self.config.read().await.http_boot.enabled
    }
    fn redact_details(&self) -> bool {
        true
    }
    async fn describe(
        &self,
        _sid: &str,
        file: TftpFileRef,
    ) -> Result<SharedSessionFileResponse, ApiError> {
        file_response(self, file).await
    }
}
async fn file_response(
    state: &AppState,
    file: TftpFileRef,
) -> Result<SharedSessionFileResponse, ApiError> {
    let http_url = shared_http_url(state, &file.relative_path).await?;
    let config = state.config.read().await.clone();
    let tftp_url = if !config.edition.is_public() && config.tftp.enabled() {
        let sid = file
            .relative_path
            .strip_prefix("ostool/sessions/")
            .and_then(|path| path.split('/').next())
            .ok_or_else(|| ApiError::service_unavailable("invalid stored session file path"))?;
        let board = state
            .session_board(sid)
            .await
            .ok_or_else(|| ApiError::not_found("session board not found"))?;
        if let Some(ip) = resolved_board_network(state, &board)
            .await?
            .and_then(|network| network.server_ip)
        {
            let mut url = Url::parse(&format!("tftp://{ip}/"))
                .map_err(|error| ApiError::internal(error.to_string()))?;
            if let TftpConfig::Builtin(tftp) = &config.tftp
                && tftp.bind_addr.port() != 69
            {
                url.set_port(Some(tftp.bind_addr.port()))
                    .map_err(|_| ApiError::internal("invalid TFTP port"))?;
            }
            append_url_path(&mut url, &[], &file.relative_path)?;
            Some(url)
        } else {
            None
        }
    } else {
        None
    };
    Ok(SharedSessionFileResponse::from_file(
        file,
        tftp_url,
        Some(http_url),
    ))
}

pub(crate) fn http_boot_public_base_url(config: &ServerConfig) -> Result<Url, ApiError> {
    if !config.edition.is_public() {
        return Url::parse(
            config
                .auth
                .public_base_url
                .as_deref()
                .unwrap_or("http://127.0.0.1:2999"),
        )
        .map_err(|_| ApiError::service_unavailable("服务访问地址无效"));
    }
    config
        .auth
        .public_url()
        .map_err(|_| ApiError::service_unavailable("服务访问地址未配置或无效"))
}

async fn shared_http_url(state: &AppState, stored_relative_path: &str) -> Result<Url, ApiError> {
    let relative_path = stored_relative_path
        .split_once("/sessions/")
        .map(|(_, relative)| relative)
        .ok_or_else(|| ApiError::service_unavailable("invalid stored session file path"))?;
    let mut url = http_boot_public_base_url(&*state.config.read().await)?;
    append_url_path(&mut url, &["share", "sessions"], relative_path)?;
    Ok(url)
}

#[async_trait::async_trait]
impl ostool_service::admin_events::EventSource for AppState {
    async fn dashboard(&self) -> Result<serde_json::Value, ApiError> {
        Ok(crate::dashboard::projection(self).await)
    }
}

#[cfg(test)]
mod tests {
    use super::ensure_unique_serial_ports;
    use axum::{
        Json,
        extract::{Path, State},
    };
    use ostool_service::runtime::SessionHost as _;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use httpboot_protocol::{DEVICE_PROTOCOL_VERSION, DEVICE_PROTOCOL_VERSION_HEADER};
    #[cfg(unix)]
    use ostool_core::relay_test::{spawn_relay_test_server, spawn_relay_test_server_rejecting};
    use serde::Serialize;
    use serde_json::json;
    use tempfile::tempdir;
    use tower::util::ServiceExt;

    use super::http_boot_public_base_url;
    use crate::{
        api::models::{
            AdminBoardUpsertRequest, BoardRuntimeStatusResponse, BootProfileResponse,
            CreateSessionRequestWithBoardId, SessionCreatedResponse, SharedSessionFileResponse,
        },
        config::{
            BoardConfig, BootConfig, BuiltinTftpConfig, CustomPowerManagement,
            PowerManagementConfig, SerialConfig, SerialPortKey, SerialPortKeyKind, ServerConfig,
            TftpConfig, UefiHttpProfile, UploadLimitsConfig, ZhongshengRelayPowerManagement,
        },
        state::BoardLeaseState,
        static_assets::first_asset_path,
        test_support::build_test_app_state as build_app_state,
        tftp::service::{TftpManager, build_tftp_manager},
    };
    use ostool_service::api::router::DTB_UPLOAD_MAX_MIB;
    use ostool_service::api::router::mib_to_bytes;

    fn test_server_config(root: &std::path::Path) -> ServerConfig {
        ServerConfig {
            security: Default::default(),
            audit: Default::default(),
            edition: crate::config::Edition::Local,
            database: crate::config::DatabaseConfig::default(),
            auth: crate::config::AuthConfig::default(),
            runtime: ostool_service::RuntimeConfig {
                listen_addr: "127.0.0.1:0".parse().unwrap(),
                network_test: crate::config::NetworkTestConfig::default(),
                data_dir: root.join("data"),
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
            },
        }
    }

    #[tokio::test]
    async fn unbound_power_action_requires_neither_board_nor_mac() {
        for (app, state) in contract_runtimes().await {
            let path = state.data_dir.join("power-presets.json");
            let preset = json!({"power_on_cmd":"true","power_off_cmd":"true"});
            let request = json!({
                "request_id":"unbound-regression", "action":"on",
                "power_management":{"kind":"custom","power_on_cmd":"true","power_off_cmd":"true"}
            });
            assert_eq!(
                post_power(&app, request.clone()).await.status(),
                StatusCode::BAD_REQUEST
            );
            tokio::fs::write(path, json!([preset]).to_string())
                .await
                .unwrap();
            let response = post_power(&app, request).await;
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            assert!(state.boards.read().await.is_empty());
            assert!(state.sessions.read().await.is_empty());
        }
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
        for (app, state) in contract_runtimes().await {
            let path = state.data_dir.join("power-count");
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
    }

    #[tokio::test]
    async fn unbound_power_rejects_busy_board() {
        for (app, state) in contract_runtimes().await {
            let board = json!({
                "id":"busy", "board_type":"test", "tags":[], "disabled":false,
                "serial":null, "notes":null, "network_identity":null,
                "boot":{"kind":"pxe","notes":null},
                "power_management":{"kind":"custom","power_on_cmd":"true","power_off_cmd":"true"}
            });
            assert_eq!(create_board(&app, board.clone()).await, StatusCode::CREATED);
            let session_id = create_session(&app, "test").await;
            for action in ["on", "off"] {
                let request = json!({
                    "request_id":action, "action":action, "power_management":board["power_management"]
                });
                assert_eq!(
                    post_power(&app, request).await.status(),
                    StatusCode::CONFLICT
                );
            }
            tokio::fs::write(
                state.data_dir.join("power-presets.json"),
                json!([{"power_on_cmd":"echo on","power_off_cmd":"echo off"}]).to_string(),
            )
            .await
            .unwrap();
            let request = json!({
                "request_id":"different", "action":"on",
                "power_management":{"kind":"custom","power_on_cmd":"echo on","power_off_cmd":"echo off"}
            });
            let different_command = post_power(&app, request).await;
            assert_eq!(different_command.status(), StatusCode::CONFLICT);
            assert_eq!(state.get_session(&session_id).await.unwrap().id, session_id);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unbound_relay_action_uses_real_modbus_transport() {
        for (app, state) in contract_runtimes().await {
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
    }

    #[cfg(unix)]
    fn button_test_board(relay_port: String) -> BoardConfig {
        let mut board = sample_board("button-relay");
        board.serial = None;
        board.boot = BootConfig::Pxe(Default::default());
        board.power_management =
            PowerManagementConfig::ZhongshengRelay(ZhongshengRelayPowerManagement {
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: relay_port,
                },
                control: crate::config::RelayControl::PowerButton {
                    power_on_press_ms: 50,
                    power_off_press_ms: 50,
                },
            });
        board
    }

    #[cfg(unix)]
    async fn wait_for_admin_power(state: &crate::AppState) -> serde_json::Value {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let result = serde_json::to_value(&state.admin_power.snapshots()[0]).unwrap();
                if result["state"] != "running" {
                    return result;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn button_admin_failure_blocks_allocation_until_release_is_confirmed() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let (port, _handle, server, mut writes, stop) = spawn_relay_test_server_rejecting(&[3, 4]);
        let mut board = button_test_board(port);
        if let PowerManagementConfig::ZhongshengRelay(relay) = &mut board.power_management {
            // The legacy resolver accepts raw paths for both USB key kinds.
            relay.key.kind = SerialPortKeyKind::UsbId;
        }
        assert_eq!(
            create_board(&app, serde_json::to_value(&board).unwrap()).await,
            StatusCode::CREATED
        );
        let action = json!({"request_id":"relay-failure","action":"on","power_management":board.power_management});
        assert_eq!(
            post_power(&app, action.clone()).await.status(),
            StatusCode::ACCEPTED
        );

        let failed = wait_for_admin_power(&state).await;
        assert_eq!(failed["state"], "failed");
        assert!(
            state
                .create_session(&board.board_type, &[], None)
                .await
                .is_err(),
            "a board with an unconfirmed button release must not be allocated"
        );
        assert_eq!(failed["recovery_required"], true);
        let restored = crate::admin_power::AdminPower::load(&state.database)
            .await
            .unwrap();
        assert!(restored.is_busy(&board.power_management));
        assert!(restored.snapshots()[0].recovery_required);
        assert!(failed["created_at"].is_string());
        assert_eq!(
            serde_json::to_value(restored.snapshots()[0].created_at).unwrap(),
            failed["created_at"]
        );
        let Json(overview) = ostool_service::api::router::get_admin_overview(State(state.clone()))
            .await
            .unwrap();
        assert_eq!(overview.board_types[0].available, 0);
        assert_eq!(overview.board_count_available, 0);
        let dashboard = crate::dashboard::projection(&state).await;
        assert_eq!(dashboard["operations"]["board_count_available"], 0);
        let mut retry = action.clone();
        retry["request_id"] = json!("unsafe-retry");
        assert_eq!(post_power(&app, retry).await.status(), StatusCode::CONFLICT);
        assert_eq!(
            [
                writes.try_recv().unwrap().2,
                writes.try_recv().unwrap().2,
                writes.try_recv().unwrap().2
            ],
            [false, true, false]
        );
        let mut restarted = state.clone();
        restarted.runtime.admin_power = restored;
        restarted.runtime.scheduler = Default::default();
        let mut board_with_reset = board.clone();
        board_with_reset.reset_command = Some("false".into());
        restarted.runtime.boards = Arc::new(tokio::sync::RwLock::new(BTreeMap::from([(
            board.id.clone(),
            board_with_reset,
        )])));
        let startup_failures = restarted.power_off_all_boards_on_startup().await;
        assert_eq!(startup_failures.len(), 1);
        assert!(startup_failures[0].1.contains("board restore skipped"));
        assert!(!restarted.boards.read().await[&board.id].disabled);
        let blocked = restarted.board_runtime_status(&board.id).await.unwrap();
        assert_eq!(
            blocked.lease_state,
            ostool_core::resource::BoardLeaseState::Error
        );
        assert!(blocked.active_session_id.is_none());
        let Json(list) = ostool_service::api::router::list_boards(State(restarted.clone()))
            .await
            .unwrap();
        assert!(!list[0].disabled);
        assert!(list[0].created_at.is_some());
        // A path-only relay is not touched automatically after process restart.
        assert!(writes.try_recv().is_err());
        assert!(restarted.admin_power.is_busy(&board.power_management));
        for id in [".", "..", "invalid\u{0}id"] {
            let mut invalid_id = action.clone();
            invalid_id["request_id"] = json!(id);
            assert_eq!(
                post_power(&app, invalid_id).await.status(),
                StatusCode::BAD_REQUEST
            );
        }

        for expected in ["failed", "recovered"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/power-actions/relay-failure/recover")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            let result = wait_for_admin_power(&state).await;
            assert_eq!(result["state"], expected);
            assert_eq!(writes.try_recv().unwrap(), (1, 0, false));
            assert!(writes.try_recv().is_err());
            if expected == "failed" {
                assert_eq!(result["recovery_required"], true);
                assert!(
                    state
                        .create_session(&board.board_type, &[], None)
                        .await
                        .is_err()
                );
            }
        }
        assert!(
            state
                .create_session(&board.board_type, &[], None)
                .await
                .is_ok()
        );
        let restored = crate::admin_power::AdminPower::load(&state.database)
            .await
            .unwrap();
        assert!(!restored.is_busy(&board.power_management));
        assert!(restored.snapshots().is_empty());
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn button_session_failure_reports_unconfirmed_release() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let (port, _handle, server, mut writes, stop) = spawn_relay_test_server_rejecting(&[3, 4]);
        let board = button_test_board(port.clone());
        assert_eq!(
            create_board(&app, serde_json::to_value(&board).unwrap()).await,
            StatusCode::CREATED
        );
        let session = state
            .create_session(&board.board_type, &[], None)
            .await
            .unwrap();
        for (id, expected_status, expected_code, expected_message) in [
            (
                "button-error",
                StatusCode::INTERNAL_SERVER_ERROR,
                "power_button_release_unconfirmed",
                "按键释放未确认",
            ),
            (
                "recovery-error",
                StatusCode::INTERNAL_SERVER_ERROR,
                "power_button_release_unconfirmed",
                "按键释放未确认",
            ),
            (
                "recovery-confirmed",
                StatusCode::CONFLICT,
                "conflict",
                "触点已释放",
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/sessions/{}/board/power-on", session.id))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(json!({"request_id": id}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected_status);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(error["code"], expected_code);
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(expected_message));
            assert!(!message.contains(&port));
        }
        assert_eq!(
            std::iter::from_fn(|| writes.try_recv().ok())
                .map(|write| write.2)
                .collect::<Vec<_>>(),
            [false, true, false, false, false]
        );
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn sse_reconnect_replays_and_failed_power_is_observable() {
        use futures_util::StreamExt;
        for (app, state) in contract_runtimes().await {
            tokio::fs::write(
                state.data_dir.join("power-presets.json"),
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
    }

    // Run the same HTTP assertions with each real router and isolated hardware leases.
    async fn contract_routers() -> [Router; 2] {
        contract_runtimes().await.map(|(router, _)| router)
    }

    async fn contract_runtimes() -> [(Router, ostool_service::runtime::Runtime); 2] {
        contract_with_config(|_| {}).await
    }

    async fn contract_with_config(
        update: impl Fn(&mut ostool_service::RuntimeConfig),
    ) -> [(Router, ostool_service::runtime::Runtime); 2] {
        use ostool_service::{
            policy::SessionPolicy,
            runtime::{Runtime, Storage},
        };
        let temp = tempdir().unwrap();
        let root = temp.path();
        let mut config = ostool_service::RuntimeConfig {
            data_dir: root.join("data"),
            tftp: TftpConfig::Builtin(BuiltinTftpConfig::default_with_root(root.join("tftp"))),
            http_boot: ostool_service::config::HttpBootConfig::default_with_root(
                root.join("http-boot"),
            ),
            network: crate::TftpNetworkConfig {
                interface: "lo".into(),
            },
            ..Default::default()
        };
        update(&mut config);
        let db = ostool_service::persistence::Database::sqlite(&root.join("test.sqlite3"))
            .await
            .unwrap();
        let runtime = Runtime::new(
            SessionPolicy::local(chrono::Duration::minutes(1)),
            ostool_core::scheduler::ResourceScheduler::default(),
            Storage::Local(db),
            ostool_service::virtual_qemu::VirtualBoardManager::new(config.virtual_qemu.clone()),
            build_tftp_manager(&config.tftp),
            config.data_dir.clone(),
        )
        .await
        .unwrap();
        let (_, settings_revision) = runtime
            .database
            .initialize_record_with_revision(
                "settings",
                &ostool_service::state::StoredSettings::from(&config),
            )
            .await
            .unwrap();
        let mut local = ostool_service::AppState {
            runtime,
            config: Arc::new(tokio::sync::RwLock::new(config)),
            settings_revision: Arc::new(std::sync::atomic::AtomicI64::new(settings_revision)),
        };
        local.runtime.workers = Arc::new(Runtime::background_tasks(local.clone()));
        local.ensure_data_dirs().await.unwrap();
        let runtime = local.runtime.clone();
        let router = with_fixture_dir(ostool_service::build_router(local), temp);
        let (lab, state) =
            test_router_and_state_with_config(|config| update(&mut config.runtime)).await;
        [(router, runtime), (lab, state.runtime)]
    }

    #[tokio::test]
    async fn local_and_lab_share_history_and_runtime_settings() {
        for (app, state) in contract_runtimes().await {
            let board = sample_board("shared-history");
            let session = ostool_service::session::Session::new(board.id.clone(), None);
            state.history.start_lease(&session, &board).await.unwrap();
            let history = "/api/v1/admin/session-history";
            let endpoint = format!("{history}/{}", session.id);
            let request = |method: &str, path: &str, body: Body| {
                app.clone().oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(body)
                        .unwrap(),
                )
            };
            let page = request(
                "GET",
                &format!("{history}?page=1&page_size=1"),
                Body::empty(),
            )
            .await
            .unwrap();
            assert_eq!(page.status(), StatusCode::OK);
            let data: serde_json::Value =
                serde_json::from_slice(&to_bytes(page.into_body(), usize::MAX).await.unwrap())
                    .unwrap();
            assert_eq!(data["total"], 1);
            assert_eq!(data["items"][0]["session_id"], session.id);
            assert_eq!(
                request("DELETE", &endpoint, Body::empty())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
            state
                .history
                .finish_lease(&session.id, "client_released")
                .await
                .unwrap();
            assert_eq!(
                request("DELETE", &endpoint, Body::empty())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );
            let config = "/api/v1/admin/server-config";
            let response = request("GET", config, Body::empty()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let mut value: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                    .unwrap();
            let revision = value["revision"].clone();
            {
                let settings = &mut value["editable"];
                settings["upload_limits"]["session_file_max_mib"] = json!(17);
            }
            let mut update_value = value["editable"].clone();
            update_value["expected_revision"] = revision;
            let update = request("PUT", config, Body::from(update_value.to_string()))
                .await
                .unwrap();
            assert_eq!(update.status(), StatusCode::OK);
            let stored: ostool_service::state::StoredSettings = state
                .database
                .initialize_record(
                    "settings",
                    &ostool_service::state::StoredSettings::from(
                        &ostool_service::RuntimeConfig::default(),
                    ),
                )
                .await
                .unwrap();
            assert_eq!(stored.upload_limits.session_file_max_mib, 17);
            if state.policy.is_local() {
                let mut invalid = value["editable"].clone();
                assert!(invalid.get("audit_retention_days").is_none());
                invalid["audit_retention_days"] = json!(7);
                invalid["expected_revision"] = json!(2);
                assert_eq!(
                    request("PUT", config, Body::from(invalid.to_string()))
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::BAD_REQUEST
                );
            }
        }
    }

    // A request extension can drop during extraction, before the last oneshot
    // commits its SQLite transaction. Keep the directory through the response.
    fn with_fixture_dir(router: Router, temp: tempfile::TempDir) -> Router {
        let temp = Arc::new(temp);
        router.layer(tower::util::MapResponseLayer::new(move |response| {
            (axum::Extension(temp), response)
        }))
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

        let config_path = root.join(".ostool-server.toml");
        let mut config = test_server_config(&root);
        update(&mut config);
        let manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
        let state = build_app_state(config_path, config, manager).await.unwrap();
        state.ensure_data_dirs().await.unwrap();
        let router = crate::test_support::authenticated_router(&state)
            .await
            .unwrap();
        (with_fixture_dir(router, temp), state)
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
        let request = CreateSessionRequestWithBoardId {
            wait_timeout_ms: None,
            board_id: None,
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
            dtb_name: None,
            serial_parameters: None,
        });
        board.network_identity = Some(crate::config::BoardNetworkIdentity {
            mac_address: "02:00:00:00:00:01".parse().unwrap(),
        });
        board
    }

    #[tokio::test]
    async fn admin_route_serves_embedded_index() {
        let app: Router = test_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/admin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/html"
        );

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("<title>OSTOOL 开发板共享管理平台</title>"));
        assert!(!body.contains("开发板协作平台"));
    }

    #[tokio::test]
    async fn website_and_admin_documents_have_independent_entries() {
        let app = test_router_with_config(|config| {
            config.edition = crate::config::Edition::Public;
            if let TftpConfig::Builtin(tftp) = &mut config.tftp {
                tftp.enabled = false;
            }
        })
        .await;
        let mut documents = Vec::new();
        let mut nonces = std::collections::HashSet::new();
        for path in [
            "/",
            "/devices",
            "/account/profile",
            "/login",
            "/qcl/login",
            "/qcl/boards",
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let body = String::from_utf8(
                to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            assert!(body.contains("<title>OSTOOL 开发板共享管理平台</title>"));
            if path.starts_with("/qcl/") {
                assert!(body.contains("/assets/admin-"));
                assert!(!body.contains("/assets/website-"));
            } else {
                assert!(!body.contains("管理后台"));
                assert!(body.contains("/assets/website-"));
                assert!(!body.contains("/assets/admin-"));
            }
            let nonce = body
                .split_once("name=\"csp-nonce\" content=\"")
                .unwrap()
                .1
                .split('"')
                .next()
                .unwrap();
            assert!(
                nonces.insert(nonce.to_owned()),
                "HTML nonce must be unique per response"
            );
            documents.push(body.replace(nonce, "REQUEST_NONCE"));
        }
        assert_eq!(documents[0], documents[1]);
        assert_ne!(documents[0], documents[4]);
    }

    #[tokio::test]
    async fn admin_asset_route_serves_embedded_asset() {
        let asset_path = first_asset_path().expect("missing built frontend asset");
        let app: Router = test_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/admin/{asset_path}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "public, max-age=31536000, immutable"
        );
        assert!(response.headers().contains_key(header::CONTENT_TYPE));
    }

    #[tokio::test]
    async fn admin_history_fallback_serves_index() {
        let app: Router = test_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/admin/boards/demo-board")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("id=\"app\""));
    }

    #[tokio::test]
    async fn server_config_endpoint_checks_the_selected_network() {
        let app: Router = test_router().await;
        let invalid = app.clone().oneshot(
            Request::builder().method("PUT").uri("/api/v1/admin/server-config")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"expected_revision":1,"network":{"interface":"missing-interface-for-ostool-tests"},"upload_limits":{"session_file_max_mib":32}}"#))
                .unwrap()
        ).await.unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/server-config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"expected_revision":1,"network":{"interface":"lo"},"upload_limits":{"session_file_max_mib":32}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["editable"]["network"]["interface"], "lo");
        assert_eq!(
            value["editable"]["upload_limits"]["session_file_max_mib"],
            32
        );
        assert_eq!(value["readonly"]["dtb_upload_max_mib"], DTB_UPLOAD_MAX_MIB);
        assert!(value["readonly"]["listen_addr"].is_string());
    }

    #[test]
    fn lab_boot_downloads_use_the_service_origin_instead_of_the_device_lan() {
        let mut config = ServerConfig::default();
        config.http_boot.public_base_url = Some("http://192.168.1.2:8080".into());
        config.auth.public_base_url = None;
        assert_eq!(
            http_boot_public_base_url(&config).unwrap().as_str(),
            "http://127.0.0.1:2999/"
        );

        config.edition = crate::config::Edition::Public;
        assert!(http_boot_public_base_url(&config).is_err());
        config.auth.public_base_url = Some("https://boards.example.com/".into());
        assert_eq!(
            http_boot_public_base_url(&config).unwrap().as_str(),
            "https://boards.example.com/"
        );
    }

    #[tokio::test]
    async fn get_serial_ports_endpoint_returns_ok() {
        for app in contract_routers().await {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/admin/serial-ports")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let _: Vec<crate::api::models::SerialPortSummary> =
                serde_json::from_slice(&body).unwrap();
        }
    }

    #[tokio::test]
    async fn board_list_keeps_in_memory_status_when_timestamps_are_unavailable() {
        let (_router, state) = test_router_and_state_with_config(|_| {}).await;
        let mut board = sample_board("offline");
        board.disabled = true;
        state.boards.write().await.insert(board.id.clone(), board);
        state.database.close().await;

        let Json(boards) = ostool_service::api::router::list_boards(State(state))
            .await
            .unwrap();
        assert_eq!(boards[0].id, "offline");
        assert!(boards[0].disabled);
        assert_eq!(boards[0].created_at, None);
        assert_eq!(boards[0].updated_at, None);
    }

    #[tokio::test]
    async fn get_board_returns_board_config() {
        for app in contract_routers().await {
            let board = sample_board("demo-board");
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );

            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/admin/boards/demo-board")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let returned: BoardConfig = serde_json::from_slice(&body).unwrap();
            assert_eq!(returned.id, "demo-board");
            assert_eq!(returned.board_type, "rk3568");
        }
    }

    async fn put_board(app: &Router, id: &str, board: &BoardConfig) -> StatusCode {
        let current = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/admin/boards/{id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(current.status(), StatusCode::OK);
        let current: serde_json::Value =
            serde_json::from_slice(&to_bytes(current.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let mut request = serde_json::to_value(board).unwrap();
        request["expected_revision"] = current["revision"].clone();
        request["expected_incarnation"] = current["incarnation"].clone();
        app.clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/admin/boards/{id}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&request).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    async fn board_version(app: &Router, id: &str) -> serde_json::Value {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/admin/boards/{id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn onboarding_rejects_reserved_ids_on_create_and_update() {
        let app = test_router().await;
        assert_eq!(
            create_board(&app, sample_board("valid")).await,
            StatusCode::CREATED
        );
        for id in ["new", "New", "NEW", ".", "..", " new "] {
            let board = sample_board(id);
            assert_eq!(create_board(&app, &board).await, StatusCode::BAD_REQUEST);
            assert_eq!(
                put_board(&app, "valid", &board).await,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn onboarding_uboot_draft_requires_serial_before_enable() {
        let app = test_router().await;
        let mut board = sample_board("uart-draft");
        let serial = board.serial.take();
        assert_eq!(create_board(&app, &board).await, StatusCode::BAD_REQUEST);
        board.disabled = true;
        assert_eq!(create_board(&app, &board).await, StatusCode::CREATED);
        board.disabled = false;
        assert_eq!(
            put_board(&app, &board.id, &board).await,
            StatusCode::BAD_REQUEST
        );
        board.serial = serial;
        assert_eq!(put_board(&app, &board.id, &board).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn onboarding_relay_ownership_is_unique_on_create_and_update() {
        let app = test_router().await;
        let mut first = sample_board("relay-owner");
        first.power_management =
            PowerManagementConfig::ZhongshengRelay(crate::config::ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::SerialNumber,
                    value: "offline-relay".into(),
                },
            });
        assert_eq!(create_board(&app, &first).await, StatusCode::CREATED);
        let mut second = first.clone();
        second.id = "relay-other".into();
        assert_eq!(create_board(&app, &second).await, StatusCode::CONFLICT);
        let mut unbound = sample_board(&second.id);
        unbound.serial = None;
        unbound.boot = BootConfig::Pxe(crate::config::PxeProfile::default());
        assert_eq!(create_board(&app, unbound).await, StatusCode::CREATED);
        assert_eq!(
            put_board(&app, &second.id, &second).await,
            StatusCode::CONFLICT
        );
        assert_eq!(put_board(&app, &first.id, &first).await, StatusCode::OK);
    }

    #[test]
    fn board_list_uses_one_inventory_for_communication_and_relay_aliases() {
        let devices = (0..2)
            .map(|i| {
                serde_json::from_value(json!({
                    "current_device_path": format!("tty{i}"), "port_type": "usb",
                    "label": "test", "stable_identity": true, "serial_number": "shared",
                    "usb_id": format!("id{i}"), "usb_path": format!("path{i}")
                }))
                .unwrap()
            })
            .collect();
        let ports = ostool_service::serial::ports::BoardPorts {
            devices: Some(devices).into(),
        };
        let mut board = sample_board("board");
        board.serial.as_mut().unwrap().key.value = "path0".into();
        board.power_management =
            PowerManagementConfig::ZhongshengRelay(ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbId,
                    value: "id1".into(),
                },
            });
        let mut other = sample_board("ambiguous");
        other.serial.as_mut().unwrap().key = SerialPortKey {
            kind: SerialPortKeyKind::SerialNumber,
            value: "shared".into(),
        };
        let mut list =
            [&board, &other].map(|b| crate::api::models::AdminBoardSummary::from_board(b, None));
        ports.resolve_list(&mut list);
        let list = serde_json::to_value(list).unwrap();
        assert_eq!(list[0]["serial"]["resolved_device_path"], "tty0");
        assert_eq!(list[0]["serial"]["resolved_usb_path"], "path0");
        assert_eq!(list[0]["power_management"]["resolved_device_path"], "tty1");
        assert!(list[1]["serial"]["resolved_device_path"].is_null());
    }

    #[cfg(unix)]
    #[test]
    fn onboarding_relay_aliases_cannot_bypass_ownership() {
        let root = tempdir().unwrap();
        let port = root.path().join("port");
        let alias = root.path().join("alias");
        std::fs::write(&port, "").unwrap();
        std::os::unix::fs::symlink(&port, &alias).unwrap();
        let mut first = sample_board("owner");
        first.serial = None;
        first.boot = BootConfig::Pxe(Default::default());
        first.power_management =
            PowerManagementConfig::ZhongshengRelay(crate::config::ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbId,
                    value: port.to_string_lossy().into(),
                },
            });
        let mut other = first.clone();
        other.id = "other".into();
        other.power_management =
            PowerManagementConfig::ZhongshengRelay(crate::config::ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: alias.to_string_lossy().into(),
                },
            });
        let boards = BTreeMap::from([(first.id.clone(), first)]);
        assert!(ensure_unique_serial_ports(&boards, &other, None).is_err());
        assert!(ensure_unique_serial_ports(&boards, &other, Some("owner")).is_ok());
    }

    #[tokio::test]
    async fn onboarding_public_httpboot_stays_disabled_until_credentials_are_provisioned() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        state.config.write().await.edition = crate::config::Edition::Public;
        let board = sample_httpboot_board("public-draft");
        let mut request: AdminBoardUpsertRequest =
            serde_json::from_value(serde_json::to_value(board).unwrap()).unwrap();
        let (_, _, Json(saved)) =
            ostool_service::api::router::create_board(State(state.clone()), Json(request.clone()))
                .await
                .unwrap();
        let board = saved.board;
        assert!(board.disabled);
        assert!(
            state
                .create_session(&board.board_type, &[], None)
                .await
                .is_err()
        );
        request.disabled = false;
        request.expected_revision = Some(saved.version.revision);
        request.expected_incarnation = Some(saved.version.incarnation);
        assert!(
            ostool_service::api::router::update_board(
                Path(board.id.clone()),
                State(state.clone()),
                Json(request.clone())
            )
            .await
            .is_err()
        );
        let key = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
        state.config.write().await.security.mfa_encryption_key = Some(key.into());
        let response = app
            .clone()
            .oneshot(
                Request::put(format!(
                    "/api/v1/admin/boards/{}/device-connection",
                    board.id
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "expected_incarnation": request.expected_incarnation,
                        "endpoint": "https://board.test",
                        "token": "0123456789abcdef0123456789abcdef",
                    })
                    .to_string(),
                ))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        crate::device_security::connection(&state, &board.id)
            .await
            .expect("saved device connection must be usable");
        let Json(enabled) = ostool_service::api::router::update_board(
            Path(board.id.clone()),
            State(state.clone()),
            Json(request),
        )
        .await
        .expect("enabling HTTP Boot after provisioning credentials");
        assert!(!enabled.board.disabled);
    }

    #[tokio::test]
    async fn create_board_persists_request_payload_and_returns_board_config() {
        for app in contract_routers().await {
            let request = serde_json::to_value(sample_board("create-me")).unwrap();
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/boards")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(serde_json::to_vec(&request).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::CREATED);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let board: BoardConfig = serde_json::from_slice(&body).unwrap();
            assert_eq!(board.id, "create-me");
            let serial = board.serial.unwrap();
            assert_eq!(serial.key.kind, SerialPortKeyKind::UsbPath);
            assert_eq!(
                serial.key.value,
                "/dev/serial/by-path/pci-0000:00:14.0-usb-0:10.4:1.0-port0"
            );
        }
    }

    #[tokio::test]
    async fn create_httpboot_board_persists_canonical_network_identity() {
        for app in contract_routers().await {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/boards")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "id": "httpboot-create",
                                "board_type": "Asus-nuc15-x86_64-vmx",
                                "tags": ["httpboot"],
                                "serial": null,
                                "power_management": {
                                    "kind": "custom",
                                    "power_on_cmd": "true",
                                    "power_off_cmd": "true"
                                },
                                "boot": {
                                    "kind": "httpboot",
                                    "serial_parameters": null
                                },
                                "network_identity": {
                                    "mac_address": "1C:69:7A:DC:F3:47"
                                },
                                "notes": null,
                                "disabled": false
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::CREATED);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let board: BoardConfig = serde_json::from_slice(&body).unwrap();
            let BootConfig::UefiHttp(profile) = board.boot else {
                panic!("expected httpboot");
            };
            assert_eq!(profile.serial_parameters, None);
            assert_eq!(
                board.network_identity.unwrap().mac_address.to_string(),
                "1c:69:7a:dc:f3:47"
            );
        }
    }

    #[tokio::test]
    async fn create_board_rejects_duplicate_mac_with_stable_error_code() {
        for app in contract_routers().await {
            let first = sample_httpboot_board("uefi-http-01");
            assert_eq!(
                create_board(&app, serde_json::to_value(&first).unwrap()).await,
                StatusCode::CREATED
            );
            let mut second = sample_httpboot_board("uefi-http-02");
            second.board_type = "another-pool".into();

            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/boards")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(serde_json::to_vec(&second).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::CONFLICT);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let error: crate::api::models::ErrorResponse = serde_json::from_slice(&body).unwrap();
            assert_eq!(error.code, "mac_already_bound");
        }
    }

    #[tokio::test]
    async fn virtual_device_list_reports_disabled_without_starting_qemu() {
        for (app, runtime) in contract_runtimes().await {
            let response = app
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/admin/virtual-devices")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            if runtime.policy.is_local() {
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                continue;
            }
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let virtual_devices: crate::api::models::VirtualDevicesResponse =
                serde_json::from_slice(&body).unwrap();
            assert!(!virtual_devices.enabled);
            assert!(virtual_devices.devices.is_empty());
        }
    }

    #[tokio::test]
    async fn qemu_board_binding_can_be_configured_before_device_authentication() {
        let (app, state) = test_router_and_state_with_config(|config| {
            config.virtual_qemu.enabled = true;
            config.virtual_qemu.tap_pool = vec!["test-tap".into()];
        })
        .await;
        let virtual_id = "virtual-discovery-test";
        let mac = "02:00:00:00:00:42".parse().unwrap();
        state
            .virtual_boards
            .ensure_device(virtual_id, mac)
            .await
            .unwrap();
        let board = json!({
            "id": "qemu-discovery-test",
            "board_type": "qemu-x86_64",
            "tags": [],
            "serial": {
                "key": { "kind": "qemu", "value": virtual_id },
                "baud_rate": 115200
            },
            "power_management": { "kind": "qemu", "virtual_device_id": virtual_id },
            "boot": { "kind": "httpboot" },
            "network_identity": { "mac_address": mac },
            "notes": null,
            "disabled": false
        });

        assert!(state.loader_registry.snapshots().await.is_empty());
        assert_eq!(create_board(&app, &board).await, StatusCode::CREATED);
        assert!(
            state
                .board_store
                .load_all()
                .await
                .unwrap()
                .contains_key("qemu-discovery-test")
        );

        let mut mismatched = board.clone();
        mismatched["id"] = json!("wrong-mac");
        mismatched["network_identity"]["mac_address"] = json!("02:00:00:00:00:43");
        assert_eq!(
            create_board(&app, &mismatched).await,
            StatusCode::BAD_REQUEST
        );
        mismatched["power_management"]["virtual_device_id"] = json!("missing");
        assert_eq!(
            create_board(&app, &mismatched).await,
            StatusCode::BAD_REQUEST
        );

        let mut update = board.clone();
        let version = board_version(&app, "qemu-discovery-test").await;
        update["expected_revision"] = version["revision"].clone();
        update["expected_incarnation"] = version["incarnation"].clone();
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/boards/qemu-discovery-test")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&update).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            state.data_dir.is_dir(),
            "fixture dropped before the final response"
        );
        state.virtual_boards.shutdown().await;
    }

    #[tokio::test]
    async fn create_board_assigns_next_available_id_when_id_is_blank() {
        for app in contract_routers().await {
            let board = sample_board("demo-board");
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );
            assert_eq!(
            create_board(
                &app,
                json!({
                    "id": "rk3568-1",
                    "board_type": "rk3568",
                    "tags": [],
                    "serial": null,
                    "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                    "boot": { "kind": "pxe", "notes": null },
                    "notes": null,
                    "disabled": false
                }),
            )
            .await,
            StatusCode::CREATED
        );

            let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/boards")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "id": "",
                            "board_type": "rk3568",
                            "tags": [" lab "],
                            "serial": null,
                            "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                            "boot": { "kind": "pxe", "notes": null },
                            "notes": " ",
                            "disabled": false
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

            assert_eq!(response.status(), StatusCode::CREATED);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let board: BoardConfig = serde_json::from_slice(&body).unwrap();
            assert_eq!(board.id, "rk3568-2");
            assert_eq!(board.tags, vec!["lab"]);
            assert!(board.notes.is_none());
        }
    }

    #[tokio::test]
    async fn update_board_keeps_original_id_when_request_id_is_blank() {
        for app in contract_routers().await {
            let board = sample_board("demo-board");
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );

            let version = board_version(&app, "demo-board").await;
            let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/boards/demo-board")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "expected_revision": version["revision"],
                            "expected_incarnation": version["incarnation"],
                            "id": " ",
                            "board_type": "rk3568",
                            "tags": ["usb"],
                            "serial": null,
                            "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                            "boot": { "kind": "uboot", "use_tftp": false },
                            "notes": "updated",
                            "disabled": true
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
            assert_eq!(updated.id, "demo-board");
            assert!(updated.serial.is_none());
            assert!(updated.disabled);
        }
    }

    #[tokio::test]
    async fn update_board_allows_explicit_rename() {
        for app in contract_routers().await {
            let board = sample_board("demo-board");
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );

            let version = board_version(&app, "demo-board").await;
            let update = json!({
                "expected_revision": version["revision"],
                "expected_incarnation": version["incarnation"],
                "id": "demo-board-renamed",
                "board_type": "rk3568",
                "tags": ["lab"],
                "serial": null,
                "power_management": {
                    "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off"
                },
                "boot": { "kind": "pxe", "notes": "pxe" },
                "notes": null,
                "disabled": false
            });
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri("/api/v1/admin/boards/demo-board")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(update.to_string()))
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
            assert!(boards[0].updated_at.unwrap() > boards[0].created_at.unwrap());
            let summary: serde_json::Value = serde_json::from_slice(&boards_body).unwrap();
            assert!(summary[0]["power_management"].get("power_on_cmd").is_none());
            assert!(summary[0].get("reset_command").is_none());
            assert_eq!(boards[0].id, "demo-board-renamed");
        }
    }

    #[tokio::test]
    async fn power_actions_execute_custom_power_management_commands() {
        for app in contract_routers().await {
            let mut board = sample_board("power-board");
            board.power_management = PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "printf power-on >/dev/null".into(),
                power_off_cmd: "printf power-off >/dev/null".into(),
            });
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );

            let session = app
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
            let session_body = to_bytes(session.into_body(), usize::MAX).await.unwrap();
            let session_value: serde_json::Value = serde_json::from_slice(&session_body).unwrap();
            let session_id = session_value["session_id"].as_str().unwrap();

            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/sessions/{session_id}/board/power-on"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["message"], "power-on completed");
        }
    }

    #[tokio::test]
    async fn board_runtime_status_reports_idle_board() {
        for app in contract_routers().await {
            let board = sample_board("runtime-board");
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );

            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/admin/boards/runtime-board/runtime-status")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let status: BoardRuntimeStatusResponse = serde_json::from_slice(&body).unwrap();
            assert_eq!(status.lease_state, BoardLeaseState::Idle);
            assert!(status.active_session_id.is_none());
            assert!(status.last_release_error.is_none());
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn power_actions_execute_zhongsheng_relay_via_modbus_rtu() {
        for app in contract_routers().await {
            let (relay_port, _relay_handle, server, mut requests, stop_tx) =
                spawn_relay_test_server();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;

            let mut board = sample_board("relay-board");
            board.power_management =
                PowerManagementConfig::ZhongshengRelay(ZhongshengRelayPowerManagement {
                    control: Default::default(),
                    key: SerialPortKey {
                        kind: SerialPortKeyKind::UsbPath,
                        value: relay_port.clone(),
                    },
                });
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );

            let session = app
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
            let session_body = to_bytes(session.into_body(), usize::MAX).await.unwrap();
            let session_value: serde_json::Value = serde_json::from_slice(&session_body).unwrap();
            let session_id = session_value["session_id"].as_str().unwrap();

            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/sessions/{session_id}/board/power-off"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            let status = response.status();
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["message"], "power-off completed");

            let request = tokio::time::timeout(std::time::Duration::from_secs(1), requests.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(request, (1, 0, false));

            let _ = stop_tx.send(());
            let _ = server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn create_board_rejects_duplicate_ids_and_missing_required_fields() {
        for app in contract_routers().await {
            let board = sample_board("demo-board");
            assert_eq!(
                create_board(&app, serde_json::to_value(&board).unwrap()).await,
                StatusCode::CREATED
            );

            let duplicate_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/boards")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(serde_json::to_vec(&board).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(duplicate_response.status(), StatusCode::CONFLICT);

            let invalid_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/admin/boards")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "id": null,
                            "board_type": " ",
                            "tags": [],
                            "serial": null,
                            "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                            "boot": { "kind": "pxe", "notes": null },
                            "notes": null,
                            "disabled": false
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(invalid_response.status(), StatusCode::BAD_REQUEST);

            let missing_power_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/boards")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "id": null,
                                "board_type": "rk3568",
                                "tags": [],
                                "serial": null,
                                "power_management": null,
                                "boot": { "kind": "pxe", "notes": null },
                                "notes": null,
                                "disabled": false
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                missing_power_response.status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
    }

    #[tokio::test]
    async fn create_board_rejects_invalid_static_uboot_network_config() {
        for app in contract_routers().await {
            for boot in [
                json!({ "kind": "uboot", "use_tftp": true, "network_mode": "static_ip" }),
                json!({
                    "kind": "uboot",
                    "use_tftp": true,
                    "network_mode": "static_ip",
                    "board_ip": "not-an-ip"
                }),
                json!({
                    "kind": "uboot",
                    "use_tftp": true,
                    "network_mode": "static_ip",
                    "board_ip": "192.168.10.20",
                    "server_ip": "not-an-ip"
                }),
                json!({
                    "kind": "uboot",
                    "use_tftp": true,
                    "network_mode": "static_ip",
                    "board_ip": "192.168.10.20",
                    "netmask": "not-an-ip"
                }),
                json!({
                    "kind": "uboot",
                    "use_tftp": true,
                    "network_mode": "static_ip",
                    "board_ip": "192.168.10.20",
                    "gatewayip": "not-an-ip"
                }),
            ] {
                let status = create_board(
                &app,
                json!({
                    "id": null,
                    "board_type": "rk3568",
                    "tags": [],
                    "serial": null,
                    "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                    "boot": boot,
                    "notes": null,
                    "disabled": false
                }),
            )
            .await;

                assert_eq!(status, StatusCode::BAD_REQUEST);
            }
        }
    }

    #[tokio::test]
    async fn dashboard_counts_dtbs_and_only_exposes_account_metrics_in_public_edition() {
        let (_router, state) = test_router_and_state_with_config(|_| {}).await;
        state.dtb_store.write("first.dtb", b"one").await.unwrap();
        state.dtb_store.write("second.dtb", b"two").await.unwrap();
        state
            .dtb_store
            .set_disabled("second.dtb", true)
            .await
            .unwrap();
        let local = crate::dashboard::projection(&state).await;
        assert_eq!(local["operations"]["dtbs"], 2);
        assert_eq!(local["operations"]["database_available"], true);
        assert!(local["operations"].get("users").is_none());
        state.config.write().await.edition = crate::config::Edition::Public;
        let public = crate::dashboard::projection(&state).await;
        let counts = &public["operations"];
        assert_eq!(counts["dtbs"], 2);
        assert_eq!(counts["users"], 1);
        assert_eq!(counts["enabled_users"], 1);
        assert_eq!(counts["active_rentals"], 0);
        assert_eq!(counts["recent_failures"], 0);
    }

    #[tokio::test]
    async fn competing_dtb_creates_and_rename_conflicts_preserve_existing_bytes() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let (first, second) = tokio::join!(
            upload_dtb(&app, "same.dtb", "first"),
            upload_dtb(&app, "same.dtb", "second"),
        );
        let expected = match (first, second) {
            (StatusCode::CREATED, StatusCode::CONFLICT) => "first",
            (StatusCode::CONFLICT, StatusCode::CREATED) => "second",
            other => panic!("expected one successful upload, got {other:?}"),
        };
        assert_eq!(
            upload_dtb(&app, "other.dtb", "other").await,
            StatusCode::CREATED
        );
        // The router owns the temporary SQLite directory used by the reads below.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/dtbs/other.dtb")
                    .header("X-Dtb-Name", "same.dtb")
                    .body(Body::from("replacement"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            state.dtb_store.read("same.dtb").await.unwrap(),
            expected.as_bytes()
        );
        assert_eq!(state.dtb_store.read("other.dtb").await.unwrap(), b"other");
    }

    #[tokio::test]
    async fn admin_dtb_endpoints_support_create_rename_replace_and_delete() {
        for app in contract_routers().await {
            assert_eq!(
                upload_dtb(&app, "board.dtb", "dtb-v1").await,
                StatusCode::CREATED
            );

            let rename_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri("/api/v1/admin/dtbs/board.dtb")
                        .header("X-Dtb-Name", "board-v2.dtb")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(rename_response.status(), StatusCode::OK);

            let replace_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri("/api/v1/admin/dtbs/board-v2.dtb")
                        .body(Body::from("dtb-v2"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(replace_response.status(), StatusCode::OK);
            let replace_body = to_bytes(replace_response.into_body(), usize::MAX)
                .await
                .unwrap();
            let file: crate::api::models::DtbFileResponse =
                serde_json::from_slice(&replace_body).unwrap();
            assert_eq!(file.name, "board-v2.dtb");
            assert_eq!(file.size, 6);
            assert_eq!(file.relative_tftp_path_template, "boot/dtb/board-v2.dtb");

            let delete_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("DELETE")
                        .uri("/api/v1/admin/dtbs/board-v2.dtb")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(delete_response.status(), StatusCode::NO_CONTENT);
        }
    }

    #[tokio::test]
    async fn admin_dtb_endpoints_enforce_upload_limit() {
        for app in contract_routers().await {
            let oversized = vec![b'x'; mib_to_bytes(DTB_UPLOAD_MAX_MIB) + 1];

            let create_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/admin/dtbs")
                        .header("X-Dtb-Name", "oversized.dtb")
                        .body(Body::from(oversized.clone()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(create_response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            let create_body = to_bytes(create_response.into_body(), usize::MAX)
                .await
                .unwrap();
            let create_value: serde_json::Value = serde_json::from_slice(&create_body).unwrap();
            assert_eq!(create_value["code"], "payload_too_large");
            assert_eq!(
                create_value["message"],
                format!("DTB upload body exceeds limit of {DTB_UPLOAD_MAX_MIB} MiB")
            );

            assert_eq!(
                upload_dtb(&app, "replace-me.dtb", "dtb-v1").await,
                StatusCode::CREATED
            );
            let replace_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri("/api/v1/admin/dtbs/replace-me.dtb")
                        .body(Body::from(oversized))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(replace_response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        }
    }

    #[tokio::test]
    async fn renaming_dtb_updates_board_references_and_referenced_dtb_cannot_be_deleted() {
        for (app, state) in contract_runtimes().await {
            let local = state.policy.is_local();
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
                    "disabled": !local
                }),
            )
            .await,
            StatusCode::CREATED
        );

            if !local {
                let mut second = state.boards.read().await["rk3568-dtb"].clone();
                second.id = "second".into();
                assert_eq!(create_board(&app, second).await, StatusCode::CREATED);
            }

            let mut http = sample_httpboot_board("http-dtb");
            *http.boot.dtb_name_mut().unwrap() = Some("board.dtb".into());
            assert_eq!(create_board(&app, http).await, StatusCode::CREATED);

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

            let initial_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/admin/boards/rk3568-dtb")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let initial: serde_json::Value = serde_json::from_slice(
                &to_bytes(initial_response.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();
            let initial_revision = initial["revision"].as_i64().unwrap();

            let rename_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri("/api/v1/admin/dtbs/board.dtb")
                        .header("X-Dtb-Name", "board-renamed.dtb")
                        .body(if local {
                            Body::empty()
                        } else {
                            Body::from("replacement")
                        })
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(rename_response.status(), StatusCode::OK);

            if !local {
                assert_eq!(
                    state.dtb_store.read("board-renamed.dtb").await.unwrap(),
                    b"replacement"
                );
            }
            assert!(state.dtb_store.get("board.dtb").await.unwrap().is_none());
            let stored = state.board_store.load_all().await.unwrap();
            assert_eq!(stored.len(), if local { 2 } else { 3 });
            for id in stored.keys() {
                assert_eq!(
                    crate::persistence::dtbs::board_preset_dtb_name(&stored[id]),
                    Some("board-renamed.dtb")
                );
            }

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
            let board_value: serde_json::Value = serde_json::from_slice(&board_body).unwrap();
            assert_eq!(board_value["revision"].as_i64(), Some(initial_revision + 1));
            let mut stale_update = initial.clone();
            stale_update["expected_revision"] = json!(initial_revision);
            stale_update["expected_incarnation"] = initial["incarnation"].clone();
            let stale_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri("/api/v1/admin/boards/rk3568-dtb")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(serde_json::to_vec(&stale_update).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let stale_status = stale_response.status();
            let stale_bytes = to_bytes(stale_response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(
                stale_status,
                StatusCode::CONFLICT,
                "{}",
                String::from_utf8_lossy(&stale_bytes)
            );
            let stale_body: serde_json::Value = serde_json::from_slice(&stale_bytes).unwrap();
            assert_eq!(stale_body["code"], "board_revision_conflict");
            let board: BoardConfig = serde_json::from_value(board_value).unwrap();
            match board.boot {
                BootConfig::Uboot(profile) => {
                    assert_eq!(profile.dtb_name.as_deref(), Some("board-renamed.dtb"))
                }
                BootConfig::Pxe(_) => panic!("expected uboot"),
                BootConfig::UefiHttp(_) => panic!("expected uboot"),
            }
        }
    }

    #[tokio::test]
    async fn session_dtb_endpoint_stages_preset_file_and_supports_download() {
        for app in contract_routers().await {
            assert_eq!(
                upload_dtb(&app, "board.dtb", "dtb-bytes").await,
                StatusCode::CREATED
            );
            assert_eq!(
            create_board(
                &app,
                json!({
                    "id": "rk3568-dtb",
                    "board_type": "rk3568",
                    "tags": [],
                    "serial": {
                        "key": {
                            "kind": "usb_path",
                            "value": "/dev/serial/by-path/pci-0000:00:14.0-usb-0:10.4:1.0-port0"
                        },
                        "baud_rate": 115200
                    },
                    "power_management": { "kind": "custom", "power_on_cmd": "echo on", "power_off_cmd": "echo off" },
                    "boot": { "kind": "uboot", "use_tftp": true, "dtb_name": "board.dtb" },
                    "notes": null,
                    "disabled": false
                }),
            )
            .await,
            StatusCode::CREATED
        );
            let session_id = create_session(&app, "rk3568").await;

            let files = format!("/api/v1/sessions/{session_id}/files");
            let preset = "boot/dtb/board.dtb";
            let upload = |path: &str| {
                app.clone().oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri(&files)
                        .header("X-File-Path", path)
                        .body(Body::from("session data"))
                        .unwrap(),
                )
            };
            assert_eq!(
                upload("boot/dtb/other.dtb").await.unwrap().status(),
                StatusCode::CREATED
            );
            assert_eq!(
                upload(preset).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );

            let dtb_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/v1/sessions/{session_id}/dtb"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(dtb_response.status(), StatusCode::OK);
            let dtb_body = to_bytes(dtb_response.into_body(), usize::MAX)
                .await
                .unwrap();
            let dtb: crate::api::models::SessionDtbResponse =
                serde_json::from_slice(&dtb_body).unwrap();
            assert_eq!(dtb.dtb_name.as_deref(), Some("board.dtb"));
            assert_eq!(
                dtb.relative_path.as_deref(),
                Some(format!("ostool/sessions/{session_id}/boot/dtb/board.dtb").as_str())
            );
            assert_eq!(dtb.session_file_path.as_deref(), Some("boot/dtb/board.dtb"));

            assert_eq!(
                upload("boot//dtb/board.dtb").await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
            let delete = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("DELETE")
                        .uri(format!("{files}/{preset}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(delete.status(), StatusCode::FORBIDDEN);

            let download_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/v1/sessions/{session_id}/dtb/download"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(download_response.status(), StatusCode::OK);
            let download_body = to_bytes(download_response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(download_body.as_ref(), b"dtb-bytes");
        }
    }

    #[tokio::test]
    async fn http_boot_upload_file_and_public_download_use_session_file_path() {
        for app in contract_routers().await {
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
                format!("http://127.0.0.1:2999/boot/sessions/{session_id}/kernel.bin")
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
            // The asynchronous release may finish while its HTTP audit result is persisted.
            assert!(matches!(
                download_after_release.status(),
                StatusCode::CONFLICT | StatusCode::NOT_FOUND
            ));
        }
    }

    #[tokio::test]
    async fn httpboot_payload_matrix_accepts_opaque_future_arch_bytes() {
        for (with_initramfs, with_cmdline) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            for (app, state) in contract_runtimes().await {
                let board_id = format!("payload-{with_initramfs}-{with_cmdline}");
                let mut board = serde_json::to_value(sample_httpboot_board(&board_id)).unwrap();
                let with_dtb = with_initramfs && with_cmdline;
                if with_dtb {
                    assert_eq!(
                        upload_dtb(&app, "board.dtb", "preset tree").await,
                        StatusCode::CREATED
                    );
                    board["boot"]["dtb_name"] = "board.dtb".into();
                }
                assert_eq!(create_board(&app, board).await, StatusCode::CREATED);
                let session_id = create_session(&app, "x86_64-uefi-http").await;
                if with_dtb {
                    // Existing session clients reject unknown HTTP Boot fields.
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
                    assert_eq!(response.status(), StatusCode::OK);
                    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                    let profile: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(profile["boot"]["kind"], "httpboot");
                    assert!(profile["boot"].get("dtb_name").is_none(), "{profile}");
                }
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
                assert_eq!(
                    command.dtb.as_deref(),
                    with_dtb.then_some(b"preset tree".as_slice())
                );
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
    }

    #[tokio::test]
    async fn httpboot_version_gate_precedes_body_and_file_side_effects() {
        for (app, state) in contract_runtimes().await {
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
                    .list_session_files(&session_id)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn obsolete_loader_routes_remain_forbidden() {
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
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        }
    }

    #[tokio::test]
    async fn http_boot_upload_rejects_non_httpboot_board() {
        for app in contract_routers().await {
            assert_eq!(
                create_board(&app, serde_json::to_value(sample_board("pxe-01")).unwrap()).await,
                StatusCode::CREATED
            );
            let session_id = create_session(&app, "rk3568").await;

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
                        .header("X-File-Path", "kernel.bin")
                        .body(Body::from("kernel-image"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn tftp_publication_survives_disconnect_but_not_failed_commit() -> anyhow::Result<()> {
        use futures_util::{StreamExt, poll};
        use ostool_service::persistence::query::Statement;
        use std::sync::atomic::Ordering::Acquire;

        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let response = app
            .clone()
            .oneshot(Request::get("/api/v1/admin/events?topics=server,tftp").body(Body::empty())?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let mut events = response.into_body().into_data_stream();
        let _initial = events.next().await.unwrap()?;
        // Live projection updates also advance the SSE cursor with an empty payload.
        let mut events = events.filter(|chunk| {
            std::future::ready(match chunk {
                Ok(bytes) => String::from_utf8_lossy(bytes).contains("\"invalidated\""),
                Err(_) => true,
            })
        });
        let original = state.config.read().await.tftp.clone();
        let desired = TftpConfig::Builtin(BuiltinTftpConfig::default_with_root(
            original.root_dir().join("other"),
        ));
        let update = || {
            super::update_tftp_config(
                State(state.clone()),
                Json(super::AdminTftpConfigUpdateRequest {
                    tftp: desired.clone(),
                    expected_revision: 1,
                }),
            )
        };
        // A deferred constraint fails at COMMIT, after the settings UPDATE succeeded.
        for sql in [
            "CREATE TABLE fail_commit (id TEXT REFERENCES board_records(id) DEFERRABLE INITIALLY DEFERRED)",
            "CREATE TRIGGER fail_settings AFTER UPDATE ON server_records WHEN NEW.name='settings' BEGIN INSERT INTO fail_commit VALUES ('missing'); END",
        ] {
            state
                .database
                .query(Statement::common(sql))
                .execute()
                .await?;
        }
        assert!(update().await.is_err());
        assert_eq!(state.settings_revision.load(Acquire), 1);
        assert_eq!(
            state
                .database
                .record_with_revision::<serde_json::Value>("settings")
                .await?
                .unwrap()
                .1,
            1
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), events.next())
                .await
                .is_err()
        );
        state
            .database
            .query(Statement::common("DROP TRIGGER fail_settings"))
            .execute()
            .await?;
        let guard = state.board_inventory_gate.lock().await;
        {
            let mut disconnected = Box::pin(update());
            assert!(poll!(&mut disconnected).is_pending());
        }
        drop(guard);
        let update = tokio::time::timeout(std::time::Duration::from_secs(4), events.next())
            .await?
            .unwrap()?;
        let message = std::str::from_utf8(&update)?;
        assert!(
            message.contains("server") && message.contains("tftp"),
            "{message}"
        );
        assert_eq!(state.settings_revision.load(Acquire), 2);
        let (stored, revision) = state
            .database
            .record_with_revision::<ostool_service::state::StoredSettings>("settings")
            .await?
            .unwrap();
        assert_eq!(revision, 2);
        assert_eq!(stored.tftp, desired);
        assert_eq!(state.config.read().await.tftp, original);
        Ok(())
    }

    #[tokio::test]
    async fn tftp_update_rejects_unusable_storage_without_switching_providers() {
        let (app, state) = test_router_and_state_with_config(|_| {}).await;
        let original = state.tftp_manager.clone();
        let root = tempdir().unwrap();
        let prefix = root.path().join("ostool");
        std::fs::create_dir(&prefix).unwrap();
        std::fs::write(prefix.join("sessions"), b"keep").unwrap();
        let config = TftpConfig::Builtin(BuiltinTftpConfig::default_with_root(root.path().into()));
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/tftp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({"tftp": config, "expected_revision": 1}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let message = std::str::from_utf8(&body).unwrap();
        assert!(message.contains("ReadWritePaths"));
        assert!(!message.contains(root.path().to_str().unwrap()));
        assert_eq!(std::fs::read(prefix.join("sessions")).unwrap(), b"keep");
        assert_eq!(
            state.config.read().await.tftp.root_dir(),
            original.root_dir()
        );
        assert!(Arc::ptr_eq(&original, &state.tftp_manager));
    }

    #[tokio::test]
    async fn local_tftp_uploads_return_download_urls_without_exposing_them_publicly() {
        let (app, state) = test_router_and_state_with_config(|config| {
            if let TftpConfig::Builtin(tftp) = &mut config.tftp {
                tftp.enabled = true;
                tftp.bind_addr = "127.0.0.1:1069".parse().unwrap();
            }
        })
        .await;
        assert_eq!(
            create_board(&app, sample_board("local-tftp")).await,
            StatusCode::CREATED
        );
        let sid = create_session(&app, "rk3568").await;
        let mut desired = state.config.read().await.tftp.clone();
        if let TftpConfig::Builtin(config) = &mut desired {
            config.root_dir = config.root_dir.join("next");
            config.enabled = false;
        }
        let saved = super::update_tftp_config(
            State(state.clone()),
            Json(super::AdminTftpConfigUpdateRequest {
                tftp: desired,
                expected_revision: 1,
            }),
        )
        .await
        .unwrap();
        assert!(saved.restart_required);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{sid}/files"))
                    .header("x-file-path", "kernel.fit")
                    .body(Body::from("fixture FIT"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let payload: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(
            payload["tftp_url"],
            format!("tftp://127.0.0.1:1069/ostool/sessions/{sid}/kernel.fit")
        );
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/sessions/{sid}/tftp"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(payload["server_ip"], "127.0.0.1");
        let manager = &state.tftp_manager;
        let file = manager
            .get_session_file(&sid, "kernel.fit")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            tokio::fs::read(&file.disk_path).await.unwrap(),
            b"fixture FIT"
        );
        // Even a changed in-memory edition must never disclose TFTP URLs publicly.
        state.config.write().await.edition = crate::config::Edition::Public;
        assert!(
            super::file_response(&state, file)
                .await
                .unwrap()
                .tftp_url
                .is_none()
        );
        state.shutdown_sessions().await.unwrap();
    }

    #[tokio::test]
    async fn session_file_endpoints_support_nested_paths() {
        for (app, state) in contract_runtimes().await {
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
            if state.policy.is_local() {
                assert_eq!(
                    uploaded["tftp_url"],
                    format!("tftp://127.0.0.1/ostool/sessions/{session_id}/boot/Image")
                );
            } else {
                assert!(uploaded["tftp_url"].is_null());
            }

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
    }

    #[tokio::test]
    async fn shared_session_http_works_without_tftp_and_expires_with_session() {
        for (app, state) in contract_with_config(|config| {
            let TftpConfig::Builtin(tftp) = &mut config.tftp else {
                panic!("expected builtin TFTP test configuration");
            };
            tftp.enabled = false;
        })
        .await
        {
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
            assert_eq!(
                profile.server_ip.as_deref(),
                state.policy.is_local().then_some("127.0.0.1")
            );
            assert_eq!(
                profile.http_base_url.unwrap().as_str(),
                "http://127.0.0.1:2999/"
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
                    "http://127.0.0.1:2999/share/sessions/{session_id}/tools/network/probe%20script.sh"
                )
            );

            let download_path =
                format!("/share/sessions/{session_id}/tools/network/probe%20script.sh");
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
    }

    #[tokio::test]
    async fn boot_profile_exposes_static_network_only_to_local_clients() {
        for (app, state) in contract_runtimes().await {
            assert_eq!(
            create_board(
                &app,
                json!({
                    "id": "static-profile",
                    "board_type": "rk3568",
                    "tags": [],
                    "serial": {"key":{"kind":"serial_number","value":"profile-console"},"baud_rate":115200},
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

            if state.policy.is_local() {
                assert_eq!(value["boot"]["network_mode"], "static_ip");
                assert_eq!(value["boot"]["board_ip"], "192.168.10.20");
                assert_eq!(value["boot"]["server_ip"], "192.168.10.2");
                assert_eq!(value["boot"]["netmask"], "255.255.255.0");
                assert_eq!(value["boot"]["gatewayip"], "192.168.10.1");
                assert_eq!(value["server_ip"], "192.168.10.2");
                assert_eq!(value["netmask"], "255.255.255.0");
            } else {
                assert_eq!(value["boot"]["network_mode"], "dhcp");
                for field in ["board_ip", "server_ip", "netmask", "gatewayip"] {
                    assert!(value["boot"][field].is_null());
                }
                assert!(value["server_ip"].is_null());
                assert!(value["netmask"].is_null());
            }
        }
    }

    #[tokio::test]
    async fn session_file_list_supports_multiple_paths_and_overwrite() {
        for app in contract_routers().await {
            assert_eq!(
                create_board(
                    &app,
                    serde_json::to_value(sample_board("list-files")).unwrap()
                )
                .await,
                StatusCode::CREATED
            );
            let session_id = create_session(&app, "rk3568").await;

            for (path, body) in [
                ("boot/Image", "v1"),
                ("boot/dtb/board.dtb", "dtb"),
                ("boot/Image", "updated-kernel"),
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("PUT")
                            .uri(format!("/api/v1/sessions/{session_id}/files"))
                            .header("X-File-Path", path)
                            .body(Body::from(body))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::CREATED);
            }

            let list_response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/v1/sessions/{session_id}/files"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(list_response.status(), StatusCode::OK);
            let list_body = to_bytes(list_response.into_body(), usize::MAX)
                .await
                .unwrap();
            let files: serde_json::Value = serde_json::from_slice(&list_body).unwrap();
            assert_eq!(files.as_array().unwrap().len(), 2);
            assert_eq!(
                files[0]["relative_path"],
                format!("ostool/sessions/{session_id}/boot/Image")
            );
            assert_eq!(files[0]["size"], "updated-kernel".len());
            assert_eq!(
                files[1]["relative_path"],
                format!("ostool/sessions/{session_id}/boot/dtb/board.dtb")
            );
        }
    }

    #[tokio::test]
    async fn session_file_upload_enforces_dynamic_limit() {
        let app = test_router().await;
        assert_eq!(
            create_board(
                &app,
                serde_json::to_value(sample_board("limited-files")).unwrap()
            )
            .await,
            StatusCode::CREATED
        );
        let session_id = create_session(&app, "rk3568").await;

        let initial_upload = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/files"))
                    .header("X-File-Path", "boot/Image")
                    .body(Body::from(vec![b'a'; 1024 * 1024]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(initial_upload.status(), StatusCode::CREATED);

        let update_limit = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/server-config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"expected_revision":1,"network":{"interface":"lo"},"upload_limits":{"session_file_max_mib":1}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(update_limit.status(), StatusCode::OK);

        let oversized = vec![b'b'; 1024 * 1024 + 1];
        let oversized_upload = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/sessions/{session_id}/files"))
                    .header("X-File-Path", "boot/Image")
                    .body(Body::from(oversized))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(oversized_upload.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let oversized_body = to_bytes(oversized_upload.into_body(), usize::MAX)
            .await
            .unwrap();
        let oversized_value: serde_json::Value = serde_json::from_slice(&oversized_body).unwrap();
        assert_eq!(oversized_value["code"], "payload_too_large");
        assert_eq!(
            oversized_value["message"],
            "session file upload body exceeds limit of 1 MiB"
        );
    }

    #[tokio::test]
    async fn nested_upload_method_is_not_supported() {
        for app in contract_routers().await {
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
            assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        }
    }

    #[tokio::test]
    async fn create_session_returns_created_when_board_is_available() {
        for app in contract_routers().await {
            let board = json!({
                "id": "demo-01",
                "board_type": "demo",
                "tags": [],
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
            assert_eq!(create_board(&app, board).await, StatusCode::CREATED);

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
            assert_eq!(value["board_id"], "demo-01");
            assert_eq!(value["serial_available"], true);
        }
    }

    #[tokio::test]
    async fn create_session_allocates_requested_board_id() {
        for app in contract_routers().await {
            for board_id in ["demo-01", "demo-02"] {
                let mut board = sample_board(board_id);
                board.board_type = "demo".to_string();
                board.serial.as_mut().unwrap().key.value = format!("/dev/serial/by-id/{board_id}");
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
    }

    #[tokio::test]
    async fn create_session_rejects_missing_requested_board_id() {
        for app in contract_routers().await {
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
                                "board_id": "missing-demo-01",
                                "required_tags": [],
                                "client_name": "test",
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["code"], "not_found");
            assert_eq!(value["message"], "board `missing-demo-01` not found");
        }
    }

    #[tokio::test]
    async fn create_session_returns_conflict_without_waiting_when_pool_is_busy() {
        for app in contract_routers().await {
            let board = json!({
                "id": "demo-01",
                "board_type": "demo",
                "tags": [],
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
            assert_eq!(create_board(&app, board).await, StatusCode::CREATED);

            let first = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/sessions")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "board_type": "demo",
                                "required_tags": [],
                                "client_name": "first",
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(first.status(), StatusCode::CREATED);

            let second = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/sessions")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "board_type": "demo",
                                "required_tags": [],
                                "client_name": "second",
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(second.status(), StatusCode::CONFLICT);
            let body = to_bytes(second.into_body(), usize::MAX).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["code"], "conflict");
            assert_eq!(value["message"], "no available board for type `demo`");
        }
    }

    #[tokio::test]
    async fn create_session_returns_not_found_when_board_type_is_missing() {
        for app in contract_routers().await {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/sessions")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "board_type": "missing-demo",
                                "required_tags": [],
                                "client_name": "test",
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["code"], "not_found");
            assert_eq!(value["message"], "board type `missing-demo` not found");
        }
    }

    #[tokio::test]
    async fn create_session_rejects_empty_board_type() {
        for app in contract_routers().await {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/sessions")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "board_type": "",
                                "required_tags": [],
                                "client_name": "test",
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["code"], "bad_request");
            assert_eq!(value["message"], "board_type must not be empty");
        }
    }

    #[tokio::test]
    async fn loader_image_routes_validate_size_and_delete_unreferenced_image() {
        for (app, runtime) in contract_runtimes().await {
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
            if runtime.policy.is_local() {
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                continue;
            }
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
    #[test]
    fn only_enabled_boards_claim_serial_ports_including_cross_role_use() {
        let mut owner = sample_board("owner");
        let mut draft = owner.clone();
        draft.id = "draft".into();
        let mut boards = BTreeMap::from([(owner.id.clone(), owner.clone())]);
        let error = ensure_unique_serial_ports(&boards, &draft, None).unwrap_err();
        assert_eq!(error.code, "serial_port_conflict");
        assert!(error.message.contains("owner"));
        draft.disabled = true;
        assert!(ensure_unique_serial_ports(&boards, &draft, None).is_ok());
        draft.disabled = false;
        owner.disabled = true;
        boards.insert(owner.id.clone(), owner.clone());
        assert!(ensure_unique_serial_ports(&boards, &draft, None).is_ok());
        owner.disabled = false;
        boards.insert(owner.id.clone(), owner.clone());
        draft.serial = None;
        draft.boot = BootConfig::Pxe(crate::config::PxeProfile::default());
        draft.power_management =
            PowerManagementConfig::ZhongshengRelay(crate::config::ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: owner.serial.unwrap().key,
            });
        assert!(ensure_unique_serial_ports(&boards, &draft, None).is_err());
        let mut self_conflict = sample_board("self");
        self_conflict.power_management = draft.power_management.clone();
        assert!(ensure_unique_serial_ports(&BTreeMap::new(), &self_conflict, None).is_err());
        self_conflict.disabled = true;
        assert!(ensure_unique_serial_ports(&BTreeMap::new(), &self_conflict, None).is_ok());
    }

    #[tokio::test]
    async fn disabled_serial_drafts_can_share_but_enable_rechecks_ownership() {
        let app = test_router().await;
        let mut first = sample_board("port-owner");
        assert_eq!(create_board(&app, &first).await, StatusCode::CREATED);
        let mut second = first.clone();
        second.id = "port-draft".into();
        second.disabled = true;
        assert_eq!(create_board(&app, &second).await, StatusCode::CREATED);
        let version = board_version(&app, "port-draft").await;
        let enable = || {
            let body = json!({
                "disabled": false,
                "expected_revision": version["revision"],
                "expected_incarnation": version["incarnation"],
            });
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/admin/boards/port-draft")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let response = app.clone().oneshot(enable()).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "serial_port_conflict");
        assert!(body["message"].as_str().unwrap().contains("port-owner"));
        first.disabled = true;
        assert_eq!(put_board(&app, &first.id, &first).await, StatusCode::OK);
        assert_eq!(
            app.clone().oneshot(enable()).await.unwrap().status(),
            StatusCode::OK
        );
    }
}
