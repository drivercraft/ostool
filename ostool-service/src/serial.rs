pub mod ports;
pub use ostool_core::discovery;
pub mod network;
mod transport;
pub mod ws;

#[cfg(unix)]
mod physical;

pub(crate) mod attachment;
pub mod backend;
pub mod runtime;

mod uboot;

/// Lab resolves private network addresses and file credentials without exposing
/// them to the client. A Local console does not accept managed commands.
#[async_trait::async_trait]
pub trait ManagedSerial: Sync + std::ops::Deref<Target = crate::runtime::Runtime> {
    async fn expand(
        &self,
        session: &crate::session::SessionState,
        command: &str,
    ) -> anyhow::Result<String>;
    async fn tftp_network(
        &self,
        board: &crate::BoardConfig,
    ) -> anyhow::Result<(std::net::Ipv4Addr, Option<String>)>;
}
