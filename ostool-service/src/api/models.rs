use chrono::{DateTime, Utc};
pub use httpboot_protocol::{KernelPublishResponse, LoaderStatusResponse};
use httpboot_protocol::{LoaderHardwareInfo, MacAddress};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    config::{
        BoardConfig, BoardNetworkIdentity, BootConfig, PowerManagementConfig, SerialConfig,
        TftpConfig, TftpNetworkConfig, UploadLimitsConfig,
    },
    dtb_store::DtbFile,
    session::Session,
    state::BoardLeaseState,
    tftp::status::TftpStatus,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub code: String,
    pub message: String,
    pub details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardTypeSummary {
    pub board_type: String,
    pub tags: Vec<String>,
    pub total: usize,
    pub available: usize,
}

pub use crate::contract::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDetailResponse {
    pub session: Session,
    pub board: BoardConfig,
    pub serial_available: bool,
    pub serial_connected: bool,
    pub files: Vec<SharedSessionFileResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialStatusResponse {
    pub runtime: crate::serial::runtime::SerialRuntimeStatus,
    pub manager: ostool_serial::ManagerSnapshot,
    pub available: bool,
    pub connected: bool,
    pub port: Option<String>,
    pub baud_rate: Option<u32>,
    pub ws_url: Option<String>,
}

pub use ostool_core::discovery::SerialPortSummary;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminBoardUpsertRequest {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoaderDeviceSummary {
    pub mac_address: MacAddress,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateVirtualDeviceRequest {
    #[serde(default)]
    pub mac_address: Option<MacAddress>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualDeviceSummary {
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub id: String,
    pub mac_address: MacAddress,
    pub tap: String,
    pub powered: bool,
    pub serial_connected: bool,
    pub generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualDevicesResponse {
    pub enabled: bool,
    pub devices: Vec<VirtualDeviceSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DtbFileResponse {
    pub name: String,
    pub size: u64,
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
            updated_at: file.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardRuntimeStatusResponse {
    pub lease_state: BoardLeaseState,
    pub active_session_id: Option<String>,
    pub last_release_error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminTftpConfigResponse {
    pub tftp: TftpConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminTftpStatusResponse {
    pub status: TftpStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSessionsResponse {
    pub sessions: Vec<Session>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootProfileResponse {
    pub boot: BootConfig,
    pub server_ip: Option<String>,
    pub netmask: Option<String>,
    pub interface: Option<String>,
    pub http_base_url: Option<Url>,
}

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminServerConfigReadonly {
    pub listen_addr: String,
    pub data_dir: String,
    pub board_dir: String,
    pub dtb_dir: String,
    pub http_boot_public_base_url: Option<String>,
    pub dtb_upload_max_mib: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminServerConfigEditable {
    pub network: TftpNetworkConfig,
    pub upload_limits: UploadLimitsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminServerConfigResponse {
    pub readonly: AdminServerConfigReadonly,
    pub editable: AdminServerConfigEditable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateServerConfigRequest {
    pub network: TftpNetworkConfig,
    pub upload_limits: UploadLimitsConfig,
}
