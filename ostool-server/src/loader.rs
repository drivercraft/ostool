use anyhow::Context;
use httpboot_protocol::{LoaderAnnouncement, MacAddress, validate_device_protocol_version};
pub use ostool_core::loader::{LoaderDeviceSnapshot, LoaderRegistry};
use std::{collections::BTreeMap, net::SocketAddr, task::Poll};
use tokio::{
    net::UdpSocket,
    task::{JoinHandle, JoinSet},
};
const MAX_ANNOUNCEMENT_BYTES: usize = 1400;

pub async fn start_udp_discovery(state: crate::AppState) -> anyhow::Result<Option<JoinHandle<()>>> {
    let config = state.config.read().await.clone();
    if !config.loader_network.enabled {
        return Ok(None);
    }
    let sockets = bind_discovery(config.loader_network.bind_addr).await?;
    Ok(Some(tokio::spawn(async move {
        if let Err(error) = serve_udp_announcements(state, sockets).await {
            log::error!("loader discovery stopped: {error:#}");
        }
    })))
}

async fn bind_discovery(address: SocketAddr) -> anyhow::Result<Vec<UdpSocket>> {
    let unicast = UdpSocket::bind(address)
        .await
        .with_context(|| format!("failed to bind loader discovery UDP {address}"))?;
    #[cfg(target_os = "linux")]
    if let SocketAddr::V4(local) = unicast.local_addr()? {
        let mut sockets = vec![unicast];
        sockets.extend(bind_broadcasts(local).await?);
        return Ok(sockets);
    }
    Ok(vec![unicast])
}

#[cfg(target_os = "linux")]
async fn bind_broadcasts(local: std::net::SocketAddrV4) -> anyhow::Result<Vec<UdpSocket>> {
    use network_interface::{Addr, NetworkInterface, NetworkInterfaceConfig};
    use std::net::Ipv4Addr;

    // Linux does not deliver broadcast datagrams to a unicast-bound socket.
    // Scope both broadcast destinations to the configured LAN, even on a
    // server that also has a public interface.
    let (name, addr) = NetworkInterface::show()?
        .into_iter()
        .find_map(|interface| {
            interface.addr.into_iter().find_map(|addr| match addr {
                Addr::V4(v4) if v4.ip == *local.ip() => Some((interface.name.clone(), v4)),
                _ => None,
            })
        })
        .with_context(|| format!("no device interface for loader discovery {local}"))?;
    let mut sockets = Vec::with_capacity(2);
    let subnet = addr
        .netmask
        .map(|mask| ipnet::Ipv4Net::with_netmask(addr.ip, mask))
        .transpose()?
        .filter(|net| net.prefix_len() < 31)
        .map(|net| net.broadcast())
        .filter(|ip| *ip != Ipv4Addr::BROADCAST && *ip != addr.ip);
    for ip in subnet.into_iter().chain([Ipv4Addr::BROADCAST]) {
        let socket = UdpSocket::bind((ip, local.port())).await.with_context(|| {
            format!(
                "failed to bind loader broadcast {ip}:{} on {name}",
                local.port()
            )
        })?;
        socket
            .bind_device(Some(name.as_bytes()))
            .with_context(|| format!("failed to restrict loader broadcast to {name}"))?;
        sockets.push(socket);
    }
    Ok(sockets)
}

// Use one receive loop so all destinations share the same per-device tasks.
async fn receive_announcement(
    sockets: &mut [UdpSocket],
    bytes: &mut [u8],
) -> std::io::Result<(usize, SocketAddr)> {
    std::future::poll_fn(|cx| {
        let mut buffer = tokio::io::ReadBuf::new(bytes);
        for (index, socket) in sockets.iter().enumerate() {
            if let Poll::Ready(peer) = socket.poll_recv_from(cx, &mut buffer) {
                let length = buffer.filled().len();
                sockets.rotate_left(index + 1);
                return Poll::Ready(peer.map(|peer| (length, peer)));
            }
        }
        Poll::Pending
    })
    .await
}

async fn serve_udp_announcements(
    state: crate::AppState,
    mut sockets: Vec<UdpSocket>,
) -> anyhow::Result<()> {
    let mut buffer = [0; MAX_ANNOUNCEMENT_BYTES + 1];
    let mut tasks = JoinSet::new();
    let mut running = BTreeMap::<MacAddress, (String, tokio::task::AbortHandle)>::new();
    loop {
        let (length, peer) = receive_announcement(&mut sockets, &mut buffer).await?;
        if !crate::device_network::is_lan_address(peer.ip()) {
            continue;
        }
        while tasks.try_join_next().is_some() {}
        running.retain(|_, (_, task)| !task.is_finished());
        if length > MAX_ANNOUNCEMENT_BYTES {
            continue;
        }
        let Ok(announcement) = serde_json::from_slice::<LoaderAnnouncement>(&buffer[..length])
        else {
            continue;
        };
        if validate_device_protocol_version(announcement.protocol_version).is_err()
            || announcement.http_port == 0
        {
            continue;
        }
        state
            .loader_registry
            .touch_announcement(&announcement, &peer.ip().to_string())
            .await;
        let mac = announcement.mac_address;
        if let Some((epoch, task)) = running.get(&mac) {
            if *epoch == announcement.boot_epoch {
                continue;
            }
            task.abort();
        } else if running.len() >= 16 {
            continue;
        }
        let epoch = announcement.boot_epoch.clone();
        let device_state = state.clone();
        let task = tasks.spawn(async move {
            if let Err(error) = crate::device::reconcile(device_state, announcement, peer).await {
                log::warn!("device {mac} at {peer}: {error:#}");
            }
        });
        running.insert(mac, (epoch, task));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpboot_protocol::{DEVICE_PROTOCOL_VERSION, LoaderDeviceStatus, LoaderHardwareInfo};

    fn announcement(mac: MacAddress, boot_epoch: &str, arch: &str) -> LoaderAnnouncement {
        LoaderAnnouncement {
            protocol_version: DEVICE_PROTOCOL_VERSION,
            mac_address: mac,
            current_mac_address: mac,
            arch: arch.into(),
            loader_version: "test".into(),
            boot_epoch: boot_epoch.into(),
            http_port: 2999,
            serial_id: None,
            serial_ready: false,
        }
    }

    fn status(mac: MacAddress, boot_epoch: &str, arch: &str) -> LoaderDeviceStatus {
        LoaderDeviceStatus {
            protocol_version: DEVICE_PROTOCOL_VERSION,
            boot_epoch: boot_epoch.into(),
            mac_address: mac,
            current_mac_address: mac,
            arch: arch.into(),
            loader_version: "test".into(),
            hardware: LoaderHardwareInfo::default(),
            boot: None,
            boot_capabilities: None,
            ota: None,
            serial: None,
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn discovery_receives_unicast_and_both_broadcasts_on_the_same_port() {
        let mut sockets = bind_discovery("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let port = sockets[0].local_addr().unwrap().port();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        sender.bind_device(Some(b"lo")).unwrap();
        sender.set_broadcast(true).unwrap();
        for ip in ["127.0.0.1", "127.255.255.255", "255.255.255.255"] {
            sender.send_to(ip.as_bytes(), (ip, port)).await.unwrap();
            let mut bytes = [0; 32];
            let (size, peer) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                receive_announcement(&mut sockets, &mut bytes),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(peer, sender.local_addr().unwrap());
            assert_eq!(&bytes[..size], ip.as_bytes());
        }
    }

    #[tokio::test]
    async fn device_lan_udp_http_discovery_works_in_both_editions() {
        for edition in [
            crate::config::Edition::Local,
            crate::config::Edition::Public,
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut config = crate::ServerConfig {
                runtime: ostool_service::RuntimeConfig {
                    data_dir: root.path().join("data"),

                    ..Default::default()
                },
                ..Default::default()
            };
            config.tftp = crate::TftpConfig::Builtin(crate::BuiltinTftpConfig::default_with_root(
                root.path().join("tftp"),
            ));
            let manager = crate::tftp::service::build_tftp_manager(&config.tftp);
            let state = crate::test_support::build_test_app_state(
                root.path().join("test.env"),
                config,
                manager,
            )
            .await
            .unwrap();
            state.config.write().await.edition = edition;
            let mac = "02:00:00:00:00:42".parse().unwrap();
            let observed = status(mac, "udp-epoch", "future-isa");
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = axum::Router::new().route(
                "/api/v1/status",
                axum::routing::get(move || {
                    let observed = observed.clone();
                    async move { axum::Json(observed) }
                }),
            );
            let device = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let sockets = bind_discovery("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let address = sockets[0].local_addr().unwrap();
            #[cfg(target_os = "linux")]
            let address = SocketAddr::from(([127, 255, 255, 255], address.port()));
            let discovery = tokio::spawn(serve_udp_announcements(state.clone(), sockets));
            let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            sender.set_broadcast(true).unwrap();
            let mut announcement = announcement(mac, "udp-epoch", "future-isa");
            announcement.http_port = port;
            sender
                .send_to(&serde_json::to_vec(&announcement).unwrap(), address)
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Some(device) = state.loader_registry.snapshots().await.first() {
                        assert_eq!(device.mac_address, mac);
                        assert_eq!(device.arch, "future-isa");
                        assert!(device.online);
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(state.boards.read().await.is_empty());
            {
                let mut config = state.config.write().await;
                config.loader_network.enabled = true;
                config.loader_network.bind_addr = "127.0.0.1:0".parse().unwrap();
            }
            let task = start_udp_discovery(state).await.unwrap().unwrap();
            task.abort();
            discovery.abort();
            device.abort();
        }
    }
}
