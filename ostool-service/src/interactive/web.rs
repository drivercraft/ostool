use super::*;
use axum::{
    http::{HeaderMap, header},
    response::Html,
};
use std::net::SocketAddr;
#[derive(Clone)]
struct Browser {
    hub: Hub,
    host: String,
    auth: Arc<Mutex<Auth>>,
    workspace: Option<String>,
}
pub(super) type Listeners =
    Arc<Mutex<HashMap<SocketAddr, (String, Option<String>, Arc<Mutex<Auth>>)>>>;
pub(super) struct Auth {
    ticket: Option<Uuid>,
    expires: Instant,
    attempts: u8,
    tabs: HashMap<Uuid, Instant>,
}
#[derive(Deserialize)]
pub(super) struct Open {
    listen: SocketAddr,
    browser: Option<SocketAddr>,
    workspace: Option<String>,
}
pub(super) async fn open(
    State(hub): State<Hub>,
    Json(request): Json<Open>,
) -> Result<Json<Value>, Code> {
    if !request.listen.ip().is_loopback() {
        return Err(Code::BAD_REQUEST);
    }
    if request.browser.is_some_and(|addr| !addr.ip().is_loopback()) {
        return Err(Code::BAD_REQUEST);
    }
    let ticket = Uuid::new_v4();
    let mut listeners = hub.listeners.lock().await;
    if let Some((host, workspace, auth)) = listeners.get(&request.listen) {
        if workspace != &request.workspace
            || request.browser.unwrap_or(request.listen).to_string() != *host
        {
            return Err(Code::CONFLICT);
        }
        let mut a = auth.lock().await;
        a.ticket = Some(ticket);
        a.attempts = 0;
        a.expires = Instant::now() + Duration::from_secs(120);
        return Ok(Json(
            json!({"url":format!("http://{host}/"),"ticket":ticket}),
        ));
    }
    let listener = tokio::net::TcpListener::bind(request.listen)
        .await
        .map_err(|_| Code::CONFLICT)?;
    let addr = listener
        .local_addr()
        .map_err(|_| Code::INTERNAL_SERVER_ERROR)?;
    let host = request.browser.unwrap_or(addr).to_string();
    let auth = Arc::new(Mutex::new(Auth {
        ticket: Some(ticket),
        expires: Instant::now() + Duration::from_secs(120),
        attempts: 0,
        tabs: Default::default(),
    }));
    listeners.insert(
        addr,
        (host.clone(), request.workspace.clone(), auth.clone()),
    );
    drop(listeners);
    let state = Browser {
        hub: hub.clone(),
        host: host.clone(),
        workspace: request.workspace,
        auth,
    };
    use axum::serve::ListenerExt;
    let listener = listener.tap_io(|stream| {
        let _ = stream.set_nodelay(true);
    });
    let app = Router::new()
        .route("/", get(async || Html(include_str!("studio.html"))))
        .route("/pair", post(pair))
        .route("/jobs", get(list))
        .route("/jobs/{id}/stream/{kind}", get(stream))
        .route("/jobs/{id}/frame", get(image))
        .route("/jobs/{id}/uart", get(log))
        .route("/jobs/{id}/input", post(send))
        .route("/jobs/{id}/cancel", post(cancel))
        .layer(axum::middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(tokio::time::sleep(Duration::from_secs(8 * 3600)))
            .await;
        hub.listeners.lock().await.remove(&addr);
    });
    Ok(Json(
        json!({"url":format!("http://{host}/"),"ticket":ticket}),
    ))
}
async fn guard(
    State(b): State<Browser>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, Code> {
    let headers = request.headers();
    let origin = headers.get(header::ORIGIN);
    if headers
        .get(header::HOST)
        .is_none_or(|h| h != b.host.as_str())
        || origin.is_some_and(|o| o != format!("http://{}", b.host).as_str())
        || (request.method() == "POST" && origin.is_none())
    {
        return Err(Code::FORBIDDEN);
    }
    if !matches!(request.uri().path(), "/" | "/pair") {
        let actor = credential(headers)?;
        if !b
            .auth
            .lock()
            .await
            .tabs
            .get(&actor)
            .is_some_and(|end| *end > Instant::now())
        {
            return Err(Code::UNAUTHORIZED);
        }
        request.extensions_mut().insert(actor);
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::X_FRAME_OPTIONS,
        axum::http::HeaderValue::from_static("DENY"),
    );
    Ok(response)
}
fn credential(h: &HeaderMap) -> Result<Uuid, Code> {
    h.get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok()?.strip_prefix("Bearer ")?.parse().ok())
        .ok_or(Code::UNAUTHORIZED)
}
async fn pair(State(b): State<Browser>, Json(ticket): Json<Uuid>) -> Result<Json<Uuid>, Code> {
    let mut a = b.auth.lock().await;
    a.attempts = a.attempts.saturating_add(1);
    if a.attempts > 5 || a.expires <= Instant::now() || a.ticket != Some(ticket) {
        return Err(Code::UNAUTHORIZED);
    }
    a.ticket = None;
    a.tabs.retain(|_, end| *end > Instant::now());
    if a.tabs.len() >= 32 {
        return Err(Code::TOO_MANY_REQUESTS);
    }
    let token = Uuid::new_v4();
    a.tabs
        .insert(token, Instant::now() + Duration::from_secs(8 * 3600));
    Ok(Json(token))
}
impl Browser {
    fn permits(&self, s: &Session) -> bool {
        self.workspace
            .as_ref()
            .is_none_or(|w| s.project["workspace"] == *w)
    }
    async fn session(&self, id: &str) -> Result<Session, Code> {
        let s = self.hub.lookup(id).await?;
        if !self.permits(&s) {
            return Err(Code::FORBIDDEN);
        }
        Ok(s)
    }
}
async fn list(State(b): State<Browser>) -> Json<Value> {
    let sessions: Vec<_> = b
        .hub
        .sessions
        .lock()
        .await
        .values()
        .filter(|s| b.permits(s))
        .cloned()
        .collect();
    let mut items = vec![];
    for s in sessions {
        items.push(s.info().await);
    }
    Json(json!({"instance":b.hub.instance,"workspace":b.workspace,"items":items}))
}
async fn image(State(b): State<Browser>, Path(id): Path<String>) -> Result<Bytes, Code> {
    display::snapshot(&b.session(&id).await?.view).await
}
async fn log(State(b): State<Browser>, Path(id): Path<String>) -> Result<Bytes, Code> {
    Ok(b.session(&id).await?.job.log().into())
}
async fn send(
    State(b): State<Browser>,
    Path(id): Path<String>,
    axum::Extension(actor): axum::Extension<Uuid>,
    Json(action): Json<input::Action>,
) -> Result<Json<Value>, Code> {
    input::dispatch(&b.session(&id).await?, actor, action).await
}
async fn cancel(State(b): State<Browser>, Path(id): Path<String>) -> Result<Code, Code> {
    b.session(&id).await?.job.cancel();
    Ok(Code::ACCEPTED)
}
async fn stream(
    State(b): State<Browser>,
    Path((id, kind)): Path<(String, String)>,
    axum::Extension(actor): axum::Extension<Uuid>,
    ws: axum::extract::WebSocketUpgrade,
) -> Result<axum::response::Response, Code> {
    let session = b.session(&id).await?;
    let end = *b
        .auth
        .lock()
        .await
        .tabs
        .get(&actor)
        .ok_or(Code::UNAUTHORIZED)?;
    if !matches!(kind.as_str(), "input" | "rfb" | "rtc") {
        return Err(Code::NOT_FOUND);
    }
    Ok(ws
        .max_message_size(65536)
        .max_frame_size(65536)
        .on_upgrade(move |socket| async move {
            let result = tokio::select! {
                _ = tokio::time::sleep_until(end) => return,
                _ = session.tx.closed() => return,
                r = streams::serve(socket, &session, &kind) => r,
            };
            if let Err(error) = result {
                log::debug!("desktop {kind}: {error}");
            }
        }))
}
