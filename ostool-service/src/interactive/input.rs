use super::*;
use std::collections::BTreeMap;
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Action {
    Claim,
    Release {
        token: Uuid,
    },
    Heartbeat {
        token: Uuid,
    },
    Key {
        token: Uuid,
        key: String,
        down: bool,
    },
    Pointer {
        token: Uuid,
        generation: u64,
        x: u16,
        y: u16,
        button: Option<String>,
        down: bool,
    },
}

const LEASE: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(super) enum Reply {
    Claimed(Uuid),
    Accepted,
}

impl Reply {
    pub(super) fn json(&self) -> Value {
        match self {
            Self::Claimed(token) => json!({"token":token,"lease_ms":LEASE.as_millis()}),
            Self::Accepted => json!({"ok":true}),
        }
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Rejection {
    DisplayNotReady,
    ControlBusy,
    ControlLost,
    DisplayChanged,
    InvalidInput,
    InputBusy,
    SessionEnded,
}

impl Rejection {
    pub(super) fn json(self) -> Value {
        json!({"error":self,"status":self.status().as_u16()})
    }

    pub(super) fn status(self) -> Code {
        match self {
            Self::InvalidInput => Code::BAD_REQUEST,
            Self::SessionEnded => Code::GONE,
            _ => Code::CONFLICT,
        }
    }
}

pub(super) struct Request {
    actor: Uuid,
    action: Action,
    reply: oneshot::Sender<Result<Reply, Rejection>>,
}
pub(super) async fn native(
    State(h): State<Hub>,
    Path(id): Path<String>,
    Json(action): Json<Action>,
) -> Result<Json<Value>, Code> {
    dispatch(&h.lookup(&id).await?, Uuid::nil(), action)
        .await
        .map(|reply| Json(reply.json()))
        .map_err(Rejection::status)
}

pub(super) async fn dispatch(s: &Session, actor: Uuid, action: Action) -> Result<Reply, Rejection> {
    let (reply, rx) = oneshot::channel();
    s.tx.try_send(Request {
        actor,
        action,
        reply,
    })
    .map_err(|error| match error {
        mpsc::error::TrySendError::Full(_) => Rejection::InputBusy,
        mpsc::error::TrySendError::Closed(_) => Rejection::SessionEnded,
    })?;
    rx.await.map_err(|_| Rejection::SessionEnded)?
}
pub(super) struct Console {
    qmp: BufReader<UnixStream>,
    owner: Option<(Uuid, Uuid, Instant)>,
    pressed: BTreeMap<String, Value>,
    generation: u64,
}
impl Console {
    pub(super) async fn new(socket: UnixStream) -> Result<Self> {
        let mut this = Self {
            qmp: BufReader::new(socket),
            owner: None,
            pressed: BTreeMap::new(),
            generation: 0,
        };
        this.qmp.read_line(&mut String::new()).await?;
        this.execute(json!({"execute":"qmp_capabilities"})).await?;
        Ok(this)
    }
    async fn execute(&mut self, msg: Value) -> Result<()> {
        self.qmp.write_all(format!("{msg}\n").as_bytes()).await?;
        loop {
            let mut line = String::new();
            ensure!(self.qmp.read_line(&mut line).await? > 0, "QMP closed");
            let reply: Value = serde_json::from_str(&line)?;
            if reply.get("return").is_some() {
                return Ok(());
            }
            ensure!(reply.get("error").is_none(), "QMP: {reply}");
        }
    }
    async fn send(&mut self, events: Vec<Value>) -> Result<()> {
        if !events.is_empty() {
            self.execute(json!({"execute":"input-send-event","arguments":{"events":events}}))
                .await?;
        }
        Ok(())
    }
    async fn release(&mut self, view: &View) -> Result<()> {
        self.owner = None;
        view.lock().await.controlled = false;
        let events = std::mem::take(&mut self.pressed).into_values().collect();
        self.send(events).await
    }
    pub(super) async fn serve(
        &mut self,
        rx: &mut mpsc::Receiver<Request>,
        view: &View,
    ) -> Result<()> {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            let request = tokio::select! {
                _ = tick.tick() => None,
                request = rx.recv() => Some(request.context("input closed")?),
            };
            if let Some((_, _, end)) = self.owner
                && (end <= Instant::now() || view.lock().await.generation != self.generation)
            {
                self.release(view).await?;
            }
            if let Some(Request {
                actor,
                action,
                reply,
            }) = request
            {
                let response =
                    timeout(Duration::from_secs(3), self.apply(actor, action, view)).await??;
                let _ = reply.send(response);
            }
        }
    }
    async fn apply(
        &mut self,
        actor: Uuid,
        action: Action,
        view: &View,
    ) -> Result<Result<Reply, Rejection>> {
        let token = match &action {
            Action::Claim => {
                if self
                    .owner
                    .is_some_and(|(who, _, _)| !who.is_nil() || actor.is_nil())
                {
                    return Ok(Err(Rejection::ControlBusy));
                }
                if self.owner.is_some() {
                    self.release(view).await?;
                }
                let mut v = view.lock().await;
                if !v.ready || v.frame.is_empty() {
                    return Ok(Err(Rejection::DisplayNotReady));
                }
                self.generation = v.generation;
                v.controlled = true;
                v.intervened |= !actor.is_nil();
                let token = Uuid::new_v4();
                self.owner = Some((actor, token, Instant::now() + LEASE));
                return Ok(Ok(Reply::Claimed(token)));
            }
            Action::Release { token }
            | Action::Heartbeat { token }
            | Action::Key { token, .. }
            | Action::Pointer { token, .. } => *token,
        };
        if !self
            .owner
            .is_some_and(|(who, key, _)| who == actor && key == token)
        {
            if let Action::Pointer { generation, .. } = &action
                && *generation != view.lock().await.generation
            {
                return Ok(Err(Rejection::DisplayChanged));
            }
            return Ok(Err(Rejection::ControlLost));
        }
        let mut events = vec![];
        match action {
            Action::Release { .. } => self.release(view).await?,
            Action::Key { key, down, .. } => {
                if !valid_key(&key) {
                    return Ok(Err(Rejection::InvalidInput));
                }
                let event =
                    json!({"type":"key","data":{"down":down,"key":{"type":"qcode","data":key}}});
                self.track(key, event, down, &mut events);
            }
            Action::Pointer {
                generation,
                x,
                y,
                button,
                down,
                ..
            } => {
                let v = view.lock().await;
                let (w, h) = v.size;
                if generation != v.generation || x >= w || y >= h {
                    return Ok(Err(Rejection::DisplayChanged));
                }
                for (axis, p, n) in [("x", x, w), ("y", y, h)] {
                    events.push(json!({"type":"abs","data":{"axis":axis,"value":u32::from(p)*32767/u32::from(n.saturating_sub(1).max(1))}}));
                }
                if let Some(btn) = button {
                    if !matches!(
                        btn.as_str(),
                        "left" | "right" | "middle" | "wheel-up" | "wheel-down"
                    ) {
                        return Ok(Err(Rejection::InvalidInput));
                    }
                    let event = json!({"type":"btn","data":{"down":down,"button":btn}});
                    self.track(format!("btn:{btn}"), event, down, &mut events);
                }
            }
            _ => {}
        }
        self.send(events).await?;
        if let Some((_, _, expires)) = &mut self.owner {
            *expires = Instant::now() + LEASE;
        }
        Ok(Ok(Reply::Accepted))
    }
    fn track(&mut self, id: String, event: Value, down: bool, events: &mut Vec<Value>) {
        if down {
            let mut release = event.clone();
            release["data"]["down"] = json!(false);
            self.pressed.insert(id, release);
        } else if self.pressed.remove(&id).is_none() {
            return;
        }
        events.push(event)
    }
}
fn valid_key(key: &str) -> bool {
    (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric())
        || matches!(
            key,
            "ret"
                | "esc"
                | "ctrl"
                | "alt"
                | "shift"
                | "spc"
                | "tab"
                | "backspace"
                | "up"
                | "down"
                | "left"
                | "right"
                | "equal"
                | "minus"
                | "slash"
                | "dot"
                | "kp_multiply"
                | "kp_enter"
                | "shift_r"
                | "ctrl_r"
                | "alt_r"
                | "comma"
                | "grave_accent"
                | "semicolon"
                | "apostrophe"
                | "bracket_left"
                | "bracket_right"
                | "backslash"
                | "delete"
                | "home"
                | "end"
                | "pgup"
                | "pgdn"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn takeover_releases_modifiers_and_rejects_stale_writers() {
        let (client, peer) = UnixStream::pair().unwrap();
        let qmp = tokio::spawn(async move {
            let mut peer = BufReader::new(peer);
            peer.write_all(b"{}\n").await.unwrap();
            let mut messages = Vec::new();
            for _ in 0..3 {
                let mut line = String::new();
                peer.read_line(&mut line).await.unwrap();
                messages.push(serde_json::from_str::<Value>(&line).unwrap());
                peer.write_all(b"{\"return\":{}}\n").await.unwrap();
            }
            messages
        });
        let view = View::default();
        let mut console = Console::new(client).await.unwrap();
        let agent = Uuid::nil();
        let user = Uuid::new_v4();
        assert!(
            console
                .apply(agent, Action::Claim, &view)
                .await
                .unwrap()
                .is_err()
        );
        {
            let mut screen = view.lock().await;
            screen.frame = Bytes::from_static(b"frame");
            screen.ready = true;
        }
        let claim = console
            .apply(agent, Action::Claim, &view)
            .await
            .unwrap()
            .unwrap();
        let Reply::Claimed(token) = claim else {
            panic!("expected control token")
        };
        console
            .apply(
                agent,
                Action::Key {
                    token,
                    key: "ctrl".into(),
                    down: true,
                },
                &view,
            )
            .await
            .unwrap()
            .unwrap();
        console
            .apply(user, Action::Claim, &view)
            .await
            .unwrap()
            .unwrap();
        assert!(
            console
                .apply(agent, Action::Heartbeat { token }, &view)
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            console
                .apply(agent, Action::Claim, &view)
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            console
                .apply(Uuid::new_v4(), Action::Claim, &view)
                .await
                .unwrap()
                .is_err()
        );
        let messages = qmp.await.unwrap();
        assert_eq!(messages[1]["arguments"]["events"][0]["data"]["down"], true);
        assert_eq!(messages[2]["arguments"]["events"][0]["data"]["down"], false);
        assert!(view.lock().await.intervened);
    }
}
