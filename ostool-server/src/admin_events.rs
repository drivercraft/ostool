//! Revisioned management projection. Business owners invalidate affected topics;
//! one projector serializes reads and publication. Subscribers never read owners.
use crate::AppState;
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
};
use futures_util::{Stream, StreamExt, stream};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    convert::Infallible,
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, watch};

pub const TOPICS: &[&str] = &[
    "site",
    "device_catalog",
    "device_documents",
    "legal_history",
    "mail_deliveries",
    "security_revision",
    "boards",
    "board_revision",
    "runtimes",
    "sessions",
    "jobs",
    "session_history",
    "loaders",
    "ota",
    "virtual",
    "dtbs",
    "serial",
    "serial_manager",
    "network",
    "server",
    "tftp",
    "tftp_status",
    "overview",
    "power_actions",
    "users",
    "roles",
    "permissions",
    "deployment",
    "account_settings",
    "rentals",
    "rental_requests",
    "dashboard",
    "audit",
];
const HISTORY_LIMIT: usize = 256;

pub(crate) fn local_topic_enabled(topic: &str) -> bool {
    !matches!(
        topic,
        "account_settings"
            | "deployment"
            | "users"
            | "roles"
            | "permissions"
            | "rentals"
            | "rental_requests"
            | "mail_deliveries"
            | "legal_history"
            | "security_revision"
            | "listing"
            | "rental_editor"
    )
}

#[derive(Clone, Debug, Serialize)]
pub struct Update {
    pub epoch: String,
    pub revision: u64,
    pub kind: &'static str,
    pub data: BTreeMap<String, Value>,
    #[serde(skip)]
    board_ids: BTreeSet<String>,
}

impl Update {
    fn refreshes_editor(&self, id: &str) -> bool {
        self.kind == "snapshot" || self.data.contains_key("serial") || self.board_ids.contains(id)
    }
}

#[derive(Debug)]
struct Projection {
    epoch: String,
    revision: u64,
    initialized: bool,
    data: BTreeMap<String, Value>,
    history: VecDeque<Update>,
    pending_board_ids: BTreeSet<String>,
}
#[derive(Clone, Debug)]
pub struct AdminEvents {
    projection: Arc<Mutex<Projection>>,
    dirty: Arc<Mutex<BTreeSet<&'static str>>>,
    wake: Arc<Notify>,
    changed: watch::Sender<u64>,
    lease_revision: Arc<std::sync::atomic::AtomicU64>,
    revisions: Arc<Mutex<BTreeMap<&'static str, u64>>>,
}
impl Default for AdminEvents {
    fn default() -> Self {
        Self {
            projection: Arc::new(Mutex::new(Projection {
                epoch: uuid::Uuid::new_v4().to_string(),
                revision: 0,
                initialized: false,
                data: BTreeMap::new(),
                history: VecDeque::new(),
                pending_board_ids: BTreeSet::new(),
            })),
            dirty: Arc::new(Mutex::new(BTreeSet::new())),
            wake: Arc::new(Notify::new()),
            changed: watch::channel(0).0,
            lease_revision: Arc::default(),
            revisions: Arc::default(),
        }
    }
}
impl AdminEvents {
    pub(crate) fn revision(&self, topic: &str) -> u64 {
        *self.revisions.lock().unwrap().get(topic).unwrap_or(&0)
    }
    pub(crate) fn lease_revision(&self) -> u64 {
        self.lease_revision
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    pub(crate) fn boards_changed(&self, ids: &[&str]) {
        self.projection
            .lock()
            .unwrap()
            .pending_board_ids
            .extend(ids.iter().map(|id| id.to_string()));
        self.invalidate(&["boards"]);
    }

    pub fn invalidate(&self, topics: &[&'static str]) {
        let mut dirty = self.dirty.lock().unwrap();
        for topic in topics {
            *self.revisions.lock().unwrap().entry(topic).or_default() += 1;
            dirty.insert(topic);
            if *topic == "session_history" {
                self.lease_revision
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            match *topic {
                "users" => {
                    dirty.insert("roles");
                }
                "boards" => {
                    dirty.extend([
                        "board_revision",
                        "runtimes",
                        "loaders",
                        "overview",
                        "device_catalog",
                        "device_documents",
                    ]);
                }
                "sessions" | "runtimes" => {
                    dirty.extend(["sessions", "runtimes", "overview"]);
                }
                "network" | "server" | "tftp" => {
                    dirty.extend(["tftp_status", "overview"]);
                }
                "tftp_status" => {
                    dirty.insert("overview");
                }
                "serial" => {
                    dirty.insert("boards");
                }
                _ => {}
            }
            if !matches!(*topic, "dashboard" | "audit" | "jobs") {
                dirty.insert("dashboard");
            }
            if *topic == "ota" {
                dirty.insert("audit");
            }
        }
        drop(dirty);
        self.wake.notify_one();
    }
    fn publish(&self, values: BTreeMap<String, Value>) {
        let mut p = self.projection.lock().unwrap();
        let changes: BTreeMap<_, _> = values
            .into_iter()
            .filter(|(k, v)| p.data.get(k) != Some(v))
            .collect();
        if changes.is_empty() && p.initialized {
            return;
        }
        p.initialized = true;
        p.revision += 1;
        p.data.extend(changes.clone());
        let update = Update {
            epoch: p.epoch.clone(),
            revision: p.revision,
            kind: "update",
            // List and revision are published separately. Only the revision covers
            // all edits, including fields omitted from the list (e.g. notes).
            board_ids: if changes.contains_key("board_revision") {
                std::mem::take(&mut p.pending_board_ids)
            } else {
                BTreeSet::new()
            },
            data: changes,
        };
        p.history.push_back(update);
        while p.history.len() > HISTORY_LIMIT {
            p.history.pop_front();
        }
        self.changed.send_replace(p.revision);
    }
    fn after(&self, cursor: Option<&str>) -> VecDeque<Update> {
        let p = self.projection.lock().unwrap();
        if let Some((epoch, revision)) = cursor.and_then(|c| c.rsplit_once(':'))
            && epoch == p.epoch
            && let Ok(revision) = revision.parse::<u64>()
            && revision <= p.revision
            && p.history
                .front()
                .is_some_and(|first| revision >= first.revision.saturating_sub(1))
        {
            return p
                .history
                .iter()
                .filter(|e| e.revision > revision)
                .cloned()
                .collect();
        }
        VecDeque::from([Update {
            epoch: p.epoch.clone(),
            revision: p.revision,
            kind: "snapshot",
            data: p.data.clone(),
            board_ids: BTreeSet::new(),
        }])
    }
    pub(crate) fn start(&self, state: AppState) {
        let events = self.clone();
        let mut jobs = state.jobs.subscribe();
        let updates = self.clone();
        tokio::spawn(async move {
            while jobs.changed().await.is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                updates.invalidate(&["jobs"]);
            }
        });
        events.invalidate(TOPICS);
        tokio::spawn(async move {
            loop {
                events.wake.notified().await;
                // Merge bursts of mutations into one projection pass.
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let mut topics = std::mem::take(&mut *events.dirty.lock().unwrap());
                let overview = topics.remove("overview");
                let mut reads = futures_util::stream::FuturesUnordered::new();
                while !topics.is_empty() || !reads.is_empty() {
                    while reads.len() < 4 {
                        let Some(topic) = topics.pop_first() else {
                            break;
                        };
                        let state = state.clone();
                        reads.push(async move {
                            (topic, crate::api::router::admin_topic(&state, topic).await)
                        });
                    }
                    if let Some((topic, result)) = reads.next().await {
                        let value = result
                            .unwrap_or_else(|error| serde_json::json!({"error":error.message}));
                        // Publish each ready resource without waiting for unrelated I/O.
                        events.publish(BTreeMap::from([(topic.to_string(), value)]));
                    }
                }
                if overview {
                    let status = {
                        events
                            .projection
                            .lock()
                            .unwrap()
                            .data
                            .get("tftp_status")
                            .cloned()
                    }
                    .unwrap_or(Value::Null);
                    let value = crate::api::router::projected_overview(&state, status)
                        .await
                        .unwrap_or_else(|error| serde_json::json!({"error":error.message}));
                    events.publish(BTreeMap::from([("overview".into(), value)]));
                }
            }
        });
    }
}

pub async fn subscribe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, crate::api::error::ApiError> {
    subscribe_scoped(state, headers, query, None).await
}

pub async fn subscribe_site(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(mut query): Query<BTreeMap<String, String>>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, crate::api::error::ApiError> {
    query.insert("public_site".into(), "1".into());
    subscribe_scoped(state, headers, query, None).await
}
pub async fn subscribe_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
    axum::extract::Extension(crate::api::auth::CurrentUser(user)): axum::extract::Extension<
        crate::api::auth::CurrentUser,
    >,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, crate::api::error::ApiError> {
    subscribe_scoped(state, headers, query, Some(user.id)).await
}

pub async fn subscribe_security(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(mut query): Query<BTreeMap<String, String>>,
    axum::extract::Extension(crate::api::auth::CurrentUser(user)): axum::extract::Extension<
        crate::api::auth::CurrentUser,
    >,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, crate::api::error::ApiError> {
    query.insert("security_view".into(), "1".into());
    subscribe_scoped(state, headers, query, Some(user.id)).await
}

async fn subscribe_scoped(
    state: AppState,
    headers: HeaderMap,
    query: BTreeMap<String, String>,
    account: Option<uuid::Uuid>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, crate::api::error::ApiError> {
    let events = state.admin_events.clone();
    let mut changed = events.changed.subscribe();
    // Subscribe before checking readiness; publication and its cursor share a lock.
    while !events.projection.lock().unwrap().initialized {
        if changed.changed().await.is_err() {
            break;
        }
    }
    let cursor = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let cookie_config = state.config.read().await.clone();
    let local = !cookie_config.edition.is_public();
    if local
        && (query.contains_key("list_view")
            || query.contains_key("editor_view")
            || query.get("security_view").is_some_and(|value| value == "1")
            || query
                .get("topics")
                .is_some_and(|topics| topics.split(',').any(|topic| !local_topic_enabled(topic))))
    {
        return Err(crate::api::error::ApiError::not_found(
            "this feature is unavailable in local edition",
        ));
    }
    let credential = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned)
        .or_else(|| {
            let surface = if query.get("surface").is_some_and(|value| value == "admin") {
                crate::security::web::Surface::Admin
            } else if account.is_some() {
                crate::security::web::Surface::Website
            } else {
                crate::security::web::Surface::Admin
            };
            let name = surface.cookie_name(false, crate::security::web::secure(&cookie_config));
            crate::security::web::cookie(&headers, &name).map(str::to_owned)
        });
    let public_site = query.get("public_site").is_some_and(|v| v == "1");
    let database = if !public_site && cookie_config.edition.is_public() {
        Some(state.database.clone())
    } else {
        None
    };
    let audit_filters =
        if account.is_none() && query.get("audit_view").is_some_and(|value| value == "1") {
            Some(crate::audit::Filters::from_stream(&query)?)
        } else {
            None
        };
    let lease_filters =
        if !public_site && account.is_none() && query.get("lease_view").is_some_and(|v| v == "1") {
            Some(
                crate::persistence::leases::LeaseFilters::from_stream(&query)
                    .map_err(|error| crate::api::error::ApiError::bad_request(error.to_string()))?,
            )
        } else {
            None
        };
    let security_only = query.get("security_view").is_some_and(|value| value == "1");
    let requested_topics = if !public_site && account.is_none() {
        query
            .get("topics")
            .map(|value| value.split(',').map(str::to_owned).collect::<BTreeSet<_>>())
    } else {
        None
    };
    if requested_topics.as_ref().is_some_and(|topics| {
        topics.iter().any(|topic| {
            !TOPICS.contains(&topic.as_str())
                && !matches!(
                    topic.as_str(),
                    "listing" | "rental_editor" | "board_editor" | "device_document"
                )
        })
    }) {
        return Err(crate::api::error::ApiError::bad_request("未知订阅资源"));
    }
    let listing = if !security_only && !public_site {
        crate::api::listing::Filters::from_stream(&query)?
    } else {
        None
    };
    let editor = if !security_only && !public_site {
        crate::api::listing::EditorFilters::from_stream(&query)?
    } else {
        None
    };
    // Editor details are computed for this subscription only, never stored in
    // the shared projection/replay buffer or accepted by member/public streams.
    let board_editor = if !public_site && account.is_none() {
        query.get("board_editor_id").cloned()
    } else {
        None
    };
    if board_editor
        .as_ref()
        .is_some_and(|id| id.is_empty() || id.len() > 256)
    {
        return Err(crate::api::error::ApiError::bad_request("设备标识无效"));
    }
    let document_id = if account.is_none() {
        query.get("device_document_id").cloned()
    } else {
        None
    };
    if document_id
        .as_ref()
        .is_some_and(|id| id.is_empty() || id.len() > 256)
    {
        return Err(crate::api::error::ApiError::bad_request("设备标识无效"));
    }
    let current_session = if !local && let Some(token) = credential.as_ref() {
        state
            .database
            .authenticate_credential(token)
            .await?
            .and_then(|value| value.session_id)
    } else {
        None
    };
    let guard = state.monitor.stream();
    let initial = Subscription {
        events,
        changed,
        cursor,
        queue: VecDeque::new(),
        database,
        credential,
        check_at: tokio::time::Instant::now(),
        security_revision: state
            .security_revision
            .load(std::sync::atomic::Ordering::Relaxed),
        finished: false,
        account,
        security_only,
        public_site,
        current_session,
        state,
        audit_filters,
        lease_filters,
        listing,
        editor,
        board_editor,
        document_id,
        access: None,
        requested_topics,
        local,
        _guard: guard,
    };
    let stream = stream::unfold(initial, |mut subscription| async move {
        if subscription.finished {
            return None;
        }
        loop {
            if tokio::time::Instant::now() >= subscription.check_at
                || subscription.security_revision
                    != subscription
                        .state
                        .security_revision
                        .load(std::sync::atomic::Ordering::Relaxed)
                || (subscription.account.is_none()
                    && subscription.queue.front().is_some_and(|update| {
                        update.data.contains_key("account_settings")
                            || update.data.contains_key("security_revision")
                            || subscription
                                .board_editor
                                .as_deref()
                                .is_some_and(|id| update.refreshes_editor(id))
                    }))
            {
                if let Some(db) = &subscription.database {
                    let user = if let Some(token) = &subscription.credential {
                        match db.authenticate_token(token).await {
                            Ok(user) => user,
                            Err(error) => {
                                log::warn!(
                                    "closing event stream: credential store unavailable: {error:#}"
                                );
                                return None;
                            }
                        }
                    } else {
                        None
                    };
                    let mut valid = user
                        .as_ref()
                        .is_some_and(|user| subscription.account.is_none_or(|id| user.id == id));
                    if valid && subscription.account.is_none() {
                        match crate::security::permissions::access(
                            db,
                            user.as_ref().expect("validated user"),
                        )
                        .await
                        {
                            Ok(access) => {
                                valid = access.allows("console.access");
                                subscription.access = Some(access);
                            }
                            Err(_) => return None,
                        }
                    }
                    if valid
                        && subscription.account.is_none()
                        && subscription
                            .state
                            .config
                            .read()
                            .await
                            .security
                            .require_admin_mfa
                    {
                        let enrolled = sqlx::query_scalar::<_, bool>(
                            "SELECT EXISTS(SELECT 1 FROM mfa_credentials WHERE user_id=$1)",
                        )
                        .bind(user.as_ref().expect("validated subscription user").id)
                        .fetch_one(db.pool())
                        .await;
                        valid = match enrolled {
                            Ok(enrolled) => enrolled,
                            Err(error) => {
                                log::warn!(
                                    "closing event stream: MFA store unavailable: {error:#}"
                                );
                                return None;
                            }
                        };
                    }
                    if !valid {
                        subscription.finished = true;
                        return Some((
                            Ok(Event::default()
                                .event("auth-expired")
                                .data("reauthenticate")),
                            subscription,
                        ));
                    }
                }
                subscription.security_revision = subscription
                    .state
                    .security_revision
                    .load(std::sync::atomic::Ordering::Relaxed);
                subscription.check_at =
                    tokio::time::Instant::now() + std::time::Duration::from_secs(15);
            }
            if let Some(mut update) = subscription.queue.pop_front() {
                let permitted =
                    |code: &str| subscription.access.as_ref().is_none_or(|a| a.allows(code));
                if !subscription.public_site && subscription.account.is_none() {
                    if let Some(id) = &subscription.board_editor
                        && permitted("devices.manage")
                        && update.refreshes_editor(id)
                    {
                        let value = match crate::api::router::get_board(
                            axum::extract::Path(id.clone()),
                            State(subscription.state.clone()),
                        )
                        .await
                        {
                            Ok(board) => {
                                match crate::device_security::projection(&subscription.state, id)
                                    .await
                                {
                                    Ok(connection) => {
                                        serde_json::json!({"id":id,"board":board.0,"device_connection":connection})
                                    }
                                    Err(error) => {
                                        log::warn!(
                                            "device connection projection failed: {error:#}"
                                        );
                                        serde_json::json!({"error":"设备认证配置暂时不可用"})
                                    }
                                }
                            }
                            Err(error) if error.status == axum::http::StatusCode::NOT_FOUND => {
                                serde_json::json!({"id":id,"board":null})
                            }
                            Err(error) => serde_json::json!({"error":error.message}),
                        };
                        update.data.insert("board_editor".into(), value);
                    }
                    if let Some(filters) = &subscription.listing
                        && permitted(match filters.view.as_str() {
                            "users" => "users.read",
                            "rentals" => "rentals.read",
                            _ => "requests.read",
                        })
                        && (update.kind == "snapshot" || filters.affected(&update.data))
                    {
                        let value = crate::api::listing::page(&subscription.state, filters)
                            .await
                            .unwrap_or_else(|error| serde_json::json!({"error":error.message}));
                        update.data.insert("listing".into(), value);
                    }
                    if let Some(filters) = &subscription.editor
                        && permitted("rentals.manage")
                        && (update.kind == "snapshot"
                            || ["users", "rentals"]
                                .iter()
                                .any(|key| update.data.contains_key(*key)))
                    {
                        let value = crate::api::listing::editor(&subscription.state, filters)
                            .await
                            .unwrap_or_else(|error| serde_json::json!({"error":error.message}));
                        update.data.insert("rental_editor".into(), value);
                    }
                }
                if let Some(id) = &subscription.document_id
                    && (subscription.public_site
                        || (subscription.account.is_none() && permitted("devices.read")))
                    && (update.kind == "snapshot"
                        || update.data.contains_key("device_documents")
                        || update.data.contains_key("device_catalog"))
                {
                    let value =
                        match crate::api::documents::projection(&subscription.state, id).await {
                            Ok(view) => serde_json::to_value(view).expect("document projection"),
                            Err(error) if error.status == axum::http::StatusCode::NOT_FOUND => {
                                serde_json::json!({"id":id,"revision":0,"document":null})
                            }
                            Err(error) => serde_json::json!({"error":error.message}),
                        };
                    update.data.insert("device_document".into(), value);
                }
                if subscription.public_site {
                    update.data.retain(|key, _| {
                        matches!(
                            key.as_str(),
                            "site" | "device_catalog" | "device_documents" | "device_document"
                        )
                    });
                } else if let Some(user) = subscription.account {
                    let relevant = update.kind == "snapshot"
                        || [
                            "users",
                            "rentals",
                            "rental_requests",
                            "boards",
                            "sessions",
                            "runtimes",
                            "security_revision",
                        ]
                        .iter()
                        .any(|key| update.data.contains_key(*key));
                    update.data.clear();
                    if relevant {
                        if let Some(filters) = &subscription.editor {
                            match crate::api::account::availability(&subscription.state, filters)
                                .await
                            {
                                Ok(value) => {
                                    update
                                        .data
                                        .insert("availability".into(), value["items"].clone());
                                    update.data.insert(
                                        "availability_query".into(),
                                        value["query"].clone(),
                                    );
                                }
                                Err(error) => {
                                    update.data.insert(
                                        "availability".into(),
                                        serde_json::json!({"error":error.message}),
                                    );
                                }
                            }
                        }
                        if let Some(filters) = &subscription.listing {
                            let page = crate::api::listing::scoped_page(
                                &subscription.state,
                                filters,
                                Some(user),
                            )
                            .await
                            .unwrap_or_else(|error| serde_json::json!({"error":error.message}));
                            update.data.insert("listing".into(), page);
                        }
                        let projection = if subscription.security_only {
                            crate::security::projection(
                                &subscription.state,
                                user,
                                subscription.current_session,
                            )
                            .await
                        } else {
                            crate::api::account::projection(&subscription.state, user).await
                        };
                        match projection {
                            Ok(Value::Object(data)) => update.data.extend(data),
                            Ok(_) => unreachable!("object projection"),
                            Err(error) => {
                                update.data.insert(
                                    "profile".into(),
                                    serde_json::json!({"error":error.message}),
                                );
                            }
                        }
                    }
                } else if update.data.contains_key("audit")
                    && permitted("audits.read")
                    && let Some(filters) = &subscription.audit_filters
                {
                    let data = crate::audit::page(&subscription.state, filters)
                        .await
                        .unwrap_or_else(|error| serde_json::json!({"error":error.message}));
                    update.data.insert("audit".into(), data);
                }
                if !subscription.public_site
                    && subscription.account.is_none()
                    && permitted("sessions.read")
                    && update.data.contains_key("session_history")
                    && let Some(filters) = &subscription.lease_filters
                {
                    let data = subscription
                        .state
                        .database
                        .lease_page(filters)
                        .await
                        .and_then(|page| Ok(serde_json::to_value(page)?))
                        .unwrap_or_else(|error| {
                            log::warn!("lease history query failed: {error:#}");
                            serde_json::json!({"error":"会话历史数据库暂时不可用"})
                        });
                    update.data.insert("session_history".into(), data);
                }
                if !subscription.public_site && subscription.account.is_none() {
                    update.data.retain(|topic, _| match topic.as_str() {
                        "listing" => subscription.listing.as_ref().is_some_and(|f| {
                            permitted(match f.view.as_str() {
                                "users" => "users.read",
                                "rentals" => "rentals.read",
                                _ => "requests.read",
                            })
                        }),
                        "rental_editor" => permitted("rentals.manage"),
                        _ => crate::security::permissions::topic_required(topic)
                            .is_some_and(permitted),
                    });
                }
                if let Some(topics) = &subscription.requested_topics {
                    update.data.retain(|topic, _| topics.contains(topic));
                }
                if subscription.local {
                    update.data.retain(|topic, _| local_topic_enabled(topic));
                }
                let id = format!("{}:{}", update.epoch, update.revision);
                subscription.cursor = Some(id.clone());
                let event = Event::default()
                    .id(id)
                    .event(update.kind)
                    .json_data(update)
                    .expect("serializable projection");
                return Some((Ok(event), subscription));
            }
            subscription.queue = subscription.events.after(subscription.cursor.as_deref());
            if !subscription.queue.is_empty() {
                continue;
            }
            tokio::select! {result=subscription.changed.changed()=>{if result.is_err(){return None;}},_=tokio::time::sleep_until(subscription.check_at)=>{}}
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

struct Subscription {
    local: bool,
    events: AdminEvents,
    changed: watch::Receiver<u64>,
    cursor: Option<String>,
    queue: VecDeque<Update>,
    database: Option<crate::persistence::postgres::Database>,
    credential: Option<String>,
    check_at: tokio::time::Instant,
    security_revision: u64,
    finished: bool,
    account: Option<uuid::Uuid>,
    security_only: bool,
    public_site: bool,
    current_session: Option<uuid::Uuid>,
    state: AppState,
    audit_filters: Option<crate::audit::Filters>,
    lease_filters: Option<crate::persistence::leases::LeaseFilters>,
    listing: Option<crate::api::listing::Filters>,
    editor: Option<crate::api::listing::EditorFilters>,
    board_editor: Option<String>,
    document_id: Option<String>,
    access: Option<crate::security::permissions::Access>,
    requested_topics: Option<BTreeSet<String>>,
    _guard: crate::dashboard::StreamGuard,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn board_editor_refreshes_once_for_affected_ids_including_replay() {
        let hub = AdminEvents::default();
        let first = hub.after(None).pop_front().unwrap();
        assert!(first.refreshes_editor("other"));
        let cursor = format!("{}:{}", first.epoch, first.revision);
        hub.boards_changed(&["old", "new"]);
        hub.boards_changed(&["second"]);
        hub.publish(BTreeMap::from([("boards".into(), serde_json::json!([]))]));
        hub.publish(BTreeMap::from([(
            "board_revision".into(),
            serde_json::json!(2),
        )]));
        let replay = hub.after(Some(&cursor));
        for id in ["old", "new", "second"] {
            assert_eq!(replay.iter().filter(|u| u.refreshes_editor(id)).count(), 1);
        }
        assert!(!replay.iter().any(|u| u.refreshes_editor("other")));
        assert!(
            serde_json::to_value(&replay[1])
                .unwrap()
                .get("board_ids")
                .is_none()
        );
        hub.publish(BTreeMap::from([("serial".into(), serde_json::json!([]))]));
        assert!(
            hub.after(Some(&cursor))
                .back()
                .unwrap()
                .refreshes_editor("other")
        );
    }

    #[test]
    fn replay_gap_restart_and_snapshot_cursor_are_consistent() {
        let hub = AdminEvents::default();
        hub.publish(BTreeMap::from([("boards".into(), serde_json::json!([]))]));
        let first = hub.after(None).pop_front().unwrap();
        let cursor = format!("{}:{}", first.epoch, first.revision);
        assert!(hub.after(Some(&cursor)).is_empty());
        hub.publish(BTreeMap::from([(
            "boards".into(),
            serde_json::json!([{"id":"one"}]),
        )]));
        let replay = hub.after(Some(&cursor));
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].kind, "update");
        assert_eq!(replay[0].data["boards"][0]["id"], "one");
        for n in 0..=HISTORY_LIMIT {
            hub.publish(BTreeMap::from([("boards".into(), serde_json::json!([n]))]));
        }
        assert_eq!(hub.after(Some(&cursor))[0].kind, "snapshot");
        assert_eq!(hub.after(Some("other:1"))[0].kind, "snapshot");
        assert_eq!(hub.after(Some("malformed"))[0].kind, "snapshot");
    }
}
