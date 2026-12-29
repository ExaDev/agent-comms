//! Shared upstream hub uplink feed (`UplinkFeed`) and frame-isolating `TeeConnection`
//! matching `src/core/relay-uplink.ts`.

use core::pin::Pin;
use core::task::{Context, Poll};
use std::sync::{Arc, Mutex as StdMutex};

use futures_core::Stream;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use wire_mesh_kernel::ports::{Connection, CoreError};
use wire_mesh_kernel::wire::Frame;
use wire_mesh_kernel::wire::identity::DeviceId;

/// Shared handle to the raw upstream hub connection so both `HubSession` and
/// `RelayServer`'s uplink can send frames over the same socket.
pub type SharedRawConnection = Arc<AsyncMutex<Box<dyn Connection>>>;

/// Optional frame transform/filter applied before handing upstream frames to an uplink.
pub type UplinkFilter = Arc<dyn Fn(Frame) -> Option<Frame> + Send + Sync>;

/// Feed driven by `TeeConnection`'s inbound loop whenever a relay uplink is attached.
#[derive(Clone)]
pub struct UplinkFeed {
    sender: Arc<StdMutex<Option<mpsc::UnboundedSender<Frame>>>>,
    filter: Option<UplinkFilter>,
}

impl UplinkFeed {
    /// Hands one frame read from upstream to the relay hub's uplink loop, if still open.
    pub fn feed(&self, frame: Frame) {
        let filtered = match &self.filter {
            Some(filter) => match filter(frame) {
                Some(f) => f,
                None => return,
            },
            None => frame,
        };
        let tx = {
            self.sender
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .cloned()
        };
        if let Some(tx) = tx {
            let _ = tx.send(filtered);
        }
    }

    /// Ends the frame stream the relay hub reads, causing it to forget the uplink cleanly
    /// without closing the underlying upstream connection. Idempotent.
    pub fn end(&self) {
        let mut guard = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        let _ = guard.take();
    }
}

/// Uplink pair handed to `RelayServer::attach_uplink` / `RelayHub::handle_uplink`.
pub struct Uplink {
    pub connection: Box<dyn Connection>,
    pub feed: UplinkFeed,
}

/// Builds an uplink over a shared upstream hub connection: sends write to `upstream`, receives
/// come from what the owner feeds into `feed`.
#[must_use]
pub fn create_uplink(upstream: SharedRawConnection, filter: Option<UplinkFilter>) -> Uplink {
    let (tx, rx) = mpsc::unbounded_channel();
    let sender = Arc::new(StdMutex::new(Some(tx)));
    let feed = UplinkFeed { sender, filter };
    let connection = Box::new(UplinkConnection {
        upstream,
        inbound: Some(rx),
        feed: feed.clone(),
    });
    Uplink { connection, feed }
}

struct UplinkConnection {
    upstream: SharedRawConnection,
    inbound: Option<mpsc::UnboundedReceiver<Frame>>,
    feed: UplinkFeed,
}

#[async_trait::async_trait]
impl Connection for UplinkConnection {
    async fn send(&self, frame: Frame) -> Result<(), CoreError> {
        let guard = self.upstream.lock().await;
        guard.send(frame).await
    }

    fn receive(&mut self) -> Result<Pin<Box<dyn Stream<Item = Frame> + Send>>, CoreError> {
        match self.inbound.take() {
            Some(rx) => Ok(Box::pin(UplinkStream { rx })),
            None => Err(CoreError::Transport(
                "uplink receive stream was already taken".to_owned(),
            )),
        }
    }

    async fn close(&mut self) -> Result<(), CoreError> {
        self.feed.end();
        Ok(())
    }
}

struct UplinkStream {
    rx: mpsc::UnboundedReceiver<Frame>,
}

impl Stream for UplinkStream {
    type Item = Frame;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Frame>> {
        self.rx.poll_recv(cx)
    }
}

/// Controller held by `HubSession` to attach or detach a served relay's uplink onto the
/// live upstream hub connection.
pub struct HubWireHandle {
    raw: SharedRawConnection,
    uplink: StdMutex<Option<UplinkFeed>>,
}

impl HubWireHandle {
    /// Attaches a relay uplink, detaching any prior uplink first.
    pub fn attach_uplink(&self, make_feed: impl FnOnce(SharedRawConnection) -> UplinkFeed) {
        self.detach_uplink();
        let feed = make_feed(Arc::clone(&self.raw));
        let mut guard = self.uplink.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(feed);
    }

    /// Whether an uplink is currently attached to this hub connection.
    #[must_use]
    pub fn has_uplink(&self) -> bool {
        self.uplink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Ends and forgets the currently attached uplink, leaving the upstream session untouched.
    pub fn detach_uplink(&self) {
        let prev = {
            let mut guard = self.uplink.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(feed) = prev {
            feed.end();
        }
    }

    fn feed_uplink(&self, frame: &Frame) {
        let feed = {
            self.uplink
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };
        if let Some(feed) = feed {
            feed.feed(frame.clone());
        }
    }
}

/// Wraps a freshly dialled `Connection` to the upstream hub so every inbound frame is cloned to
/// an attached `UplinkFeed`, while relayed traffic addressed to another local device (fronted by
/// `RelayServer`) is suppressed from reaching `HubSession`'s own `Session`.
///
/// # Errors
///
/// Returns an error if `raw.receive()` has already been consumed.
pub fn wrap_hub_connection(
    mut raw: Box<dyn Connection>,
    own_device: DeviceId,
) -> Result<(Box<dyn Connection>, Arc<HubWireHandle>), String> {
    let inner_stream = raw.receive().map_err(|err| err.to_string())?;
    let peer_device_id = raw.peer_device_id();
    let shared: SharedRawConnection = Arc::new(AsyncMutex::new(raw));
    let handle = Arc::new(HubWireHandle {
        raw: Arc::clone(&shared),
        uplink: StdMutex::new(None),
    });
    let tee = Box::new(TeeConnection {
        raw: shared,
        inbound: StdMutex::new(Some(inner_stream)),
        handle: Arc::clone(&handle),
        own_device,
        peer_device_id,
    });
    Ok((tee, handle))
}

struct TeeConnection {
    raw: SharedRawConnection,
    inbound: StdMutex<Option<Pin<Box<dyn Stream<Item = Frame> + Send>>>>,
    handle: Arc<HubWireHandle>,
    own_device: DeviceId,
    peer_device_id: Option<DeviceId>,
}

#[async_trait::async_trait]
impl Connection for TeeConnection {
    async fn send(&self, frame: Frame) -> Result<(), CoreError> {
        let guard = self.raw.lock().await;
        guard.send(frame).await
    }

    fn receive(&mut self) -> Result<Pin<Box<dyn Stream<Item = Frame> + Send>>, CoreError> {
        let taken = self
            .inbound
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match taken {
            Some(inner) => Ok(Box::pin(TeeStream {
                inner,
                handle: Arc::clone(&self.handle),
                own_device: self.own_device,
            })),
            None => Err(CoreError::Transport(
                "hub tee connection receive stream already taken".to_owned(),
            )),
        }
    }

    async fn close(&mut self) -> Result<(), CoreError> {
        self.handle.detach_uplink();
        let mut guard = self.raw.lock().await;
        guard.close().await
    }

    fn peer_device_id(&self) -> Option<DeviceId> {
        self.peer_device_id
    }
}

struct TeeStream {
    inner: Pin<Box<dyn Stream<Item = Frame> + Send>>,
    handle: Arc<HubWireHandle>,
    own_device: DeviceId,
}

fn should_suppress_for_host_session(frame: &Frame, own_device: DeviceId) -> bool {
    match frame {
        Frame::RelayInbound(ri) => ri.target_device.is_some_and(|target| target != own_device),
        Frame::RelayData(rd) => rd.to_device.is_some_and(|target| target != own_device),
        _ => false,
    }
}

impl Stream for TeeStream {
    type Item = Frame;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Frame>> {
        loop {
            match self.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    self.handle.detach_uplink();
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(frame)) => {
                    self.handle.feed_uplink(&frame);
                    if should_suppress_for_host_session(&frame, self.own_device) {
                        continue;
                    }
                    return Poll::Ready(Some(frame));
                }
            }
        }
    }
}
