//! Revisioned management projection. Business owners invalidate affected topics;
//! one projector serializes reads and publication. Subscribers never read owners.
use crate::{
    AppState,
    api::{error::ApiError, models::BoardRuntimeStatusResponse},
};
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
pub type Payload = BTreeMap<String, Arc<RawValue>>;

#[derive(schemars::JsonSchema, Clone, Debug, Serialize)]
#[schemars(rename = "Envelope")]
pub struct Update {
    pub epoch: String,
    pub revision: u64,
    #[schemars(extend("enum" = ["snapshot", "update"]))]
    pub kind: &'static str,
    #[schemars(with = "BTreeMap<String, serde_json::Value>")]
    pub data: Payload,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub invalidated: BTreeSet<&'static str>,
    #[serde(skip)]
    board_ids: BTreeSet<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct LoaderOtaResources {
    jobs: Vec<crate::ota::Job>,
    images: Vec<crate::ota::Image>,
}

impl Update {
    pub fn refreshes_editor(&self, id: &str) -> bool {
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
    pub fn boards_changed(&self, ids: &[&str]) {
        self.projection
            .lock()
            .unwrap()
            .pending_board_ids
            .extend(ids.iter().map(|id| id.to_string()));
        self.invalidate(&["boards"]);
    }

    // Lease renewal only changes timestamps, not the board state or session count.
    pub fn session_heartbeat(&self) {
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
                "network" => {
                    dirty.extend(["tftp_status", "overview"]);
                }
                "tftp_status" => {
                    dirty.insert("overview");
                }
                "dtbs" => {
                    dirty.extend(["boards", "overview"]);
                }
                "serial" => {
                    dirty.insert("boards");
                }
                _ => {}
            }
            if !matches!(
                *topic,
                "dashboard"
                    | "audit"
                    | "jobs"
                    | "virtual"
                    | "serial_manager"
                    | "tftp_status"
                    | "tftp"
                    | "server"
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

    fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    async fn live(&self, topics: &BTreeSet<&str>) -> Result<Payload, ApiError> {
        let mut changed = self.changes();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            {
                let projection = self.projection.lock().unwrap();
                if topics.iter().all(|key| projection.data.contains_key(*key)) {
                    return Ok(topics
                        .iter()
                        .map(|key| (key.to_string(), projection.data[*key].clone()))
                        .collect());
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

    pub(crate) fn start<T: EventSource>(&self, state: T, workers: &mut tokio::task::JoinSet<()>) {
        let events = self.clone();
        let mut jobs = state.jobs.subscribe();
        let updates = self.clone();
        workers.spawn(async move {
            while jobs.changed().await.is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                updates.invalidate(&["jobs"]);
            }
        });
        let studio = state.policy.is_local();
        events.dirty.lock().unwrap().extend(LIVE_TOPICS);
        events.wake.notify_one();
        workers.spawn(async move {
            loop {
                events.wake.notified().await;
                // Merge bursts of mutations into one projection pass.
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                // REST resources never enter the value cache or replay history.
                let dirty = std::mem::take(&mut *events.dirty.lock().unwrap());
                let (topics, invalidated): (BTreeSet<_>, _) = dirty
                    .into_iter()
                    .filter(|topic| !studio || studio_topic(topic))
                    .partition(|topic| LIVE_TOPICS.contains(topic));
                if !invalidated.is_empty() {
                    events.publish(BTreeMap::new(), invalidated);
                }
                // Publish each ready resource without waiting for unrelated I/O.
                let state = &state;
                let mut reads = stream::iter(topics.into_iter().map(str::to_owned))
                    .map(|topic| async move {
                        let result = project(state, &topic).await;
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

#[async_trait::async_trait]
pub trait EventSource: crate::api::router::BoardHost {
    async fn dashboard(&self) -> Result<Value, ApiError> {
        Err(ApiError::bad_request("dashboard unavailable"))
    }
}

fn studio_topic(topic: &str) -> bool {
    matches!(
        topic,
        "boards"
            | "sessions"
            | "runtimes"
            | "jobs"
            | "serial"
            | "serial_manager"
            | "power_actions"
            | "session_history"
            | "network"
            | "server"
            | "tftp_status"
            | "dtbs"
    )
}

async fn project<T: EventSource>(state: &T, topic: &str) -> Result<serde_json::Value, ApiError> {
    use crate::api::router::{
        get_tftp_status, list_admin_sessions, list_loader_devices, list_serial_ports,
        list_virtual_devices,
    };
    let extractor = State(state.clone());
    let value = match topic {
        "dashboard" => return state.dashboard().await,
        "sessions" => serde_json::to_value(list_admin_sessions(extractor).await?.0.sessions),
        "loaders" => serde_json::to_value(list_loader_devices(extractor).await?.0),
        "virtual" => serde_json::to_value(list_virtual_devices(extractor).await.0),
        "serial" => serde_json::to_value(list_serial_ports().await?.0),
        "tftp_status" => serde_json::to_value(get_tftp_status(extractor).await?.0.status),
        "power_actions" => serde_json::to_value(state.admin_power.snapshots()),
        "jobs" => serde_json::to_value(state.jobs.snapshots()),
        "ota" => serde_json::to_value(LoaderOtaResources {
            jobs: state
                .ota
                .jobs()
                .await
                .into_iter()
                .map(crate::ota::Job::management_view)
                .collect(),
            images: state.ota.images().await?,
        }),
        "serial_manager" => serde_json::to_value(*state.serial_manager.subscribe().borrow()),
        "runtimes" => serde_json::to_value(
            state
                .runtime_snapshots(None)
                .await?
                .into_iter()
                .map(|(id, status)| (id, BoardRuntimeStatusResponse::from(status)))
                .collect::<BTreeMap<_, _>>(),
        ),
        _ => return Err(ApiError::bad_request("unknown admin topic")),
    };
    value.map_err(|e| ApiError::internal(e.to_string()))
}

pub async fn live(
    State(state): State<AppState>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<axum::Json<Payload>, ApiError> {
    state
        .admin_events
        .snapshot(&query, |key| !state.policy.is_local() || studio_topic(key))
        .await
}

#[async_trait::async_trait]
pub trait SubscriptionPolicy: Send + 'static {
    fn requested(&self, key: &str) -> bool;
    fn select_changes(&self, update: &mut Update);
    fn check_at(&self) -> Option<tokio::time::Instant> {
        None
    }

    async fn authorized(&mut self, _next: Option<&Update>) -> Result<bool, ApiError> {
        Ok(true)
    }
}

impl AdminEvents {
    pub async fn snapshot(
        &self,
        query: &BTreeMap<String, String>,
        allowed: impl Fn(&str) -> bool,
    ) -> Result<axum::Json<Payload>, ApiError> {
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
            if !allowed(topic) {
                return Err(ApiError::forbidden("无权读取实时资源"));
            }
        }
        self.live(&topics).await.map(axum::Json)
    }

    pub fn subscribe(
        self,
        headers: HeaderMap,
        policy: impl SubscriptionPolicy,
    ) -> Sse<impl Stream<Item = Result<Event, Infallible>> + 'static> {
        let cursor = headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let changed = self.changes();
        let initial = (
            self,
            changed,
            cursor,
            VecDeque::<Update>::new(),
            Some(policy),
        );
        let stream = stream::unfold(
            initial,
            |(events, mut changed, mut cursor, mut queue, policy)| async move {
                let mut policy = policy?;
                loop {
                    if queue.is_empty() {
                        queue =
                            events.after_filtered(cursor.as_deref(), |key| policy.requested(key));
                    }
                    // On a storage outage disconnect without logging the browser out.
                    if !policy.authorized(queue.front()).await.ok()? {
                        let event = Event::default()
                            .event("auth-expired")
                            .data("reauthenticate");
                        return Some((Ok(event), (events, changed, cursor, queue, None)));
                    }
                    if let Some(mut update) = queue.pop_front() {
                        policy.select_changes(&mut update);
                        let id = format!("{}:{}", update.epoch, update.revision);
                        cursor = Some(id.clone());
                        let event = Event::default()
                            .id(id)
                            .event(update.kind)
                            .json_data(update)
                            .expect("serializable projection");
                        return Some((Ok(event), (events, changed, cursor, queue, Some(policy))));
                    }
                    if let Some(deadline) = policy.check_at() {
                        if let Ok(result) =
                            tokio::time::timeout_at(deadline, changed.changed()).await
                        {
                            result.ok()?;
                        }
                    } else {
                        changed.changed().await.ok()?;
                    }
                }
            },
        );
        Sse::new(stream).keep_alive(KeepAlive::default())
    }
}

struct LocalSubscription {
    studio: bool,
    topics: Option<BTreeSet<String>>,
    editor: Option<String>,
}

impl SubscriptionPolicy for LocalSubscription {
    fn requested(&self, key: &str) -> bool {
        self.topics
            .as_ref()
            .is_none_or(|topics| topics.contains(key))
            && (!self.studio || studio_topic(key) || key == "board_editor")
    }

    fn select_changes(&self, update: &mut Update) {
        let refresh = self.requested("board_editor")
            && self
                .editor
                .as_deref()
                .is_some_and(|id| update.refreshes_editor(id));
        update.invalidated.retain(|name| self.requested(name));
        if refresh {
            update.invalidated.insert("board_editor");
        }
    }
}

pub async fn subscribe(
    Query(query): Query<BTreeMap<String, String>>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let events = state.admin_events.clone();
    events.subscribe(
        headers,
        LocalSubscription {
            studio: state.policy.is_local(),
            topics: query
                .get("topics")
                .map(|list| list.split(',').map(str::to_owned).collect()),
            editor: query.get("board_editor_id").cloned(),
        },
    )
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
