//! Public device documents have their own administrator editing workflow.
use crate::{
    AppState,
    api::error::ApiError,
    persistence::documents::{DeviceDocument, DocumentSummary, DocumentView},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::get,
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[cfg(test)]
pub(crate) fn request_schemas(schemas: &mut schemars::SchemaGenerator) {
    schemas.subschema_for::<Save>();
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/admin/device-documents/{id}",
            get(view).put(save_device_document),
        )
        .route("/api/v1/site/device-documents", get(summaries))
        .route("/api/v1/site/device-documents/{id}", get(public_view))
}
async fn summaries(
    State(state): State<AppState>,
) -> Result<Json<BTreeMap<String, DocumentSummary>>, ApiError> {
    Ok(Json(state.database.device_document_summaries().await?))
}
async fn view(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DocumentView>, ApiError> {
    Ok(Json(state.database.device_document(&id).await?))
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct DeviceDocumentView {
    id: String,
    revision: i64,
    document: DeviceDocument,
}

async fn public_view(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DeviceDocumentView>, ApiError> {
    let view = state.database.device_document(&id).await?;
    Ok(Json(DeviceDocumentView {
        id,
        revision: view.revision,
        document: view.document.unwrap_or_default(),
    }))
}

#[derive(schemars::JsonSchema, Deserialize)]
#[schemars(rename = "DeviceDocumentInput")]
#[serde(deny_unknown_fields)]
struct Save {
    expected_incarnation: Option<String>,
    revision: i64,
    document: DeviceDocument,
}
async fn save_device_document(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Save>,
) -> Result<Json<DocumentView>, ApiError> {
    let incarnation =
        ostool_service::api::router::expected_incarnation(input.expected_incarnation)?;
    let _inventory = state.board_inventory_gate.lock().await;
    state.board_store.check_parent(&id, &incarnation).await?;
    input
        .document
        .validate()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let revision = state
        .database
        .save_device_document(&id, &incarnation, input.revision, &input.document)
        .await?
        .ok_or_else(|| ApiError::revision_conflict("device_document_revision_conflict"))?;
    state.admin_events.invalidate(&["device_documents"]);
    Ok(Json(DocumentView {
        board_id: id,
        incarnation,
        revision,
        document: Some(input.document),
    }))
}
