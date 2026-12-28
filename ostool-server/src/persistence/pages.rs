//! Matching count and page queries share a single snapshot and the same bound filters.
use super::{Database, sql};
use crate::api::{error::ApiError, listing::EditorFilters};
use crate::{
    api::listing::Filters,
    audit::{Event, Filters as AuditFilters},
};
use chrono::{DateTime, Utc};
use ostool_service::persistence::query::Transaction;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, QueryBuilder};
use std::net::IpAddr;
use uuid::Uuid;

#[derive(schemars::JsonSchema, Serialize, FromRow)]
#[schemars(rename = "ManagedUser")]
struct UserRow {
    id: Uuid,
    username: String,
    email: String,
    display_name: Option<String>,
    role_id: String,
    disabled: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    email_verified_at: Option<DateTime<Utc>>,
    last_login_at: Option<DateTime<Utc>>,
    last_login_ip: Option<String>,
    password_changed_at: DateTime<Utc>,
    mfa_enabled: bool,
}
#[derive(schemars::JsonSchema, Serialize, FromRow)]
#[schemars(rename = "Rental")]
struct RentalRow {
    id: Uuid,
    source: String,
    released_at: Option<DateTime<Utc>>,
    board_id: String,
    user_id: Uuid,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    notes: String,
    cancelled_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    user_username: String,
    user_email: String,
    user_display_name: Option<String>,
    status: String,
}
#[derive(schemars::JsonSchema, Serialize, FromRow)]
#[schemars(rename = "RentalRequestRow")]
struct RequestRow {
    #[sqlx(flatten)]
    #[serde(flatten)]
    request: super::rentals::RentalRequest,
    reviewed_by: Option<Uuid>,
}

#[derive(schemars::JsonSchema, Serialize)]
pub(crate) struct ListPage<'a> {
    active: bool,
    query: &'a Filters,
    items: ListItems,
    total: i64,
    page: i64,
    page_size: i64,
}

#[derive(schemars::JsonSchema, Serialize)]
#[serde(untagged)]
enum ListItems {
    Users(Vec<UserRow>),
    Rentals(Vec<RentalRow>),
    Requests(Vec<RequestRow>),
}

#[derive(schemars::JsonSchema, serde::Deserialize, Serialize)]
struct RentalEditorUser {
    id: Uuid,
    username: String,
    email: String,
    display_name: Option<String>,
    disabled: bool,
}

#[derive(schemars::JsonSchema, serde::Deserialize, Serialize)]
struct RentalDetail {
    id: Uuid,
    board_id: String,
    user_id: Uuid,
    source: String,
    starts_at: String,
    ends_at: String,
    notes: String,
    cancelled_at: Option<String>,
    created_at: String,
    released_at: Option<String>,
    status: String,
}

#[derive(schemars::JsonSchema, serde::Deserialize, Serialize)]
struct RentalBooking {
    id: Uuid,
    board_id: String,
    starts_at: String,
    ends_at: String,
    label: String,
    status: String,
}

#[derive(schemars::JsonSchema, Serialize)]
struct RentalEditorData<'a> {
    query: &'a EditorFilters,
    users: Vec<RentalEditorUser>,
    more_users: bool,
    rental: Option<RentalDetail>,
    bookings: Vec<RentalBooking>,
}

#[cfg(test)]
pub(crate) fn response_schemas(schemas: &mut schemars::SchemaGenerator) {
    schemas.subschema_for::<ListPage>();
    schemas.subschema_for::<RentalEditorData>();
}

impl Database {
    pub(crate) async fn rental_editor(&self, filters: &EditorFilters) -> Result<Value, ApiError> {
        let mut tx = self.read_snapshot().await?;
        let user_rows: Vec<sqlx::types::Json<RentalEditorUser>> = tx
            .query(sql::rentals::USER_PICKER)
            .bind(&filters.q)
            .bind(filters.user)
            .scalar_all()
            .await?;
        let rental: Option<sqlx::types::Json<RentalDetail>> = tx
            .query(sql::rentals::RENTAL_DETAIL)
            .bind(filters.id)
            .scalar_optional()
            .await?;
        let from = filters.from.unwrap_or_else(Utc::now);
        let to = filters.to.unwrap_or(from + chrono::Duration::days(32));
        let bookings: Vec<sqlx::types::Json<RentalBooking>> = tx
            .query(sql::rentals::BOOKINGS)
            .bind(&filters.board)
            .bind(from)
            .bind(to)
            .scalar_all()
            .await?;
        tx.commit().await?;
        if bookings.len() > 10000 {
            return Err(ApiError::bad_request(
                "该日历范围的租赁过多，请缩小时间范围",
            ));
        }
        Ok(json!(RentalEditorData {
            query: filters,
            more_users: user_rows.len() > 50,
            users: user_rows.into_iter().take(50).map(|row| row.0).collect(),
            rental: rental.map(|row| row.0),
            bookings: bookings.into_iter().map(|row| row.0).collect(),
        }))
    }

    pub(crate) async fn list_page<'a>(
        &self,
        filters: &'a Filters,
        owner: Option<Uuid>,
    ) -> Result<ListPage<'a>, sqlx::Error> {
        let mut tx = self.read_snapshot().await?;
        tx.statement_timeout().await?;
        let now = Utc::now();
        macro_rules! read {
            ($driver:ty, $conn:expr, $position:literal, $clock:literal) => {{
                let query = |select: &str| {
                    let mut sql = QueryBuilder::<$driver>::new(select.to_owned());
                    match filters.view.as_str() {
                        "users" => {
                            sql.push(" FROM users u WHERE true");
                            if !filters.role.is_empty() {
                                sql.push(" AND u.role_id=").push_bind(&filters.role);
                            }
                            if !filters.status.is_empty() {
                                sql.push(" AND u.disabled=")
                                    .push_bind(filters.status == "true");
                            }
                            if !filters.q.is_empty() {
                                sql.push(concat!(
                                    " AND ",
                                    $position,
                                    "(lower(concat_ws(' ',u.username,u.email,u.display_name)),lower("
                                ))
                                .push_bind(&filters.q)
                                .push("))>0");
                            }
                        }
                        _ => {
                            sql.push(if filters.view == "rentals" {
                                " FROM board_rentals r"
                            } else {
                                " FROM rental_requests r"
                            });
                            sql.push(" JOIN users u ON u.id=r.user_id WHERE true");
                            if !filters.user.is_empty() {
                                sql.push(" AND (r.user_id=")
                                    .push_bind(filters.user.parse::<Uuid>().ok())
                                    .push(concat!(
                                        " OR ",
                                        $position,
                                        "(lower(concat_ws(' ',u.username,u.email,u.display_name)),lower("
                                    ))
                                    .push_bind(&filters.user)
                                    .push("))>0)");
                            }
                            if !filters.board.is_empty() {
                                sql.push(" AND r.board_id=").push_bind(&filters.board);
                            }
                            if !filters.q.is_empty() {
                                sql.push(concat!(" AND ",$position,"(lower(concat_ws(' ',r.board_id,u.username,u.email,u.display_name,r.notes)),lower(")).push_bind(&filters.q).push("))>0");
                            }
                            if filters.view == "rentals" {
                                match filters.status.as_str() {
                                    "cancelled" => {
                                        sql.push(" AND r.cancelled_at IS NOT NULL");
                                    }
                                    "expired" => {
                                        sql.push(" AND r.cancelled_at IS NULL AND r.ends_at<=")
                                            .push_bind(now);
                                    }
                                    "scheduled" => {
                                        sql.push(" AND r.cancelled_at IS NULL AND r.starts_at>")
                                            .push_bind(now);
                                    }
                                    "active" => {
                                        sql.push(" AND r.cancelled_at IS NULL AND r.starts_at<=")
                                            .push_bind(now)
                                            .push(" AND r.ends_at>")
                                            .push_bind(now);
                                    }
                                    _ => {}
                                }
                            } else if !filters.status.is_empty() {
                                sql.push(" AND r.status=").push_bind(&filters.status);
                            }
                        }
                    }
                    if let Some(owner) = owner {
                        sql.push(" AND r.user_id=").push_bind(owner);
                    }
                    sql
                };
                let total: i64 = query("SELECT count(*)")
                    .build_query_scalar()
                    .fetch_one(&mut **$conn)
                    .await?;
                let size = filters.page_size.unwrap_or(20);
                let page = filters
                    .page
                    .unwrap_or(1)
                    .min(((total + size - 1) / size).max(1));

                let mut stmt = match filters.view.as_str() {
                    "users" => query(
                        "SELECT u.id,u.username,u.email,u.display_name,u.role_id,u.disabled,u.created_at,u.updated_at,u.email_verified_at,u.last_login_at,u.last_login_ip,u.password_changed_at,EXISTS(SELECT 1 FROM mfa_credentials m WHERE m.user_id=u.id) AS mfa_enabled",
                    ),
                    "rentals" => query(concat!(
                        "SELECT r.*,u.username AS user_username,u.email AS user_email,u.display_name AS user_display_name,CASE WHEN r.cancelled_at IS NOT NULL THEN 'cancelled' WHEN r.ends_at<=",
                        $clock,
                        " THEN 'expired' WHEN r.starts_at>",
                        $clock,
                        " THEN 'scheduled' ELSE 'active' END AS status"
                    )),
                    _ => query("SELECT r.*,u.email AS user_email"),
                };
                stmt.push(if filters.view == "users" {
                    " ORDER BY lower(u.username),u.id"
                } else {
                    " ORDER BY r.created_at DESC,r.id DESC"
                })
                .push(" LIMIT ")
                .push_bind(size)
                .push(" OFFSET ")
                .push_bind((page - 1) * size);
                let rows = match filters.view.as_str() {
                    "users" => ListItems::Users(
                        stmt.build_query_as::<UserRow>()
                            .fetch_all(&mut **$conn)
                            .await?
                    ),
                    "rentals" => ListItems::Rentals(
                        stmt.build_query_as::<RentalRow>()
                            .fetch_all(&mut **$conn)
                            .await?
                    ),
                    _ => ListItems::Requests(
                        stmt.build_query_as::<RequestRow>()
                            .fetch_all(&mut **$conn)
                            .await?
                    ),
                };
                ListPage {active:true, query:filters, items:rows, total, page, page_size:size}
            }};
        }
        let result = match &mut tx {
            Transaction::Sqlite(c) => read!(
                sqlx::Sqlite,
                c,
                "instr",
                "strftime('%Y-%m-%dT%H:%M:%f+00:00','now')"
            ),
            Transaction::Postgres(c) => read!(sqlx::Postgres, c, "strpos", "now()"),
        };
        tx.commit().await?;
        Ok(result)
    }

    pub(crate) async fn audit_page(
        &self,
        filters: &AuditFilters,
        export_limit: Option<i64>,
    ) -> Result<(Vec<Event>, i64, i64, i64), sqlx::Error> {
        let mut tx = self.read_snapshot().await?;
        tx.statement_timeout().await?;
        macro_rules! read {
            ($driver:ty,$conn:expr,$actors:literal) => {{
                let query = |prefix: &str| {
                    let mut sql = QueryBuilder::<$driver>::new(format!(
                        "{prefix} FROM audit_events WHERE true"
                    ));
                    for (column, value) in [
                        ("action", &filters.action),
                        ("resource", &filters.resource),
                        ("result", &filters.result),
                        ("source", &filters.source),
                    ] {
                        if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
                            sql.push(format!(" AND {column}=")).push_bind(value);
                        }
                    }
                    if let Some(value) = filters.ip.as_deref().filter(|v| !v.is_empty()) {
                        sql.push(" AND ip=").push_bind(
                            value
                                .parse::<IpAddr>()
                                .map(|ip| ip.to_string())
                                .unwrap_or_default(),
                        );
                    }
                    if let Some(value) = filters.actor.as_deref().filter(|v| !v.is_empty()) {
                        sql.push(" AND lower(actor_name) LIKE lower(")
                            .push_bind(format!("%{value}%"))
                            .push(")");
                    }
                    if let Some(value) = filters.q.as_deref().filter(|v| !v.is_empty()) {
                        sql.push($actors).push_bind(format!("%{value}%")).push(")");
                    }
                    if let Some(value) = filters.from {
                        sql.push(" AND created_at>=").push_bind(value);
                    }
                    if let Some(value) = filters.to {
                        sql.push(" AND created_at<").push_bind(value);
                    }
                    sql
                };
                let total: i64 = query("SELECT count(*)")
                    .build_query_scalar()
                    .fetch_one(&mut **$conn)
                    .await?;
                let size = export_limit.unwrap_or_else(|| filters.page_size.unwrap_or(20));
                let page = if export_limit.is_some() {
                    1
                } else {
                    filters
                        .page
                        .unwrap_or(1)
                        .min(((total + size - 1) / size).max(1))
                };
                let items = if export_limit.is_some_and(|limit| total > limit) {
                    Vec::new()
                } else {
                    query("SELECT *")
                        .push(" ORDER BY created_at DESC,id DESC LIMIT ")
                        .push_bind(size)
                        .push(" OFFSET ")
                        .push_bind((page - 1) * size)
                        .build_query_as::<Event>()
                        .fetch_all(&mut **$conn)
                        .await?
                };
                (items, total, page, size)
            }};
        }
        let result = match &mut tx {
            Transaction::Sqlite(c) => read!(
                sqlx::Sqlite,
                c,
                " AND lower(concat_ws(' ',summary,actor_name,CASE WHEN actor_id IS NOT NULL THEN substr(lower(hex(actor_id)),1,8)||'-'||substr(lower(hex(actor_id)),9,4)||'-'||substr(lower(hex(actor_id)),13,4)||'-'||substr(lower(hex(actor_id)),17,4)||'-'||substr(lower(hex(actor_id)),21) END,action,resource,target_id,CASE WHEN request_id IS NOT NULL THEN substr(lower(hex(request_id)),1,8)||'-'||substr(lower(hex(request_id)),9,4)||'-'||substr(lower(hex(request_id)),13,4)||'-'||substr(lower(hex(request_id)),17,4)||'-'||substr(lower(hex(request_id)),21) END,details->>'claimed_identity')) LIKE lower("
            ),
            Transaction::Postgres(c) => read!(
                sqlx::Postgres,
                c,
                " AND lower(concat_ws(' ',summary,actor_name,actor_id::text,action,resource,target_id,request_id::text,details->>'claimed_identity')) LIKE lower("
            ),
        };
        tx.commit().await?;
        Ok(result)
    }
}
