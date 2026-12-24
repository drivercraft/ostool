//! Video sockets are read-only. Only the QMP actor may inject input.
use super::*;
use axum::extract::ws::{Message, WebSocket};

pub(super) async fn serve(socket: WebSocket, session: &Session, kind: &str) -> Result<()> {
    match kind {
        "input" => control(socket, session).await,
        "rtc" => rtc::serve(socket, &session.view).await,
        _ => rfb(socket, UnixStream::connect(&session.rfb).await?).await,
    }
}

async fn control(mut socket: WebSocket, s: &Session) -> Result<()> {
    // Each connection owns a distinct lease, even for a reconnecting tab.
    let actor = Uuid::new_v4();
    let mut lease = None;
    let result = async {
        while let Some(message) = socket.recv().await {
            let Message::Text(text) = message? else { break };
            let action = serde_json::from_str(&text)?;
            let reply = input::dispatch(s, actor, action)
                .await
                .map_err(|_| anyhow::anyhow!("input rejected"))?
                .0;
            if let Some(token) = reply.get("token") {
                lease = Some(serde_json::from_value(token.clone())?)
            }
            socket.send(Message::Text(reply.to_string().into())).await?;
        }
        Ok(())
    }
    .await;
    if let Some(token) = lease {
        let _ = input::dispatch(s, actor, input::Action::Release { token }).await;
    }
    result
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
                let Some(Message::Binary(data)) = msg.transpose()? else { return Ok(()) };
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
}
