//! Scoped serial/WebSocket workers. No worker may wait for another transport's I/O.

use std::future::pending;

use anyhow::Context;
use axum::extract::ws::Message;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    sync::{mpsc, watch},
};

use super::ws::{ClientControlMessage, decode_serial_payload};

// Bound memory in bytes as well as messages. At 1.5 Mbaud the output queue holds
// up to 1.7 seconds of traffic; a persistently stalled consumer ends the session.
const CHUNK_SIZE: usize = 4096;
const QUEUE_CHUNKS: usize = 64;
const CONTROL_MESSAGES: usize = 8;
pub(super) const MAX_COMMAND_SIZE: usize = CHUNK_SIZE * QUEUE_CHUNKS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    Finished,
    PeerClosed,
}

pub(super) struct Link<'a, F> {
    pub ready: watch::Receiver<bool>,
    pub heartbeat: F,
    pub job: Option<&'a ostool_core::job::Job>,
    pub commands: Option<(
        &'a dyn super::ManagedSerial,
        &'a crate::session::SessionState,
    )>,
}
pub(super) async fn run<R, W, S, I, E, F, H>(
    serial_rx: &mut R,
    serial_tx: &mut W,
    ws_sender: &mut S,
    ws_receiver: &mut I,
    link: Link<'_, F>,
) -> anyhow::Result<End>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    S: Sink<Message> + Unpin,
    S::Error: std::error::Error + Send + Sync + 'static,
    I: Stream<Item = Result<Message, E>> + Unpin,
    E: std::error::Error + Send + Sync + 'static,
    F: Fn() -> H,
    H: Future<Output = ()>,
{
    let Link {
        ready,
        heartbeat,
        commands,
        job,
    } = link;
    let (output_tx, mut output_rx) = mpsc::channel(QUEUE_CHUNKS);
    let (input_tx, mut input_rx) = mpsc::channel::<Vec<u8>>(QUEUE_CHUNKS);
    let (control_tx, mut control_rx) = mpsc::channel(CONTROL_MESSAGES);

    let (serial_result_tx, serial_result_rx) = tokio::sync::oneshot::channel();
    let read_serial = async {
        let mut buffer = [0; CHUNK_SIZE];
        let result = loop {
            let size = match serial_rx.read(&mut buffer).await {
                Ok(size) => size,
                Err(error) => {
                    break Err(anyhow::Error::new(error).context("serial read failed"));
                }
            };
            if size == 0 {
                break Ok(());
            }
            if let Some(job) = job {
                job.output(&buffer[..size]);
            }
            if output_tx.try_send(buffer[..size].to_vec()).is_err() {
                return Err(anyhow::anyhow!(
                    "serial output buffer full or closed; websocket cannot keep up"
                ));
            }
            tokio::task::yield_now().await;
        };
        // Close the queue first so the WebSocket writer can drain all accepted
        // chunks, then report EOF or the serial read error through that writer.
        drop(output_tx);
        let _ = serial_result_tx.send(result);
        pending::<anyhow::Result<()>>().await
    };
    let write_websocket = async {
        ws_sender
            .send(Message::Text(r#"{"type":"opened"}"#.into()))
            .await?;
        loop {
            let message = tokio::select! {
                output = output_rx.recv() => {
                    let Some(output) = output else {
                        return serial_result_rx
                            .await
                            .context("serial reader stopped without a result")?;
                    };
                    Message::Binary(output.into())
                }
                Some(control) = control_rx.recv() => control,
            };
            ws_sender
                .send(message)
                .await
                .context("failed to send serial output over websocket")?;
            heartbeat().await;
        }
    };
    let read_websocket = async {
        while let Some(message) = ws_receiver.next().await {
            let payload = match message? {
                Message::Binary(bytes) => Some(bytes.to_vec()),
                Message::Text(text) => {
                    let control: ClientControlMessage = serde_json::from_str(&text)?;
                    match control.kind.as_str() {
                        "close" => return Ok::<_, anyhow::Error>(End::Finished),
                        "tx" => Some(decode_serial_payload(control)?),
                        "command" => {
                            let (state, session) =
                                commands.context("server commands unavailable")?;
                            let id = control.id.context("missing command id")?;
                            Some(resolve(state, session, id).await?)
                        }
                        other => anyhow::bail!("unsupported websocket control type `{other}`"),
                    }
                }
                Message::Close(_) => return Ok(End::PeerClosed),
                Message::Ping(payload) => {
                    control_tx
                        .try_send(Message::Pong(payload))
                        .context("websocket control buffer full or closed")?;
                    None
                }
                Message::Pong(_) => None,
            };
            if let Some(payload) = payload {
                anyhow::ensure!(
                    payload.len() <= MAX_COMMAND_SIZE,
                    "serial command too large"
                );
                let chunks = payload.len().div_ceil(CHUNK_SIZE);
                // Single producer: reserve the entire command before publishing its first byte.
                anyhow::ensure!(chunks <= input_tx.capacity(), "serial command buffer full");
                for chunk in payload.chunks(CHUNK_SIZE) {
                    input_tx
                        .try_send(chunk.to_vec())
                        .context("serial command buffer closed")?;
                }
            }
            heartbeat().await;
            tokio::task::yield_now().await;
        }
        Ok(End::Finished)
    };
    let write_serial = async {
        let mut ready = ready;
        ready
            .wait_for(|ready| *ready)
            .await
            .context("power-on cancelled")?;
        while let Some(payload) = input_rx.recv().await {
            // SerialStream writes directly to the kernel. flush() calls blocking
            // tcdrain(), holding tokio::io::split's mutex and preventing reads.
            super::ws::write_serial_payload(serial_tx, &payload)
                .await
                .context("serial write failed")?;
        }
        Ok::<(), anyhow::Error>(())
    };

    // These futures borrow the transports, so cancellation drops every worker
    // before the caller can reunite/close the serial port. Nothing is detached.
    tokio::select! {
        result = read_serial => result.map(|_| End::Finished),
        result = write_websocket => result.map(|_| End::Finished),
        result = read_websocket => result,
        result = write_serial => result.map(|_| End::Finished),
    }
}

async fn resolve(
    state: &dyn super::ManagedSerial,
    session: &crate::session::SessionState,
    id: uuid::Uuid,
) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        !session.is_stop_requested() && session.snapshot().await.expires_at > chrono::Utc::now(),
        "session ended"
    );
    let command = session
        .shell_commands
        .read()
        .await
        .get(&id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("unknown session command"))?;
    Ok(state.expand(session, &command).await?.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{Sink, stream};
    use std::{
        io,
        pin::Pin,
        sync::Arc,
        task::{Context, Poll},
        time::Duration,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        sync::{Notify, mpsc, watch},
    };

    struct OutputSink {
        output: mpsc::UnboundedSender<Message>,
        gate: Option<tokio::sync::oneshot::Receiver<()>>,
        blocked: Arc<Notify>,
        gate_after_open: bool,
        opened: bool,
    }

    impl Sink<Message> for OutputSink {
        type Error = io::Error;
        fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            if self.gate.is_some() && (!self.gate_after_open || self.opened) {
                let gate = self.gate.as_mut().expect("gate checked above");
                if Pin::new(gate).poll(cx).is_pending() {
                    self.blocked.notify_one();
                    return Poll::Pending;
                }
                self.gate = None;
            }
            Poll::Ready(Ok(()))
        }
        fn start_send(mut self: Pin<&mut Self>, item: Message) -> io::Result<()> {
            let this = self.as_mut().get_mut();
            if matches!(&item, Message::Text(text) if text.as_str() == r#"{"type":"opened"}"#) {
                this.opened = true;
            }
            this.output.send(item).map_err(io::Error::other)
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    async fn deadline<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(2), future)
            .await
            .expect("transport stopped making progress")
    }

    #[tokio::test]
    async fn blocked_websocket_does_not_stop_serial_receive_and_eof_drains() {
        let (mut board, server) = tokio::io::duplex(64);
        let (mut rx, mut tx) = tokio::io::split(server);
        let (output, mut received) = mpsc::unbounded_channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        let blocked = Arc::new(Notify::new());
        let mut sink = OutputSink {
            output,
            gate: Some(gate),
            blocked: blocked.clone(),
            gate_after_open: false,
            opened: false,
        };
        let (_ready, ready) = watch::channel(true);
        let task = tokio::spawn(async move {
            run(
                &mut rx,
                &mut tx,
                &mut sink,
                &mut stream::pending::<Result<Message, io::Error>>(),
                Link {
                    ready,
                    heartbeat: || async {},
                    commands: None,
                    job: None,
                },
            )
            .await
        });
        deadline(blocked.notified()).await;
        let payload: Vec<u8> = (0..1024).map(|i| i as u8).collect();
        // More than the duplex hardware buffer: completion requires serial reads,
        // while the WebSocket sink is provably still blocked by the gate.
        deadline(board.write_all(&payload)).await.unwrap();
        board.shutdown().await.unwrap();
        release.send(()).unwrap();
        deadline(task).await.unwrap().unwrap();
        let mut bytes = Vec::new();
        while let Some(message) = received.recv().await {
            if let Message::Binary(chunk) = message {
                bytes.extend_from_slice(&chunk);
            }
        }
        assert_eq!(bytes, payload);
    }

    struct ErrorReader {
        bytes: std::io::Cursor<Vec<u8>>,
        error_observed: Arc<Notify>,
    }
    impl AsyncRead for ErrorReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            output: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if output.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            let size = std::io::Read::read(&mut self.bytes, output.initialize_unfilled())?;
            if size == 0 {
                self.error_observed.notify_one();
                Poll::Ready(Err(io::Error::other("receive failed")))
            } else {
                output.advance(size);
                Poll::Ready(Ok(()))
            }
        }
    }
    #[tokio::test]
    async fn receive_error_drains_accepted_output_before_failure() {
        let expected: Vec<u8> = (0..CHUNK_SIZE * QUEUE_CHUNKS / 2)
            .map(|i| (i % 251) as u8)
            .collect();
        let error_observed = Arc::new(Notify::new());
        let mut serial_rx = ErrorReader {
            bytes: std::io::Cursor::new(expected.clone()),
            error_observed: error_observed.clone(),
        };
        let mut serial_tx = tokio::io::sink();
        let (output, mut received) = mpsc::unbounded_channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        let blocked = Arc::new(Notify::new());
        let mut sink = OutputSink {
            output,
            gate: Some(gate),
            blocked: blocked.clone(),
            gate_after_open: true,
            opened: false,
        };
        let (_ready, ready) = watch::channel(true);
        let task = tokio::spawn(async move {
            run(
                &mut serial_rx,
                &mut serial_tx,
                &mut sink,
                &mut stream::pending::<Result<Message, io::Error>>(),
                Link {
                    ready,
                    heartbeat: || async {},
                    commands: None,
                    job: None,
                },
            )
            .await
        });

        deadline(blocked.notified()).await;
        deadline(error_observed.notified()).await;
        assert!(
            !task.is_finished(),
            "transport reported serial overflow before draining queued output"
        );

        release
            .send(())
            .expect("WebSocket writer was cancelled early");
        let error = deadline(task)
            .await
            .expect("transport task panicked")
            .unwrap_err();
        assert!(
            error.to_string().contains("serial read failed"),
            "{error:#}"
        );
        let mut actual = Vec::new();
        while let Some(message) = received.recv().await {
            if let Message::Binary(chunk) = message {
                actual.extend_from_slice(&chunk);
            }
        }
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn blocked_serial_write_does_not_stop_output_or_peer_close() {
        for initially_ready in [false, true] {
            assert_peer_progress_while_serial_write_waits(initially_ready).await;
        }
    }

    async fn assert_peer_progress_while_serial_write_waits(initially_ready: bool) {
        let (mut board, server) = tokio::io::duplex(16);
        let (mut rx, mut tx) = tokio::io::split(server);
        let (output, mut received) = mpsc::unbounded_channel();
        let mut sink = OutputSink {
            output,
            gate: None,
            blocked: Arc::new(Notify::new()),
            gate_after_open: false,
            opened: false,
        };
        let (commands, mut command_rx) = mpsc::unbounded_channel();
        let mut input = Box::pin(stream::poll_fn(move |cx| command_rx.poll_recv(cx)));
        let (_ready, ready) = watch::channel(initially_ready);
        let task = tokio::spawn(async move {
            run(
                &mut rx,
                &mut tx,
                &mut sink,
                &mut input,
                Link {
                    ready,
                    heartbeat: || async {},
                    commands: None,
                    job: None,
                },
            )
            .await
        });
        commands
            .send(Ok::<_, io::Error>(Message::Binary(vec![0x41; 128].into())))
            .unwrap();
        if initially_ready {
            let mut first = [0; 16];
            deadline(board.read_exact(&mut first)).await.unwrap();
            // Leave the rest unread, so the serial writer cannot finish.
        }
        commands
            .send(Ok(Message::Ping(b"waiting".to_vec().into())))
            .unwrap();
        board.write_all(b"still alive").await.unwrap();
        let mut got_output = false;
        let mut got_pong = false;
        while !got_output || !got_pong {
            match deadline(received.recv()).await.unwrap() {
                Message::Binary(bytes) => {
                    assert_eq!(bytes.as_ref(), b"still alive");
                    got_output = true;
                }
                Message::Pong(bytes) => {
                    assert_eq!(bytes.as_ref(), b"waiting");
                    got_pong = true;
                }
                _ => {}
            }
        }
        commands.send(Ok(Message::Close(None))).unwrap();
        deadline(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn output_overflow_terminates_instead_of_silently_losing_bytes() {
        let (mut board, server) = tokio::io::duplex(CHUNK_SIZE);
        let (mut rx, mut tx) = tokio::io::split(server);
        let (output, _received) = mpsc::unbounded_channel();
        let (_release, gate) = tokio::sync::oneshot::channel();
        let mut sink = OutputSink {
            output,
            gate: Some(gate),
            blocked: Arc::new(Notify::new()),
            gate_after_open: false,
            opened: false,
        };
        let (_ready, ready) = watch::channel(true);
        let task = tokio::spawn(async move {
            run(
                &mut rx,
                &mut tx,
                &mut sink,
                &mut stream::pending::<Result<Message, io::Error>>(),
                Link {
                    ready,
                    heartbeat: || async {},
                    commands: None,
                    job: None,
                },
            )
            .await
        });
        let writer = tokio::spawn(async move {
            board
                .write_all(&vec![0; CHUNK_SIZE * (QUEUE_CHUNKS + 2)])
                .await
        });
        let error = deadline(task).await.unwrap().unwrap_err();
        assert!(
            error.to_string().contains("serial output buffer full"),
            "{error:#}"
        );
        let _ = deadline(writer).await.unwrap();
    }

    #[tokio::test]
    async fn sustained_output_larger_than_queue_keeps_byte_order() {
        let (mut board, server) = tokio::io::duplex(CHUNK_SIZE);
        let (mut rx, mut tx) = tokio::io::split(server);
        let (output, mut received) = mpsc::unbounded_channel();
        let mut sink = OutputSink {
            output,
            gate: None,
            blocked: Arc::new(Notify::new()),
            gate_after_open: false,
            opened: false,
        };
        let (_ready, ready) = watch::channel(true);
        let task = tokio::spawn(async move {
            run(
                &mut rx,
                &mut tx,
                &mut sink,
                &mut stream::pending::<Result<Message, io::Error>>(),
                Link {
                    ready,
                    heartbeat: || async {},
                    commands: None,
                    job: None,
                },
            )
            .await
        });
        let payload: Vec<u8> = (0..CHUNK_SIZE * QUEUE_CHUNKS * 4)
            .map(|i| (i % 251) as u8)
            .collect();
        deadline(board.write_all(&payload)).await.unwrap();
        board.shutdown().await.unwrap();
        deadline(task).await.unwrap().unwrap();
        let mut bytes = Vec::new();
        while let Some(message) = received.recv().await {
            if let Message::Binary(chunk) = message {
                bytes.extend_from_slice(&chunk);
            }
        }
        assert_eq!(bytes, payload);
    }

    #[tokio::test]
    async fn oversized_command_is_rejected_before_writing_any_byte() {
        let (mut board, server) = tokio::io::duplex(64);
        let (mut rx, mut tx) = tokio::io::split(server);
        let (output, _received) = mpsc::unbounded_channel();
        let mut sink = OutputSink {
            output,
            gate: None,
            blocked: Arc::new(Notify::new()),
            gate_after_open: false,
            opened: false,
        };
        let (_ready, ready) = watch::channel(true);
        let mut input = stream::iter([Ok::<_, io::Error>(Message::Binary(
            vec![0; MAX_COMMAND_SIZE + 1].into(),
        ))]);
        let err = run(
            &mut rx,
            &mut tx,
            &mut sink,
            &mut input,
            Link {
                ready,
                heartbeat: || async {},
                commands: None,
                job: None,
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("serial command too large"));
        drop(rx.unsplit(tx));
        let mut bytes = Vec::new();
        board.read_to_end(&mut bytes).await.unwrap();
        assert!(bytes.is_empty());
    }

    #[tokio::test]
    async fn cancelling_workers_returns_serial_ownership() {
        let (mut board, server) = tokio::io::duplex(64);
        let (mut rx, mut tx) = tokio::io::split(server);
        let (output, _received) = mpsc::unbounded_channel();
        let (_release, gate) = tokio::sync::oneshot::channel();
        let blocked = Arc::new(Notify::new());
        let mut sink = OutputSink {
            output,
            gate: Some(gate),
            blocked: blocked.clone(),
            gate_after_open: false,
            opened: false,
        };
        let (_ready, ready) = watch::channel(true);
        let mut incoming = stream::pending::<Result<Message, io::Error>>();
        tokio::select! {
            _ = run(&mut rx, &mut tx, &mut sink, &mut incoming, Link { ready, heartbeat: || async {}, commands: None, job: None }) => panic!("transport ended early"),
            _ = blocked.notified() => {}
        }
        let mut server = rx.unsplit(tx);
        board.write_all(b"after cancellation").await.unwrap();
        let mut bytes = [0; 18];
        deadline(server.read_exact(&mut bytes)).await.unwrap();
        assert_eq!(&bytes, b"after cancellation");
    }
}
