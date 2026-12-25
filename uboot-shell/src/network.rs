use std::{
    io::{Error, ErrorKind, Result},
    net::Ipv4Addr,
    sync::OnceLock,
    time::Duration,
};

use regex::Regex;

use crate::{
    UbootShell,
    command::{CommandReply, ReplyTiming, bounded, strip_board_timestamp},
};

// U-Boot can be silent while negotiating a link on each Ethernet port.
const NETWORK_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const DHCP_LEASE_TIMEOUT: Duration = Duration::from_secs(20);

// BOOTP retries can keep producing output without obtaining a lease.
pub(super) fn reply_timing(command: &str) -> ReplyTiming {
    match command.split_ascii_whitespace().next() {
        Some("dhcp") => ReplyTiming {
            idle: NETWORK_IDLE_TIMEOUT,
            initial: Some((DHCP_LEASE_TIMEOUT, lease_acquired)),
        },
        Some("tftp" | "tftpboot") => ReplyTiming {
            idle: NETWORK_IDLE_TIMEOUT,
            initial: None,
        },
        _ => ReplyTiming::default(),
    }
}

/// U-Boot commands for loading a file using DHCP or preconfigured addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkProtocol {
    /// Keep the configured TFTP server even if DHCP supplies a different next-server.
    Dhcp {
        server: Ipv4Addr,
    },
    Tftp,
}

impl NetworkProtocol {
    fn command(self, filename: &str) -> String {
        match self {
            Self::Dhcp { server } => format!("dhcp {server}:{filename}"),
            Self::Tftp => format!("tftp {filename}"),
        }
    }
}

// Normalize the diagnostic view only. Keep the original text for the caller.
fn diagnostic(line: &str) -> String {
    static CSI: OnceLock<Regex> = OnceLock::new();
    let ansi = CSI.get_or_init(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap());
    let clean = ansi.replace_all(line, "");
    strip_board_timestamp(clean.trim()).trim_start().to_owned()
}

fn lease_acquired(line: &str) -> bool {
    let line = diagnostic(line);
    line.starts_with("DHCP client bound to address")
        || line.starts_with("TFTP from server")
        || line.starts_with("Loading:")
}

#[derive(Default)]
struct DownloadProgress {
    partial: String,
    received_data: bool,
    unavailable: bool,
    fatal: Option<String>,
}

impl DownloadProgress {
    fn observe(
        &mut self,
        line: &[u8],
        on_output: &mut impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let pending = &line[self.partial.len()..];
        let text = match std::str::from_utf8(pending) {
            Ok(text) => text,
            Err(err) if err.error_len().is_none() => return Ok(()),
            Err(err) => return Err(Error::new(ErrorKind::InvalidData, err)),
        };
        self.partial.push_str(text);
        on_output(text)?;
        if text.ends_with('\n') {
            self.finish_line();
        }
        Ok(())
    }

    // Also inspect an unterminated line when a download stalls. U-Boot prints
    // the server and "Loading: *" before it sends the first request.
    fn finish_line(&mut self) {
        let line = diagnostic(&self.partial);
        self.partial.clear();
        let lower = line.to_ascii_lowercase();
        // The gateway warning can follow "Loading: *" on the same line.
        // Its hashes are diagnostic text. Keep any earlier data markers.
        let lower = lower
            .strip_suffix("## warning: gatewayip needed but not set")
            .unwrap_or(&lower);
        self.received_data |= (lower.starts_with('#')
            && lower
                .bytes()
                .all(|c| matches!(c, b'#' | b't' | b' ' | b'\t' | 8)))
            || (lower.starts_with("loading:") && lower.contains('#'))
            || lower.starts_with("bytes transferred = ");

        if lower.contains("tftp error")
            || lower.contains("file not found")
            || (lower.contains("not set")
                && [
                    "serverip",
                    "ipaddr",
                    "ethaddr",
                    "gatewayip",
                    "netmask",
                    "error:",
                ]
                .iter()
                .any(|name| lower.contains(name)))
            || lower.contains("invalid ip")
        {
            self.fatal = Some(line);
            return;
        }
        // A multi-port board may fail on the first PHY, then use another.
        // Discard stale failures when a later interface makes progress.
        if lower.contains("link up")
            || lower.contains("dhcp client bound")
            || lower.starts_with("tftp from server")
            || (lower.starts_with("using ") && lower.ends_with(" device"))
        {
            self.unavailable = false;
        } else if [
            "no ethernet",
            "no network device",
            "no eth device",
            "could not initialize phy",
            "phy_startup() failed",
            "phy not found",
            "link down",
            "no link",
            "network is down",
            "network unreachable",
            "retry count exceeded",
            "retry time exceeded",
            "unknown command 'dhcp'",
            "unknown command 'tftp'",
        ]
        .iter()
        .any(|message| lower.contains(message))
        {
            self.unavailable = true;
        }
    }
}

impl UbootShell {
    // Only allow timeout recovery while waiting for a fully submitted command.
    async fn network_command(
        &mut self,
        command: &str,
        waiting: &mut bool,
        mut on_line: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<CommandReply> {
        let timestamped = self.submit_command(command).await?;
        *waiting = true;
        let reply = self
            .command_result(reply_timing(command), timestamped, |line| {
                // A timeout reported by the output sink is not a stalled device.
                on_line(line).inspect_err(|_| *waiting = false)
            })
            .await?;
        *waiting = false;
        Ok(reply)
    }

    // Some U-Boot builds only bind PCI Ethernet devices after an explicit hunt.
    async fn hunt_missing_ethernet(
        &mut self,
        waiting: &mut bool,
        mut observe: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<bool> {
        let list = self
            .network_command("net list", waiting, &mut observe)
            .await?;
        let devices = list.output.strip_prefix("net list").unwrap_or(&list.output);
        if !list.success || !devices.trim().is_empty() {
            return Ok(false);
        }
        Ok(self
            .network_command("bootdev hunt ethernet", waiting, observe)
            .await?
            .success)
    }

    /// Load a file and verify its size in bytes. Return false only when the network is unavailable and
    /// the shell is synchronized for a fallback. Both attempts share a deadline.
    /// The observer receives consecutive output fragments, including newlines.
    pub async fn download(
        &mut self,
        protocol: NetworkProtocol,
        filename: &str,
        expected_size: u64,
        timeout: Duration,
        mut on_output: impl FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        if expected_size == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "empty FIT image"));
        }
        let command = protocol.command(filename);
        let mut waiting_for_reply = false;
        let mut progress = DownloadProgress::default();
        let result = bounded(timeout, "network download", async {
            for attempt in 0..2 {
                self.prepare_transfer().await?;
                progress = DownloadProgress::default();
                let reply = self
                    .network_command(&command, &mut waiting_for_reply, |line| {
                        progress.observe(line, &mut on_output)
                    })
                    .await?;
                if reply.success && progress.fatal.is_none() {
                    self.verify_filesize(expected_size).await?;
                    return Ok(true);
                }
                if progress.received_data || progress.fatal.is_some() || !progress.unavailable {
                    return Err(Error::other(format!(
                        "{command} download failed: {}",
                        reply.output
                    )));
                }
                if attempt == 1 {
                    return Ok(false);
                }
                let retry = self
                    .hunt_missing_ethernet(&mut waiting_for_reply, |line| {
                        progress.observe(line, &mut on_output)
                    })
                    .await?;
                if let Some(message) = &progress.fatal {
                    return Err(Error::other(format!(
                        "Ethernet discovery failed: {message}"
                    )));
                }
                if progress.received_data {
                    return Err(Error::other(
                        "unexpected transfer progress during Ethernet discovery",
                    ));
                }
                if !retry {
                    return Ok(false);
                }
            }
            unreachable!("at most one retry after device discovery")
        })
        .await;

        match result {
            Err(err) if waiting_for_reply && err.kind() == ErrorKind::TimedOut => {
                // Never replay a timed-out download or discovery command.
                // Bytes arriving while draining must still count as diagnostics,
                // but can never satisfy the fresh interrupt handshake.
                let mut late = Vec::new();
                let mut output_error = None;
                let mut collect = |bytes: &[u8]| {
                    late.extend_from_slice(bytes);
                    if bytes.ends_with(b"\n") {
                        let line = String::from_utf8_lossy(&late);
                        progress.partial.push_str(&line);
                        progress.finish_line();
                        if output_error.is_none() {
                            output_error = on_output(&line).err();
                        }
                        late.clear();
                    }
                };
                let recovery = self.recover_command_prompt_with(&mut collect).await;
                if let Some(error) = output_error {
                    return Err(error);
                }
                if !late.is_empty() {
                    let tail = String::from_utf8_lossy(&late);
                    progress.partial.push_str(&tail);
                    on_output(&tail)?;
                }
                progress.finish_line();
                recovery.map_err(|recovery| {
                    Error::other(format!("{err}; U-Boot prompt recovery failed: {recovery}"))
                })?;
                if let Some(message) = &progress.fatal {
                    return Err(Error::new(err.kind(), format!("{err}: {message}")));
                }
                if progress.received_data {
                    return Err(err);
                }
                warn!("Network command timed out before file transfer; U-Boot prompt recovered");
                Ok(false)
            }
            other => other,
        }
    }
}
