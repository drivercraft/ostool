use crate::virtual_qemu::VirtualBoardManager;
use httpboot_protocol::SerialParameters;
use ostool_serial::{BackendFuture, NativeBackend, PortLocator, SerialBackend, SerialIo};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};

pub struct ServerSerialBackend {
    pub virtual_boards: VirtualBoardManager,
}
impl SerialBackend for ServerSerialBackend {
    fn ports(&self) -> BackendFuture<'_, Vec<PortLocator>> {
        Box::pin(async {
            let mut ports = ostool_core::discovery::native_locators().await?;
            ports.extend(
                self.virtual_boards
                    .snapshots()
                    .await
                    .into_iter()
                    .map(|d| virtual_locator(&d.id)),
            );
            Ok(ports)
        })
    }
    fn open(
        &self,
        port: PortLocator,
        parameters: SerialParameters,
    ) -> BackendFuture<'_, Box<dyn SerialIo>> {
        Box::pin(async move {
            if let Some(id) = port.name.strip_prefix("qemu:") {
                parameters.validate().map_err(io::Error::other)?;
                let io = self
                    .virtual_boards
                    .attach_serial(id)
                    .await
                    .map_err(io::Error::other)?;
                Ok(Box::new(VirtualSerial(io)) as Box<dyn SerialIo>)
            } else {
                NativeBackend.open(port, parameters).await
            }
        })
    }
}
pub use ostool_core::resource::{locator_for_key, relay_selector, virtual_locator};
struct VirtualSerial(DuplexStream);
impl SerialIo for VirtualSerial {
    fn configure(&mut self, parameters: SerialParameters) -> io::Result<()> {
        parameters.validate().map_err(io::Error::other)
    }
}
impl AsyncRead for VirtualSerial {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, out)
    }
}
impl AsyncWrite for VirtualSerial {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}
