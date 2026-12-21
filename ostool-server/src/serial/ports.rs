use crate::config::{BoardConfig, PowerManagementConfig, SerialPortKey, SerialPortKeyKind};
use ostool_core::{
    discovery::{self, SerialPortSummary},
    resource::ResourceId,
    scheduler::Resources,
};

pub(crate) struct ResolvedPort {
    pub current_device_path: String,
    pub usb_path: Option<String>,
    pub usb_id: Option<String>,
}

/// One lazy enumeration per batch, never shared across requests.
#[derive(Default)]
pub(crate) struct BoardPorts {
    pub(crate) devices: std::cell::OnceCell<Option<Vec<SerialPortSummary>>>,
}

impl BoardPorts {
    pub(crate) fn resolve(&self, key: &SerialPortKey) -> Option<ResolvedPort> {
        use SerialPortKeyKind::*;
        let devices = self
            .devices
            .get_or_init(|| discovery::list_serial_ports().ok())
            .as_ref()?;
        let mut matches = devices.iter().filter(|port| {
            let value = match key.kind {
                SerialNumber => &port.serial_number,
                UsbId => &port.usb_id,
                UsbPath => &port.usb_path,
                Qemu => return false,
            };
            value.as_ref() == Some(&key.value)
        });
        if let Some(port) = matches.next() {
            return matches.next().is_none().then(|| ResolvedPort {
                current_device_path: port.current_device_path.clone(),
                usb_path: port.usb_path.clone(),
                usb_id: port.usb_id.clone(),
            });
        }
        if !matches!(key.kind, UsbId | UsbPath) {
            return None;
        }
        let path = std::fs::canonicalize(&key.value).ok()?;
        let usb_path = (key.kind == UsbPath && key.value.starts_with("/dev/serial/by-path"))
            .then(|| key.value.clone());
        Some(ResolvedPort {
            current_device_path: path.to_string_lossy().into_owned(),
            usb_path,
            usb_id: (key.kind == UsbId).then(|| key.value.clone()),
        })
    }

    // Keep the configured key even when its current locator is missing or ambiguous.
    fn add_serial(&self, keys: &mut Resources, key: &SerialPortKey) {
        keys.insert(ResourceId::Serial(key.clone()));
        let name = if key.kind == SerialPortKeyKind::Qemu {
            format!("qemu:{}", key.value)
        } else {
            let Some(port) = self.resolve(key) else {
                return;
            };
            #[cfg(unix)]
            let Ok(path) = std::fs::canonicalize(port.current_device_path) else {
                return;
            };
            #[cfg(windows)]
            let path = std::path::PathBuf::from(
                port.current_device_path
                    .trim_start_matches(r"\\.\")
                    .to_ascii_uppercase(),
            );
            path.to_string_lossy().into_owned()
        };
        keys.insert(ResourceId::SerialLocator(name));
    }

    pub(crate) fn board_resources(&self, board: &BoardConfig) -> Resources {
        let mut keys = self.power_resources(&board.power_management);
        keys.insert(ResourceId::Board(board.id.clone()));
        if let Some(network) = &board.network_identity {
            keys.insert(ResourceId::Boot(network.mac_address.to_string()));
        }
        if let Some(serial) = &board.serial {
            self.add_serial(&mut keys, &serial.key);
        }
        keys
    }

    pub(crate) fn power_resources(&self, power: &PowerManagementConfig) -> Resources {
        let PowerManagementConfig::ZhongshengRelay(relay) = power else {
            return ostool_core::resource::power_resources(power);
        };
        let mut keys = Resources::new();
        self.add_serial(&mut keys, &relay.key);
        keys
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::config::ZhongshengRelayPowerManagement;

    #[test]
    fn relay_aliases_use_the_same_conflict_keys_as_individual_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("tty");
        std::fs::write(&device, []).unwrap();
        let ports = BoardPorts::default();
        for (kind, alias) in [
            (SerialPortKeyKind::UsbId, "id"),
            (SerialPortKeyKind::UsbPath, "path"),
        ] {
            let link = dir.path().join(alias);
            std::os::unix::fs::symlink(&device, &link).unwrap();
            let power = PowerManagementConfig::ZhongshengRelay(ZhongshengRelayPowerManagement {
                control: Default::default(),
                key: SerialPortKey {
                    kind,
                    value: link.display().to_string(),
                },
            });
            assert_eq!(
                ports.power_resources(&power),
                ostool_core::resource::power_resources(&power)
            );
        }
    }
}
