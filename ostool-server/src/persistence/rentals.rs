//! Lab reservations and approvals. All checks and writes for a booking use
//! the same transaction, including the decision on a pending request.
use super::{Database, accounts::User, auto_approval, sql};
use crate::{BoardConfig, api::error::ApiError, security::permissions::Access};
use chrono::{DateTime, Utc};
use ostool_service::persistence::{
    boards::{BoardStore, BoardVersion},
    query::Query,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

// Preserve the lock identities used by existing PostgreSQL installations.
const BOARD_LOCK: i64 = 2999;
const USER_LOCK: i64 = 3000;

#[derive(schemars::JsonSchema, Debug, Deserialize)]
pub struct RentalInput {
    pub board_id: String,
    pub user_id: Uuid,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    #[serde(default)]
    pub notes: String,
}

fn db_error(error: sqlx::Error) -> ApiError {
    log::error!("rental database operation failed: {error}");
    ApiError::service_unavailable("租赁数据库暂时不可用")
}

#[derive(schemars::JsonSchema, Debug, Serialize, sqlx::FromRow)]
pub struct RentalRequest {
    pub id: Uuid,
    pub user_id: Uuid,
    pub user_email: String,
    pub board_id: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub notes: String,
    pub status: String,
    pub decision_note: String,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub rental_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(schemars::JsonSchema, Deserialize)]
#[schemars(rename = "RentalApplication")]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestInput {
    pub(crate) board_id: String,
    pub(crate) starts_at: DateTime<Utc>,
    pub(crate) ends_at: DateTime<Utc>,
    #[serde(default)]
    pub(crate) notes: String,
}

impl RequestInput {
    pub(crate) fn validate(&self, now: DateTime<Utc>) -> Result<(), ApiError> {
        if self.starts_at >= self.ends_at || self.notes.encode_utf16().count() > 2000 {
            return Err(ApiError::bad_request(
                "请选择有效的起止时间，申请说明不能超过 2000 字符",
            ));
        }
        if self.starts_at < now {
            return Err(ApiError::bad_request("开始时间已过，请重新选择未来时段"));
        }
        Ok(())
    }
}

#[derive(schemars::JsonSchema, Serialize)]
#[schemars(rename = "RentalApplicationResult")]
pub(crate) struct ApplicationResult {
    pub(crate) id: Uuid,
    pub(crate) status: &'static str,
    pub(crate) rental_id: Option<Uuid>,
    pub(crate) decision_note: String,
}

impl Database {
    pub(crate) async fn save_rental(
        &self,
        id: Option<Uuid>,
        input: RentalInput,
        approval: Option<(Uuid, Uuid, String)>,
    ) -> Result<Uuid, ApiError> {
        let mut tx = self.begin().await.map_err(db_error)?;
        if let Some((request_id, _, _)) = &approval {
            let pending: bool = tx
                .query(sql::rentals::PENDING_REVIEW)
                .bind(request_id)
                .bind(input.user_id)
                .bind(&input.board_id)
                .bind(input.starts_at)
                .bind(input.ends_at)
                .scalar_one()
                .await
                .map_err(db_error)?;
            if !pending {
                return Err(ApiError::conflict("申请已处理或已撤回，请检查最新状态"));
            }
        }
        tx.advisory_lock(&input.board_id, BOARD_LOCK)
            .await
            .map_err(db_error)?;
        if let Some(id) = id {
            let existing = tx
                .query(sql::rentals::RENTAL_FOR_UPDATE)
                .bind(id)
                .fetch_optional()
                .await
                .map_err(db_error)?
                .ok_or_else(|| ApiError::not_found("租赁不存在"))?;
            if existing.try_get::<String, _>("source").map_err(db_error)? == "instant" {
                return Err(ApiError::conflict(
                    "即时使用记录不支持调整时段，请另行安排预约租赁",
                ));
            }
            if existing
                .try_get::<String, _>("board_id")
                .map_err(db_error)?
                != input.board_id
                || existing.try_get::<Uuid, _>("user_id").map_err(db_error)? != input.user_id
            {
                return Err(ApiError::bad_request(
                    "修改用户或开发板请先取消原租赁，再新增",
                ));
            }
            if existing
                .try_get::<Option<DateTime<Utc>>, _>("cancelled_at")
                .map_err(db_error)?
                .is_some()
                || existing
                    .try_get::<DateTime<Utc>, _>("ends_at")
                    .map_err(db_error)?
                    <= Utc::now()
            {
                return Err(ApiError::conflict("已取消或已结束的租赁不能编辑"));
            }
        }
        let enabled: bool = tx
            .query(sql::rentals::USER_ENABLED)
            .bind(input.user_id)
            .scalar_one()
            .await
            .map_err(db_error)?;
        if !enabled {
            return Err(ApiError::bad_request("用户不存在或已禁用"));
        }
        let overlap: bool = tx
            .query(sql::rentals::OVERLAP)
            .bind(&input.board_id)
            .bind(input.starts_at)
            .bind(input.ends_at)
            .bind(id)
            .scalar_one()
            .await
            .map_err(db_error)?;
        if overlap {
            return Err(ApiError::conflict(
                "该开发板在指定时间段已有租赁，请调整时间",
            ));
        }
        let rental_id = id.unwrap_or_else(Uuid::new_v4);
        match id {
            Some(id) => {
                tx.query(sql::rentals::EDIT_RENTAL)
                    .bind(input.starts_at)
                    .bind(input.ends_at)
                    .bind(input.notes)
                    .bind(id)
                    .execute()
                    .await
                    .map_err(db_error)?;
            }
            None => {
                tx.query(sql::rentals::BOOK)
                    .bind(rental_id)
                    .bind(input.board_id)
                    .bind(input.user_id)
                    .bind(input.starts_at)
                    .bind(input.ends_at)
                    .bind(input.notes)
                    .execute()
                    .await
                    .map_err(db_error)?;
            }
        }
        if let Some((request_id, reviewer, note)) = approval {
            tx.query(sql::rentals::APPROVE)
                .bind(request_id)
                .bind(reviewer)
                .bind(note)
                .bind(rental_id)
                .execute()
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(rental_id)
    }

    pub(crate) async fn cancel_rental(&self, id: Uuid) -> Result<(), ApiError> {
        let affected = self
            .query(sql::rentals::CANCEL)
            .bind(id)
            .execute()
            .await
            .map_err(db_error)?;
        if affected.rows_affected() == 0 {
            return Err(ApiError::not_found("租赁不存在"));
        }
        Ok(())
    }

    pub(crate) async fn active_rentals(
        &self,
        user: Uuid,
    ) -> Result<BTreeMap<String, (Uuid, DateTime<Utc>)>, ApiError> {
        let rows = self
            .query(sql::rentals::ACTIVE_RENTALS)
            .bind(user)
            .fetch_all()
            .await
            .map_err(db_error)?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get("board_id")?,
                    (r.try_get("id")?, r.try_get("ends_at")?),
                ))
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(db_error)
    }

    pub(crate) async fn rental_grants(
        &self,
    ) -> Result<(Vec<String>, BTreeMap<String, DateTime<Utc>>), ApiError> {
        let blocked: Vec<String> = self
            .query(sql::rentals::BLOCKED_SESSIONS)
            .scalar_all()
            .await
            .map_err(db_error)?;
        let rows = self
            .query(sql::rentals::AUTHORIZED_SESSIONS)
            .fetch_all()
            .await
            .map_err(db_error)?;
        let valid = rows
            .iter()
            .map(|row| {
                Ok((
                    row.try_get::<String, _>("session_id")?,
                    row.try_get::<DateTime<Utc>, _>("ends_at")?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>, sqlx::Error>>()
            .map_err(db_error)?;
        Ok((blocked, valid))
    }

    pub(crate) async fn next_rental_boundary(&self) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        self.query(sql::rentals::NEXT_BOUNDARY).scalar_one().await
    }

    pub(crate) async fn protect_rented_board(&self, board: &str) -> Result<(), ApiError> {
        Self::check_reservations(self.query(sql::rentals::HAS_FUTURE), board).await
    }

    async fn check_reservations(query: Query<'_>, board: &str) -> Result<(), ApiError> {
        let reserved: bool = query
            .bind(board.to_owned())
            .scalar_one()
            .await
            .map_err(db_error)?;
        if reserved {
            return Err(ApiError::conflict("开发板有未结束的租赁，请先取消租赁"));
        }
        Ok(())
    }

    pub(crate) async fn apply_for_rental(
        &self,
        user: &User,
        access: &Access,
        board: &BoardConfig,
        input: &RequestInput,
    ) -> Result<ApplicationResult, ApiError> {
        let mut tx = self.begin().await.map_err(db_error)?;
        // Serialize same-user concurrency and same-board overlap checks with durable locks.
        tx.advisory_lock(&user.id.to_string(), USER_LOCK)
            .await
            .map_err(db_error)?;
        tx.advisory_lock(&input.board_id, BOARD_LOCK)
            .await
            .map_err(db_error)?;
        // Match the role-update lock order, then verify the authenticated version.
        let role_enabled: Option<bool> = tx
            .query(sql::accounts::LOCK_ROLE)
            .bind(&access.role_id)
            .scalar_optional()
            .await
            .map_err(db_error)?;
        let valid: Option<bool> = tx
            .query(sql::accounts::CHECK_APPLICANT)
            .bind(user.id)
            .bind(user.security_version)
            .scalar_optional()
            .await
            .map_err(db_error)?;
        if role_enabled != Some(true) || valid != Some(true) {
            return Err(ApiError::unauthorized("账号或角色已变化，请重新登录"));
        }
        let overlap: bool = tx
            .query(sql::accounts::BOOKING_CONFLICT)
            .bind(&input.board_id)
            .bind(input.starts_at)
            .bind(input.ends_at)
            .scalar_one()
            .await
            .map_err(db_error)?;
        if overlap {
            return Err(ApiError::conflict("该时段已不可用，请调整申请时间"));
        }
        let duplicate: bool = tx
            .query(sql::accounts::PENDING_REQUEST)
            .bind(user.id)
            .bind(&input.board_id)
            .bind(input.starts_at)
            .bind(input.ends_at)
            .scalar_one()
            .await
            .map_err(db_error)?;
        if duplicate {
            return Err(ApiError::conflict("相同申请正在审核中，请勿重复提交"));
        }
        let decision = auto_approval::decide(
            &mut tx,
            access,
            board,
            user.id,
            input.starts_at,
            input.ends_at,
        )
        .await?;
        // Locks and policy queries can take time. Recheck immediately before the
        // first write so a request cannot become backdated while queued.
        input.validate(Utc::now())?;
        let approved = decision.approved;
        let rental = if approved {
            Some(
                tx.query(sql::accounts::AUTO_BOOK)
                    .bind(&input.board_id)
                    .bind(user.id)
                    .bind(input.starts_at)
                    .bind(input.ends_at)
                    .bind(&input.notes)
                    .scalar_one::<Uuid>()
                    .await
                    .map_err(db_error)?,
            )
        } else {
            None
        };
        let status = if approved { "auto_approved" } else { "pending" };
        let id: Uuid = tx
            .query(sql::accounts::APPLY)
            .bind(user.id)
            .bind(&input.board_id)
            .bind(input.starts_at)
            .bind(input.ends_at)
            .bind(&input.notes)
            .bind(status)
            .bind(&decision.note)
            .bind(approved)
            .bind(rental)
            .scalar_one()
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(ApplicationResult {
            id,
            status,
            rental_id: rental,
            decision_note: decision.note,
        })
    }

    pub(crate) async fn cancel_own_rental(&self, id: Uuid, user: Uuid) -> Result<(), ApiError> {
        let affected = self
            .query(sql::accounts::CANCEL_OWN_RENTAL)
            .bind(id)
            .bind(user)
            .execute()
            .await
            .map_err(db_error)?;
        if affected.rows_affected() == 0 {
            return Err(ApiError::not_found("租赁不存在、已结束或已取消"));
        }
        Ok(())
    }

    pub(crate) async fn withdraw_request(&self, id: Uuid, user: Uuid) -> Result<(), ApiError> {
        let count = self
            .query(sql::accounts::CANCEL_REQUEST)
            .bind(id)
            .bind(user)
            .execute()
            .await
            .map_err(db_error)?
            .rows_affected();
        if count == 0 {
            return Err(ApiError::not_found("申请不存在或已处理"));
        }
        Ok(())
    }

    pub(crate) async fn reject_request(
        &self,
        id: Uuid,
        user: Uuid,
        note: String,
    ) -> Result<(), ApiError> {
        let count = self
            .query(sql::accounts::REJECT_REQUEST)
            .bind(id)
            .bind(note)
            .bind(user)
            .execute()
            .await
            .map_err(db_error)?
            .rows_affected();
        if count == 0 {
            return Err(ApiError::conflict("申请不存在或已处理"));
        }
        Ok(())
    }

    pub(crate) async fn rental_request(&self, id: Uuid) -> Result<RentalRequest, ApiError> {
        self.query(sql::accounts::REQUEST_DETAIL)
            .bind(id)
            .typed_optional()
            .await
            .map_err(db_error)?
            .ok_or_else(|| ApiError::not_found("申请不存在"))
    }

    pub(crate) async fn rental_windows(
        &self,
        board: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<(DateTime<Utc>, DateTime<Utc>)>, ApiError> {
        self.query(sql::accounts::RENTAL_WINDOWS)
            .bind(board)
            .bind(from)
            .bind(to)
            .typed_all()
            .await
            .map_err(db_error)
    }

    pub(crate) async fn delete_board_record(
        &self,
        board: &str,
        force: bool,
        public: bool,
        expected: &BoardVersion,
    ) -> Result<(), ApiError> {
        let mut tx = self.begin().await.map_err(db_error)?;
        tx.advisory_lock(board, BOARD_LOCK)
            .await
            .map_err(db_error)?;
        let current = BoardStore::version_in(&mut tx, board)
            .await
            .map_err(db_error)?
            .ok_or_else(|| ApiError::not_found("开发板不存在"))?;
        if &current != expected {
            return Err(ApiError::revision_conflict("board_revision_conflict"));
        }
        if force {
            tx.query(sql::rentals::CANCEL_FUTURE)
                .bind(board)
                .execute()
                .await
                .map_err(db_error)?;
        } else if public {
            Self::check_reservations(tx.query(sql::rentals::HAS_FUTURE), board).await?;
        }
        BoardStore::delete_in(&mut tx, board, expected).await?;
        tx.commit().await.map_err(db_error)
    }

    pub(crate) async fn attach_session_owners(
        &self,
        sessions: &mut [crate::api::models::AdminSession],
    ) -> Result<(), ApiError> {
        let ids: Vec<_> = sessions
            .iter()
            .map(|item| item.session.id.as_str())
            .collect();
        let owners = self
            .query(sql::rentals::OWNERS)
            .bind_strings(ids)
            .fetch_all()
            .await?;
        let owners = owners
            .into_iter()
            .map(|row| Ok((row.try_get::<String, _>("session_id")?, row)))
            .collect::<Result<BTreeMap<_, _>, sqlx::Error>>()?;
        for item in sessions {
            let Some(row) = owners.get(&item.session.id) else {
                continue;
            };
            item.owner_username = row.try_get("username")?;
            item.owner_user_id = Some(row.try_get("user_id")?);
            item.rental_id = row.try_get("rental_id")?;
            item.rental_starts_at = row.try_get("starts_at")?;
            item.rental_ends_at = row.try_get("ends_at")?;
        }
        Ok(())
    }
}
