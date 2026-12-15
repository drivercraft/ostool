use anyhow::{Result, bail};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;
pub const SHELL_CHECK_DELAY: Duration = Duration::from_millis(100);
pub const SHELL_CHECK_CHUNK_SIZE: usize = 64;
pub const SHELL_CHECK_CHUNK_DELAY: Duration = Duration::from_millis(2);
pub const SHELL_CHECK_PENDING_OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

pub fn normalize_shell_check_steps(
    steps: &mut [ShellCheckStep],
    config_name: &str,
) -> Result<Vec<ResolvedShellCheckStep>> {
    resolve_shell_check_steps(steps, config_name)
}

fn normalize_optional_field(value: &mut Option<String>) {
    if let Some(raw) = value {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            *value = None;
        } else if trimmed.len() != raw.len() {
            *raw = trimmed.to_string();
        }
    }
}

pub fn prepare_shell_cmd(command: &str) -> Vec<u8> {
    let mut normalized = command.trim_end_matches(['\r', '\n']).as_bytes().to_vec();
    normalized.push(b'\n');
    normalized
}

/// One ordered shell command and its optional result conditions.
///
/// This is passive configuration data. Runners validate prefix inheritance
/// and result conditions before starting terminal interaction.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ShellCheckStep {
    /// Shell prompt to wait for. Later steps may omit it to inherit the previous prefix.
    pub shell_prefix: Option<String>,
    /// Optional command written after the shell prefix is observed.
    #[serde(default)]
    pub shell_cmd: Option<String>,
    /// Regex patterns where any match completes the step.
    pub success_regex: Option<Vec<String>>,
    /// Regex patterns that fail the step. Requires `success_regex`.
    pub fail_regex: Option<Vec<String>>,
    /// Per-step timeout in seconds, starting after the command is flushed.
    /// Passive steps without a command must use the runner's overall timeout.
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedShellCheckStep {
    pub shell_prefix: Option<String>,
    pub shell_cmd: Option<String>,
    pub success_regex: Option<Vec<String>>,
    pub fail_regex: Option<Vec<String>>,
    pub timeout: Option<u64>,
}

fn resolve_shell_check_steps(
    steps: &mut [ShellCheckStep],
    config_name: &str,
) -> Result<Vec<ResolvedShellCheckStep>> {
    let mut inherited_prefix = None;
    let mut resolved = Vec::with_capacity(steps.len());
    for (index, step) in steps.iter_mut().enumerate() {
        if step
            .shell_prefix
            .as_ref()
            .is_some_and(|prefix| prefix.trim().is_empty())
        {
            bail!(
                "`shell_check_steps[{index}].shell_prefix` must not be empty in {config_name}; \
                 omit it to inherit the previous prefix"
            );
        }
        normalize_optional_field(&mut step.shell_prefix);
        if step
            .shell_cmd
            .as_ref()
            .is_some_and(|command| command.trim().is_empty())
        {
            bail!("`shell_check_steps[{index}].shell_cmd` must not be empty in {config_name}");
        }

        let shell_prefix = match step.shell_prefix.as_ref() {
            Some(prefix) => {
                inherited_prefix = Some(prefix.clone());
                Some(prefix.clone())
            }
            None => inherited_prefix.clone(),
        };
        if step.shell_cmd.is_some() && shell_prefix.is_none() {
            bail!(
                "`shell_check_steps[{index}].shell_prefix` is required when `shell_cmd` is set in {config_name}"
            );
        }
        normalize_patterns(&mut step.success_regex, "success_regex", index, config_name)?;
        normalize_patterns(&mut step.fail_regex, "fail_regex", index, config_name)?;
        if step.shell_cmd.is_none() && step.success_regex.is_none() && step.fail_regex.is_none() {
            bail!(
                "`shell_check_steps[{index}]` without `shell_cmd` must define a success or fail \
                 condition in {config_name}"
            );
        }
        if step.success_regex.is_none() && step.fail_regex.is_some() {
            bail!(
                "`shell_check_steps[{index}]` defines `fail_regex` but has no `success_regex` \
                 completion condition in {config_name}"
            );
        }
        if step.timeout == Some(0) {
            bail!(
                "`shell_check_steps[{index}].timeout` must be greater than zero in {config_name}"
            );
        }
        if step.shell_cmd.is_none() && step.timeout.is_some() {
            bail!(
                "`shell_check_steps[{index}].timeout` is not supported on a passive step without \
                 `shell_cmd` in {config_name}; use the top-level timeout"
            );
        }
        compile_step_patterns(step, index, config_name)?;
        resolved.push(ResolvedShellCheckStep {
            shell_prefix,
            shell_cmd: step.shell_cmd.clone(),
            success_regex: step.success_regex.clone(),
            fail_regex: step.fail_regex.clone(),
            timeout: step.timeout,
        });
    }
    Ok(resolved)
}

fn normalize_patterns(
    patterns: &mut Option<Vec<String>>,
    field: &str,
    index: usize,
    config_name: &str,
) -> Result<()> {
    let Some(patterns) = patterns else {
        return Ok(());
    };
    for pattern in patterns.iter_mut() {
        *pattern = pattern.trim().to_string();
        if pattern.is_empty() {
            bail!(
                "`shell_check_steps[{index}].{field}` contains an empty pattern in {config_name}"
            );
        }
    }
    if patterns.is_empty() {
        bail!("`shell_check_steps[{index}].{field}` must not be an empty array in {config_name}");
    }
    Ok(())
}

fn compile_step_patterns(step: &ShellCheckStep, index: usize, config_name: &str) -> Result<()> {
    for (field, patterns) in [
        ("success_regex", step.success_regex.as_deref()),
        ("fail_regex", step.fail_regex.as_deref()),
    ] {
        for pattern in patterns.unwrap_or_default() {
            Regex::new(pattern).map_err(|error| {
                anyhow::anyhow!(
                    "invalid `shell_check_steps[{index}].{field}` in {config_name}: {error}"
                )
            })?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellCheckEvent {
    None,
    Send(Vec<u8>),
    StepCompleted(usize),
    SequenceCompleted,
    Failed {
        step: usize,
        pattern: String,
    },
    PendingOutputLimitExceeded {
        step: usize,
        buffered: usize,
        limit: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellCheckPhase {
    WaitingForPrefix,
    Sending,
    WaitingForResult,
    Completed,
}

#[derive(Debug, Clone)]
struct RuntimeShellCheckStep {
    config: ResolvedShellCheckStep,
    success_regex: Vec<Regex>,
    fail_regex: Vec<Regex>,
}

#[derive(Debug, Clone)]
pub struct ShellCheckMatcher {
    steps: Vec<RuntimeShellCheckStep>,
    current_step: usize,
    phase: ShellCheckPhase,
    history: Vec<u8>,
    incomplete_utf8: Vec<u8>,
    pending_output: Vec<u8>,
    sequence_completion_is_success: bool,
}

impl ShellCheckMatcher {
    pub fn current_step(&self) -> usize {
        self.current_step
    }
    pub fn requires_completion(&self) -> bool {
        self.sequence_completion_is_success
    }
    pub fn from_steps(steps: Vec<ResolvedShellCheckStep>) -> Result<Self> {
        Self::build(steps)
    }

    fn build(steps: Vec<ResolvedShellCheckStep>) -> Result<Self> {
        if steps.is_empty() {
            bail!("shell-check sequence must contain at least one step");
        }
        let steps = steps
            .into_iter()
            .map(|config| {
                let success_regex = compile_patterns(config.success_regex.as_deref())?;
                let fail_regex = compile_patterns(config.fail_regex.as_deref())?;
                Ok(RuntimeShellCheckStep {
                    config,
                    success_regex,
                    fail_regex,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let prefix_capacity = steps[0]
            .config
            .shell_prefix
            .as_ref()
            .map_or(64, |prefix| prefix.len().max(64));
        let initial_phase = if steps[0].config.shell_cmd.is_some() {
            ShellCheckPhase::WaitingForPrefix
        } else {
            ShellCheckPhase::WaitingForResult
        };
        Ok(Self {
            steps,
            current_step: 0,
            phase: initial_phase,
            history: Vec::with_capacity(prefix_capacity),
            incomplete_utf8: Vec::with_capacity(3),
            pending_output: Vec::new(),
            sequence_completion_is_success: true,
        })
    }

    pub fn observe_byte(&mut self, byte: u8) -> Option<Vec<u8>> {
        match self.observe_chunk(&[byte]) {
            ShellCheckEvent::Send(command) => Some(command),
            _ => None,
        }
    }

    pub fn observe_chunk(&mut self, chunk: &[u8]) -> ShellCheckEvent {
        if self.phase == ShellCheckPhase::Completed {
            return ShellCheckEvent::None;
        }
        if self.phase == ShellCheckPhase::Sending {
            return self.append_pending_output(chunk);
        }
        self.process_block(chunk.to_vec())
    }

    pub fn command_flushed(&mut self) -> ShellCheckEvent {
        if self.phase != ShellCheckPhase::Sending {
            return ShellCheckEvent::None;
        }
        let pending = std::mem::take(&mut self.pending_output);
        let step = &self.steps[self.current_step];
        let event = if step.success_regex.is_empty() && step.fail_regex.is_empty() {
            self.advance()
        } else {
            self.phase = ShellCheckPhase::WaitingForResult;
            ShellCheckEvent::None
        };
        let queued_event = self.process_block(pending);
        if queued_event == ShellCheckEvent::None {
            event
        } else {
            queued_event
        }
    }

    fn process_block(&mut self, mut block: Vec<u8>) -> ShellCheckEvent {
        block = self.normalize_utf8_block(block);
        if !self.history.is_empty() {
            let mut with_history = std::mem::take(&mut self.history);
            with_history.reserve(block.len());
            with_history.extend_from_slice(&block);
            block = with_history;
        }

        let mut cursor = 0;
        let mut transition_event = ShellCheckEvent::None;
        loop {
            if self.phase == ShellCheckPhase::Completed || cursor == block.len() {
                return transition_event;
            }
            match self.phase {
                ShellCheckPhase::WaitingForPrefix => {
                    let text = std::str::from_utf8(&block[cursor..])
                        .expect("shell-check block is normalized to UTF-8");
                    let step = &self.steps[self.current_step];
                    let Some(prefix) = step.config.shell_prefix.as_deref() else {
                        self.phase = ShellCheckPhase::WaitingForResult;
                        continue;
                    };
                    let Some(prefix_start) = text.find(prefix) else {
                        self.retain_boundary_history(&block[cursor..]);
                        return transition_event;
                    };
                    cursor += prefix_start + prefix.len();
                    let Some(command) = step.config.shell_cmd.as_deref() else {
                        self.phase = ShellCheckPhase::WaitingForResult;
                        continue;
                    };
                    let command = prepare_shell_cmd(command);
                    self.phase = ShellCheckPhase::Sending;
                    self.pending_output.clear();
                    if cursor < block.len() {
                        let pending_event = self.append_pending_output(&block[cursor..]);
                        if pending_event != ShellCheckEvent::None {
                            return pending_event;
                        }
                    }
                    return ShellCheckEvent::Send(command);
                }
                ShellCheckPhase::Sending => {
                    return self.append_pending_output(&block[cursor..]);
                }
                ShellCheckPhase::WaitingForResult => {
                    let text = std::str::from_utf8(&block[cursor..])
                        .expect("shell-check block is normalized to UTF-8");
                    let step = &self.steps[self.current_step];
                    if let Some(pattern) = step.fail_regex.iter().find(|regex| regex.is_match(text))
                    {
                        self.phase = ShellCheckPhase::Completed;
                        return ShellCheckEvent::Failed {
                            step: self.current_step,
                            pattern: pattern.as_str().to_string(),
                        };
                    }
                    let Some(success) = step
                        .success_regex
                        .iter()
                        .filter_map(|regex| regex.find(text))
                        .min_by_key(regex::Match::end)
                    else {
                        self.retain_boundary_history(&block[cursor..]);
                        return transition_event;
                    };
                    cursor += success.end();
                    transition_event = self.advance();
                }
                ShellCheckPhase::Completed => return transition_event,
            }
        }
    }

    fn append_pending_output(&mut self, output: &[u8]) -> ShellCheckEvent {
        let buffered = self.pending_output.len().saturating_add(output.len());
        if buffered > SHELL_CHECK_PENDING_OUTPUT_LIMIT {
            self.phase = ShellCheckPhase::Completed;
            return ShellCheckEvent::PendingOutputLimitExceeded {
                step: self.current_step,
                buffered,
                limit: SHELL_CHECK_PENDING_OUTPUT_LIMIT,
            };
        }
        self.pending_output.extend_from_slice(output);
        ShellCheckEvent::None
    }

    fn normalize_utf8_block(&mut self, block: Vec<u8>) -> Vec<u8> {
        let mut input = std::mem::take(&mut self.incomplete_utf8);
        input.extend_from_slice(&block);
        let mut normalized = Vec::with_capacity(input.len());
        let mut remaining = input.as_slice();

        while !remaining.is_empty() {
            match std::str::from_utf8(remaining) {
                Ok(_) => {
                    normalized.extend_from_slice(remaining);
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    normalized.extend_from_slice(&remaining[..valid_up_to]);
                    match error.error_len() {
                        Some(invalid_len) => {
                            normalized.extend_from_slice("�".as_bytes());
                            remaining = &remaining[valid_up_to + invalid_len..];
                        }
                        None => {
                            self.incomplete_utf8
                                .extend_from_slice(&remaining[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }

        normalized
    }

    fn advance(&mut self) -> ShellCheckEvent {
        let completed = self.current_step;
        self.history.clear();
        if self.current_step + 1 == self.steps.len() {
            self.phase = ShellCheckPhase::Completed;
            if self.sequence_completion_is_success {
                ShellCheckEvent::SequenceCompleted
            } else {
                ShellCheckEvent::None
            }
        } else {
            self.current_step += 1;
            self.phase = if self.steps[self.current_step].config.shell_cmd.is_some() {
                ShellCheckPhase::WaitingForPrefix
            } else {
                ShellCheckPhase::WaitingForResult
            };
            ShellCheckEvent::StepCompleted(completed)
        }
    }

    fn retain_boundary_history(&mut self, output: &[u8]) {
        let prefix_len = self.steps[self.current_step]
            .config
            .shell_prefix
            .as_ref()
            .map_or(0, String::len);
        let max_len = prefix_len.max(64).saturating_mul(32);
        let text = std::str::from_utf8(output).expect("shell-check history must be valid UTF-8");
        let mut retained_start = output.len().saturating_sub(max_len);
        while !text.is_char_boundary(retained_start) {
            retained_start += 1;
        }
        self.history.clear();
        self.history.extend_from_slice(&output[retained_start..]);
    }

    pub fn pending_result(&self) -> Option<(usize, Option<u64>)> {
        (self.phase == ShellCheckPhase::WaitingForResult).then(|| {
            let step = &self.steps[self.current_step].config;
            (self.current_step, step.timeout)
        })
    }

    pub fn timeout_step(&mut self, step: usize) -> bool {
        if self.current_step == step && self.phase == ShellCheckPhase::WaitingForResult {
            self.phase = ShellCheckPhase::Completed;
            true
        } else {
            false
        }
    }
}

fn compile_patterns(patterns: Option<&[String]>) -> Result<Vec<Regex>> {
    patterns
        .unwrap_or_default()
        .iter()
        .map(|pattern| Regex::new(pattern).map_err(anyhow::Error::from))
        .collect()
}
