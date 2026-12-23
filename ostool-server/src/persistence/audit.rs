use super::{Database, sql};
use crate::audit::{Actor, Context, Event};
use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

impl Database {
    pub(crate) async fn audit_facets(
        &self,
    ) -> Result<(Vec<(String, String)>, Vec<String>), sqlx::Error> {
        let actions = self.query(sql::audit::ACTIONS).typed_all().await?;
        let resources = self.query(sql::audit::RESOURCES).scalar_all().await?;
        Ok((actions, resources))
    }
    pub(crate) async fn audit_detail(&self, id: Uuid) -> Result<Option<Event>, sqlx::Error> {
        self.query(sql::audit::AUDIT_DETAIL)
            .bind(id)
            .typed_optional()
            .await
    }
    pub(crate) async fn prune_audit(&self, before: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        Ok(self
            .query(sql::audit::CLEANUP)
            .bind(before)
            .execute()
            .await?
            .rows_affected())
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn begin_audit(
        &self,
        id: Uuid,
        ctx: &Context,
        action: &str,
        summary: &str,
        resource: &str,
        target: Option<&str>,
        method: Option<&str>,
        route: Option<&str>,
        details: &Value,
    ) -> Result<(), sqlx::Error> {
        self.query(sql::audit::START_EVENT)
            .bind(id)
            .bind(ctx.request_id)
            .bind(ctx.actor.id)
            .bind(&ctx.actor.name)
            .bind(&ctx.actor.kind)
            .bind(&ctx.source)
            .bind(action)
            .bind(summary)
            .bind(resource)
            .bind(target)
            .bind(method)
            .bind(route)
            .bind(&ctx.ip)
            .bind(&ctx.user_agent)
            .bind(details)
            .execute()
            .await?;
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn finish_audit(
        &self,
        id: Uuid,

        actor: &Actor,
        result: &str,
        status: Option<u16>,
        duration: i64,
        details: Option<Value>,
    ) -> Result<(), sqlx::Error> {
        self.query(sql::audit::FINISH_EVENT)
            .bind(id)
            .bind(actor.id)
            .bind(&actor.name)
            .bind(&actor.kind)
            .bind(result)
            .bind(status.map(i32::from))
            .bind(duration)
            .bind(details)
            .execute()
            .await?;
        Ok(())
    }
}
