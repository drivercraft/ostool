//! Account and role changes authorize the actor and apply the mutation under the same lock.
use super::{Database, sql};
use crate::{
    api::error::ApiError,
    security::{
        names::NamePolicy,
        permissions::{Access, ensure_delegable, expand},
    },
};
use chrono::{DateTime, Utc};
use ostool_service::persistence::query::{Query, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
#[schemars(rename = "UserRole")]
pub struct Role {
    pub revision: i64,
    pub id: String,
    pub code: String,
    pub enabled: bool,
    pub name: String,
    pub description: String,
    pub administrator: bool,
    pub permissions: Vec<String>,
    pub allocation_policy: crate::security::permissions::AllocationPolicy,
    pub builtin: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub user_count: i64,
}
#[derive(schemars::JsonSchema, Deserialize)]
pub struct UserInput {
    pub username: String,
    pub email: String,
    pub display_name: Option<String>,
    pub role_id: String,
    pub disabled: bool,
    pub password: Option<String>,
}
#[derive(schemars::JsonSchema, Deserialize)]
pub struct RoleInput {
    #[serde(default)]
    pub revision: Option<i64>,
    pub code: String,
    pub enabled: bool,
    pub name: String,
    pub description: String,
    pub permissions: Vec<String>,
    #[serde(default)]
    pub allocation_policy: crate::security::permissions::AllocationPolicy,
}

fn sql_error(error: sqlx::Error) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation() || e.is_foreign_key_violation())
    {
        ApiError::conflict("用户名、邮箱、角色编码或名称已存在，或该角色仍在使用")
    } else {
        log::error!("user management database error: {error}");
        ApiError::service_unavailable("用户数据库操作失败")
    }
}

async fn read_access(query: Query<'_>, id: Uuid) -> Result<Access, ApiError> {
    let row = query
        .bind(id)
        .fetch_optional()
        .await?
        .ok_or_else(|| ApiError::unauthorized("账号或角色不可用"))?;
    let mut permissions: BTreeSet<String> =
        expand(&row.strings("permissions")?)?.into_iter().collect();
    if row.try_get::<bool, _>("is_admin")? {
        permissions.insert("system.admin".into());
    }
    let allocation_policy =
        serde_json::from_value(row.try_get("allocation_policy")?).map_err(anyhow::Error::from)?;
    Ok(Access {
        role_id: row.try_get("role_id")?,
        permissions,
        allocation_policy,
    })
}
async fn ensure_assignable(
    tx: &mut Transaction,
    access: &Access,
    role: &str,
    target: Option<Uuid>,
) -> Result<(), ApiError> {
    let enabled: Option<bool> = tx
        .query(sql::roles::ROLE_ENABLED)
        .bind(role)
        .scalar_optional()
        .await?;
    match enabled {
        Some(true) => {}
        Some(false) => return Err(ApiError::conflict("不能分配已停用的角色")),
        None => return Err(ApiError::bad_request("角色不存在")),
    }
    if access.allows("system.admin") {
        return Ok(());
    }
    let row = tx
        .query(sql::roles::ROLE_ACCESS)
        .bind(role)
        .fetch_optional()
        .await?
        .ok_or_else(|| ApiError::bad_request("角色不存在"))?;
    let permissions: Vec<String> = row.strings("permissions")?;
    let policy =
        serde_json::from_value(row.try_get("allocation_policy")?).map_err(anyhow::Error::from)?;
    ensure_delegable(access, &permissions, &policy)?;
    if let Some(target) = target {
        let other = tx
            .query(sql::roles::USER_ACCESS)
            .bind(target)
            .fetch_optional()
            .await?
            .ok_or_else(|| ApiError::not_found("用户不存在"))?;
        let permissions: Vec<String> = other.strings("permissions")?;
        let policy = serde_json::from_value(other.try_get("allocation_policy")?)
            .map_err(anyhow::Error::from)?;
        ensure_delegable(access, &permissions, &policy)?;
        if other.try_get::<bool, _>("is_admin")? || permissions.iter().any(|p| !access.allows(p)) {
            return Err(ApiError::forbidden("不能维护权限高于自己的用户"));
        }
    }
    Ok(())
}
async fn ensure_admin(tx: &mut Transaction) -> Result<(), ApiError> {
    let count: i64 = tx
        .query(sql::roles::ADMIN_COUNT)
        .scalar_one()
        .await
        .map_err(sql_error)?;
    if count == 0 {
        return Err(ApiError::conflict("至少需要保留一位启用的管理员"));
    }
    Ok(())
}

impl Database {
    pub(crate) async fn user_access(&self, id: Uuid) -> Result<Access, ApiError> {
        read_access(self.query(sql::mfa::PRIVILEGES), id).await
    }
    async fn management_transaction(
        &self,
        actor: Uuid,
        permission: &str,
    ) -> Result<(Transaction, Access), ApiError> {
        let mut tx = self.begin().await.map_err(sql_error)?;
        tx.postgres_only("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
            .await
            .map_err(sql_error)?;
        let access = read_access(tx.query(sql::mfa::PRIVILEGES), actor).await?;
        if !access.allows(permission) {
            return Err(ApiError::forbidden("当前账号无权执行此操作"));
        }
        Ok((tx, access))
    }
    pub(crate) async fn list_roles(&self) -> Result<Vec<Role>, ApiError> {
        let rows = self
            .query(sql::roles::LIST_ROLES)
            .fetch_all()
            .await
            .map_err(sql_error)?;
        rows.iter()
            .map(|r| {
                Ok(Role {
                    revision: r.try_get("revision")?,
                    id: r.try_get("id")?,
                    code: r.try_get("code")?,
                    enabled: r.try_get("enabled")?,
                    name: r.try_get("name")?,
                    description: r.try_get("description")?,
                    administrator: r.try_get("administrator")?,
                    permissions: r.strings("permissions")?,
                    allocation_policy: serde_json::from_value(r.try_get("allocation_policy")?)
                        .map_err(|e| sqlx::Error::Decode(Box::new(e)))?,
                    builtin: r.try_get("builtin")?,
                    user_count: r.try_get("user_count")?,
                    created_at: r.try_get("created_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(sql_error)
    }
    pub(crate) async fn add_user(
        &self,
        actor: Uuid,
        input: UserInput,
        display_name: Option<String>,
        hash: String,
    ) -> Result<Uuid, ApiError> {
        let (mut tx, access) = self.management_transaction(actor, "users.manage").await?;
        ensure_assignable(&mut tx, &access, &input.role_id, None).await?;
        let result = tx
            .query(sql::roles::ADD_USER)
            .bind(input.email.trim().to_lowercase())
            .bind(display_name)
            .bind(hash)
            .bind(input.role_id)
            .bind(input.disabled)
            .bind(input.username.trim().to_ascii_lowercase())
            .scalar_optional::<Uuid>()
            .await
            .map_err(sql_error)?;
        let id = result.ok_or_else(|| ApiError::bad_request("角色不存在"))?;

        tx.commit().await.map_err(sql_error)?;
        Ok(id)
    }
    pub(crate) async fn update_user(
        &self,
        actor: Uuid,
        id: Uuid,
        input: UserInput,
        hash: Option<String>,
        names: &NamePolicy,
    ) -> Result<(), ApiError> {
        let (mut tx, access) = self.management_transaction(actor, "users.manage").await?;
        ensure_assignable(&mut tx, &access, &input.role_id, Some(id)).await?;
        let previous = tx
            .query(sql::roles::USERNAME)
            .bind(id)
            .fetch_optional()
            .await
            .map_err(sql_error)?
            .ok_or_else(|| ApiError::not_found("用户不存在"))?;
        let previous_username: String = previous.try_get("username").map_err(sql_error)?;
        let previous_name: Option<String> = previous.try_get("display_name").map_err(sql_error)?;
        names.check_change(
            &input.username,
            input.display_name.as_deref(),
            Some((&previous_username, previous_name.as_deref())),
        )?;
        let display_name =
            crate::security::names::normalize_display_name(input.display_name.as_deref())?;
        let role = tx
            .query(sql::roles::ROLE_ADMIN)
            .bind(&input.role_id)
            .fetch_optional()
            .await
            .map_err(sql_error)?
            .ok_or_else(|| ApiError::bad_request("角色不存在"))?;
        let administrator: bool = role.try_get("administrator").map_err(sql_error)?;
        if id == actor && (input.disabled || !administrator) {
            return Err(ApiError::conflict("不能禁用自己或移除自己的管理权限"));
        }
        let result = tx
            .query(sql::roles::EDIT_USER)
            .bind(input.email.trim().to_lowercase())
            .bind(display_name)
            .bind(input.role_id)
            .bind(administrator)
            .bind(input.disabled)
            .bind(hash.as_deref())
            .bind(id)
            .bind(input.username.trim().to_ascii_lowercase())
            .execute()
            .await
            .map_err(sql_error)?;
        if result.rows_affected() != 1 {
            return Err(ApiError::not_found("用户不存在"));
        }
        ensure_admin(&mut tx).await?;
        // The database trigger revokes credentials for identity, role, status and
        // password changes. Ordinary display-name edits keep valid sessions alive.

        tx.commit().await.map_err(sql_error)?;
        Ok(())
    }
    pub(crate) async fn set_user_disabled(
        &self,
        actor: Uuid,
        id: Uuid,
        disabled: bool,
    ) -> Result<(), ApiError> {
        let (mut tx, access) = self.management_transaction(actor, "users.manage").await?;

        let target = tx
            .query(sql::roles::USER_ACCESS)
            .bind(id)
            .fetch_optional()
            .await
            .map_err(sql_error)?
            .ok_or_else(|| ApiError::not_found("用户不存在"))?;
        if !access.allows("system.admin") {
            let permissions: Vec<String> = target.strings("permissions").map_err(sql_error)?;
            let policy =
                serde_json::from_value(target.try_get("allocation_policy").map_err(sql_error)?)
                    .map_err(anyhow::Error::from)?;
            ensure_delegable(&access, &permissions, &policy)?;
            if target.try_get::<bool, _>("is_admin").map_err(sql_error)? {
                return Err(ApiError::forbidden("不能维护权限高于自己的用户"));
            }
        }
        let result = tx
            .query(sql::roles::DISABLE_USER)
            .bind(id)
            .bind(disabled)
            .execute()
            .await
            .map_err(sql_error)?;
        if result.rows_affected() != 1 {
            return Err(ApiError::not_found("用户不存在"));
        }
        ensure_admin(&mut tx).await?;

        tx.commit().await.map_err(sql_error)?;
        Ok(())
    }
    pub(crate) async fn delete_user(&self, actor: Uuid, id: Uuid) -> Result<(), ApiError> {
        let (mut tx, access) = self.management_transaction(actor, "users.manage").await?;
        ensure_assignable(&mut tx, &access, "member", Some(id)).await?;
        let result = tx
            .query(sql::roles::DELETE_USER)
            .bind(id)
            .execute()
            .await
            .map_err(sql_error)?;
        if result.rows_affected() != 1 {
            return Err(ApiError::not_found("用户不存在"));
        }
        ensure_admin(&mut tx).await?;

        tx.commit().await.map_err(sql_error)?;
        Ok(())
    }
    pub(crate) async fn create_role(
        &self,
        actor: Uuid,
        input: RoleInput,
        permissions: Vec<String>,
    ) -> Result<String, ApiError> {
        let (mut tx, access) = self.management_transaction(actor, "roles.manage").await?;

        ensure_delegable(&access, &permissions, &input.allocation_policy)?;
        let id = Uuid::new_v4().to_string();
        tx.query(sql::roles::ADD_ROLE)
            .bind(&id)
            .bind(input.name.trim())
            .bind(input.description)
            .bind(permissions.iter().any(|p| p == "system.admin"))
            .bind_strings(permissions)
            .bind(serde_json::to_value(input.allocation_policy).map_err(anyhow::Error::from)?)
            .bind(input.code)
            .bind(input.enabled)
            .execute()
            .await
            .map_err(sql_error)?;

        tx.commit().await.map_err(sql_error)?;
        Ok(id)
    }
    pub(crate) async fn update_role(
        &self,
        actor: Uuid,
        id: String,
        input: RoleInput,
        permissions: Vec<String>,
    ) -> Result<(), ApiError> {
        let (mut tx, access) = self.management_transaction(actor, "roles.manage").await?;

        ensure_delegable(&access, &permissions, &input.allocation_policy)?;
        let row = tx
            .query(sql::roles::ROLE_FOR_UPDATE)
            .bind(&id)
            .fetch_optional()
            .await?
            .ok_or_else(|| ApiError::not_found("角色不存在"))?;
        if input.revision != Some(row.try_get::<i64, _>("revision")?) {
            return Err(ApiError::revision_conflict("role_revision_conflict"));
        }
        if input.code != row.try_get::<String, _>("code")? {
            return Err(ApiError::conflict("角色编码创建后不可修改"));
        }
        let old: Vec<String> = row.strings("permissions")?;
        let policy: serde_json::Value = row.try_get("allocation_policy")?;
        let previous_policy =
            serde_json::from_value(policy.clone()).map_err(anyhow::Error::from)?;
        ensure_delegable(&access, &old, &previous_policy)?;
        let new_policy =
            serde_json::to_value(&input.allocation_policy).map_err(anyhow::Error::from)?;
        let changed = old != permissions
            || policy != new_policy
            || input.enabled != row.try_get::<bool, _>("enabled")?;
        if changed && row.try_get::<bool, _>("builtin")? {
            return Err(ApiError::conflict(
                "内置角色的状态、权限和使用限制不可修改，请创建自定义角色",
            ));
        }
        if !access.allows("system.admin") && old.iter().any(|p| !access.allows(p)) {
            return Err(ApiError::forbidden("不能编辑权限高于自己的角色"));
        }
        let own_role: bool = tx
            .query(sql::roles::HAS_ROLE)
            .bind(actor)
            .bind(&id)
            .scalar_one()
            .await?;
        if changed && own_role {
            return Err(ApiError::conflict(
                "不能修改自己正在使用的角色状态或权限，请使用其他管理员操作",
            ));
        }
        tx.query(sql::roles::EDIT_ROLE)
            .bind(input.name.trim())
            .bind(input.description)
            .bind_strings(permissions)
            .bind(new_policy)
            .bind(&id)
            .bind(input.enabled)
            .execute()
            .await?;
        ensure_admin(&mut tx).await?;

        tx.commit().await.map_err(sql_error)?;
        Ok(())
    }
    pub(crate) async fn delete_role(&self, actor: Uuid, id: String) -> Result<(), ApiError> {
        let (mut tx, access) = self.management_transaction(actor, "roles.manage").await?;

        let row = tx
            .query(sql::roles::ROLE_ACCESS)
            .bind(&id)
            .fetch_optional()
            .await?
            .ok_or_else(|| ApiError::not_found("角色不存在"))?;
        let permissions: Vec<String> = row.strings("permissions")?;
        let policy = serde_json::from_value(row.try_get("allocation_policy")?)
            .map_err(anyhow::Error::from)?;
        ensure_delegable(&access, &permissions, &policy)?;
        let result = tx
            .query(sql::roles::DELETE_ROLE)
            .bind(id)
            .execute()
            .await
            .map_err(sql_error)?;
        if result.rows_affected() != 1 {
            return Err(ApiError::conflict("内置角色不能删除，或角色不存在"));
        }

        tx.commit().await.map_err(sql_error)?;
        Ok(())
    }
}
