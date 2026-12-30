//! Hardware runtime components independent of transport and deployment.
pub mod artifact;
#[cfg(feature = "hardware")]
pub mod board_pool;
#[cfg(feature = "hardware")]
pub mod config;
#[cfg(feature = "hardware")]
pub mod discovery;
#[cfg(feature = "jobs")]
pub mod job;
#[cfg(feature = "hardware")]
pub mod loader;
#[cfg(feature = "hardware")]
pub mod output_matcher;
#[cfg(feature = "hardware")]
pub mod power;
#[cfg(feature = "hardware")]
pub mod process;
#[cfg(feature = "hardware")]
pub mod qemu;
#[cfg(all(unix, feature = "hardware", any(test, feature = "test-support")))]
#[doc(hidden)]
pub mod relay_test;
#[cfg(feature = "hardware")]
pub mod resource;
#[cfg(feature = "hardware")]
pub mod scheduler;
#[cfg(feature = "hardware")]
pub mod session;
#[cfg(feature = "hardware")]
pub mod shell_check;
