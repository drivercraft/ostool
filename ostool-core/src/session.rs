use httpboot_protocol::SerialParameters;
use serde::{Deserialize, Serialize};

#[derive(schemars::JsonSchema, Debug, Clone, Default, Serialize, Deserialize)]
pub struct SerialRuntimeStatus {
    pub phase: SerialRuntimePhase,
    pub port: Option<String>,
    pub parameters: Option<SerialParameters>,
    #[serde(skip_serializing)]
    pub boot_epoch: Option<String>,
    #[serde(skip_serializing)]
    pub binding_id: Option<String>,
    pub error: Option<String>,
    pub warning: Option<String>,
}
impl SerialRuntimeStatus {
    /// Administrators need UART diagnostics, not device binding credentials or
    /// arbitrary errors originating from device responses and external commands.
    pub fn management_view(mut self) -> Self {
        self.boot_epoch = None;
        self.binding_id = None;
        self.error = self.error.map(|_| "串口连接失败，请检查服务器日志".into());
        self.warning = self
            .warning
            .map(|_| "串口连接异常，请检查服务器日志".into());
        self
    }
    /// Only connection state belongs in the user API; UART identity stays on the host.
    pub fn public_view(self) -> Self {
        Self {
            phase: self.phase,
            error: self.error.map(|_| "串口连接失败，请联系管理员".into()),
            warning: self.warning.map(|_| "串口连接异常，请联系管理员".into()),
            ..Default::default()
        }
    }
}
#[derive(
    schemars::JsonSchema, Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq,
)]
#[serde(rename_all = "snake_case")]
pub enum SerialRuntimePhase {
    #[default]
    WaitingDevice,
    Verifying,
    Discovering,
    Bound,
    Recovering,
    Failed,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStopReason {
    ApiDelete,
    AdminRelease,
    RentalRevoked,
    AuthorizationUnavailable,
    ServerShutdown,
    SerialClosed,
    BootFailed,
    Expired,
    Dropped,
}

impl SessionStopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApiDelete => "client_released",
            Self::AdminRelease => "admin_released",
            Self::SerialClosed => "serial_closed",
            Self::BootFailed => "boot_failed",
            Self::Expired => "lease_expired",
            Self::Dropped => "session_dropped",
            Self::RentalRevoked => "rental_revoked",
            Self::AuthorizationUnavailable => "authorization_unavailable",
            Self::ServerShutdown => "server_shutdown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBootCommand {
    /// Snapshot the board preset at publication so retries send identical bytes.
    pub dtb: Option<std::sync::Arc<[u8]>>,
    pub boot_id: String,
    pub kernel_path: String,
    pub kernel_size: u64,
    pub kernel_sha256: String,
    pub initramfs: Option<httpboot_protocol::BootFile>,
    pub cmdline: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderStatusUpdateError {
    NoBootCommand,
    StaleBoot,
}
