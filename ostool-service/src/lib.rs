//! Shared transport, client contracts and hardware service assembly.
#[cfg(feature = "server")]
pub mod admin_events;
#[cfg(feature = "server")]
pub mod admin_power;
pub mod api;
mod contract;
pub mod policy;
#[cfg(feature = "server")]
pub mod uploads;

#[cfg(feature = "server")]
pub use ostool_core::board_pool;
#[cfg(feature = "server")]
pub mod config;
#[cfg(feature = "server")]
pub mod device;
#[cfg(feature = "server")]
pub mod http_boot;
#[cfg(feature = "server")]
pub use ostool_core::loader;
#[cfg(feature = "server")]
pub mod ota;
#[cfg(feature = "server")]
pub mod persistence;
#[cfg(feature = "server")]
pub use ostool_core::power;
#[cfg(feature = "server")]
pub use ostool_core::process;
#[cfg(feature = "server")]
pub mod power_session;
#[cfg(feature = "server")]
pub mod release;
#[cfg(feature = "server")]
pub mod runtime;
#[cfg(feature = "server")]
pub mod serial;
#[cfg(feature = "server")]
pub mod session;
#[cfg(feature = "server")]
pub mod state;
#[cfg(feature = "server")]
pub mod tftp;
#[cfg(feature = "server")]
pub mod virtual_qemu;

#[cfg(feature = "server")]
pub use api::router::build_router;
#[cfg(feature = "server")]
pub use config::{
    AxloaderSerialFlowControl, AxloaderSerialParameters, AxloaderSerialParity,
    AxloaderSerialStopBits, BoardConfig, BoardNetworkIdentity, BootConfig, BuiltinTftpConfig,
    CustomPowerManagement, LoaderNetworkConfig, PowerManagementConfig, PxeProfile, RuntimeConfig,
    SerialConfig, SerialPortKey, SerialPortKeyKind, SystemTftpdHpaConfig, TftpConfig,
    TftpNetworkConfig, UbootNetworkMode, UbootProfile, UefiHttpProfile, UploadLimitsConfig,
    VirtualQemuConfig, ZhongshengRelayPowerManagement,
};
#[cfg(feature = "server")]
pub use persistence::dtbs::{DtbFile, DtbStore};
#[cfg(feature = "server")]
pub use runtime::SessionHost;
#[cfg(all(test, feature = "server"))]
use state::build_lab_fixture;
#[cfg(feature = "server")]
pub use state::{AppState, BoardLeaseState};

#[cfg(feature = "server")]
pub mod jobs;
#[cfg(any(feature = "server", feature = "client"))]
pub mod lifecycle;
#[cfg(feature = "server")]
pub use ostool_core::qemu::QemuSpec;
#[cfg(feature = "server")]
pub use ostool_core::{output_matcher, shell_check};
#[cfg(feature = "client")]
pub mod auth;
#[cfg(feature = "server")]
pub mod axloader;
#[cfg(feature = "server")]
mod axloader_client;
#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "client")]
pub mod global_config;
#[cfg(any(feature = "server", feature = "client"))]
pub mod http_io;
#[cfg(all(feature = "server", target_os = "linux"))]
mod interactive;
#[cfg(feature = "server")]
pub mod studio;
#[cfg(feature = "server")]
pub mod uboot;
