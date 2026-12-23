use super::{
    accounts::{Credential, transaction_credential_active},
    sql::rentals,
};
use chrono::{DateTime, Utc};
use ostool_service::{
    persistence::{
        leases::{Admission, Decision},
        query::Transaction,
    },
    session::Session,
};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(crate) struct SessionAccess {
    pub credential: Credential,
    pub rentals: Option<BTreeMap<String, (Uuid, DateTime<Utc>)>>,
}

#[async_trait::async_trait]
impl Admission for SessionAccess {
    fn eligible(&self, board: &str) -> bool {
        self.rentals
            .as_ref()
            .is_none_or(|rentals| rentals.contains_key(board))
    }
    async fn attach(&self, tx: &mut Transaction, session: &Session) -> anyhow::Result<Decision> {
        let user = &self.credential.user;
        let (rental, deadline) = if user.is_admin {
            (None, None)
        } else {
            let Some(&(id, _)) = self
                .rentals
                .as_ref()
                .and_then(|rentals| rentals.get(&session.board_id))
            else {
                return Ok(Decision::Denied);
            };
            let end: Option<DateTime<Utc>> = tx
                .query(rentals::VALID_RENTAL)
                .bind(id)
                .bind(user.id)
                .bind(&session.board_id)
                .scalar_optional()
                .await?;
            if end.is_none() {
                return Ok(Decision::Denied);
            }
            (Some(id), end)
        };
        if !transaction_credential_active(tx, &self.credential).await? {
            return Ok(Decision::Denied);
        }
        let updated = tx
            .query(rentals::ATTACH_HISTORY)
            .bind(&session.id)
            .bind(user.id)
            .bind(&user.username)
            .bind(rental)
            .bind(deadline)
            .execute()
            .await?;
        anyhow::ensure!(
            updated.rows_affected() == 1,
            "lease disappeared during admission"
        );
        tx.query(rentals::ASSIGN_SESSION)
            .bind(&session.id)
            .bind(user.id)
            .bind(rental)
            .execute()
            .await?;
        Ok(Decision::Granted(deadline))
    }
}
