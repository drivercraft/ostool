//! Async U-Boot shell communication over runtime-neutral futures I/O.

#[macro_use]
extern crate log;

use std::{
    borrow::Cow,
    io::{Error, ErrorKind, Result, Seek, stdout},
    path::PathBuf,
    pin::Pin,
    sync::OnceLock,
    task::{Context, Poll},
    time::Duration,
};

use futures::{
    AsyncReadExt, AsyncWriteExt,
    future::{Either, FutureExt, select},
    io::{AllowStdIo, AsyncRead, AsyncWrite},
    pin_mut,
};
use futures_timer::Delay;
use regex::Regex;

mod command;
mod network;
pub use network::NetworkProtocol;

/// CRC16-CCITT checksum implementation.
pub mod crc;

/// YMODEM file transfer protocol implementation.
pub mod ymodem;

macro_rules! dbg {
    ($($arg:tt)*) => {{
        debug!("$ {}", &std::fmt::format(format_args!($($arg)*)));
    }};
}

const CTRL_C: u8 = 0x03;
const INT_STR: &str = "<INTERRUPT>";
const INT: &[u8] = INT_STR.as_bytes();
const LOADY_MAX_ATTEMPTS: usize = 3;
const LOADY_RETRY_DELAY: Duration = Duration::from_millis(300);

type Tx = Box<dyn AsyncWrite + Send + Unpin>;
type Rx = Box<dyn AsyncRead + Send + Unpin>;

fn normalize_interrupt_prompt(prompt: &str) -> Cow<'_, str> {
    static TIMESTAMP_PROMPT: OnceLock<Regex> = OnceLock::new();
    let timestamp_prompt = TIMESTAMP_PROMPT.get_or_init(|| {
        Regex::new(r"^(?:(.+?) )?\[\s*\d+\.\d+\] $")
            .expect("built-in U-Boot timestamp prompt regex must compile")
    });

    let Some(captures) = timestamp_prompt.captures(prompt) else {
        return Cow::Borrowed(prompt);
    };
    let prompt = captures.get(1).map_or("=>", |matched| matched.as_str());
    Cow::Owned(format!("{prompt} "))
}

pub struct UbootShell {
    /// Transmit stream for sending bytes to U-Boot.
    pub tx: Option<Tx>,
    /// Receive stream for reading bytes from U-Boot.
    pub rx: Option<Rx>,
    /// Shell prompt prefix detected during initialization.
    perfix: String,
    command_phase: command::CommandPhase,
}

impl UbootShell {
    pub async fn new(
        tx: impl AsyncWrite + Send + Unpin + 'static,
        rx: impl AsyncRead + Send + Unpin + 'static,
    ) -> Result<Self> {
        let mut shell = Self {
            tx: Some(Box::new(tx)),
            rx: Some(Box::new(rx)),
            perfix: String::new(),
            command_phase: command::CommandPhase::Ready,
        };
        shell.wait_for_shell().await?;
        debug!("shell ready, perfix: `{}`", shell.perfix);
        Ok(shell)
    }

    fn rx(&mut self) -> &mut Rx {
        self.rx.as_mut().unwrap()
    }

    fn tx(&mut self) -> &mut Tx {
        self.tx.as_mut().unwrap()
    }

    async fn wait_for_interrupt(&mut self) -> Result<Vec<u8>> {
        let mut history = Vec::new();
        let mut interrupt_line = Vec::new();
        let interval = Duration::from_millis(20);
        let mut last_interrupt = std::time::Instant::now() - interval;
        let mut batch = 0;

        debug!("wait for interrupt");
        loop {
            command::yield_read_batch(&mut batch).await;
            if last_interrupt.elapsed() >= interval {
                self.tx().write_all(&[CTRL_C]).await?;
                self.tx().flush().await?;
                last_interrupt = std::time::Instant::now();
            }

            match self.read_byte_with_timeout(interval).await {
                Ok(ch) => {
                    history.push(ch);
                    if history.last() == Some(&b'\n') {
                        let line = history.trim_ascii_end();
                        dbg!("{}", String::from_utf8_lossy(line));
                        let interrupted = line.ends_with(INT);
                        if interrupted {
                            interrupt_line.extend_from_slice(line);
                        }
                        history.clear();
                        if interrupted {
                            break;
                        }
                    }
                }
                Err(err) if err.kind() == ErrorKind::TimedOut => {}
                Err(err) => return Err(err),
            }
        }

        Ok(interrupt_line)
    }

    async fn read_until_idle(&mut self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut batch = 0;
        loop {
            command::yield_read_batch(&mut batch).await;
            match self
                .read_byte_with_timeout(Duration::from_millis(300))
                .await
            {
                Ok(byte) => bytes.push(byte),
                Err(err) if err.kind() == ErrorKind::TimedOut => return Ok(bytes),
                Err(err) => return Err(err),
            }
        }
    }

    async fn clear_shell(&mut self) -> Result<()> {
        self.read_until_idle().await.map(|_| ())
    }

    async fn wait_for_shell(&mut self) -> Result<()> {
        let mut line = self.wait_for_interrupt().await?;
        debug!("got {}", String::from_utf8_lossy(&line));
        line.resize(line.len().saturating_sub(INT.len()), 0);
        let line = String::from_utf8_lossy(&line);
        let line = normalize_interrupt_prompt(&line);
        if line.is_empty() {
            let prompt = self.read_until_idle().await?;
            let prompt = String::from_utf8_lossy(&prompt);
            self.perfix = prompt
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default()
                .to_string();
            if self.perfix.is_empty() {
                return Err(Error::new(ErrorKind::InvalidData, "U-Boot prompt is empty"));
            }
        } else {
            self.perfix = line.to_string();
            self.clear_shell().await?;
        }
        Ok(())
    }

    async fn read_byte(&mut self) -> Result<u8> {
        self.read_byte_with_timeout(Duration::from_secs(5)).await
    }

    async fn read_byte_with_timeout(&mut self, timeout_limit: Duration) -> Result<u8> {
        let mut buff = [0u8; 1];
        let start = std::time::Instant::now();

        loop {
            let read = self.rx().read_exact(&mut buff).fuse();
            let delay = Delay::new(Duration::from_millis(200)).fuse();
            pin_mut!(read, delay);

            match select(read, delay).await {
                Either::Left((Ok(_), _)) => return Ok(buff[0]),
                Either::Left((Err(err), _)) => return Err(err),
                Either::Right((_, _)) => {
                    if start.elapsed() > timeout_limit {
                        return Err(Error::new(ErrorKind::TimedOut, "Timeout"));
                    }
                }
            }
        }
    }

    pub async fn wait_for_reply(&mut self, val: &str) -> Result<String> {
        let mut reply = Vec::new();
        let mut display = Vec::new();
        debug!("wait for `{val}`");

        loop {
            let byte = self.read_byte().await?;
            reply.push(byte);
            display.push(byte);
            if byte == b'\n' {
                dbg!("{}", String::from_utf8_lossy(&display).trim_end());
                display.clear();
            }

            if reply.ends_with(val.as_bytes()) {
                dbg!("{}", String::from_utf8_lossy(&display).trim_end());
                break;
            }
        }

        Ok(String::from_utf8_lossy(&reply)
            .trim()
            .trim_end_matches(&self.perfix)
            .to_string())
    }

    /// Runs a single-line command, retrying only recoverable pre-submission echo failures.
    pub async fn cmd(&mut self, cmd: &str) -> Result<String> {
        let timestamped = self.submit_command(cmd).await?;
        let reply = self
            .command_result(network::reply_timing(cmd), timestamped, |_| Ok(()))
            .await?;
        if !reply.success {
            return Err(Error::other(
                "U-Boot command failed; complete failure result received (not replayed)",
            ));
        }
        Ok(reply.output)
    }

    pub async fn set_env(
        &mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<()> {
        self.cmd(&format!("setenv {} {}", name.into(), value.into()))
            .await?;
        Ok(())
    }

    pub async fn env(&mut self, name: impl Into<String>) -> Result<String> {
        let name = name.into();
        let s = self.cmd(&format!("echo ${name}")).await?;
        let parts = s
            .split('\n')
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>();
        let value = parts
            .last()
            .ok_or(Error::new(
                ErrorKind::NotFound,
                format!("env {name} not found"),
            ))?
            .to_string();
        Ok(value)
    }

    pub async fn env_int(&mut self, name: impl Into<String>) -> Result<usize> {
        let name = name.into();
        let line = self.env(&name).await?;
        debug!("env {name} = {line}");

        parse_int(&line).ok_or(Error::new(
            ErrorKind::InvalidData,
            format!("env {name} is not a number"),
        ))
    }

    // A zero-byte transfer can succeed without updating filesize. The runner
    // owns bootm, even when autostart was enabled in the saved environment.
    async fn prepare_transfer(&mut self) -> Result<()> {
        self.cmd("setenv autostart no && setenv filesize 0").await?;
        Ok(())
    }

    async fn verify_filesize(&mut self, expected: u64) -> Result<()> {
        check_filesize(&self.cmd("echo $filesize").await?, expected)
    }

    pub async fn loady(
        &mut self,
        addr: usize,
        file: impl Into<PathBuf>,
        on_progress: impl Fn(usize, usize),
    ) -> Result<String> {
        self.loady_inner(addr, file.into(), None, on_progress, |_| Ok(()))
            .await
    }

    /// Send a FIT over YMODEM and verify U-Boot's byte count before booting.
    /// A rejected reply or size mismatch is terminal, never a reason to retransmit.
    pub async fn loady_checked(
        &mut self,
        addr: usize,
        file: impl Into<PathBuf>,
        expected_size: u64,
        on_progress: impl Fn(usize, usize),
        on_reply: impl FnMut(&str) -> Result<()>,
    ) -> Result<String> {
        if expected_size == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "empty FIT image"));
        }
        self.loady_inner(
            addr,
            file.into(),
            Some(expected_size),
            on_progress,
            on_reply,
        )
        .await
    }

    async fn loady_inner(
        &mut self,
        addr: usize,
        file: PathBuf,
        expected_size: Option<u64>,
        on_progress: impl Fn(usize, usize),
        mut on_reply: impl FnMut(&str) -> Result<()>,
    ) -> Result<String> {
        self.admit_command().await?;
        // Validate the local image before touching the receiver. Retries must
        // read the same open file even if the path is replaced meanwhile.
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "file name must be valid UTF-8"))?;
        let mut source = std::fs::File::open(&file)?;
        let len = source.metadata()?.len();
        if let Some(expected) = expected_size
            && len != expected
        {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("local FIT size mismatch: expected {expected} bytes, got {len}"),
            ));
        }
        let size = usize::try_from(len).map_err(Error::other)?;
        for attempt in 1..=LOADY_MAX_ATTEMPTS {
            if attempt > 1 {
                source.rewind()?;
            }
            if expected_size.is_some() {
                self.prepare_transfer().await?;
            }
            match self
                .loady_once(addr, &mut source, name, size, &on_progress)
                .await
            {
                Ok(reply) => {
                    self.command_phase = command::CommandPhase::Ready;
                    if let Some(expected) = expected_size {
                        on_reply(&reply)?;
                        check_loady_report(&reply, expected)?;
                        self.verify_filesize(expected).await?;
                    }
                    return Ok(reply);
                }
                // A silent receiver may still interpret writes as binary data.
                Err(err) if err.kind() == ErrorKind::TimedOut => return Err(err),
                Err(err) if attempt < LOADY_MAX_ATTEMPTS => {
                    warn!(
                        "loady attempt {attempt}/{LOADY_MAX_ATTEMPTS} failed: {err}; retrying..."
                    );
                    command::bounded(
                        ymodem::RESPONSE_TIMEOUT,
                        "loady recovery",
                        self.wait_for_shell(),
                    )
                    .await
                    .map_err(|recover_err| {
                        Error::other(format!(
                            "loady attempt {attempt} failed and shell recovery failed: \
                             {recover_err}",
                        ))
                    })?;
                    self.command_phase = command::CommandPhase::Ready;
                    Delay::new(LOADY_RETRY_DELAY).await;
                }
                Err(err) => {
                    return Err(Error::other(format!(
                        "loady failed after {LOADY_MAX_ATTEMPTS} attempts: {err}"
                    )));
                }
            }
        }

        unreachable!("LOADY_MAX_ATTEMPTS must be greater than zero")
    }

    async fn loady_once(
        &mut self,
        addr: usize,
        source: &mut std::fs::File,
        name: &str,
        size: usize,
        on_progress: &impl Fn(usize, usize),
    ) -> Result<String> {
        let mut file = AllowStdIo::new(source);
        let crc = command::bounded(ymodem::RESPONSE_TIMEOUT, "loady handshake", async {
            self.clear_shell().await?;
            self.write_raw_command(&format!("loady {addr:#x}")).await?;
            self.wait_for_load_crc().await
        })
        .await?;
        let mut protocol = ymodem::Ymodem::new(crc);

        on_progress(0, size);
        protocol
            .send(self, &mut file, name, size, |sent| on_progress(sent, size))
            .await?;
        command::bounded(
            ymodem::RESPONSE_TIMEOUT,
            "loady completion",
            self.read_prompt_reply(command::ReplyTiming::default(), |_| Ok(())),
        )
        .await
    }

    async fn wait_for_load_crc(&mut self) -> Result<bool> {
        let mut reply = Vec::new();
        let mut batch = 0;
        loop {
            command::yield_read_batch(&mut batch).await;
            let byte = self.read_byte().await?;
            print_raw(&[byte]).await?;
            if matches!(byte, b'\r' | b'\n') {
                reply.clear();
                continue;
            }
            reply.push(byte);
            let res = String::from_utf8_lossy(&reply);
            // The preceding U-Boot banner can contain hex digits such as 0x0C000000.
            if byte == ymodem::CRC
                && command::strip_board_timestamp(res.trim_start()).trim_start() == "C"
            {
                return Ok(true);
            }
            if res.contains("try 'help'") {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("U-Boot loady failed: {res}"),
                ));
            }
        }
    }
}

// U-Boot stores filesize as hexadecimal, even for digit-only values.
fn check_filesize(value: &str, expected: u64) -> Result<()> {
    let value = value.trim();
    let hex = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    let size = u64::from_str_radix(hex, 16).map_err(|_| {
        Error::new(
            ErrorKind::InvalidData,
            format!("invalid U-Boot filesize: {value:?}"),
        )
    })?;
    if size != expected {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("U-Boot filesize mismatch: expected {expected} bytes, got {size}"),
        ));
    }
    Ok(())
}

fn check_loady_report(reply: &str, expected: u64) -> Result<()> {
    for line in reply.lines() {
        // Some builds omit the summary. Always verify the environment as well.
        if let Some((_, summary)) = line.split_once("## Total Size")
            && let Some(value) = summary.trim_start().strip_prefix('=')
            && let Some(hex) = value.split_whitespace().next()
            && (hex.starts_with("0x") || hex.starts_with("0X"))
        {
            check_filesize(hex, expected)?;
        }
    }
    Ok(())
}

impl AsyncRead for UbootShell {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<Result<usize>> {
        let this = self.get_mut();
        Pin::new(this.rx.as_mut().unwrap().as_mut()).poll_read(cx, buf)
    }
}

impl AsyncWrite for UbootShell {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<Result<usize>> {
        let this = self.get_mut();
        Pin::new(this.tx.as_mut().unwrap().as_mut()).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let this = self.get_mut();
        Pin::new(this.tx.as_mut().unwrap().as_mut()).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let this = self.get_mut();
        Pin::new(this.tx.as_mut().unwrap().as_mut()).poll_close(cx)
    }
}

fn parse_int(line: &str) -> Option<usize> {
    let mut line = line.trim();
    let mut radix = 10;
    if line.starts_with("0x") {
        line = &line[2..];
        radix = 16;
    }
    u64::from_str_radix(line, radix)
        .ok()
        .map(|value| value as usize)
}

async fn print_raw(buff: &[u8]) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        print_raw_win(buff);
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut out = AllowStdIo::new(stdout());
        out.write_all(buff).await
    }
}

#[cfg(target_os = "windows")]
fn print_raw_win(buff: &[u8]) {
    use std::sync::Mutex;
    static PRINT_BUFF: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    let mut g = PRINT_BUFF.lock().unwrap();
    g.extend_from_slice(buff);

    if g.ends_with(b"\n") {
        let s = String::from_utf8_lossy(&g[..]);
        println!("{}", s.trim());
        g.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        fs,
        sync::{Arc, Mutex},
    };

    use super::*;

    #[derive(Clone)]
    struct InterruptTx {
        response: Arc<Mutex<VecDeque<u8>>>,
        interrupt_output: &'static [u8],
    }

    impl AsyncWrite for InterruptTx {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<Result<usize>> {
            if buf == [CTRL_C] {
                self.response.lock().unwrap().extend(self.interrupt_output);
            }
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct InterruptRx {
        response: Arc<Mutex<VecDeque<u8>>>,
    }

    impl AsyncRead for InterruptRx {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut [u8],
        ) -> Poll<Result<usize>> {
            let mut response = self.response.lock().unwrap();
            if response.is_empty() {
                return Poll::Pending;
            }
            let count = buf.len().min(response.len());
            for slot in &mut buf[..count] {
                *slot = response.pop_front().unwrap();
            }
            Poll::Ready(Ok(count))
        }
    }

    #[tokio::test]
    async fn detects_prompt_printed_before_interrupt_marker() -> Result<()> {
        let response = Arc::new(Mutex::new(VecDeque::new()));
        let shell = UbootShell::new(
            InterruptTx {
                response: response.clone(),
                interrupt_output: b"=> <INTERRUPT>\n=> ",
            },
            InterruptRx { response },
        )
        .await?;

        assert_eq!(shell.perfix, "=> ");
        Ok(())
    }

    #[tokio::test]
    async fn detects_prompt_printed_after_interrupt_line() -> Result<()> {
        let response = Arc::new(Mutex::new(VecDeque::new()));
        let shell = UbootShell::new(
            InterruptTx {
                response: response.clone(),
                interrupt_output: b"<INTERRUPT>\n=> ",
            },
            InterruptRx { response },
        )
        .await?;

        assert_eq!(shell.perfix, "=> ");
        Ok(())
    }

    #[tokio::test]
    async fn detects_prompt_after_repeated_interrupt_output() -> Result<()> {
        let response = Arc::new(Mutex::new(VecDeque::new()));
        let shell = UbootShell::new(
            InterruptTx {
                response: response.clone(),
                interrupt_output: b"<INTERRUPT>\n=> <INTERRUPT>\n=> ",
            },
            InterruptRx { response },
        )
        .await?;

        assert_eq!(shell.perfix, "=> ");
        Ok(())
    }

    #[tokio::test]
    async fn filters_timestamp_after_prompt_in_interrupt_line() -> Result<()> {
        let response = Arc::new(Mutex::new(VecDeque::new()));
        let shell = UbootShell::new(
            InterruptTx {
                response: response.clone(),
                interrupt_output: b"=> [   2.209] <INTERRUPT>\n",
            },
            InterruptRx { response },
        )
        .await?;

        assert_eq!(shell.perfix, "=> ");
        Ok(())
    }

    #[tokio::test]
    async fn filters_timestamp_only_interrupt_line_to_default_prompt() -> Result<()> {
        let response = Arc::new(Mutex::new(VecDeque::new()));
        let shell = UbootShell::new(
            InterruptTx {
                response: response.clone(),
                interrupt_output: b"[ 115.141] <INTERRUPT>\n",
            },
            InterruptRx { response },
        )
        .await?;

        assert_eq!(shell.perfix, "=> ");
        Ok(())
    }

    #[derive(Default)]
    struct LoadyScript {
        reads: VecDeque<u8>,
        writes: Vec<u8>,
        command: Vec<u8>,
        loady_count: usize,
        filesize: Option<&'static str>,
        summary: Option<&'static str>,
        interrupted: bool,
        accepting_commands: bool,
    }

    impl LoadyScript {
        fn queue_read(&mut self, bytes: impl AsRef<[u8]>) {
            self.reads.extend(bytes.as_ref());
        }

        fn handle_write(&mut self, bytes: &[u8]) {
            self.writes.extend_from_slice(bytes);

            if bytes == [CTRL_C] {
                self.command.clear();
                self.accepting_commands = true;
                if !self.interrupted {
                    self.interrupted = true;
                    self.queue_read(b"=> <INTERRUPT>\n");
                }
                return;
            }

            if !self.accepting_commands {
                return;
            }

            for &byte in bytes {
                self.command.push(byte);
                if byte == b'\n' {
                    let command = std::mem::take(&mut self.command);
                    if command.starts_with(b"loady ") {
                        self.loady_count += 1;
                        self.accepting_commands = false;
                        self.queue_loady_response();
                    } else if command.starts_with(b"echo $filesize&&") {
                        self.queue_read(format!(
                            "\r\n{}\r\ncmd-ok\r\ncmd-end\r\n=> ",
                            self.filesize.unwrap_or("7")
                        ));
                    } else if command.ends_with(b"&& echo cmd-ok; echo cmd-end\n") {
                        self.queue_read(b"\r\nafter-transfer\r\ncmd-ok\r\ncmd-end\r\n=> ");
                    }
                } else if self.loady_count == 2 || self.filesize.is_some() {
                    self.queue_read([byte]);
                } else if self.command.len() > 256 {
                    self.command.clear();
                }
            }
        }

        fn queue_loady_response(&mut self) {
            // The banner contains an uppercase hexadecimal address before the CRC request.
            self.queue_read(
                b"\r\n## Ready for binary (ymodem) download to 0x0C000000 at 115200 bps...\r\n",
            );
            match self.loady_count {
                1 => {
                    self.queue_read(*b"C");
                    self.queue_read([ymodem::CRC; ymodem::DEFAULT_BLOCK_RETRIES]);
                }
                2 => {
                    self.queue_read(*b"C");
                    self.queue_read([
                        ymodem::ACK,
                        ymodem::CRC,
                        ymodem::ACK,
                        ymodem::ACK,
                        ymodem::CRC,
                        ymodem::ACK,
                    ]);
                    if let Some(summary) = self.summary {
                        self.queue_read(summary);
                    }
                    self.queue_read(b"done\n=> ");
                }
                _ => {}
            }
        }
    }

    #[derive(Clone)]
    struct ScriptedTx {
        script: Arc<Mutex<LoadyScript>>,
    }

    #[derive(Clone)]
    struct ScriptedRx {
        script: Arc<Mutex<LoadyScript>>,
    }

    impl AsyncWrite for ScriptedTx {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<Result<usize>> {
            self.script.lock().unwrap().handle_write(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncRead for ScriptedRx {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut [u8],
        ) -> Poll<Result<usize>> {
            let mut script = self.script.lock().unwrap();
            if script.reads.is_empty() {
                return Poll::Pending;
            }

            let n = buf.len().min(script.reads.len());
            for slot in &mut buf[..n] {
                *slot = script.reads.pop_front().unwrap();
            }
            if script.reads.is_empty() && script.loady_count == 2 {
                script.accepting_commands = true;
            }
            Poll::Ready(Ok(n))
        }
    }

    #[tokio::test]
    async fn checked_loady_verifies_reply_and_fresh_filesize_before_boot() -> Result<()> {
        for (size, summary, failure) in [
            ("7", "## Total Size = 0x7 = 7 Bytes\n", None),
            ("0", "", Some("filesize mismatch")),
            ("6", "", Some("filesize mismatch")),
            (
                "7",
                "## Total Size = 0x0 = 0 Bytes\n",
                Some("filesize mismatch"),
            ),
            ("7", "transfer failed\n", Some("matched failure")),
        ] {
            let script = Arc::new(Mutex::new(LoadyScript {
                accepting_commands: true,
                filesize: Some(size),
                summary: Some(summary),
                ..Default::default()
            }));
            let mut shell = UbootShell {
                tx: Some(Box::new(ScriptedTx {
                    script: script.clone(),
                })),
                rx: Some(Box::new(ScriptedRx {
                    script: script.clone(),
                })),
                perfix: "=> ".into(),
                command_phase: command::CommandPhase::Ready,
            };
            let path =
                std::env::temp_dir().join(format!("uboot-loady-check-{}", std::process::id()));
            fs::write(&path, b"payload")?;
            let result = shell
                .loady_checked(
                    0x8000,
                    &path,
                    7,
                    |_, _| {},
                    |reply| {
                        if reply.contains("transfer failed") {
                            return Err(Error::other("matched failure"));
                        }
                        Ok(())
                    },
                )
                .await;
            fs::remove_file(&path)?;
            if let Some(reason) = failure {
                let error = result.unwrap_err();
                assert!(error.to_string().contains(reason), "{error}");
            } else {
                result?;
            }
            let script = script.lock().unwrap();
            let writes = String::from_utf8_lossy(&script.writes);
            assert_eq!(script.loady_count, 2);
            assert_eq!(writes.matches("setenv filesize 0").count(), 2);
            assert_eq!(
                writes.contains("echo $filesize"),
                summary.is_empty() || failure.is_none()
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn loady_restarts_transfer_after_receiver_rejects_first_attempt() -> Result<()> {
        let script = Arc::new(Mutex::new(LoadyScript::default()));
        script.lock().unwrap().accepting_commands = true;
        let mut shell = UbootShell {
            tx: Some(Box::new(ScriptedTx {
                script: script.clone(),
            })),
            rx: Some(Box::new(ScriptedRx {
                script: script.clone(),
            })),
            perfix: "=> ".to_string(),
            command_phase: command::CommandPhase::Ready,
        };

        let file =
            std::env::temp_dir().join(format!("uboot-shell-loady-retry-{}", std::process::id()));
        fs::write(&file, b"payload")?;

        let progress = Arc::new(Mutex::new(Vec::new()));
        let reply = shell
            .loady(0x80200000, file.clone(), {
                let progress = progress.clone();
                move |sent, size| progress.lock().unwrap().push((sent, size))
            })
            .await;
        let _ = fs::remove_file(&file);

        assert!(reply?.contains("done"));
        assert_eq!(shell.cmd("echo after-transfer").await?, "after-transfer");
        let script = script.lock().unwrap();
        let writes = String::from_utf8_lossy(&script.writes);
        assert_eq!(writes.matches("loady 0x80200000").count(), 2);
        assert!(script.writes.contains(&CTRL_C));
        assert_eq!(*progress.lock().unwrap(), vec![(0, 7), (0, 7), (7, 7)]);
        Ok(())
    }
}
