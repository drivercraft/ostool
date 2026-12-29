//! Device HTTP v7. Both discovery-driven and explicit boot use these requests.
//! Recovery policy belongs to the coordinator, which knows the session generation.
use httpboot_protocol::{
    DeviceBootImage, DeviceBootJob, DeviceOperationError, LoaderDeviceStatus, SerialBinding,
    decode_device_operation_error, device_protocol_version_header_value,
    validate_device_protocol_version,
};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt},
};

pub(crate) fn check_boot_capabilities(
    observed: &LoaderDeviceStatus,
    kernel_size: u64,
    has_dtb: bool,
) -> anyhow::Result<()> {
    if has_dtb
        && !observed
            .boot_capabilities
            .as_ref()
            .is_some_and(|caps| caps.dtb)
    {
        anyhow::bail!("device does not support DTB boot payloads");
    }
    if let Some(caps) = &observed.boot_capabilities {
        anyhow::ensure!(
            kernel_size <= caps.max_kernel_bytes,
            "kernel exceeds device limit ({} > {} bytes)",
            kernel_size,
            caps.max_kernel_bytes
        );
    }
    Ok(())
}

pub(crate) struct BootArtifact {
    pub image: DeviceBootImage,
    body: reqwest::Body,
}

impl BootArtifact {
    pub fn snapshot(image: DeviceBootImage, bytes: &[u8]) -> Self {
        Self {
            image,
            body: bytes.to_vec().into(),
        }
    }

    /// Hash the opened file in bounded chunks and send from the same descriptor.
    pub async fn open(path: &Path, limit: u64) -> anyhow::Result<Self> {
        let meta = tokio::fs::metadata(path).await?;
        anyhow::ensure!(
            meta.is_file() && (1..=limit).contains(&meta.len()),
            "invalid boot artifact or size exceeds remaining limit"
        );
        let mut file = File::open(path).await?;
        let mut digest = Sha256::new();
        let mut buffer = vec![0; 256 * 1024];
        let mut size = 0;
        loop {
            let n = file.read(&mut buffer).await?;
            if n == 0 {
                break;
            }
            size += n as u64;
            anyhow::ensure!(size <= meta.len(), "artifact length changed while reading");
            digest.update(&buffer[..n]);
        }
        anyhow::ensure!(size == meta.len(), "artifact length changed while reading");
        file.rewind().await?;
        Ok(Self {
            image: DeviceBootImage {
                size,
                sha256: format!("{:x}", digest.finalize()),
            },
            body: file.into(),
        })
    }
}

pub(crate) struct AxloaderClient<'a>(pub &'a Client, pub &'a str);
impl AxloaderClient<'_> {
    pub fn http() -> reqwest::Result<Client> {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(300))
            .build()
    }
    pub fn grant(&self, epoch: &str, binding: &SerialBinding) -> RequestBuilder {
        device_request(self.0.post(format!("{}/api/v1/serial/continue", self.1)))
            .header("X-Boot-Epoch", epoch)
            .json(binding)
    }
    pub fn start(&self, epoch: &str, id: &str, binding: &str) -> RequestBuilder {
        device_request(
            self.0
                .post(format!("{}/api/v1/boot/jobs/{id}/start", self.1)),
        )
        .header("X-Boot-Epoch", epoch)
        .header("X-Serial-Binding", binding)
    }
    pub fn create(client: &Client, base: &str, epoch: &str, job: &DeviceBootJob) -> RequestBuilder {
        device_request(client.post(base))
            .header("X-Boot-Epoch", epoch)
            .json(job)
    }
    pub fn upload(
        client: &Client,
        base: &str,
        epoch: &str,
        id: &str,
        kind: &str,
        artifact: BootArtifact,
    ) -> RequestBuilder {
        device_request(client.put(format!("{base}/{id}/{kind}")))
            .header("X-Boot-Epoch", epoch)
            .header("X-Image-Sha256", artifact.image.sha256)
            .header("Content-Length", artifact.image.size)
            .body(artifact.body)
    }
}
pub(crate) async fn require_status(response: Response, expected: u16) -> anyhow::Result<()> {
    require_status_in(response, &[expected]).await
}

pub(crate) async fn get_device_status(
    client: &Client,
    endpoint: &str,
    timeout: Duration,
) -> anyhow::Result<LoaderDeviceStatus> {
    let response = client
        .get(format!("{endpoint}/api/v1/status"))
        .timeout(timeout)
        .send()
        .await?;
    parse_device_status(response).await
}

pub(crate) async fn parse_device_status(response: Response) -> anyhow::Result<LoaderDeviceStatus> {
    anyhow::ensure!(
        response
            .content_length()
            .is_none_or(|length| length <= MAX_DEVICE_ERROR_BODY_BYTES as u64),
        "invalid_device_response: device response too large"
    );
    let status = response.status();
    if !status.is_success() {
        return Err(anyhow::anyhow!(
            decode_device_failure(response).await.to_string()
        ));
    }
    let body = read_bounded_body(response).await.map_err(|error| {
        anyhow::anyhow!(
            "invalid_device_response: device HTTP {status} status body read failed: {error:#}"
        )
    })?;
    if body.truncated {
        return Err(anyhow::anyhow!(
            "invalid_device_response: device HTTP {status} status body truncated after {MAX_DEVICE_ERROR_BODY_BYTES} bytes; raw: {}",
            String::from_utf8_lossy(&body.bytes)
        ));
    }
    let status: LoaderDeviceStatus = serde_json::from_slice(&body.bytes).map_err(|error| {
        anyhow::anyhow!(
            "invalid_device_response: device HTTP {status} returned invalid status: {error}; body: {}",
            String::from_utf8_lossy(&body.bytes)
        )
    })?;
    validate_device_protocol_version(status.protocol_version)
        .map_err(|error| anyhow::anyhow!("{}: {}", error.code, error.message))?;
    Ok(status)
}

pub(crate) async fn require_status_in(response: Response, expected: &[u16]) -> anyhow::Result<()> {
    let status = response.status();
    if expected.contains(&status.as_u16()) {
        // The device may wait for the complete response to be acknowledged before
        // handoff. Dropping a body after its headers can instead reset that TCP flow.
        let _ = read_bounded_body(response).await;
        return Ok(());
    }
    Err(anyhow::anyhow!(
        decode_device_failure(response).await.to_string()
    ))
}

pub(crate) fn device_request(request: RequestBuilder) -> RequestBuilder {
    request.header(
        httpboot_protocol::DEVICE_PROTOCOL_VERSION_HEADER,
        device_protocol_version_header_value(),
    )
}

pub(crate) fn require_device_protocol(version: u16) -> anyhow::Result<()> {
    validate_device_protocol_version(version)
        .map_err(|error| anyhow::anyhow!("{}: {}", error.code, error.message))
}

#[derive(Debug)]
pub(crate) struct DeviceHttpFailure {
    pub status: StatusCode,
    pub error: DeviceOperationError,
}

impl std::fmt::Display for DeviceHttpFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "device HTTP {}: {}: {}",
            self.status, self.error.code, self.error.message
        )
    }
}

pub(crate) const MAX_DEVICE_ERROR_BODY_BYTES: usize = 8 * 1024;

pub(crate) struct BoundedBody {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

pub(crate) async fn read_bounded_body(mut response: Response) -> anyhow::Result<BoundedBody> {
    let mut body = Vec::new();
    let mut truncated = false;
    loop {
        let chunk = match response.chunk().await {
            Ok(chunk) => chunk,
            Err(error) => {
                anyhow::bail!(
                    "body read failed: {error:#}; raw: {}",
                    String::from_utf8_lossy(&body)
                );
            }
        };
        let Some(chunk) = chunk else {
            break;
        };
        let remaining = MAX_DEVICE_ERROR_BODY_BYTES.saturating_sub(body.len());
        if chunk.len() > remaining {
            body.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        body.extend_from_slice(&chunk);
    }
    Ok(BoundedBody {
        bytes: body,
        truncated,
    })
}

pub(crate) async fn decode_device_failure(response: Response) -> DeviceHttpFailure {
    let status = response.status();
    match read_bounded_body(response).await {
        Ok(body) => decode_device_error_body(status, &body.bytes, body.truncated),
        Err(error) => {
            invalid_device_failure(status, format!("response body read failed: {error:#}"))
        }
    }
}

pub(crate) fn decode_device_error_body(
    status: StatusCode,
    body: &[u8],
    truncated: bool,
) -> DeviceHttpFailure {
    if truncated {
        return invalid_device_failure(
            status,
            format!(
                "body truncated after {MAX_DEVICE_ERROR_BODY_BYTES} bytes; raw: {}",
                String::from_utf8_lossy(body)
            ),
        );
    }
    match decode_device_operation_error(body) {
        Ok(error) if !error.code.is_empty() && !error.message.is_empty() => {
            DeviceHttpFailure { status, error }
        }
        _ => invalid_device_failure(
            status,
            format!("raw body: {}", String::from_utf8_lossy(body)),
        ),
    }
}

pub(crate) fn invalid_device_failure(status: StatusCode, detail: String) -> DeviceHttpFailure {
    DeviceHttpFailure {
        status,
        error: DeviceOperationError {
            code: "invalid_device_response".into(),
            message: format!("device HTTP {status}: {detail}"),
        },
    }
}
