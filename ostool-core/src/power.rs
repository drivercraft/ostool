use std::time::Duration;

use anyhow::Context;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_modbus::{
    Request, Response, Slave,
    client::{Client, rtu},
};
use tokio_serial::{DataBits, Parity, SerialPortBuilderExt, StopBits};

use crate::{
    config::{
        BoardConfig, CustomPowerManagement, PowerManagementConfig, RelayControl, SerialPortKeyKind,
    },
    discovery::resolve_serial_key,
    process::run_admin_shell_command,
};

const ZHONGSHENG_RELAY_BAUD_RATE: u32 = 38_400;
const ZHONGSHENG_RELAY_SLAVE_ID: u8 = 1;
const ZHONGSHENG_RELAY_COIL_ADDRESS: u16 = 0;
const ZHONGSHENG_RELAY_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    On,
    Off,
}

impl PowerAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::On => "power-on",
            Self::Off => "power-off",
        }
    }
}

#[derive(Debug, Error)]
pub enum PowerActionError {
    #[error("board has no power management configured")]
    NotConfigured,
    #[error("{0}")]
    InvalidConfig(String),
    #[error(transparent)]
    Execution(#[from] anyhow::Error),
}

/// Details of an unsuccessful button pulse, retained inside `PowerActionError::Execution`.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct RelayButtonExecutionError {
    pub press_attempted: bool,
    pub release_confirmed: bool,
    pub message: String,
}

impl RelayButtonExecutionError {
    pub fn requires_inspection(&self) -> bool {
        self.press_attempted || !self.release_confirmed
    }
}

pub fn relay_button_failure_message(release_confirmed: bool) -> &'static str {
    if release_confirmed {
        "按键操作失败，触点已释放，请核对设备状态"
    } else {
        "按键释放未确认，请检查继电器连接并核对设备状态"
    }
}

/// Restore a safe output without pressing a configured power button.
pub async fn execute_power_recovery_for_board(
    board: &BoardConfig,
) -> Result<String, PowerActionError> {
    execute_power_recovery(&board.power_management).await
}

pub async fn execute_power_recovery(
    power_management: &PowerManagementConfig,
) -> Result<String, PowerActionError> {
    execute_power_action_inner(power_management, PowerAction::Off, true).await
}

pub async fn execute_power_action_for_board(
    board: &BoardConfig,
    action: PowerAction,
) -> Result<String, PowerActionError> {
    execute_power_action(&board.power_management, action).await
}

pub async fn execute_power_action(
    power_management: &PowerManagementConfig,
    action: PowerAction,
) -> Result<String, PowerActionError> {
    execute_power_action_inner(power_management, action, false).await
}

async fn execute_power_action_inner(
    power_management: &PowerManagementConfig,
    action: PowerAction,
    recovery: bool,
) -> Result<String, PowerActionError> {
    match power_management {
        PowerManagementConfig::Manual => Err(PowerActionError::NotConfigured),
        PowerManagementConfig::Custom(CustomPowerManagement {
            power_on_cmd,
            power_off_cmd,
            ..
        }) => {
            let command = match action {
                PowerAction::On => power_on_cmd,
                PowerAction::Off => power_off_cmd,
            };
            if command.trim().is_empty() {
                return Err(PowerActionError::InvalidConfig(format!(
                    "board power management `{}` command is not configured",
                    action.label()
                )));
            }
            run_admin_shell_command(command).await?;
            Ok(format!("{} completed", action.label()))
        }
        PowerManagementConfig::ZhongshengRelay(relay) => {
            if relay.key.value.trim().is_empty() {
                return Err(PowerActionError::InvalidConfig(
                    "board power management relay serial key is not configured".to_string(),
                ));
            }
            relay
                .control
                .validate()
                .map_err(PowerActionError::InvalidConfig)?;
            let resolved_serial = resolve_serial_key(&relay.key).map_err(|err| {
                PowerActionError::Execution(anyhow::anyhow!(
                    "failed to resolve relay serial device for {} `{}`: {err}",
                    relay_serial_key_kind_label(&relay.key.kind),
                    relay.key.value
                ))
            })?;
            run_zhongsheng_relay_action(
                &resolved_serial.current_device_path,
                action,
                &relay.control,
                recovery,
            )
            .await?;
            Ok(format!(
                "executed Zhongsheng relay {} via {}",
                action.label(),
                resolved_serial.current_device_path
            ))
        }
        PowerManagementConfig::Qemu { .. } => Err(PowerActionError::InvalidConfig(
            "QEMU power actions must be executed by AppState".into(),
        )),
    }
}

async fn run_zhongsheng_relay_action(
    serial_port: &str,
    action: PowerAction,
    control: &RelayControl,
    recovery: bool,
) -> anyhow::Result<()> {
    let builder = tokio_serial::new(serial_port, ZHONGSHENG_RELAY_BAUD_RATE);
    #[cfg(unix)]
    let builder = builder.exclusive(false);
    let transport = builder
        .data_bits(DataBits::Eight)
        .parity(Parity::None)
        .stop_bits(StopBits::One)
        .timeout(ZHONGSHENG_RELAY_TIMEOUT)
        .open_native_async()
        .with_context(|| format!("failed to open relay serial port {serial_port}"))?;

    if control.is_power_button() && !recovery {
        write_zhongsheng_relay_button(transport, action, control).await
    } else {
        write_zhongsheng_relay_action(transport, action).await
    }
}

fn relay_serial_key_kind_label(kind: &SerialPortKeyKind) -> &'static str {
    match kind {
        SerialPortKeyKind::SerialNumber => "serial number",
        SerialPortKeyKind::UsbId => "usb id",
        SerialPortKeyKind::UsbPath => "usb path",
        SerialPortKeyKind::Qemu => "qemu virtual device",
    }
}

async fn write_zhongsheng_relay_action<T>(transport: T, action: PowerAction) -> anyhow::Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut context = rtu::attach_slave(transport, Slave(ZHONGSHENG_RELAY_SLAVE_ID));
    write_relay_coil(&mut context, matches!(action, PowerAction::On)).await?;

    if let Err(err) = context.disconnect().await {
        log::debug!("failed to close Zhongsheng relay Modbus session: {err}");
    }

    Ok(())
}

async fn write_relay_coil(
    context: &mut tokio_modbus::client::Context,
    coil: bool,
) -> anyhow::Result<()> {
    let response = tokio::time::timeout(
        ZHONGSHENG_RELAY_TIMEOUT,
        context.call(Request::WriteSingleCoil(
            ZHONGSHENG_RELAY_COIL_ADDRESS,
            coil,
        )),
    )
    .await
    .context("timed out writing Zhongsheng relay coil")?
    .context("failed to write Zhongsheng relay coil")?
    .context("Zhongsheng relay rejected coil write")?;
    anyhow::ensure!(
        response == Response::WriteSingleCoil(ZHONGSHENG_RELAY_COIL_ADDRESS, coil),
        "Zhongsheng relay coil acknowledgement does not match requested output"
    );
    Ok(())
}

async fn write_zhongsheng_relay_button<T>(
    transport: T,
    action: PowerAction,
    control: &RelayControl,
) -> anyhow::Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    control.validate().map_err(anyhow::Error::msg)?;
    let RelayControl::PowerButton {
        power_on_press_ms,
        power_off_press_ms,
    } = control
    else {
        anyhow::bail!("power button control is required");
    };
    let mut context = rtu::attach_slave(transport, Slave(ZHONGSHENG_RELAY_SLAVE_ID));
    if let Err(error) = write_relay_coil(&mut context, false).await {
        return Err(RelayButtonExecutionError {
            press_attempted: false,
            release_confirmed: false,
            message: format!("{error:#}"),
        }
        .into());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Once this write starts, a missing acknowledgement cannot prove the relay stayed open.
    let press_result = write_relay_coil(&mut context, true).await;
    let duration = match action {
        PowerAction::On => power_on_press_ms,
        PowerAction::Off => power_off_press_ms,
    };
    tokio::time::sleep(Duration::from_millis(*duration)).await;
    let release_result = write_relay_coil(&mut context, false).await;
    let release_confirmed = release_result.is_ok();
    let first_error = press_result.err().or_else(|| release_result.err());
    if let Err(err) = context.disconnect().await {
        log::debug!("failed to close Zhongsheng relay Modbus session: {err}");
    }
    if let Some(error) = first_error {
        return Err(RelayButtonExecutionError {
            press_attempted: true,
            release_confirmed,
            message: format!("{error:#}"),
        }
        .into());
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::{future, time::Duration};

    use serialport::{SerialPort, TTYPort};
    use tokio::sync::{mpsc, oneshot};
    use tokio_modbus::{
        ExceptionCode, Request, Response, SlaveRequest,
        server::{Service, rtu::Server},
    };

    use super::{
        PowerAction, ZHONGSHENG_RELAY_COIL_ADDRESS, ZHONGSHENG_RELAY_SLAVE_ID,
        execute_power_action_for_board, write_zhongsheng_relay_action,
    };
    use crate::config::{
        BoardConfig, BootConfig, CustomPowerManagement, PowerManagementConfig, PxeProfile,
        SerialPortKey, SerialPortKeyKind, ZhongshengRelayPowerManagement,
    };

    type RelayServerHandle =
        tokio::task::JoinHandle<std::io::Result<tokio_modbus::server::Terminated>>;
    type RelayRequestRx = mpsc::UnboundedReceiver<(u8, u16, bool)>;
    type RelayTestServer = (
        String,
        tokio_serial::SerialStream,
        RelayServerHandle,
        RelayRequestRx,
        oneshot::Sender<()>,
    );

    fn board_with_power_management(power_management: PowerManagementConfig) -> BoardConfig {
        BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "demo".into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management,
            boot: BootConfig::Pxe(PxeProfile::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        }
    }

    #[tokio::test]
    async fn custom_power_management_executes_commands() {
        let board =
            board_with_power_management(PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "printf power-on >/dev/null".into(),
                power_off_cmd: "printf power-off >/dev/null".into(),
            }));

        let message = execute_power_action_for_board(&board, PowerAction::On)
            .await
            .unwrap();
        assert_eq!(message, "power-on completed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn relay_power_management_writes_single_coil_for_power_off() {
        let (_relay_path, client, server, mut requests, stop_tx) = spawn_relay_test_server();

        write_zhongsheng_relay_action(client, PowerAction::Off)
            .await
            .unwrap();

        let request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request,
            (
                ZHONGSHENG_RELAY_SLAVE_ID,
                ZHONGSHENG_RELAY_COIL_ADDRESS,
                false
            )
        );

        let _ = stop_tx.send(());
        let _ = server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn relay_power_management_writes_single_coil_for_power_on() {
        let (_relay_path, client, server, mut requests, stop_tx) = spawn_relay_test_server();

        write_zhongsheng_relay_action(client, PowerAction::On)
            .await
            .unwrap();

        let request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request,
            (
                ZHONGSHENG_RELAY_SLAVE_ID,
                ZHONGSHENG_RELAY_COIL_ADDRESS,
                true
            )
        );

        let _ = stop_tx.send(());
        let _ = server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn relay_power_management_resolves_current_device_from_key() {
        let (relay_port, _client, server, mut requests, stop_tx) = spawn_relay_test_server();
        let board = board_with_power_management(PowerManagementConfig::ZhongshengRelay(
            ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: relay_port.clone(),
                },
            },
        ));

        let message = execute_power_action_for_board(&board, PowerAction::Off)
            .await
            .unwrap();
        assert_eq!(
            message,
            format!("executed Zhongsheng relay power-off via {relay_port}")
        );

        let request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request,
            (
                ZHONGSHENG_RELAY_SLAVE_ID,
                ZHONGSHENG_RELAY_COIL_ADDRESS,
                false
            )
        );

        let _ = stop_tx.send(());
        let _ = server.await.unwrap();
    }

    #[tokio::test]
    async fn relay_power_management_rejects_empty_key() {
        let board = board_with_power_management(PowerManagementConfig::ZhongshengRelay(
            ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: String::new(),
                },
            },
        ));

        let err = execute_power_action_for_board(&board, PowerAction::On)
            .await
            .unwrap_err();
        assert!(matches!(err, super::PowerActionError::InvalidConfig(_)));
        assert_eq!(
            err.to_string(),
            "board power management relay serial key is not configured"
        );
    }

    #[tokio::test]
    async fn relay_power_management_reports_resolution_failures() {
        let board = board_with_power_management(PowerManagementConfig::ZhongshengRelay(
            ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: "/definitely/missing/relay-device".into(),
                },
            },
        ));

        let err = execute_power_action_for_board(&board, PowerAction::Off)
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("failed to resolve relay serial device for usb path")
        );
    }

    #[tokio::test]
    async fn button_action_uses_three_coil_writes() {
        let (path, _client, server, mut requests, stop) = spawn_relay_test_server();
        let board = board_with_power_management(PowerManagementConfig::ZhongshengRelay(
            ZhongshengRelayPowerManagement {
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: path,
                },
                control: crate::config::RelayControl::PowerButton {
                    power_on_press_ms: 50,
                    power_off_press_ms: 100,
                },
            },
        ));
        execute_power_action_for_board(&board, PowerAction::On)
            .await
            .unwrap();
        let mut actual = vec![];
        while let Ok(request) = requests.try_recv() {
            actual.push(request.2);
        }
        assert_eq!(actual, vec![false, true, false]);
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    fn button_control() -> crate::config::RelayControl {
        crate::config::RelayControl::PowerButton {
            power_on_press_ms: 50,
            power_off_press_ms: 100,
        }
    }

    #[tokio::test]
    async fn button_pulses_release_press_release_with_action_durations() {
        for (action, hold) in [(PowerAction::On, 50), (PowerAction::Off, 100)] {
            let timeline = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let (_, client, server, mut requests, stop) =
                spawn_timed_relay_test_server(None, None, timeline.clone());
            let operation = tokio::spawn(async move {
                super::write_zhongsheng_relay_button(client, action, &button_control()).await
            });
            assert!(!requests.recv().await.unwrap().2);
            assert!(requests.recv().await.unwrap().2);
            assert!(!requests.recv().await.unwrap().2);
            operation.await.unwrap().unwrap();
            let times = timeline.lock().unwrap().clone();
            assert_eq!(times.len(), 3);
            assert!(times[1].duration_since(times[0]) >= Duration::from_millis(200));
            assert!(times[2].duration_since(times[1]) >= Duration::from_millis(hold));
            assert!(requests.try_recv().is_err());
            let _ = stop.send(());
            server.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn button_recovery_only_releases() {
        let (path, _client, server, mut requests, stop) = spawn_relay_test_server();
        let board = board_with_power_management(PowerManagementConfig::ZhongshengRelay(
            ZhongshengRelayPowerManagement {
                key: SerialPortKey {
                    kind: SerialPortKeyKind::UsbPath,
                    value: path,
                },
                control: button_control(),
            },
        ));
        super::execute_power_recovery_for_board(&board)
            .await
            .unwrap();
        assert!(!requests.recv().await.unwrap().2);
        assert!(requests.try_recv().is_err());
        let _ = stop.send(());
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn button_failure_preserves_first_error_and_release_status() {
        for (fail, skip, expected, attempted, confirmed) in [
            (Some(0), None, vec![false], false, false),
            (None, Some(0), vec![false], false, false),
            (None, Some(1), vec![false, true, false], true, true),
            (Some(2), None, vec![false, true, false], true, false),
            (None, Some(2), vec![false, true, false], true, false),
            (Some(2), Some(1), vec![false, true, false], true, false),
            (None, Some(102), vec![false, true, false], true, false),
        ] {
            let (_, client, server, mut requests, stop) =
                spawn_scripted_relay_test_server(fail, skip);
            let err =
                super::write_zhongsheng_relay_button(client, PowerAction::On, &button_control())
                    .await
                    .unwrap_err();
            let detail = err
                .downcast_ref::<super::RelayButtonExecutionError>()
                .unwrap();
            assert_eq!(detail.press_attempted, attempted);
            assert_eq!(detail.release_confirmed, confirmed);
            if skip == Some(1) {
                assert!(detail.message.contains("timed out"));
            }
            let mut actual = vec![];
            while let Ok(request) = requests.try_recv() {
                actual.push(request.2);
            }
            assert_eq!(actual, expected);
            let _ = stop.send(());
            server.await.unwrap().unwrap();
        }
    }

    #[derive(Clone)]
    struct RecordingRelayService {
        requests: mpsc::UnboundedSender<(u8, u16, bool)>,
        timeline: std::sync::Arc<std::sync::Mutex<Vec<tokio::time::Instant>>>,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        fail_at: Option<usize>,
        skip_at: Option<usize>,
    }

    impl Service for RecordingRelayService {
        type Request = SlaveRequest<'static>;
        type Response = Option<Response>;
        type Exception = ExceptionCode;
        type Future = future::Ready<std::result::Result<Self::Response, Self::Exception>>;

        fn call(&self, req: Self::Request) -> Self::Future {
            match req.request {
                Request::WriteSingleCoil(address, coil) => {
                    self.timeline
                        .lock()
                        .unwrap()
                        .push(tokio::time::Instant::now());
                    self.requests.send((req.slave, address, coil)).unwrap();
                    let index = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if self.fail_at == Some(index) {
                        future::ready(Err(ExceptionCode::ServerDeviceFailure))
                    } else if self.skip_at == Some(index) {
                        future::ready(Ok(None))
                    } else if self.skip_at == Some(100 + index) {
                        future::ready(Ok(Some(Response::WriteSingleCoil(address, !coil))))
                    } else {
                        future::ready(Ok(Some(Response::WriteSingleCoil(address, coil))))
                    }
                }
                _ => future::ready(Err(ExceptionCode::IllegalFunction)),
            }
        }
    }

    #[cfg(unix)]
    fn spawn_relay_test_server() -> RelayTestServer {
        spawn_scripted_relay_test_server(None, None)
    }

    #[cfg(unix)]
    fn spawn_scripted_relay_test_server(
        fail_at: Option<usize>,
        skip_at: Option<usize>,
    ) -> RelayTestServer {
        spawn_timed_relay_test_server(fail_at, skip_at, Default::default())
    }

    #[cfg(unix)]
    fn spawn_timed_relay_test_server(
        fail_at: Option<usize>,
        skip_at: Option<usize>,
        timeline: std::sync::Arc<std::sync::Mutex<Vec<tokio::time::Instant>>>,
    ) -> RelayTestServer {
        let (master, mut slave) = TTYPort::pair().unwrap();
        slave.set_exclusive(false).unwrap();
        let slave_path = slave.name().unwrap();

        let client = tokio_serial::SerialStream::try_from(slave).unwrap();
        // Keep a slave descriptor until the fixture is explicitly stopped, so
        // a successful client disconnect cannot race the server into PTY EIO.
        let slave_guard = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&slave_path)
            .unwrap();
        let server = tokio_serial::SerialStream::try_from(master).unwrap();
        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _slave_guard = slave_guard;
            Server::new(server)
                .serve_until(
                    RecordingRelayService {
                        requests: request_tx,
                        timeline,
                        calls: Default::default(),
                        fail_at,
                        skip_at,
                    },
                    async move {
                        let _ = stop_rx.await;
                    },
                )
                .await
        });

        (slave_path, client, task, request_rx, stop_tx)
    }
}
