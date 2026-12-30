//! A temporary console for projects which have a UART path but no inventory entry.
use crate::{AppState, api::error::ApiError};
use axum::{
    extract::{
        Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::IntoResponse,
};
use ostool_core::{
    job::{Job, Phase},
    resource::ResourceId,
};
use ostool_serial::{NativeBackend, PortLocator, SerialBackend};
use serde::Deserialize;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

#[derive(Deserialize)]
pub(crate) struct ConsoleRequest {
    port: String,
    baud: u32,
    #[serde(default)]
    hooks: Option<String>,
    #[serde(default)]
    tftp: bool,
}

pub(crate) async fn open(
    State(state): State<AppState>,
    Query(query): Query<ConsoleRequest>,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, ApiError> {
    if !state.policy.is_local() {
        return Err(ApiError::bad_request(
            "select a board session for lab consoles",
        ));
    }
    let parameters = httpboot_protocol::SerialParameters {
        baud_rate: query.baud.into(),
        ..Default::default()
    };
    ostool_serial::validate_host_parameters(parameters)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    #[cfg(unix)]
    let name = std::fs::canonicalize(&query.port)
        .map_err(|e| ApiError::bad_request(e.to_string()))?
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let name = query.port.trim_start_matches(r"\\.\").to_ascii_uppercase();
    let port = PortLocator {
        name: name.clone(),
        aliases: vec![query.port],
        serial_number: None,
    };
    let mut keys = ostool_core::scheduler::Resources::from([ResourceId::SerialLocator(name)]);
    let hooks = query
        .hooks
        .as_deref()
        .map(crate::uboot::LocalHooks::consume)
        .transpose()
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if query.tftp {
        keys.insert(ResourceId::Network("udp:69".into()));
    }
    if hooks.is_some() {
        keys.insert(ResourceId::UnidentifiedCustomPower);
    }
    let session = uuid::Uuid::new_v4().to_string();
    let (_, mut lease) = state
        .scheduler
        .acquire(session.clone(), vec![keys], None)
        .await
        .map_err(|e| ApiError::conflict(e.to_string()))?;
    let reservation = state
        .serial_manager
        .reserve(port.clone())
        .await
        .map_err(|e| ApiError::conflict(e.to_string()))?;
    let mut serial = NativeBackend
        .open(port, parameters)
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(ws
        .max_message_size(65536)
        .on_upgrade(move |mut socket| async move {
            let Ok(job) = state.jobs.submit(session, "uboot") else {
                return;
            };
            lease.activate();
            let started = job.running();
            let reset = if started && let Some(h) = &hooks {
                h.run(h.reset.as_deref()).await
            } else {
                Ok(())
            };
            let result = if let Err(e) = reset {
                Err(e)
            } else if started {
                let (wire, mut host) = tokio::io::duplex(64 * 1024);
                tokio::select! {
                    r=pump(&mut socket,&job,&mut host)=>r,
                    r=crate::uboot::serve(&mut *serial,wire,&job,query.tftp)=>r.map(|_|Phase::Succeeded),
                }
            } else {
                Ok(Phase::Canceled)
            };
            lease.releasing();
            drop(serial);
            drop(reservation);
            let cleanup = if started && let Some(h) = &hooks {
                h.run(h.power_off.as_deref())
                    .await
                    .err()
                    .map(|e| format!("{e:#}"))
            } else {
                None
            };
            if let Some(error) = &cleanup {
                lease.quarantine(error.clone())
            } else {
                lease.cleaned();
            }

            let phase = result.as_ref().copied().unwrap_or(Phase::Failed);
            let error = result.err().map(|e| format!("{e:#}"));
            job.finish(
                if cleanup.is_some() {
                    Phase::Failed
                } else {
                    phase
                },
                None,
                error.clone(),
                cleanup.clone(),
            );
            let error = error.or(cleanup);
            let event = if let Some(message) = error {
                serde_json::json!({"type":"error","message":message})
            } else {
                serde_json::json!({"type":"closed"})
            };
            let _ = timeout(
                Duration::from_secs(1),
                socket.send(Message::Text(event.to_string().into())),
            )
            .await;
        }))
}

async fn pump(
    socket: &mut WebSocket,
    job: &Job,
    serial: &mut tokio::io::DuplexStream,
) -> anyhow::Result<Phase> {
    let mut cancel = job.subscribe_cancel();
    let mut buf = [0; 8192];
    loop {
        tokio::select! {
            _=async { let _ = cancel.wait_for(|v|*v).await; }=>return Ok(Phase::Canceled),
            result=serial.read(&mut buf)=>{
                let n=result?;
                anyhow::ensure!(n!=0,"serial EOF");

                timeout(Duration::from_secs(5),socket.send(Message::Binary(buf[..n].to_vec().into()))).await??;
            }
            input=socket.recv()=>match input.transpose()?{
                Some(Message::Binary(bytes))=>{
                    timeout(Duration::from_secs(2),async{serial.write_all(&bytes).await?;serial.flush().await}).await??;
                }
                Some(Message::Text(text)) if text.as_str()==r#"{"type":"close"}"#=>return Ok(Phase::Succeeded),
                Some(Message::Ping(_)|Message::Pong(_))=>{}
                _=>return Ok(Phase::Canceled),
            }
        }
    }
}
