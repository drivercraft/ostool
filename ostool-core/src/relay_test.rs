//! Unix pseudo-terminal relay for hardware and adapter tests.
use serialport::{SerialPort, TTYPort};
use std::future;
use tokio::sync::{mpsc, oneshot};
use tokio_modbus::{
    ExceptionCode, Request, Response, SlaveRequest,
    server::{Service, rtu::Server},
};

type RelayServerHandle = tokio::task::JoinHandle<std::io::Result<tokio_modbus::server::Terminated>>;
type RelayRequestRx = mpsc::UnboundedReceiver<(u8, u16, bool)>;
type RelayTestServer = (
    String,
    tokio_serial::SerialStream,
    RelayServerHandle,
    RelayRequestRx,
    oneshot::Sender<()>,
);

#[derive(Clone)]
struct RecordingRelayService {
    requests: mpsc::UnboundedSender<(u8, u16, bool)>,
    timeline: std::sync::Arc<std::sync::Mutex<Vec<tokio::time::Instant>>>,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail_at: Vec<usize>,
    skip_at: Option<usize>,
}

impl Service for RecordingRelayService {
    type Request = SlaveRequest<'static>;
    type Response = Option<Response>;
    type Exception = ExceptionCode;
    type Future = future::Ready<std::result::Result<Self::Response, Self::Exception>>;

    fn call(&self, req: Self::Request) -> Self::Future {
        match req.request {
            Request::WriteSingleCoil(address, coil) => {
                self.timeline
                    .lock()
                    .unwrap()
                    .push(tokio::time::Instant::now());
                self.requests.send((req.slave, address, coil)).unwrap();
                let index = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if self.fail_at.contains(&index) {
                    future::ready(Err(ExceptionCode::ServerDeviceFailure))
                } else if self.skip_at == Some(index) {
                    future::ready(Ok(None))
                } else if self.skip_at == Some(100 + index) {
                    future::ready(Ok(Some(Response::WriteSingleCoil(address, !coil))))
                } else {
                    future::ready(Ok(Some(Response::WriteSingleCoil(address, coil))))
                }
            }
            _ => future::ready(Err(ExceptionCode::IllegalFunction)),
        }
    }
}

pub fn spawn_relay_test_server() -> RelayTestServer {
    spawn_scripted_relay_test_server(Vec::new(), None)
}

/// Reject the specified one-based write attempts.
pub fn spawn_relay_test_server_rejecting(writes: &[usize]) -> RelayTestServer {
    spawn_scripted_relay_test_server(writes.iter().map(|n| n - 1).collect(), None)
}

pub(crate) fn spawn_scripted_relay_test_server(
    fail_at: Vec<usize>,
    skip_at: Option<usize>,
) -> RelayTestServer {
    spawn_timed_relay_test_server(fail_at, skip_at, Default::default())
}

pub(crate) fn spawn_timed_relay_test_server(
    fail_at: Vec<usize>,
    skip_at: Option<usize>,
    timeline: std::sync::Arc<std::sync::Mutex<Vec<tokio::time::Instant>>>,
) -> RelayTestServer {
    let (master, mut slave) = TTYPort::pair().unwrap();
    slave.set_exclusive(false).unwrap();
    let slave_path = slave.name().unwrap();

    let client = tokio_serial::SerialStream::try_from(slave).unwrap();
    // Keep a slave descriptor until the fixture is explicitly stopped, so
    // a successful client disconnect cannot race the server into PTY EIO.
    let slave_guard = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&slave_path)
        .unwrap();
    let server = tokio_serial::SerialStream::try_from(master).unwrap();
    let (request_tx, request_rx) = mpsc::unbounded_channel();
    let (stop_tx, stop_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        let _slave_guard = slave_guard;
        Server::new(server)
            .serve_until(
                RecordingRelayService {
                    requests: request_tx,
                    timeline,
                    calls: Default::default(),
                    fail_at,
                    skip_at,
                },
                async move {
                    let _ = stop_rx.await;
                },
            )
            .await
    });

    (slave_path, client, task, request_rx, stop_tx)
}
