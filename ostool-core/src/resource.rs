use crate::config::{PowerManagementConfig, SerialPortKey, SerialPortKeyKind};
use crate::power::PowerAction;
use chrono::{DateTime, Utc};
use ostool_serial::PortLocator;
use serde::{Deserialize, Serialize};

pub fn virtual_locator(id: &str) -> PortLocator {
    PortLocator {
        name: format!("qemu:{id}"),
        aliases: Vec::new(),
        serial_number: None,
    }
}

pub fn locator_for_key(key: &SerialPortKey) -> anyhow::Result<PortLocator> {
    if key.kind == SerialPortKeyKind::Qemu {
        return Ok(virtual_locator(&key.value));
    }
    let resolved = super::discovery::resolve_serial_key(key)?;
    #[cfg(unix)]
    let canonical = std::fs::canonicalize(&resolved.current_device_path)?;
    #[cfg(windows)]
    let canonical = std::path::PathBuf::from(
        resolved
            .current_device_path
            .trim_start_matches(r"\\.\")
            .to_ascii_uppercase(),
    );
    let mut aliases = vec![key.value.clone(), resolved.current_device_path];
    aliases.extend(resolved.usb_path);
    aliases.extend(resolved.usb_id);
    Ok(PortLocator {
        name: canonical.to_string_lossy().into_owned(),
        aliases,
        serial_number: resolved.serial_number,
    })
}

pub fn relay_selector(power: &PowerManagementConfig) -> Option<ostool_serial::PortSelector> {
    let PowerManagementConfig::ZhongshengRelay(relay) = power else {
        return None;
    };
    Some(match relay.key.kind {
        SerialPortKeyKind::SerialNumber => {
            ostool_serial::PortSelector::SerialNumber(relay.key.value.clone())
        }
        _ => ostool_serial::PortSelector::Path(relay.key.value.clone()),
    })
}

#[derive(schemars::JsonSchema, Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BoardLeaseState {
    Idle,
    Using,
    Releasing,
    Error,
}

#[derive(Debug, Clone)]
pub struct BoardRuntimeState {
    pub lease_state: BoardLeaseState,
    pub active_session_id: Option<String>,
    pub last_release_error: Option<String>,
    /// Another board or operation holds one of this board's resources.
    pub shared_resource_busy: bool,
    pub persistence_pending: bool,
    pub persistence_error: Option<&'static str>,
    pub updated_at: DateTime<Utc>,
}

impl Default for BoardRuntimeState {
    fn default() -> Self {
        Self {
            lease_state: BoardLeaseState::Idle,
            active_session_id: None,
            last_release_error: None,
            shared_resource_busy: false,
            persistence_pending: false,
            persistence_error: None,
            updated_at: Utc::now(),
        }
    }
}

pub type BoardRuntimeStatusSnapshot = BoardRuntimeState;

/// Mutations which require a board to be in a safe, authoritative runtime state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardOperation {
    Edit,
    Delete,
    ForceDelete,
    DeviceConnection,
    Power,
}

/// Returns a stable API code and user-facing explanation for a blocked mutation.
/// The scheduler and completion tracker remain the source of truth for this decision.
pub fn board_operation_denial(
    state: &BoardRuntimeState,
    operation: BoardOperation,
) -> Option<(&'static str, &'static str)> {
    if state.persistence_pending {
        return Some((
            "board_persistence_pending",
            "开发板会话记录仍在同步，请等待补偿完成后再操作",
        ));
    }
    if state.persistence_error.is_some() {
        return Some((
            "board_persistence_error",
            "开发板释放凭据未能保存，请先恢复服务器存储",
        ));
    }
    if state.shared_resource_busy {
        return Some((
            "board_shared_resource_busy",
            "开发板共享资源正在被其他设备占用",
        ));
    }
    match state.lease_state {
        BoardLeaseState::Idle => None,
        BoardLeaseState::Using
            if operation == BoardOperation::ForceDelete && state.active_session_id.is_some() =>
        {
            None
        }
        BoardLeaseState::Error
            if matches!(
                operation,
                BoardOperation::Delete | BoardOperation::ForceDelete
            ) && state.active_session_id.is_none() =>
        {
            // Deleting the inventory record does not delete the physical recovery marker.
            None
        }
        BoardLeaseState::Using => Some(("board_in_use", "开发板正在使用中，请先释放会话")),
        BoardLeaseState::Releasing => Some(("board_releasing", "开发板正在释放，请稍后重试")),
        BoardLeaseState::Error => Some(("board_recovery_required", "开发板需要先完成恢复确认")),
    }
}

#[derive(Debug, Clone)]
pub struct BoardPowerStatusSnapshot {
    pub available: bool,
    pub powered: Option<bool>,
    pub last_action: Option<PowerAction>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// Conflict keys for the existing administrative power operations. A configured
/// selector survives disconnects. A locator also matches other selectors for
/// the same open device, but is only meaningful in the current enumeration.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ResourceId {
    Board(String),
    Boot(String),
    Debug(String),
    Network(String),
    Power(String),
    Serial(SerialPortKey),
    SerialLocator(String),
    Qemu(String),
    // The legacy configuration has no controller/channel identity. Distinct
    // shell commands are not proof that two controllers are independent.
    UnidentifiedCustomPower,
}

pub fn power_resources(power: &PowerManagementConfig) -> std::collections::BTreeSet<ResourceId> {
    use std::collections::BTreeSet;
    match power {
        PowerManagementConfig::Manual => BTreeSet::new(),
        PowerManagementConfig::Custom(config) => BTreeSet::from([config
            .resource_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| ResourceId::Power(id.into()))
            .unwrap_or(ResourceId::UnidentifiedCustomPower)]),
        PowerManagementConfig::Qemu { virtual_device_id } => {
            BTreeSet::from([ResourceId::Qemu(virtual_device_id.clone())])
        }
        PowerManagementConfig::ZhongshengRelay(relay) => {
            let mut keys = BTreeSet::from([ResourceId::Serial(relay.key.clone())]);
            if let Ok(port) = locator_for_key(&relay.key) {
                keys.insert(ResourceId::SerialLocator(port.name));
            }
            keys
        }
    }
}

pub fn board_resources(board: &crate::config::BoardConfig) -> crate::scheduler::Resources {
    let mut keys = power_resources(&board.power_management);
    keys.insert(ResourceId::Board(board.id.clone()));
    if let Some(network) = &board.network_identity {
        keys.insert(ResourceId::Boot(network.mac_address.to_string()));
    }
    if let Some(serial) = &board.serial {
        keys.insert(ResourceId::Serial(serial.key.clone()));
        if let Ok(port) = locator_for_key(&serial.key) {
            keys.insert(ResourceId::SerialLocator(port.name));
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CustomPowerManagement;

    #[test]
    fn pending_completion_blocks_every_mutation_including_force_delete() {
        let state = BoardRuntimeState {
            persistence_pending: true,
            ..Default::default()
        };
        for operation in [
            BoardOperation::Edit,
            BoardOperation::Delete,
            BoardOperation::ForceDelete,
            BoardOperation::DeviceConnection,
            BoardOperation::Power,
        ] {
            assert_eq!(
                board_operation_denial(&state, operation).map(|(code, _)| code),
                Some("board_persistence_pending")
            );
        }
    }

    #[test]
    fn force_delete_only_bypasses_an_active_session() {
        let active = BoardRuntimeState {
            lease_state: BoardLeaseState::Using,
            active_session_id: Some("session".into()),
            ..Default::default()
        };
        assert!(board_operation_denial(&active, BoardOperation::ForceDelete).is_none());
        let maintenance = BoardRuntimeState {
            lease_state: BoardLeaseState::Using,
            ..Default::default()
        };
        assert_eq!(
            board_operation_denial(&maintenance, BoardOperation::ForceDelete).map(|(code, _)| code),
            Some("board_in_use")
        );
    }

    #[test]
    fn different_commands_cannot_prove_independent_controllers() {
        let custom = |on: &str| {
            power_resources(&PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: on.into(),
                power_off_cmd: format!("{on} off"),
            }))
        };
        assert!(!custom("first").is_disjoint(&custom("second")));
        let vm = |id: &str| {
            power_resources(&PowerManagementConfig::Qemu {
                virtual_device_id: id.into(),
            })
        };
        assert!(vm("a").is_disjoint(&vm("b")));
        assert!(vm("a").is_disjoint(&custom("a")));
    }

    #[cfg(unix)]
    #[test]
    fn distinct_relay_aliases_share_one_current_locator() {
        use crate::config::ZhongshengRelayPowerManagement;
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("tty");
        std::fs::write(&device, []).unwrap();
        let relay = |kind, alias: &str| {
            let link = dir.path().join(alias);
            std::os::unix::fs::symlink(&device, &link).unwrap();
            power_resources(&PowerManagementConfig::ZhongshengRelay(
                ZhongshengRelayPowerManagement {
                    control: Default::default(),
                    key: SerialPortKey {
                        kind,
                        value: link.display().to_string(),
                    },
                },
            ))
        };
        let a = relay(SerialPortKeyKind::UsbId, "by-id");
        let b = relay(SerialPortKeyKind::UsbPath, "by-path");
        assert_eq!(
            a.intersection(&b).cloned().collect::<Vec<_>>(),
            vec![ResourceId::SerialLocator(
                device.canonicalize().unwrap().display().to_string()
            )]
        );
    }
}
