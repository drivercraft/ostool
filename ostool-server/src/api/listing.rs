//! Bounded database-backed management views for REST queries.
use super::error::ApiError;
use crate::AppState;
use crate::persistence::sql;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use uuid::Uuid;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filters {
    pub view: String,
    pub q: String,
    pub status: String,
    pub role: String,
    pub board: String,
    pub user: String,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}
impl Filters {
    pub fn validate(&self) -> Result<(), ApiError> {
        if !matches!(self.view.as_str(), "users" | "rentals" | "rental_requests")
            || self.page.is_some_and(|p| !(1..=1_000_000).contains(&p))
            || self.page_size.is_some_and(|s| !(1..=100).contains(&s))
            || [&self.q, &self.status, &self.role, &self.board, &self.user]
                .iter()
                .any(|s| s.len() > 256)
        {
            return Err(ApiError::bad_request("列表筛选或分页参数无效"));
        }
        let statuses: &[&str] = match self.view.as_str() {
            "users" => &["", "true", "false"],
            "rentals" => &["", "active", "scheduled", "expired", "cancelled"],
            _ => &[
                "",
                "pending",
                "approved",
                "auto_approved",
                "rejected",
                "cancelled",
            ],
        };
        if !statuses.contains(&self.status.as_str()) {
            return Err(ApiError::bad_request("未知列表状态"));
        }
        Ok(())
    }
}

pub async fn page(state: &AppState, filters: &Filters) -> Result<Value, ApiError> {
    scoped_page(state, filters, None).await
}
pub async fn scoped_page(
    state: &AppState,
    filters: &Filters,
    owner: Option<Uuid>,
) -> Result<Value, ApiError> {
    if !state.config.read().await.edition.is_public() {
        return Err(ApiError::not_found(
            "this feature is unavailable in local edition",
        ));
    }
    filters.validate()?;
    if owner.is_some() && filters.view == "users" {
        return Err(ApiError::forbidden("不能查询其他用户"));
    }
    let (items, total, page, size) = state.database.list_page(filters, owner).await?;
    Ok(
        json!({"active":true,"query":filters,"items":items,"total":total,"page":page,"page_size":size}),
    )
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditorFilters {
    pub id: Option<Uuid>,
    pub user: Option<Uuid>,
    pub q: String,
    pub board: String,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
}
impl EditorFilters {
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.from.is_some() != self.to.is_some()
            || self.q.len() > 256
            || self.board.len() > 256
            || self
                .from
                .zip(self.to)
                .is_some_and(|(a, b)| a >= b || b - a > chrono::Duration::days(370))
        {
            return Err(ApiError::bad_request("日历最多查询一年的有效时间范围"));
        }
        Ok(())
    }
}
pub async fn editor(state: &AppState, filters: &EditorFilters) -> Result<Value, ApiError> {
    if !state.config.read().await.edition.is_public() {
        return Err(ApiError::not_found(
            "this feature is unavailable in local edition",
        ));
    }
    let user_rows: Vec<Value> = state
        .database
        .query(sql::rentals::USER_PICKER)
        .bind(&filters.q)
        .bind(filters.user)
        .scalar_all()
        .await?;
    let rental: Option<Value> = state
        .database
        .query(sql::rentals::RENTAL_DETAIL)
        .bind(filters.id)
        .scalar_optional()
        .await?;
    let from = filters.from.unwrap_or_else(Utc::now);
    let to = filters.to.unwrap_or(from + chrono::Duration::days(32));
    let bookings: Vec<Value> = state
        .database
        .query(sql::rentals::BOOKINGS)
        .bind(&filters.board)
        .bind(from)
        .bind(to)
        .scalar_all()
        .await?;
    if bookings.len() > 10000 {
        return Err(ApiError::bad_request(
            "该日历范围的租赁过多，请缩小时间范围",
        ));
    }
    Ok(
        json!({"query":filters,"users":user_rows.iter().take(50).collect::<Vec<_>>(),"more_users":user_rows.len()>50,"rental":rental,"bookings":bookings}),
    )
}
