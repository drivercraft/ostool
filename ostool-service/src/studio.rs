//! Optional Vite bundle. A private, one-use launch file exchanges a ticket for
//! a tab credential. Neither credential is carried in a URL or a cookie.
use axum::{
    Form, Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct Studio(Arc<Mutex<Sessions>>);
#[derive(Default)]
struct Sessions {
    tickets: Vec<(Uuid, Instant)>,
    tabs: Vec<(String, Instant)>,
}
impl Studio {
    pub fn permitted(&self, authorization: &str) -> bool {
        let mut sessions = self.0.lock().unwrap();
        sessions.tabs.retain(|(_, end)| Instant::now() < *end);
        sessions
            .tabs
            .iter()
            .any(|(token, _)| token == authorization)
    }
    pub fn protected(&self) -> Router {
        Router::new()
            .route("/api/v1/studio", post(ticket))
            .with_state(self.clone())
    }
    pub fn public(&self) -> Router {
        Router::new()
            .route("/admin/open", post(login))
            .route("/admin/assets/{file}", get(asset))
            .route("/assets/{file}", get(asset))
            .route("/admin/", get(index))
            .route("/admin/{*page}", get(index))
            .with_state(self.clone())
    }
}
fn bundle() -> Option<PathBuf> {
    let installed = crate::lifecycle::directory().ok()?.join("studio");
    if installed.join("index.html").is_file() {
        return Some(installed);
    }
    let sibling = std::env::current_exe().ok()?.parent()?.join("studio");
    sibling.join("index.html").is_file().then_some(sibling)
}
async fn ticket(State(studio): State<Studio>) -> Result<Json<Uuid>, StatusCode> {
    bundle().ok_or(StatusCode::NOT_FOUND)?;
    let mut sessions = studio.0.lock().unwrap();
    let key = Uuid::new_v4();
    sessions.tickets.retain(|(_, end)| Instant::now() < *end);
    if sessions.tickets.len() >= 32 {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    sessions
        .tickets
        .push((key, Instant::now() + Duration::from_secs(60)));
    Ok(Json(key))
}
#[derive(Deserialize)]
struct Login {
    ticket: Uuid,
}
async fn login(State(studio): State<Studio>, Form(form): Form<Login>) -> Response {
    let mut sessions = studio.0.lock().unwrap();
    let Some(i) = sessions
        .tickets
        .iter()
        .position(|(key, end)| *key == form.ticket && Instant::now() < *end)
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    sessions.tickets.swap_remove(i);
    sessions.tabs.retain(|(_, end)| Instant::now() < *end);
    if sessions.tabs.len() >= 32 {
        sessions.tabs.remove(0);
    }
    let token = Uuid::new_v4();
    sessions.tabs.push((
        format!("Bearer {token}"),
        Instant::now() + Duration::from_secs(8 * 3600),
    ));
    ([(header::CACHE_CONTROL,"no-store"),(header::X_FRAME_OPTIONS,"DENY")],Html(format!(r#"<!doctype html><script>sessionStorage.setItem("ostool.studio","{token}");location.replace("/admin/runtime-jobs")</script>"#))).into_response()
}
async fn index() -> Response {
    // The shared Vite bundle has separate public portal and admin entry points.
    if let Some(root) = bundle()
        && let Ok(page) = tokio::fs::read_to_string(root.join("admin/index.html")).await
    {
        return (
            [
                (header::X_FRAME_OPTIONS, "DENY"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            Html(page.replacen("<head>", &format!(
                r#"<head><meta name="ostool-studio"><script type="application/json" id="ostool-bootstrap">{}</script>"#,
                serde_json::json!({"edition":"local","enabled":false,"capabilities":crate::policy::Deployment::Local.capabilities()})
            ), 1)),
        )
            .into_response();
    }
    serve("index.html").await
}
async fn asset(Path(file): Path<String>) -> Response {
    if !file
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        || file.starts_with('.')
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve(&format!("assets/{file}")).await
}
async fn serve(file: &str) -> Response {
    let Some(dir) = bundle() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(dir.join(file)).await {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    mime_guess::from_path(file)
                        .first_or_octet_stream()
                        .to_string(),
                ),
                (header::X_FRAME_OPTIONS, "DENY".into()),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn launch() -> anyhow::Result<PathBuf> {
    let local = crate::lifecycle::connect(true).await?;
    let root = crate::lifecycle::directory()?;
    let response = local
        .client()?
        .post(format!("{}/api/v1/studio", local.url()))
        .send()
        .await?;
    anyhow::ensure!(
        response.status() != StatusCode::NOT_FOUND,
        "install the prebuilt Studio bundle in {}",
        root.join("studio").display()
    );
    let ticket = response.error_for_status()?.json::<Uuid>().await?;
    let path = root.join(format!("launch-{}.html", Uuid::new_v4()));
    std::fs::write(
        &path,
        format!(
            r#"<!doctype html><meta charset="utf-8"><form method="post" action="{}/admin/open"><input type="hidden" name="ticket" value="{ticket}"><button>Open ostool Studio</button></form><script>document.forms[0].submit()</script>"#,
            local.url()
        ),
    )?;
    Ok(path)
}
