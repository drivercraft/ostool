//! Deterministic byte-stream contract tests through the real public shell API.
use std::{
    collections::VecDeque,
    future::Future,
    io::{Error, ErrorKind, Result},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::{Duration, Instant},
};

use futures::{
    future::poll_fn,
    io::{AsyncRead, AsyncWrite},
};
use uboot_shell::{NetworkProtocol, UbootShell};
const CTRL_C: u8 = 3;
const DHCP: NetworkProtocol = NetworkProtocol::Dhcp {
    server: std::net::Ipv4Addr::new(192, 0, 2, 1),
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    BodyWrite,
    BodyFlush,
    Echo,
    InterruptWrite,
    InterruptFlush,
    InterruptReply,
    NewlineWrite,
    NewlineFlush,
    Reply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecoveryNoise {
    Drain,
    Interrupt,
}

#[derive(Default)]
struct EchoConsole {
    reply: VecDeque<(u8, bool)>,
    pending_echo: usize,
    dropped: usize,
    line: Vec<u8>,
    executed: Vec<Vec<u8>>,
    filesize_reply: Option<&'static [u8]>,
    command_replies: VecDeque<&'static [u8]>,
    reader: Option<std::task::Waker>,
    fail_next_echo: bool,
    aborted_lines: usize,
    wrong_echo: bool,
    fail_submit_flush: bool,
    corrupt_result: bool,
    failed_result: bool,
    timestamped: bool,
    echo_prefix: Option<&'static [u8]>,
    repeat_prefix: bool,
    interrupt_reply: Option<&'static [u8]>,
    interrupt_replies: VecDeque<&'static [u8]>,
    interrupt_byte_interval: Option<Duration>,
    interrupt_byte_delay: Option<futures_timer::Delay>,
    continuous_noise: Option<RecoveryNoise>,
    noise_started: Option<tokio::sync::oneshot::Sender<()>>,
    eof_after_interrupt: bool,
    block: Option<Gate>,
    blocked: bool,
    fail_write: Option<Gate>,
    receive_error: Option<ErrorKind>,
    silent_echo: bool,
    last_write: Option<u8>,
    writes: Vec<u8>,
}

impl EchoConsole {
    fn at_gate(&mut self, gate: Gate, cx: &Context<'_>) -> bool {
        if self.block == Some(gate) {
            self.blocked = true;
            self.reader = Some(cx.waker().clone());
            return true;
        }
        false
    }

    fn receive(&mut self, bytes: &[u8]) {
        self.writes.extend_from_slice(bytes);
        for &byte in bytes {
            self.last_write = Some(byte);
            if byte == CTRL_C {
                self.line.clear();
                self.aborted_lines += 1;
                self.reply.extend(
                    self.interrupt_replies
                        .pop_front()
                        .or(self.interrupt_reply)
                        .unwrap_or(b"<INTERRUPT>\r\n=> ")
                        .iter()
                        .map(|&byte| (byte, false)),
                );
                continue;
            }
            if self.pending_echo == 1 {
                self.dropped += 1;
                continue;
            }
            if byte == b'\n' {
                let line = std::mem::take(&mut self.line);
                let completed = line.ends_with(b"&& echo cmd-ok; echo cmd-end");
                let prepare = line.starts_with(b"setenv autostart no && setenv filesize 0&&");
                let verify = line.starts_with(b"echo $filesize&&");
                self.executed.push(line);
                let reply: &[u8] = if !completed || self.corrupt_result {
                    b"\r\ninvalid command\r\n=> "
                } else if prepare {
                    b"\r\ncmd-ok\r\ncmd-end\r\n=> "
                } else if verify {
                    self.filesize_reply
                        .unwrap_or(b"\r\n400\r\ncmd-ok\r\ncmd-end\r\n=> ")
                } else if let Some(reply) = self.command_replies.pop_front() {
                    reply
                } else if self.failed_result {
                    b"\r\nfailure\r\ncmd-end\r\n=> "
                } else if self.timestamped {
                    b"\r\n[   8.879] device-result\r\n[   8.880] cmd-ok\r\n[   8.881] cmd-end\r\n=> "
                } else {
                    b"\r\ndevice-result\r\ncmd-ok\r\ncmd-end\r\n=> "
                };
                self.reply.extend(reply.iter().map(|&byte| (byte, false)));
            } else {
                if self.timestamped && self.line.is_empty() {
                    self.reply
                        .extend(b"[   8.878] ".iter().map(|&byte| (byte, false)));
                }
                self.line.push(byte);
                if std::mem::take(&mut self.silent_echo) {
                    continue;
                }
                self.pending_echo += 1;
                let prefix = self.echo_prefix.unwrap_or(b"\x1b[0m");
                self.reply.extend(prefix.iter().map(|&byte| (byte, false)));
                if !self.repeat_prefix {
                    self.echo_prefix = None;
                }
                if std::mem::take(&mut self.wrong_echo) {
                    self.reply.push_back((b'!', false));
                }
                self.reply.push_back((byte, true));
            }
        }
        if let Some(reader) = self.reader.take() {
            reader.wake();
        }
    }
}

struct EchoTx(Arc<Mutex<EchoConsole>>);
struct EchoRx(Arc<Mutex<EchoConsole>>);

impl AsyncWrite for EchoTx {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<Result<usize>> {
        // Like a host TTY, accepting a write does not prove the remote
        // console's finite receive capacity could retain every byte.
        let mut console = self.0.lock().unwrap();
        let gate = match bytes {
            [CTRL_C] => Gate::InterruptWrite,
            [b'\n'] => Gate::NewlineWrite,
            _ => Gate::BodyWrite,
        };
        if console.at_gate(gate, cx) {
            return Poll::Pending;
        }
        if console.fail_write == Some(gate) {
            return Poll::Ready(Err(Error::other("injected write failure")));
        }
        console.receive(bytes);
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let mut console = self.0.lock().unwrap();
        let gate = match console.last_write {
            Some(CTRL_C) => Gate::InterruptFlush,
            Some(b'\n') => Gate::NewlineFlush,
            _ => Gate::BodyFlush,
        };
        if console.at_gate(gate, cx) {
            return Poll::Pending;
        }
        if !console.executed.is_empty() && std::mem::take(&mut console.fail_submit_flush) {
            return Poll::Ready(Err(Error::other("injected submit flush failure")));
        }
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<()>> {
        Poll::Ready(Ok(()))
    }
}

async fn echo_shell(console: &Arc<Mutex<EchoConsole>>) -> UbootShell {
    let shell = UbootShell::new(EchoTx(console.clone()), EchoRx(console.clone()))
        .await
        .unwrap();
    let mut fixture = console.lock().unwrap();
    fixture.aborted_lines = 0;
    fixture.writes.clear();
    shell
}

async fn download(shell: &mut UbootShell, protocol: NetworkProtocol) -> Result<bool> {
    shell
        .download(protocol, "image.fit", 1024, Duration::from_secs(10), |_| {
            Ok(())
        })
        .await
}

#[tokio::test]
async fn empty_fit_is_rejected_before_any_network_commands() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    let err = shell
        .download(
            NetworkProtocol::Tftp,
            "image.fit",
            0,
            Duration::from_secs(5),
            |_| Ok(()),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
    assert!(console.lock().unwrap().executed.is_empty());
}

#[tokio::test]
async fn download_error_during_interrupt_is_preserved_without_matching_control_text() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    {
        let mut fixture = console.lock().unwrap();
        fixture.command_replies.push_back(b"\r\nTFTP error: 'File ");
        fixture.interrupt_reply = Some(b"not found' (1)\r\n=> [   8.209] <INTERRUPT>\r\n=> ");
    }
    let mut output = String::new();
    let err = shell
        .download(
            NetworkProtocol::Tftp,
            "image.fit",
            1024,
            Duration::from_secs(2),
            |chunk| {
                output.push_str(chunk);
                Ok(())
            },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("File not found"), "{err}");
    assert_eq!(output, "\r\nTFTP error: 'File not found' (1)\r\n");
    shell.cmd("echo ready").await.unwrap();
}

#[tokio::test]
async fn network_boot_rejects_unverified_or_wrong_filesize() {
    for size in [
        &b"\r\n0\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
        &b"\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
        &b"\r\nnot-a-size\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
        &b"\r\n3ff\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
        &b"\r\n401\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
    ] {
        let console = Arc::new(Mutex::new(EchoConsole {
            filesize_reply: Some(size),
            ..Default::default()
        }));
        let mut shell = echo_shell(&console).await;
        let err = download(&mut shell, NetworkProtocol::Tftp)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("filesize"), "{err}");
    }
}

#[tokio::test]
async fn gateway_warning_does_not_veto_a_verified_download() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.push_back(
        b"\r\nLoading: *\x08## Warning: gatewayip needed but not set\r\n#\r\ndone\r\nBytes transferred = 1024 (400 hex)\r\ncmd-ok\r\ncmd-end\r\n=> ",
    );
    assert!(download(&mut shell, NetworkProtocol::Tftp).await.unwrap());
    assert!(
        console
            .lock()
            .unwrap()
            .executed
            .last()
            .unwrap()
            .starts_with(b"echo $filesize&&")
    );
}

#[tokio::test]
async fn gateway_warning_alone_is_not_download_progress() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\nLoading: *\x08## Warning: gatewayip needed but not set\r\nARP Retry count exceeded\r\ncmd-end\r\n=> "[..],
        b"\r\neth0\r\ncmd-ok\r\ncmd-end\r\n=> ",
    ]);
    assert!(!download(&mut shell, NetworkProtocol::Tftp).await.unwrap());
}

#[tokio::test]
async fn network_boot_resets_autostart_and_filesize_before_loading() {
    let console = Arc::new(Mutex::new(EchoConsole {
        filesize_reply: Some(
            b"\r\n[  1.000] 0x400\r\n[  1.001] cmd-ok\r\n[  1.002] cmd-end\r\n=> ",
        ),
        ..Default::default()
    }));
    let mut shell = echo_shell(&console).await;
    assert!(download(&mut shell, DHCP).await.unwrap());
    let console = console.lock().unwrap();
    assert!(console.executed[0].starts_with(b"setenv autostart no && setenv filesize 0&&"));
    assert!(console.executed[1].starts_with(b"dhcp 192.0.2.1:image.fit&&"));
    assert!(console.executed[2].starts_with(b"echo $filesize&&"));
}

#[tokio::test]
async fn network_boot_handles_uboot_bootp_retry_time_exceeded() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\nBOOTP broadcast 1\r\nRetry time exceeded; starting again\r\ncmd-end\r\n=> "[..],
        &b"\r\neth0\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
    ]);
    assert!(!download(&mut shell, DHCP).await.unwrap());
    shell.cmd("echo ready").await.unwrap();
}

#[tokio::test]
async fn network_boot_checks_late_data_during_recovery() {
    for late in [
        &b"##"[..],
        &b"\r\nTFTP error: 'File not found' (1)\r\ncmd-end\r\n=> "[..],
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        console
            .lock()
            .unwrap()
            .command_replies
            .push_back(b"\r\nLoading: *\x08");
        let feed = async {
            tokio::time::sleep(Duration::from_millis(1100)).await;
            let mut fixture = console.lock().unwrap();
            assert_eq!(fixture.aborted_lines, 0);
            fixture.reply.extend(late.iter().map(|&b| (b, false)));
            if let Some(reader) = fixture.reader.take() {
                reader.wake();
            }
        };
        let (result, ()) = tokio::join!(
            shell.download(
                NetworkProtocol::Tftp,
                "image.fit",
                1024,
                Duration::from_secs(1),
                |_| Ok(())
            ),
            feed
        );
        let err = result.unwrap_err();
        if late != b"##" {
            assert!(err.to_string().contains("File not found"), "{err}");
        }
        assert_eq!(console.lock().unwrap().aborted_lines, 1);
        shell.cmd("echo ready").await.unwrap();
    }
}

#[tokio::test]
async fn discovery_preserves_fatal_diagnostics_before_fallback_or_retry() {
    for hunt in [false, true] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        {
            let mut fixture = console.lock().unwrap();
            fixture
                .command_replies
                .push_back(b"\r\nNo ethernet found.\r\ncmd-end\r\n=> ");
            if hunt {
                fixture
                    .command_replies
                    .push_back(b"\r\ncmd-ok\r\ncmd-end\r\n=> ");
                fixture
                    .command_replies
                    .push_back(b"\r\n*** ERROR: `ethaddr' not set\r\ncmd-ok\r\ncmd-end\r\n=> ");
            } else {
                fixture
                    .command_replies
                    .push_back(b"\r\n*** ERROR: `ethaddr' not set\r\ncmd-end\r\n=> ");
            }
        }
        let err = download(&mut shell, DHCP).await.unwrap_err();
        assert!(err.to_string().contains("ethaddr"), "{err}");
        assert_eq!(
            console.lock().unwrap().executed.len(),
            if hunt { 4 } else { 3 }
        );
    }
}

#[tokio::test]
async fn discovery_distinguishes_hash_diagnostics_from_progress() {
    for (reply, fallback) in [
        (
            &b"\r\n## Error: No ethernet found.\r\ncmd-end\r\n=> "[..],
            true,
        ),
        (
            &b"\r\n  ###\r\nRetry count exceeded\r\ncmd-end\r\n=> "[..],
            false,
        ),
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        console
            .lock()
            .unwrap()
            .command_replies
            .extend([reply, b"\r\neth0: ethernet\r\ncmd-ok\r\ncmd-end\r\n=> "]);
        let result = download(&mut shell, NetworkProtocol::Tftp).await;
        if fallback {
            assert!(!result.unwrap());
        } else {
            assert!(result.is_err());
        }
    }
}

#[tokio::test]
async fn network_boot_observes_errors_during_discovery() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\nNo ethernet found.\r\ncmd-end\r\n=> "[..],
        &b"\r\nCould not initialize PHY\r\ncmd-end\r\n=> "[..],
    ]);
    let mut output = String::new();
    let result = shell
        .download(DHCP, "image.fit", 1024, Duration::from_secs(5), |chunk| {
            output.push_str(chunk);
            if output.contains("Could not initialize PHY") {
                return Err(Error::other("matched failure"));
            }
            Ok(())
        })
        .await;
    assert!(result.unwrap_err().to_string().contains("matched failure"));
}

#[tokio::test]
async fn downloads_issue_one_transfer_and_verify_size_without_redundant_dhcp() {
    for (protocol, command) in [
        (DHCP, "dhcp 192.0.2.1:image.fit"),
        (NetworkProtocol::Tftp, "tftp image.fit"),
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        assert!(download(&mut shell, protocol).await.unwrap());
        assert_eq!(
            console.lock().unwrap().executed,
            [
                b"setenv autostart no && setenv filesize 0&& echo cmd-ok; echo cmd-end".to_vec(),
                format!("{command}&& echo cmd-ok; echo cmd-end").into_bytes(),
                b"echo $filesize&& echo cmd-ok; echo cmd-end".to_vec(),
            ]
        );
    }
}

#[tokio::test]
async fn download_retries_only_after_ethernet_discovery() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\nNo ethernet found.\r\ncmd-end\r\n=> "[..],
        &b"\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
    ]);
    assert!(download(&mut shell, DHCP).await.unwrap());
    let fixture = console.lock().unwrap();
    let commands: Vec<_> = fixture
        .executed
        .iter()
        .map(|line| {
            std::str::from_utf8(line)
                .unwrap()
                .strip_suffix("&& echo cmd-ok; echo cmd-end")
                .unwrap()
        })
        .collect();
    assert_eq!(
        commands,
        [
            "setenv autostart no && setenv filesize 0",
            "dhcp 192.0.2.1:image.fit",
            "net list",
            "bootdev hunt ethernet",
            "setenv autostart no && setenv filesize 0",
            "dhcp 192.0.2.1:image.fit",
            "echo $filesize"
        ]
    );
}

#[tokio::test]
async fn dhcp_download_propagates_uncertain_execution_without_probing() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console
        .lock()
        .unwrap()
        .command_replies
        .push_back(b"\r\ninvalid command\r\n=> ");
    let error = download(&mut shell, DHCP).await.unwrap_err();
    assert!(error.to_string().contains("completion marker"), "{error}");
    assert_eq!(console.lock().unwrap().executed.len(), 2);
    assert_unresolved_entries_rejected(&mut shell, &console).await;
}

#[tokio::test]
async fn dhcp_download_allows_serial_fallback_after_confirmed_network_failure() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\nCould not initialize PHY ethernet@4070000\r\ncmd-end\r\n=> "[..],
        &b"\r\nUnknown command 'net'\r\ncmd-end\r\n=> "[..],
    ]);
    assert!(!download(&mut shell, DHCP).await.unwrap());
    assert_eq!(console.lock().unwrap().executed.len(), 3);
    shell.cmd("echo ready").await.unwrap();
}

#[tokio::test]
async fn checked_loady_rejects_changed_file_before_commands() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let expected = path.metadata().unwrap().len() + 1;
    let err = shell
        .loady_checked(0x8000, path, expected, |_, _| {}, |_| Ok(()))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(console.lock().unwrap().executed.is_empty());
}

#[tokio::test]
async fn tftp_errors_preserve_diagnostics_and_skip_discovery() {
    for protocol in [DHCP, NetworkProtocol::Tftp] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        for reply in [
            &b"\r\nDHCP client bound to address 192.0.2.11\r\nTFTP error: 'File not found' (1)\r\ncmd-end\r\n=> "[..],
            &b"\r\nTFTP error: 'File not found' (1)\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
        ] {
            let before = console.lock().unwrap().executed.len();
            console.lock().unwrap().command_replies.push_back(reply);
            let error = download(&mut shell, protocol).await.unwrap_err();
            assert!(error.to_string().contains("File not found"), "{error}");
            assert_eq!(console.lock().unwrap().executed.len(), before + 2);
        }
    }
}

#[tokio::test]
async fn discovery_timeout_requires_recovery_before_fallback() {
    for (hunt, recoverable) in [(false, true), (true, true), (true, false)] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        {
            let mut fixture = console.lock().unwrap();
            fixture
                .command_replies
                .push_back(b"\r\nNo ethernet found.\r\ncmd-end\r\n=> ");
            if hunt {
                fixture
                    .command_replies
                    .push_back(b"\r\ncmd-ok\r\ncmd-end\r\n=> ");
            }
            fixture.command_replies.push_back(b"\r\n");
            if !recoverable {
                fixture.interrupt_reply = Some(b"<INTERRUPT>\r\nwrong ");
            }
        }
        let result = shell
            .download(DHCP, "image.fit", 1024, Duration::from_secs(2), |_| Ok(()))
            .await;
        assert_eq!(
            console.lock().unwrap().executed.len(),
            if hunt { 4 } else { 3 }
        );
        assert_eq!(console.lock().unwrap().aborted_lines, 1);
        if recoverable {
            assert!(!result.unwrap());
            shell.cmd("echo ready").await.unwrap();
        } else {
            assert!(result.is_err());
            assert_unresolved_entries_rejected(&mut shell, &console).await;
        }
    }
}

#[tokio::test]
async fn phy_startup_failure_allows_fallback_after_all_interfaces_fail() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\nphy_startup() failed: -110FAILED: -110\r\ncmd-end\r\n=> "[..],
        &b"\r\neth0: ethernet\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
    ]);
    assert!(!download(&mut shell, NetworkProtocol::Tftp).await.unwrap());
}

#[tokio::test]
async fn earlier_link_failure_does_not_mask_later_errors() {
    for reply in [
        &b"\r\neth0: link down\r\neth1: link up\r\n*** ERROR: `serverip' not set\r\ncmd-end\r\n=> "
            [..],
        &b"\r\neth0: link down\r\n*** ERROR: `ipaddr' not set\r\ncmd-end\r\n=> "[..],
        &b"\r\nphy_startup() failed: -110\r\neth1: link up\r\nUnexpected error\r\ncmd-end\r\n=> "[..],
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        console.lock().unwrap().command_replies.push_back(reply);
        let err = download(&mut shell, NetworkProtocol::Tftp)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("error") || err.to_string().contains("not set"));
        assert_eq!(console.lock().unwrap().executed.len(), 2);
    }
}

#[tokio::test]
async fn download_observer_preserves_bracketed_text_on_plain_console() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console
        .lock()
        .unwrap()
        .command_replies
        .push_back(b"\r\n[1.2] failure\r\nBytes transferred = 1024\r\ncmd-ok\r\ncmd-end\r\n=> ");
    let mut output = String::new();
    let result = shell
        .download(
            NetworkProtocol::Tftp,
            "image.fit",
            1024,
            Duration::from_secs(5),
            |chunk| {
                output.push_str(chunk);
                if output.contains("[1.2] failure") {
                    return Err(Error::other("matched bracketed failure"));
                }
                Ok(())
            },
        )
        .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("matched bracketed failure")
    );
}

#[tokio::test]
async fn observer_timeout_is_not_a_network_timeout() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    let result = shell
        .download(
            NetworkProtocol::Tftp,
            "image.fit",
            1024,
            Duration::from_secs(5),
            |_| Err(Error::new(ErrorKind::TimedOut, "output sink timed out")),
        )
        .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("output sink timed out")
    );
    assert_eq!(console.lock().unwrap().aborted_lines, 0);
    assert_unresolved_entries_rejected(&mut shell, &console).await;
}

#[tokio::test]
async fn arp_failure_before_first_block_allows_serial_fallback() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\nTFTP from server 192.0.2.1\r\nLoading: *\x08\r\nARP Retry count exceeded; starting again\r\ncmd-end\r\n=> "[..],
        &b"\r\neth0: ethernet\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
    ]);
    assert!(!download(&mut shell, NetworkProtocol::Tftp).await.unwrap());
    shell.cmd("echo ready").await.unwrap();
}

#[tokio::test]
async fn timeout_checks_unterminated_progress_before_serial_fallback() {
    for (partial, can_fallback) in [
        (
            &b"\r\nTFTP from server 192.0.2.1\r\nLoading: *\x08T T"[..],
            true,
        ),
        (&b"\r\n[   4.002] Loading: *\x08#"[..], false),
        (&b"\r\nTFTP error: 'File not found'"[..], false),
        (&b"\r\n\x1b[32mLoading: *\x08##"[..], false),
        (&b"\r\n  TFTP error: 'File not found'"[..], false),
        (
            &b"\r\n\x1b[31mTFTP error: 'File not found'\x1b[0m\r\n"[..],
            false,
        ),
        (&b"\r\n  *** ERROR: `serverip' not set"[..], false),
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        console.lock().unwrap().command_replies.push_back(partial);
        let result = shell
            .download(
                NetworkProtocol::Tftp,
                "image.fit",
                1024,
                Duration::from_secs(1),
                |_| Ok(()),
            )
            .await;
        if can_fallback {
            assert!(!result.unwrap());
        } else {
            let error = result.unwrap_err();
            if String::from_utf8_lossy(partial).contains("File not found") {
                assert!(error.to_string().contains("File not found"), "{error}");
            } else {
                assert_eq!(error.kind(), ErrorKind::TimedOut);
            }
        }
        shell.cmd("echo ready").await.unwrap();
    }
}

#[tokio::test]
async fn plain_command_preserves_bracketed_data_and_status_lookalikes() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().command_replies.extend([
        &b"\r\n[1.2] hello\r\ncmd-ok\r\ncmd-end\r\n=> "[..],
        &b"\r\n[1.2] cmd-ok\r\ncmd-end\r\n=> "[..],
    ]);
    assert_eq!(
        shell.cmd("echo '[1.2] hello'").await.unwrap(),
        "[1.2] hello"
    );
    assert!(shell.cmd("echo '[1.2] cmd-ok'; false").await.is_err());
}

#[tokio::test]
async fn dhcp_timeout_recovers_with_timestamped_interrupt() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    {
        let mut fixture = console.lock().unwrap();
        fixture.interrupt_reply = Some(b"=> [   2.209] <INTERRUPT>\r\n=> ");
        fixture
            .command_replies
            .push_back(b"\r\nBOOTP broadcast 1\r\n");
    }
    let result = shell
        .download(DHCP, "image.fit", 1024, Duration::from_secs(1), |_| Ok(()))
        .await;
    assert!(!result.unwrap());
    assert_eq!(console.lock().unwrap().aborted_lines, 1);
    shell.cmd("echo ready").await.unwrap();
}

#[tokio::test]
async fn download_stream_preserves_utf8_and_filters_command_markers() {
    for timestamped in [true, false] {
        let console = Arc::new(Mutex::new(EchoConsole {
            timestamped,
            ..Default::default()
        }));
        let mut shell = echo_shell(&console).await;
        let data = "\r\n[   8.879] 正在下载\r\n[   8.880] Loading: *\x08##\r\n";
        console.lock().unwrap().command_replies.push_back(
            "\r\n[   8.879] 正在下载\r\n[   8.880] Loading: *\x08##\r\n[   8.881] cmd-ok\r\n[   8.882] cmd-end\r\n=> ".as_bytes());
        let mut output = String::new();
        let result = shell
            .download(
                NetworkProtocol::Tftp,
                "image.fit",
                1024,
                Duration::from_secs(5),
                |chunk| {
                    output.push_str(chunk);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert!(result);
        // Before cmd-end arrives an unprefixed echo cannot disambiguate
        // firmware timestamps from user data. Preserve those bytes live.
        assert_eq!(
            output,
            if timestamped {
                "\r\n正在下载\r\nLoading: *\x08##\r\n"
            } else {
                data
            }
        );
    }
}

#[tokio::test]
async fn partial_error_reaches_observer_before_timeout() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console
        .lock()
        .unwrap()
        .command_replies
        .push_back(b"\r\nCould not initialize PHY");
    let mut output = String::new();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        shell.download(DHCP, "image.fit", 1024, Duration::from_secs(10), |line| {
            output.push_str(line);
            if output.contains("Could not initialize PHY") {
                return Err(Error::other("matched PHY failure"));
            }
            Ok(())
        }),
    )
    .await
    .expect("matcher waited for newline");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("matched PHY failure")
    );
    assert_eq!(console.lock().unwrap().aborted_lines, 0);
}

#[tokio::test]
async fn response_timestamps_do_not_require_a_timestamped_echo() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console
        .lock()
        .unwrap()
        .command_replies
        .push_back(b"\r\n[   8.879] result\r\n[   8.880] cmd-ok\r\n[   8.881] cmd-end\r\n=> ");
    assert_eq!(shell.cmd("echo result").await.unwrap(), "result");
}

#[tokio::test]
async fn download_deadline_requires_a_fresh_interrupt_handshake_before_fallback() {
    for recoverable in [true, false] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        {
            let mut fixture = console.lock().unwrap();
            fixture
                .command_replies
                .push_back(b"\r\nBOOTP broadcast 1\r\n");
            if !recoverable {
                fixture.interrupt_reply = Some(b"<INTERRUPT>\r\nwrong prompt ");
            }
        }
        let result = shell
            .download(DHCP, "image.fit", 1024, Duration::from_secs(2), |_| Ok(()))
            .await;
        assert_eq!(console.lock().unwrap().executed.len(), 2);
        assert_eq!(console.lock().unwrap().aborted_lines, 1);
        if recoverable {
            assert!(!result.unwrap());
            shell.cmd("echo ready").await.unwrap();
        } else {
            assert!(result.is_err());
            assert_unresolved_entries_rejected(&mut shell, &console).await;
        }
    }
}

#[tokio::test]
async fn bootp_output_does_not_extend_the_dhcp_lease_deadline() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console
        .lock()
        .unwrap()
        .command_replies
        .push_back(b"\r\nBOOTP broadcast 1\r\n");
    let feeder = console.clone();
    let broadcasts = tokio::spawn(async move {
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let mut fixture = feeder.lock().unwrap();
            fixture
                .reply
                .extend(b"BOOTP broadcast ...\r\n".iter().map(|&b| (b, false)));
            if let Some(reader) = fixture.reader.take() {
                reader.wake();
            }
        }
    });
    let result = tokio::time::timeout(
        Duration::from_secs(25),
        shell.download(DHCP, "image.fit", 1024, Duration::from_secs(60), |_| Ok(())),
    )
    .await
    .expect("BOOTP messages extended the lease deadline");
    broadcasts.await.unwrap();
    assert!(!result.unwrap());
    assert_eq!(console.lock().unwrap().aborted_lines, 1);
    assert_eq!(console.lock().unwrap().executed.len(), 2);
    shell.cmd("echo ready").await.unwrap();
}

#[tokio::test]
async fn failed_transfer_and_output_match_do_not_trigger_serial_fallback() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console
        .lock()
        .unwrap()
        .command_replies
        .push_back(b"\r\nTFTP from server 192.0.2.1\r\nLoading: *\x08###\r\nRetry count exceeded\r\ncmd-end\r\n=> ");
    let error = download(&mut shell, NetworkProtocol::Tftp)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Retry count exceeded"));
    console
        .lock()
        .unwrap()
        .command_replies
        .push_back(b"\r\n[  42.750] Could not initialize PHY\r\ncmd-end\r\n=> ");
    let mut output = String::new();
    let result = shell
        .download(DHCP, "image.fit", 1024, Duration::from_secs(5), |chunk| {
            output.push_str(chunk);
            if output.contains("Could not initialize PHY") {
                return Err(Error::other("matched PHY failure"));
            }
            Ok(())
        })
        .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("matched PHY failure")
    );
    assert_eq!(console.lock().unwrap().executed.len(), 4);
}

#[tokio::test]
async fn dhcp_waits_through_silent_phy_negotiation_without_replaying() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().block = Some(Gate::Reply);
    {
        let mut dhcp = Box::pin(shell.cmd("dhcp"));
        // Keep the reply pending past the ordinary five-second receive timeout.
        assert!(
            tokio::time::timeout(Duration::from_secs(7), dhcp.as_mut())
                .await
                .is_err()
        );
        {
            let mut fixture = console.lock().unwrap();
            assert!(fixture.blocked);
            fixture.block = None;
        }
        assert_eq!(dhcp.await.unwrap(), "device-result");
    }
    assert_eq!(console.lock().unwrap().executed.len(), 1);
    shell.set_env("autoload", "yes").await.unwrap();
}

#[tokio::test]
async fn ordinary_reply_still_times_out_after_five_seconds() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().block = Some(Gate::Reply);
    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(8), shell.cmd("echo dhcp"))
        .await
        .expect("ordinary commands must keep the shorter reply timeout")
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert_unresolved_entries_rejected(&mut shell, &console).await;
}

#[tokio::test]
async fn command_echo_distinguishes_timestamps_and_literal_brackets() {
    for (command, timestamped) in [
        ("echo safe", true),
        ("[ 1 = 1 ]", true),
        ("[ 1 = 1 ]", false),
    ] {
        for prefix in [&b""[..], &b"\x1b[0m"[..]] {
            let console = Arc::new(Mutex::new(EchoConsole {
                timestamped,
                echo_prefix: Some(prefix),
                ..Default::default()
            }));
            let mut shell = echo_shell(&console).await;
            assert_eq!(shell.cmd(command).await.unwrap(), "device-result");
            let console = console.lock().unwrap();
            assert_eq!(
                console.executed,
                [format!("{command}&& echo cmd-ok; echo cmd-end").into_bytes()]
            );
            assert_eq!((console.dropped, console.aborted_lines), (0, 0));
        }
    }
}

#[tokio::test]
async fn bracket_lookahead_does_not_consume_an_early_line_ending() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().echo_prefix = Some(b"[\r");
    let error = shell.cmd("[ 1 = 1 ]").await.unwrap_err();
    assert!(error.to_string().contains("execution uncertain"));
    assert!(error.to_string().contains("early line ending"), "{error}");
    assert_eq!(console.lock().unwrap().writes, b"[");
    assert_unresolved_entries_rejected(&mut shell, &console).await;
}

#[tokio::test]
async fn strict_echo_stops_before_matching_later_byte() {
    let console = Arc::new(Mutex::new(EchoConsole {
        wrong_echo: true,
        ..Default::default()
    }));
    let mut shell = echo_shell(&console).await;
    assert_eq!(shell.cmd("echo safe").await.unwrap(), "device-result");
    let console = console.lock().unwrap();
    assert_eq!(console.aborted_lines, 1, "wrong echo was ignored");
    assert_eq!(console.executed.len(), 1);
    assert_eq!(console.dropped, 0);
}

#[tokio::test]
async fn submitted_command_is_never_replayed_after_error() {
    for flush_failure in [true, false] {
        let console = Arc::new(Mutex::new(EchoConsole {
            fail_submit_flush: flush_failure,
            corrupt_result: !flush_failure,
            ..Default::default()
        }));
        let mut shell = echo_shell(&console).await;
        let error = shell.cmd("echo side-effect").await.unwrap_err();
        assert!(error.to_string().contains("execution uncertain"), "{error}");
        assert_eq!(
            console.lock().unwrap().executed.len(),
            1,
            "submitted command was replayed"
        );
        assert_unresolved_entries_rejected(&mut shell, &console).await;
    }
}

impl AsyncRead for EchoRx {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &mut [u8],
    ) -> Poll<Result<usize>> {
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let mut console = self.0.lock().unwrap();
        let gate = if console.pending_echo > 0 {
            Some(Gate::Echo)
        } else if console.last_write == Some(CTRL_C) && console.aborted_lines > 0 {
            Some(Gate::InterruptReply)
        } else if !console.executed.is_empty() {
            Some(Gate::Reply)
        } else {
            None
        };
        if gate.is_some_and(|gate| console.at_gate(gate, cx)) {
            return Poll::Pending;
        }
        if console.pending_echo > 0
            && let Some(kind) = console.receive_error.take()
        {
            return Poll::Ready(Err(Error::new(kind, "injected receive error")));
        }
        if console.fail_next_echo && console.pending_echo > 0 {
            console.fail_next_echo = false;
            return Poll::Ready(Err(Error::new(ErrorKind::TimedOut, "injected echo loss")));
        }
        if console.reply.is_empty() {
            if console.continuous_noise.is_some_and(|noise| match noise {
                // Start only after a body byte was written: cmd also drains
                // before sending, which is outside command recovery.
                RecoveryNoise::Drain => !console.line.is_empty(),
                RecoveryNoise::Interrupt => console.aborted_lines > 0,
            }) {
                if let Some(started) = console.noise_started.take() {
                    started.send(()).unwrap();
                }
                bytes[0] = 0x83;
                return Poll::Ready(Ok(1));
            }
            if console.eof_after_interrupt && console.aborted_lines > 0 {
                return Poll::Ready(Ok(0));
            }
            console.reader = Some(cx.waker().clone());
            return Poll::Pending;
        }
        if console.last_write == Some(CTRL_C)
            && console.aborted_lines > 0
            && let Some(interval) = console.interrupt_byte_interval
        {
            let delay = console
                .interrupt_byte_delay
                .get_or_insert_with(|| futures_timer::Delay::new(interval));
            if Pin::new(delay).poll(cx).is_pending() {
                return Poll::Pending;
            }
            console.interrupt_byte_delay = None;
        }
        let size = bytes.len().min(console.reply.len());
        for output in &mut bytes[..size] {
            let (byte, echo) = console.reply.pop_front().unwrap();
            *output = byte;
            if echo {
                console.pending_echo -= 1;
            }
        }
        Poll::Ready(Ok(size))
    }
}

#[tokio::test]
async fn long_command_waits_for_remote_echo_before_advancing() {
    for fail_next_echo in [false, true] {
        let console = Arc::new(Mutex::new(EchoConsole {
            fail_next_echo,
            ..Default::default()
        }));
        let mut shell = echo_shell(&console).await;
        let command = format!("setenv bootargs '{}'", "console=ttyS0 ".repeat(24));
        let result = tokio::time::timeout(Duration::from_secs(2), shell.cmd(&command)).await;
        assert_eq!(
            result
                .expect("command lost bytes before reaching the device")
                .unwrap(),
            "device-result"
        );
        let console = console.lock().unwrap();
        assert_eq!(console.dropped, 0, "command overflowed the remote console");
        assert_eq!(console.aborted_lines, usize::from(fail_next_echo));
        assert_eq!(
            console.executed,
            [format!("{command}&& echo cmd-ok; echo cmd-end").into_bytes()]
        );
    }
}

// Every check below calls the real public entry point; the fixture only provides
// UART observations and side effects. In particular Ctrl-C never purges RX.
async fn assert_unresolved_entries_rejected(
    shell: &mut UbootShell,
    console: &Arc<Mutex<EchoConsole>>,
) {
    let before = console.lock().unwrap().writes.clone();
    for error in [
        shell.cmd("echo forbidden").await.unwrap_err(),
        shell.cmd_without_reply("booti").await.unwrap_err(),
        shell
            .loady(0x8000, "not-opened", |_, _| {
                panic!("loady admitted an unresolved command")
            })
            .await
            .unwrap_err(),
    ] {
        assert!(error.to_string().contains("execution uncertain"), "{error}");
    }
    assert_eq!(console.lock().unwrap().writes, before);
}

#[tokio::test]
async fn echo_grammar_and_early_execution_are_enforced() {
    // Valid formatting is skipped as a unit. Invalid grammar cannot swallow a
    // later matching byte; CR/LF cannot be hidden inside even an incomplete CSI.
    for (prefix, recoveries, uncertain) in [
        (&b"\x1b[0m"[..], 0, false),
        (&b"\x1b[1;2 m"[..], 0, false),
        (&b"\x1bX"[..], 1, false),
        (&b"\x1b[ 0m"[..], 1, false),
        (&b"\x1b[0\x00m"[..], 1, false),
        (&b"\r"[..], 0, true),
        (&b"\n"[..], 0, true),
        (&b"\x1b[0\rm"[..], 0, true),
        (&b"\x1b[\nm"[..], 0, true),
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        console.lock().unwrap().echo_prefix = Some(prefix);
        let result = shell.cmd("echo safe").await;
        if uncertain {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("offset 0"), "{error}");
            assert!(error.contains("expected 0x65"), "{error}");
            assert!(error.contains("actual 0x0"), "{error}");
            assert!(console.lock().unwrap().executed.is_empty());
            assert_unresolved_entries_rejected(&mut shell, &console).await;
        } else {
            assert_eq!(result.unwrap(), "device-result", "{prefix:?}");
            assert_eq!(console.lock().unwrap().executed.len(), 1);
        }
        assert_eq!(
            console.lock().unwrap().aborted_lines,
            recoveries,
            "{prefix:?}"
        );
    }
}

#[tokio::test]
async fn recovery_requires_a_fresh_complete_interrupt_handshake() {
    for (response, accepted) in [
        (&b"=> "[..], false),
        (&b""[..], false),
        (&b"noise<INTERRUPT>\r\n=> "[..], false),
        (&b"<INTERRUPT>\r\nnoise=> "[..], false),
        (&b"<INTERRUPT>\r\n\r\n=> "[..], false),
        (&b"<INTERRUPT>\r\n=> "[..], true),
        (&b"=> <INTERRUPT>\r\n=> "[..], true),
        (&b"[ 115.141] <INTERRUPT>\r\n=> "[..], true),
        (&b"=> [ bad] <INTERRUPT>\r\n=> "[..], false),
        (&b"bad [ 1.0] <INTERRUPT>\r\n=> "[..], false),
        (&b"=> [ 1.0] <INTERRUPT>\r\nwrong "[..], false),
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        {
            let mut fixture = console.lock().unwrap();
            // An entire OLD marker + prompt is queued behind the bad echo.
            // The new interrupt response is appended, never substituted for RX.
            fixture.echo_prefix = Some(b"!\r\n<INTERRUPT>\r\n=> ");
            fixture.interrupt_reply = Some(response);
            fixture.eof_after_interrupt = true;
        }
        let result = shell.cmd("echo fresh").await;
        assert_eq!(result.is_ok(), accepted, "{response:?}: {result:?}");
        assert_eq!(
            console.lock().unwrap().executed.len(),
            usize::from(accepted)
        );
        assert_eq!(console.lock().unwrap().aborted_lines, 1);
    }

    for first_response in [&b"\x83"[..], &b""[..]] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        {
            let mut fixture = console.lock().unwrap();
            fixture.wrong_echo = true;
            // Leave stale input in the SAME RX queue after the fresh handshake.
            // Without the final drain it will corrupt the next body's echo.
            fixture.interrupt_replies = [
                first_response,
                b"<INTERRUPT>\r\n=> \x83\r\n=> <INTERRUPT>\r\n=> ",
            ]
            .into();
        }
        let result = shell.cmd("echo fresh").await;
        assert_eq!(
            result.unwrap_or_else(|err| panic!("{first_response:?}: {err}")),
            "device-result"
        );
        let fixture = console.lock().unwrap();
        assert_eq!(
            fixture.aborted_lines, 2,
            "did not synchronize exactly twice"
        );
        assert_eq!(
            fixture.executed,
            [b"echo fresh&& echo cmd-ok; echo cmd-end".to_vec()],
            "command was replayed or corrupted"
        );
        assert_eq!(fixture.dropped, 0);
    }

    // The complete response takes longer than one idle window, but each byte
    // arrives before idle. A whole-handshake 300ms limit would reject it.
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    {
        let mut fixture = console.lock().unwrap();
        fixture.wrong_echo = true;
        fixture.interrupt_byte_interval = Some(Duration::from_millis(40));
    }
    assert_eq!(shell.cmd("echo slow").await.unwrap(), "device-result");
    let fixture = console.lock().unwrap();
    assert_eq!(fixture.aborted_lines, 1);
    assert_eq!(
        fixture.executed,
        [b"echo slow&& echo cmd-ok; echo cmd-end".to_vec()]
    );
}

#[tokio::test]
async fn exhausting_echo_attempts_cleans_the_last_partial_line() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    {
        let mut fixture = console.lock().unwrap();
        fixture.echo_prefix = Some(b"!");
        fixture.repeat_prefix = true;
    }
    let error = shell.cmd("echo first").await.unwrap_err().to_string();
    assert!(
        error.contains("offset 0: expected 0x65, actual 0x21"),
        "{error}"
    );
    {
        let mut fixture = console.lock().unwrap();
        assert_eq!(fixture.aborted_lines, 3);
        assert!(fixture.executed.is_empty());
        assert!(fixture.line.is_empty());
        fixture.echo_prefix = None;
        fixture.repeat_prefix = false;
    }
    assert_eq!(shell.cmd("echo next").await.unwrap(), "device-result");
    assert_eq!(console.lock().unwrap().executed.len(), 1);
}

#[tokio::test]
async fn transport_errors_and_missing_results_are_not_retryable() {
    for gate in [Gate::BodyWrite, Gate::NewlineWrite] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        console.lock().unwrap().fail_write = Some(gate);
        let error = shell.cmd("echo unsafe").await.unwrap_err().to_string();
        assert!(error.contains("execution uncertain"), "{error}");
        assert_eq!(console.lock().unwrap().aborted_lines, 0);
        assert_unresolved_entries_rejected(&mut shell, &console).await;
    }
    for kind in [
        ErrorKind::BrokenPipe,
        ErrorKind::UnexpectedEof,
        ErrorKind::InvalidData,
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        console.lock().unwrap().receive_error = Some(kind);
        assert!(shell.cmd("echo unsafe").await.is_err());
        assert_eq!(console.lock().unwrap().aborted_lines, 0);
        assert!(console.lock().unwrap().executed.is_empty());
        assert_unresolved_entries_rejected(&mut shell, &console).await;
    }
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().corrupt_result = true;
    let error = shell.cmd("echo once").await.unwrap_err().to_string();
    assert!(error.contains("completion marker"), "{error}");
    assert_unresolved_entries_rejected(&mut shell, &console).await;
    assert_eq!(console.lock().unwrap().executed.len(), 1);
}

#[tokio::test]
async fn identified_failure_allows_next_command_but_never_replays() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().failed_result = true;
    let error = shell.cmd("false").await.unwrap_err().to_string();
    assert!(error.contains("complete failure result"), "{error}");
    assert_eq!(console.lock().unwrap().executed.len(), 1);
    console.lock().unwrap().failed_result = false;
    assert_eq!(shell.cmd("echo next").await.unwrap(), "device-result");
    assert_eq!(console.lock().unwrap().executed.len(), 2);
}

async fn cancel_at_gate(shell: &mut UbootShell, console: &Arc<Mutex<EchoConsole>>) {
    let mut command = Box::pin(shell.cmd("echo interrupted"));
    // No arbitrary sleep: the fixture explicitly reports reaching the exact
    // Pending boundary, including writes that have not accepted any bytes yet.
    tokio::time::timeout(
        Duration::from_secs(3),
        poll_fn(|cx| {
            assert!(
                command.as_mut().poll(cx).is_pending(),
                "gate was not reached"
            );
            if console.lock().unwrap().blocked {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }),
    )
    .await
    .expect("operation did not reach its explicit Pending gate");
    drop(command);
    let mut fixture = console.lock().unwrap();
    fixture.block = None;
    fixture.blocked = false;
}

#[tokio::test]
async fn cancellation_owns_body_recovery_and_submission_across_calls() {
    for gate in [
        Gate::BodyWrite,
        Gate::BodyFlush,
        Gate::Echo,
        Gate::InterruptWrite,
        Gate::InterruptFlush,
        Gate::InterruptReply,
        Gate::NewlineWrite,
        Gate::NewlineFlush,
        Gate::Reply,
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        {
            let mut fixture = console.lock().unwrap();
            fixture.block = Some(gate);
            fixture.wrong_echo = matches!(
                gate,
                Gate::InterruptWrite | Gate::InterruptFlush | Gate::InterruptReply
            );
        }
        cancel_at_gate(&mut shell, &console).await;
        if matches!(gate, Gate::NewlineWrite | Gate::NewlineFlush | Gate::Reply) {
            assert_unresolved_entries_rejected(&mut shell, &console).await;
            assert_eq!(
                console.lock().unwrap().executed.len(),
                usize::from(gate != Gate::NewlineWrite)
            );
        } else {
            assert_eq!(
                shell.cmd("echo next").await.unwrap(),
                "device-result",
                "{gate:?}"
            );
            let fixture = console.lock().unwrap();
            assert!(fixture.aborted_lines >= 1, "{gate:?}");
            assert_eq!(
                fixture.executed,
                [b"echo next&& echo cmd-ok; echo cmd-end".to_vec()]
            );
            assert_eq!(fixture.dropped, 0, "{gate:?}");
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn echo_and_recovery_deadlines_cover_pending_io() {
    // A genuinely missing echo spends the real five-second character budget,
    // recovers and resends the entire line once. No test clock or short limit.
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().silent_echo = true;
    let started = Instant::now();
    assert_eq!(shell.cmd("echo delayed").await.unwrap(), "device-result");
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert_eq!(console.lock().unwrap().aborted_lines, 1);
    assert_eq!(console.lock().unwrap().executed.len(), 1);

    // An incomplete CSI shares the SAME character deadline; receiving its
    // parameter byte is not an acknowledgement for that command character.
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().echo_prefix = Some(b"\x1b[");
    let started = Instant::now();
    assert_eq!(shell.cmd("0").await.unwrap(), "device-result");
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert_eq!(console.lock().unwrap().aborted_lines, 1);
    assert_eq!(console.lock().unwrap().executed.len(), 1);

    // The recovery deadline includes drain and a blocked interrupt flush, not
    // only receive. Cancellation by that deadline must retain the dirty line.
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    {
        let mut fixture = console.lock().unwrap();
        fixture.wrong_echo = true;
        fixture.block = Some(Gate::InterruptFlush);
    }
    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(7), shell.cmd("echo delayed"))
        .await
        .expect("recovery exceeded its total budget")
        .unwrap_err();
    assert!(
        error.to_string().contains("command recovery timed out"),
        "{error}"
    );
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert!(console.lock().unwrap().blocked);
    assert!(console.lock().unwrap().executed.is_empty());
    console.lock().unwrap().block = None;
    assert_eq!(shell.cmd("echo recovered").await.unwrap(), "device-result");
    assert_eq!(console.lock().unwrap().aborted_lines, 2);

    // Repeated idle timeouts cannot restart the total budget; an always-ready
    // noisy stream must not starve it OR other tasks on this single thread.
    let mut scheduling = Vec::new();
    for noise in [
        None,
        Some(RecoveryNoise::Interrupt),
        Some(RecoveryNoise::Drain),
    ] {
        let console = Arc::new(Mutex::new(EchoConsole::default()));
        let mut shell = echo_shell(&console).await;
        let sibling = noise.map(|_| {
            let (started, observed) = tokio::sync::oneshot::channel();
            console.lock().unwrap().noise_started = Some(started);
            tokio::spawn(async move {
                // Progress before the first continuously-ready read is not
                // evidence that the receive loop cooperates.
                observed.await.expect("continuous noise was never read");
            })
        });
        {
            let mut fixture = console.lock().unwrap();
            fixture.wrong_echo = true;
            fixture.interrupt_reply = Some(b"\x83");
            fixture.continuous_noise = noise;
        }
        let started = Instant::now();
        let error = tokio::time::timeout(Duration::from_secs(7), shell.cmd("echo noise"))
            .await
            .expect("interrupt receive exceeded the shared recovery budget")
            .unwrap_err();
        if let Some(sibling) = sibling {
            // No await between recovery returning and this snapshot: a sibling
            // first scheduled AFTER the deadline cannot make the test pass.
            scheduling.push((noise.unwrap(), sibling.is_finished()));
            console.lock().unwrap().noise_started.take();
            sibling.await.unwrap();
        }
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(7));
        {
            let mut fixture = console.lock().unwrap();
            assert!(fixture.executed.is_empty());
            if noise.is_none() {
                assert!(fixture.aborted_lines > 1);
            } else {
                assert_eq!(
                    fixture.aborted_lines,
                    usize::from(noise == Some(RecoveryNoise::Interrupt)),
                    "noise must exercise the intended recovery loop"
                );
            }
            fixture.interrupt_reply = None;
            fixture.continuous_noise = None;
        }
        assert_eq!(shell.cmd("echo recovered").await.unwrap(), "device-result");
        assert_eq!(
            console.lock().unwrap().executed,
            [b"echo recovered&& echo cmd-ok; echo cmd-end".to_vec()],
            "the timed-out command must not be submitted or replayed"
        );
    }
    assert!(
        scheduling.iter().all(|(_, progressed)| *progressed),
        "continuous RX noise starved sibling progress during recovery: {scheduling:?}"
    );
}

#[tokio::test]
async fn raw_boot_preserves_unacknowledged_protocol_and_stream_handoff() {
    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    shell
        .cmd_without_reply("booti 0x8000 - 0x9000")
        .await
        .unwrap();
    assert_eq!(console.lock().unwrap().writes, b"booti 0x8000 - 0x9000\n");
    assert_eq!(console.lock().unwrap().aborted_lines, 0);
    assert!(shell.tx.take().is_some());
    assert!(shell.rx.take().is_some());

    let console = Arc::new(Mutex::new(EchoConsole::default()));
    let mut shell = echo_shell(&console).await;
    console.lock().unwrap().block = Some(Gate::BodyWrite);
    cancel_at_gate(&mut shell, &console).await;
    shell.cmd_without_reply("booti").await.unwrap();
    assert_eq!(console.lock().unwrap().writes, b"\x03booti\n");
    assert_eq!(console.lock().unwrap().aborted_lines, 1);
}
