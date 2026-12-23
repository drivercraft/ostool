use std::{collections::BTreeMap, sync::Arc};

use chrono::{DateTime, Duration, Utc};
use httpboot_protocol::{
    DeviceOperationError, LoaderAnnouncement, LoaderDeviceStatus, LoaderHardwareInfo, MacAddress,
    validate_device_protocol_version,
};
use serde::Serialize;
use tokio::sync::{Mutex, Notify};

const ONLINE_TTL: Duration = Duration::seconds(10);
const RECORD_RETENTION: Duration = Duration::hours(24);

#[derive(Debug, Clone, Serialize)]
pub struct LoaderDeviceSnapshot {
    pub mac_address: MacAddress,
    pub current_mac_address: MacAddress,
    pub ip_address: String,
    pub arch: String,
    pub loader_version: String,
    pub hardware: LoaderHardwareInfo,
    pub last_seen_at: DateTime<Utc>,
    pub online: bool,
    pub conflict: bool,
    pub boot_epoch: String,
}

#[derive(Debug, Clone)]
struct DeviceRecord {
    current_mac_address: MacAddress,
    ip_address: String,
    arch: String,
    loader_version: String,
    hardware: LoaderHardwareInfo,
    last_seen_at: DateTime<Utc>,
    boot_epoch: String,
    conflict: bool,
    conflict_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Default)]
struct LoaderRegistryState {
    devices: BTreeMap<MacAddress, DeviceRecord>,
}

#[derive(Clone)]
pub struct LoaderRegistry {
    changed: Arc<dyn Fn() + Send + Sync>,
    deadline_changed: Arc<Notify>,
    state: Arc<Mutex<LoaderRegistryState>>,
}

impl LoaderRegistry {
    pub fn new() -> Self {
        Self {
            changed: Arc::new(|| {}),
            deadline_changed: Arc::new(Notify::new()),
            state: Arc::new(Mutex::new(LoaderRegistryState::default())),
        }
    }

    pub fn on_change(changed: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            changed: Arc::new(changed),
            ..Self::new()
        }
    }

    pub async fn accept_announcement(
        &self,
        announcement: &LoaderAnnouncement,
        device: &LoaderDeviceStatus,
        ip_address: String,
    ) -> Result<bool, DeviceOperationError> {
        validate_v7(announcement.protocol_version)?;
        validate_v7(device.protocol_version)?;
        if announcement.http_port == 0 {
            return Err(DeviceOperationError {
                code: "invalid_device_announcement".into(),
                message: "announcement has no device HTTP port".into(),
            });
        }
        if announcement.mac_address != device.mac_address
            || announcement.current_mac_address != device.current_mac_address
        {
            return Err(DeviceOperationError {
                code: "device_identity_mismatch".into(),
                message: "announcement and status report different device MAC identities".into(),
            });
        }
        if announcement.boot_epoch != device.boot_epoch {
            return Err(DeviceOperationError {
                code: "boot_epoch_mismatch".into(),
                message: "announcement and status report different boot epochs".into(),
            });
        }

        let now = Utc::now();
        let mut state = self.state.lock().await;
        prune(&mut state, now);
        if state.devices.len() >= 4096 && !state.devices.contains_key(&device.mac_address) {
            return Err(DeviceOperationError {
                code: "device_capacity".into(),
                message: "device registry is full".into(),
            });
        }
        let source_conflict = state
            .devices
            .get(&device.mac_address)
            .is_some_and(|previous| {
                previous.ip_address != ip_address && now - previous.last_seen_at < ONLINE_TTL
            });
        if source_conflict {
            if let Some(previous) = state.devices.get_mut(&device.mac_address) {
                previous.conflict = true;
                previous.conflict_until = Some(now + ONLINE_TTL);
            }
        } else {
            let conflict_until = state
                .devices
                .get(&device.mac_address)
                .and_then(|previous| previous.conflict_until)
                .filter(|deadline| *deadline > now);
            state.devices.insert(
                device.mac_address,
                DeviceRecord {
                    current_mac_address: device.current_mac_address,
                    ip_address,
                    arch: device.arch.clone(),
                    loader_version: device.loader_version.clone(),
                    hardware: device.hardware.clone(),
                    last_seen_at: now,
                    boot_epoch: device.boot_epoch.clone(),
                    conflict: conflict_until.is_some(),
                    conflict_until,
                },
            );
        }
        let conflict = state
            .devices
            .get(&device.mac_address)
            .is_some_and(|record| record.conflict);
        drop(state);
        (self.changed)();
        self.deadline_changed.notify_one();
        Ok(conflict)
    }

    pub async fn touch_announcement(&self, announcement: &LoaderAnnouncement, ip: &str) {
        let mut state = self.state.lock().await;
        if let Some(device) = state.devices.get_mut(&announcement.mac_address)
            && device.boot_epoch == announcement.boot_epoch
            && device.ip_address == ip
        {
            device.last_seen_at = Utc::now();
        }
        self.deadline_changed.notify_one();
    }

    pub fn start_deadlines(&self) {
        let registry = self.clone();
        tokio::spawn(async move {
            loop {
                let now = Utc::now();
                let next = {
                    let state = registry.state.lock().await;
                    state
                        .devices
                        .values()
                        .flat_map(|device| {
                            [
                                device.last_seen_at + ONLINE_TTL,
                                device.last_seen_at + RECORD_RETENTION,
                            ]
                        })
                        .filter(|deadline| *deadline >= now)
                        .min()
                };
                match next {
                    Some(deadline) => {
                        let wait = (deadline - now).to_std().unwrap_or_default()
                            + std::time::Duration::from_millis(1);
                        tokio::select! {
                            _ = registry.deadline_changed.notified() => {},
                            _ = tokio::time::sleep(wait) => {
                                (registry.changed)();
                            }
                        }
                    }
                    None => registry.deadline_changed.notified().await,
                }
            }
        });
    }

    pub async fn snapshots(&self) -> Vec<LoaderDeviceSnapshot> {
        let now = Utc::now();
        let mut state = self.state.lock().await;
        prune(&mut state, now);
        state
            .devices
            .iter()
            .map(|(mac_address, record)| LoaderDeviceSnapshot {
                mac_address: *mac_address,
                current_mac_address: record.current_mac_address,
                ip_address: record.ip_address.clone(),
                arch: record.arch.clone(),
                loader_version: record.loader_version.clone(),
                hardware: record.hardware.clone(),
                last_seen_at: record.last_seen_at,
                online: now - record.last_seen_at <= ONLINE_TTL,
                conflict: record.conflict,
                boot_epoch: record.boot_epoch.clone(),
            })
            .collect()
    }
}

impl Default for LoaderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

fn validate_v7(version: u16) -> Result<(), DeviceOperationError> {
    validate_device_protocol_version(version)
}

fn prune(state: &mut LoaderRegistryState, now: DateTime<Utc>) {
    state
        .devices
        .retain(|_, device| now - device.last_seen_at <= RECORD_RETENTION);
    for device in state.devices.values_mut() {
        if now - device.last_seen_at >= ONLINE_TTL {
            device.conflict = false;
            device.conflict_until = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpboot_protocol::DEVICE_PROTOCOL_VERSION;

    fn announcement(mac: MacAddress, boot_epoch: &str, arch: &str) -> LoaderAnnouncement {
        LoaderAnnouncement {
            protocol_version: DEVICE_PROTOCOL_VERSION,
            mac_address: mac,
            current_mac_address: mac,
            arch: arch.into(),
            loader_version: "test".into(),
            boot_epoch: boot_epoch.into(),
            http_port: 2999,
            serial_id: None,
            serial_ready: false,
        }
    }

    fn status(mac: MacAddress, boot_epoch: &str, arch: &str) -> LoaderDeviceStatus {
        LoaderDeviceStatus {
            protocol_version: DEVICE_PROTOCOL_VERSION,
            boot_epoch: boot_epoch.into(),
            mac_address: mac,
            current_mac_address: mac,
            arch: arch.into(),
            loader_version: "test".into(),
            hardware: LoaderHardwareInfo::default(),
            boot: None,
            ota: None,
            serial: None,
        }
    }

    #[tokio::test]
    async fn only_accepted_epochs_notify_observers() {
        let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = changes.clone();
        let registry = LoaderRegistry::on_change(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let mac = "02:00:00:00:00:01".parse().unwrap();
        let current = announcement(mac, "current", "future");
        let stale = registry
            .accept_announcement(&current, &status(mac, "old", "future"), "127.0.0.1".into())
            .await
            .unwrap_err();
        assert_eq!(stale.code, "boot_epoch_mismatch");
        assert!(registry.snapshots().await.is_empty());
        registry
            .accept_announcement(
                &current,
                &status(mac, "current", "future"),
                "127.0.0.1".into(),
            )
            .await
            .unwrap();
        assert_eq!(changes.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn future_arch_is_displayed_without_affecting_identity() {
        let registry = LoaderRegistry::new();
        let mac = "02:00:00:00:00:01".parse().unwrap();
        registry
            .accept_announcement(
                &announcement(mac, "epoch-1", "future-isa"),
                &status(mac, "epoch-1", "future-isa"),
                "127.0.0.1".into(),
            )
            .await
            .unwrap();
        let snapshots = registry.snapshots().await;
        assert_eq!(snapshots[0].arch, "future-isa");
        assert_eq!(snapshots[0].boot_epoch, "epoch-1");
    }

    #[tokio::test]
    async fn arch_text_is_not_an_admission_condition() {
        let registry = LoaderRegistry::new();
        let mac = "02:00:00:00:00:01".parse().unwrap();
        assert!(
            !registry
                .accept_announcement(
                    &announcement(mac, "epoch-1", "loader-name"),
                    &status(mac, "epoch-1", "current-name"),
                    "127.0.0.1".into(),
                )
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn same_mac_from_two_active_sources_is_a_conflict() {
        let registry = LoaderRegistry::new();
        let mac = "02:00:00:00:00:01".parse().unwrap();
        registry
            .accept_announcement(
                &announcement(mac, "epoch-1", "future-isa"),
                &status(mac, "epoch-1", "future-isa"),
                "127.0.0.1".into(),
            )
            .await
            .unwrap();
        assert!(
            registry
                .accept_announcement(
                    &announcement(mac, "epoch-2", "future-isa"),
                    &status(mac, "epoch-2", "future-isa"),
                    "127.0.0.2".into(),
                )
                .await
                .unwrap()
        );
        assert!(registry.snapshots().await[0].conflict);
        assert!(
            registry
                .accept_announcement(
                    &announcement(mac, "epoch-3", "future-isa"),
                    &status(mac, "epoch-3", "future-isa"),
                    "127.0.0.1".into(),
                )
                .await
                .unwrap()
        );
        assert!(registry.snapshots().await[0].conflict);
    }

    #[tokio::test]
    async fn rejects_non_v7_announcements() {
        let registry = LoaderRegistry::new();
        let mac = "02:00:00:00:00:01".parse().unwrap();
        let mut old = announcement(mac, "epoch-1", "x86_64");
        old.protocol_version = DEVICE_PROTOCOL_VERSION - 1;
        let error = registry
            .accept_announcement(&old, &status(mac, "epoch-1", "x86_64"), "127.0.0.1".into())
            .await
            .unwrap_err();
        assert_eq!(error.code, "unsupported_protocol");
    }
}
