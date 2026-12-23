//! Integration tests for serial WebSocket session lifecycle.
#![cfg(unix)]
#[path = "support/database.rs"]
mod test_database;
use ostool_server::build_app_state;
use ostool_service::persistence::query::Statement;

use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use futures_util::{SinkExt, StreamExt};
use ostool_server::{
    BoardConfig, BootConfig, BuiltinTftpConfig, CustomPowerManagement, PowerManagementConfig,
    SerialConfig, SerialPortKey, SerialPortKeyKind, ServerConfig, TftpConfig, UbootProfile,
    UploadLimitsConfig,
    tftp::service::{TftpManager, build_tftp_manager},
};
use serialport::{SerialPort, TTYPort};
use tokio::{net::TcpStream, sync::oneshot};
use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};
use tower::ServiceExt;
use url::Url;

const TEST_BOARD_ID: &str = "custom-board-1";
const TEST_BOARD_TYPE: &str = "custom-demo";
const TEST_SERIAL_BAUD_RATE: u32 = 115_200;
const EXPECTED_SERIAL_PAYLOAD: &[u8] = b"hello from board\n";
// Startup includes PostgreSQL schema migrations and administrator password hashing.
const SERVER_START_TIMEOUT: Duration = Duration::from_secs(30);
const FAST_ASSERT_TIMEOUT: Duration = Duration::from_millis(800);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Copy)]
enum ClientShutdownMode {
    GracefulClose,
    ProtocolClose,
    ManagedProtocolClose,
    ServerStop,
    ServerStopSilentPeer,
    AbruptDrop,
}

struct TestServerHandle {
    base_url: String,
    app: Router,
    state: ostool_server::AppState,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: thread::JoinHandle<Result<()>>,
}

impl TestServerHandle {
    fn shutdown(mut self) -> Result<()> {
        if let Some(shutdown_tx) = self.shutdown_tx.take() {
            let _ = shutdown_tx.send(());
        }
        self.join
            .join()
            .map_err(|_| anyhow!("server thread panicked"))?
    }
}

#[derive(Debug, serde::Deserialize)]
struct SessionCreatedResponse {
    session_id: String,
    board_id: String,
    ws_url: Option<String>,
}

fn sample_board_with_power_on(
    serial_port: String,
    power_on_cmd: String,
    resource_id: String,
) -> BoardConfig {
    BoardConfig {
        allow_instant_use: false,
        reset_command: None,
        id: TEST_BOARD_ID.into(),
        board_type: TEST_BOARD_TYPE.into(),
        tags: vec![],
        serial: Some(SerialConfig {
            key: SerialPortKey {
                kind: SerialPortKeyKind::UsbPath,
                value: serial_port,
            },
            baud_rate: TEST_SERIAL_BAUD_RATE,
            resolved_device_path: None,
            resolved_usb_path: None,
        }),
        power_management: PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: Some(resource_id),
            power_on_cmd,
            power_off_cmd: "true".into(),
        }),
        boot: BootConfig::Uboot(UbootProfile {
            use_tftp: false,
            dtb_name: None,
            ..Default::default()
        }),
        network_identity: None,
        notes: None,
        disabled: false,
    }
}

/// Starts an in-process ostool-server with one board and PTY serial port.
fn spawn_test_server(root: &Path, serial_port: String) -> Result<TestServerHandle> {
    spawn_test_server_with_power_on(root, serial_port, "true".into())
}

fn spawn_test_server_with_power_on(
    root: &Path,
    serial_port: String,
    power_on_cmd: String,
) -> Result<TestServerHandle> {
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    let tftp_root = root.join("tftp-root");
    let http_boot_root = root.join("http-boot");

    let mut tftp = BuiltinTftpConfig::default_with_root(tftp_root);
    tftp.enabled = false;

    let config = ServerConfig {
        runtime: ostool_service::RuntimeConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            network_test: ostool_server::config::NetworkTestConfig::default(),
            data_dir,
            tftp: TftpConfig::Builtin(tftp),
            http_boot: ostool_server::config::HttpBootConfig::default_with_root(http_boot_root),
            loader_network: ostool_server::LoaderNetworkConfig::default(),
            virtual_qemu: ostool_server::VirtualQemuConfig::default(),
            network: ostool_server::TftpNetworkConfig {
                interface: "lo".into(),
            },
            upload_limits: UploadLimitsConfig::default(),
        },
        security: Default::default(),
        audit: Default::default(),
        edition: ostool_server::config::Edition::Local,
        database: ostool_server::config::DatabaseConfig::default(),
        auth: ostool_server::config::AuthConfig::default(),
    };
    let board = sample_board_with_power_on(serial_port, power_on_cmd, root.display().to_string());
    let (addr_tx, addr_rx) = mpsc::channel::<
        std::result::Result<(SocketAddr, Router, ostool_server::AppState), String>,
    >();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let config_path_for_thread = config_path.clone();
    let addr_tx_for_start = addr_tx.clone();

    let join = thread::spawn(move || -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("failed to build server runtime")?;

        let result: Result<()> = runtime.block_on(async move {
            let mut config = config;
            let database =
                test_database::prepare_backend(true, &config_path_for_thread, &mut config).await?;
            ostool_server::persistence::BoardStore::new(database)
                .write_board(&board)
                .await?;
            let tftp_manager: Arc<dyn TftpManager> = build_tftp_manager(&config.tftp);
            let state =
                build_app_state(config_path_for_thread, config, tftp_manager.clone()).await?;
            state.ensure_data_dirs().await?;
            for (board_id, err) in state.power_off_all_boards_on_startup().await {
                log::warn!(
                    "failed to power off board `{board_id}` during test server startup: {err}"
                );
            }
            tftp_manager.start_if_needed().await?;

            let gc_state = state.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if let Err(err) = gc_state.cleanup_expired_sessions().await {
                        log::warn!(
                            "failed to cleanup expired sessions in integration test: {err:#}"
                        );
                    }
                }
            });

            let app = test_database::authenticated_router(&state).await?;
            let listen_addr = state.config.read().await.listen_addr;
            let listener = tokio::net::TcpListener::bind(listen_addr).await?;
            let local_addr = listener.local_addr()?;
            addr_tx_for_start
                .send(Ok((local_addr, app.clone(), state)))
                .map_err(|_| anyhow!("failed to publish test server listen address"))?;

            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await?;
            Ok(())
        });

        if let Err(err) = &result {
            let _ = addr_tx.send(Err(err.to_string()));
        }
        result
    });

    let (addr, app, state) = match addr_rx.recv_timeout(SERVER_START_TIMEOUT) {
        Ok(Ok(server)) => server,
        Ok(Err(err)) => return Err(anyhow!("test server failed to start: {err}")),
        Err(_) => return Err(anyhow!("timed out waiting for test server listen address")),
    };

    Ok(TestServerHandle {
        base_url: format!("http://{addr}"),
        app,
        state,
        shutdown_tx: Some(shutdown_tx),
        join,
    })
}

fn run_delayed_client_write_case() -> Result<()> {
    let temp = tempfile::tempdir().context("failed to create tempdir")?;
    let gate_path = temp.path().join("power-on-ready");
    let power_on_cmd = format!(
        "while [ ! -f '{}' ]; do sleep 0.05; done",
        gate_path.display()
    );
    let (mut serial_master, mut serial_handle) =
        TTYPort::pair().context("failed to create PTY pair")?;
    serial_handle
        .set_exclusive(false)
        .context("failed to disable PTY exclusivity")?;
    serial_master
        .set_timeout(POLL_INTERVAL)
        .context("failed to configure PTY timeout")?;
    let serial_port = serial_handle.name().context("failed to get PTY path")?;
    drop(serial_handle);

    let server = spawn_test_server_with_power_on(temp.path(), serial_port, power_on_cmd)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to build client runtime")?;

    let (created, mut websocket) = runtime.block_on(async {
        wait_for_server_ready(&server.base_url).await?;
        let created = create_session(&server.app).await?;
        let ws_url = resolve_ws_url(
            &server.base_url,
            created.ws_url.as_deref().context("missing websocket URL")?,
        )?;
        let (mut websocket, _) = tokio_tungstenite::connect_async(ws_url.as_str())
            .await
            .with_context(|| format!("failed to connect websocket {ws_url}"))?;
        wait_for_opened(&mut websocket).await?;
        websocket
            .send(Message::Binary(b"early-input".to_vec().into()))
            .await
            .context("failed to send early websocket input")?;
        Ok::<_, anyhow::Error>((created, websocket))
    })?;

    assert_no_serial_payload(&mut serial_master, Duration::from_millis(300))?;

    std::fs::write(&gate_path, b"ready").context("failed to release power-on gate")?;
    let payload = read_serial_master_payload(&mut serial_master, b"early-input")?;
    assert_eq!(payload, b"early-input");

    runtime.block_on(async {
        websocket
            .send(Message::Text(r#"{"type":"close"}"#.to_string().into()))
            .await
            .context("failed to send websocket close control message")?;
        wait_for_closed(&mut websocket, CloseCode::Normal).await?;
        wait_for_session_release(&server.app, &created.session_id).await
    })?;
    server.shutdown()
}

fn assert_no_serial_payload(port: &mut TTYPort, duration: Duration) -> Result<()> {
    let deadline = Instant::now() + duration;
    let mut buffer = [0u8; 64];
    loop {
        match port.read(&mut buffer) {
            Ok(read) if read > 0 => bail!(
                "serial received payload before power-on completed: {:?}",
                &buffer[..read]
            ),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) => return Err(err).context("failed to read PTY while checking early input"),
        }
        if Instant::now() >= deadline {
            return Ok(());
        }
    }
}

fn read_serial_master_payload(port: &mut TTYPort, expected: &[u8]) -> Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut payload = Vec::new();
    let mut buffer = [0u8; 64];
    while Instant::now() < deadline {
        match port.read(&mut buffer) {
            Ok(read) if read > 0 => {
                payload.extend_from_slice(&buffer[..read]);
                if payload.len() >= expected.len() {
                    return Ok(payload);
                }
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) => return Err(err).context("failed to read PTY serial payload"),
        }
    }
    bail!(
        "timed out waiting for PTY serial payload `{}`; got `{}`",
        String::from_utf8_lossy(expected),
        String::from_utf8_lossy(&payload)
    )
}

fn run_ws_lifecycle_case(mode: ClientShutdownMode) -> Result<()> {
    let temp = tempfile::tempdir().context("failed to create tempdir")?;
    let (mut serial_master, mut serial_handle) =
        TTYPort::pair().context("failed to create PTY pair")?;
    serial_handle
        .set_exclusive(false)
        .context("failed to disable PTY exclusivity")?;
    let serial_port = serial_handle.name().context("failed to get PTY path")?;
    drop(serial_handle);

    let server = spawn_test_server(temp.path(), serial_port)?;
    let (serial_ready_tx, serial_ready_rx) = mpsc::channel::<()>();
    let base_url = server.base_url.clone();
    let app = server.app.clone();
    let client_thread = thread::spawn(move || -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("failed to build client runtime")?;
        runtime.block_on(run_client_flow(&app, &base_url, mode, serial_ready_tx))
    });

    if !matches!(mode, ClientShutdownMode::ManagedProtocolClose)
        && let Ok(()) = serial_ready_rx.recv_timeout(Duration::from_secs(3))
    {
        serial_master
            .write_all(EXPECTED_SERIAL_PAYLOAD)
            .context("failed to write PTY payload")?;
        serial_master
            .flush()
            .context("failed to flush PTY payload")?;
    }

    let client_result = client_thread
        .join()
        .map_err(|_| anyhow!("client thread panicked"))?;
    let shutdown_result = server.shutdown();

    client_result?;
    shutdown_result
}

/// Drives one client session through power-on, serial I/O, and release assertions.
async fn run_client_flow(
    app: &Router,
    base_url: &str,
    mode: ClientShutdownMode,
    serial_ready_tx: mpsc::Sender<()>,
) -> Result<()> {
    wait_for_server_ready(base_url).await?;

    let created = create_session(app).await?;
    assert_eq!(created.board_id, TEST_BOARD_ID);
    if matches!(mode, ClientShutdownMode::ManagedProtocolClose) {
        let response = app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/api/v1/sessions/{}/uboot/prepare",
                    created.session_id
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"commands":[],"timeout_secs":30}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
    }
    let ws_url = resolve_ws_url(
        base_url,
        created.ws_url.as_deref().context("missing websocket URL")?,
    )?;
    let (mut websocket, _) = tokio_tungstenite::connect_async(ws_url.as_str())
        .await
        .with_context(|| format!("failed to connect websocket {ws_url}"))?;

    if matches!(mode, ClientShutdownMode::ManagedProtocolClose) {
        assert_protocol_close(&mut websocket, CloseCode::Away).await?;
        wait_for_session_release(app, &created.session_id).await?;
        return Ok(());
    }

    wait_for_opened(&mut websocket).await?;

    serial_ready_tx
        .send(())
        .map_err(|_| anyhow!("failed to signal PTY writer"))?;
    let payload = read_binary_payload(&mut websocket).await?;
    assert_eq!(payload, EXPECTED_SERIAL_PAYLOAD);

    match mode {
        ClientShutdownMode::GracefulClose => {
            websocket
                .send(Message::Text(r#"{"type":"close"}"#.to_string().into()))
                .await
                .context("failed to send websocket close control message")?;
            wait_for_closed(&mut websocket, CloseCode::Normal).await?;
        }
        ClientShutdownMode::ProtocolClose => {
            assert_protocol_close(&mut websocket, CloseCode::Normal).await?;
        }
        ClientShutdownMode::ServerStop | ClientShutdownMode::ServerStopSilentPeer => {
            let delete_app = app.clone();
            let id = created.session_id.clone();
            let deleting = tokio::spawn(async move {
                delete_app
                    .oneshot(
                        Request::delete(format!("/api/v1/sessions/{id}"))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
            });
            if matches!(mode, ClientShutdownMode::ServerStopSilentPeer) {
                loop {
                    let message = tokio::time::timeout(Duration::from_secs(2), websocket.next())
                        .await?
                        .context("missing server close frame")??;
                    if matches!(message, Message::Close(_)) {
                        break;
                    }
                }
                // Do not flush the automatically queued Close reply: the server
                // must time out its handshake and still release the session.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let pending = app
                    .clone()
                    .oneshot(
                        Request::get(format!("/api/v1/sessions/{}", created.session_id))
                            .body(Body::empty())?,
                    )
                    .await?;
                assert_eq!(
                    pending.status(),
                    StatusCode::OK,
                    "server discarded the socket before waiting for its Close acknowledgement"
                );
                wait_for_session_release_with_timeout(
                    app,
                    &created.session_id,
                    Duration::from_secs(3),
                )
                .await?;
                drop(websocket);
            } else {
                wait_for_closed(&mut websocket, CloseCode::Normal).await?;
            }
            assert_eq!(deleting.await??.status(), StatusCode::ACCEPTED);
        }
        ClientShutdownMode::ManagedProtocolClose => unreachable!(),
        ClientShutdownMode::AbruptDrop => {
            drop(websocket);
        }
    }

    wait_for_session_release(app, &created.session_id).await?;
    Ok(())
}

async fn assert_protocol_close<S>(
    websocket: &mut tokio_tungstenite::WebSocketStream<S>,
    code: CloseCode,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    let requested = CloseFrame {
        code,
        reason: "validation close".into(),
    };
    websocket
        .send(Message::Close(Some(requested.clone())))
        .await?;
    let reply = tokio::time::timeout(Duration::from_secs(2), websocket.next())
        .await
        .context("timed out waiting for protocol close acknowledgement")?
        .context("connection ended without protocol close acknowledgement")?
        .context("connection failed before protocol close acknowledgement")?;
    assert_eq!(reply, Message::Close(Some(requested)));
    Ok(())
}

async fn wait_for_server_ready(base_url: &str) -> Result<()> {
    let base = Url::parse(base_url).with_context(|| format!("invalid base URL `{base_url}`"))?;
    let host = base
        .host_str()
        .ok_or_else(|| anyhow!("test server URL has no host"))?;
    let port = base
        .port_or_known_default()
        .ok_or_else(|| anyhow!("test server URL has no port"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect((host, port)).await.is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for test server readiness");
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

// Exercise REST setup and assertions directly through the router; the listener is only needed for
// the WebSocket lifecycle under test.
async fn create_session(app: &Router) -> Result<SessionCreatedResponse> {
    create_session_with_token(app, None).await
}
async fn create_session_with_token(
    app: &Router,
    token: Option<&str>,
) -> Result<SessionCreatedResponse> {
    let request = serde_json::json!({
        "board_type": TEST_BOARD_TYPE,
        "required_tags": [],
        "client_name": "integration-test",
    })
    .to_string();
    let mut builder =
        Request::post("/api/v1/sessions").header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(request))?)
        .await
        .expect("router service is infallible");
    let status = response.status();
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .context("failed to read session response")?;
    if status != StatusCode::CREATED {
        bail!(
            "unexpected create session status {}: {}",
            status,
            String::from_utf8_lossy(&body)
        );
    }
    serde_json::from_slice(&body).context("failed to parse session response")
}

async fn wait_for_opened<S>(websocket: &mut S) -> Result<()>
where
    S: futures_util::Stream<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let message =
            tokio::time::timeout(remaining.max(Duration::from_millis(10)), websocket.next())
                .await
                .context("timed out waiting for websocket opened event")?
                .ok_or_else(|| anyhow!("websocket closed before opened event"))?
                .context("failed to read websocket opened event")?;
        match message {
            Message::Text(text) if text.contains(r#""type":"opened""#) => return Ok(()),
            Message::Text(text) if text.contains(r#""type":"error""#) => {
                bail!("received websocket error before opened: {text}");
            }
            Message::Close(frame) => bail!("websocket closed before opened: {frame:?}"),
            _ => {}
        }
    }
}

/// Reads the first binary payload from the serial WebSocket.
async fn read_binary_payload<S>(websocket: &mut S) -> Result<Vec<u8>>
where
    S: futures_util::Stream<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let message =
            tokio::time::timeout(remaining.max(Duration::from_millis(10)), websocket.next())
                .await
                .context("timed out waiting for serial payload")?
                .ok_or_else(|| anyhow!("websocket closed before serial payload"))?
                .context("failed to read websocket payload")?;
        match message {
            Message::Binary(bytes) => return Ok(bytes.to_vec()),
            Message::Text(text) if text.contains(r#""type":"error""#) => {
                bail!("received websocket error while waiting for serial payload: {text}");
            }
            Message::Close(frame) => bail!("websocket closed before serial payload: {frame:?}"),
            _ => {}
        }
    }
}

/// Waits until the serial WebSocket reports closed or the connection closes.
async fn wait_for_closed<S>(websocket: &mut S, expected_code: CloseCode) -> Result<()>
where
    S: futures_util::Stream<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_closed_control = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let message =
            tokio::time::timeout(remaining.max(Duration::from_millis(10)), websocket.next())
                .await
                .context("timed out waiting for websocket close")?;
        let message = message.context("websocket ended without a Close frame")?;
        match message.context("failed to read websocket close message")? {
            Message::Text(text) if text.contains(r#""type":"closed""#) => {
                saw_closed_control = true;
            }
            Message::Text(text) if text.contains(r#""type":"error""#) => {
                bail!("received websocket error while waiting for close: {text}");
            }
            Message::Close(frame) => {
                assert!(saw_closed_control, "missing closed application event");
                assert_eq!(frame.as_ref().map(|f| f.code), Some(expected_code));
                websocket
                    .flush()
                    .await
                    .context("failed to acknowledge server close")?;
                return Ok(());
            }
            _ => {}
        }
    }
}

async fn wait_for_session_release(app: &Router, session_id: &str) -> Result<()> {
    wait_for_session_release_with_timeout(app, session_id, FAST_ASSERT_TIMEOUT).await
}

async fn wait_for_session_release_with_timeout(
    app: &Router,
    session_id: &str,
    timeout: Duration,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let response = app
            .clone()
            .oneshot(Request::get(format!("/api/v1/sessions/{session_id}")).body(Body::empty())?)
            .await
            .expect("router service is infallible");
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let body = to_bytes(response.into_body(), 1024 * 1024)
                .await
                .context("failed to read session response")?;
            bail!(
                "timed out waiting for session `{session_id}` release, last status: {status}, body: {}",
                String::from_utf8_lossy(&body)
            );
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

fn resolve_ws_url(base_url: &str, ws_path: &str) -> Result<Url> {
    let base = Url::parse(base_url).with_context(|| format!("invalid base URL `{base_url}`"))?;
    if ws_path.starts_with("ws://") || ws_path.starts_with("wss://") {
        return Url::parse(ws_path).with_context(|| format!("invalid websocket URL `{ws_path}`"));
    }

    let ws_scheme = if base.scheme() == "https" {
        "wss"
    } else {
        "ws"
    };
    let mut ws_base = base;
    ws_base
        .set_scheme(ws_scheme)
        .map_err(|_| anyhow!("failed to set websocket scheme"))?;
    ws_base
        .join(ws_path)
        .with_context(|| format!("failed to resolve websocket path `{ws_path}`"))
}

#[test]
fn graceful_ws_close_powers_off_and_releases_session() -> Result<()> {
    run_ws_lifecycle_case(ClientShutdownMode::GracefulClose)
}

#[test]
fn protocol_ws_close_acknowledges_and_releases_session() -> Result<()> {
    run_ws_lifecycle_case(ClientShutdownMode::ProtocolClose)
}

#[test]
fn browser_ws_close_reports_1000_and_clean_handshake() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (_master, mut handle) = TTYPort::pair()?;
    handle.set_exclusive(false)?;
    let path = handle.name().context("missing PTY path")?;
    drop(handle);
    let server = spawn_test_server(temp.path(), path)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let created = create_session(&server.app).await?;
        let url = resolve_ws_url(&server.base_url, created.ws_url.as_deref().unwrap())?;
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ws-close.mjs");
        let output = tokio::time::timeout(
            Duration::from_secs(8),
            tokio::process::Command::new("node")
                .arg(fixture)
                .arg(url.as_str())
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        anyhow::ensure!(
            output.status.success(),
            "browser close failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let closed: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(closed["code"], 1000);
        assert_eq!(closed["wasClean"], true);
        wait_for_session_release(&server.app, &created.session_id).await
    });
    let shutdown = server.shutdown();
    result?;
    shutdown
}

#[test]
fn managed_boot_protocol_ws_close_acknowledges_and_releases_session() -> Result<()> {
    run_ws_lifecycle_case(ClientShutdownMode::ManagedProtocolClose)
}

#[test]
fn server_stop_completes_ws_close_and_releases_session() -> Result<()> {
    run_ws_lifecycle_case(ClientShutdownMode::ServerStop)
}

#[test]
fn silent_peer_cannot_block_session_release_during_ws_close() -> Result<()> {
    run_ws_lifecycle_case(ClientShutdownMode::ServerStopSilentPeer)
}

#[test]
fn abrupt_ws_drop_powers_off_and_releases_session() -> Result<()> {
    run_ws_lifecycle_case(ClientShutdownMode::AbruptDrop)
}

#[test]
fn websocket_buffers_client_serial_input_until_power_on_finishes() -> Result<()> {
    run_delayed_client_write_case()
}

#[test]
fn serial_open_failure_reports_error_and_releases_session() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let missing_serial = temp.path().join("disconnected-serial");
    let server = spawn_test_server(temp.path(), missing_serial.display().to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let created = create_session(&server.app).await?;
        let url = resolve_ws_url(&server.base_url, created.ws_url.as_deref().unwrap())?;
        let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await?;
        let message = tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await?
            .context("WebSocket closed without reporting serial open failure")??;
        let Message::Text(text) = message else {
            bail!("expected serial error, got {message:?}");
        };
        let error: serde_json::Value = serde_json::from_str(&text)?;
        anyhow::ensure!(error["type"] == "error", "{text}");
        anyhow::ensure!(
            error["message"]
                .as_str()
                .unwrap_or_default()
                .contains("设备连接失败，请联系管理员"),
            "{text}"
        );
        wait_for_closed(&mut ws, CloseCode::Error).await?;
        wait_for_session_release(&server.app, &created.session_id).await?;
        // A failed open must not leave a lease renewed indefinitely by its client.
        let next = create_session(&server.app).await?;
        anyhow::ensure!(next.board_id == TEST_BOARD_ID);
        Ok(())
    });
    let shutdown = server.shutdown();
    result?;
    shutdown
}

#[test]
fn revoked_public_login_closes_serial_and_releases_the_board() -> Result<()> {
    public_credential_ending_closes_serial(false)
}

#[test]
fn unrefreshed_expired_access_closes_serial_and_releases_the_board() -> Result<()> {
    public_credential_ending_closes_serial(true)
}

fn public_credential_ending_closes_serial(expire_access: bool) -> Result<()> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let temp = tempfile::tempdir()?;
    let (_serial_master, mut serial_handle) = TTYPort::pair()?;
    serial_handle.set_exclusive(false)?;
    let serial_port = serial_handle.name().context("PTY path")?;
    drop(serial_handle);
    let server = spawn_test_server(temp.path(), serial_port)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        {
            let mut config = server.state.config.write().await;
            config.edition = ostool_server::config::Edition::Public;
            config.auth.enabled = true;
            config.auth.public_base_url = Some(server.base_url.clone());
        }
        let user = server
            .state
            .database
            .create_user(
                "serial",
                "serial@security.test",
                "serial-security-password-123",
                None,
                true,
            )
            .await?;
        let auth = server.state.config.read().await.auth.clone();
        let grant = server
            .state
            .database
            .issue_grant(user, "ostool-cli", "board:operate offline_access", &auth)
            .await?;
        let created = create_session_with_token(&server.app, Some(&grant.access_token)).await?;
        let ws_url = resolve_ws_url(
            &server.base_url,
            created.ws_url.as_deref().context("WS URL")?,
        )?;
        let mut request = ws_url.as_str().into_client_request()?;
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", grant.access_token).parse()?,
        );
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await?;
        wait_for_opened(&mut socket).await?;
        // Rotation belongs to the same family and must not tear down an active serial link.
        let refreshed = server
            .state
            .database
            .refresh(&grant.refresh_token, &auth)
            .await?
            .context("refresh")?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            server
                .state
                .sessions
                .read()
                .await
                .contains_key(&created.session_id)
        );
        if expire_access {
            server
                .state
                .database
                .query(Statement::common(
                    "UPDATE oauth_sessions SET access_expires_at=$2 WHERE id=$1",
                ))
                .bind(refreshed.session_id)
                .bind(chrono::Utc::now() - chrono::Duration::seconds(1))
                .execute()
                .await?;
        } else {
            server
                .state
                .database
                .revoke_refresh(&refreshed.refresh_token)
                .await?;
        }
        tokio::time::timeout(Duration::from_secs(8), async {
            while let Some(message) = socket.next().await {
                if let Message::Close(frame) = message? {
                    assert_eq!(frame.as_ref().map(|f| f.code), Some(CloseCode::Normal));
                    socket.flush().await?;
                    return Ok::<_, anyhow::Error>(());
                }
            }
            bail!("serial connection ended without a Close frame")
        })
        .await
        .context("invalid credential did not close serial within 8 seconds")??;
        wait_for_session_release(&server.app, &created.session_id).await
    });
    let shutdown = server.shutdown();
    result?;
    shutdown
}
