use chrono::{DateTime, Utc};
use ostool_core::artifact::TftpFileRef;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub board_type: String,
    #[serde(default)]
    pub required_tags: Vec<String>,
    pub client_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSessionRequestWithBoardId {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_timeout_ms: Option<u64>,
    pub board_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_id: Option<String>,
    #[serde(default)]
    pub required_tags: Vec<String>,
    pub client_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreatedResponse {
    pub session_id: String,
    pub board_id: String,
    pub lease_expires_at: DateTime<Utc>,
    pub serial_available: bool,
    pub boot_mode: String,
    pub ws_url: Option<String>,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedSessionFileResponse {
    pub filename: String,
    pub relative_path: String,
    pub tftp_url: Option<Url>,
    pub http_url: Option<Url>,
    pub size: u64,
    pub uploaded_at: DateTime<Utc>,
}

#[deprecated(note = "use SharedSessionFileResponse")]
pub type FileResponse = SharedSessionFileResponse;

impl SharedSessionFileResponse {
    pub fn from_file(file: TftpFileRef, tftp_url: Option<Url>, http_url: Option<Url>) -> Self {
        Self {
            filename: file.filename,
            relative_path: file.relative_path,
            tftp_url,
            http_url,
            size: file.size,
            uploaded_at: file.uploaded_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpBootFileResponse {
    pub filename: String,
    pub relative_path: String,
    pub http_url: Url,
    pub size: u64,
    pub uploaded_at: DateTime<Utc>,
}

impl HttpBootFileResponse {
    pub fn from_file(file: TftpFileRef, http_url: Url) -> Self {
        Self {
            filename: file.filename,
            relative_path: file.relative_path,
            http_url,
            size: file.size,
            uploaded_at: file.uploaded_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TftpSessionResponse {
    pub available: bool,
    pub provider: String,
    pub server_ip: Option<String>,
    pub netmask: Option<String>,
    pub writable: bool,
    pub files: Vec<SharedSessionFileResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    pub session_id: String,
    pub lease_expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDtbResponse {
    pub dtb_name: Option<String>,
    pub relative_path: Option<String>,
    pub session_file_path: Option<String>,
    pub tftp_url: Option<Url>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typed_and_legacy_acquire_share_the_wire_format() {
        let request: CreateSessionRequestWithBoardId =
            serde_json::from_value(json!({"board_type":"rk"})).unwrap();
        assert_eq!(request.board_id, None);
        assert!(request.required_tags.is_empty());
        let wire = serde_json::to_value(request).unwrap();
        assert_eq!(
            wire,
            json!({"board_type":"rk","required_tags":[],"client_name":null})
        );
        let legacy: CreateSessionRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(legacy).unwrap(), wire);
    }

    #[test]
    fn file_response_only_projects_public_metadata() {
        let file = TftpFileRef {
            disk_path: "/private/store/kernel".into(),
            filename: "kernel".into(),
            relative_path: "boot/kernel".into(),
            size: 7,
            uploaded_at: DateTime::UNIX_EPOCH,
        };
        let wire =
            serde_json::to_value(SharedSessionFileResponse::from_file(file, None, None)).unwrap();
        assert_eq!(
            wire,
            json!({"filename":"kernel","relative_path":"boot/kernel","size":7,
            "uploaded_at":"1970-01-01T00:00:00Z","http_url":null,"tftp_url":null})
        );
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardTypeSummary {
    pub board_type: String,
    pub tags: Vec<String>,
    pub total: usize,
    pub available: usize,
    #[serde(skip_serializing)]
    pub leases: Option<Vec<BoardLease>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BoardLease {
    pub board_id: String,
    pub date_begin: String,
    pub date_end: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootProfileResponse<B> {
    #[serde(default)]
    pub server_side_operations: bool,
    pub boot: B,
    pub server_ip: Option<String>,
    pub netmask: Option<String>,
    pub interface: Option<String>,
    pub http_base_url: Option<Url>,
}

#[cfg(any(feature = "server", feature = "client"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialStatusResponse<R> {
    pub available: bool,
    pub connected: bool,
    pub port: Option<String>,
    pub baud_rate: Option<u32>,
    pub ws_url: Option<String>,
    #[serde(default)]
    pub runtime: R,
    #[serde(default)]
    pub manager: ostool_serial::ManagerSnapshot,
}
