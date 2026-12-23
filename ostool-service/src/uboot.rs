//! Negotiation and YMODEM run next to the UART. The build client creates the
//! FIT after receiving target addresses. No host path crosses the wire.
use anyhow::{Context, anyhow, ensure};
use log::info;
use ostool_core::output_matcher::{FailStreamMatcher, compile_fail_regexes};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio_util::compat::{
    FuturesAsyncReadCompatExt, FuturesAsyncWriteCompatExt, TokioAsyncReadCompatExt,
    TokioAsyncWriteCompatExt,
};
use uboot_shell::UbootShell;

pub mod session;
mod transfer;
pub use transfer::{NetworkBoot, boot_fit};

const MAX_CONTROL: usize = 64 * 1024;
const MAX_FIT: u64 = 512 * 1024 * 1024;
const CHUNK: usize = 32 * 1024;
#[derive(Serialize, Deserialize, Default)]
pub struct Plan {
    pub steps: Vec<ostool_core::shell_check::ShellCheckStep>,
    pub fail_regex: Vec<String>,
    pub timeout: Option<u64>,
    pub commands: Option<Vec<String>>,
    pub cmdline: Option<String>,
    pub server_ip: Option<String>,
    pub netmask: Option<String>,
    pub gateway_ip: Option<String>,
    pub board_ip: Option<String>,
    pub static_ip: bool,
    pub kernel_load_addr: Option<u64>,
    pub fit_load_addr: Option<u64>,
}
#[derive(Serialize, Deserialize)]
pub struct Addresses {
    pub kernel_entry: u64,
    pub fit_loadaddr: u64,
    pub fdt_load_addr: Option<u64>,
    /// Compatibility field for older clients. Indicates configuration only.
    pub net_ok: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Transfer {
    pub builtin_tftp: bool,
    pub bootm_arg: Option<u64>,
    pub bootfile: Option<String>,
}

// Keep the address fields flat so clients can detect an older UART service
// before handing it an image that it would boot without verification.
#[derive(Serialize, Deserialize)]
pub struct CheckedAddresses {
    #[serde(flatten)]
    pub addresses: Addresses,
    #[serde(default)]
    pub checked_transfer: bool,
}

#[derive(Serialize, Deserialize)]
pub struct CheckedTransfer {
    #[serde(flatten)]
    pub transfer: Transfer,
    pub fit_size: u64,
}

#[derive(Serialize, Deserialize)]
enum TransferReply {
    Upload,
    Ready,
}

/// Let the service request the FIT once, either for a local transfer or
/// when external TFTP proved unavailable before receiving any data.
pub async fn transfer_fit(
    tx: &mut (impl AsyncWrite + Unpin),
    rx: &mut (impl AsyncRead + Unpin),
    request: &CheckedTransfer,
    path: &Path,
) -> anyhow::Result<()> {
    send(tx, request).await?;
    if matches!(receive(rx).await?, TransferReply::Upload) {
        upload(tx, rx, path).await?;
        ensure!(
            matches!(receive(rx).await?, TransferReply::Ready),
            "duplicate FIT upload request"
        );
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub enum CheckResponse {
    Output(Vec<u8>),
    Finished(Result<(), String>),
}

pub async fn send(
    writer: &mut (impl AsyncWrite + Unpin),
    msg: &impl Serialize,
) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec(msg)?;
    ensure!(bytes.len() <= MAX_CONTROL, "U-Boot control frame too large");
    writer.write_u32(bytes.len() as u32).await?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}
pub async fn receive<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<T> {
    let size = reader
        .read_u32()
        .await
        .context("U-Boot service closed before reply")? as usize;
    ensure!(size <= MAX_CONTROL, "invalid U-Boot control frame");
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn upload(
    tx: &mut (impl AsyncWrite + Unpin),
    rx: &mut (impl AsyncRead + Unpin),
    path: &Path,
) -> anyhow::Result<()> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut remaining = file.metadata().await?.len();
    ensure!(
        (1..=MAX_FIT).contains(&remaining),
        "FIT exceeds serial transfer limit"
    );
    tx.write_u64(remaining).await?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; CHUNK];
    while remaining != 0 {
        let n = CHUNK.min(remaining as usize);
        file.read_exact(&mut buf[..n]).await?;
        hash.update(&buf[..n]);
        tx.write_all(&buf[..n]).await?;
        tx.flush().await?;
        remaining -= n as u64;
        ensure!(
            rx.read_u64().await? == remaining,
            "invalid FIT acknowledgement"
        );
    }
    tx.write_all(&hash.finalize()).await?;
    tx.flush().await?;
    Ok(())
}
async fn download(wire: &mut DuplexStream, path: &Path, expected: u64) -> anyhow::Result<()> {
    let mut remaining = wire.read_u64().await?;
    ensure!((1..=MAX_FIT).contains(&remaining), "invalid FIT length");
    ensure!(remaining == expected, "uploaded FIT size mismatch");
    let mut file = tokio::fs::File::create_new(path).await?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; CHUNK];
    while remaining != 0 {
        let n = CHUNK.min(remaining as usize);
        wire.read_exact(&mut buf[..n]).await?;
        file.write_all(&buf[..n]).await?;
        hash.update(&buf[..n]);
        remaining -= n as u64;
        wire.write_u64(remaining).await?;
    }
    file.flush().await?;
    let mut digest = [0; 32];
    wire.read_exact(&mut digest).await?;
    ensure!(hash.finalize()[..] == digest, "FIT digest mismatch");
    Ok(())
}

/// Keep a dead serial console from holding a board runner forever when no
/// positive U-Boot timeout is configured.
const DEFAULT_UBOOT_SHELL_TIMEOUT: Duration = Duration::from_secs(300);

pub fn quote_uboot_bootargs(cmdline: &str) -> anyhow::Result<String> {
    anyhow::ensure!(
        !cmdline.contains('\''),
        "U-Boot bootargs cannot contain single quotes"
    );
    Ok(format!("'{cmdline}'"))
}

pub async fn new_uboot_shell<Tx, Rx>(
    tx: Tx,
    rx: Rx,
    timeout: Duration,
) -> anyhow::Result<UbootShell>
where
    Tx: futures::io::AsyncWrite + Send + Unpin + 'static,
    Rx: futures::io::AsyncRead + Send + Unpin + 'static,
{
    tokio::time::timeout(timeout, UbootShell::new(tx, rx))
        .await
        .with_context(|| format!("timed out waiting for U-Boot shell after {timeout:?}"))?
        .context("failed to initialize U-Boot shell")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkBootRequest {
    pub bootfile: String,
    pub bootcmd: String,
}

/// Legacy command builder. Its combined command cannot verify the transfer.
#[deprecated(note = "use NetworkBoot::download and boot_fit for checked transfers")]
pub fn build_network_boot_request(
    static_ip: bool,
    net_ok: bool,
    network_transfer_ready: bool,
    fitname: &str,
    bootm_arg: Option<u64>,
) -> Option<NetworkBootRequest> {
    if !network_transfer_ready {
        return None;
    }

    if static_ip {
        return Some(NetworkBootRequest {
            bootfile: fitname.to_string(),
            bootcmd: format!("tftp {fitname} && {}", bootm_command(bootm_arg)),
        });
    }

    if net_ok {
        return Some(NetworkBootRequest {
            bootfile: fitname.to_string(),
            bootcmd: format!("dhcp {fitname} && {}", bootm_command(bootm_arg)),
        });
    }

    None
}

fn bootm_command(bootm_arg: Option<u64>) -> String {
    if let Some(addr) = bootm_arg {
        format!("bootm {addr:#x}")
    } else {
        "bootm".to_string()
    }
}

fn check_transfer_output(matcher: &mut FailStreamMatcher, chunk: &str) -> std::io::Result<()> {
    for byte in chunk.bytes() {
        if let Some(matched) = matcher.observe_byte(byte) {
            return Err(std::io::Error::other(matched.into_error()));
        }
    }
    Ok(())
}

async fn receive_fit(wire: &mut DuplexStream, path: &Path, size: u64) -> anyhow::Result<()> {
    ensure!((1..=MAX_FIT).contains(&size), "invalid FIT length");
    send(wire, &TransferReply::Upload).await?;
    download(wire, path, size).await
}

pub async fn serve<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    serial: &mut S,
    mut wire: DuplexStream,
    job: &ostool_core::job::Job,
    allow_tftp: bool,
) -> anyhow::Result<()> {
    let (mut bridge, io) = tokio::io::duplex(256 * 1024);
    let (rx, tx) = tokio::io::split(io);
    let (tx, rx) = (tx.compat_write(), rx.compat());
    let driver = async {
        let runtime: Plan =
            tokio::time::timeout(Duration::from_secs(90), receive(&mut wire)).await??;
        let mut checks = crate::jobs::Checks::new(&runtime.steps, &runtime.fail_regex, "U-Boot")?;
        let checked = !runtime.steps.is_empty();
        if checked {
            job.begin_check();
        }
        let setup = async {
            let network = NetworkBoot::from_plan(&runtime)?;
            let shell_timeout = runtime
                .timeout
                .filter(|v| *v > 0)
                .map(Duration::from_secs)
                .unwrap_or(DEFAULT_UBOOT_SHELL_TIMEOUT);
            info!("Waiting for U-Boot shell response (timeout: {shell_timeout:?})...");
            let mut uboot = new_uboot_shell(tx, rx, shell_timeout).await?;
            if let Some(ref cmds) = runtime.commands
                && !cmds.is_empty()
            {
                uboot.set_env("autoload", "yes").await?;
                for cmd in cmds.iter() {
                    info!("Running U-Boot command: {cmd}");
                    uboot.cmd(cmd).await?;
                }
            }

            let mut fdt_load_addr = None;
            if let Ok(addr) = uboot.env_int("fdt_addr_r").await {
                fdt_load_addr = Some(addr as u64);
            }

            let _ramfs_load_addr = uboot.env_int("ramdisk_addr_r").await.ok();

            let kernel_entry = if let Some(entry) = runtime.kernel_load_addr {
                info!("Using configured kernel load address: {entry:#x}");
                entry
            } else if let Ok(entry) = uboot.env_int("kernel_addr_r").await {
                info!("Using $kernel_addr_r as kernel entry: {entry:#x}");
                entry as u64
            } else if let Ok(entry) = uboot.env_int("loadaddr").await {
                info!("Using $loadaddr as kernel entry: {entry:#x}");
                entry as u64
            } else {
                return Err(anyhow!("Cannot determine kernel entry address"));
            };

            let mut fit_loadaddr = if let Ok(addr) = uboot.env_int("kernel_comp_addr_r").await {
                info!("image load to kernel_comp_addr_r: {addr:#x}");
                addr as u64
            } else if let Ok(addr) = uboot.env_int("kernel_addr_c").await {
                info!("image load to kernel_addr_c: {addr:#x}");
                addr as u64
            } else {
                let addr = kernel_entry
                    .checked_add(0x02000000)
                    .context("FIT address overflow")?
                    & 0xffff_ffff_ff00_0000;
                info!("No kernel_comp_addr_r or kernel_addr_c, use calculated address: {addr:#x}");
                addr
            };

            if let Some(fit_load_addr_int) = runtime.fit_load_addr {
                fit_loadaddr = fit_load_addr_int;
            }

            uboot
                .set_env("loadaddr", format!("{fit_loadaddr:#x}"))
                .await?;

            send(
                &mut wire,
                &CheckedAddresses {
                    addresses: Addresses {
                        kernel_entry,
                        fit_loadaddr,
                        fdt_load_addr,
                        net_ok: network.is_some(),
                    },
                    checked_transfer: true,
                },
            )
            .await?;
            let CheckedTransfer { transfer, fit_size } = receive(&mut wire).await?;
            ensure!(fit_size > 0, "empty FIT image");
            let patterns = compile_fail_regexes(&runtime.fail_regex)?;
            let mut staged = None;
            let mut bootfile = transfer.bootfile;
            let mut listener = None;
            if transfer.builtin_tftp && bootfile.is_some() {
                ensure!(allow_tftp, "local TFTP was not reserved");
                let ip = network.as_ref().context("missing TFTP interface")?.server;
                let socket = tokio::net::UdpSocket::bind((ip, 69))
                    .await
                    .context("bind local TFTP UDP 69 or configure net.tftp_dir")?;
                let dir = tempfile::tempdir()?;
                let name = format!("{}.fit", uuid::Uuid::new_v4().simple());
                let path = dir.path().join(&name);
                receive_fit(&mut wire, &path, fit_size).await?;
                bootfile = Some(name);
                staged = Some((dir, path));
                listener = Some(socket);
            }
            let downloaded = if let (Some(name), Some(network)) = (bootfile, network) {
                let mut matcher = FailStreamMatcher::new(patterns.clone());
                let fetch = network.download(&mut uboot, &name, fit_size, shell_timeout, |chunk| {
                    check_transfer_output(&mut matcher, chunk)
                });
                if let Some(socket) = listener {
                    let board = network.board_ip.map(str::parse).transpose()?;
                    let (_, path) = staged.as_ref().context("missing staged FIT")?;
                    // Serve the RRQ while U-Boot is waiting. Drop the unused listener
                    // immediately when the board cannot start a download.
                    let serve = crate::tftp::oneshot::transfer(socket, &name, path, board);
                    tokio::pin!(fetch, serve);
                    tokio::select! {
                        result = &mut serve => { result?; fetch.await? }
                        result = &mut fetch => {
                            let ok = result?;
                            if ok {
                                tokio::time::timeout(shell_timeout, serve).await.context("TFTP transfer timed out")??;
                            }
                            ok
                        }
                    }
                } else {
                    fetch.await?
                }
            } else {
                false
            };
            if !downloaded {
                info!("Network transfer unavailable, using loady to upload FIT image...");
                let (_dir, path) = match staged {
                    Some(source) => source,
                    None => {
                        let dir = tempfile::tempdir()?;
                        let path = dir.path().join("kernel.fit");
                        receive_fit(&mut wire, &path, fit_size).await?;
                        (dir, path)
                    }
                };
                let mut matcher = FailStreamMatcher::new(patterns);
                uboot
                    .loady_checked(
                        usize::try_from(fit_loadaddr)?,
                        path,
                        fit_size,
                        |_, _| {},
                        |reply| check_transfer_output(&mut matcher, reply),
                    )
                    .await?;
            }
            boot_fit(&mut uboot, transfer.bootm_arg, runtime.cmdline.as_deref()).await?;
            Ok::<_, anyhow::Error>(uboot)
        };
        let mut uboot = tokio::time::timeout(Duration::from_secs(3600), setup).await??;
        send(&mut wire, &TransferReply::Ready).await?;
        let mut reader = uboot.rx.take().context("U-Boot reader missing")?.compat();
        let mut writer = uboot
            .tx
            .take()
            .context("U-Boot writer missing")?
            .compat_write();
        if checked {
            let run = async {
                let mut buf = [0; 4096];
                loop {
                    tokio::select! {
                        result = checks.deadline() => return result.map(drop),
                        n = reader.read(&mut buf) => {
                            let n = n?;
                            ensure!(n != 0, "UART closed before checks completed");
                            job.output(&buf[..n]);
                            tokio::time::timeout(Duration::from_secs(5),send(&mut wire,&CheckResponse::Output(buf[..n].to_vec()))).await??;
                            tokio::time::timeout(Duration::from_secs(10),checks.observe(&buf[..n],&mut writer)).await??;
                        }
                    }
                }
            };
            let result = match runtime.timeout.filter(|s| *s > 0) {
                Some(s) => tokio::time::timeout(Duration::from_secs(s), run)
                    .await
                    .context("kernel boot timed out")
                    .and_then(|r| r),
                None => run.await,
            };
            job.complete_check(result.as_ref().map(|_| ()).map_err(|e| {
                use ostool_core::job::Phase;
                let phase = if e.is::<tokio::time::error::Elapsed>() {
                    Phase::TimedOut
                } else {
                    Phase::Failed
                };
                (phase, format!("{e:#}"))
            }));
            let outcome =
                CheckResponse::Finished(result.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
            // The transport and driver are selected concurrently. Require an
            // acknowledgement so shutdown cannot discard the terminal frame.
            let ack = tokio::time::timeout(Duration::from_secs(5), async {
                send(&mut wire, &outcome).await?;
                receive::<()>(&mut wire).await
            })
            .await;
            result?;
            ack??;
            return Ok(());
        }
        let (mut input, mut output) = tokio::io::split(wire);
        let read = async {
            let mut buf = [0; 4096];
            loop {
                let n = reader.read(&mut buf).await?;
                ensure!(n > 0, "UART closed");
                job.output(&buf[..n]);
                output.write_all(&buf[..n]).await?;
            }
        };
        tokio::select! {r=read=>r,r=tokio::io::copy(&mut input,&mut writer)=>r.map(drop).map_err(Into::into)}
    };
    tokio::select! {r=driver=>r,r=tokio::io::copy_bidirectional(serial,&mut bridge)=>{r?;anyhow::bail!("UART closed during U-Boot")}}
}

/// A private, one-use handoff for project hooks. No shell command is
/// accepted over HTTP or from a Lab session.
#[derive(Serialize, Deserialize)]
pub struct LocalHooks {
    pub reset: Option<String>,
    pub power_off: Option<String>,
    pub cwd: std::path::PathBuf,
    pub workspace: std::path::PathBuf,
    pub elf: Option<std::path::PathBuf>,
}
impl LocalHooks {
    pub fn stage(&self) -> anyhow::Result<tempfile::NamedTempFile> {
        let mut file = tempfile::Builder::new()
            .prefix("hooks-")
            .tempfile_in(crate::lifecycle::directory()?)?;
        serde_json::to_writer(&mut file, self)?;
        Ok(file)
    }
    pub(crate) fn consume(name: &str) -> anyhow::Result<Self> {
        ensure!(
            name.starts_with("hooks-")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "invalid hook reference"
        );
        let path = crate::lifecycle::directory()?.join(name);
        ensure!(path.symlink_metadata()?.is_file(), "invalid hook file");
        let bytes = std::fs::read(&path)?;
        std::fs::remove_file(path)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
    pub(crate) async fn run(&self, command: Option<&str>) -> anyhow::Result<()> {
        if let Some(command) = command {
            ostool_core::process::run_power_hook(
                command,
                Some((&self.cwd, &self.workspace, self.elf.as_deref())),
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;

    #[test]
    fn transfer_failure_patterns_span_fragments() {
        let mut matcher = FailStreamMatcher::new(
            compile_fail_regexes(&["Could not initialize PHY".to_string()]).unwrap(),
        );
        check_transfer_output(&mut matcher, "BOOTP broadcast 1\r\nCould not init").unwrap();
        let err = check_transfer_output(&mut matcher, "ialize PHY").unwrap_err();
        assert!(err.to_string().contains("Could not initialize PHY"));
    }

    #[tokio::test]
    async fn external_tftp_uploads_only_on_serial_fallback() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("source.fit");
        let copy = dir.path().join("received.fit");
        for fallback in [false, true] {
            // No source exists on the successful network path.
            if fallback {
                tokio::fs::write(&path, b"FIT").await?;
            }
            let (host, mut wire) = tokio::io::duplex(256);
            let (mut rx, mut tx) = tokio::io::split(host);
            let request = CheckedTransfer {
                transfer: Transfer {
                    builtin_tftp: false,
                    bootm_arg: None,
                    bootfile: Some("image.fit".into()),
                },
                fit_size: 3,
            };
            let service = async {
                let req: CheckedTransfer = receive(&mut wire).await?;
                assert_eq!(req.fit_size, 3);
                if fallback {
                    receive_fit(&mut wire, &copy, req.fit_size).await?;
                    assert_eq!(tokio::fs::read(&copy).await?, b"FIT");
                }
                send(&mut wire, &TransferReply::Ready).await
            };
            tokio::time::timeout(Duration::from_secs(3), async {
                tokio::try_join!(service, transfer_fit(&mut tx, &mut rx, &request, &path))
            })
            .await??;
        }
        Ok(())
    }

    #[tokio::test]
    async fn rejects_changed_fit_length_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.fit");
        let (mut host, mut wire) = tokio::io::duplex(128);
        host.write_u64(2).await.unwrap();
        let error = download(&mut wire, &path, 3).await.unwrap_err();
        assert!(error.to_string().contains("size mismatch"));
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn rejects_corruption_before_starting_ymodem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.fit");
        let (mut host, mut wire) = tokio::io::duplex(128);
        let client = async {
            host.write_u64(3).await.unwrap();
            host.write_all(b"FIT").await.unwrap();
            assert_eq!(host.read_u64().await.unwrap(), 0);
            host.write_all(&[0; 32]).await.unwrap();
        };
        let (_, result) = tokio::join!(client, download(&mut wire, &path, 3));
        assert!(result.unwrap_err().to_string().contains("digest mismatch"));
    }

    #[tokio::test]
    async fn rejects_unbounded_lengths_before_creating_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.fit");
        let (mut host, mut wire) = tokio::io::duplex(128);
        host.write_u64(MAX_FIT + 1).await.unwrap();
        assert!(download(&mut wire, &path, MAX_FIT + 1).await.is_err());
        assert!(!path.exists());
    }
}
