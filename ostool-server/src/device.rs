//! Lab policy for discovered and provisioned device endpoints.
use crate::{AppState, api::router::board_id_for_mac, persistence::sql};
use anyhow::{Context, ensure};
use httpboot_protocol::LoaderAnnouncement;
use ostool_service::device::{DeviceConnection, reconcile_connected};
use std::{net::SocketAddr, time::Duration};
pub async fn reconcile(
    state: AppState,
    announcement: LoaderAnnouncement,
    peer: SocketAddr,
) -> anyhow::Result<()> {
    ensure!(
        crate::device_network::is_lan_address(peer.ip()),
        "device discovery source must be on the device LAN"
    );
    let board_id = board_id_for_mac(&*state.boards.read().await, announcement.mac_address);
    let provisioned = if let Some(id) = &board_id {
        crate::device_security::projection(&state, id)
            .await?
            .is_some()
    } else {
        false
    };
    let connection = if provisioned {
        crate::device_security::connection(&state, board_id.as_deref().unwrap()).await?
    } else {
        DeviceConnection::discovered(peer, announcement.http_port)?
    };
    reconcile_connected(state.runtime, announcement, peer, connection).await
}
/// Poll a configured HTTP or HTTPS device endpoint without requiring discovery.
pub async fn reconcile_provisioned(state: AppState, board_id: &str) -> anyhow::Result<()> {
    let connection = crate::device_security::connection(&state, board_id).await?;
    let observed = connection.status().await?;
    let board = state
        .boards
        .read()
        .await
        .get(board_id)
        .cloned()
        .context("board not found")?;
    let mac = board
        .network_identity
        .context("device has no configured identity")?
        .mac_address;
    ensure!(
        observed.mac_address == mac,
        "authenticated device reported another board MAC"
    );
    let announcement = LoaderAnnouncement {
        protocol_version: observed.protocol_version,
        mac_address: mac,
        current_mac_address: observed.current_mac_address,
        arch: observed.arch.clone(),
        loader_version: observed.loader_version.clone(),
        boot_epoch: observed.boot_epoch.clone(),
        http_port: 443,
        serial_id: observed.serial.as_ref().map(|s| s.serial_id.clone()),
        serial_ready: observed.serial.as_ref().is_some_and(|s| s.ready),
    };
    reconcile_connected(
        state.runtime,
        announcement,
        "127.0.0.1:0".parse()?,
        connection,
    )
    .await
}

pub fn start_authenticated_devices(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut tasks = tokio::task::JoinSet::new();
        let mut active = std::collections::BTreeMap::<
            String,
            (chrono::DateTime<chrono::Utc>, tokio::task::AbortHandle),
        >::new();
        let mut owners = std::collections::HashMap::new();
        let mut cursor = 0usize;
        let mut retry = std::collections::BTreeMap::<
            String,
            (
                chrono::DateTime<chrono::Utc>,
                tokio::time::Instant,
                Duration,
            ),
        >::new();
        loop {
            tokio::select! {
                _=tick.tick()=>{
                    let rows=state.database.query(sql::devices::CONNECTED_DEVICES).fetch_all().await;
                    let rows=match rows {Ok(rows)=>rows,Err(error)=>{
                        log::warn!("device identity lookup failed: {error:#}");
                        for (_,(_,handle)) in std::mem::take(&mut active){handle.abort();}
                        continue;
                    }};
                    let provisioned=rows.into_iter().filter_map(|row| match (row.try_get::<String,_>("board_id"),row.try_get::<chrono::DateTime<chrono::Utc>,_>("updated_at")) {
                        (Ok(id),Ok(revision))=>Some((id,revision)),
                        _=>{log::warn!("invalid stored device authentication metadata");None}
                    }).collect::<std::collections::BTreeMap<_,_>>();
                    let revoked=active.iter().filter(|(id,(revision,_))|provisioned.get(*id)!=Some(revision)).map(|(id,_)|id.clone()).collect::<Vec<_>>();
                    for id in revoked {if let Some((_,handle))=active.remove(&id){handle.abort();}}
                    retry.retain(|id,_|provisioned.contains_key(id));
                    let using=state.sessions.read().await.values().map(|session|session.board().id.clone()).collect::<std::collections::BTreeSet<_>>();
                    let entries=provisioned.into_iter().collect::<Vec<_>>();
                    let start=cursor;
                    for offset in 0..entries.len() {
                        if active.len()>=16 {break;}
                        let index=(start+offset)%entries.len();
                        let (id,revision)=&entries[index];
                        if active.contains_key(id){continue;}
                        if !using.contains(id) && retry.get(id).is_some_and(|(version,deadline,_)|version==revision && tokio::time::Instant::now()<*deadline){continue;}
                        let board=id.clone();let state=state.clone();
                        let handle=tasks.spawn(async move {match reconcile_provisioned(state,&board).await {Ok(())=>true,Err(error)=>{log::warn!("authenticated device {board}: {error:#}");false}}});
                        owners.insert(handle.id(),id.clone());active.insert(id.clone(),(*revision,handle));
                        cursor=(index+1)%entries.len();
                    }
                },
                result=tasks.join_next_with_id(),if !tasks.is_empty()=>{
                    let (id,success)=match result{Some(Ok((id,success)))=>(Some(id),success),Some(Err(error))=>(Some(error.id()),false),None=>(None,false)};
                    if let Some(id)=id && let Some(board)=owners.remove(&id) && active.get(&board).is_some_and(|(_,handle)|handle.id()==id) && let Some((revision,_))=active.remove(&board){
                        if success {retry.remove(&board);}else{
                            let delay=retry.get(&board).filter(|(version,_,_)|*version==revision).map(|(_,_,delay)|(*delay*2).min(Duration::from_secs(60))).unwrap_or(Duration::from_secs(4));
                            retry.insert(board,(revision,tokio::time::Instant::now()+delay,delay));
                        }
                    }
                },
            }
        }
    })
}
