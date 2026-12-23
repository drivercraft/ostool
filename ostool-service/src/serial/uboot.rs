//! Managed U-Boot transfer and progress on the shared serial connection.
use crate::uboot::{NetworkBoot, boot_fit};
use crate::{
    BootConfig,
    uboot::session::{PrepareRequest, Prepared},
};
use anyhow::Context;

use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
};
use tokio_util::compat::{
    FuturesAsyncReadCompatExt, FuturesAsyncWriteCompatExt, TokioAsyncReadCompatExt,
    TokioAsyncWriteCompatExt,
};
use uboot_shell::UbootShell;

fn parse_address(value: &str) -> Option<u64> {
    let value = value.trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        value.parse().ok()
    }
}

async fn read_address(shell: &mut UbootShell, name: &str) -> anyhow::Result<u64> {
    let value = shell.env(name).await?;
    // U-Boot address variables are hexadecimal, commonly without a 0x prefix.
    Ok(u64::from_str_radix(
        value
            .trim()
            .trim_start_matches("0x")
            .trim_start_matches("0X"),
        16,
    )?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TransferProgress {
    sent: usize,
    // TFTP reports hash marks, not acknowledged byte counts.
    total: Option<usize>,
    done: bool,
}

#[derive(Default)]
struct ProgressOutput {
    previous: Option<TransferProgress>,
}

impl ProgressOutput {
    // Only synthesized progress enters the user console. In particular, U-Boot
    // command output can contain private device-LAN addresses and file paths.
    fn render(&mut self, progress: Option<TransferProgress>) -> Option<axum::extract::ws::Message> {
        let progress = progress?;
        if self.previous.as_ref() == Some(&progress) {
            return None;
        }
        let mut output = if let Some(total) = progress.total {
            let filled = if total == 0 {
                usize::from(progress.done) * 40
            } else {
                ((progress.sent.min(total) as u128 * 40) / total as u128) as usize
            };
            format!(
                "\rUploading image (YMODEM) [{}{}] {:>width$}/{} bytes",
                "#".repeat(filled),
                "-".repeat(40 - filled),
                progress.sent,
                total,
                width = total.to_string().len(),
            )
        } else {
            let mut output = if self.previous.is_none() {
                "Uploading image (TFTP) [".to_owned()
            } else {
                String::new()
            };
            let previous = self.previous.as_ref().map_or(0, |p| p.sent);
            output.push_str(&"#".repeat(progress.sent.saturating_sub(previous)));
            if progress.done {
                output.push(']');
            }
            output
        };
        if progress.done {
            output.push_str(" done\r\n");
        }
        self.previous = Some(progress);
        Some(axum::extract::ws::Message::Binary(
            output.into_bytes().into(),
        ))
    }
}

/// The bridge and orchestration are scoped to the websocket, so cancellation owns all UART I/O.
pub(super) async fn run<R, W, S, I, E, F, H>(
    rx: &mut R,
    tx: &mut W,
    sender: &mut S,
    receiver: &mut I,
    link: super::transport::Link<'_, F>,
    request: PrepareRequest,
) -> anyhow::Result<super::transport::End>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    S: futures_util::Sink<axum::extract::ws::Message> + Unpin,
    S::Error: std::error::Error + Send + Sync + 'static,
    I: futures_util::Stream<Item = Result<axum::extract::ws::Message, E>> + Unpin,
    E: std::error::Error + Send + Sync + 'static,
    F: Fn() -> H,
    H: Future<Output = ()>,
{
    let (state, session) = link.commands.context("managed boot requires a session")?;
    let (console, relay) = tokio::io::duplex(256 * 1024);
    let (mut relay_rx, mut relay_tx) = tokio::io::split(relay);
    // Callbacks and serial reads only update the latest progress; they never
    // wait for the WebSocket or queue one message per packet.
    let (progress_tx, mut progress_rx) = watch::channel(None::<TransferProgress>);
    let bridge = async {
        let read = async {
            let mut buffer = [0; 4096];
            loop {
                let size = rx.read(&mut buffer).await?;
                if size == 0 {
                    return Ok::<_, std::io::Error>(());
                }
                // Observe only hash marks during TFTP. Forward every original
                // byte unchanged to UbootShell, which still owns the protocol.
                progress_tx.send_if_modified(|progress| {
                    if let Some(progress) = progress
                        && progress.total.is_none()
                        && !progress.done
                    {
                        let hashes = buffer[..size].iter().filter(|&&b| b == b'#').count();
                        progress.sent += hashes;
                        return hashes != 0;
                    }
                    false
                });
                relay_tx.write_all(&buffer[..size]).await?;
            }
        };
        tokio::select! {
            r=read=>r,
            r=tokio::io::copy(&mut relay_rx,tx)=>r.map(|_|()),
        }
    };
    let mut ready = link.ready.clone();
    let work = async {
        let startup = async {
            ready.wait_for(|v| *v).await.context("power-on cancelled")?;
            let (r, w) = tokio::io::split(console);
            let prepare = async {
                let mut shell = UbootShell::new(w.compat_write(), r.compat()).await?;
                if !request.commands.is_empty() {
                    shell.set_env("autoload", "yes").await?;
                }
                for command in &request.commands {
                    let command = state.expand(session, command).await?;
                    shell.cmd(&command).await?;
                }
                let BootConfig::Uboot(profile) = &session.board().boot else {
                    unreachable!()
                };
                let parse = |value: &Option<String>| value.as_ref().and_then(|v| parse_address(v));
                let kernel = if let Some(a) = request
                    .kernel_load_addr
                    .or(parse(&profile.kernel_load_addr))
                {
                    a
                } else if let Ok(a) = read_address(&mut shell, "kernel_addr_r").await {
                    a
                } else {
                    read_address(&mut shell, "loadaddr").await?
                };
                let fit = if let Some(a) = request.fit_load_addr.or(parse(&profile.fit_load_addr)) {
                    a
                } else if let Ok(a) = read_address(&mut shell, "kernel_comp_addr_r").await {
                    a
                } else if let Ok(a) = read_address(&mut shell, "kernel_addr_c").await {
                    a
                } else {
                    kernel
                        .checked_add(0x02000000)
                        .context("load address overflow")?
                        & 0xffff_ffff_ff00_0000
                };
                let fdt = read_address(&mut shell, "fdt_addr_r").await.ok();
                Ok::<_, anyhow::Error>((
                    shell,
                    Prepared {
                        kernel_load_addr: kernel,
                        fit_load_addr: fit,
                        fdt_load_addr: fdt,
                    },
                ))
            };
            let prepared = tokio::time::timeout(
                Duration::from_secs(request.timeout_secs.unwrap_or(300)),
                prepare,
            )
            .await
            .context("U-Boot prepare timed out")
            .and_then(|r| r);
            let (mut shell, addresses) = match prepared {
                Ok(value) => value,
                Err(error) => {
                    session
                        .uboot
                        .prepared
                        .send_replace(Some(Err("prepare failed".into())));
                    return Err(error);
                }
            };
            session
                .uboot
                .prepared
                .send_replace(Some(Ok(addresses.clone())));
            let boot = tokio::time::timeout(Duration::from_secs(600), async {
                loop {
                    let notified = session.uboot.changed.notified();
                    if let Some(boot) = session.uboot.boot.lock().await.clone() {
                        break boot;
                    }
                    notified.await;
                }
            })
            .await
            .context("waiting for boot image timed out")?;
            let load = async {
                let _files = session.file_gate.lock().await;
                let id = session.snapshot().await.id;
                let manager = state.tftp_manager.read().await.clone();
                let file = manager
                    .get_session_file(&id, &boot.path)
                    .await?
                    .context("boot file missing")?;
                let BootConfig::Uboot(profile) = &session.board().boot else {
                    unreachable!()
                };
                shell
                    .set_env("loadaddr", format!("{:#x}", addresses.fit_load_addr))
                    .await?;
                if profile.use_tftp {
                    let status = manager.status().await?;
                    anyhow::ensure!(
                        status.enabled && status.healthy,
                        "TFTP was selected but the device LAN TFTP service is unavailable"
                    );
                    let (server, netmask) = state.tftp_network(session.board()).await?;
                    let network = NetworkBoot {
                        mode: profile.network_mode.clone(),
                        server,
                        board_ip: profile.board_ip.as_deref(),
                        netmask: netmask.as_deref(),
                        gateway_ip: profile.gatewayip.as_deref(),
                    };
                    progress_tx.send_replace(Some(TransferProgress {
                        sent: 0,
                        total: None,
                        done: false,
                    }));
                    let downloaded = network
                        .download(
                            &mut shell,
                            &file.relative_path,
                            file.size,
                            Duration::from_secs(request.timeout_secs.unwrap_or(300)),
                            |_| Ok(()),
                        )
                        .await?;
                    anyhow::ensure!(downloaded, "U-Boot network unavailable during FIT download");
                } else {
                    shell
                        .loady_checked(
                            usize::try_from(addresses.fit_load_addr)?,
                            &file.disk_path,
                            file.size,
                            |sent, total| {
                                progress_tx.send_replace(Some(TransferProgress {
                                    sent,
                                    total: Some(total),
                                    done: false,
                                }));
                            },
                            |_| Ok(()),
                        )
                        .await?;
                }
                progress_tx.send_modify(|progress| {
                    if let Some(progress) = progress {
                        progress.done = true;
                    }
                });
                let address = request
                    .bootm_addr
                    .or_else(|| profile.bootm_addr.as_ref().and_then(|v| parse_address(v)))
                    .unwrap_or(addresses.fit_load_addr);
                boot_fit(&mut shell, Some(address), boot.cmdline.as_deref()).await?;
                Ok::<_, anyhow::Error>(())
            };
            tokio::time::timeout(
                Duration::from_secs(request.timeout_secs.unwrap_or(300)),
                load,
            )
            .await
            .context("U-Boot transfer timed out")??;
            Ok::<_, anyhow::Error>(shell)
        };
        tokio::pin!(startup);
        let mut progress_output = ProgressOutput::default();
        let mut shell = loop {
            use axum::extract::ws::Message;
            use futures_util::{SinkExt, StreamExt};
            tokio::select! {
                result=&mut startup=>{
                    // Completion can win the select before the last update.
                    let progress = progress_rx.borrow_and_update().clone();
                    if let Some(message) = progress_output.render(progress) {
                        sender.send(message).await?;
                    }
                    if result.is_err() && progress_output.previous.as_ref().is_some_and(|p| !p.done) {
                        sender.send(Message::Binary(b" failed\r\n".to_vec().into())).await?;
                    }
                    break result?;
                },
                changed=progress_rx.changed()=>{
                    changed?;
                    let progress = progress_rx.borrow_and_update().clone();
                    if let Some(message) = progress_output.render(progress) {
                        sender.send(message).await?;
                    }
                },
                message=receiver.next()=>match message {
                    Some(Ok(Message::Ping(bytes)))=>sender.send(Message::Pong(bytes)).await?,
                    Some(Ok(Message::Pong(_)))=>{},
                    Some(Ok(Message::Close(_)))=>return Ok(super::transport::End::PeerClosed),
                    None=>return Ok(super::transport::End::Finished),
                    Some(Ok(Message::Text(text))) if serde_json::from_str::<serde_json::Value>(&text).ok().is_some_and(|v|v["type"]=="close")=>return Ok(super::transport::End::Finished),
                    Some(Err(error))=>return Err(error.into()),
                    _=>anyhow::bail!("serial input is unavailable during managed boot"),
                }
            }
        };
        let mut r = shell.rx.take().unwrap().compat();
        let mut w = shell.tx.take().unwrap().compat_write();
        super::transport::run(&mut r, &mut w, sender, receiver, link).await
    };
    tokio::select! {result=work=>result,result=bridge=>{result?;anyhow::bail!("device serial closed")}}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(message: Option<axum::extract::ws::Message>) -> String {
        let Some(axum::extract::ws::Message::Binary(bytes)) = message else {
            panic!("expected binary terminal progress");
        };
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn serial_progress_handles_retry_and_waits_for_confirmed_completion() {
        let mut output = ProgressOutput::default();
        let mut progress = TransferProgress {
            sent: 1024,
            total: Some(2048),
            done: false,
        };
        let halfway = text(output.render(Some(progress.clone())));
        assert!(halfway.contains(&format!("[{}{}]", "#".repeat(20), "-".repeat(20))));
        assert!(halfway.contains("1024/2048 bytes"));
        assert!(output.render(Some(progress.clone())).is_none());
        progress.sent = 0;
        assert!(text(output.render(Some(progress.clone()))).contains("0/2048 bytes"));
        progress.sent = 2048;
        assert!(!text(output.render(Some(progress.clone()))).contains("done"));
        progress.done = true;
        assert!(text(output.render(Some(progress))).ends_with(" done\r\n"));
    }

    #[test]
    fn coalesced_tftp_progress_preserves_all_hashes_and_completion() {
        let (tx, mut rx) = watch::channel(None);
        let mut output = ProgressOutput::default();
        assert!(output.render(rx.borrow_and_update().clone()).is_none());
        let mut progress = TransferProgress {
            sent: 0,
            total: None,
            done: false,
        };
        tx.send_replace(Some(progress.clone()));
        let mut rendered = text(output.render(rx.borrow_and_update().clone()));
        // A slow consumer skips intermediate updates, including startup.
        for hashes in 1..=3 {
            progress.sent = hashes;
            tx.send_replace(Some(progress.clone()));
        }
        rendered.push_str(&text(output.render(rx.borrow_and_update().clone())));
        progress.sent = 5;
        progress.done = true;
        tx.send_replace(Some(progress.clone()));
        rendered.push_str(&text(output.render(rx.borrow_and_update().clone())));
        assert_eq!(rendered, "Uploading image (TFTP) [#####] done\r\n");
        assert!(output.render(Some(progress.clone())).is_none());
        // Completion may also be the first state observed by the consumer.
        assert_eq!(
            text(ProgressOutput::default().render(Some(progress))),
            rendered
        );
    }
}
