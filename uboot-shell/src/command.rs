//! Ordinary command submission, echo validation and cancellation ownership.

use std::{
    future::Future,
    io::{Error, ErrorKind, Result},
    task::Poll,
    time::{Duration, Instant},
};

use futures::{
    AsyncReadExt, AsyncWriteExt,
    future::{Either, poll_fn, select},
    pin_mut,
};
use futures_timer::Delay;

use crate::{CTRL_C, INT, UbootShell};

const ECHO_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_millis(300);
const READ_BATCH: usize = 256;
const MAX_ATTEMPTS: usize = 3;
const TIMESTAMP_MAX_LEN: usize = 24;
const OK: &str = "cmd-ok";
const END: &str = "cmd-end";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CommandPhase {
    #[default]
    Ready,
    // Set before the first body write, retained if the future is dropped.
    Dirty,
    // Set before any potentially executing write; only a complete result clears it.
    Uncertain,
}

type LinePredicate = fn(&str) -> bool;

/// A reply can have an initial bounded phase, then only an idle timeout.
pub(super) struct ReplyTiming {
    pub idle: Duration,
    pub initial: Option<(Duration, LinePredicate)>,
}

impl Default for ReplyTiming {
    fn default() -> Self {
        Self {
            idle: DEFAULT_REPLY_TIMEOUT,
            initial: None,
        }
    }
}

pub(super) struct CommandReply {
    pub success: bool,
    pub output: String,
}

enum SendFailure {
    Echo(Error),
    Transport(Error),
    EarlyExecution(Error),
}

pub(super) async fn bounded<T>(
    limit: Duration,
    stage: &str,
    operation: impl Future<Output = Result<T>>,
) -> Result<T> {
    if limit.is_zero() {
        return Err(Error::new(
            ErrorKind::TimedOut,
            format!("U-Boot {stage} timed out"),
        ));
    }
    let deadline = Delay::new(limit);
    pin_mut!(operation, deadline);
    match select(operation, deadline).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(Error::new(
            ErrorKind::TimedOut,
            format!("U-Boot {stage} timed out"),
        )),
    }
}

fn stage_error(stage: &str, err: Error) -> Error {
    Error::new(
        err.kind(),
        format!("U-Boot {stage}; execution uncertain: {err}"),
    )
}

impl UbootShell {
    pub(super) async fn admit_command(&mut self) -> Result<()> {
        match self.command_phase {
            CommandPhase::Ready => Ok(()),
            CommandPhase::Dirty => self.recover_command_prompt().await,
            CommandPhase::Uncertain => Err(Error::other(
                "U-Boot execution uncertain; establish a new shell session before submitting \
                 commands",
            )),
        }
    }

    /// Writes a command and newline without consuming its response.
    pub async fn cmd_without_reply(&mut self, cmd: &str) -> Result<()> {
        self.admit_command().await?;
        self.write_raw_command(cmd).await?;
        // Successful raw I/O preserves the caller-owned synchronization
        // contract. It need not return to U-Boot (e.g. a kernel boot).
        self.command_phase = CommandPhase::Ready;
        Ok(())
    }

    pub(super) async fn write_raw_command(&mut self, cmd: &str) -> Result<()> {
        // Raw commands may boot a kernel and never return a prompt. Taking the
        // streams still works; ordinary commands must not assume synchronization.
        self.command_phase = CommandPhase::Uncertain;
        self.tx().write_all(cmd.as_bytes()).await?;
        self.tx().write_all(b"\n").await?;
        self.tx().flush().await
    }

    pub(super) async fn submit_command(&mut self, cmd: &str) -> Result<bool> {
        if cmd.bytes().any(|byte| byte.is_ascii_control()) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "U-Boot command must be a single line without control bytes",
            ));
        }
        self.admit_command().await?;
        self.clear_shell().await?;
        info!("cmd: {cmd}");
        // A separate completion line distinguishes a fully observed failure
        // from missing/corrupt success output. It does not make replay safe.
        let wire_command = format!("{cmd}&& echo {OK}; echo {END}");
        for attempt in 1..=MAX_ATTEMPTS {
            let started = Instant::now();
            self.command_phase = CommandPhase::Dirty;
            let timestamped = match self.send_command_body(&wire_command, started).await {
                Ok(timestamped) => timestamped,
                Err(SendFailure::Echo(err)) => {
                    warn!("U-Boot command echo failed on attempt {attempt}: {err}");
                    self.recover_command_prompt().await.map_err(|recovery| {
                        Error::new(
                            recovery.kind(),
                            format!(
                                "U-Boot pre-submission recovery failed: {recovery}; echo error: \
                                 {err}"
                            ),
                        )
                    })?;
                    if attempt == MAX_ATTEMPTS {
                        return Err(err);
                    }
                    continue;
                }
                Err(SendFailure::Transport(err)) => {
                    self.command_phase = CommandPhase::Uncertain;
                    return Err(stage_error("body transport failed", err));
                }
                Err(SendFailure::EarlyExecution(err)) => {
                    self.command_phase = CommandPhase::Uncertain;
                    return Err(stage_error("early line ending during echo", err));
                }
            };
            // Must precede even polling write_all: a failing/cancelled write may
            // already have delivered the newline to the target.
            self.command_phase = CommandPhase::Uncertain;
            bounded(
                SEND_TIMEOUT.saturating_sub(started.elapsed()),
                "newline submission",
                async {
                    self.tx().write_all(b"\n").await?;
                    self.tx().flush().await
                },
            )
            .await
            .map_err(|err| stage_error("newline submission failed", err))?;
            return Ok(timestamped);
        }
        unreachable!("MAX_ATTEMPTS is nonzero")
    }

    async fn send_command_body(
        &mut self,
        command: &str,
        started: Instant,
    ) -> std::result::Result<bool, SendFailure> {
        let mut timestamped = false;
        for (offset, expected) in command.bytes().enumerate() {
            bounded(
                SEND_TIMEOUT.saturating_sub(started.elapsed()),
                "body write/flush",
                async {
                    self.tx().write_all(&[expected]).await?;
                    self.tx().flush().await
                },
            )
            .await
            .map_err(SendFailure::Transport)?;
            let limit = ECHO_TIMEOUT.min(SEND_TIMEOUT.saturating_sub(started.elapsed()));
            timestamped |= bounded(limit, "command echo", async {
                Ok(self
                    .expect_echo(offset, expected, Instant::now() + limit)
                    .await)
            })
            .await
            .map_err(SendFailure::Echo)??;
        }
        Ok(timestamped)
    }

    async fn expect_echo(
        &mut self,
        offset: usize,
        expected: u8,
        deadline: Instant,
    ) -> std::result::Result<bool, SendFailure> {
        // ECMA-48 CSI grammar: parameters, intermediates, then one final byte.
        enum Csi {
            Ordinary,
            Escape,
            Parameters,
            Intermediates,
        }
        let mut state = Csi::Ordinary;
        let mut timestamped = false;
        loop {
            // A continuously ready stream must not starve the timer's poll.
            if Instant::now() >= deadline {
                return Err(SendFailure::Echo(Error::new(
                    ErrorKind::TimedOut,
                    format!(
                        "U-Boot command echo timed out at offset {offset}, expected \
                         0x{expected:02x}"
                    ),
                )));
            }
            let actual = self.read_echo_byte(offset, expected).await?;
            state = match state {
                Csi::Ordinary if offset == 0 && actual == b'[' && !timestamped => {
                    if !self.read_echo_timestamp(expected).await? {
                        return Ok(false);
                    }
                    timestamped = true;
                    Csi::Ordinary
                }
                Csi::Ordinary if actual == expected => return Ok(timestamped),
                Csi::Ordinary if actual == 0x1b => Csi::Escape,
                Csi::Escape if actual == b'[' => Csi::Parameters,
                Csi::Parameters if (0x30..=0x3f).contains(&actual) => Csi::Parameters,
                Csi::Parameters | Csi::Intermediates if (0x20..=0x2f).contains(&actual) => {
                    Csi::Intermediates
                }
                Csi::Parameters | Csi::Intermediates if (0x40..=0x7e).contains(&actual) => {
                    Csi::Ordinary
                }
                _ => return Err(SendFailure::Echo(echo_mismatch(offset, expected, actual))),
            };
        }
    }

    async fn read_echo_byte(
        &mut self,
        offset: usize,
        expected: u8,
    ) -> std::result::Result<u8, SendFailure> {
        let mut byte = [0];
        self.rx().read_exact(&mut byte).await.map_err(|err| {
            if err.kind() == ErrorKind::TimedOut {
                SendFailure::Echo(err)
            } else {
                SendFailure::Transport(err)
            }
        })?;
        let actual = byte[0];
        if matches!(actual, b'\r' | b'\n') {
            self.command_phase = CommandPhase::Uncertain;
            return Err(SendFailure::EarlyExecution(echo_mismatch(
                offset, expected, actual,
            )));
        }
        Ok(actual)
    }

    // Only one command byte is in flight. When '[' itself is expected,
    // silence after it means a literal echo, not the start of a timestamp.
    async fn read_echo_timestamp(
        &mut self,
        expected: u8,
    ) -> std::result::Result<bool, SendFailure> {
        let mut stamp = Vec::new();
        loop {
            let next = self.read_echo_byte(0, expected);
            let actual = if expected == b'[' && stamp.is_empty() {
                pin_mut!(next);
                match select(next, Delay::new(IDLE_TIMEOUT)).await {
                    Either::Left((byte, _)) => byte?,
                    Either::Right(_) => return Ok(false),
                }
            } else {
                next.await?
            };
            if actual == b']' {
                break;
            }
            if stamp.len() == TIMESTAMP_MAX_LEN || !matches!(actual, b' ' | b'0'..=b'9' | b'.') {
                return Err(SendFailure::Echo(echo_mismatch(0, expected, b'[')));
            }
            stamp.push(actual);
        }
        if !std::str::from_utf8(&stamp).is_ok_and(is_board_timestamp)
            || self.read_echo_byte(0, expected).await? != b' '
        {
            return Err(SendFailure::Echo(echo_mismatch(0, expected, b'[')));
        }
        Ok(true)
    }

    pub(super) async fn command_result(
        &mut self,
        timing: ReplyTiming,
        timestamped_echo: bool,
        mut on_partial_line: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<CommandReply> {
        let reply = self
            .read_prompt_reply(timing, |line| {
                if let Some(output) = reply_payload(line) {
                    // Before cmd-end arrives, only a timestamp on this echo
                    // justifies discarding a bracketed prefix from live output.
                    on_partial_line(if timestamped_echo { output } else { line })?;
                }
                Ok(())
            })
            .await
            .map_err(|err| stage_error("command reply failed", err))?;
        let mut lines: Vec<_> = reply.lines().collect();
        // A timestamp on the completion marker identifies the format of this
        // reply even when the command echo itself was unprefixed.
        let end = lines.pop().unwrap_or_default();
        if strip_board_timestamp(end) != END {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "U-Boot command completion marker missing or corrupt; execution uncertain",
            ));
        }
        if end != END {
            for line in &mut lines {
                *line = strip_board_timestamp(line);
            }
        }
        self.command_phase = CommandPhase::Ready;
        let success = lines.last() == Some(&OK);
        if success {
            lines.pop();
        }
        Ok(CommandReply {
            success,
            output: lines.join("\n").trim().to_string(),
        })
    }

    pub(super) async fn read_prompt_reply(
        &mut self,
        timing: ReplyTiming,
        mut on_partial_line: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<String> {
        let mut reply = Vec::new();
        let mut line_start = 0;
        let prompt = self.perfix.as_bytes().to_vec();
        let mut initial = timing
            .initial
            .map(|(limit, done)| (Instant::now() + limit, done));
        let mut batch = 0;
        loop {
            let limit = initial.map_or(timing.idle, |(deadline, _)| {
                timing
                    .idle
                    .min(deadline.saturating_duration_since(Instant::now()))
            });
            let byte = self.read_command_byte(limit).await?;
            reply.push(byte);
            let line = &reply[line_start..];
            if !prompt.starts_with(line) {
                on_partial_line(line)?;
            }
            yield_read_batch(&mut batch).await;
            if byte == b'\n' {
                if let Some((_, done)) = initial
                    && done(&String::from_utf8_lossy(line))
                {
                    initial = None;
                }
                line_start = reply.len();
            }
            if reply[line_start..] == *prompt {
                reply.truncate(line_start);
                return String::from_utf8(reply)
                    .map(|reply| reply.trim().to_string())
                    .map_err(|err| Error::new(ErrorKind::InvalidData, err));
            }
        }
    }

    async fn read_command_byte(&mut self, limit: Duration) -> Result<u8> {
        let mut byte = [0];
        bounded(limit, "command receive", self.rx().read_exact(&mut byte)).await?;
        Ok(byte[0])
    }

    async fn recover_command_prompt(&mut self) -> Result<()> {
        self.recover_command_prompt_with(|_| {}).await
    }

    pub(super) async fn recover_command_prompt_with(
        &mut self,
        mut observe: impl FnMut(&[u8]),
    ) -> Result<()> {
        // A cancelled or failed interrupt must preserve the phase on entry.
        // Only a complete fresh handshake makes the console ready again.
        let deadline = Instant::now() + RECOVERY_TIMEOUT;
        bounded(
            deadline.saturating_duration_since(Instant::now()),
            "command recovery",
            async {
                let mut repeated_interrupt = false;
                loop {
                    // Never accept a queued old marker/prompt as evidence for
                    // the new interrupt. All rounds share the outer budget.
                    self.drain_recovery_input(deadline, &mut observe).await?;
                    self.tx().write_all(&[CTRL_C]).await?;
                    self.tx().flush().await?;
                    match self.read_interrupt_handshake(deadline, &mut observe).await {
                        Ok(()) => {
                            if repeated_interrupt {
                                // Repeated interrupts may leave extra responses
                                // queued behind the handshake.
                                self.drain_recovery_input(deadline, &mut observe).await?;
                            }
                            return Ok(());
                        }
                        Err(err) if err.kind() == ErrorKind::TimedOut => {
                            repeated_interrupt = true;
                        }
                        Err(err) => return Err(err),
                    }
                }
            },
        )
        .await?;
        self.command_phase = CommandPhase::Ready;
        Ok(())
    }

    async fn drain_recovery_input(
        &mut self,
        deadline: Instant,
        observe: &mut impl FnMut(&[u8]),
    ) -> Result<()> {
        let mut bytes_read = 0;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::new(
                    ErrorKind::TimedOut,
                    "U-Boot command recovery timed out while draining",
                ));
            }
            match self.read_command_byte(IDLE_TIMEOUT.min(remaining)).await {
                Ok(byte) => {
                    observe(&[byte]);
                    yield_read_batch(&mut bytes_read).await;
                }
                Err(err) if err.kind() == ErrorKind::TimedOut && remaining >= IDLE_TIMEOUT => {
                    return Ok(());
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn read_interrupt_handshake(
        &mut self,
        deadline: Instant,
        observe: &mut impl FnMut(&[u8]),
    ) -> Result<()> {
        // Allow a timestamp between the optional known prompt and the marker.
        let max_line = self.perfix.len() + TIMESTAMP_MAX_LEN + 3 + INT.len() + 1;
        let mut line = Vec::new();
        let mut overlong = false;
        let mut bytes_read = 0;
        loop {
            let byte = match self
                .read_command_byte(
                    IDLE_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())),
                )
                .await
            {
                Ok(byte) => byte,
                Err(err) => {
                    observe(&line);
                    return Err(err);
                }
            };
            yield_read_batch(&mut bytes_read).await;
            if byte == b'\n' {
                let body = line.strip_suffix(b"\r").unwrap_or(&line);
                if !overlong
                    && let Some(prefix) = body.strip_suffix(INT)
                    && let Ok(prefix) = std::str::from_utf8(prefix)
                    && (prefix.is_empty()
                        || crate::normalize_interrupt_prompt(prefix) == self.perfix)
                {
                    break;
                }
                observe(&line);
                observe(b"\n");
                line.clear();
                overlong = false;
            } else {
                if line.len() == max_line {
                    observe(&line);
                    line.clear();
                    overlong = true;
                }
                line.push(byte);
            }
        }
        for expected in self.perfix.clone().bytes() {
            if self
                .read_command_byte(
                    IDLE_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())),
                )
                .await?
                != expected
            {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "U-Boot recovery prompt must immediately follow the interrupt line",
                ));
            }
        }
        Ok(())
    }
}

pub(super) async fn yield_read_batch(bytes_read: &mut usize) {
    *bytes_read += 1;
    if *bytes_read < READ_BATCH {
        return;
    }
    *bytes_read = 0;
    // Ready reads need not suspend. Return to the executor periodically without
    // sleeping or changing either the shared deadline or the receive window.
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

fn echo_mismatch(offset: usize, expected: u8, actual: u8) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        format!(
            "U-Boot echo mismatch at offset {offset}: expected 0x{expected:02x}, actual \
             0x{actual:02x}"
        ),
    )
}

fn is_board_timestamp(stamp: &str) -> bool {
    stamp.len() <= TIMESTAMP_MAX_LEN
        && stamp
            .trim_start_matches(' ')
            .split_once('.')
            .is_some_and(|(seconds, fraction)| {
                !seconds.is_empty()
                    && !fraction.is_empty()
                    && seconds
                        .bytes()
                        .chain(fraction.bytes())
                        .all(|byte| byte.is_ascii_digit())
            })
}

// Buffer only a possible timestamp or status marker. Pass all other output
// through as it arrives, including progress lines without a trailing newline.
fn reply_payload(mut line: &[u8]) -> Option<&[u8]> {
    if let Some(rest) = line.strip_prefix(b"[") {
        let mut stamp = rest.iter().take(TIMESTAMP_MAX_LEN + 1);
        match stamp.position(|b| !matches!(b, b' ' | b'0'..=b'9' | b'.')) {
            None if rest.len() <= TIMESTAMP_MAX_LEN => return None,
            Some(n)
                if rest[n] == b']'
                    && std::str::from_utf8(&rest[..n]).is_ok_and(is_board_timestamp) =>
            {
                if rest.len() == n + 1 {
                    return None;
                }
                if rest[n + 1] == b' ' {
                    line = &rest[n + 2..];
                }
            }
            _ => {}
        }
    }
    if [OK, END].iter().any(|marker| {
        marker.as_bytes().starts_with(line)
            || matches!(
                line.strip_prefix(marker.as_bytes()),
                Some(b"\r" | b"\n" | b"\r\n")
            )
    }) {
        return None;
    }
    Some(line)
}

pub(super) fn strip_board_timestamp(line: &str) -> &str {
    line.strip_prefix('[')
        .and_then(|line| line.split_once("] "))
        .filter(|(stamp, _)| is_board_timestamp(stamp))
        .map_or(line, |(_, content)| content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn expired_send_budget_cannot_start_another_write() {
        // Deliberately absent streams: touching either would panic. This models
        // the deadline exhausted by earlier characters in the SAME attempt.
        let mut shell = UbootShell {
            tx: None,
            rx: None,
            perfix: "=> ".into(),
            command_phase: CommandPhase::Dirty,
        };
        match shell
            .send_command_body("remaining suffix", Instant::now() - SEND_TIMEOUT)
            .await
        {
            Err(SendFailure::Transport(error)) => assert_eq!(error.kind(), ErrorKind::TimedOut),
            _ => panic!("expired attempt started sending another character"),
        }
    }
}
