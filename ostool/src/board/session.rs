use std::{net::IpAddr, sync::Arc, time::Duration};

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use tokio::{sync::RwLock, task::JoinHandle};
use url::Url;

use crate::board::client::{BoardServerClient, SessionCreatedResponse, SharedSessionFileResponse};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoardSessionContext {
    pub session_id: String,
    pub server_ip: IpAddr,
    pub http_base_url: Url,
}

#[derive(Clone, Debug)]
pub struct SharedSessionFile {
    pub filename: String,
    pub relative_path: String,
    pub http_url: Url,
    pub size: u64,
    pub uploaded_at: DateTime<Utc>,
}

#[derive(Debug)]
pub struct BoardSession {
    pub(super) client: BoardServerClient,
    info: SessionCreatedResponse,
    lease_expires_at: Arc<RwLock<DateTime<Utc>>>,
    heartbeat_task: JoinHandle<()>,
}

impl BoardSession {
    pub async fn acquire(client: BoardServerClient, board_type: &str) -> anyhow::Result<Self> {
        Self::acquire_waiting(client, board_type, None, Duration::from_secs(60)).await
    }

    pub async fn acquire_with_board_id(
        client: BoardServerClient,
        board_type: &str,
        board_id: &str,
    ) -> anyhow::Result<Self> {
        let board_id = board_id.trim();
        if board_id.is_empty() {
            return Err(anyhow!("board_id must not be empty when provided"));
        }
        Self::acquire_waiting(client, board_type, Some(board_id), Duration::from_secs(60)).await
    }

    pub async fn acquire_waiting(
        client: BoardServerClient,
        board_type: &str,
        board_id: Option<&str>,
        wait: Duration,
    ) -> anyhow::Result<Self> {
        let info = client
            .create_session_waiting(board_type, board_id, Some(wait.as_millis().try_into()?))
            .await?;
        let lease_expires_at = Arc::new(RwLock::new(info.lease_expires_at));
        let heartbeat_task = tokio::spawn(run_heartbeat_loop(
            client.clone(),
            info.session_id.clone(),
            lease_expires_at.clone(),
        ));

        Ok(Self {
            client,
            info,
            lease_expires_at,
            heartbeat_task,
        })
    }

    pub fn info(&self) -> &SessionCreatedResponse {
        &self.info
    }

    pub async fn current_lease_expires_at(&self) -> DateTime<Utc> {
        *self.lease_expires_at.read().await
    }

    pub async fn context(&self) -> anyhow::Result<BoardSessionContext> {
        let profile = self
            .client
            .get_boot_profile(&self.info.session_id)
            .await
            .context("failed to get board session network context")?;
        let server_ip = profile
            .server_ip
            .as_deref()
            .ok_or_else(|| anyhow!("board server did not report a board-reachable IP address"))?
            .parse::<IpAddr>()
            .with_context(|| {
                format!(
                    "board server returned invalid board-reachable IP address `{}`",
                    profile.server_ip.as_deref().unwrap_or_default()
                )
            })?;
        let http_base_url = profile.http_base_url.ok_or_else(|| {
            anyhow!("board server did not report a board-reachable shared HTTP URL")
        })?;
        Ok(BoardSessionContext {
            session_id: self.info.session_id.clone(),
            server_ip,
            http_base_url,
        })
    }

    pub async fn upload_shared_file(
        &self,
        relative_path: &str,
        bytes: Vec<u8>,
    ) -> anyhow::Result<SharedSessionFile> {
        let response = self
            .client
            .upload_session_file(&self.info.session_id, relative_path, bytes)
            .await
            .with_context(|| format!("failed to upload shared session file `{relative_path}`"))?;
        shared_session_file_from_response(relative_path, response)
    }

    pub async fn release(self) -> anyhow::Result<()> {
        // A stalled heartbeat must not consume the cleanup deadline before DELETE.
        self.heartbeat_task.abort();
        self.client
            .delete_session(&self.info.session_id)
            .await
            .with_context(|| format!("failed to release session `{}`", self.info.session_id))?;
        Ok(())
    }
}

fn shared_session_file_from_response(
    requested_relative_path: &str,
    response: SharedSessionFileResponse,
) -> anyhow::Result<SharedSessionFile> {
    let http_url = response.http_url.ok_or_else(|| {
        anyhow!(
            "board server did not return an HTTP URL for shared session file `{requested_relative_path}`"
        )
    })?;
    Ok(SharedSessionFile {
        filename: response.filename,
        relative_path: requested_relative_path.to_string(),
        http_url,
        size: response.size,
        uploaded_at: response.uploaded_at,
    })
}

impl Drop for BoardSession {
    fn drop(&mut self) {
        self.heartbeat_task.abort();
    }
}

async fn run_heartbeat_loop(
    client: BoardServerClient,
    session_id: String,
    lease_expires_at: Arc<RwLock<DateTime<Utc>>>,
) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let heartbeat = match client.heartbeat(&session_id).await {
            Ok(heartbeat) => heartbeat,
            Err(err) => {
                log::warn!("heartbeat failed for session `{session_id}`: {err:#}");
                return;
            }
        };
        log::debug!(
            "Session {} heartbeat extended lease to {}",
            heartbeat.session_id,
            heartbeat.lease_expires_at
        );
        *lease_expires_at.write().await = heartbeat.lease_expires_at;
    }
}

#[cfg(test)]
mod tests {
    use super::{SharedSessionFileResponse, shared_session_file_from_response};
    use chrono::Utc;

    #[test]
    fn shared_file_keeps_the_requested_relative_path() {
        let uploaded_at = Utc::now();
        let response = SharedSessionFileResponse {
            filename: "probe.sh".to_string(),
            relative_path: "ostool/sessions/demo/tools/probe.sh".to_string(),
            tftp_url: None,
            http_url: Some(
                "http://192.168.1.2:2999/share/sessions/demo/tools/probe.sh"
                    .parse()
                    .unwrap(),
            ),
            size: 5,
            uploaded_at,
        };

        let shared = shared_session_file_from_response("tools/probe.sh", response).unwrap();

        assert_eq!(shared.relative_path, "tools/probe.sh");
    }
}
