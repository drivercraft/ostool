//! A local U-Boot transfer exposes only one random filename, read-only.
//! Dropping the future closes both sockets. RFC 1350 defaults are used even
//! when a client requests options (RFC 2347 allows a DATA response).
use anyhow::{Context, ensure};
use std::{net::Ipv4Addr, path::Path, time::Duration};
use tokio::{io::AsyncReadExt, net::UdpSocket, time::timeout};

pub(crate) async fn transfer(
    listener: UdpSocket,
    name: &str,
    path: &Path,
    board: Option<Ipv4Addr>,
) -> anyhow::Result<()> {
    let mut packet = [0; 1024];
    let peer = loop {
        let (size, peer) = listener.recv_from(&mut packet).await?;
        if board.is_some_and(|ip| peer.ip() != ip) || !packet[..size].starts_with(&[0, 1]) {
            continue;
        }
        let mut fields = packet[2..size].split(|b| *b == 0);
        if fields.next() == Some(name.as_bytes())
            && fields
                .next()
                .is_some_and(|mode| mode.eq_ignore_ascii_case(b"octet"))
            && packet[size - 1] == 0
        {
            break peer;
        }
    };
    let data = UdpSocket::bind((listener.local_addr()?.ip(), 0)).await?;
    data.connect(peer).await?;
    let mut file = tokio::fs::File::open(path).await?;
    let mut remaining = file.metadata().await?.len();
    let mut block = 1u16;
    packet[..2].copy_from_slice(&[0, 3]);
    loop {
        let n = remaining.min(512) as usize;
        packet[2..4].copy_from_slice(&block.to_be_bytes());
        file.read_exact(&mut packet[4..4 + n]).await?;
        let mut ack = [0; 5];
        let mut accepted = false;
        for _ in 0..6 {
            data.send(&packet[..4 + n]).await?;
            let wait = async {
                loop {
                    let n = data
                        .recv(&mut ack)
                        .await
                        .context("receive TFTP acknowledgement")?;
                    if n == 4 && ack[..2] == [0, 4] && ack[2..4] == packet[2..4] {
                        return Ok::<_, anyhow::Error>(());
                    }
                    ensure!(n < 2 || ack[..2] != [0, 5], "board rejected TFTP transfer");
                }
            };
            if let Ok(result) = timeout(Duration::from_secs(2), wait).await {
                result?;
                accepted = true;
                break;
            }
        }
        ensure!(accepted, "TFTP block {block} timed out");
        if n < 512 {
            return Ok(());
        }
        remaining -= n as u64;
        block = block.wrapping_add(1);
    }
}

#[tokio::test]
async fn only_requested_image_and_final_empty_block() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), [7; 512]).unwrap();
    let bind = (Ipv4Addr::LOCALHOST, 0);
    let listener = UdpSocket::bind(bind).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = UdpSocket::bind(bind).await.unwrap();
    let server = transfer(listener, "one.fit", file.path(), Some(Ipv4Addr::LOCALHOST));
    let reader = async {
        for request in [
            b"\0\x01other\0octet\0".as_slice(),
            b"\0\x01one.fit\0octet\0blksize\x001024\0",
        ] {
            client.send_to(request, addr).await.unwrap();
        }
        for i in [1, 2] {
            let mut packet = [0; 516];
            let (n, peer) = client.recv_from(&mut packet).await.unwrap();
            assert_eq!(n, if i == 1 { 516 } else { 4 });
            assert_eq!(packet[..4], [0, 3, 0, i]);
            assert!(packet[4..n].iter().all(|b| *b == 7));
            client.send_to(&[0, 4, 0, i], peer).await.unwrap();
        }
    };
    timeout(Duration::from_secs(3), async {
        tokio::join!(server, reader).0.unwrap()
    })
    .await
    .unwrap();
}
