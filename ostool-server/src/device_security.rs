//! Configured device LAN endpoints and optional encrypted credentials. Discovery never chooses the callback origin.

use crate::{AppState, api::error::ApiError, security::crypto};
use anyhow::{Context, ensure};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::get,
};
use ostool_core::resource::{BoardOperation, board_operation_denial};
use serde::{Deserialize, Serialize};

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, PartialEq, sqlx::FromRow)]
#[schemars(rename = "DeviceConnection")]
pub struct ConnectionView {
    pub board_id: String,
    pub incarnation: String,
    pub endpoint: Option<String>,
    pub ca_pem: Option<String>,
    pub configured: bool,
    pub revision: i64,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionInput {
    pub expected_incarnation: Option<String>,
    pub endpoint: String,
    pub token: Option<String>,
    pub ca_pem: Option<String>,
    pub expected_revision: Option<i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveConnectionQuery {
    expected_incarnation: Option<String>,
    expected_revision: Option<i64>,
}
pub use ostool_service::device::DeviceConnection;

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/v1/admin/boards/{id}/device-connection",
        get(view)
            .put(save_device_connection)
            .delete(remove_device_connection),
    )
}
async fn view(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ConnectionView>, ApiError> {
    state
        .database
        .connection_info(&id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("开发板不存在"))
}
async fn save_device_connection(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ConnectionInput>,
) -> Result<Json<ConnectionView>, ApiError> {
    let incarnation =
        ostool_service::api::router::expected_incarnation(input.expected_incarnation)?;
    let _inventory = state.board_inventory_gate.lock().await;
    state.board_store.check_parent(&id, &incarnation).await?;
    if !matches!(
        state.boards.read().await.get(&id).map(|board| &board.boot),
        Some(crate::BootConfig::UefiHttp(_))
    ) {
        return Err(ApiError::bad_request("此设备不使用网络装载器"));
    }
    let (endpoint, ca_pem) = normalize_connection(&input.endpoint, input.ca_pem)?;
    check_connection_operation(&state, &id).await?;
    let ciphertext = encrypt_token(&state, &id, input.token.as_deref()).await?;
    let revision = state
        .database
        .save_device_connection(
            &id,
            &incarnation,
            &endpoint,
            &ca_pem,
            ciphertext,
            input.expected_revision,
        )
        .await?;
    state.admin_events.boards_changed(&[&id]);
    Ok(Json(ConnectionView {
        board_id: id,
        incarnation,
        endpoint: Some(endpoint),
        ca_pem,
        configured: true,
        revision,
    }))
}
async fn remove_device_connection(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<RemoveConnectionQuery>,
) -> Result<StatusCode, ApiError> {
    let incarnation =
        ostool_service::api::router::expected_incarnation(query.expected_incarnation)?;
    let expected_revision = query
        .expected_revision
        .ok_or_else(|| ApiError::bad_request("expected_revision is required"))?;
    let _inventory = state.board_inventory_gate.lock().await;
    state.board_store.check_parent(&id, &incarnation).await?;
    check_connection_operation(&state, &id).await?;
    if state.config.read().await.edition.is_public()
        && state
            .boards
            .read()
            .await
            .get(&id)
            .is_some_and(|board| !board.disabled)
    {
        return Err(ApiError::conflict("请先禁用开发板再移除设备认证"));
    }
    state
        .database
        .remove_device_connection(&id, &incarnation, expected_revision)
        .await?;
    state.admin_events.boards_changed(&[&id]);
    Ok(StatusCode::NO_CONTENT)
}
async fn check_connection_operation(state: &AppState, id: &str) -> Result<(), ApiError> {
    let runtime = state
        .board_runtime_status(id)
        .await
        .ok_or_else(|| ApiError::not_found("开发板不存在"))?;
    if let Some((code, message)) =
        board_operation_denial(&runtime, BoardOperation::DeviceConnection)
    {
        return Err(ApiError::new(StatusCode::CONFLICT, code, message));
    }
    Ok(())
}

fn normalize_connection(
    endpoint: &str,
    ca_pem: Option<String>,
) -> Result<(String, Option<String>), ApiError> {
    let endpoint = validate_endpoint(endpoint)
        .map_err(|e| ApiError::bad_request(e.to_string()))?
        .origin()
        .ascii_serialization();
    if ca_pem.as_ref().is_some_and(|value| value.len() > 65536) {
        return Err(ApiError::bad_request("设备证书过大"));
    }
    let ca_pem = ca_pem.filter(|value| !value.trim().is_empty());
    if let Some(ca) = &ca_pem {
        reqwest::Certificate::from_pem(ca.as_bytes())
            .map_err(|_| ApiError::bad_request("设备 CA 证书无效"))?;
    }
    Ok((endpoint, ca_pem))
}

async fn encrypt_token(
    state: &AppState,
    id: &str,
    token: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let Some(token) = token.filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if !(32..=512).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(ApiError::bad_request(
            "设备凭据须为 32–512 个可打印 ASCII 字符",
        ));
    }
    let config = state.config.read().await;
    let key = config
        .security
        .mfa_encryption_key
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("请先配置部署主密钥 OSTOOL_MFA_ENCRYPTION_KEY"))?;
    Ok(Some(crypto::seal(
        key,
        &format!("device:{id}"),
        token.as_bytes(),
    )?))
}

fn validate_endpoint(value: &str) -> anyhow::Result<url::Url> {
    let url = url::Url::parse(value)?;
    if url.scheme() == "http" {
        return crate::device_network::http_origin(value);
    }
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/",
        "设备地址必须是设备内网 HTTP 或 HTTPS 来源地址，不能包含路径、凭据或查询参数"
    );
    Ok(url)
}

pub async fn connection(state: &AppState, id: &str) -> anyhow::Result<DeviceConnection> {
    let row = state
        .database
        .device_credentials(id)
        .await
        .context("failed to load device credentials")?
        .context("device endpoint is not configured")?;
    let endpoint = row.endpoint;
    let url = validate_endpoint(&endpoint).context("invalid stored device endpoint")?;
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(ciphertext) = row.token_ciphertext {
        let config = state.config.read().await;
        let key = config
            .security
            .mfa_encryption_key
            .as_deref()
            .context("device credential encryption key is unavailable")?;
        let token = crypto::open(key, &format!("device:{id}"), &ciphertext)
            .context("failed to decrypt device credential")?;
        let token = std::str::from_utf8(&token)?;
        let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))?;
        header.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, header);
    }
    let mut client = reqwest::Client::builder()
        .https_only(url.scheme() == "https")
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(3))
        .read_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(300))
        .default_headers(headers);
    if let Some(ca) = row.ca_pem {
        client = client.add_root_certificate(
            reqwest::Certificate::from_pem(ca.as_bytes())
                .context("invalid device CA certificate")?,
        );
    }
    Ok(DeviceConnection {
        endpoint,
        client: client
            .build()
            .context("failed to build device HTTP client")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn public_axloader_connection_supports_plain_http_without_credentials() {
        let root = tempfile::tempdir().unwrap();
        let config = crate::ServerConfig {
            runtime: ostool_service::RuntimeConfig {
                data_dir: root.path().join("data"),

                ..Default::default()
            },
            ..Default::default()
        };
        let state = crate::test_support::build_test_app_state(
            root.path().join("server.env"),
            config.clone(),
            crate::tftp::service::build_tftp_manager(&config.tftp),
        )
        .await
        .unwrap();
        let board: crate::BoardConfig = serde_json::from_value(serde_json::json!({
            "id":"http-device", "board_type":"http", "serial":null,
            "boot":{"kind":"httpboot"}, "network_identity":{"mac_address":"02:00:00:00:00:42"},
            "power_management":{"kind":"custom","power_on_cmd":"true","power_off_cmd":"true"}
        }))
        .unwrap();
        state.board_store.write_board(&board).await.unwrap();
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        state.config.write().await.edition = crate::config::Edition::Public;
        let app = axum::Router::new().route(
            "/api/v1/status",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                assert!(!headers.contains_key(axum::http::header::AUTHORIZATION));
                "plain axloader HTTP"
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let _ = save_device_connection(
            State(state.clone()),
            Path(board.id.clone()),
            Json(ConnectionInput {
                expected_incarnation: Some(
                    state
                        .board_store
                        .version(&board.id)
                        .await
                        .unwrap()
                        .unwrap()
                        .incarnation,
                ),
                endpoint: endpoint.clone(),
                token: None,
                ca_pem: None,
                expected_revision: None,
            }),
        )
        .await
        .unwrap();
        let device = connection(&state, &board.id).await.unwrap();
        assert_eq!(device.endpoint, endpoint);
        assert_eq!(
            device
                .client
                .get(format!("{endpoint}/api/v1/status"))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "plain axloader HTTP"
        );
        server.abort();
    }
    #[tokio::test]
    async fn public_device_authentication_can_only_be_removed_after_disabling() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::ServerConfig {
            runtime: ostool_service::RuntimeConfig {
                data_dir: root.path().join("data"),

                ..Default::default()
            },
            ..Default::default()
        };
        config.security.mfa_encryption_key =
            Some("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=".into());
        let state = crate::test_support::build_test_app_state(
            root.path().join("server.env"),
            config.clone(),
            crate::tftp::service::build_tftp_manager(&config.tftp),
        )
        .await
        .unwrap();
        let mut board: crate::BoardConfig = serde_json::from_value(serde_json::json!({
            "id": "provisioned", "board_type": "http", "notes": null,
            "serial": null, "boot": {"kind":"httpboot"},
            "network_identity": {"mac_address":"02:00:00:00:00:01"},
            "power_management": {"kind":"custom", "power_on_cmd":"true", "power_off_cmd":"true"}
        }))
        .unwrap();
        state.board_store.write_board(&board).await.unwrap();
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        let Json(view) = save_device_connection(
            State(state.clone()),
            Path(board.id.clone()),
            Json(ConnectionInput {
                expected_incarnation: Some(
                    state
                        .board_store
                        .version(&board.id)
                        .await
                        .unwrap()
                        .unwrap()
                        .incarnation,
                ),
                endpoint: "https://board.test".into(),
                ca_pem: None,
                token: Some("0123456789abcdef0123456789abcdef".into()),
                expected_revision: None,
            }),
        )
        .await
        .unwrap();
        assert!(view.configured);
        state.config.write().await.edition = crate::config::Edition::Public;
        assert!(
            remove_device_connection(
                State(state.clone()),
                Path(board.id.clone()),
                Query(RemoveConnectionQuery {
                    expected_incarnation: Some(view.incarnation.clone()),
                    expected_revision: Some(1),
                }),
            )
            .await
            .is_err()
        );
        assert!(
            state
                .database
                .connection_info(&board.id)
                .await
                .unwrap()
                .unwrap()
                .configured
        );
        board.disabled = true;
        state.board_store.write_board(&board).await.unwrap();
        state
            .boards
            .write()
            .await
            .insert(board.id.clone(), board.clone());
        assert_eq!(
            remove_device_connection(
                State(state.clone()),
                Path(board.id.clone()),
                Query(RemoveConnectionQuery {
                    expected_incarnation: Some(view.incarnation.clone()),
                    expected_revision: Some(1),
                }),
            )
            .await
            .unwrap(),
            StatusCode::NO_CONTENT
        );
        assert!(
            !state
                .database
                .connection_info(&board.id)
                .await
                .unwrap()
                .unwrap()
                .configured
        );
    }

    #[test]
    fn device_origins_allow_lan_http_without_inline_credentials_or_paths() {
        for value in [
            "http://8.8.8.8:9000",
            "http://0.0.0.0:9000",
            "http://device.example.com:9000",
            "https://user:secret@board.test",
            "https://board.test/path",
            "https://board.test/?token=secret",
        ] {
            assert!(validate_endpoint(value).is_err(), "{value}");
        }
        assert!(validate_endpoint("https://board.test:9443").is_ok());
        assert!(validate_endpoint("http://192.168.10.20:8080").is_ok());
        assert!(validate_endpoint("http://127.0.0.1:9000").is_ok());
    }
}

/// Opaque, short-lived file capabilities for devices that cannot hold a user login.
/// Only hashes are stored; a capability grants one immutable file, never a directory.
pub async fn file_url(state: &AppState, sid: &str, path: &str) -> anyhow::Result<url::Url> {
    let config = state.config.read().await;
    if !config.edition.is_public() && config.http_boot.listen_addr.is_none() {
        let mut url = url::Url::parse(
            config
                .auth
                .public_base_url
                .as_deref()
                .context("service origin is unavailable")?,
        )?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| anyhow::anyhow!("invalid service origin"))?;
            segments.pop_if_empty().extend(["share", "sessions", sid]);
            for segment in crate::tftp::files::normalize_relative_path(path)?.split('/') {
                segments.push(segment);
            }
        }
        drop(config);
        ensure!(
            state.session_files.get(sid, path).await?.is_some(),
            "session file missing"
        );
        return Ok(url);
    }
    drop(config);
    let file = state
        .session_files
        .get(sid, path)
        .await?
        .context("session file missing")?;
    let session = state.session_state(sid).await.context("session ended")?;
    ensure!(
        !session.is_stop_requested() && !session.is_releasing(),
        "session ended"
    );
    let token = crypto::random_token();
    state
        .database
        .grant_device_file(file.id, crypto::hash(&token))
        .await?;
    let mut base = crate::device_network::file_base_url(&*state.config.read().await)?;
    base.set_path(&format!("/device-files/{}", file.id));
    base.query_pairs_mut().append_pair("token", &token);
    Ok(base)
}
#[derive(Deserialize)]
pub struct FileQuery {
    #[serde(default)]
    token: String,
}
pub async fn download(
    State(state): State<AppState>,
    Path(id): Path<uuid::Uuid>,
    axum::extract::Query(query): axum::extract::Query<FileQuery>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, ApiError> {
    if query.token.len() > 128 {
        return Err(ApiError::unauthorized("设备文件凭据无效"));
    }
    let public = state.config.read().await.edition.is_public();
    let sid = state
        .database
        .authorized_file_session(id, crypto::hash(&query.token), public)
        .await?
        .ok_or_else(|| ApiError::unauthorized("设备文件凭据无效或已过期"))?;
    let session = state
        .session_state(&sid)
        .await
        .ok_or_else(|| ApiError::not_found("会话已结束"))?;
    if session.is_stop_requested()
        || session.is_releasing()
        || session.snapshot().await.expires_at <= chrono::Utc::now()
    {
        return Err(ApiError::not_found("会话已结束"));
    }
    // Resolve the exact authorized version. A concurrent replacement at the same
    // path must never upgrade an old capability to the replacement's contents.
    let file = state
        .session_files
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("设备文件已失效"))?;
    ostool_service::uploads::read_stored_file_response(&state, file, &headers).await
}
