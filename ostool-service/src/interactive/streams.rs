//! Video sockets are read-only. Only the QMP actor may inject input.
use super::*;
use axum::extract::ws::{Message, WebSocket};

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Input,
    Rtc,
    Rfb,
}

pub(super) async fn serve(
    socket: WebSocket,
    session: &Session,
    kind: Kind,
    expires: Instant,
) -> Result<()> {
    // Scope the observer to the upgraded connection, including quiet desktops.
    // The lease belongs to this socket, not to all connections from one tab.
    let mut owner = None;
    let result = {
        let stream = async {
            match kind {
                Kind::Input => control(socket, session, &mut owner).await,
                Kind::Rtc => rtc::serve(socket, &session.view).await,
                Kind::Rfb => rfb(socket, UnixStream::connect(&session.rfb).await?).await,
            }
        };
        tokio::pin!(stream);
        let mut heartbeat = tokio::time::interval(Duration::from_secs(30));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(expires) => break Ok(()),
                _ = session.tx.closed() => break Ok(()),
                result = &mut stream => break result,
                _ = heartbeat.tick() => session.observe().await,
            }
        }
    };
    session.observe().await;
    if let Some((actor, token)) = owner {
        let _ = input::dispatch(session, actor, input::Action::Release { token }).await;
    }
    result
}

async fn control(
    mut socket: WebSocket,
    session: &Session,
    owner: &mut Option<(Uuid, Uuid)>,
) -> Result<()> {
    let actor = Uuid::new_v4();
    while let Some(message) = socket.recv().await {
        let text = match message? {
            Message::Text(text) => text,
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Binary(_) => bail!("expected JSON input"),
        };
        let action = serde_json::from_str(&text)?;
        let releasing = matches!(action, input::Action::Release { .. });
        let reply = match input::dispatch(session, actor, action).await {
            Ok(reply) => {
                if let input::Reply::Claimed(token) = reply {
                    *owner = Some((actor, token));
                } else if releasing {
                    *owner = None;
                }
                reply.json()
            }
            Err(error) => error.json(),
        };
        socket.send(Message::Text(reply.to_string().into())).await?;
    }
    Ok(())
}

async fn rfb(mut socket: WebSocket, mut qemu: UnixStream) -> Result<()> {
    let mut buf = [0; 65536];
    let mut client = Vec::new();
    let mut step = 0;
    loop {
        tokio::select! {
            n = qemu.read(&mut buf) => {
                let n = n?;
                if n == 0 { return Ok(()) }
                socket.send(Message::Binary(Bytes::copy_from_slice(&buf[..n]))).await?;
            }
            msg = socket.recv() => {
                let data = match msg.transpose()? {
                    Some(Message::Binary(data)) => data,
                    Some(Message::Ping(_) | Message::Pong(_)) => continue,
                    _ => return Ok(()),
                };
                client.extend_from_slice(&data);
                let mut offset = 0;
                while let Some((n, packet)) = readonly(&client[offset..], &mut step)? {
                    qemu.write_all(&packet).await?;
                    offset += n;
                }
                client.drain(..offset);
            }
        }
    }
}

// Parse across WebSocket boundaries. Never pass through input, clipboard,
// resize, extension negotiation or an exclusive ClientInit.
fn readonly(data: &[u8], step: &mut usize) -> Result<Option<(usize, Vec<u8>)>> {
    if let Some(expected) = [b"RFB 003.008\n".as_slice(), &[1], &[1]].get(*step) {
        if data.len() < expected.len() {
            return Ok(None);
        }
        ensure!(data.starts_with(expected), "unexpected RFB handshake");
        *step += 1;
        return Ok(Some((expected.len(), expected.to_vec())));
    }
    let Some(&tag) = data.first() else {
        return Ok(None);
    };
    let n = match tag {
        0 => 20,
        2 if data.len() < 4 => return Ok(None),
        2 => {
            let count = u16::from_be_bytes([data[2], data[3]]) as usize;
            ensure!(count <= 256, "encoding list too large");
            4 + count * 4
        }
        3 => 10,
        _ => bail!("not a display request"),
    };
    if data.len() < n {
        return Ok(None);
    }
    let mut packet = data[..n].to_vec();
    if tag == 2 {
        packet.truncate(4);
        for &encoding in data[4..n].as_chunks::<4>().0 {
            if matches!(
                i32::from_be_bytes(encoding),
                0 | 1 | 5 | 7 | 16 | -223 | -256..=-247
            ) {
                packet.extend(encoding)
            }
        }
        let count = ((packet.len() - 4) / 4) as u16;
        packet[2..4].copy_from_slice(&count.to_be_bytes());
    }
    Ok(Some((n, packet)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewer_cannot_inject_or_negotiate_extensions() {
        let mut step = 0;
        assert!(readonly(b"RFB", &mut step).unwrap().is_none());
        for part in [b"RFB 003.008\n".as_slice(), &[1], &[1]] {
            readonly(part, &mut step).unwrap().unwrap();
        }
        let data = [2, 0, 0, 2, 0, 0, 0, 7, 255, 255, 255, 17, 4, 0];
        assert!(readonly(&data[..10], &mut step).unwrap().is_none());
        let (n, bytes) = readonly(&data, &mut step).unwrap().unwrap();
        assert_eq!(bytes, [2, 0, 0, 1, 0, 0, 0, 7]);
        assert!(readonly(&data[n..], &mut step).is_err());
        let mut maximum = vec![2, 0, 1, 0];
        maximum.resize(1028, 0);
        assert_eq!(readonly(&maximum, &mut step).unwrap().unwrap().1, maximum);
        for tag in [5, 6, 150, 251, 255] {
            assert!(readonly(&[tag], &mut step).is_err())
        }
    }

    #[tokio::test]
    async fn idle_stream_survives_without_polling_and_reclaims_input_after_expiry() {
        use axum::extract::WebSocketUpgrade;
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::{connect_async, tungstenite::Message as Frame};
        let (tx, mut rx) = mpsc::channel(4);
        let s = Session {
            job: ostool_core::job::Jobs::default()
                .submit("demo".into(), "interactive")
                .unwrap(),
            view: Default::default(),
            tx,
            seen: Arc::new(Mutex::new(Instant::now())),
            project: Value::Null,
            rfb: Default::default(),
        };
        let (qmp, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"{}\n{\"return\":{}}\n").await.unwrap();
        let mut console = input::Console::new(qmp).await.unwrap();
        let view = s.view.clone();
        view.lock().await.frame = Bytes::from_static(&[0; 4]);
        view.lock().await.ready = true;
        let actor = tokio::spawn(async move { console.serve(&mut rx, &view).await });
        let session = s.clone();
        let app = Router::new().route(
            "/",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |socket| async move {
                    serve(
                        socket,
                        &session,
                        Kind::Input,
                        Instant::now() + Duration::from_secs(600),
                    )
                    .await
                    .unwrap();
                })
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        let (mut ws, _) = connect_async(format!("ws://{addr}/")).await.unwrap();
        let claim = Frame::text(r#"{"type":"claim"}"#);
        ws.send(claim.clone()).await.unwrap();
        let first: Value =
            serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(first["lease_ms"], 5000);
        let token = first["token"].as_str().unwrap();
        // Neither status calls nor control heartbeats are sent during the idle period.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(301)).await;
        tokio::time::resume();
        timeout(Duration::from_secs(2), async {
            while s.seen.lock().await.elapsed() >= Duration::from_secs(300) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the open stream must keep the job observed");
        ws.send(Frame::text(
            json!({"type":"heartbeat","token":token}).to_string(),
        ))
        .await
        .unwrap();
        let refusal: Value =
            serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(refusal, json!({"error":"control_lost","status":409}));
        ws.send(claim).await.unwrap();
        let second: Value =
            serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_ne!(second["token"].as_str().unwrap(), token);
        ws.close(None).await.unwrap();
        timeout(Duration::from_secs(2), async {
            while s.view.lock().await.controlled {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        actor.abort();
        server.abort();
    }
}
