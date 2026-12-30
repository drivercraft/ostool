//! Public-edition authentication protections. Local edition remains anonymous.
pub mod captcha;
pub mod config;
pub mod crypto;
pub mod mail;
pub mod mfa;
pub mod names;
pub mod permissions;
pub mod rate_limit;
pub mod sessions;
pub mod store;
pub mod web;

#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct VerificationResult {
    verified: bool,
}
