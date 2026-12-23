use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify, watch};
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareRequest {
    #[serde(default)]
    pub commands: Vec<String>,
    pub kernel_load_addr: Option<u64>,
    pub fit_load_addr: Option<u64>,
    pub bootm_addr: Option<u64>,
    pub timeout_secs: Option<u64>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Prepared {
    pub kernel_load_addr: u64,
    pub fit_load_addr: u64,
    pub fdt_load_addr: Option<u64>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BootRequest {
    pub path: String,
    pub cmdline: Option<String>,
}

#[derive(Debug)]
pub struct UbootSession {
    pub request: Mutex<Option<PrepareRequest>>,
    pub prepared: watch::Sender<Option<Result<Prepared, String>>>,
    pub boot: Mutex<Option<BootRequest>>,
    pub changed: Notify,
}
impl Default for UbootSession {
    fn default() -> Self {
        Self {
            request: Mutex::new(None),
            prepared: watch::channel(None).0,
            boot: Mutex::new(None),
            changed: Notify::new(),
        }
    }
}
