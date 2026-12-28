use chrono::{DateTime, Utc};
pub use httpboot_protocol::{KernelPublishResponse, LoaderStatusResponse};
use httpboot_protocol::{LoaderHardwareInfo, MacAddress};
use serde::{Deserialize, Serialize};

use crate::{
    config::{
        BoardConfig, BoardNetworkIdentity, BootConfig, PowerManagementConfig, SerialConfig,
        SerialPortKey, TftpConfig, TftpNetworkConfig, UploadLimitsConfig,
    },
    persistence::dtbs::DtbFile,
    session::Session,
    state::{BoardLeaseState, BoardRuntimeState},
    tftp::status::TftpStatus,
};

/// Anonymous device directory. Never serialize BoardConfig into this response.
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct PublicDevice {
    pub id: String,
    pub board_type: String,
    pub tags: Vec<String>,
    pub disabled: bool,
}

impl From<&BoardConfig> for PublicDevice {
    fn from(board: &BoardConfig) -> Self {
        Self {
            id: board.id.clone(),
            board_type: board.board_type.clone(),
            tags: board.tags.clone(),
            disabled: board.disabled,
        }
    }
}

/// Inventory projection. Operational commands and boot-network configuration
/// belong only in the explicitly selected administrator editor.
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminBoardSummary {
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub revision: i64,
    pub incarnation: String,
    pub allow_instant_use: bool,
    pub id: String,
    pub board_type: String,
    pub tags: Vec<String>,
    pub disabled: bool,
    pub dtb_disabled: Option<bool>,
    pub serial: Option<SerialConfig>,
    pub network_identity: Option<BoardNetworkIdentity>,
    pub boot: AdminBootSummary,
    pub power_management: AdminPowerSummary,
}
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdminPowerSummary {
    Manual,
    Custom,
    ZhongshengRelay {
        key: SerialPortKey,
        control: crate::config::RelayControl,
        resolved_device_path: Option<String>,
    },
    Qemu {
        virtual_device_id: String,
    },
}
impl From<&PowerManagementConfig> for AdminPowerSummary {
    fn from(power: &PowerManagementConfig) -> Self {
        match power {
            PowerManagementConfig::Manual => Self::Manual,
            PowerManagementConfig::Custom(_) => Self::Custom,
            PowerManagementConfig::ZhongshengRelay(relay) => Self::ZhongshengRelay {
                key: relay.key.clone(),
                control: relay.control.clone(),
                resolved_device_path: None,
            },
            PowerManagementConfig::Qemu { virtual_device_id } => Self::Qemu {
                virtual_device_id: virtual_device_id.clone(),
            },
        }
    }
}
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminBootSummary {
    pub kind: String,
}
impl AdminBoardSummary {
    pub fn from_board(
        board: &BoardConfig,
        timestamps: Option<(DateTime<Utc>, DateTime<Utc>)>,
    ) -> Self {
        let (created_at, updated_at) = timestamps.unzip();
        Self {
            created_at,
            updated_at,
            revision: 0,
            incarnation: String::new(),
            power_management: AdminPowerSummary::from(&board.power_management),
            allow_instant_use: board.allow_instant_use,
            id: board.id.clone(),
            board_type: board.board_type.clone(),
            tags: board.tags.clone(),
            disabled: board.disabled,
            dtb_disabled: crate::persistence::dtbs::board_preset_dtb_name(board)
                .is_none()
                .then_some(false),
            serial: board.serial.clone(),
            network_identity: board.network_identity.clone(),
            boot: AdminBootSummary {
                kind: board.boot.kind_name().into(),
            },
        }
    }
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub code: String,
    pub message: String,
    pub details: Option<serde_json::Value>,
}

pub use crate::contract::*;

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct SessionDetailResponse {
    pub session: Session,
    pub board: PublicDevice,
    pub serial_available: bool,
    pub serial_connected: bool,
    pub files: Vec<SharedSessionFileResponse>,
}

pub type SerialStatusResponse =
    crate::contract::SerialStatusResponse<crate::serial::runtime::SerialRuntimeStatus>;

pub use ostool_core::discovery::SerialPortSummary;

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetDisabledRequest {
    pub disabled: bool,
    #[serde(default)]
    pub expected_revision: Option<i64>,
    #[serde(default)]
    pub expected_incarnation: Option<String>,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminBoardUpsertRequest {
    #[serde(default)]
    pub expected_revision: Option<i64>,
    #[serde(default)]
    pub expected_incarnation: Option<String>,
    #[serde(default)]
    pub allow_instant_use: bool,
    #[serde(default)]
    pub reset_command: Option<String>,
    pub id: Option<String>,
    pub board_type: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub notes: Option<String>,
    #[serde(default)]
    pub disabled: bool,
    pub serial: Option<SerialConfig>,
    pub power_management: PowerManagementConfig,
    pub boot: BootConfig,
    #[serde(default)]
    pub network_identity: Option<BoardNetworkIdentity>,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct LoaderDeviceSummary {
    #[schemars(with = "String")]
    pub mac_address: MacAddress,
    #[schemars(with = "String")]
    pub current_mac_address: MacAddress,
    pub ip_address: String,
    pub arch: String,
    pub loader_version: String,
    pub hardware: LoaderHardwareInfo,
    pub last_seen_at: DateTime<Utc>,
    pub online: bool,
    pub conflict: bool,
    pub bound_board_id: Option<String>,
    pub boot_epoch: String,
}

#[derive(schemars::JsonSchema, Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateVirtualDeviceRequest {
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub mac_address: Option<MacAddress>,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct VirtualDeviceSummary {
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub id: String,
    #[schemars(with = "String")]
    pub mac_address: MacAddress,
    pub tap: String,
    pub powered: bool,
    pub serial_connected: bool,
    pub generation: u64,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct VirtualDevicesResponse {
    pub enabled: bool,
    pub devices: Vec<VirtualDeviceSummary>,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct DtbFileResponse {
    pub name: String,
    pub size: u64,
    pub disabled: bool,
    pub updated_at: DateTime<Utc>,
    pub relative_tftp_path_template: String,
}

impl DtbFileResponse {
    pub fn from_dtb(file: DtbFile) -> Self {
        let name = file.name;
        Self {
            relative_tftp_path_template: format!("boot/dtb/{name}"),
            name,
            size: file.size,
            disabled: file.disabled,
            updated_at: file.updated_at,
        }
    }
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct NetworkInterfaceSummary {
    pub name: String,
    pub label: String,
    pub ipv4_addresses: Vec<String>,
    pub netmask: Option<String>,
    pub loopback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResponse {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BoardPowerAction {
    PowerOn,
    PowerOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardPowerStatusResponse {
    pub available: bool,
    pub powered: Option<bool>,
    pub last_action: Option<BoardPowerAction>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
#[schemars(rename = "Runtime")]
pub struct BoardRuntimeStatusResponse {
    pub lease_state: BoardLeaseState,
    pub active_session_id: Option<String>,
    pub last_release_error: Option<String>,
    #[serde(default)]
    pub shared_resource_busy: bool,
    #[serde(default)]
    pub persistence_pending: bool,
    pub persistence_error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl From<BoardRuntimeState> for BoardRuntimeStatusResponse {
    fn from(state: BoardRuntimeState) -> Self {
        Self {
            lease_state: state.lease_state,
            active_session_id: state.active_session_id,
            shared_resource_busy: state.shared_resource_busy,
            persistence_pending: state.persistence_pending,
            persistence_error: state.persistence_error.map(str::to_owned),
            last_release_error: state
                .last_release_error
                .map(|_| crate::persistence::leases::RELEASE_ERROR.into()),
            updated_at: state.updated_at,
        }
    }
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminTftpConfigResponse {
    pub tftp: TftpConfig,
    pub active_tftp: TftpConfig,
    pub restart_required: bool,
    pub revision: i64,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminTftpConfigUpdateRequest {
    pub tftp: TftpConfig,
    pub expected_revision: i64,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminTftpStatusResponse {
    pub status: TftpStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSessionsResponse {
    pub sessions: Vec<AdminSession>,
}
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminSession {
    #[serde(flatten)]
    pub session: Session,
    pub owner_username: Option<String>,
    pub owner_user_id: Option<uuid::Uuid>,
    pub rental_id: Option<uuid::Uuid>,
    pub rental_starts_at: Option<chrono::DateTime<chrono::Utc>>,
    pub rental_ends_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub type BootProfileResponse = crate::contract::BootProfileResponse<BootConfig>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminOverviewResponse {
    pub board_count_total: usize,
    pub board_count_available: usize,
    pub disabled_board_count: usize,
    pub active_session_count: usize,
    pub board_types: Vec<BoardTypeSummary>,
    pub tftp_status: TftpStatus,
    pub server: AdminServerConfigReadonly,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminServerConfigReadonly {
    pub listen_addr: String,
    pub data_dir: String,
    pub http_boot_public_base_url: Option<String>,
    pub dtb_upload_max_mib: u32,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminServerConfigEditable {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_retention_days: Option<u32>,
    pub network: TftpNetworkConfig,
    pub upload_limits: UploadLimitsConfig,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AdminServerConfigResponse {
    pub readonly: AdminServerConfigReadonly,
    pub editable: AdminServerConfigEditable,
    pub revision: i64,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct UpdateServerConfigRequest {
    pub expected_revision: i64,
    #[serde(default)]
    pub audit_retention_days: Option<u32>,
    pub network: TftpNetworkConfig,
    pub upload_limits: UploadLimitsConfig,
}
