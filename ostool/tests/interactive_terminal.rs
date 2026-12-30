//! Isolated PTY fixtures: never change the test runner's own terminal or signals.
#![cfg(target_os = "linux")]

use std::{
    fs::File,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[path = "../src/cli_signals.rs"]
mod cli_signals;

use rustix::{
    fs::{Mode, OFlags, fcntl_getfl, fcntl_setfl},
    process::{Pid, Signal, kill_process},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
    termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr},
};

struct Fixture {
    child: Child,
    master: File,
    slave: File,
    original: Termios,
    flags: OFlags,
    capture: TcpStream,
}

impl Fixture {
    fn start(scenario: &str, delay_ms: u64) -> Self {
        let master =
            openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let slave = rustix::fs::open(
            ptsname(&master, Vec::new()).unwrap(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        let slave = File::from(slave);
        let mut original = tcgetattr(&slave).unwrap();
        original.local_modes.insert(LocalModes::ICANON);
        // Preserve an intentionally disabled ECHO: restoration must not force it on.
        original.local_modes.remove(LocalModes::ECHO);
        tcsetattr(&slave, OptionalActions::Now, &original).unwrap();
        let flags = fcntl_getfl(&slave).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "terminal_child", "--ignored", "--nocapture"])
            .env("OSTOOL_TERMINAL_FIXTURE", scenario)
            .env(
                "OSTOOL_TERMINAL_CAPTURE",
                listener.local_addr().unwrap().to_string(),
            )
            .env("OSTOOL_TERMINAL_DELAY", delay_ms.to_string())
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut fixture = Self {
            child,
            master: File::from(master),
            slave,
            original,
            flags,
            capture: loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline);
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e}"),
                }
            },
        };
        fixture
            .capture
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // Child sends readiness only after the terminal loop enters raw mode.
        let mut ready = [0];
        fixture.capture.read_exact(&mut ready).unwrap();
        assert_eq!(ready, [b'R']);
        if matches!(scenario, "signal" | "exit" | "paste" | "error") {
            assert!(
                !tcgetattr(&fixture.slave)
                    .unwrap()
                    .local_modes
                    .contains(LocalModes::ICANON)
            );
        }
        fixture
    }

    fn wait_and_check_restored(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "fixture failed: {status}");
                break;
            }
            assert!(Instant::now() < deadline, "terminal did not stop");
            thread::sleep(Duration::from_millis(5));
        }
        let restored = tcgetattr(&self.slave).unwrap();
        assert_eq!(restored.input_modes, self.original.input_modes);
        assert_eq!(restored.output_modes, self.original.output_modes);
        assert_eq!(restored.control_modes, self.original.control_modes);
        assert_eq!(restored.local_modes, self.original.local_modes);
        assert_eq!(
            format!("{:?}", restored.special_codes),
            format!("{:?}", self.original.special_codes)
        );
        assert_eq!(restored.input_speed(), self.original.input_speed());
        assert_eq!(restored.output_speed(), self.original.output_speed());
        assert_eq!(fcntl_getfl(&self.slave).unwrap(), self.flags);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn restores_terminal_after_exit_signals_errors_cancellation_and_panic() {
    for signal in [Signal::TERM, Signal::HUP, Signal::INT] {
        let mut fixture = Fixture::start("signal", 0);
        kill_process(Pid::from_raw(fixture.child.id() as i32).unwrap(), signal).unwrap();
        fixture.wait_and_check_restored();
    }
    let mut fixture = Fixture::start("signal_cleanup", 0);
    kill_process(
        Pid::from_raw(fixture.child.id() as i32).unwrap(),
        Signal::TERM,
    )
    .unwrap();
    let mut cleanup = [0];
    fixture.capture.read_exact(&mut cleanup).unwrap();
    assert_eq!(cleanup, [b'C']);
    assert_eq!(
        tcgetattr(&fixture.slave).unwrap().local_modes,
        fixture.original.local_modes
    );
    kill_process(
        Pid::from_raw(fixture.child.id() as i32).unwrap(),
        Signal::HUP,
    )
    .unwrap();
    fixture.wait_and_check_restored();
    let mut fixture = Fixture::start("exit", 500);
    fixture.master.write_all(b"pending input\x01x").unwrap();
    fixture.wait_and_check_restored();
    for scenario in ["error", "cancel", "panic"] {
        let mut fixture = Fixture::start(scenario, 0);
        if scenario == "error" {
            fixture.master.write_all(b"z").unwrap();
        }
        fixture.wait_and_check_restored();
    }
}

#[test]
fn paced_paste_preserves_bytes_and_processes_output() {
    for delay in [0, 20] {
        let mut fixture = Fixture::start("paste", delay);
        let paste = b"\x1b[200~hello \xe4\xb8\xad\xe6\x96\x87\x03\r\x1b[201~";
        fixture.master.write_all(paste).unwrap();
        let mut observed = Vec::new();
        let mut probe_seen = false;
        while observed.len() < paste.len() || (delay > 0 && !probe_seen) {
            let mut frame = [0; 1];
            fixture.capture.read_exact(&mut frame).unwrap();
            if frame[0] == 0xff {
                // Incoming output and programmatic sends must bypass the paste queue.
                probe_seen = true;
                continue;
            }
            observed.push(frame[0]);
        }
        assert_eq!(observed, paste);
        assert_eq!(probe_seen, delay > 0);
        fixture.master.write_all(b"\x01x").unwrap();
        fixture.wait_and_check_restored();
    }
}

#[test]
fn overflowing_paste_fails_without_waiting_for_queue_to_drain() {
    let mut fixture = Fixture::start("overflow", 1000);
    fcntl_setfl(&fixture.master, OFlags::RDWR | OFlags::NONBLOCK).unwrap();
    let paste = vec![b'a'; 72 * 1024];
    let mut sent = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while sent < paste.len() {
        match fixture.master.write(&paste[sent..]) {
            Ok(n) => sent += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if fixture.child.try_wait().unwrap().is_some() {
                    break;
                }
                assert!(Instant::now() < deadline, "overflow blocked keyboard input");
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("paste failed: {e}"),
        }
    }
    fixture.wait_and_check_restored();
}

#[test]
fn library_terminal_does_not_install_process_signal_handlers() {
    use std::os::unix::process::ExitStatusExt;
    let mut fixture = Fixture::start("library_signal", 0);
    fixture.master.write_all(b"\x01x").unwrap();
    let mut ready = [0];
    fixture.capture.read_exact(&mut ready).unwrap();
    assert_eq!(ready, [b'L']);
    kill_process(
        Pid::from_raw(fixture.child.id() as i32).unwrap(),
        Signal::TERM,
    )
    .unwrap();
    assert_eq!(
        fixture.child.wait().unwrap().signal(),
        Some(Signal::TERM.as_raw())
    );
    assert_eq!(
        tcgetattr(&fixture.slave).unwrap().local_modes,
        fixture.original.local_modes
    );
}

#[test]
fn board_connect_rejects_non_tty_before_network_or_config_access() {
    let temp = tempfile::tempdir().unwrap();
    for (stdin_is_tty, stdout_is_tty) in [(false, false), (true, false), (false, true)] {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let slave = File::from(
            rustix::fs::open(
                ptsname(&master, Vec::new()).unwrap(),
                OFlags::RDWR | OFlags::NOCTTY,
                Mode::empty(),
            )
            .unwrap(),
        );
        let output = Command::new(env!("CARGO_BIN_EXE_ostool"))
            .args([
                "board",
                "connect",
                "-b",
                "fixture",
                "--server",
                "invalid-url",
            ])
            .env("HOME", temp.path())
            .stdin(if stdin_is_tty {
                Stdio::from(slave.try_clone().unwrap())
            } else {
                Stdio::null()
            })
            .stdout(if stdout_is_tty {
                Stdio::from(slave)
            } else {
                Stdio::piped()
            })
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("requires a TTY"));
        assert!(!temp.path().join(".ostool").exists());
    }
}

#[test]
fn service_status_fits_a_one_mib_main_stack() {
    // Match the stack budget that exposed the Windows debug CLI regression.
    // Use an empty service directory so the check cannot affect a running instance.
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new("sh")
        .args([
            "-c",
            r#"ulimit -c 0 && ulimit -s 1024 && exec "$0" service status"#,
        ])
        .arg(env!("CARGO_BIN_EXE_ostool"))
        .env("OSTOOL_SERVICE_DIR", temp.path().join("service"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("local service is stopped"));
}

#[test]
fn cli_releases_acquired_session_on_signal() {
    assert_release_during_stalled_heartbeat("connect", Signal::TERM);
}

#[test]
fn board_run_releases_session_on_sigint_during_setup() {
    assert_release_during_stalled_heartbeat("run", Signal::INT);
}

fn assert_release_during_stalled_heartbeat(command: &'static str, signal: Signal) {
    use std::io::{BufRead, BufReader};
    let (ready, acquired) = std::sync::mpsc::channel();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut stalled = Vec::new();
        let expected = if command == "run" { 2 } else { 1 };
        loop {
            let (mut socket, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "CLI did not release session");
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut request = String::new();
            assert!(reader.read_line(&mut request).unwrap() > 0);
            let mut size = 0;
            loop {
                let mut header = String::new();
                assert!(reader.read_line(&mut header).unwrap() > 0);
                if header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    size = value.trim().parse::<usize>().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; size]).unwrap();
            let released = request.starts_with("DELETE /api/v1/sessions/fixture ");
            let body = if released {
                String::new()
            } else if request.contains("/heartbeat ") || request.contains("/boot-profile ") {
                // Keep these responses pending until we see a separate DELETE.
                // For board run, wait until both setup and heartbeat have started.
                stalled.push(socket);
                if stalled.len() == expected {
                    ready.send(()).unwrap();
                }
                continue;
            } else {
                assert!(request.starts_with("POST /api/v1/sessions "));
                serde_json::json!({"session_id":"fixture","board_id":"fixture-1","lease_expires_at":"2099-01-01T00:00:00Z","serial_available":false,"boot_mode":"uboot","ws_url":null}).to_string()
            };
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            if released {
                break;
            }
        }
    });
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let slave = File::from(
        rustix::fs::open(
            ptsname(&master, Vec::new()).unwrap(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap(),
    );
    let temp = tempfile::tempdir().unwrap();
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut cli = Command::new(env!("CARGO_BIN_EXE_ostool"));
    cli.current_dir(temp.path())
        .args([
            "board",
            command,
            "-b",
            "fixture",
            "--server",
            &format!("http://{address}"),
        ])
        .env("HOME", temp.path())
        .stdin(slave.try_clone().unwrap())
        .stdout(slave);
    if command == "run" {
        // Isolate board settings without hiding the toolchain from cargo metadata.
        let home = std::env::home_dir().unwrap();
        for (key, dir) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            if std::env::var_os(key).is_none() {
                cli.env(key, home.join(dir));
            }
        }
        std::fs::create_dir(temp.path().join("src")).unwrap();
        std::fs::write(temp.path().join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.0.0'\nedition='2024'\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(
            temp.path().join(".build.toml"),
            "[system.Custom]\nbuild_cmd='cp /bin/true guest.elf'\nelf_path='guest.elf'\n",
        )
        .unwrap();
        std::fs::write(
            temp.path().join(".board.toml"),
            "board_type='fixture'\nauth_mode='disabled'\nsession_files=['guest.elf']\n",
        )
        .unwrap();
    }
    let mut child = ChildGuard(cli.spawn().unwrap());
    let child = &mut child.0;
    acquired
        .recv_timeout(Duration::from_secs(12))
        .expect("session did not reach heartbeat");
    kill_process(Pid::from_raw(child.id() as i32).unwrap(), signal).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert_eq!(status.code(), Some(1));
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("CLI did not stop after signal");
        }
        thread::sleep(Duration::from_millis(5));
    }
    server.join().unwrap();
}

#[test]
#[ignore = "subprocess fixture, invoked by PTY tests"]
fn terminal_child() {
    let scenario = std::env::var("OSTOOL_TERMINAL_FIXTURE").unwrap();
    let mut capture =
        TcpStream::connect(std::env::var("OSTOOL_TERMINAL_CAPTURE").unwrap()).unwrap();
    let delay = std::env::var("OSTOOL_TERMINAL_DELAY")
        .unwrap()
        .parse()
        .unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (inbound_tx, inbound_rx) = tokio::sync::mpsc::unbounded_channel();
            let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
            inbound_tx.send(b"READY".to_vec()).unwrap();
            let mut probe = (scenario == "paste" && delay > 0).then(|| inbound_tx.clone());
            let mut writer = capture.try_clone().unwrap();
            let fail_transport = scenario == "error";
            let transport = tokio::spawn(async move {
                if fail_transport {
                    return;
                }
                while let Some(bytes) = outbound_rx.recv().await {
                    for byte in bytes {
                        writer.write_all(&[byte]).unwrap();
                        if let Some(probe) = probe.take() {
                            probe.send(vec![b'Q']).unwrap();
                        }
                    }
                }
            });
            let callback_scenario = scenario.clone();
            let mut signals = scenario
                .starts_with("signal")
                .then(cli_signals::Signals::new)
                .transpose()
                .unwrap();
            let mut cleanup_capture = capture.try_clone().unwrap();
            let mut library_capture = capture.try_clone().unwrap();
            let run_cleanup = scenario == "signal_cleanup";
            let mut task = tokio::spawn(async move {
                let terminal = ostool::sterm::AsyncTerminal::new(Default::default())
                    .with_input_delay(Duration::from_millis(delay))
                    .run(inbound_rx, outbound_tx, move |handle, byte| {
                        if byte == b'Q' {
                            handle.send_after(Duration::ZERO, vec![0xff]);
                        }
                        if byte == b'R' {
                            capture.write_all(b"R").unwrap();
                            if callback_scenario == "panic" {
                                panic!("fixture panic");
                            }
                        }
                    });
                if let Some(signals) = signals.as_mut() {
                    let result = signals.run(terminal).await;
                    if run_cleanup {
                        assert!(result.is_err());
                        cleanup_capture.write_all(b"C").unwrap();
                        assert!(
                            signals
                                .run(std::future::pending::<anyhow::Result<()>>())
                                .await
                                .is_err()
                        );
                    }
                    result
                } else {
                    terminal.await
                }
            });
            match scenario.as_str() {
                "cancel" => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    task.abort();
                    assert!(task.await.unwrap_err().is_cancelled());
                }
                "error" => {
                    assert!(task.await.unwrap().is_err());
                }
                "panic" => assert!(task.await.unwrap_err().is_panic()),
                _ => {
                    let result = tokio::time::timeout(Duration::from_secs(10), &mut task)
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(
                        result.is_err(),
                        scenario.starts_with("signal") || scenario == "overflow"
                    );
                    if scenario == "overflow" {
                        assert!(result.unwrap_err().to_string().contains("64 KiB"));
                    }
                }
            }
            drop(inbound_tx);
            transport.await.unwrap();
            if scenario == "library_signal" {
                library_capture.write_all(b"L").unwrap();
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
}
