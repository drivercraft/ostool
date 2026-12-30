//! axloader v7 adapter using the same UART manager as registered boards.
use crate::{
    AppState,
    jobs::{Event, send},
};
use anyhow::{Context, anyhow, bail};
use axum::extract::ws::{Message, WebSocket};
use httpboot_protocol::{
    DEVICE_PROTOCOL_VERSION, DEVICE_PROTOCOL_VERSION_HEADER, DeviceBootJob, DeviceBootStatus,
    DeviceOperationError, LoaderDeviceStatus, SerialBinding, SerialBindingMode, SerialParameters,
    device_protocol_version_header_value, validate_device_protocol_version,
};
use ostool_core::{
    job::{Job, Phase},
    resource::ResourceId,
};
use ostool_serial::{BindError, BindRequest};
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Duration};
use tokio::time::timeout;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{Instant, sleep},
};

use crate::axloader_client::{
    AxloaderClient, BootArtifact, check_boot_capabilities, decode_device_failure,
    get_device_status, read_bounded_body,
};

const CLI_BIND_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub device: String,
    pub kernel: PathBuf,
    pub initramfs: Option<PathBuf>,
    pub cmdline: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    Run(Run),
    // Older local services ignore unknown Run fields. A distinct variant
    // makes them reject the request before granting serial or starting a job.
    RunWithDtb {
        run: Run,
        dtb: PathBuf,
    },
    /// Explicitly allow direct network boot without a serial tunnel.
    Continue {
        device: String,
    },
}

impl Request {
    pub fn run(run: Run, dtb: Option<PathBuf>) -> Self {
        match dtb {
            Some(dtb) => Self::RunWithDtb { run, dtb },
            None => Self::Run(run),
        }
    }
}

const MAX_BOOT_BYTES: u64 = 512 * 1024 * 1024;
async fn read_artifact(path: PathBuf, limit: u64) -> anyhow::Result<BootArtifact> {
    anyhow::ensure!(
        path.is_absolute(),
        "expected an absolute local artifact path"
    );
    BootArtifact::open(&path, limit).await
}

// During setup there is no input owner yet. A client close must suppress
// any subsequent grant, even if serial discovery completes concurrently.
async fn interrupted(socket: &mut WebSocket, cancel: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _=cancel.wait_for(|v|*v)=>return,
            incoming=socket.recv()=>match incoming {
                Some(Ok(Message::Ping(_)|Message::Pong(_)))=>{},
                _=>return,
            }
        }
    }
}
pub async fn run(state: &AppState, socket: &mut WebSocket) -> anyhow::Result<Option<i32>> {
    let Some(Ok(Message::Text(text))) = timeout(Duration::from_secs(5), socket.recv()).await?
    else {
        bail!("expected axloader request")
    };
    let command: Request = serde_json::from_str(&text)?;
    let device = match &command {
        Request::Run(run) | Request::RunWithDtb { run, .. } => &run.device,
        Request::Continue { device } => device,
    }
    .trim_end_matches('/')
    .to_string();
    let url = url::Url::parse(&device)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "expected a device HTTP(S) URL without credentials, query or fragment"
    );
    let client = AxloaderClient::http()?;
    let mut observed = fetch_status(&client, &device).await?;
    ensure_v7(&observed)?;
    let session = uuid::Uuid::new_v4().to_string();
    let mac = observed.mac_address;
    let (_, mut resources) = state
        .scheduler
        .acquire(
            session.clone(),
            vec![[ResourceId::Boot(mac.to_string())].into()],
            None,
        )
        .await?;
    let task = state.jobs.submit(session, "axloader")?;
    let mut cancel = task.subscribe_cancel();
    let mut cleanup = None;
    let result = async {
        if !task.running() {
            return Ok(());
        }
        resources.activate();
        execute(
            state,
            socket,
            &task,
            command,
            &client,
            &device,
            &mut observed,
            &mut cancel,
            &mut cleanup,
        )
        .await
    }
    .await;
    resources.releasing();
    if let Some(reason) = &cleanup {
        resources.quarantine(reason.clone())
    } else {
        resources.cleaned()
    }
    finish_job(&task, result, cleanup)
}

fn finish_job(
    task: &Job,
    result: anyhow::Result<()>,
    cleanup: Option<String>,
) -> anyhow::Result<Option<i32>> {
    let phase = if result.is_err() || cleanup.is_some() {
        Phase::Failed
    } else if *task.subscribe_cancel().borrow() {
        Phase::Canceled
    } else {
        Phase::Succeeded
    };
    task.finish(
        phase,
        None,
        result.as_ref().err().map(|e| format!("{e:#}")),
        cleanup.clone(),
    );
    if let Some(reason) = cleanup {
        result?;
        bail!("{reason}")
    }
    result?;
    anyhow::ensure!(phase != Phase::Canceled, "axloader job canceled");
    Ok(Some(0))
}

#[allow(clippy::too_many_arguments)]
async fn execute(
    state: &AppState,
    socket: &mut WebSocket,
    task: &Job,
    command: Request,
    client: &Client,
    device: &str,
    observed: &mut LoaderDeviceStatus,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
    cleanup: &mut Option<String>,
) -> anyhow::Result<()> {
    let mac = observed.mac_address;
    let serial = observed
        .serial
        .as_ref()
        .context("device did not report serial status")?;
    let mut binding = SerialBinding {
        serial_id: serial.serial_id.clone(),
        binding_id: format!("{:032x}", binding_nonce()),
        mode: SerialBindingMode::Direct,
    };
    let (run, dtb) = match command {
        Request::Run(run) => (run, None),
        Request::RunWithDtb { run, dtb } => (run, Some(dtb)),
        Request::Continue { .. } => {
            if let Some(current) = &serial.binding
                && current.mode == SerialBindingMode::Direct
                && current.serial_id == serial.serial_id
            {
                binding = current.clone();
            }
            tokio::select! {
                biased;
                _=interrupted(socket,cancel)=>{task.cancel();return Ok(())},
                result=grant(client, device, &observed.boot_epoch, &binding)=>result?,
            }
            send(socket,Event::Notice{message:format!("Direct network continue accepted (no serial tunnel)\nX-Boot-Epoch: {}\nX-Serial-Binding: {}",observed.boot_epoch,binding.binding_id)}).await?;
            return Ok(());
        }
    };
    let Run {
        kernel,
        initramfs,
        cmdline,
        ..
    } = run;
    let kernel = read_artifact(kernel, MAX_BOOT_BYTES).await?;
    let dtb = match dtb {
        Some(path) => {
            Some(read_artifact(path, httpboot_protocol::MAX_HTTP_BOOT_DTB_BYTES as u64).await?)
        }
        None => None,
    };
    let initramfs = match initramfs {
        Some(path) => Some(read_artifact(path, MAX_BOOT_BYTES - kernel.image.size).await?),
        None => None,
    };
    let manager = &state.serial_manager;
    let cli_deadline = Instant::now() + CLI_BIND_TIMEOUT;
    let mut generation = 0_u64;
    let owner = task.snapshot().id;
    let prepare = async {
        let selected = loop {
            anyhow::ensure!(mac == observed.mac_address, "axloader device changed");
            check_boot_capabilities(observed, kernel.image.size, dtb.is_some())?;

            let serial = observed
                .serial
                .as_ref()
                .context("device did not report serial status")?;
            if !serial.ready {
                if Instant::now() >= cli_deadline {
                    anyhow::bail!(
                        "automatic serial unavailable before deadline: {:?}",
                        serial.error
                    );
                }
                sleep(Duration::from_millis(250)).await;
                *observed = fetch_status(client, device).await?;
                ensure_v7(observed)?;
                continue;
            }
            let parameters = effective_parameters(serial.parameters);
            ostool_serial::validate_host_parameters(parameters)?;
            let binding = SerialBinding {
                serial_id: serial.serial_id.clone(),
                binding_id: format!("{:032x}", binding_nonce()),
                mode: SerialBindingMode::Bound,
            };
            generation = generation
                .checked_add(1)
                .context("serial binding generation exhausted")?;
            let remaining = cli_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("serial identity did not become available before deadline");
            }
            match manager
                .bind(BindRequest {
                    owner: owner.clone(),
                    generation,
                    mac_address: observed.mac_address,
                    boot_epoch: observed.boot_epoch.clone(),
                    serial_id: binding.serial_id.clone(),
                    parameters,
                    deadline: Instant::now() + remaining.min(Duration::from_secs(5)),
                })
                .await
            {
                Ok(lease) => break (binding, parameters, lease),
                Err(error) if retryable_bind_error(&error) => {
                    if Instant::now() >= cli_deadline {
                        anyhow::bail!("serial identity discovery failed before deadline: {error}");
                    }
                    sleep(Duration::from_millis(250)).await;
                    *observed = fetch_status(client, device).await?;
                    ensure_v7(observed)?;
                }
                Err(error) => return Err(error.into()),
            }
        };
        Ok::<_, anyhow::Error>(selected)
    };
    let (binding, parameters, mut lease) = tokio::select! {
        biased;
        _=interrupted(socket,cancel)=>{
            task.cancel();
            *cleanup=manager.wait_owner_released(&owner).await.err().map(|e|e.to_string());
            return Ok(())
        },
        result=prepare=>result?,
    };
    log::info!(
        "Serial identity verified on {} with {:?}",
        lease.locator().name,
        parameters
    );
    let granted = tokio::select! {
        biased;
        _=interrupted(socket,cancel)=>{task.cancel();None},
        result=grant(client, device, &observed.boot_epoch, &binding)=>Some(result),
    };
    if !matches!(granted, Some(Ok(()))) {
        drop(lease);
        *cleanup = manager
            .wait_owner_released(&owner)
            .await
            .err()
            .map(|e| e.to_string());
        return granted.unwrap_or(Ok(()));
    }
    lease.confirm();
    let job = DeviceBootJob {
        boot_id: format!("cli-{}", binding.binding_id),
        kernel: kernel.image.clone(),
        dtb: dtb.as_ref().map(|file| file.image.clone()),
        initramfs: initramfs.as_ref().map(|file| file.image.clone()),
        cmdline,
    };
    let base = format!("{device}/api/v1/boot/jobs");
    let (notice, mut notices) = tokio::sync::mpsc::channel(1);
    let mut cancel_pending = false;
    let boot = async {
        create_boot_job(
            client,
            &base,
            &observed.boot_epoch,
            &job,
            &mut cancel_pending,
        )
        .await?;
        let files = dtb
            .into_iter()
            .map(|file| ("dtb", file))
            .chain(std::iter::once(("kernel", kernel)))
            .chain(initramfs.map(|file| ("initramfs", file)));
        for (kind, file) in files {
            let response = AxloaderClient::upload(
                client,
                &base,
                &observed.boot_epoch,
                &job.boot_id,
                kind,
                file,
            )
            .send()
            .await?;
            ensure_device_success(response)
                .await
                .with_context(|| format!("failed to upload {kind}"))?;
        }
        // From this point the device may have started the kernel even if
        // the response never arrives. Never cancel an uncertain handoff.
        cancel_pending = false;
        match start_job(
            client,
            device,
            &observed.boot_epoch,
            &job.boot_id,
            &binding.binding_id,
        )
        .await?
        {
            StartOutcome::Accepted => {}
            StartOutcome::Unconfirmed(reason) => {
                let _ = notice
                    .send(format!(
                        "handoff result unconfirmed: {reason}; continuing serial observation"
                    ))
                    .await;
            }
        }
        std::future::pending::<anyhow::Result<()>>().await
    };
    let console = async {
        send(
            socket,
            Event::Started {
                id: task.snapshot().id,
            },
        )
        .await?;
        let mut bytes = [0; 4096];
        loop {
            tokio::select! {
                result=lease.read(&mut bytes)=>{
                    let n=result?;
                    anyhow::ensure!(n>0,"serial closed");
                    task.output(&bytes[..n]);
                    let mut frame=vec![1];
                    frame.extend_from_slice(&bytes[..n]);
                    timeout(Duration::from_secs(5),socket.send(Message::Binary(frame.into()))).await??;
                }
                Some(message)=notices.recv()=>send(socket,Event::Notice{message}).await?,
                input=socket.recv()=>match input.transpose()?{
                    Some(Message::Binary(input))=>{
                        timeout(Duration::from_secs(1),async{lease.write_all(&input).await?;lease.flush().await}).await??;
                        send(socket,Event::Flushed).await?;
                    }
                    Some(Message::Ping(_)|Message::Pong(_))=>{}
                    _=>{task.cancel();return Ok(())}
                }
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = cancel.wait_for(|v| *v) => Ok(()),
        result = console => result,
        result = boot => result,
    };
    drop(lease);
    // Dropping the upload future only closes TCP. Explicit cancellation
    // releases the device's single job slot and restores the firmware DTB.
    let cancellation = if cancel_pending {
        cancel_upload(client, &base, &observed.boot_epoch, &job.boot_id).await
    } else {
        Ok(())
    };
    let release_result = manager.wait_owner_released(&owner).await;
    // Revocation is best effort: after handoff this endpoint no longer exists.
    let _ = client
        .delete(format!(
            "{device}/api/v1/serial/bindings/{}",
            binding.binding_id
        ))
        .header("X-Boot-Epoch", &observed.boot_epoch)
        .header(
            DEVICE_PROTOCOL_VERSION_HEADER,
            device_protocol_version_header_value(),
        )
        .timeout(Duration::from_secs(2))
        .send()
        .await;
    *cleanup = release_result.err().map(|e| e.to_string());
    if let Err(error) = cancellation {
        let reason = format!(
            "failed to cancel axloader upload {}: {error:#}",
            job.boot_id
        );
        return match result {
            Ok(()) => Err(anyhow!(reason)),
            Err(original) => Err(original.context(reason)),
        };
    }
    result
}

async fn cancel_upload(client: &Client, base: &str, epoch: &str, id: &str) -> anyhow::Result<()> {
    let response = crate::axloader_client::device_request(client.delete(format!("{base}/{id}")))
        .header("X-Boot-Epoch", epoch)
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    crate::axloader_client::require_status_in(response, &[204, 404]).await
}

async fn fetch_status(client: &Client, device: &str) -> anyhow::Result<LoaderDeviceStatus> {
    get_device_status(client, device, Duration::from_secs(5)).await
}

fn ensure_v7(status: &LoaderDeviceStatus) -> anyhow::Result<()> {
    validate_device_protocol_version(status.protocol_version).map_err(Into::into)
}

fn effective_parameters(reported: Option<SerialParameters>) -> SerialParameters {
    reported.unwrap_or_default()
}

fn retryable_bind_error(error: &BindError) -> bool {
    matches!(
        error,
        BindError::Timeout | BindError::DiscoveryFailed(_) | BindError::Busy | BindError::Io(_)
    )
}

async fn create_boot_job(
    client: &Client,
    base: &str,
    epoch: &str,
    job: &DeviceBootJob,
    cancel_pending: &mut bool,
) -> anyhow::Result<()> {
    // The loader can commit the job before we receive its response. A DELETE
    // for our unique ID and epoch is also safe when the POST never arrived.
    *cancel_pending = true;
    let response = AxloaderClient::create(client, base, epoch, job)
        .send()
        .await
        .map_err(|error| anyhow!("boot job create result unconfirmed: {error}"))?;
    if response.status().is_client_error() {
        *cancel_pending = false;
    }
    let response = ensure_device_success(response).await?;
    let body = read_bounded_body(response).await?;
    anyhow::ensure!(
        !body.truncated,
        "invalid_device_response: truncated boot job status"
    );
    let status: DeviceBootStatus = serde_json::from_slice(&body.bytes)
        .context("invalid_device_response: failed to decode boot job status")?;
    *cancel_pending = status.boot_id == job.boot_id;
    validate_created_status(&status, &job.boot_id)
}

#[cfg(test)]
mod tests {
    use super::{
        StartObservation, StartOutcome, classify_start_status, create_boot_job,
        effective_parameters, ensure_v7, start_job,
    };
    use httpboot_protocol::{
        DEVICE_PROTOCOL_VERSION, DeviceBootImage, DeviceBootJob, DeviceBootStatus,
        DeviceOperationError, LoaderDeviceStatus, MacAddress, SerialFlowControl, SerialParity,
        SerialStopBits,
    };
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        sync::oneshot,
    };

    #[tokio::test]
    async fn boot_artifacts_respect_the_remaining_size_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kernel");
        tokio::fs::write(&path, b"kernel").await.unwrap();
        let file = super::read_artifact(path.clone(), 6).await.unwrap();
        assert_eq!(file.image.size, 6);
        assert!(super::read_artifact(path, 5).await.is_err());
        assert!(super::read_artifact("relative".into(), 6).await.is_err());
    }

    #[test]
    fn dtb_request_cannot_be_mistaken_for_a_plain_run_by_an_old_service() {
        // The original service ignores additional fields inside Run.
        #[derive(serde::Deserialize)]
        enum Legacy {
            Run {
                device: String,
                kernel: std::path::PathBuf,
            },
        }
        let make_request = |dtb| {
            super::Request::run(
                super::Run {
                    device: "http://board".into(),
                    kernel: "/kernel".into(),
                    initramfs: None,
                    cmdline: None,
                },
                dtb,
            )
        };
        let plain = serde_json::to_value(make_request(None)).unwrap();
        let Legacy::Run { device, kernel } = serde_json::from_value(plain).unwrap();
        assert_eq!(device, "http://board");
        assert_eq!(kernel, std::path::Path::new("/kernel"));

        let request = serde_json::to_value(make_request(Some("/board.dtb".into()))).unwrap();
        assert!(serde_json::from_value::<Legacy>(request.clone()).is_err());
        let decoded = serde_json::from_value::<super::Request>(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), request);
    }

    #[test]
    fn canceled_axloader_never_reports_success_to_the_client() {
        let job = ostool_core::job::Jobs::default()
            .submit("session".into(), "axloader")
            .unwrap();
        assert!(job.running());
        job.cancel();
        let exit = super::finish_job(&job, Ok(()), None);
        assert_eq!(job.snapshot().phase, super::Phase::Canceled);
        assert!(exit.is_err(), "canceled attachment reported {exit:?}");
    }

    #[test]
    fn missing_firmware_parameters_use_protocol_defaults() {
        let parameters = effective_parameters(None);
        assert_eq!(parameters.baud_rate, 115_200);
        assert_eq!(parameters.data_bits, 8);
        assert_eq!(parameters.parity, SerialParity::None);
        assert_eq!(parameters.stop_bits, SerialStopBits::One);
        assert_eq!(parameters.flow_control, SerialFlowControl::None);
    }

    fn status(
        protocol_version: u16,
        epoch: &str,
        boot: Option<DeviceBootStatus>,
    ) -> LoaderDeviceStatus {
        LoaderDeviceStatus {
            protocol_version,
            boot_epoch: epoch.into(),
            mac_address: MacAddress::ZERO,
            current_mac_address: MacAddress::ZERO,
            arch: "future-isa".into(),
            loader_version: "axloader".into(),
            hardware: Default::default(),
            boot,
            ota: None,
            serial: None,
            boot_capabilities: None,
        }
    }

    #[test]
    fn start_recovery_only_accepts_the_same_ready_epoch_and_job() {
        let ready = DeviceBootStatus {
            boot_id: "boot-1".into(),
            phase: "ready".into(),
            kernel_received: true,
            initramfs_received: false,
            dtb_received: true,
            last_error: None,
        };
        assert_eq!(
            classify_start_status(
                &status(DEVICE_PROTOCOL_VERSION, "epoch-1", Some(ready.clone())),
                "epoch-1",
                "boot-1"
            ),
            StartObservation::Ready
        );
        assert!(matches!(
            classify_start_status(
                &status(DEVICE_PROTOCOL_VERSION, "epoch-2", Some(ready.clone())),
                "epoch-1",
                "boot-1"
            ),
            StartObservation::Unconfirmed(_)
        ));
        assert!(matches!(
            classify_start_status(
                &status(DEVICE_PROTOCOL_VERSION, "epoch-1", Some(ready)),
                "epoch-1",
                "other-boot"
            ),
            StartObservation::Unconfirmed(_)
        ));

        let failure = DeviceOperationError::new("invalid_elf", "bad machine");
        let failed = DeviceBootStatus {
            boot_id: "boot-1".into(),
            phase: "failed".into(),
            kernel_received: false,
            initramfs_received: false,
            dtb_received: true,
            last_error: Some(failure.clone()),
        };
        assert_eq!(
            classify_start_status(
                &status(DEVICE_PROTOCOL_VERSION, "epoch-1", Some(failed)),
                "epoch-1",
                "boot-1"
            ),
            StartObservation::Failed(failure)
        );
    }

    #[test]
    fn status_gate_rejects_non_v7_devices() {
        assert!(ensure_v7(&status(DEVICE_PROTOCOL_VERSION, "epoch", None)).is_ok());
        let error = ensure_v7(&status(6, "epoch", None)).unwrap_err();
        assert!(error.to_string().contains("unsupported_protocol"));
    }

    async fn read_headers(socket: &mut tokio::net::TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 1024];
        loop {
            let read = socket.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0);
            bytes.extend_from_slice(&buffer[..read]);
            if bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                return String::from_utf8(bytes).unwrap().to_ascii_lowercase();
            }
        }
    }

    async fn respond(socket: &mut tokio::net::TcpStream, status: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    }

    async fn respond_truncated(socket: &mut tokio::net::TcpStream, status: &str) {
        let response =
            format!("HTTP/1.1 {status}\r\ncontent-length: 2\r\nconnection: close\r\n\r\nx");
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn uncertain_start_queries_same_job_and_retries_ready_job_once() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (abort_tx, abort_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut first_start, _) = listener.accept().await.unwrap();
            let request = read_headers(&mut first_start).await;
            assert!(request.starts_with("post /api/v1/boot/jobs/boot-1/start "));
            assert!(request.contains("x-axloader-protocol-version: 7\r\n"));
            respond_truncated(&mut first_start, "202 Accepted").await;

            let (mut status_socket, _) = tokio::select! {
                accepted = listener.accept() => accepted.unwrap(),
                _ = abort_rx => panic!("truncated start body must enter recovery"),
            };
            let request = read_headers(&mut status_socket).await;
            assert!(request.starts_with("get /api/v1/status "));
            respond(
                &mut status_socket,
                "200 OK",
                r#"{"protocol_version":7,"boot_epoch":"epoch-1","mac_address":"02:00:00:00:00:01","current_mac_address":"02:00:00:00:00:01","arch":"future-isa","loader_version":"axloader","hardware":{},"boot":{"boot_id":"boot-1","phase":"ready","kernel_received":true,"initramfs_received":false,"dtb_received":true,"last_error":null},"ota":null}"#,
            )
            .await;

            let (mut retry, _) = listener.accept().await.unwrap();
            let request = read_headers(&mut retry).await;
            assert!(request.starts_with("post /api/v1/boot/jobs/boot-1/start "));
            assert!(request.contains("x-axloader-protocol-version: 7\r\n"));
            respond(&mut retry, "202 Accepted", "").await;
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let outcome = start_job(
            &client,
            &format!("http://{address}"),
            "epoch-1",
            "boot-1",
            &"a".repeat(32),
        )
        .await
        .unwrap();
        let _ = abort_tx.send(());
        assert_eq!(outcome, StartOutcome::Accepted);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn changed_epoch_during_start_recovery_returns_unconfirmed_without_retry() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (done_tx, done_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut start, _) = listener.accept().await.unwrap();
            read_headers(&mut start).await;
            respond(
                &mut start,
                "500 Internal Server Error",
                r#"{"code":"temporary","message":"response lost"}"#,
            )
            .await;

            let (mut status_socket, _) = listener.accept().await.unwrap();
            read_headers(&mut status_socket).await;
            respond(
                &mut status_socket,
                "200 OK",
                r#"{"protocol_version":7,"boot_epoch":"epoch-2","mac_address":"02:00:00:00:00:01","current_mac_address":"02:00:00:00:00:01","arch":"future-isa","loader_version":"axloader","hardware":{},"boot":null,"ota":null}"#,
            )
            .await;
            tokio::select! {
                _ = listener.accept() => panic!("changed epoch must not retry start"),
                _ = done_rx => {}
            }
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let outcome = start_job(
            &client,
            &format!("http://{address}"),
            "epoch-1",
            "boot-1",
            &"a".repeat(32),
        )
        .await
        .unwrap();
        assert!(matches!(outcome, StartOutcome::Unconfirmed(_)));
        done_tx.send(()).unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn second_uncertain_start_returns_unconfirmed_without_more_retries() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (done_tx, done_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            for attempt in 0..2 {
                let (mut start, _) = listener.accept().await.unwrap();
                read_headers(&mut start).await;
                respond_truncated(&mut start, "202 Accepted").await;
                if attempt == 0 {
                    let (mut status_socket, _) = listener.accept().await.unwrap();
                    read_headers(&mut status_socket).await;
                    respond(
                        &mut status_socket,
                        "200 OK",
                        r#"{"protocol_version":7,"boot_epoch":"epoch-1","mac_address":"02:00:00:00:00:01","current_mac_address":"02:00:00:00:00:01","arch":"future-isa","loader_version":"axloader","hardware":{},"boot":{"boot_id":"boot-1","phase":"ready","kernel_received":true,"initramfs_received":false,"dtb_received":true,"last_error":null},"ota":null}"#,
                    )
                    .await;
                }
            }
            tokio::select! {
                _ = listener.accept() => panic!("a second uncertain retry must not trigger another request"),
                _ = done_rx => {}
            }
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let outcome = start_job(
            &client,
            &format!("http://{address}"),
            "epoch-1",
            "boot-1",
            &"a".repeat(32),
        )
        .await
        .unwrap();
        assert!(matches!(outcome, StartOutcome::Unconfirmed(_)));
        done_tx.send(()).unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn explicit_start_failure_is_terminal_and_keeps_code_and_message() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_headers(&mut socket).await;
            assert!(request.starts_with("post /api/v1/boot/jobs/boot-1/start "));
            assert!(request.contains("x-axloader-protocol-version: 7\r\n"));
            respond(
                &mut socket,
                "422 Unprocessable Entity",
                r#"{"code":"elf_machine_mismatch","message":"actual 51966 expected 258"}"#,
            )
            .await;
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let error = start_job(
            &client,
            &format!("http://{address}"),
            "epoch-1",
            "boot-1",
            &"a".repeat(32),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("elf_machine_mismatch"), "{error}");
        assert!(error.contains("actual 51966 expected 258"), "{error}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn create_status_real_http_covers_failed_receiving_and_id_mismatch() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (done_tx, done_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            for body in [
                r#"{"boot_id":"boot-1","phase":"failed","kernel_received":false,"initramfs_received":false,"dtb_received":true,"last_error":{"code":"invalid_elf","message":"bad machine"}}"#,
                r#"{"boot_id":"boot-1","phase":"receiving","kernel_received":false,"initramfs_received":false,"dtb_received":true,"last_error":null}"#,
                r#"{"boot_id":"other-boot","phase":"receiving","kernel_received":false,"initramfs_received":false,"dtb_received":true,"last_error":null}"#,
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_headers(&mut socket).await;
                assert!(request.starts_with("post /api/v1/boot/jobs "));
                assert!(request.contains("x-axloader-protocol-version: 7\r\n"));
                respond(&mut socket, "200 OK", body).await;
            }
            tokio::select! {
                _ = listener.accept() => panic!("create status checks must not issue another request"),
                _ = done_rx => {}
            }
        });

        let job = DeviceBootJob {
            boot_id: "boot-1".into(),
            kernel: DeviceBootImage {
                size: 1,
                sha256: "00".repeat(32),
            },
            initramfs: None,
            dtb: None,
            cmdline: None,
        };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut cancel_pending = false;
        let error = create_boot_job(
            &client,
            &format!("http://{address}/api/v1/boot/jobs"),
            "epoch-1",
            &job,
            &mut cancel_pending,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(cancel_pending);
        assert!(error.contains("invalid_elf"), "{error}");
        assert!(error.contains("bad machine"), "{error}");
        create_boot_job(
            &client,
            &format!("http://{address}/api/v1/boot/jobs"),
            "epoch-1",
            &job,
            &mut cancel_pending,
        )
        .await
        .unwrap();
        assert!(cancel_pending);
        let error = create_boot_job(
            &client,
            &format!("http://{address}/api/v1/boot/jobs"),
            "epoch-1",
            &job,
            &mut cancel_pending,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(!cancel_pending);
        assert!(error.contains("invalid_device_response"), "{error}");
        done_tx.send(()).unwrap();
        server.await.unwrap();
    }
}
fn binding_nonce() -> u128 {
    // A process-local token is a correlation identifier, not an authentication secret.
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock before epoch")
        .as_nanos();
    time ^ ((std::process::id() as u128) << 64) ^ SEQUENCE.fetch_add(1, Ordering::Relaxed) as u128
}
async fn grant(
    client: &Client,
    device: &str,
    epoch: &str,
    binding: &SerialBinding,
) -> anyhow::Result<()> {
    let response = AxloaderClient(client, device)
        .grant(epoch, binding)
        .send()
        .await?;
    ensure_device_success(response).await?;
    Ok(())
}

#[derive(Debug)]
enum StartAttempt {
    Accepted,
    Rejected(anyhow::Error),
    Uncertain(String),
}

#[derive(Debug, PartialEq, Eq)]
enum StartObservation {
    Ready,
    Failed(DeviceOperationError),
    Unconfirmed(String),
}

#[derive(Debug, PartialEq, Eq)]
enum StartOutcome {
    Accepted,
    Unconfirmed(String),
}

async fn start_job(
    client: &Client,
    device: &str,
    epoch: &str,
    boot_id: &str,
    binding_id: &str,
) -> anyhow::Result<StartOutcome> {
    match perform_start(client, device, epoch, boot_id, binding_id).await {
        StartAttempt::Accepted => Ok(StartOutcome::Accepted),
        StartAttempt::Rejected(error) => Err(error),
        StartAttempt::Uncertain(reason) => {
            let observation = observe_start(client, device, epoch, boot_id).await;
            match observation {
                StartObservation::Ready => {
                    match perform_start(client, device, epoch, boot_id, binding_id).await {
                        StartAttempt::Accepted => Ok(StartOutcome::Accepted),
                        StartAttempt::Rejected(error) => Err(error),
                        StartAttempt::Uncertain(retry) => Ok(StartOutcome::Unconfirmed(format!(
                            "{reason}; retry: {retry}"
                        ))),
                    }
                }
                StartObservation::Failed(error) => Err(device_operation_failure(&error)),
                StartObservation::Unconfirmed(status) => Ok(StartOutcome::Unconfirmed(format!(
                    "{reason}; status query: {status}"
                ))),
            }
        }
    }
}

async fn perform_start(
    client: &Client,
    device: &str,
    epoch: &str,
    boot_id: &str,
    binding_id: &str,
) -> StartAttempt {
    let response = AxloaderClient(client, device)
        .start(epoch, boot_id, binding_id)
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) => return StartAttempt::Uncertain(error.to_string()),
    };
    if response.status().is_success() {
        return match read_bounded_body(response).await {
            Ok(body) if body.truncated => {
                StartAttempt::Uncertain("truncated start response".into())
            }
            Ok(_) => StartAttempt::Accepted,
            Err(error) => StartAttempt::Uncertain(error.to_string()),
        };
    }
    let status = response.status();
    let error = device_response_error(response).await;
    if status.is_server_error() {
        StartAttempt::Uncertain(format!("{error:#}"))
    } else {
        StartAttempt::Rejected(error)
    }
}

async fn observe_start(
    client: &Client,
    device: &str,
    epoch: &str,
    boot_id: &str,
) -> StartObservation {
    let status = match fetch_status(client, device).await {
        Ok(status) => status,
        Err(error) => return StartObservation::Unconfirmed(format!("{error:#}")),
    };
    classify_start_status(&status, epoch, boot_id)
}

fn classify_start_status(
    status: &LoaderDeviceStatus,
    epoch: &str,
    boot_id: &str,
) -> StartObservation {
    if status.protocol_version != DEVICE_PROTOCOL_VERSION {
        return StartObservation::Unconfirmed(format!(
            "device protocol changed to {}",
            status.protocol_version
        ));
    }
    if status.boot_epoch != epoch {
        return StartObservation::Unconfirmed(format!(
            "boot epoch changed from {epoch} to {}",
            status.boot_epoch
        ));
    }
    let Some(boot) = status.boot.as_ref() else {
        return StartObservation::Unconfirmed(format!("boot job {boot_id} is unavailable"));
    };
    if boot.boot_id != boot_id {
        return StartObservation::Unconfirmed(format!(
            "device reports boot job {} instead of {boot_id}",
            boot.boot_id
        ));
    }
    match boot.phase.as_str() {
        "ready" => StartObservation::Ready,
        "failed" => StartObservation::Failed(boot.last_error.clone().unwrap_or_else(|| {
            DeviceOperationError::new(
                "invalid_device_response",
                "failed boot job did not include last_error",
            )
        })),
        phase => StartObservation::Unconfirmed(format!("boot job {boot_id} is {phase}")),
    }
}

async fn ensure_device_success(response: Response) -> anyhow::Result<Response> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(device_response_error(response).await)
    }
}

async fn device_response_error(response: Response) -> anyhow::Error {
    anyhow!(decode_device_failure(response).await.to_string())
}

fn device_operation_failure(error: &DeviceOperationError) -> anyhow::Error {
    anyhow!("axloader boot failed ({}): {}", error.code, error.message)
}

fn validate_created_status(status: &DeviceBootStatus, boot_id: &str) -> anyhow::Result<()> {
    if status.boot_id != boot_id {
        bail!(
            "invalid_device_response: boot job create returned {} instead of {boot_id}",
            status.boot_id
        );
    }
    if status.phase == "failed" {
        let error = status.last_error.clone().unwrap_or_else(|| {
            DeviceOperationError::new(
                "invalid_device_response",
                "failed boot job did not include last_error",
            )
        });
        return Err(device_operation_failure(&error));
    }
    Ok(())
}
