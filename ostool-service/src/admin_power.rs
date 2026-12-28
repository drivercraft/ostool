//! Unbound, explicit power commands. No board/session is created by this API.
use crate::{
    BoardLeaseState, PowerManagementConfig,
    api::error::ApiError,
    config::{SerialPortKey, SerialPortKeyKind, ZhongshengRelayPowerManagement},
    persistence::Database,
    power::{
        PowerAction, RelayButtonExecutionError, execute_power_action, execute_power_recovery,
        relay_button_failure_message,
    },
    runtime::{Runtime, SessionHost},
    serial::ports::BoardPorts,
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use ostool_core::resource::{BoardOperation, board_operation_denial};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path as FsPath,
    sync::{Arc, Mutex},
};

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize, Serialize)]
pub struct PowerRequest {
    pub request_id: String,
    pub action: Action,
    pub power_management: PowerManagementConfig,
}
#[derive(schemars::JsonSchema, Clone, Copy, Debug, Deserialize, Serialize)]
#[schemars(rename = "PowerAction")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    On,
    Off,
}
#[derive(schemars::JsonSchema, Clone, Debug, Serialize)]
pub struct PowerResult {
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub id: String,
    pub action: Action,
    pub state: &'static str,
    pub message: Option<String>,
    pub recovery_required: bool,
    pub relay_key: Option<SerialPortKey>,
}

const RECOVERY_RECORD_PREFIX: &str = "power-button-recovery:";

#[derive(Clone, Deserialize, Serialize)]
struct RecoveryHold {
    created_at: Option<chrono::DateTime<chrono::Utc>>,
    request: PowerRequest,
    target: ZhongshengRelayPowerManagement,
    resource_keys: BTreeSet<String>,
}

fn recovery_record_name(id: &str) -> String {
    format!("{RECOVERY_RECORD_PREFIX}{id}")
}

#[derive(Default)]
struct Actions {
    records: BTreeMap<String, (PowerRequest, PowerResult)>,
    busy: BTreeSet<String>,
    recovery_holds: BTreeMap<String, RecoveryHold>,
    recovery_leases: BTreeMap<String, ostool_core::scheduler::ResourceLease>,
}

impl Actions {
    fn requires_recovery(&self, keys: &BTreeSet<String>) -> bool {
        self.recovery_holds
            .values()
            .any(|hold| !hold.resource_keys.is_disjoint(keys))
    }
}

#[derive(Clone, Default)]
pub struct AdminPower(Arc<Mutex<Actions>>);

fn relay_resource_key(key: &SerialPortKey) -> String {
    format!(
        "relay-key:{}",
        serde_json::to_string(key).expect("serial key serializes")
    )
}

// Ignore control mode and pulse timing when identifying the same relay.
fn keys(config: &PowerManagementConfig, ports: &BoardPorts) -> BTreeSet<String> {
    let mut result =
        BTreeSet::from([serde_json::to_string(config).expect("power config serializes")]);
    if let PowerManagementConfig::Custom(custom) = config {
        for resource in ostool_core::resource::power_resources(config) {
            result.insert(format!("resource:{resource:?}"));
        }
        for command in [&custom.power_on_cmd, &custom.power_off_cmd] {
            if !command.trim().is_empty() {
                result.insert(format!("command:{}", command.trim()));
            }
        }
    }
    if let PowerManagementConfig::ZhongshengRelay(relay) = config {
        result.insert(relay_resource_key(&relay.key));
        if let Some(serial) = ports.resolve(&relay.key) {
            result.insert(format!("relay:{}", serial.current_device_path));
            for (kind, value) in [
                (SerialPortKeyKind::UsbId, serial.usb_id),
                (SerialPortKeyKind::UsbPath, serial.usb_path),
            ] {
                if let Some(value) = value {
                    result.insert(relay_resource_key(&SerialPortKey { kind, value }));
                }
            }
        }
    }
    result
}

fn relay_key(config: &PowerManagementConfig) -> Option<SerialPortKey> {
    match config {
        PowerManagementConfig::ZhongshengRelay(relay) => Some(relay.key.clone()),
        _ => None,
    }
}

fn pin_relay_target(
    relay: &ZhongshengRelayPowerManagement,
    serial: &crate::serial::discovery::SerialPortRecord,
    serial_number: Option<SerialPortKey>,
) -> ZhongshengRelayPowerManagement {
    let mut target = relay.clone();
    // USB IDs identify the adapter/interface after it moves to another port.
    let usb_id = serial.usb_id.as_ref().map(|value| SerialPortKey {
        kind: SerialPortKeyKind::UsbId,
        value: value.clone(),
    });
    if let Some(key) = usb_id.filter(stable_recovery_key).or(serial_number) {
        target.key = key;
    }
    target
}

fn serial_number_alias(
    serial: &crate::serial::discovery::SerialPortRecord,
) -> Option<SerialPortKey> {
    let key = SerialPortKey {
        kind: SerialPortKeyKind::SerialNumber,
        value: serial.serial_number.clone()?,
    };
    crate::serial::discovery::resolve_serial_key(&key)
        .is_ok_and(|resolved| resolved.current_device_path == serial.current_device_path)
        .then_some(key)
}

fn stable_recovery_key(key: &SerialPortKey) -> bool {
    match key.kind {
        SerialPortKeyKind::SerialNumber => true,
        SerialPortKeyKind::UsbId => {
            FsPath::new(&key.value).parent() == Some(FsPath::new("/dev/serial/by-id"))
        }
        _ => false,
    }
}

impl AdminPower {
    pub async fn load(database: &Database) -> anyhow::Result<Self> {
        let holds: Vec<RecoveryHold> = database.records_with_prefix(RECOVERY_RECORD_PREFIX).await?;
        let mut actions = Actions::default();
        for hold in holds {
            let request = hold.request.clone();
            let id = request.request_id.clone();
            let result = PowerResult {
                created_at: hold.created_at,
                id: id.clone(),
                action: request.action,
                state: "failed",
                message: Some("上次按键结果未确认，请检查设备后恢复继电器".into()),
                recovery_required: true,
                relay_key: Some(hold.target.key.clone()),
            };
            actions.recovery_holds.insert(id.clone(), hold);
            actions.records.insert(id, (request, result));
        }
        Ok(Self(Arc::new(Mutex::new(actions))))
    }

    pub fn is_busy(&self, config: &PowerManagementConfig) -> bool {
        self.is_busy_with_ports(config, &BoardPorts::default())
    }

    pub fn is_busy_with_ports(&self, config: &PowerManagementConfig, ports: &BoardPorts) -> bool {
        let actions = self.0.lock().unwrap();
        if actions.busy.is_empty() && actions.recovery_holds.is_empty() {
            return false;
        }
        drop(actions);
        let resource_keys = keys(config, ports);
        let actions = self.0.lock().unwrap();
        !actions.busy.is_disjoint(&resource_keys) || actions.requires_recovery(&resource_keys)
    }
    pub fn snapshots(&self) -> Vec<PowerResult> {
        self.0
            .lock()
            .unwrap()
            .records
            .values()
            .map(|(_, r)| r.clone())
            .collect()
    }

    pub(crate) async fn release_interrupted_contacts(&self, state: &Runtime) {
        let holds: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .recovery_holds
            .values()
            .cloned()
            .collect();
        for hold in holds {
            // A path alone may refer to a replacement adapter after restart.
            if !stable_recovery_key(&hold.target.key) {
                continue;
            }
            if let Err(error) = release_contacts(state, hold.target).await {
                log::warn!(
                    "power action {} startup release failed: {error:#}",
                    hold.request.request_id
                );
            }
        }
    }
}
/// Allow only registered commands or an administrator-provided preset.
pub async fn validate_custom_power(
    config: &ostool_core::config::CustomPowerManagement,
    boards: &tokio::sync::RwLock<
        std::collections::BTreeMap<String, ostool_core::config::BoardConfig>,
    >,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let configured = boards.read().await.values().any(|board|
                matches!(&board.power_management, PowerManagementConfig::Custom(saved) if saved == config));
    if !configured {
        let path = data_dir.join("power-presets.json");
        let presets: Vec<ostool_core::config::CustomPowerManagement> =
            match tokio::fs::read(path).await {
                Ok(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|_| anyhow::anyhow!("invalid power-presets.json"))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(_) => {
                    return Err(anyhow::anyhow!("cannot read power-presets.json"));
                }
            };
        if !presets.contains(config) {
            return Err(anyhow::anyhow!(
                "custom power must match a saved board or power-presets.json",
            ));
        }
    }
    Ok(())
}

#[async_trait::async_trait]
pub trait PowerHost: SessionHost {
    type Context: Clone + Send + Sync + 'static;
    async fn completed(
        &self,
        _context: &Self::Context,
        _request: &PowerRequest,
        _success: bool,
        _elapsed: std::time::Duration,
    ) {
    }
    async fn recovered(&self, _context: &Self::Context, _id: &str, _success: bool) {}
}
impl PowerHost for crate::AppState {
    type Context = std::convert::Infallible;
}

pub async fn get<T: PowerHost>(
    State(state): State<T>,
    Path(id): Path<String>,
) -> Result<Json<PowerResult>, ApiError> {
    state
        .admin_power
        .0
        .lock()
        .unwrap()
        .records
        .get(&id)
        .map(|(_, r)| Json(r.clone()))
        .ok_or_else(|| ApiError::not_found("power action not found"))
}
pub async fn create<T: PowerHost>(
    State(state): State<T>,
    context: Option<axum::extract::Extension<T::Context>>,
    Json(request): Json<PowerRequest>,
) -> Result<(StatusCode, Json<PowerResult>), ApiError> {
    if request.request_id.trim().is_empty()
        || request.request_id.len() > 128
        || request.request_id.chars().any(char::is_control)
        || matches!(request.request_id.as_str(), "." | "..")
    {
        return Err(ApiError::bad_request(
            "request_id must contain 1–128 bytes, without control characters, and cannot be . or ..",
        ));
    }
    let _inventory = state.board_inventory_gate.lock().await;
    {
        let actions = state.admin_power.0.lock().unwrap();
        if let Some((previous, result)) = actions.records.get(&request.request_id) {
            if serde_json::to_value(previous).unwrap() != serde_json::to_value(&request).unwrap() {
                return Err(ApiError::conflict(
                    "request_id was already used for a different action",
                ));
            }
            return Ok((StatusCode::ACCEPTED, Json(result.clone())));
        }
        // Never forget an idempotency key within a server epoch. Bounded storage
        // rejects new work explicitly instead of silently replaying old commands.
        if actions.records.len() >= 4096 {
            return Err(ApiError::service_unavailable(
                "power action history is full; restart during a maintenance window",
            ));
        }
    }
    let mut relay_target = None;
    let mut resolved_path = None;
    let mut relay_serial_number = None;
    match &request.power_management {
        PowerManagementConfig::Manual => {
            return Err(ApiError::bad_request("manual power has no remote action"));
        }
        PowerManagementConfig::Custom(config) => {
            validate_custom_power(config, &state.boards, &state.data_dir)
                .await
                .map_err(|error| ApiError::bad_request(error.to_string()))?;
            let command = match request.action {
                Action::On => &config.power_on_cmd,
                Action::Off => &config.power_off_cmd,
            };
            if command.trim().is_empty() {
                return Err(ApiError::bad_request("power command is empty"));
            }
        }
        PowerManagementConfig::ZhongshengRelay(relay) => {
            relay.control.validate().map_err(ApiError::bad_request)?;
            let serial = crate::serial::discovery::resolve_serial_key(&relay.key)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
            if relay.control.is_power_button() {
                relay_serial_number = serial_number_alias(&serial);
                relay_target = Some(pin_relay_target(
                    relay,
                    &serial,
                    relay_serial_number.clone(),
                ));
                resolved_path = Some(serial.current_device_path);
            }
        }
        PowerManagementConfig::Qemu { virtual_device_id } => {
            if state
                .virtual_boards
                .snapshot(virtual_device_id)
                .await
                .is_none()
            {
                return Err(ApiError::not_found("virtual device not found"));
            }
        }
    }
    let ports = BoardPorts::default();
    let mut resource_keys = keys(&request.power_management, &ports);
    if let Some(target) = &relay_target {
        resource_keys.insert(relay_resource_key(&target.key));
    }
    if let Some(key) = relay_serial_number {
        resource_keys.insert(relay_resource_key(&key));
    }
    if let Some(path) = resolved_path {
        resource_keys.insert(format!("relay:{path}"));
    }
    let board_ids = state
        .boards
        .read()
        .await
        .values()
        .filter(|board| !resource_keys.is_disjoint(&keys(&board.power_management, &ports)))
        .map(|board| board.id.clone())
        .collect::<Vec<_>>();
    for board_id in board_ids {
        let Some(runtime) = state.board_runtime_status(&board_id).await else {
            continue;
        };
        if let Some((code, message)) = board_operation_denial(&runtime, BoardOperation::Power) {
            return Err(ApiError::new(StatusCode::CONFLICT, code, message));
        }
        if runtime.lease_state != BoardLeaseState::Idle {
            return Err(ApiError::conflict(format!(
                "power resource belongs to busy board `{board_id}`"
            )));
        }
    }
    let resources = ostool_core::resource::power_resources(&request.power_management);
    let (_, mut lease) = state
        .scheduler
        .acquire(request.request_id.clone(), vec![resources], None)
        .await
        .map_err(|_| ApiError::conflict("power resource unavailable"))?;
    let created_at = Some(chrono::Utc::now());
    let result = PowerResult {
        created_at,
        id: request.request_id.clone(),
        action: request.action,
        state: "running",
        message: None,
        recovery_required: false,
        relay_key: relay_target
            .as_ref()
            .map(|target| target.key.clone())
            .or_else(|| relay_key(&request.power_management)),
    };
    {
        let mut actions = state.admin_power.0.lock().unwrap();
        if actions.requires_recovery(&resource_keys) {
            return Err(ApiError::conflict("继电器等待恢复，请先核对设备状态"));
        }
        if !actions.busy.is_disjoint(&resource_keys) {
            return Err(ApiError::conflict("power resource has a running action"));
        }
        actions.busy.extend(resource_keys.clone());
        actions.records.insert(
            request.request_id.clone(),
            (request.clone(), result.clone()),
        );
    }
    state
        .admin_events
        .invalidate(&["power_actions", "overview"]);
    let job_state = state.clone();
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let hold = relay_target.map(|target| RecoveryHold {
            created_at,
            request: request.clone(),
            target,
            resource_keys: resource_keys.clone(),
        });
        lease.activate();
        let (outcome, recovery_hold) = run_with_recovery_hold(&job_state, &request, hold).await;
        let recovery_required = recovery_hold.is_some();
        let success = outcome.is_ok();
        {
            let mut actions = job_state.admin_power.0.lock().unwrap();
            let (_, result) = actions
                .records
                .get_mut(&request.request_id)
                .expect("reserved action exists");
            result.state = if outcome.is_ok() {
                "succeeded"
            } else {
                "failed"
            };
            result.recovery_required = recovery_required;
            result.message = Some(match outcome {
                Ok(_) if request.power_management.is_power_button() => {
                    "按键动作完成；实际电源状态未确认".into()
                }
                Ok(_) => "电源操作完成".into(),
                Err(error) => {
                    log::warn!("power action {} failed: {error:#}", request.request_id);
                    power_failure_message(&error).into()
                }
            });
            if let Some(hold) = recovery_hold {
                lease.quarantine("relay release requires inspection".into());
                actions
                    .recovery_leases
                    .insert(request.request_id.clone(), lease);
                actions
                    .recovery_holds
                    .insert(request.request_id.clone(), hold);
            } else {
                lease.cleaned();
            }
            for key in resource_keys {
                actions.busy.remove(&key);
            }
        }
        job_state
            .admin_events
            .invalidate(&["power_actions", "virtual", "overview"]);
        if let Some(context) = context {
            job_state
                .completed(&context.0, &request, success, started.elapsed())
                .await;
        }
    });
    Ok((StatusCode::ACCEPTED, Json(result)))
}

async fn run_with_recovery_hold(
    state: &Runtime,
    request: &PowerRequest,
    hold: Option<RecoveryHold>,
) -> (anyhow::Result<String>, Option<RecoveryHold>) {
    let Some(hold) = hold else {
        return (run(state, request).await, None);
    };

    let record_name = recovery_record_name(&request.request_id);
    // Persist the hold before contacting the relay so an interruption during the
    // pulse cannot make the board available when the process starts again.
    if let Err(error) = state.database.save_record(&record_name, &hold).await {
        return (Err(error), None);
    }

    let mut command = request.clone();
    command.power_management = PowerManagementConfig::ZhongshengRelay(hold.target.clone());
    let outcome = run(state, &command).await;
    if outcome
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<RelayButtonExecutionError>())
        .is_some_and(RelayButtonExecutionError::requires_inspection)
    {
        return (outcome, Some(hold));
    }
    if let Err(error) = state.database.delete_record(&record_name).await {
        return (Err(error), Some(hold));
    }
    (outcome, None)
}

async fn release_contacts(
    state: &Runtime,
    target: ZhongshengRelayPowerManagement,
) -> anyhow::Result<()> {
    let config = PowerManagementConfig::ZhongshengRelay(target);
    let _reservation = state.reserve_power_serial(&config).await?;
    execute_power_recovery(&config).await?;
    Ok(())
}

pub async fn recover<T: PowerHost>(
    State(state): State<T>,
    Path(id): Path<String>,
    context: Option<axum::extract::Extension<T::Context>>,
) -> Result<(StatusCode, Json<PowerResult>), ApiError> {
    let (result, target) = {
        let mut actions = state.admin_power.0.lock().unwrap();
        let target = actions
            .recovery_holds
            .get(&id)
            .map(|hold| hold.target.clone());
        let (_, result) = actions
            .records
            .get_mut(&id)
            .ok_or_else(|| ApiError::not_found("power action not found"))?;
        if result.state == "recovered" {
            return Ok((StatusCode::ACCEPTED, Json(result.clone())));
        }
        let Some(target) = target else {
            return Err(ApiError::conflict("该操作不需要恢复"));
        };
        if result.state == "running" {
            return Ok((StatusCode::ACCEPTED, Json(result.clone())));
        }
        result.state = "running";
        result.message = Some("正在释放继电器触点".into());
        (result.clone(), target)
    };
    state.admin_events.invalidate(&["power_actions"]);
    tokio::spawn(async move {
        let release = release_contacts(&state, target).await;
        let release_confirmed = release.is_ok();
        let recovery = match release {
            Ok(()) => {
                state
                    .database
                    .delete_record(&recovery_record_name(&id))
                    .await
            }
            Err(error) => Err(error),
        };
        let success = recovery.is_ok();
        {
            let mut actions = state.admin_power.0.lock().unwrap();
            let (_, result) = actions
                .records
                .get_mut(&id)
                .expect("recovery action exists");
            result.recovery_required = !success;
            match recovery {
                Ok(()) => {
                    result.state = "recovered";
                    result.message = Some("已释放继电器触点并解除占用".into());
                    actions.recovery_holds.remove(&id);
                    if let Some(lease) = actions.recovery_leases.remove(&id) {
                        lease.cleaned();
                    }
                }
                Err(error) => {
                    log::warn!("power action {id} recovery failed: {error:#}");
                    result.state = "failed";
                    result.message = Some(
                        if release_confirmed {
                            "触点已释放，但无法清除占用，请检查服务器日志后重试"
                        } else {
                            "恢复失败，触点释放未确认，请检查继电器接线后重试"
                        }
                        .into(),
                    );
                }
            }
        }
        state
            .admin_events
            .invalidate(&["power_actions", "overview"]);
        if let Some(context) = context {
            state.recovered(&context.0, &id, success).await;
        }
    });
    Ok((StatusCode::ACCEPTED, Json(result)))
}

async fn run(state: &Runtime, request: &PowerRequest) -> anyhow::Result<String> {
    let action = match request.action {
        Action::On => PowerAction::On,
        Action::Off => PowerAction::Off,
    };
    let _serial_reservation = state
        .reserve_power_serial(&request.power_management)
        .await?;
    match &request.power_management {
        #[cfg(target_os = "linux")]
        PowerManagementConfig::Custom(config) => {
            let command = match action {
                PowerAction::On => &config.power_on_cmd,
                PowerAction::Off => &config.power_off_cmd,
            };
            crate::process::run_admin_shell_command(command).await?;
            Ok("power command completed".into())
        }
        PowerManagementConfig::Qemu { virtual_device_id } => match action {
            PowerAction::On => {
                let device = state
                    .virtual_boards
                    .snapshot(virtual_device_id)
                    .await
                    .ok_or_else(|| anyhow::anyhow!("virtual device disappeared"))?;
                state
                    .virtual_boards
                    .power_on(virtual_device_id, device.mac_address)
                    .await
            }
            PowerAction::Off => state.virtual_boards.power_off(virtual_device_id).await,
        },
        _ => execute_power_action(&request.power_management, action)
            .await
            .map_err(|error| match error {
                crate::power::PowerActionError::Execution(error) => error,
                other => anyhow::Error::new(other),
            }),
    }
}

fn power_failure_message(error: &anyhow::Error) -> &'static str {
    match error.downcast_ref::<RelayButtonExecutionError>() {
        Some(detail) => relay_button_failure_message(detail.release_confirmed),
        None => "电源操作失败，请检查服务器日志",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_failure_message_distinguishes_unconfirmed_release() {
        for (released, expected) in [(false, "按键释放未确认"), (true, "触点已释放")] {
            let error = anyhow::Error::new(crate::power::RelayButtonExecutionError {
                press_attempted: true,
                release_confirmed: released,
                message: "internal device path must not be displayed".into(),
            });
            let message = power_failure_message(&error);
            assert!(message.contains(expected));
            assert!(!message.contains("internal device path"));
        }
    }
}
