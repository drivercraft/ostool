use crate::persistence::sql;
use crate::{AppState, api::error::ApiError};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::sse::{Event, Sse},
};
use futures_util::Stream;
pub use ostool_service::admin_events::AdminEvents;
use ostool_service::admin_events::{Payload, SubscriptionPolicy, Update};
use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
};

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

pub async fn live(
    State(state): State<AppState>,
    access: Option<axum::Extension<crate::security::permissions::Access>>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<axum::Json<Payload>, ApiError> {
    let public = state.config.read().await.edition.is_public();
    state
        .admin_events
        .snapshot(&query, |topic| {
            !public
                || crate::security::permissions::topic_required(topic)
                    .is_some_and(|code| access.as_ref().is_some_and(|a| a.allows(code)))
        })
        .await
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
    let admin = matches!(scope, Scope::Admin);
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
        credential,
        check_at: tokio::time::Instant::now(),
        security_revision: state
            .security_revision
            .load(std::sync::atomic::Ordering::Relaxed),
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
    Ok(events.subscribe(headers, initial))
}

struct Subscription {
    scope: Scope,
    local: bool,
    credential: Option<String>,
    check_at: tokio::time::Instant,
    security_revision: u64,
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
    fn needs_access_check(&self, next: Option<&Update>) -> bool {
        matches!(self.scope, Scope::Admin)
            && next.is_some_and(|update| {
                update.invalidated.contains("account_settings")
                    || update.invalidated.contains("security_revision")
                    || self
                        .board_editor
                        .as_deref()
                        .is_some_and(|id| update.refreshes_editor(id))
            })
    }

    async fn check_access(&mut self) -> Result<bool, ApiError> {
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
        Ok(db
            .query(sql::accounts::HAS_MFA)
            .bind(identity.user.id)
            .scalar_one()
            .await?)
    }
}

#[async_trait::async_trait]
impl SubscriptionPolicy for Subscription {
    fn check_at(&self) -> Option<tokio::time::Instant> {
        (!self.local && !matches!(self.scope, Scope::Site)).then_some(self.check_at)
    }
    async fn authorized(&mut self, next: Option<&Update>) -> Result<bool, ApiError> {
        let revision = self
            .state
            .security_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        if tokio::time::Instant::now() >= self.check_at
            || self.security_revision != revision
            || self.needs_access_check(next)
        {
            if !self.check_access().await? {
                return Ok(false);
            }
            self.security_revision = revision;
            self.check_at = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        }
        Ok(true)
    }

    fn requested(&self, key: &str) -> bool {
        matches!(self.scope, Scope::Admin)
            && self
                .requested_topics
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
