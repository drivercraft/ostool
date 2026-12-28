//! Server crate for managing development boards, serial sessions, and TFTP files.

pub mod admin_events;
pub mod admin_monitor;
pub mod admin_power;
pub mod api;
pub mod audit;
pub use ostool_core::board_pool;
pub mod config;
pub mod dashboard;
pub mod device;
pub mod device_network;
pub mod device_security;
pub mod environment;
pub use ostool_service::http_boot;
pub mod loader;
pub mod network_test;
pub use ostool_service::ota;
pub mod persistence;
pub use ostool_core::power;
pub use ostool_core::process;
#[cfg(test)]
pub(crate) use ostool_service::power_session;
pub mod security;
pub mod serial;
pub use ostool_service::session;
pub mod state;
pub mod static_assets;
pub use ostool_service::tftp;
pub mod uploads;
pub mod virtual_lab;
pub use ostool_service::virtual_qemu;

pub use api::router::build_router;
pub use config::{
    AuthConfig, AxloaderSerialFlowControl, AxloaderSerialParameters, AxloaderSerialParity,
    AxloaderSerialStopBits, BoardConfig, BoardNetworkIdentity, BootConfig, BuiltinTftpConfig,
    CustomPowerManagement, DatabaseConfig, LoaderNetworkConfig, PowerManagementConfig, PxeProfile,
    RelayControl, SerialConfig, SerialPortKey, SerialPortKeyKind, ServerConfig,
    SystemTftpdHpaConfig, TftpConfig, TftpNetworkConfig, UbootNetworkMode, UbootProfile,
    UefiHttpProfile, UploadLimitsConfig, VirtualQemuConfig, ZhongshengRelayPowerManagement,
};
pub use ostool_service::runtime::SessionHost;
pub use persistence::{BoardStore, DtbFile, DtbStore};
pub use state::{AppState, BoardLeaseState, build_app_state};

#[cfg(test)]
mod web_contracts;
#[cfg(test)]
extern crate self as ostool_server;
#[cfg(test)]
#[path = "../tests/support/database.rs"]
pub(crate) mod test_support;
