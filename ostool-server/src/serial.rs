pub use ostool_core::discovery;
pub use ostool_service::serial::network;
pub(crate) mod ports;
mod transport;
pub mod ws;

#[cfg(unix)]
mod physical;

pub mod backend;
pub mod runtime;

pub mod uboot;

pub mod commands;
