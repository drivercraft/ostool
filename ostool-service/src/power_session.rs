//! Session-local command records for non-idempotent power buttons.

use std::{collections::BTreeMap, sync::Mutex};

use tokio::sync::watch;

use crate::{
    config::{BoardConfig, PowerManagementConfig},
    power::{
        PowerAction, PowerActionError, RelayButtonExecutionError, execute_power_action_for_board,
        execute_power_recovery_for_board,
    },
    runtime::Runtime,
    session::SessionState,
};
use futures_util::FutureExt;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    BadRequest,
    Conflict,
    Execution,
}

#[derive(Debug, Clone)]
pub struct PowerFailure {
    pub kind: ErrorKind,
    pub message: String,
    pub uncertain: bool,
    pub release_confirmed: Option<bool>,
}

pub type Outcome = Result<String, PowerFailure>;
pub type Completion = watch::Receiver<Option<Outcome>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequestKey {
    Explicit(String),
    AutomaticOn,
    Cleanup(u64),
}

pub enum Request<'a> {
    Explicit { id: &'a str, action: PowerAction },
    AutomaticOn,
    Cleanup,
}

pub enum Decision {
    Start {
        key: RequestKey,
        action: PowerAction,
        completion: Completion,
    },
    Wait(Completion),
    WaitThenCleanup(Completion),
    Recover {
        uncertain: bool,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Untouched,
    OnRequested,
    OffRequested,
    Uncertain,
}

#[derive(Debug)]
struct Record {
    action: PowerAction,
    completion: watch::Sender<Option<Outcome>>,
}

#[derive(Debug, Default)]
struct Inner {
    records: BTreeMap<RequestKey, Record>,
    pending: Option<RequestKey>,
    latest_on: Option<RequestKey>,
    generation: u64,
    phase: Phase,
}

#[derive(Debug, Default)]
pub struct SessionPower {
    inner: Mutex<Inner>,
}

impl SessionPower {
    pub fn begin(&self, request: Request<'_>) -> Result<Decision, PowerFailure> {
        let mut inner = self.inner.lock().expect("session power lock poisoned");
        let (key, action) = match request {
            Request::Explicit { id, action } => {
                if id.trim().is_empty() || id.len() > 128 {
                    return Err(PowerFailure::bad_request(
                        "request_id must contain 1–128 bytes",
                    ));
                }
                (RequestKey::Explicit(id.to_owned()), action)
            }
            Request::AutomaticOn => {
                if let Some(key) = inner.pending.as_ref() {
                    let record = &inner.records[key];
                    if record.action == PowerAction::On {
                        return Ok(Decision::Wait(record.completion.subscribe()));
                    }
                    return Err(PowerFailure::conflict("another power action is running"));
                }
                if inner.phase == Phase::Uncertain {
                    return Err(PowerFailure::unconfirmed());
                }
                if let Some(key) = inner.latest_on.as_ref() {
                    return Ok(Decision::Wait(inner.records[key].completion.subscribe()));
                }
                (RequestKey::AutomaticOn, PowerAction::On)
            }
            Request::Cleanup => {
                if let Some(key) = inner.pending.as_ref() {
                    return Ok(Decision::WaitThenCleanup(
                        inner.records[key].completion.subscribe(),
                    ));
                }
                match inner.phase {
                    Phase::Untouched | Phase::OffRequested => {
                        return Ok(Decision::Recover { uncertain: false });
                    }
                    Phase::Uncertain => return Ok(Decision::Recover { uncertain: true }),
                    Phase::OnRequested => {}
                }
                (RequestKey::Cleanup(inner.generation), PowerAction::Off)
            }
        };
        if let Some(record) = inner.records.get(&key) {
            if record.action != action {
                return Err(PowerFailure::conflict(
                    "request_id was already used for a different power action",
                ));
            }
            return Ok(Decision::Wait(record.completion.subscribe()));
        }
        if inner.phase == Phase::Uncertain {
            return Err(PowerFailure::unconfirmed());
        }
        if inner.pending.is_some() {
            return Err(PowerFailure::conflict("another power action is running"));
        }
        // Never evict a command key and accidentally execute a replay again.
        if inner.records.len() >= 4096 {
            return Err(PowerFailure::conflict(
                "session power action history is full",
            ));
        }
        if action == PowerAction::On {
            inner.generation = inner
                .generation
                .checked_add(1)
                .ok_or_else(|| PowerFailure::conflict("session power generation is exhausted"))?;
        }
        let (completion, receiver) = watch::channel(None);
        inner
            .records
            .insert(key.clone(), Record { action, completion });
        inner.pending = Some(key.clone());
        Ok(Decision::Start {
            key,
            action,
            completion: receiver,
        })
    }

    pub fn finish(&self, key: &RequestKey, outcome: Outcome) {
        let mut inner = self.inner.lock().expect("session power lock poisoned");
        if inner.pending.as_ref() != Some(key) {
            return;
        }
        let action = inner.records[key].action;
        match &outcome {
            Ok(_) => {
                inner.phase = match action {
                    PowerAction::On => {
                        inner.latest_on = Some(key.clone());
                        Phase::OnRequested
                    }
                    PowerAction::Off => Phase::OffRequested,
                };
            }
            Err(error) if error.uncertain || action == PowerAction::Off => {
                inner.phase = Phase::Uncertain
            }
            Err(_) => {}
        }
        inner.records[key].completion.send_replace(Some(outcome));
        inner.pending = None;
    }
}

impl PowerFailure {
    fn unconfirmed() -> Self {
        Self { kind: ErrorKind::Conflict, message: "power button result is unconfirmed; contacts recovery will be attempted, inspect the board before another press".into(), uncertain: true, release_confirmed: None }
    }
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::BadRequest,
            message: message.into(),
            uncertain: false,
            release_confirmed: None,
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Conflict,
            message: message.into(),
            uncertain: false,
            release_confirmed: None,
        }
    }

    pub fn execution(message: impl Into<String>, uncertain: bool) -> Self {
        Self {
            kind: ErrorKind::Execution,
            message: message.into(),
            uncertain,
            release_confirmed: None,
        }
    }
}

impl std::fmt::Display for PowerFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PowerFailure {}

pub async fn wait(mut completion: Completion) -> Outcome {
    loop {
        if let Some(outcome) = completion.borrow().clone() {
            return outcome;
        }
        if completion.changed().await.is_err() {
            return Err(PowerFailure::execution(
                "power action worker stopped without a result",
                true,
            ));
        }
    }
}

fn action_failure(error: PowerActionError) -> PowerFailure {
    match error {
        PowerActionError::NotConfigured | PowerActionError::InvalidConfig(_) => {
            PowerFailure::bad_request(error.to_string())
        }
        PowerActionError::Execution(error) => {
            let detail = error.downcast_ref::<RelayButtonExecutionError>();
            let mut failure = PowerFailure::execution(
                format!("{error:#}"),
                detail.is_some_and(RelayButtonExecutionError::requires_inspection),
            );
            failure.release_confirmed = detail.map(|detail| detail.release_confirmed);
            failure
        }
    }
}

impl Runtime {
    pub async fn execute_board_power_action(
        &self,
        board: &BoardConfig,
        action: PowerAction,
    ) -> Result<String, PowerActionError> {
        if board.power_management.is_power_button() {
            // Own the reservation until the pulse has attempted its final release,
            // even if an HTTP/WebSocket caller stops waiting for the result.
            let state = self.clone();
            let board = board.clone();
            return tokio::spawn(async move {
                state.execute_board_power_action_inner(&board, action).await
            })
            .await
            .map_err(|error| {
                PowerActionError::Execution(
                    RelayButtonExecutionError {
                        press_attempted: true,
                        release_confirmed: false,
                        message: format!("power button worker stopped: {error}"),
                    }
                    .into(),
                )
            })?;
        }
        self.execute_board_power_action_inner(board, action).await
    }

    async fn execute_board_power_action_inner(
        &self,
        board: &BoardConfig,
        action: PowerAction,
    ) -> Result<String, PowerActionError> {
        if matches!(board.boot, crate::config::BootConfig::UefiHttp(_))
            && let Some(runtime) = self.board_runtime_status(&board.id).await
            && let Some(id) = runtime.active_session_id
            && let Some(session) = self.session_state(&id).await
        {
            session.change_power(action == PowerAction::On).await;
        }
        if let PowerManagementConfig::Qemu { virtual_device_id } = &board.power_management {
            return match action {
                PowerAction::On => {
                    let mac = board
                        .network_identity
                        .as_ref()
                        .ok_or_else(|| {
                            PowerActionError::InvalidConfig(
                                "QEMU board has no network identity".into(),
                            )
                        })?
                        .mac_address;
                    self.virtual_boards
                        .power_on(virtual_device_id, mac)
                        .await
                        .map_err(PowerActionError::Execution)
                }
                PowerAction::Off => self
                    .virtual_boards
                    .power_off(virtual_device_id)
                    .await
                    .map_err(PowerActionError::Execution),
            };
        }
        let _reservation = self
            .reserve_power_serial(&board.power_management)
            .await
            .map_err(PowerActionError::Execution)?;
        if board.power_management.is_power_button()
            && action == PowerAction::On
            && let Some(runtime) = self.board_runtime_status(&board.id).await
            && let Some(id) = runtime.active_session_id
            && let Some(session) = self.session_state(&id).await
            && session.is_stop_requested()
        {
            return Err(PowerActionError::InvalidConfig(
                "session is stopping before power button press".into(),
            ));
        }
        execute_power_action_for_board(board, action).await
    }

    pub async fn recover_board_power(
        &self,
        board: &BoardConfig,
    ) -> Result<String, PowerActionError> {
        if !board.power_management.is_power_button() {
            return self
                .execute_board_power_action(board, PowerAction::Off)
                .await;
        }
        let state = self.clone();
        let board = board.clone();
        tokio::spawn(async move {
            let _reservation = state
                .reserve_power_serial(&board.power_management)
                .await
                .map_err(PowerActionError::Execution)?;
            execute_power_recovery_for_board(&board).await
        })
        .await
        .map_err(|error| {
            PowerActionError::Execution(anyhow::anyhow!("power recovery worker stopped: {error}"))
        })?
    }

    pub async fn execute_session_power_action(
        &self,
        session: Arc<SessionState>,
        request: Request<'_>,
    ) -> Outcome {
        if !session.board().power_management.is_power_button() {
            let action = match request {
                Request::Explicit { action, .. } => action,
                Request::AutomaticOn => PowerAction::On,
                Request::Cleanup => PowerAction::Off,
            };
            return self
                .execute_board_power_action(session.board(), action)
                .await
                .map_err(action_failure);
        }
        loop {
            let next_request = match &request {
                Request::Explicit { id, action } => Request::Explicit {
                    id,
                    action: *action,
                },
                Request::AutomaticOn => Request::AutomaticOn,
                Request::Cleanup => Request::Cleanup,
            };
            let decision = match session.power_actions.begin(next_request) {
                Ok(decision) => decision,
                Err(error) if error.uncertain => {
                    return Err(match self.recover_board_power(session.board()).await {
                        Ok(_) => PowerFailure::conflict(
                            "触点已释放，前一次按键结果仍不确定，请核对板卡状态",
                        ),
                        Err(error) => {
                            let mut failure = PowerFailure::execution(
                                format!("power button contact recovery failed: {error:#}"),
                                true,
                            );
                            failure.release_confirmed = Some(false);
                            failure
                        }
                    });
                }
                Err(error) => return Err(error),
            };
            match decision {
                Decision::Start {
                    key,
                    action,
                    completion,
                } => {
                    let state = self.clone();
                    let session = session.clone();
                    tokio::spawn(async move {
                        let outcome = std::panic::AssertUnwindSafe(async {
                            if action == PowerAction::On && session.is_stop_requested() {
                                return Err(PowerFailure::conflict(
                                    "session is stopping before power button press",
                                ));
                            }
                            state
                                .execute_board_power_action(session.board(), action)
                                .await
                                .map_err(action_failure)
                        })
                        .catch_unwind()
                        .await;
                        let outcome = match outcome {
                            Ok(outcome) => outcome,
                            Err(_) => {
                                let _ = state.recover_board_power(session.board()).await;
                                Err(PowerFailure::execution(
                                    "power button task panicked; inspect the board before another press",
                                    true,
                                ))
                            }
                        };
                        session.power_actions.finish(&key, outcome);
                    });
                    return wait(completion).await;
                }
                Decision::Wait(completion) => return wait(completion).await,
                Decision::WaitThenCleanup(completion) => {
                    // Completion updates the phase before notifying us. Re-evaluate
                    // rather than assuming that an attempted On actually finished.
                    let _ = wait(completion).await;
                }
                Decision::Recover { uncertain } => {
                    let result = self
                        .recover_board_power(session.board())
                        .await
                        .map_err(action_failure)?;
                    if uncertain {
                        return Err(PowerFailure::execution(
                            "power button contacts were released but the previous action is unconfirmed; inspect the board",
                            true,
                        ));
                    }
                    return Ok(result);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(decision: Decision) -> (RequestKey, PowerAction, Completion) {
        match decision {
            Decision::Start {
                key,
                action,
                completion,
            } => (key, action, completion),
            _ => panic!("expected a new hardware operation"),
        }
    }

    #[test]
    fn unstarted_cleanup_only_releases_contacts() {
        let state = SessionPower::default();
        assert!(matches!(
            state.begin(Request::Cleanup).unwrap(),
            Decision::Recover { uncertain: false }
        ));
    }

    #[test]
    fn duplicate_request_replays_without_another_press() {
        let state = SessionPower::default();
        let request = || Request::Explicit {
            id: "one",
            action: PowerAction::On,
        };
        let (key, _, _) = start(state.begin(request()).unwrap());
        assert!(matches!(state.begin(request()).unwrap(), Decision::Wait(_)));
        state.finish(&key, Ok("pressed".into()));
        let Decision::Wait(completion) = state.begin(request()).unwrap() else {
            panic!("must replay");
        };
        assert_eq!(
            completion.borrow().as_ref().unwrap().as_ref().unwrap(),
            "pressed"
        );
    }

    #[test]
    fn conflicting_request_does_not_queue_an_extra_press() {
        let state = SessionPower::default();
        start(
            state
                .begin(Request::Explicit {
                    id: "one",
                    action: PowerAction::On,
                })
                .unwrap(),
        );
        for request in [
            Request::Explicit {
                id: "one",
                action: PowerAction::Off,
            },
            Request::Explicit {
                id: "two",
                action: PowerAction::On,
            },
        ] {
            assert_eq!(
                state.begin(request).err().unwrap().kind,
                ErrorKind::Conflict
            );
        }
    }

    #[test]
    fn automatic_reconnect_reuses_explicit_power_on() {
        let state = SessionPower::default();
        let (key, _, _) = start(
            state
                .begin(Request::Explicit {
                    id: "on",
                    action: PowerAction::On,
                })
                .unwrap(),
        );
        state.finish(&key, Ok("on requested".into()));
        assert!(matches!(
            state.begin(Request::AutomaticOn).unwrap(),
            Decision::Wait(_)
        ));
    }

    #[test]
    fn explicit_off_then_cleanup_never_presses_again() {
        let state = SessionPower::default();
        let (key, _, _) = start(state.begin(Request::AutomaticOn).unwrap());
        state.finish(&key, Ok("on requested".into()));
        let (key, _, _) = start(
            state
                .begin(Request::Explicit {
                    id: "off",
                    action: PowerAction::Off,
                })
                .unwrap(),
        );
        state.finish(&key, Ok("off requested".into()));
        assert!(matches!(
            state.begin(Request::Cleanup).unwrap(),
            Decision::Recover { uncertain: false }
        ));
        assert!(matches!(
            state.begin(Request::AutomaticOn).unwrap(),
            Decision::Wait(_)
        ));
    }

    #[test]
    fn cleanup_waits_for_active_on_before_deciding() {
        let state = SessionPower::default();
        let (key, _, _) = start(state.begin(Request::AutomaticOn).unwrap());
        assert!(matches!(
            state.begin(Request::Cleanup).unwrap(),
            Decision::WaitThenCleanup(_)
        ));
        state.finish(&key, Ok("on requested".into()));
        let (_, action, _) = start(state.begin(Request::Cleanup).unwrap());
        assert_eq!(action, PowerAction::Off);
    }

    #[test]
    fn uncertain_result_allows_recovery_but_never_another_press() {
        let state = SessionPower::default();
        let (key, _, _) = start(state.begin(Request::AutomaticOn).unwrap());
        state.finish(&key, Err(PowerFailure::execution("reply lost", true)));
        assert!(matches!(
            state.begin(Request::Cleanup).unwrap(),
            Decision::Recover { uncertain: true }
        ));
        assert_eq!(
            state
                .begin(Request::Explicit {
                    id: "retry",
                    action: PowerAction::On
                })
                .err()
                .unwrap()
                .kind,
            ErrorKind::Conflict
        );
    }

    #[test]
    fn failure_before_press_cannot_make_cleanup_press() {
        let state = SessionPower::default();
        let (key, _, _) = start(state.begin(Request::AutomaticOn).unwrap());
        state.finish(&key, Err(PowerFailure::execution("no relay", false)));
        assert!(matches!(
            state.begin(Request::Cleanup).unwrap(),
            Decision::Recover { uncertain: false }
        ));
    }

    #[test]
    fn request_identifiers_are_required_and_bounded() {
        let state = SessionPower::default();
        for id in ["".to_string(), " ".to_string(), "x".repeat(129)] {
            assert_eq!(
                state
                    .begin(Request::Explicit {
                        id: &id,
                        action: PowerAction::On
                    })
                    .err()
                    .unwrap()
                    .kind,
                ErrorKind::BadRequest
            );
        }
    }

    #[test]
    fn button_unconfirmed_rejection_requests_contact_recovery() {
        let state = SessionPower::default();
        let (key, _, _) = start(state.begin(Request::AutomaticOn).unwrap());
        state.finish(
            &key,
            Err(PowerFailure::execution("lost final release reply", true)),
        );
        let error = state
            .begin(Request::Explicit {
                id: "new",
                action: PowerAction::Off,
            })
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::Conflict);
        assert!(
            error.uncertain,
            "caller must attempt release recovery before returning the conflict"
        );
    }

    #[test]
    fn button_failed_cleanup_can_recover_but_cannot_repress() {
        let state = SessionPower::default();
        let (key, _, _) = start(state.begin(Request::AutomaticOn).unwrap());
        state.finish(&key, Ok("on requested".into()));
        let (key, _, _) = start(state.begin(Request::Cleanup).unwrap());
        state.finish(
            &key,
            Err(PowerFailure::execution("relay temporarily busy", false)),
        );
        assert!(matches!(
            state.begin(Request::Cleanup).unwrap(),
            Decision::Recover { uncertain: true }
        ));
    }

    #[test]
    fn a_new_explicit_on_starts_a_new_cleanup_generation() {
        let state = SessionPower::default();
        let (on, _, _) = start(state.begin(Request::AutomaticOn).unwrap());
        state.finish(&on, Ok("first on".into()));
        let (off, _, _) = start(state.begin(Request::Cleanup).unwrap());
        state.finish(&off, Ok("first off".into()));
        let (on, _, _) = start(
            state
                .begin(Request::Explicit {
                    id: "new-on",
                    action: PowerAction::On,
                })
                .unwrap(),
        );
        state.finish(&on, Ok("second on".into()));
        let (next_off, _, _) = start(state.begin(Request::Cleanup).unwrap());
        assert_ne!(off, next_off);
    }

    #[test]
    fn client_identifiers_cannot_collide_with_internal_requests() {
        let state = SessionPower::default();
        let (key, _, _) = start(
            state
                .begin(Request::Explicit {
                    id: "automatic-on",
                    action: PowerAction::Off,
                })
                .unwrap(),
        );
        state.finish(&key, Ok("explicit off".into()));
        assert!(matches!(
            state.begin(Request::AutomaticOn).unwrap(),
            Decision::Start { .. }
        ));
    }

    #[test]
    fn request_history_is_bounded_without_eviction_or_replay() {
        let state = SessionPower::default();
        for n in 0..4096 {
            let (key, _, _) = start(
                state
                    .begin(Request::Explicit {
                        id: &n.to_string(),
                        action: PowerAction::On,
                    })
                    .unwrap(),
            );
            state.finish(&key, Ok("on requested".into()));
        }
        assert_eq!(
            state
                .begin(Request::Explicit {
                    id: "overflow",
                    action: PowerAction::On
                })
                .err()
                .unwrap()
                .kind,
            ErrorKind::Conflict
        );
        assert!(matches!(
            state
                .begin(Request::Explicit {
                    id: "0",
                    action: PowerAction::On
                })
                .unwrap(),
            Decision::Wait(_)
        ));
    }
}
