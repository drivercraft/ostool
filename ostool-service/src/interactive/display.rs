//! RFB 3.8 on a job-private Unix socket. Never forward the input side to clients.
use super::*;
use tokio::io::AsyncReadExt;

async fn request(stream: &mut UnixStream, w: u16, h: u16, incremental: bool) -> Result<()> {
    let mut msg = [3, incremental as u8, 0, 0, 0, 0, 0, 0, 0, 0];
    msg[6..8].copy_from_slice(&w.to_be_bytes());
    msg[8..].copy_from_slice(&h.to_be_bytes());
    stream.write_all(&msg).await?;
    Ok(())
}
fn buffer(w: u16, h: u16) -> Result<Vec<u8>> {
    ensure!(
        w > 0 && h > 0 && u32::from(w) * u32::from(h) <= 8_388_608,
        "unsupported framebuffer size"
    );
    Ok(vec![0; usize::from(w) * usize::from(h) * 4])
}
fn encode(w: u16, h: u16, rgba: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w.into(), h.into());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fast);
    encoder.write_header()?.write_image_data(rgba)?;
    Ok(out)
}
pub(super) async fn snapshot(view: &View) -> Result<Bytes, Code> {
    let ((w, h), frame) = {
        let state = view.lock().await;
        (state.size, state.frame.clone())
    };
    if frame.is_empty() {
        return Err(Code::TOO_EARLY);
    }
    tokio::task::spawn_blocking(move || encode(w, h, &frame))
        .await
        .ok()
        .and_then(Result::ok)
        .map(Bytes::from)
        .ok_or(Code::INTERNAL_SERVER_ERROR)
}
pub(super) async fn read(mut s: UnixStream, view: View, manual: bool) -> Result<()> {
    let mut version = [0; 12];
    s.read_exact(&mut version).await?;
    ensure!(&version == b"RFB 003.008\n", "expected RFB 3.8");
    s.write_all(&version).await?;
    let mut types = vec![0; s.read_u8().await? as usize];
    s.read_exact(&mut types).await?;
    ensure!(types.contains(&1), "private RFB handshake failed");
    s.write_u8(1).await?;
    ensure!(s.read_u32().await? == 0, "RFB negotiation failed");
    s.write_u8(1).await?;
    let (mut w, mut h) = (s.read_u16().await?, s.read_u16().await?);
    let mut format = [0; 16];
    s.read_exact(&mut format).await?;
    let len = s.read_u32().await?;
    ensure!(len <= 4096, "invalid desktop name");
    s.read_exact(&mut vec![0; len as usize]).await?;
    // 32-bit little endian, red in the least significant byte.
    s.write_all(&[
        0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0,
    ])
    .await?;
    s.write_all(&[2, 0, 0, 2, 0, 0, 0, 0, 255, 255, 255, 33])
        .await?;
    let mut pixels = buffer(w, h)?;
    request(&mut s, w, h, false).await?;
    loop {
        match s.read_u8().await? {
            2 => continue,
            3 => {
                let mut pad = [0; 3];
                s.read_exact(&mut pad).await?;
                let n = s.read_u32().await?;
                ensure!(n <= 1048576, "RFB clipboard too large");
                s.read_exact(&mut vec![0; n as usize]).await?;
                continue;
            }
            0 => {}
            _ => bail!("unsupported RFB message"),
        }
        s.read_u8().await?;
        let mut resize = false;
        for _ in 0..s.read_u16().await? {
            let (x, y, r, b) = (
                s.read_u16().await?,
                s.read_u16().await?,
                s.read_u16().await?,
                s.read_u16().await?,
            );
            match s.read_i32().await? {
                -223 => {
                    w = r;
                    h = b;
                    pixels = buffer(w, h)?;
                    resize = true;
                }
                0 => {
                    ensure!(
                        x <= w && y <= h && r <= w - x && b <= h - y,
                        "rectangle outside desktop"
                    );
                    for row in y..y + b {
                        let i = (row as usize * w as usize + x as usize) * 4;
                        let line = &mut pixels[i..i + r as usize * 4];
                        s.read_exact(line).await?;
                        for pixel in line.as_chunks_mut::<4>().0 {
                            pixel[3] = 255;
                        }
                    }
                }
                _ => bail!("unsupported RFB encoding"),
            }
        }
        if !resize {
            let frame = Bytes::copy_from_slice(&pixels);
            let mut state = view.lock().await;
            if state.size != (w, h) {
                state.generation += 1;
                state.size = (w, h);
            }
            state.frame = frame;
            state.ready |= manual;
            state.sequence += 1;
        }
        request(&mut s, w, h, !resize).await?;
    }
}
