use crate::state::AppState;
use anyhow::Context;
use httpboot_protocol::{DEVICE_PROTOCOL_VERSION, LoaderAnnouncement, MacAddress};
pub use ostool_core::loader::{LoaderDeviceSnapshot, LoaderRegistry};
use std::{collections::BTreeMap, sync::Arc};
use tokio::{net::UdpSocket, sync::Mutex, task::JoinHandle};

const MAX_ANNOUNCEMENT_BYTES: usize = 1400;
pub async fn start_udp_discovery(state: AppState) -> anyhow::Result<Option<JoinHandle<()>>> {
    let server_config = state.config.read().await.clone();
    if !server_config.loader_network.enabled {
        return Ok(None);
    }
    let socket = UdpSocket::bind(server_config.loader_network.bind_addr)
        .await
        .with_context(|| {
            format!(
                "failed to bind loader discovery UDP {}",
                server_config.loader_network.bind_addr
            )
        })?;
    socket.set_broadcast(true)?;
    Ok(Some(tokio::spawn(async move {
        if let Err(error) = serve_udp_announcements(state, socket).await {
            log::error!("loader discovery stopped: {error:#}");
        }
    })))
}

async fn serve_udp_announcements(state: AppState, socket: UdpSocket) -> anyhow::Result<()> {
    let mut buffer = [0_u8; MAX_ANNOUNCEMENT_BYTES + 1];
    let in_progress = Arc::new(Mutex::new(BTreeMap::<
        MacAddress,
        (String, tokio::task::AbortHandle),
    >::new()));
    loop {
        let (length, peer) = socket.recv_from(&mut buffer).await?;
        if length > MAX_ANNOUNCEMENT_BYTES {
            continue;
        }
        let Ok(announcement) = serde_json::from_slice::<LoaderAnnouncement>(&buffer[..length])
        else {
            continue;
        };
        if announcement.protocol_version != DEVICE_PROTOCOL_VERSION {
            log::warn!(
                "ignoring axloader announcement from {}: axloader protocol {} is required, got {}",
                peer,
                DEVICE_PROTOCOL_VERSION,
                announcement.protocol_version
            );
            continue;
        }
        state
            .loader_registry
            .touch_announcement(&announcement, &peer.ip().to_string())
            .await;
        let mac = announcement.mac_address;
        let mut running = in_progress.lock().await;
        if let Some((boot_epoch, task)) = running.get(&mac) {
            if *boot_epoch == announcement.boot_epoch {
                continue;
            }
            task.abort();
        }
        let active = in_progress.clone();
        let device_state = state.clone();
        let boot_epoch = announcement.boot_epoch.clone();
        let active_boot_epoch = boot_epoch.clone();
        let task = tokio::spawn(async move {
            if let Err(error) = crate::device::reconcile(device_state, announcement, peer).await {
                log::warn!("device {} at {}: {error:#}", mac, peer);
            }
            let mut running = active.lock().await;
            if running
                .get(&mac)
                .is_some_and(|(current, _)| *current == active_boot_epoch)
            {
                running.remove(&mac);
            }
        });
        running.insert(mac, (boot_epoch, task.abort_handle()));
    }
}
