//! Revisioned management projection. Business owners invalidate affected topics;
//! one projector serializes reads and publication. Subscribers never read owners.
use crate::{AppState, api::error::ApiError};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
};
use futures_util::{Stream, StreamExt, stream};
use serde::Serialize;
use serde_json::{
    Value,
    value::{RawValue, to_raw_value},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    convert::Infallible,
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, watch};

const LIVE_TOPICS: &[&str] = &[
    "dashboard",
    "runtimes",
    "sessions",
    "power_actions",
    "jobs",
    "loaders",
    "ota",
    "serial",
    "serial_manager",
    "tftp_status",
    "virtual",
];
const REST_TOPICS: &[&str] = &[
    "site",
    "device_catalog",
    "device_documents",
    "legal_history",
    "mail_deliveries",
    "boards",
    "session_history",
    "dtbs",
    "network",
    "server",
    "tftp",
    "overview",
    "users",
    "roles",
    "permissions",
    "deployment",
    "account_settings",
    "rentals",
    "rental_requests",
    "audit",
];
const HISTORY_LIMIT: usize = 256;

// Encode each topic once. The latest projection, replay buffer and subscribers
// share the same JSON bytes, while each subscriber filters its own map.
type Payload = BTreeMap<String, Arc<RawValue>>;

fn local_topic_enabled(topic: &str) -> bool {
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
            | "listing"
            | "rental_editor"
    )
}

#[derive(Clone, Debug, Serialize)]
pub struct Update {
    pub epoch: String,
    pub revision: u64,
    pub kind: &'static str,
    pub data: Payload,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    invalidated: BTreeSet<&'static str>,
    #[serde(skip)]
    board_ids: BTreeSet<String>,
}

impl Update {
    fn refreshes_editor(&self, id: &str) -> bool {
        self.invalidated.contains("boards")
            && (self.board_ids.is_empty() || self.board_ids.contains(id))
    }
}

#[derive(Debug)]
struct Projection {
    epoch: String,
    revision: u64,
    data: Payload,
    history: VecDeque<Update>,
    pending_board_ids: BTreeSet<String>,
}
#[derive(Clone, Debug)]
pub struct AdminEvents {
    projection: Arc<Mutex<Projection>>,
    dirty: Arc<Mutex<BTreeSet<&'static str>>>,
    wake: Arc<Notify>,
    changed: watch::Sender<u64>,
}
impl Default for AdminEvents {
    fn default() -> Self {
        Self {
            projection: Arc::new(Mutex::new(Projection {
                epoch: uuid::Uuid::new_v4().to_string(),
                revision: 0,
                data: BTreeMap::new(),
                history: VecDeque::new(),
                pending_board_ids: BTreeSet::new(),
            })),
            dirty: Arc::new(Mutex::new(BTreeSet::new())),
            wake: Arc::new(Notify::new()),
            changed: watch::channel(0).0,
        }
    }
}
impl AdminEvents {
    pub(crate) fn boards_changed(&self, ids: &[&str]) {
        self.projection
            .lock()
            .unwrap()
            .pending_board_ids
            .extend(ids.iter().map(|id| id.to_string()));
        self.invalidate(&["boards"]);
    }

    // Lease renewal only changes timestamps, not the board state or session count.
    pub(crate) fn session_heartbeat(&self) {
        self.dirty.lock().unwrap().insert("sessions");
        self.wake.notify_one();
    }

    pub fn invalidate(&self, topics: &[&'static str]) {
        if topics.is_empty() {
            return;
        }
        let mut dirty = self.dirty.lock().unwrap();
        for topic in topics {
            dirty.insert(topic);
            match *topic {
                "users" => {
                    dirty.insert("roles");
                }
                "boards" => {
                    dirty.extend([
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
            if !matches!(
                *topic,
                "dashboard" | "audit" | "jobs" | "virtual" | "serial_manager" | "tftp_status"
            ) {
                dirty.insert("dashboard");
            }
            if *topic == "ota" {
                dirty.insert("audit");
            }
        }
        drop(dirty);
        self.wake.notify_one();
    }
    fn publish(&self, values: BTreeMap<String, Value>, invalidated: BTreeSet<&'static str>) {
        let mut changes: Payload = values
            .into_iter()
            .map(|(key, value)| {
                let json = to_raw_value(&value).expect("serializable projection");
                (key, Arc::from(json))
            })
            .collect();
        let mut p = self.projection.lock().unwrap();
        changes.retain(|key, value| p.data.get(key).is_none_or(|old| old.get() != value.get()));
        if changes.is_empty() && invalidated.is_empty() {
            return;
        }
        p.revision += 1;
        p.data.extend(changes.clone());
        let update = Update {
            epoch: p.epoch.clone(),
            revision: p.revision,
            kind: "update",
            board_ids: if invalidated.contains("boards") {
                std::mem::take(&mut p.pending_board_ids)
            } else {
                BTreeSet::new()
            },
            invalidated,
            data: changes,
        };
        p.history.push_back(update);
        while p.history.len() > HISTORY_LIMIT {
            p.history.pop_front();
        }
        self.changed.send_replace(p.revision);
    }
    #[cfg(test)]
    fn after(&self, cursor: Option<&str>) -> VecDeque<Update> {
        self.after_filtered(cursor, |_| true)
    }
    fn after_filtered(
        &self,
        cursor: Option<&str>,
        copy_value: impl Fn(&str) -> bool,
    ) -> VecDeque<Update> {
        let copy_data = |data: &Payload| {
            data.iter()
                .filter(|(key, _)| copy_value(key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        };
        let p = self.projection.lock().unwrap();
        if let Some((epoch, revision)) = cursor.and_then(|c| c.rsplit_once(':'))
            && epoch == p.epoch
            && let Ok(revision) = revision.parse::<u64>()
            && let Some(pending) = p.revision.checked_sub(revision)
            && pending <= p.history.len() as u64
        {
            return p
                .history
                .range(p.history.len() - pending as usize..)
                .map(|e| Update {
                    epoch: e.epoch.clone(),
                    revision: e.revision,
                    kind: e.kind,
                    invalidated: e.invalidated.clone(),
                    data: copy_data(&e.data),
                    board_ids: e.board_ids.clone(),
                })
                .collect();
        }
        VecDeque::from([Update {
            epoch: p.epoch.clone(),
            revision: p.revision,
            kind: "snapshot",
            invalidated: REST_TOPICS.iter().copied().collect(),
            data: copy_data(&p.data),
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
        events.dirty.lock().unwrap().extend(LIVE_TOPICS);
        events.wake.notify_one();
        tokio::spawn(async move {
            loop {
                events.wake.notified().await;
                // Merge bursts of mutations into one projection pass.
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                // REST resources never enter the value cache or replay history.
                let dirty = std::mem::take(&mut *events.dirty.lock().unwrap());
                let (topics, invalidated): (BTreeSet<_>, _) = dirty
                    .into_iter()
                    .partition(|topic| LIVE_TOPICS.contains(topic));
                if !invalidated.is_empty() {
                    events.publish(BTreeMap::new(), invalidated);
                }
                // Publish each ready resource without waiting for unrelated I/O.
                let state = &state;
                let mut reads = stream::iter(topics.into_iter().map(str::to_owned))
                    .map(|topic| async move {
                        let result = crate::api::router::admin_topic(state, &topic).await;
                        (topic, result)
                    })
                    .buffer_unordered(4);
                while let Some((topic, result)) = reads.next().await {
                    let value =
                        result.unwrap_or_else(|error| serde_json::json!({"error":error.message}));
                    events.publish(BTreeMap::from([(topic, value)]), BTreeSet::new());
                }
            }
        });
    }
}

pub async fn live(
    State(state): State<AppState>,
    access: Option<axum::Extension<crate::security::permissions::Access>>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<axum::Json<Payload>, ApiError> {
    let public = state.config.read().await.edition.is_public();
    let topics = query
        .get("topics")
        .map(String::as_str)
        .unwrap_or("")
        .split(',')
        .collect::<BTreeSet<_>>();
    for topic in &topics {
        if !LIVE_TOPICS.contains(topic) {
            return Err(ApiError::bad_request("未知实时资源"));
        }
        if public
            && !crate::security::permissions::topic_required(topic)
                .is_some_and(|code| access.as_ref().is_some_and(|a| a.allows(code)))
        {
            return Err(ApiError::forbidden("无权读取实时资源"));
        }
    }
    let events = &state.admin_events;
    let mut changed = events.changed.subscribe();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        {
            let projection = events.projection.lock().unwrap();
            if topics.iter().all(|key| projection.data.contains_key(*key)) {
                return Ok(axum::Json(
                    topics
                        .iter()
                        .map(|key| (key.to_string(), projection.data[*key].clone()))
                        .collect(),
                ));
            }
        }
        if !matches!(
            tokio::time::timeout_at(deadline, changed.changed()).await,
            Ok(Ok(()))
        ) {
            return Err(ApiError::service_unavailable("实时资源暂不可用"));
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionQuery {
    surface: Option<String>,
    topics: Option<String>,
    include_site: Option<u8>,
    include_security: Option<u8>,
    list_view: Option<String>,
    board_editor_id: Option<String>,
}

#[derive(Clone, Copy)]
enum Scope {
    Site,
    Admin,
    Account(uuid::Uuid),
    Security(uuid::Uuid),
}

pub async fn subscribe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SubscriptionQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    subscribe_scoped(state, headers, query, Scope::Admin).await
}

pub async fn subscribe_site(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SubscriptionQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    subscribe_scoped(state, headers, query, Scope::Site).await
}

pub async fn subscribe_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SubscriptionQuery>,
    axum::Extension(crate::api::auth::CurrentUser(user)): axum::Extension<
        crate::api::auth::CurrentUser,
    >,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    subscribe_scoped(state, headers, query, Scope::Account(user.id)).await
}

pub async fn subscribe_security(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SubscriptionQuery>,
    axum::Extension(crate::api::auth::CurrentUser(user)): axum::Extension<
        crate::api::auth::CurrentUser,
    >,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    subscribe_scoped(state, headers, query, Scope::Security(user.id)).await
}

async fn subscribe_scoped(
    state: AppState,
    headers: HeaderMap,
    query: SubscriptionQuery,
    scope: Scope,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let events = state.admin_events.clone();
    let changed = events.changed.subscribe();
    let admin = matches!(scope, Scope::Admin);
    let cursor = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let cookie_config = state.config.read().await.clone();
    let local = !cookie_config.edition.is_public();
    let requested_topics = if admin {
        query
            .topics
            .map(|value| value.split(',').map(str::to_owned).collect::<BTreeSet<_>>())
    } else {
        None
    };
    let include_site = matches!(scope, Scope::Site) || (!admin && query.include_site == Some(1));
    let include_security = matches!(scope, Scope::Security(_))
        || (!matches!(scope, Scope::Site) && query.include_security == Some(1));
    let listing = if matches!(scope, Scope::Admin | Scope::Account(_)) {
        query.list_view
    } else {
        None
    };
    if local
        && (listing.is_some()
            || include_security
            || requested_topics
                .as_ref()
                .is_some_and(|topics| topics.iter().any(|topic| !local_topic_enabled(topic))))
    {
        return Err(ApiError::not_found(
            "this feature is unavailable in local edition",
        ));
    }
    if requested_topics.as_ref().is_some_and(|topics| {
        topics.iter().any(|topic| {
            topic != "listing" && crate::security::permissions::topic_required(topic).is_none()
        })
    }) {
        return Err(ApiError::bad_request("未知订阅资源"));
    }
    if let Some(view) = listing.as_deref()
        && !(matches!(view, "rentals" | "rental_requests") || (admin && view == "users"))
    {
        return Err(ApiError::bad_request("未知列表"));
    }
    let board_editor = if admin { query.board_editor_id } else { None };
    if board_editor
        .as_ref()
        .is_some_and(|id| id.is_empty() || id.len() > 256)
    {
        return Err(ApiError::bad_request("设备标识无效"));
    }
    let credential = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned)
        .or_else(|| {
            let surface = if admin || query.surface.as_deref() == Some("admin") {
                crate::security::web::Surface::Admin
            } else {
                crate::security::web::Surface::Website
            };
            let name = surface.cookie_name(false, crate::security::web::secure(&cookie_config));
            crate::security::web::cookie(&headers, &name).map(str::to_owned)
        });
    let guard = state.monitor.stream();
    let initial = Subscription {
        scope,
        events,
        changed,
        cursor,
        queue: VecDeque::new(),
        credential,
        check_at: tokio::time::Instant::now(),
        security_revision: state
            .security_revision
            .load(std::sync::atomic::Ordering::Relaxed),
        finished: false,
        include_site,
        include_security,
        state,
        listing,
        board_editor,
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
            if subscription.queue.is_empty() {
                subscription.queue = subscription
                    .events
                    .after_filtered(subscription.cursor.as_deref(), |key| {
                        matches!(subscription.scope, Scope::Admin) && subscription.requested(key)
                    });
            }
            let security_revision = subscription
                .state
                .security_revision
                .load(std::sync::atomic::Ordering::Relaxed);
            if tokio::time::Instant::now() >= subscription.check_at
                || subscription.security_revision != security_revision
                || subscription.needs_access_check()
            {
                match subscription.authorized().await {
                    Ok(true) => {}
                    Ok(false) => {
                        subscription.finished = true;
                        return Some((
                            Ok(Event::default()
                                .event("auth-expired")
                                .data("reauthenticate")),
                            subscription,
                        ));
                    }
                    // A storage outage must not log out a valid browser session.
                    Err(_) => return None,
                }
                subscription.security_revision = security_revision;
                subscription.check_at =
                    tokio::time::Instant::now() + std::time::Duration::from_secs(15);
            }
            if let Some(mut update) = subscription.queue.pop_front() {
                subscription.select_changes(&mut update);
                return Some(subscription.send(update));
            }
            tokio::select! {
                result = subscription.changed.changed() => { result.ok()?; },
                _ = tokio::time::sleep_until(subscription.check_at) => {}
            }
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

struct Subscription {
    scope: Scope,
    local: bool,
    events: AdminEvents,
    changed: watch::Receiver<u64>,
    cursor: Option<String>,
    queue: VecDeque<Update>,
    credential: Option<String>,
    check_at: tokio::time::Instant,
    security_revision: u64,
    finished: bool,
    include_site: bool,
    include_security: bool,
    state: AppState,
    listing: Option<String>,
    board_editor: Option<String>,
    access: Option<crate::security::permissions::Access>,
    requested_topics: Option<BTreeSet<String>>,
    _guard: crate::dashboard::StreamGuard,
}

impl Subscription {
    fn needs_access_check(&self) -> bool {
        matches!(self.scope, Scope::Admin)
            && self.queue.front().is_some_and(|update| {
                update.invalidated.contains("account_settings")
                    || update.invalidated.contains("security_revision")
                    || self
                        .board_editor
                        .as_deref()
                        .is_some_and(|id| update.refreshes_editor(id))
            })
    }

    async fn authorized(&mut self) -> Result<bool, ApiError> {
        if self.local || matches!(self.scope, Scope::Site) {
            return Ok(true);
        }
        let db = &self.state.database;
        let Some(token) = self.credential.as_deref() else {
            return Ok(false);
        };
        let Some(identity) = db.authenticate_credential(token).await? else {
            return Ok(false);
        };
        if let Scope::Account(id) | Scope::Security(id) = self.scope {
            return Ok(identity.user.id == id);
        }
        let access = crate::security::permissions::access(db, &identity.user).await?;
        if !access.allows("console.access") {
            return Ok(false);
        }
        self.access = Some(access);
        if !self.state.config.read().await.security.require_admin_mfa {
            return Ok(true);
        }
        Ok(
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM mfa_credentials WHERE user_id=$1)")
                .bind(identity.user.id)
                .fetch_one(db.pool())
                .await?,
        )
    }

    fn send(mut self, update: Update) -> (Result<Event, Infallible>, Self) {
        let id = format!("{}:{}", update.epoch, update.revision);
        self.cursor = Some(id.clone());
        let event = Event::default()
            .id(id)
            .event(update.kind)
            .json_data(update)
            .expect("serializable projection");
        (Ok(event), self)
    }

    fn requested(&self, key: &str) -> bool {
        self.requested_topics
            .as_ref()
            .is_none_or(|topics| topics.contains(key))
    }

    fn select_changes(&self, update: &mut Update) {
        let admin = matches!(self.scope, Scope::Admin);
        let permitted = |code: &str| self.access.as_ref().is_none_or(|a| a.allows(code));
        let allowed = |key: &str| {
            admin
                && self.requested(key)
                && (!self.local || local_topic_enabled(key))
                && crate::security::permissions::topic_required(key).is_some_and(permitted)
        };
        update.data.retain(|key, _| allowed(key));
        let changed = |key: &str| update.invalidated.contains(key);
        let mut invalidated = BTreeSet::new();
        for &key in &update.invalidated {
            if allowed(key)
                || (self.include_site
                    && matches!(key, "site" | "device_catalog" | "device_documents"))
            {
                invalidated.insert(key);
            }
        }
        if self.include_security && (changed("security_revision") || changed("users")) {
            invalidated.insert("security");
        }
        if matches!(self.scope, Scope::Account(_)) {
            if changed("rentals") || changed("boards") {
                invalidated.insert("availability");
            }
            if [
                "users",
                "rentals",
                "rental_requests",
                "boards",
                "security_revision",
            ]
            .iter()
            .any(|key| changed(key))
            {
                invalidated.insert("profile");
            }
        }
        if let Some(view) = self.listing.as_deref()
            && (!admin
                || (self.requested("listing")
                    && crate::security::permissions::topic_required(view).is_some_and(permitted)))
            && (changed(view) || changed("users"))
        {
            invalidated.insert("listing");
        }
        if allowed("rental_editor") && (changed("users") || changed("rentals")) {
            invalidated.insert("rental_editor");
        }
        if allowed("board_editor")
            && self
                .board_editor
                .as_deref()
                .is_some_and(|id| update.refreshes_editor(id))
        {
            invalidated.insert("board_editor");
        }
        update.invalidated = invalidated;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_status_changes_do_not_recalculate_dashboard_counts() {
        let hub = AdminEvents::default();
        hub.invalidate(&["virtual", "serial_manager", "tftp_status"]);
        let dirty = hub.dirty.lock().unwrap();
        assert!(dirty.contains("tftp_status") && dirty.contains("overview"));
        assert!(!dirty.contains("dashboard"));
    }

    #[test]
    fn heartbeats_only_refresh_the_session_list() {
        let hub = AdminEvents::default();
        hub.session_heartbeat();
        assert_eq!(*hub.dirty.lock().unwrap(), BTreeSet::from(["sessions"]));
        hub.invalidate(&["runtimes"]);
        hub.session_heartbeat();
        assert!(hub.dirty.lock().unwrap().contains("dashboard"));
    }

    #[test]
    fn board_editor_refreshes_once_for_affected_ids_including_replay() {
        let hub = AdminEvents::default();
        let first = hub.after(None).pop_front().unwrap();
        assert!(first.refreshes_editor("other"));
        let cursor = format!("{}:{}", first.epoch, first.revision);
        assert!(hub.after(Some(&cursor)).is_empty());
        hub.boards_changed(&["old", "new"]);
        hub.boards_changed(&["second"]);
        hub.publish(BTreeMap::new(), BTreeSet::from(["boards"]));
        let replay = hub.after(Some(&cursor));
        for id in ["old", "new", "second"] {
            assert_eq!(replay.iter().filter(|u| u.refreshes_editor(id)).count(), 1);
        }
        assert!(!replay.iter().any(|u| u.refreshes_editor("other")));
        assert!(
            serde_json::to_value(&replay[0])
                .unwrap()
                .get("board_ids")
                .is_none()
        );
        hub.publish(BTreeMap::new(), BTreeSet::from(["boards"]));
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
        hub.publish(
            BTreeMap::from([("sessions".into(), serde_json::json!([]))]),
            BTreeSet::new(),
        );
        let first = hub.after(None).pop_front().unwrap();
        let cursor = format!("{}:{}", first.epoch, first.revision);
        assert!(hub.after(Some(&cursor)).is_empty());
        hub.publish(
            BTreeMap::from([("sessions".into(), serde_json::json!([{"id":"one"}]))]),
            BTreeSet::new(),
        );
        let replay = hub.after(Some(&cursor));
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].kind, "update");
        let snapshot = hub.after(None);
        assert!(Arc::ptr_eq(
            &snapshot[0].data["sessions"],
            &replay[0].data["sessions"]
        ));
        let wire = serde_json::to_value(&replay[0]).unwrap();
        assert_eq!(wire["data"]["sessions"][0]["id"], "one");
        hub.publish(
            BTreeMap::from([("sessions".into(), wire["data"]["sessions"].clone())]),
            BTreeSet::new(),
        );
        assert_eq!(hub.after(Some(&cursor)).len(), 1);
        assert!(hub.after_filtered(None, |_| false)[0].data.is_empty());
        for n in 0..=HISTORY_LIMIT {
            hub.publish(
                BTreeMap::from([("sessions".into(), serde_json::json!([n]))]),
                BTreeSet::new(),
            );
        }
        assert_eq!(hub.after(Some(&cursor))[0].kind, "snapshot");
        assert_eq!(hub.after(Some("other:1"))[0].kind, "snapshot");
        assert_eq!(hub.after(Some("malformed"))[0].kind, "snapshot");
    }
}
