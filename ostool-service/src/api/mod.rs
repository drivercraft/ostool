pub use crate::contract::*;
#[cfg(feature = "server")]
pub mod error;
#[cfg(feature = "server")]
pub mod models;
#[cfg(feature = "server")]
pub mod ota;
#[cfg(feature = "server")]
pub mod router;

#[cfg(feature = "server")]
#[derive(Clone)]
pub struct Target(pub String);
