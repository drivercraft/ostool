//! Lab deployment and optional embedded web assets.
pub use ostool_service::*;
pub mod admin_monitor;
pub mod network_test;
pub mod virtual_lab;
pub mod web;

pub fn build_router(state: AppState) -> axum::Router {
    ostool_service::build_router(state).merge(web::routes())
}
