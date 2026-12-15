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
use ostool_serial::{NativeBackend, PortLocator, SerialBackend, SerialIo};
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
    power_hooks: bool,
}

pub(crate) async fn open(
    State(state): State<AppState>,
    Query(query): Query<ConsoleRequest>,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, ApiError> {
    if !state.local {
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
    if query.power_hooks {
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
            let Ok(job) = state.jobs.submit(session, "serial") else {
                return;
            };
            lease.activate();
            let result = if job.running() {
                pump(&mut socket, &job, &mut *serial).await
            } else {
                Ok(Phase::Canceled)
            };
            lease.releasing();
            drop(serial);
            drop(reservation);
            lease.cleaned();
            let phase = result.as_ref().copied().unwrap_or(Phase::Failed);
            let error = result.err().map(|e| format!("{e:#}"));
            job.finish(phase, None, error.clone(), None);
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
    serial: &mut dyn SerialIo,
) -> anyhow::Result<Phase> {
    let mut cancel = job.subscribe_cancel();
    let mut buf = [0; 8192];
    loop {
        tokio::select! {
            _=async { let _ = cancel.wait_for(|v|*v).await; }=>return Ok(Phase::Canceled),
            result=serial.read(&mut buf)=>{
                let n=result?;
                anyhow::ensure!(n!=0,"serial EOF");
                job.output(&buf[..n]);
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
