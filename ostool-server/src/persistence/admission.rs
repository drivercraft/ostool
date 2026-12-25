use super::{
    Database,
    accounts::{Credential, transaction_credential_active},
    sql,
    sql::rentals,
};
use crate::api::error::ApiError;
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

use ostool_service::persistence::{leases::LeaseLifecycle, query::Statement};
pub(crate) struct LabLeases;
// Keep the minimum rental duration identical for normal release and crash recovery.
macro_rules! release_instant {
    ($condition:literal) => {
        Statement::dialect(
            concat!(
                "UPDATE board_rentals SET released_at=$1,
                    ends_at=LEAST(ends_at,GREATEST($1,starts_at+interval '1 millisecond'))
                    WHERE source='instant' AND released_at IS NULL AND ",
                $condition
            ),
            concat!(
                "UPDATE board_rentals SET released_at=$1,
                    ends_at=min(ends_at,max($1,
                        strftime('%Y-%m-%dT%H:%M:%f+00:00',starts_at,'+0.001 seconds')))
                    WHERE source='instant' AND released_at IS NULL AND ",
                $condition
            ),
        )
    };
}

const RELEASE_INSTANT: Statement<'static> =
    release_instant!("id=(SELECT rental_id FROM session_owners WHERE session_id=$2)");
const RELEASE_INTERRUPTED: Statement<'static> = release_instant!(
    "NOT EXISTS (SELECT 1 FROM session_owners o JOIN session_history h ON h.session_id=o.session_id
                 WHERE o.rental_id=board_rentals.id AND h.ended_at IS NULL)"
);
#[async_trait::async_trait]
impl LeaseLifecycle for LabLeases {
    async fn finalize(
        &self,
        tx: &mut Transaction,
        id: &str,
        ended: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        tx.query(RELEASE_INSTANT)
            .bind(ended)
            .bind(id)
            .execute()
            .await?;
        tx.query(Statement::common(
            "DELETE FROM session_owners WHERE session_id=$1",
        ))
        .bind(id)
        .execute()
        .await?;
        Ok(())
    }
    async fn recover(&self, tx: &mut Transaction, ended: DateTime<Utc>) -> anyhow::Result<()> {
        tx.query(RELEASE_INTERRUPTED).bind(ended).execute().await?;
        // The only open sessions at startup have durable completion markers.
        tx.query(Statement::common("DELETE FROM session_owners WHERE NOT EXISTS (
            SELECT 1 FROM session_history h WHERE h.session_id=session_owners.session_id AND h.ended_at IS NULL
        )"))
            .execute()
            .await?;
        Ok(())
    }
}

impl Database {
    pub(crate) async fn authorize_upload(
        &self,
        credential: &Credential,
        sid: &str,
        mut tx: Option<&mut Transaction>,
    ) -> Result<(), ApiError> {
        let active = match tx.as_deref_mut() {
            Some(transaction) => transaction_credential_active(transaction, credential).await?,
            None => self.credential_active(credential).await?,
        };
        if !active {
            return Err(ApiError::unauthorized("登录已失效，上传已取消"));
        }
        if !credential.user.is_admin {
            let query = match tx {
                Some(tx) => tx.query(sql::uploads::PUBLISH_AUTHORIZED),
                None => self.query(sql::uploads::ALLOWED_UPLOAD),
            };
            let valid: bool = query
                .bind(sid)
                .bind(credential.user.id)
                .scalar_one()
                .await?;
            if !valid {
                return Err(ApiError::forbidden("租赁已结束，上传已取消"));
            }
        }
        Ok(())
    }
}
