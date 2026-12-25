//! Async YMODEM file transfer protocol implementation.

use std::io::{Error, ErrorKind, Result};

use futures::{
    AsyncReadExt, AsyncWriteExt,
    io::{AsyncRead, AsyncWrite},
};

use crate::{command::bounded, crc::crc16_ccitt};

pub(crate) const RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

const SOH: u8 = 0x01;
const STX: u8 = 0x02;
const EOT: u8 = 0x04;
pub(crate) const ACK: u8 = 0x06;
pub(crate) const NAK: u8 = 0x15;
const EOF: u8 = 0x1A;
pub(crate) const CRC: u8 = 0x43;
pub(crate) const DEFAULT_BLOCK_RETRIES: usize = 10;

#[derive(PartialEq, Eq)]
enum Reply {
    Ack,
    Retry,
}

pub struct Ymodem {
    crc_mode: bool,
    blk: u8,
    max_block_retries: usize,
}

impl Ymodem {
    pub fn new(crc_mode: bool) -> Self {
        Self {
            crc_mode,
            blk: 0,
            max_block_retries: DEFAULT_BLOCK_RETRIES,
        }
    }

    async fn getc<D: AsyncRead + Unpin>(dev: &mut D) -> Result<u8> {
        let mut buff = [0u8; 1];
        dev.read_exact(&mut buff).await?;
        Ok(buff[0])
    }

    async fn block_reply<D: AsyncRead + Unpin>(&self, dev: &mut D) -> Result<Reply> {
        match Self::getc(dev).await? {
            ACK => Ok(Reply::Ack),
            NAK => Ok(Reply::Retry),
            // Rockchip xyzModem asks for the same block again with 'C'.
            CRC if self.crc_mode => Ok(Reply::Retry),
            byte => Err(Error::new(
                ErrorKind::InvalidData,
                format!("unexpected YMODEM block response: {byte:#04x}"),
            )),
        }
    }

    fn request_byte(&self) -> u8 {
        if self.crc_mode { CRC } else { NAK }
    }

    async fn finish_file<D: AsyncRead + AsyncWrite + Unpin>(&mut self, dev: &mut D) -> Result<()> {
        // Some receivers NAK the first EOT and ACK the second.
        for _ in 0..self.max_block_retries {
            let reply = bounded(RESPONSE_TIMEOUT, "YMODEM EOT", async {
                dev.write_all(&[EOT]).await?;
                dev.flush().await?;
                self.block_reply(dev).await
            })
            .await?;
            if reply == Reply::Retry {
                continue;
            }

            // SE3588's xyzModem acknowledges EOT in both get_hdr and
            // stream_read. Consume that extra ACK before the next request.
            bounded(RESPONSE_TIMEOUT, "YMODEM end handshake", async {
                let mut request = Self::getc(dev).await?;
                if request == ACK {
                    request = Self::getc(dev).await?;
                }
                if request != self.request_byte() {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        format!("unexpected YMODEM final header request: {request:#04x}"),
                    ));
                }
                Ok(())
            })
            .await?;
            // Stop exactly at the final ACK. Remaining bytes belong to U-Boot.
            return self.send_blk(dev, &[0], 0, true).await;
        }
        Err(Error::new(
            ErrorKind::InvalidData,
            "YMODEM EOT retry limit reached",
        ))
    }

    /// Send exactly `size` bytes, padding only the last data block.
    pub async fn send<D, F>(
        &mut self,
        dev: &mut D,
        file: &mut F,
        name: &str,
        size: usize,
        on_progress: impl Fn(usize),
    ) -> Result<()>
    where
        D: AsyncWrite + AsyncRead + Unpin,
        F: AsyncRead + Unpin,
    {
        info!("Sending file: {name}");

        self.blk = 0;
        self.send_header(dev, name, size).await?;

        let mut buff = [0u8; 1024];
        let mut send_size = 0;

        while send_size < size {
            let n = (size - send_size).min(buff.len());
            file.read_exact(&mut buff[..n]).await?;
            self.send_blk(dev, &buff[..n], EOF, false).await?;
            send_size += n;
            on_progress(send_size);
        }

        self.finish_file(dev).await
    }

    async fn send_header<D: AsyncWrite + AsyncRead + Unpin>(
        &mut self,
        dev: &mut D,
        name: &str,
        size: usize,
    ) -> Result<()> {
        let header = format!("{name}\0{size}\0");
        if header.len() > 1024 || name.contains('\0') || name.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "invalid YMODEM file name",
            ));
        }
        self.send_blk(dev, header.as_bytes(), 0, false).await?;
        // Standard receivers send ACK followed by a data request. Rockchip
        // sends just ACK and waits for block 1, so allow a brief grace period.
        let request = Self::getc(dev);
        futures::pin_mut!(request);
        if let futures::future::Either::Left((byte, _)) = futures::future::select(
            request,
            futures_timer::Delay::new(std::time::Duration::from_millis(200)),
        )
        .await
        {
            let byte = byte?;
            if byte != self.request_byte() {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("unexpected YMODEM data request: {byte:#04x}"),
                ));
            }
        }
        Ok(())
    }

    async fn send_blk<D: AsyncWrite + AsyncRead + Unpin>(
        &mut self,
        dev: &mut D,
        data: &[u8],
        pad: u8,
        last: bool,
    ) -> Result<()> {
        let (len, p) = if data.len() > 128 {
            (1024, STX)
        } else {
            (128, SOH)
        };
        let blk = if last { 0 } else { self.blk };
        let mut buf = vec![pad; len];
        buf[..data.len()].copy_from_slice(data);
        let crc = self.crc_mode.then(|| crc16_ccitt(0, &buf).to_be_bytes());
        for _ in 0..self.max_block_retries {
            let result = bounded(RESPONSE_TIMEOUT, "YMODEM block ACK", async {
                dev.write_all(&[p, blk, !blk]).await?;

                dev.write_all(&buf).await?;
                if let Some(crc) = crc {
                    dev.write_all(&crc).await?;
                }
                dev.flush().await?;
                self.block_reply(dev).await
            })
            .await?;
            if result == Reply::Ack {
                self.blk = self.blk.wrapping_add(1);
                return Ok(());
            }
        }
        Err(Error::new(
            ErrorKind::InvalidData,
            format!("YMODEM block {blk} retry limit reached"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::VecDeque,
        pin::Pin,
        sync::Mutex,
        task::{Context, Poll},
    };

    use futures::io::Cursor;

    struct ScriptedDevice {
        reads: VecDeque<u8>,
        writes: Vec<u8>,
    }

    impl AsyncRead for ScriptedDevice {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut [u8],
        ) -> Poll<Result<usize>> {
            if self.reads.is_empty() {
                return Poll::Ready(Ok(0));
            }

            let n = buf.len().min(self.reads.len());
            for slot in &mut buf[..n] {
                *slot = self.reads.pop_front().unwrap();
            }
            Poll::Ready(Ok(n))
        }
    }

    impl AsyncWrite for ScriptedDevice {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<Result<usize>> {
            self.writes.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn invalid_header_is_rejected_before_writing() {
        let mut dev = ScriptedDevice {
            reads: VecDeque::new(),
            writes: vec![],
        };
        for name in ["", "bad\0name", &"x".repeat(1024)] {
            let err = Ymodem::new(true)
                .send(&mut dev, &mut Cursor::new(b"x"), name, 1, |_| {})
                .await
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::InvalidInput);
            assert!(dev.writes.is_empty());
        }
    }

    #[tokio::test]
    async fn short_reads_do_not_pad_the_middle_of_a_block() -> Result<()> {
        let mut dev = ScriptedDevice {
            reads: VecDeque::from([ACK, CRC, ACK, ACK, CRC, ACK]),
            writes: vec![],
        };
        let mut file = Cursor::new(b"p").chain(Cursor::new(b"ayload"));
        Ymodem::new(true)
            .send(&mut dev, &mut file, "kernel", 7, |_| {})
            .await?;
        let data_start = 133 + 3;
        assert_eq!(&dev.writes[data_start..data_start + 7], b"payload");
        Ok(())
    }

    #[tokio::test]
    async fn truncated_input_cannot_complete_the_transfer() {
        let mut dev = ScriptedDevice {
            reads: VecDeque::from([ACK, CRC, ACK, ACK, CRC, ACK]),
            writes: vec![],
        };
        let err = Ymodem::new(true)
            .send(&mut dev, &mut Cursor::new(b"short"), "kernel", 7, |_| {})
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
        assert_eq!(dev.writes.len(), 133);
    }

    #[tokio::test]
    async fn completion_consumes_only_the_final_ack() -> Result<()> {
        for (end, eots) in [
            (&[ACK, CRC, ACK][..], 1),
            (&[NAK, ACK, CRC, ACK][..], 2),
            (&[ACK, ACK, CRC, ACK][..], 1),
        ] {
            let tail = b"transfer failed\r\nxyzModem - CRC mode\r\n=> ";
            let mut reads = VecDeque::from([ACK, CRC, ACK]);
            reads.extend(end);
            reads.extend(tail);
            let mut dev = ScriptedDevice {
                reads,
                writes: vec![],
            };
            Ymodem::new(true)
                .send(&mut dev, &mut Cursor::new(b"payload"), "kernel", 7, |_| {})
                .await?;
            let frame = 133;
            assert_eq!(dev.writes.len(), 3 * frame + eots);
            assert_eq!(&dev.writes[2 * frame..2 * frame + eots], vec![EOT; eots]);
            assert_eq!(&dev.writes[2 * frame + eots..][..4], &[SOH, 0, 255, 0]);
            assert_eq!(dev.reads.make_contiguous(), tail);
        }
        Ok(())
    }

    #[tokio::test]
    async fn crc_blocks_retry_actual_nak_and_rockchip_crc_requests() -> Result<()> {
        for rejection in [NAK, CRC] {
            let mut dev = ScriptedDevice {
                reads: VecDeque::from([rejection, ACK]),
                writes: vec![],
            };
            let mut protocol = Ymodem::new(true);
            protocol.blk = 1;
            protocol.send_blk(&mut dev, b"payload", EOF, false).await?;
            assert_eq!(dev.writes.len(), 2 * 133);
            assert_eq!(&dev.writes[..133], &dev.writes[133..]);
            assert_eq!(protocol.blk, 2);
        }
        Ok(())
    }

    #[tokio::test]
    async fn missing_block_ack_expires_without_replaying_the_transfer() {
        let (mut dev, _silent_peer) = tokio::io::duplex(4096);
        use tokio_util::compat::TokioAsyncReadCompatExt;
        let mut file = Cursor::new(b"payload".to_vec());
        let err = tokio::time::timeout(
            std::time::Duration::from_secs(7),
            Ymodem::new(true).send(&mut (&mut dev).compat(), &mut file, "kernel", 7, |_| {}),
        )
        .await
        .expect("stuck waiting for header ACK")
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn acked_block_resets_retry_budget() -> Result<()> {
        let mut reads = VecDeque::from([CRC, ACK, CRC]);
        reads.extend(std::iter::repeat_n(CRC, DEFAULT_BLOCK_RETRIES - 1));
        reads.extend([ACK, ACK, ACK, CRC, ACK]);

        let mut dev = ScriptedDevice {
            reads,
            writes: Vec::new(),
        };
        let mut file = Cursor::new(b"payload".to_vec());
        let progress = Mutex::new(Vec::new());

        Ymodem::new(true)
            .send(&mut dev, &mut file, "kernel", 7, |sent| {
                progress.lock().unwrap().push(sent);
            })
            .await?;

        assert_eq!(*progress.lock().unwrap(), vec![7]);
        assert!(dev.writes.contains(&EOT));
        Ok(())
    }
}
