use httpboot_protocol::SerialParameters;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SerialRuntimeStatus {
    pub phase: SerialRuntimePhase,
    pub port: Option<String>,
    pub parameters: Option<SerialParameters>,
    pub boot_epoch: Option<String>,
    pub binding_id: Option<String>,
    pub error: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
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
    SerialClosed,
    BootFailed,
    Expired,
    Dropped,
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
