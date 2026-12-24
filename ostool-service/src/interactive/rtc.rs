//! One ICE-lite peer per viewer. Signalling stays on the authenticated socket.
use super::*;
use axum::extract::ws::{Message, WebSocket};
use std::{net::Ipv4Addr, process::Stdio, time::Instant as Clock};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig,
    media::MediaTime,
    net::{Protocol, Receive},
};
use tokio::{
    net::UdpSocket,
    process::{ChildStdin, Command},
    sync::Semaphore,
};

static ENCODERS: Semaphore = Semaphore::const_new(4);

pub(super) fn address() -> Option<Ipv4Addr> {
    std::env::var("OSTOOL_RTC_IP")
        .ok()?
        .parse()
        .ok()
        .filter(Ipv4Addr::is_private)
}

const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) async fn serve(mut ws: WebSocket, view: &View) -> Result<()> {
    // Signalling, the UDP socket and the encoder all belong to this viewer.
    let _permit = ENCODERS.try_acquire()?;
    let (rtc, socket) = timeout(Duration::from_secs(5), negotiate(&mut ws)).await??;
    tokio::select! {
        result = wait_for_close(&mut ws) => result,
        result = send_video(rtc, socket, view) => result,
    }
}

async fn negotiate(ws: &mut WebSocket) -> Result<(Rtc, UdpSocket)> {
    let offer = loop {
        match ws.recv().await.transpose()? {
            Some(Message::Text(offer)) => break offer,
            Some(Message::Ping(_) | Message::Pong(_)) => continue,
            _ => bail!("expected SDP offer"),
        }
    };
    let socket = UdpSocket::bind((address().context("RTC disabled")?, 0)).await?;
    let mut rtc = RtcConfig::new()
        .set_crypto_provider(str0m::crypto::from_feature_flags().into())
        .clear_codecs()
        .enable_h264(true)
        .set_ice_lite(true)
        .build(Clock::now());
    rtc.add_local_candidate(Candidate::host(socket.local_addr()?, "udp")?);
    let answer = rtc.sdp_api().accept_offer(serde_json::from_str(&offer)?)?;
    ws.send(Message::Text(serde_json::to_string(&answer)?.into()))
        .await?;
    Ok((rtc, socket))
}

async fn wait_for_close(ws: &mut WebSocket) -> Result<()> {
    while let Some(message) = ws.recv().await {
        if matches!(message?, Message::Close(_)) {
            break;
        }
    }
    Ok(())
}

async fn send_video(mut rtc: Rtc, socket: UdpSocket, view: &View) -> Result<()> {
    let (tx, mut frames) = mpsc::channel(1);
    // Do not start FFmpeg until the peer has a working transport and video track.
    let encoder = encode(view, tx);
    tokio::pin!(encoder);
    let expires = Instant::now() + NEGOTIATION_TIMEOUT;
    let destination = socket.local_addr()?;
    let mut buf = [0u8; 2048];
    let start = Clock::now();
    let mut video = None;
    let mut connected = false;
    while rtc.is_alive() {
        let streaming = connected && video.is_some();
        ensure!(
            streaming || Instant::now() < expires,
            "WebRTC negotiation timed out"
        );
        let deadline = match rtc.poll_output()? {
            Output::Timeout(deadline) => deadline,
            Output::Transmit(packet) => {
                socket.send_to(&packet.contents, packet.destination).await?;
                continue;
            }
            Output::Event(event) => {
                match event {
                    Event::Connected => connected = true,
                    Event::MediaAdded(media) => video = Some(media.mid),
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        return Ok(());
                    }
                    _ => {}
                }
                continue;
            }
        };
        tokio::select! {
            _ = tokio::time::sleep_until(expires), if !streaming => bail!("WebRTC negotiation timed out"),
            result = &mut encoder, if streaming => return result,
            _ = tokio::time::sleep_until(deadline.into()) => {
                rtc.handle_input(Input::Timeout(Clock::now()))?;
            }
            received = socket.recv_from(&mut buf) => {
                let (n,source) = received?;
                if let Ok(contents) = buf[..n].try_into() {
                    let packet = Receive { proto: Protocol::Udp, source, destination, contents };
                    rtc.handle_input(Input::Receive(Clock::now(), packet))?;
                }
            }
            frame = frames.recv(), if streaming => {
                let writer = rtc.writer(video.context("no video track")?).context("missing writer")?;
                let pt = writer.payload_params().next().context("no H264")?.pt();
                let time = MediaTime::from_micros(start.elapsed().as_micros() as u64);
                writer.write(pt, Clock::now(), time, frame.context("encoder stopped")?)?;
            }
        }
    }
    Ok(())
}

async fn encode(view: &View, tx: mpsc::Sender<Vec<u8>>) -> Result<()> {
    let size @ (w, h) = view.lock().await.size;
    ensure!(w > 0 && h > 0, "no desktop yet");
    let node = std::env::var("OSTOOL_RENDER_NODE").unwrap_or_else(|_| "/dev/dri/renderD128".into());
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-vaapi_device",
            &node,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-video_size",
            &format!("{w}x{h}"),
            "-framerate",
            "60",
            "-i",
            "pipe:0",
            "-an",
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            "h264_vaapi",
            "-profile:v",
            "constrained_baseline",
            "-bf",
            "0",
            "-g",
            "30",
            "-qp",
            "23",
            "-async_depth",
            "1",
            "-bsf:v",
            "h264_metadata=aud=insert",
            "-flush_packets",
            "1",
            "-f",
            "h264",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let input = child.stdin.take().context("encoder stdin")?;
    let output = child.stdout.take().context("encoder stdout")?;
    tokio::select! {
        r = feed(view, size, input) => r,
        r = access_units(output, tx) => r,
        status = child.wait() => bail!("encoder exited: {}", status?),
    }
}

async fn feed(view: &View, size: (u16, u16), mut input: ChildStdin) -> Result<()> {
    let mut tick = tokio::time::interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut previous = 0;
    let mut idle = 0u64;
    loop {
        tick.tick().await;
        let frame = {
            let screen = view.lock().await;
            ensure!(size == screen.size, "desktop resized");
            // Flush the encoder pipeline after motion, then keep a slow idle refresh.
            if previous == screen.sequence {
                idle += 1;
                if idle > 3 && !idle.is_multiple_of(12) {
                    continue;
                }
            } else {
                idle = 0;
                previous = screen.sequence;
            }
            screen.frame.clone()
        };
        input.write_all(&frame).await?;
    }
}

// FFmpeg inserts an AUD at every access unit boundary. Pipe reads can split
// even a single start code, or contain more than one complete frame.
async fn access_units(
    mut output: impl tokio::io::AsyncRead + Unpin,
    tx: mpsc::Sender<Vec<u8>>,
) -> Result<()> {
    let mut bytes = Vec::with_capacity(65536);
    let mut offset = 0;
    loop {
        ensure!(output.read_buf(&mut bytes).await? > 0, "encoder EOF");
        while let Some(i) = bytes[offset..].windows(4).position(|s| s == [0, 0, 1, 9]) {
            let pos = i + offset;
            let end = if pos > 0 && bytes[pos - 1] == 0 {
                pos - 1
            } else {
                pos
            };
            if end > 0 {
                tx.send(bytes.drain(..end).collect()).await?;
            }
            offset = pos + 4 - end;
        }
        offset = offset.max(bytes.len().saturating_sub(3));
        ensure!(bytes.len() < 8 * 1024 * 1024, "invalid video stream");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn separates_complete_frames_across_pipe_reads() {
        let (mut pipe, reader) = tokio::io::duplex(2);
        let (tx, mut rx) = mpsc::channel(2);
        let write = async {
            for frame in [
                &[0, 0, 0, 1, 9, 16, 1][..],
                &[0, 0, 1, 9, 18, 2],
                &[0, 0, 0, 1, 9],
            ] {
                pipe.write_all(frame).await.unwrap();
            }
            drop(pipe)
        };
        let (_, result) = tokio::join!(write, access_units(reader, tx));
        assert!(result.is_err());
        assert_eq!(rx.recv().await.unwrap(), [0, 0, 0, 1, 9, 16, 1]);
        assert_eq!(rx.recv().await.unwrap(), [0, 0, 1, 9, 18, 2]);
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn unanswered_peer_has_a_bounded_negotiation() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let rtc = RtcConfig::new()
            .set_crypto_provider(str0m::crypto::from_feature_flags().into())
            .build(Clock::now());
        let view = View::default();
        let result = timeout(Duration::from_secs(12), send_video(rtc, socket, &view))
            .await
            .expect("negotiation did not end");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("negotiation timed out")
        );
        // A concurrently spawned process can hold a copy between fork and exec.
        // Require the same port to become reusable without racing its exec.
        tokio::time::resume();
        timeout(Duration::from_secs(2), async {
            loop {
                match UdpSocket::bind(addr).await {
                    Ok(_) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(e) => panic!("failed to bind released video port: {e}"),
                }
            }
        })
        .await
        .expect("the UDP port must be reusable after timeout");
    }
}
