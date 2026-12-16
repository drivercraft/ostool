//! Unbound, explicit power commands. No board/session is created by this API.
use crate::{
    AppState, PowerManagementConfig,
    api::error::ApiError,
    power::{PowerAction, execute_power_action},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use ostool_core::resource::power_resources;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PowerRequest {
    pub request_id: String,
    pub action: Action,
    pub power_management: PowerManagementConfig,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    On,
    Off,
}
#[derive(Clone, Debug, Serialize)]
pub struct PowerResult {
    pub id: String,
    pub action: Action,
    pub state: &'static str,
    pub message: Option<String>,
}
#[derive(Default)]
struct Actions {
    records: BTreeMap<String, (PowerRequest, PowerResult)>,
}
#[derive(Clone, Default)]
pub struct AdminPower(Arc<Mutex<Actions>>);

impl AppState {
    pub(crate) fn power_busy(&self, config: &PowerManagementConfig) -> bool {
        self.scheduler.busy(&power_resources(config))
    }
}
impl AdminPower {
    pub fn snapshots(&self) -> Vec<PowerResult> {
        self.0
            .lock()
            .unwrap()
            .records
            .values()
            .map(|(_, r)| r.clone())
            .collect()
    }
}
pub async fn get(
    State(state): State<AppState>,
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

pub async fn create(
    State(state): State<AppState>,
    Json(request): Json<PowerRequest>,
) -> Result<(StatusCode, Json<PowerResult>), ApiError> {
    if request.request_id.trim().is_empty() || request.request_id.len() > 128 {
        return Err(ApiError::bad_request(
            "request_id must contain 1–128 characters",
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
    match &request.power_management {
        PowerManagementConfig::Manual => {
            return Err(ApiError::bad_request("manual power requires an operator"));
        }
        PowerManagementConfig::Custom(config) => {
            validate_custom_power(config, &state.boards, &state.config.read().await.data_dir)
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
            crate::serial::discovery::resolve_serial_key(&relay.key)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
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
    let resource_keys = power_resources(&request.power_management);
    let (_, mut lease) = state
        .scheduler
        .acquire(
            format!("admin:{}", request.request_id),
            vec![resource_keys],
            None,
        )
        .await
        .map_err(|_| ApiError::conflict("power resource is busy"))?;
    lease.activate();
    let result = PowerResult {
        id: request.request_id.clone(),
        action: request.action,
        state: "running",
        message: None,
    };
    {
        let mut actions = state.admin_power.0.lock().unwrap();
        actions.records.insert(
            request.request_id.clone(),
            (request.clone(), result.clone()),
        );
    }
    state.admin_events.invalidate(&["power_actions"]);
    let job_state = state.clone();
    tokio::spawn(async move {
        let outcome = run(&job_state, &request).await;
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
            result.message = Some(match outcome {
                Ok(message) => message,
                Err(error) => format!("{error:#}"),
            });
            lease.releasing();
            lease.cleaned();
        }
        job_state
            .admin_events
            .invalidate(&["power_actions", "virtual"]);
    });
    Ok((StatusCode::ACCEPTED, Json(result)))
}
async fn run(state: &AppState, request: &PowerRequest) -> anyhow::Result<String> {
    let action = match request.action {
        Action::On => PowerAction::On,
        Action::Off => PowerAction::Off,
    };
    let _serial_reservation = state
        .reserve_power_serial(&request.power_management)
        .await?;
    match &request.power_management {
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
            .map_err(Into::into),
    }
}
