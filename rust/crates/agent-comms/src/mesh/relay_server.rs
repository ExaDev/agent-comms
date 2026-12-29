//! Plain `ws://` RelayServer fronting local and LAN clients via `wire_mesh_kernel::domain::relay_hub::RelayHub`
//! with pre-buffer `MAX_RELAY_FRAME_BYTES` (16 MiB) enforcement, HTTP upgrade deadlines, admission timeout,
//! and upstream hub uplink forwarding (`src/core/relay-server.ts`, `#516`).

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

pub use agent_comms_core::relay_selection::MAX_RELAY_FRAME_BYTES;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use wire_mesh_kernel::domain::relay_hub::{HubConnection, RelayHub, RelayHubOptions};
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::ports::{Connection, CoreError, Identity};
use wire_mesh_kernel::wire::transport::GossipFrame;
use wire_mesh_kernel::wire::value::CborValue;
use wire_mesh_kernel::wire::{Frame, decode_exact, decode_frame, encode_frame};

use super::cbor_json::format_host_port;
use super::relay_uplink::{SharedRawConnection, UplinkFeed, create_uplink};

/// Wildcard IPv4 bind address: serves every interface, loopback and local network alike.
pub const ALL_INTERFACES_HOST: &str = "0.0.0.0";

/// Loopback IPv4 address always included first in `0.0.0.0` relay offers.
const LOOPBACK_HOST: &str = "127.0.0.1";

/// How long a client has to send complete HTTP upgrade headers and request (10 s).
pub const RELAY_REQUEST_TIMEOUT_MS: u64 = 10_000;

/// How long an upgraded WebSocket client has to gossip a verified advert for an admitted device (30 s).
pub const RELAY_ADMISSION_TIMEOUT_MS: u64 = 30_000;

const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const CLOSE_FLUSH_TIMEOUT_MS: u64 = 1_000;
const CONTROL_PAYLOAD_MAX_BYTES: usize = 125;

const OP_CONT: u8 = 0x0;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

const CLOSE_NORMAL: u16 = 1000;
const CLOSE_PROTOCOL_ERROR: u16 = 1002;
const CLOSE_MESSAGE_TOO_BIG: u16 = 1009;

/// Predicate deciding whether a device hex is admitted to use this relay.
pub type AdmittedDevicePredicate = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Error sink invoked for listener/connection/uplink errors (never drops silently).
pub type RelayErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Construction settings for [`RelayServer::start`].
#[derive(Clone)]
pub struct RelayServerOptions {
    pub host: String,
    pub identity: Arc<dyn Identity>,
    pub is_admitted: AdmittedDevicePredicate,
    pub on_error: RelayErrorCallback,
    pub request_timeout_ms: u64,
    pub admission_timeout_ms: u64,
}

impl RelayServerOptions {
    /// Creates options with default 10 s request timeout and 30 s admission timeout.
    #[must_use]
    pub fn new(
        host: impl Into<String>,
        identity: Arc<dyn Identity>,
        is_admitted: AdmittedDevicePredicate,
        on_error: RelayErrorCallback,
    ) -> Self {
        Self {
            host: host.into(),
            identity,
            is_admitted,
            on_error,
            request_timeout_ms: RELAY_REQUEST_TIMEOUT_MS,
            admission_timeout_ms: RELAY_ADMISSION_TIMEOUT_MS,
        }
    }
}

struct ActiveClientState {
    devices: HashSet<String>,
    hub_conn: Option<HubConnection>,
    abort_handle: AbortHandle,
    reader_abort: AbortHandle,
    writer_abort: AbortHandle,
    control_tx: mpsc::Sender<OutboundControl>,
}

/// Plain-`ws://` coordinator relay server wrapping `wire_mesh_kernel::domain::relay_hub::RelayHub`.
pub struct RelayServer {
    host: String,
    port: u16,
    hub: Arc<RelayHub>,
    is_admitted: AdmittedDevicePredicate,
    on_error: RelayErrorCallback,
    request_timeout_ms: u64,
    admission_timeout_ms: u64,
    next_client_id: AtomicU64,
    clients: Arc<StdMutex<HashMap<u64, ActiveClientState>>>,
    uplink_gate: Arc<AsyncMutex<()>>,
    /// How many uplinks this relay has had.
    uplinks: AtomicU64,
    stopped: AtomicBool,
    accept_task: StdMutex<Option<JoinHandle<()>>>,
}

impl RelayServer {
    /// Binds an ephemeral port on `options.host` and begins accepting plain-`ws://` clients.
    ///
    /// # Errors
    ///
    /// Returns an error if binding the TCP listener or reading its assigned port fails.
    pub async fn start(options: RelayServerOptions) -> Result<Arc<Self>, String> {
        let bind_addr = format_host_port(&options.host, 0);
        let listener = TcpListener::bind(&bind_addr)
            .await
            .map_err(|err| format!("RelayServer bind {bind_addr} failed: {err}"))?;
        let port = listener
            .local_addr()
            .map_err(|err| format!("RelayServer local_addr failed: {err}"))?
            .port();
        let hub = Arc::new(RelayHub::new(RelayHubOptions::new(
            options.identity,
            Arc::new(wire_mesh_kernel::adapters::MonotonicClock::new()),
        )));
        let server = Arc::new(Self {
            host: options.host,
            port,
            hub,
            is_admitted: options.is_admitted,
            on_error: options.on_error,
            request_timeout_ms: options.request_timeout_ms,
            admission_timeout_ms: options.admission_timeout_ms,
            next_client_id: AtomicU64::new(1),
            clients: Arc::new(StdMutex::new(HashMap::new())),
            uplink_gate: Arc::new(AsyncMutex::new(())),
            uplinks: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            accept_task: StdMutex::new(None),
        });

        let accept_server = Arc::clone(&server);
        let handle = tokio::spawn(async move {
            accept_server.run_accept_loop(listener).await;
        });
        *server.accept_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        Ok(server)
    }

    async fn run_accept_loop(self: Arc<Self>, listener: TcpListener) {
        loop {
            match listener.accept().await {
                Ok((stream, _peer)) => {
                    if self.stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let conn_server = Arc::clone(&self);
                    tokio::spawn(async move {
                        conn_server.handle_tcp_connection(stream).await;
                    });
                }
                Err(err) => {
                    if self.stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    (self.on_error)(&format!("RelayServer accept failed: {err}"));
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    /// Takes the upstream hub connection as this relay's uplink, stripping adverts belonging to
    /// clients directly registered here so upstream echoes never displace local registrations.
    pub fn attach_uplink(&self, upstream: SharedRawConnection) -> UplinkFeed {
        self.uplinks.fetch_add(1, Ordering::SeqCst);
        let clients = Arc::clone(&self.clients);
        let filter = Arc::new(move |frame: Frame| without_client_devices(&clients, frame));
        let uplink = create_uplink(upstream, Some(filter));
        let hub = Arc::clone(&self.hub);
        let gate = Arc::clone(&self.uplink_gate);
        let on_error = Arc::clone(&self.on_error);
        let feed = uplink.feed;
        let conn = uplink.connection;
        tokio::spawn(async move {
            let _guard = gate.lock().await;
            if let Err(err) = hub.handle_uplink(conn).await {
                (on_error)(&err.to_string());
            }
        });
        feed
    }

    /// The `ws://host:port/` URLs this relay offers: loopback first, followed by external IPv4s
    /// when listening on `0.0.0.0`, or the single configured listen host otherwise.
    ///
    /// Each uplink changes the URLs. The upstream hub forgets the pairings of a connection that ends
    /// and tells nobody, so a client that outlived the uplink still counts on routes that are gone.
    /// A client moves to a changed URL with a new session, which holds none of them.
    #[must_use]
    pub fn addresses(&self) -> Vec<String> {
        let hosts = if self.host == ALL_INTERFACES_HOST {
            let mut out = vec![LOOPBACK_HOST.to_owned()];
            out.extend(external_ipv4_addresses());
            out
        } else {
            vec![self.host.clone()]
        };
        let query = match self.uplinks.load(Ordering::SeqCst) {
            0 => String::new(),
            uplink => format!("?uplink={uplink}"),
        };
        hosts
            .into_iter()
            .map(|h| {
                if h.contains(':') && !h.starts_with('[') {
                    format!("ws://[{h}]:{}/{query}", self.port)
                } else {
                    format!("ws://{h}:{}/{query}", self.port)
                }
            })
            .collect()
    }

    /// Bound TCP port of this relay server.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Number of currently connected WebSocket clients (admitted or awaiting admission).
    #[must_use]
    pub fn connection_count(&self) -> usize {
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Number of connected clients with an exported, routable registration on the hub.
    #[must_use]
    pub fn routable_client_count(&self) -> usize {
        let guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .filter(|entry| {
                entry
                    .hub_conn
                    .as_ref()
                    .is_some_and(|hc| self.hub.export_connection(hc).is_some())
            })
            .count()
    }

    /// Stops accepting new connections, closes every connected client, and clears hub state.
    pub async fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        let accept = {
            self.accept_task
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        };
        if let Some(handle) = accept {
            handle.abort();
            let _ = handle.await;
        }
        self.hub.stop();
        let clients: Vec<(u64, ActiveClientState)> = {
            let mut guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().collect()
        };
        for (_, client) in clients {
            let _ = client.control_tx.try_send(OutboundControl {
                opcode: OP_CLOSE,
                payload: CLOSE_NORMAL.to_be_bytes().to_vec(),
                flushed: None,
            });
            client.abort_handle.abort();
            client.reader_abort.abort();
            client.writer_abort.abort();
        }
        tokio::task::yield_now().await;
    }

    async fn handle_tcp_connection(self: Arc<Self>, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let (mut reader, mut writer) = stream.into_split();
        let mut raw_buf = Vec::with_capacity(512);
        let header_res = tokio::time::timeout(
            Duration::from_millis(self.request_timeout_ms),
            read_http_header_block(&mut reader, &mut raw_buf),
        )
        .await;

        let header_end = match header_res {
            Ok(Ok(Some(end))) => end,
            Ok(Ok(None)) | Ok(Err(_)) => {
                let _ = writer.shutdown().await;
                return;
            }
            Err(_) => {
                if !raw_buf.is_empty() {
                    let _ = writer
                        .write_all(
                            b"HTTP/1.1 408 Request Timeout\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                    let _ = writer.flush().await;
                }
                let _ = writer.shutdown().await;
                return;
            }
        };

        let header_bytes = &raw_buf[..header_end];
        let leftover = raw_buf[header_end..].to_vec();
        let Ok(header_text) = core::str::from_utf8(header_bytes) else {
            let _ = write_upgrade_required(&mut writer).await;
            return;
        };
        let Some(ws_key) = parse_ws_upgrade_key(header_text) else {
            let _ = write_upgrade_required(&mut writer).await;
            return;
        };

        let accept = compute_ws_accept(&ws_key);
        let handshake_reply = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if writer.write_all(handshake_reply.as_bytes()).await.is_err()
            || writer.flush().await.is_err()
        {
            let _ = writer.shutdown().await;
            return;
        }
        if self.stopped.load(Ordering::SeqCst) {
            let _ = writer.shutdown().await;
            return;
        }

        let chained_reader = tokio::io::AsyncReadExt::chain(std::io::Cursor::new(leftover), reader);
        self.run_ws_client(chained_reader, writer).await;
    }

    async fn run_ws_client<R, W>(self: Arc<Self>, mut reader: R, mut writer: W)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let client_id = self.next_client_id.fetch_add(1, Ordering::Relaxed);
        let (frame_tx, mut frame_rx) = mpsc::channel::<Frame>(64);
        let (outbound_tx, mut outbound_rx) = mpsc::channel::<OutboundWsMessage>(64);
        let (control_tx, mut control_rx) = mpsc::channel::<OutboundControl>(16);
        let writer_closed = Arc::new(AtomicBool::new(false));
        let writer_closed_flag = Arc::clone(&writer_closed);

        let writer_handle = tokio::spawn(async move {
            loop {
                enum Item {
                    Control(OutboundControl),
                    Data(OutboundWsMessage),
                }
                let next = tokio::select! {
                    biased;
                    ctrl = control_rx.recv() => match ctrl {
                        Some(c) => Item::Control(c),
                        None => match outbound_rx.recv().await {
                            Some(d) => Item::Data(d),
                            None => break,
                        },
                    },
                    data = outbound_rx.recv() => match data {
                        Some(d) => Item::Data(d),
                        None => break,
                    },
                };
                match next {
                    Item::Control(ctrl) => {
                        let encoded = encode_ws_server_frame(ctrl.opcode, &ctrl.payload);
                        let is_close = ctrl.opcode == OP_CLOSE;
                        let _ = writer.write_all(&encoded).await;
                        let _ = writer.flush().await;
                        if let Some(tx) = ctrl.flushed {
                            let _ = tx.send(());
                        }
                        if is_close {
                            writer_closed_flag.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                    Item::Data(msg) => {
                        let encoded = encode_ws_server_frame(OP_BINARY, &msg.payload);
                        if writer.write_all(&encoded).await.is_err()
                            || writer.flush().await.is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let _ = writer.shutdown().await;
        });

        let reader_control_tx = control_tx.clone();
        let reader_on_error = Arc::clone(&self.on_error);
        let reader_handle = tokio::spawn(async move {
            let mut fragmented: Option<Vec<u8>> = None;
            loop {
                let hdr = match read_ws_client_header(&mut reader).await {
                    Ok(Some(h)) => h,
                    Ok(None) => break,
                    Err(HeaderReadError::Protocol(msg)) => {
                        (reader_on_error)(&msg);
                        send_close_and_wait(&reader_control_tx, CLOSE_PROTOCOL_ERROR).await;
                        break;
                    }
                    Err(HeaderReadError::Io) => break,
                };

                // Pre-buffer check on the declared frame length + running fragmented total
                // BEFORE reading mask bytes or allocating the payload buffer.
                match hdr.opcode {
                    OP_PING | OP_PONG | OP_CLOSE => {
                        if !hdr.fin || hdr.payload_len > CONTROL_PAYLOAD_MAX_BYTES as u64 {
                            (reader_on_error)("invalid control frame");
                            send_close_and_wait(&reader_control_tx, CLOSE_PROTOCOL_ERROR).await;
                            break;
                        }
                    }
                    OP_BINARY => {
                        if fragmented.is_some() {
                            (reader_on_error)("unexpected binary frame while fragmented");
                            send_close_and_wait(&reader_control_tx, CLOSE_PROTOCOL_ERROR).await;
                            break;
                        }
                        if hdr.payload_len > MAX_RELAY_FRAME_BYTES as u64 {
                            (reader_on_error)("Max payload size exceeded");
                            send_close_and_wait(&reader_control_tx, CLOSE_MESSAGE_TOO_BIG).await;
                            break;
                        }
                    }
                    OP_CONT => {
                        let Some(ref acc) = fragmented else {
                            (reader_on_error)("unexpected continuation frame");
                            send_close_and_wait(&reader_control_tx, CLOSE_PROTOCOL_ERROR).await;
                            break;
                        };
                        if (acc.len() as u64).saturating_add(hdr.payload_len)
                            > MAX_RELAY_FRAME_BYTES as u64
                        {
                            (reader_on_error)("Max payload size exceeded");
                            send_close_and_wait(&reader_control_tx, CLOSE_MESSAGE_TOO_BIG).await;
                            break;
                        }
                    }
                    _ => {
                        (reader_on_error)("unsupported WebSocket opcode");
                        send_close_and_wait(&reader_control_tx, CLOSE_PROTOCOL_ERROR).await;
                        break;
                    }
                }

                let Ok(len) = usize::try_from(hdr.payload_len) else {
                    (reader_on_error)("Max payload size exceeded");
                    send_close_and_wait(&reader_control_tx, CLOSE_MESSAGE_TOO_BIG).await;
                    break;
                };
                let mut mask = [0u8; 4];
                if reader.read_exact(&mut mask).await.is_err() {
                    break;
                }
                let mut payload = vec![0u8; len];
                if len > 0 && reader.read_exact(&mut payload).await.is_err() {
                    break;
                }
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i % 4];
                }

                match hdr.opcode {
                    OP_CLOSE => {
                        let code_bytes = if payload.len() >= 2 {
                            payload[..2].to_vec()
                        } else {
                            CLOSE_NORMAL.to_be_bytes().to_vec()
                        };
                        let (tx, rx) = oneshot::channel();
                        let _ = reader_control_tx
                            .send(OutboundControl {
                                opcode: OP_CLOSE,
                                payload: code_bytes,
                                flushed: Some(tx),
                            })
                            .await;
                        let _ =
                            tokio::time::timeout(Duration::from_millis(CLOSE_FLUSH_TIMEOUT_MS), rx)
                                .await;
                        break;
                    }
                    OP_PING => {
                        if reader_control_tx
                            .send(OutboundControl {
                                opcode: OP_PONG,
                                payload,
                                flushed: None,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    OP_PONG => {}
                    OP_BINARY => {
                        if hdr.fin {
                            if !dispatch_decoded_cbor_message(
                                &payload,
                                &frame_tx,
                                &reader_control_tx,
                                &reader_on_error,
                            )
                            .await
                            {
                                break;
                            }
                        } else {
                            fragmented = Some(payload);
                        }
                    }
                    OP_CONT => {
                        if let Some(acc) = fragmented.as_mut() {
                            acc.extend_from_slice(&payload);
                            if hdr.fin {
                                let full = fragmented.take().unwrap_or_default();
                                if !dispatch_decoded_cbor_message(
                                    &full,
                                    &frame_tx,
                                    &reader_control_tx,
                                    &reader_on_error,
                                )
                                .await
                                {
                                    break;
                                }
                            }
                        }
                    }
                    _ => break,
                }
            }
        });

        let client_conn: Arc<dyn Connection> = Arc::new(RelayClientWsConnection {
            outbound: outbound_tx,
            control: control_tx.clone(),
            closed: writer_closed,
        });

        let reader_abort = reader_handle.abort_handle();
        let writer_abort = writer_handle.abort_handle();
        let reader_abort_outer = reader_abort.clone();
        let writer_abort_outer = writer_abort.clone();
        let serve_server = Arc::clone(&self);
        let admission_ms = self.admission_timeout_ms;
        let (started_tx, started_rx) = oneshot::channel::<()>();

        let serve_task = tokio::spawn(async move {
            let _reader_guard = TaskAbortGuard(reader_abort.clone());
            let _writer_guard = TaskAbortGuard(writer_abort.clone());
            if started_rx.await.is_err() {
                return;
            }
            let mut registered_hub_conn: Option<HubConnection> = None;
            let mut verified = false;
            let admission_sleep = tokio::time::sleep(Duration::from_millis(admission_ms));
            tokio::pin!(admission_sleep);

            loop {
                let maybe_frame = tokio::select! {
                    _ = &mut admission_sleep, if !verified => {
                        reader_abort.abort();
                        break;
                    }
                    next = frame_rx.recv() => next,
                };
                let Some(frame) = maybe_frame else {
                    break;
                };
                let Some(admitted) =
                    filter_admitted_frame(frame, serve_server.is_admitted.as_ref())
                else {
                    continue;
                };
                if let Frame::Gossip(ref g) = admitted {
                    let mut guard = serve_server
                        .clients
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get_mut(&client_id) {
                        for advert in &g.peers {
                            entry.devices.insert(device_id_to_hex(&advert.device));
                        }
                    }
                }
                let hc = match registered_hub_conn.as_ref() {
                    Some(existing) => existing.clone(),
                    None => {
                        if !matches!(admitted, Frame::Gossip(_)) {
                            continue;
                        }
                        let hc = serve_server
                            .hub
                            .register_connection(Arc::clone(&client_conn));
                        {
                            let mut guard = serve_server
                                .clients
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            if let Some(entry) = guard.get_mut(&client_id) {
                                entry.hub_conn = Some(hc.clone());
                            }
                        }
                        registered_hub_conn = Some(hc.clone());
                        hc
                    }
                };
                if let Err(err) = serve_server.hub.on_frame(&hc, admitted).await {
                    (serve_server.on_error)(&err.to_string());
                }
                if !verified && serve_server.hub.export_connection(&hc).is_some() {
                    verified = true;
                }
            }

            {
                let mut guard = serve_server
                    .clients
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.remove(&client_id);
            }
            if let Some(hc) = registered_hub_conn {
                serve_server.hub.on_disconnect(&hc);
            }
            reader_abort.abort();
            let _ = reader_handle.await;
            drop(client_conn);
            let _ =
                tokio::time::timeout(Duration::from_millis(CLOSE_FLUSH_TIMEOUT_MS), writer_handle)
                    .await;
            writer_abort.abort();
        });

        let serve_abort = serve_task.abort_handle();
        {
            let mut guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            if self.stopped.load(Ordering::SeqCst) {
                serve_abort.abort();
                reader_abort_outer.abort();
                writer_abort_outer.abort();
                return;
            }
            guard.insert(
                client_id,
                ActiveClientState {
                    devices: HashSet::new(),
                    hub_conn: None,
                    abort_handle: serve_abort,
                    reader_abort: reader_abort_outer,
                    writer_abort: writer_abort_outer,
                    control_tx,
                },
            );
        }
        let _ = started_tx.send(());
        let _ = serve_task.await;
        // Guarantee removal even if serve_task was aborted on stop().
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&client_id);
    }
}

struct TaskAbortGuard(AbortHandle);

impl Drop for TaskAbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct OutboundWsMessage {
    payload: Vec<u8>,
}

struct OutboundControl {
    opcode: u8,
    payload: Vec<u8>,
    flushed: Option<oneshot::Sender<()>>,
}

struct RelayClientWsConnection {
    outbound: mpsc::Sender<OutboundWsMessage>,
    control: mpsc::Sender<OutboundControl>,
    closed: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl Connection for RelayClientWsConnection {
    async fn send(&self, frame: Frame) -> Result<(), CoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(CoreError::Transport("connection is closed".to_owned()));
        }
        let bytes = encode_frame(&frame);
        if bytes.len() > MAX_RELAY_FRAME_BYTES {
            return Err(CoreError::Transport(format!(
                "encoded frame is {} bytes, above {MAX_RELAY_FRAME_BYTES}-byte relay limit",
                bytes.len()
            )));
        }
        self.outbound
            .send(OutboundWsMessage { payload: bytes })
            .await
            .map_err(|_| CoreError::Transport("relay client connection closed".to_owned()))
    }

    fn receive(
        &mut self,
    ) -> Result<std::pin::Pin<Box<dyn futures_core::Stream<Item = Frame> + Send>>, CoreError> {
        Err(CoreError::Transport(
            "RelayServer drives client receive streams directly".to_owned(),
        ))
    }

    async fn close(&mut self) -> Result<(), CoreError> {
        self.closed.store(true, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        if self
            .control
            .send(OutboundControl {
                opcode: OP_CLOSE,
                payload: CLOSE_NORMAL.to_be_bytes().to_vec(),
                flushed: Some(tx),
            })
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_millis(CLOSE_FLUSH_TIMEOUT_MS), rx).await;
        }
        Ok(())
    }
}

async fn dispatch_decoded_cbor_message(
    payload: &[u8],
    frame_tx: &mpsc::Sender<Frame>,
    control_tx: &mpsc::Sender<OutboundControl>,
    on_error: &RelayErrorCallback,
) -> bool {
    match decode_frame(payload) {
        Ok(frame) => frame_tx.send(frame).await.is_ok(),
        Err(err) => {
            // If payload is valid strict CBOR whose schema is unknown, ignore cleanly; otherwise
            // report and close with 1002 Protocol Error matching ws-dial.ts.
            if decode_exact::<CborValue>(payload).is_ok() {
                true
            } else {
                (on_error)(&format!("frame body failed to decode: {err}"));
                send_close_and_wait(control_tx, CLOSE_PROTOCOL_ERROR).await;
                false
            }
        }
    }
}

async fn send_close_and_wait(control_tx: &mpsc::Sender<OutboundControl>, code: u16) {
    let (tx, rx) = oneshot::channel();
    if control_tx
        .send(OutboundControl {
            opcode: OP_CLOSE,
            payload: code.to_be_bytes().to_vec(),
            flushed: Some(tx),
        })
        .await
        .is_ok()
    {
        let _ = tokio::time::timeout(Duration::from_millis(CLOSE_FLUSH_TIMEOUT_MS), rx).await;
    }
}

fn filter_admitted_frame(frame: Frame, is_admitted: &dyn Fn(&str) -> bool) -> Option<Frame> {
    match frame {
        Frame::Gossip(gossip) => {
            let peers: Vec<_> = gossip
                .peers
                .into_iter()
                .filter(|advert| is_admitted(&device_id_to_hex(&advert.device)))
                .collect();
            if peers.is_empty() {
                None
            } else {
                Some(Frame::Gossip(GossipFrame { peers }))
            }
        }
        other => Some(other),
    }
}

fn without_client_devices(
    clients: &StdMutex<HashMap<u64, ActiveClientState>>,
    frame: Frame,
) -> Option<Frame> {
    let Frame::Gossip(gossip) = frame else {
        return Some(frame);
    };
    let guard = clients.lock().unwrap_or_else(|e| e.into_inner());
    let peers: Vec<_> = gossip
        .peers
        .into_iter()
        .filter(|advert| {
            let hex = device_id_to_hex(&advert.device);
            !guard.values().any(|client| client.devices.contains(&hex))
        })
        .collect();
    if peers.is_empty() {
        None
    } else {
        Some(Frame::Gossip(GossipFrame { peers }))
    }
}

struct WsFrameHeader {
    fin: bool,
    opcode: u8,
    payload_len: u64,
}

enum HeaderReadError {
    Io,
    Protocol(String),
}

async fn read_ws_client_header<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<WsFrameHeader>, HeaderReadError> {
    let mut hdr = [0u8; 2];
    match reader.read_exact(&mut hdr).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(_) => return Err(HeaderReadError::Io),
    }
    let fin = (hdr[0] & 0x80) != 0;
    if (hdr[0] & 0x70) != 0 {
        return Err(HeaderReadError::Protocol(
            "ws frame carried unsupported RSV bits".to_owned(),
        ));
    }
    let opcode = hdr[0] & 0x0f;
    if (hdr[1] & 0x80) == 0 {
        return Err(HeaderReadError::Protocol(
            "client sent unmasked ws frame".to_owned(),
        ));
    }
    let len_code = hdr[1] & 0x7f;
    let payload_len = if len_code < 126 {
        u64::from(len_code)
    } else if len_code == 126 {
        let mut ext = [0u8; 2];
        reader
            .read_exact(&mut ext)
            .await
            .map_err(|_| HeaderReadError::Io)?;
        u64::from(u16::from_be_bytes(ext))
    } else {
        let mut ext = [0u8; 8];
        reader
            .read_exact(&mut ext)
            .await
            .map_err(|_| HeaderReadError::Io)?;
        u64::from_be_bytes(ext)
    };
    Ok(Some(WsFrameHeader {
        fin,
        opcode,
        payload_len,
    }))
}

fn encode_ws_server_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    out.push(0x80 | (opcode & 0x0f));
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

async fn read_http_header_block<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<Option<usize>, ()> {
    let mut tmp = [0u8; 512];
    loop {
        if let Some(pos) = find_double_crlf(buf) {
            return Ok(Some(pos));
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return Err(());
        }
        let n = reader.read(&mut tmp).await.map_err(|_| ())?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

async fn write_upgrade_required<W: AsyncWrite + Unpin>(writer: &mut W) -> std::io::Result<()> {
    writer
        .write_all(
            b"HTTP/1.1 426 Upgrade Required\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nUpgrade: websocket\r\nContent-Length: 16\r\n\r\nUpgrade required",
        )
        .await?;
    writer.flush().await?;
    writer.shutdown().await
}

fn parse_ws_upgrade_key(headers: &str) -> Option<String> {
    let mut lines = headers.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?;
    let _target = parts.next()?;
    let version = parts.next()?;
    if method != "GET" || !version.eq_ignore_ascii_case("HTTP/1.1") {
        return None;
    }
    let mut has_upgrade_ws = false;
    let mut has_connection_upgrade = false;
    let mut ws_key: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        let val = value.trim();
        match lower.as_str() {
            "upgrade" if val.eq_ignore_ascii_case("websocket") => {
                has_upgrade_ws = true;
            }
            "connection"
                if val
                    .split(',')
                    .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade")) =>
            {
                has_connection_upgrade = true;
            }
            "sec-websocket-key" if !val.is_empty() => {
                ws_key = Some(val.to_owned());
            }
            _ => {}
        }
    }
    if has_upgrade_ws && has_connection_upgrade {
        ws_key
    } else {
        None
    }
}

pub(crate) fn compute_ws_accept(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.as_bytes());
    input.extend_from_slice(WS_GUID);
    let digest = sha1_digest(&input);
    encode_base64(&digest)
}

/// Minimal RFC 3174 SHA-1 used exclusively for RFC 6455 `Sec-WebSocket-Accept` handshake
/// computation (never for security/signatures).
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, _) = padded.as_chunks::<64>();
    for chunk in blocks {
        let mut w = [0u32; 80];
        for (i, word) in w[..16].iter_mut().enumerate() {
            let off = i * 4;
            *word =
                u32::from_be_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdcu32),
                _ => (b ^ c ^ d, 0xca62_c1d6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, &word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[usize::from(b0 >> 2)] as char);
        out.push(TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))] as char);
        out.push(if chunk.len() > 1 {
            TABLE[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[usize::from(b2 & 0x3f)] as char
        } else {
            '='
        });
    }
    out
}

/// Discovers non-loopback local IPv4 addresses on this host without `unsafe`.
#[must_use]
pub fn external_ipv4_addresses() -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();

    #[cfg(target_os = "linux")]
    if let Ok(content) = std::fs::read_to_string("/proc/net/fib_trie") {
        let mut last_ip: Option<Ipv4Addr> = None;
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("|-- ") {
                last_ip = rest.trim().parse::<Ipv4Addr>().ok();
            } else if trimmed == "/32 host LOCAL" {
                if let Some(ip) = last_ip.take()
                    && !ip.is_loopback()
                    && !ip.is_unspecified()
                {
                    let s = ip.to_string();
                    if seen.insert(s.clone()) {
                        result.push(s);
                    }
                }
            } else {
                last_ip = None;
            }
        }
        return result;
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    if let Ok(output) = std::process::Command::new("ifconfig").output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("inet ") {
                let candidate = rest.split_whitespace().next().unwrap_or("");
                if let Ok(ip) = candidate.parse::<Ipv4Addr>()
                    && !ip.is_loopback()
                    && !ip.is_unspecified()
                {
                    let s = ip.to_string();
                    if seen.insert(s.clone()) {
                        result.push(s);
                    }
                }
            }
        }
        if !result.is_empty() {
            return result;
        }
    }

    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
        && sock.connect("192.0.2.1:80").is_ok()
        && let Ok(std::net::SocketAddr::V4(v4)) = sock.local_addr()
    {
        let ip = *v4.ip();
        if !ip.is_loopback() && !ip.is_unspecified() {
            let s = ip.to_string();
            if seen.insert(s.clone()) {
                result.push(s);
            }
        }
    }

    let _ = seen;
    result
}
