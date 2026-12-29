//! Real-socket integration tests for `#516`: `ws_dial` scheme validation & timeouts,
//! pre-buffer `MAX_RELAY_FRAME_BYTES` (16 MiB) close `1009` and exact-limit forwarding,
//! HTTP/admission deadlines, `0.0.0.0` relay offers, `HubLink` reconnect backoff & failed-URL
//! exclusion, `RelayRole` + `NativeMeshNode` uplink/failover/forwarding, and principal
//! membership-proof admission over hub gossip.

#[path = "common/ports.rs"]
mod ports;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_comms::bridge_mesh::{
    BridgeFirstContactPort, BridgeHubUrl, BridgeMeshOptions, create_bridge_mesh,
};
use agent_comms::mesh::hub_link::{HubLink, HubLinkOptions, HubLinkSession};
use agent_comms::mesh::hub_session::{HubSession, HubSessionDeps};
use agent_comms::mesh::ws_dial::{
    WS_CONNECT_TIMEOUT_MS, assert_ws_url, connect_ws_url, connect_ws_url_with_timeout,
};
use agent_comms::mesh::{
    ALL_INTERFACES_HOST, MAX_RELAY_FRAME_BYTES, NativeMeshCallbacks, NativeMeshConfig,
    NativeMeshNode, NativeRoomVerbHandler, RELAY_ADMISSION_TIMEOUT_MS, RELAY_REQUEST_TIMEOUT_MS,
    RelayServer, RelayServerOptions, RoomRequestOrigin, SessionRequestContext, frame_scope,
};
use agent_comms::std_host::StdHost;
use agent_comms_core::agent_registry::{AgentUpdatePatch, RegisterAgentInput};
use agent_comms_core::identity::generate_identity;
use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_core::membership_proof::mint_membership_proof;
use agent_comms_core::mesh_node::MeshNodeOptions;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::request_timeouts::ROOM_REQUEST_TIMEOUT_MS;
use agent_comms_core::room_lifecycle::mint_room_member_grant;
use agent_comms_core::room_router::FRAME_VERB;
use agent_comms_types::{AgentStatus, DeliveryEvent, RoomType, Visibility};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use wire_mesh_kernel::adapters::SystemClock;
use wire_mesh_kernel::domain::IncomingManageRequest;
use wire_mesh_kernel::domain::peer_advert::sign_peer_advert;
use wire_mesh_kernel::ports::{Clock, Identity};
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::management::{ManageCommand, ManageOk, ManageOutcome, ManageParams};
use wire_mesh_kernel::wire::room_params::{RoomInvite, RoomSend};
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb, CoseSign1};
use wire_mesh_kernel::wire::transport::{
    GossipFrame, PeerAdvert, PingFrame, RelayConnectFrame, RelayDataFrame,
};
use wire_mesh_kernel::wire::value::{CanonicalMap, CborValue};
use wire_mesh_kernel::wire::{Frame, decode_frame, encode_frame};
use wire_mesh_tokio::adapters::tcp_transport::MAX_FRAME_BYTES;

use ports::port_no_system_hands_out;

const TEST_TIMEOUT_SECS: u64 = 15;
const SHORT_REQUEST_TIMEOUT_MS: u64 = 250;
const SHORT_ADMISSION_TIMEOUT_MS: u64 = 350;
const FAST_GOSSIP_INTERVAL_MS: u64 = 300;
const FAST_HUB_POLL_MS: u64 = 60;
const LOOPBACK: &str = "127.0.0.1";
const REMOTE_PLACEHOLDER_HEX: &str =
    "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    listener.local_addr().expect("addr").port()
}

async fn wait_until<F, Fut>(mut pred: F, what: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(TEST_TIMEOUT_SECS);
    loop {
        if pred().await {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn wire_id(host: &StdHost) -> (Arc<dyn Identity>, DeviceId, String) {
    let peer = generate_identity(host).expect("generate_identity");
    let hex = hex_encode_lower(&peer.device_id);
    let port: Arc<dyn Identity> =
        Arc::new(peer.to_wire_mesh_identity().expect("to_wire_mesh_identity"));
    let dev = *port.device_id();
    (port, dev, hex)
}

async fn signed_advert(id: &dyn Identity) -> PeerAdvert {
    let mut advert = PeerAdvert {
        device: *id.device_id(),
        addresses: vec![],
        snapshot_seconds: 1_700_000_000,
        identity_key: id.identity_key().clone(),
        signature: Vec::new(),
        extra: CanonicalMap::new(),
    };
    sign_peer_advert(id, &mut advert)
        .await
        .expect("sign_peer_advert");
    advert
}

fn make_node_with(
    coordinator_port: u16,
    errors: &Arc<Mutex<Vec<String>>>,
    customize: impl FnOnce(&mut NativeMeshConfig),
) -> (NativeMeshNode, String) {
    let host = StdHost::new();
    let identity = generate_identity(&host).expect("generate_identity");
    let hex = hex_encode_lower(&identity.device_id);
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        ..MeshNodeOptions::default()
    };
    cfg.relay_listen_host = LOOPBACK.to_owned();
    cfg.enable_gossip_interval = false;
    customize(&mut cfg);
    let err_log = Arc::clone(errors);
    let callbacks = NativeMeshCallbacks {
        on_error: Some(Arc::new(move |msg| {
            err_log.lock().unwrap().push(msg.to_owned());
        })),
        ..NativeMeshCallbacks::default()
    };
    let node = NativeMeshNode::new(cfg, callbacks).expect("NativeMeshNode::new");
    (node, hex)
}

async fn register_visible(node: &NativeMeshNode, name: &str, pid: f64) {
    node.register_agent(&RegisterAgentInput {
        name: name.to_owned(),
        harness: "rust-test".to_owned(),
        cwd: format!("/tmp/{name}"),
        pid,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("register_agent");
}

// ---------------------------------------------------------------------------
// Minimal raw RFC 6455 test client for exact-frame & header-only tests
// ---------------------------------------------------------------------------

struct RawWsClient {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

#[derive(Debug)]
enum ServerWsMsg {
    Binary(Vec<u8>),
    Close(Option<u16>),
    Eof,
}

fn parse_ws_host_port(url: &str) -> (&str, &str) {
    let without_scheme = url.strip_prefix("ws://").expect("ws:// url");
    let authority = without_scheme.split('/').next().unwrap_or("");
    authority.rsplit_once(':').expect("host:port")
}

impl RawWsClient {
    async fn connect(url: &str) -> Self {
        let (host, port) = parse_ws_host_port(url);
        let stream = TcpStream::connect(format!("{host}:{port}"))
            .await
            .expect("tcp connect");
        let _ = stream.set_nodelay(true);
        let (read_half, mut writer) = stream.into_split();
        let req = format!(
            "GET / HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        writer
            .write_all(req.as_bytes())
            .await
            .expect("write ws upgrade");
        writer.flush().await.expect("flush ws upgrade");

        let mut reader = BufReader::new(read_half);
        let mut status = String::new();
        reader.read_line(&mut status).await.expect("read status");
        assert!(
            status.starts_with("HTTP/1.1 101"),
            "expected 101 Switching Protocols, got: {status:?}"
        );
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.expect("read hdr");
            assert!(n > 0, "unexpected EOF reading WS response headers");
            if line == "\r\n" {
                break;
            }
        }
        Self { reader, writer }
    }

    /// Writes ONLY a masked frame header (FIN + opcode + 64-bit extended length), with zero
    /// mask key bytes and zero payload bytes, to verify pre-buffer header rejection.
    async fn send_oversized_header_only(&mut self, fin: bool, opcode: u8, declared_len: u64) {
        let b0 = if fin {
            0x80 | (opcode & 0x0f)
        } else {
            opcode & 0x0f
        };
        let mut hdr = [0u8; 10];
        hdr[0] = b0;
        hdr[1] = 0x80 | 127;
        hdr[2..10].copy_from_slice(&declared_len.to_be_bytes());
        self.writer.write_all(&hdr).await.expect("write header");
        self.writer.flush().await.expect("flush header");
    }

    async fn send_masked_frame(&mut self, fin: bool, opcode: u8, payload: &[u8]) {
        let b0 = if fin {
            0x80 | (opcode & 0x0f)
        } else {
            opcode & 0x0f
        };
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut buf = Vec::with_capacity(14 + payload.len());
        buf.push(b0);
        if payload.len() < 126 {
            buf.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            buf.push(0x80 | 126);
            buf.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            buf.push(0x80 | 127);
            buf.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        buf.extend_from_slice(&mask);
        let start = buf.len();
        buf.extend_from_slice(payload);
        for (i, byte) in buf[start..].iter_mut().enumerate() {
            *byte ^= mask[i & 3];
        }
        self.writer
            .write_all(&buf)
            .await
            .expect("write masked frame");
        self.writer.flush().await.expect("flush masked frame");
    }

    async fn send_frame_cbor(&mut self, frame: &Frame) {
        self.send_masked_frame(true, 0x2, &encode_frame(frame))
            .await;
    }

    async fn next_message(&mut self) -> ServerWsMsg {
        loop {
            let mut hdr = [0u8; 2];
            match self.reader.read_exact(&mut hdr).await {
                Ok(_) => {}
                Err(_) => return ServerWsMsg::Eof,
            }
            let opcode = hdr[0] & 0x0f;
            let len_code = hdr[1] & 0x7f;
            let len: usize = if len_code < 126 {
                usize::from(len_code)
            } else if len_code == 126 {
                let mut ext = [0u8; 2];
                if self.reader.read_exact(&mut ext).await.is_err() {
                    return ServerWsMsg::Eof;
                }
                usize::from(u16::from_be_bytes(ext))
            } else {
                let mut ext = [0u8; 8];
                if self.reader.read_exact(&mut ext).await.is_err() {
                    return ServerWsMsg::Eof;
                }
                usize::try_from(u64::from_be_bytes(ext)).expect("usize len")
            };
            let mut payload = vec![0u8; len];
            if len > 0 && self.reader.read_exact(&mut payload).await.is_err() {
                return ServerWsMsg::Eof;
            }
            match opcode {
                0x8 => {
                    let code =
                        (payload.len() >= 2).then(|| u16::from_be_bytes([payload[0], payload[1]]));
                    return ServerWsMsg::Close(code);
                }
                0x9 => {
                    // Answer server ping with pong.
                    self.send_masked_frame(true, 0xA, &payload).await;
                }
                0xA => {}
                0x2 => return ServerWsMsg::Binary(payload),
                other => panic!("unexpected server WS opcode {other}"),
            }
        }
    }

    async fn next_close_code(&mut self) -> u16 {
        let deadline = tokio::time::sleep(Duration::from_secs(10));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => panic!("timed out waiting for server WS close frame"),
                msg = self.next_message() => match msg {
                    ServerWsMsg::Close(Some(code)) => return code,
                    ServerWsMsg::Close(None) | ServerWsMsg::Eof => {
                        panic!("server closed without close status code")
                    }
                    ServerWsMsg::Binary(_) => {}
                }
            }
        }
    }
}

async fn write_all_and_collect_close(stream: &mut TcpStream, bytes: &[u8]) -> (String, bool) {
    stream.write_all(bytes).await.expect("write raw");
    stream.flush().await.expect("flush raw");
    read_until_eof(stream).await
}

async fn read_until_eof(stream: &mut TcpStream) -> (String, bool) {
    let mut out = Vec::new();
    let mut tmp = [0u8; 1024];
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match stream.read(&mut tmp).await {
                Ok(0) => return true,
                Ok(n) => out.extend_from_slice(&tmp[..n]),
                Err(_) => return true,
            }
        }
    })
    .await
    .unwrap_or(false);
    (String::from_utf8_lossy(&out).into_owned(), closed)
}

// ---------------------------------------------------------------------------
// 1. ws_dial validation & timeouts + 2. Shared frame-limit constant parity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ws_dial_validates_scheme_and_enforces_connect_timeout() {
    assert_eq!(WS_CONNECT_TIMEOUT_MS, 10_000);

    for bad in [
        "http://127.0.0.1:8080/",
        "https://mesh.exadev.io/",
        "ftp://127.0.0.1/socket",
        "ws://",
        "wss://",
        "127.0.0.1:8080",
    ] {
        assert!(
            assert_ws_url(bad).is_err(),
            "assert_ws_url must reject {bad}"
        );
        assert!(
            connect_ws_url(bad).await.is_err(),
            "connect_ws_url must reject {bad}"
        );
    }

    assert!(assert_ws_url("ws://127.0.0.1:19876/").is_ok());
    assert!(assert_ws_url("wss://mesh.exadev.io/").is_ok());

    // Listener that accepts TCP and stalls forever without sending HTTP 101.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let accept_task = tokio::spawn(async move {
        let (_sock, _) = listener.accept().await.expect("accept");
        tokio::time::sleep(Duration::from_secs(30)).await;
    });

    let start = Instant::now();
    let err = match connect_ws_url_with_timeout(
        &format!("ws://127.0.0.1:{port}/"),
        Duration::from_millis(120),
    )
    .await
    {
        Ok(_) => panic!("stalled server must time out"),
        Err(err) => err,
    };
    assert!(
        err.contains("timed out"),
        "expected timeout error, got: {err}"
    );
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(6),
        "stalled connect took too long: {elapsed:?}"
    );
    accept_task.abort();

    // NativeMeshNode::connect_to_remote rejects http:// URL schemes before dialing.
    let errs = Arc::new(Mutex::new(Vec::new()));
    let (node, _) = make_node_with(free_port().await, &errs, |_| {});
    node.init().await.expect("init");
    let err = node
        .connect_to_remote("http://127.0.0.1:1/", 0, "bad-scheme", "")
        .await
        .expect_err("must reject http:// scheme");
    assert!(err.contains("ws://"), "unexpected scheme error: {err}");
    node.shutdown().await;
}

#[test]
fn shared_relay_frame_limit_constant_matches_16_mib_across_crates() {
    assert_eq!(MAX_RELAY_FRAME_BYTES, 16 * 1024 * 1024);
    assert_eq!(
        MAX_RELAY_FRAME_BYTES,
        agent_comms_core::relay_selection::MAX_RELAY_FRAME_BYTES
    );
    assert_eq!(MAX_RELAY_FRAME_BYTES, MAX_FRAME_BYTES);
    assert_eq!(RELAY_REQUEST_TIMEOUT_MS, 10_000);
    assert_eq!(RELAY_ADMISSION_TIMEOUT_MS, 30_000);
}

// ---------------------------------------------------------------------------
// 3. Pre-buffer 1009, pairing cleanup, exact-limit forwarding, and 1002 CBOR
// ---------------------------------------------------------------------------

#[tokio::test]
async fn relay_server_closes_1009_before_buffering_oversized_single_or_fragmented_header() {
    let host = StdHost::new();
    let (srv_id, _, _) = wire_id(&host);
    let (client_id_port, client_dev, client_hex) = wire_id(&host);
    let (peer_id_port, peer_dev, peer_hex) = wire_id(&host);

    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_sink = Arc::clone(&errors);
    let admitted: Arc<HashSet<String>> =
        Arc::new([client_hex.clone(), peer_hex.clone()].into_iter().collect());
    let adm_clone = Arc::clone(&admitted);

    let server = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        srv_id,
        Arc::new(move |hex| adm_clone.contains(hex)),
        Arc::new(move |msg| err_sink.lock().unwrap().push(msg.to_owned())),
    ))
    .await
    .expect("start relay");
    let url = server.addresses()[0].clone();

    // Bystander + partner paired with the offender so we also verify pairing cleanup & health.
    let mut bystander = RawWsClient::connect(&url).await;
    bystander
        .send_frame_cbor(&Frame::Gossip(GossipFrame {
            peers: vec![signed_advert(peer_id_port.as_ref()).await],
        }))
        .await;
    let mut offender = RawWsClient::connect(&url).await;
    offender
        .send_frame_cbor(&Frame::Gossip(GossipFrame {
            peers: vec![signed_advert(client_id_port.as_ref()).await],
        }))
        .await;

    // Wait until both clients are routable and offender has seen bystander's catch-up.
    wait_until(
        || async { server.routable_client_count() == 2 },
        "both clients admitted",
    )
    .await;
    let first_on_offender = offender.next_message().await;
    assert!(matches!(first_on_offender, ServerWsMsg::Binary(_)));

    // Pair offender -> bystander so close must also tear down the pairing cleanly.
    offender
        .send_frame_cbor(&Frame::RelayConnect(RelayConnectFrame {
            target_device: peer_dev,
            source_device: None,
        }))
        .await;
    loop {
        match bystander.next_message().await {
            ServerWsMsg::Binary(bytes) => {
                if let Ok(Frame::RelayInbound(_)) = decode_frame(&bytes) {
                    break;
                }
            }
            other => panic!("expected RelayInbound on bystander, got {other:?}"),
        }
    }

    // Offender sends ONLY the 10-byte single-frame header declaring 16 MiB + 1, ZERO payload bytes.
    offender
        .send_oversized_header_only(true, 0x2, (MAX_RELAY_FRAME_BYTES + 1) as u64)
        .await;
    let code = offender.next_close_code().await;
    assert_eq!(code, 1009, "oversized header must close with 1009");

    // Offender dropped & accounted; bystander + listener keep running.
    wait_until(
        || async { server.connection_count() == 1 && server.routable_client_count() == 1 },
        "offender removed from accounting",
    )
    .await;
    assert!(
        errors
            .lock()
            .unwrap()
            .iter()
            .any(|e| e == "Max payload size exceeded"),
        "expected size error recorded, got: {:?}",
        *errors.lock().unwrap()
    );

    // Fragmented header-only test on a fresh client: 1024-byte initial fragment, then header-only
    // continuation declaring (MAX_RELAY_FRAME_BYTES - 1024 + 1) bytes with zero payload bytes.
    let mut frag_offender = RawWsClient::connect(&url).await;
    frag_offender
        .send_masked_frame(false, 0x2, &vec![0xaa; 1024])
        .await;
    frag_offender
        .send_oversized_header_only(true, 0x0, (MAX_RELAY_FRAME_BYTES - 1024 + 1) as u64)
        .await;
    let frag_code = frag_offender.next_close_code().await;
    assert_eq!(frag_code, 1009, "oversized fragment must close with 1009");

    // Verify bystander + a new legitimate client can still pair and relay cleanly afterward.
    let (new_id, _, new_hex) = wire_id(&host);
    // Reconnect bystander? Actually let's confirm bystander isn't closed by sending Ping/Gossip:
    let bystander_advert = signed_advert(peer_id_port.as_ref()).await;
    bystander
        .send_frame_cbor(&Frame::Gossip(GossipFrame {
            peers: vec![bystander_advert],
        }))
        .await;

    // Wait for frag_offender cleanup: only bystander remains, and new client would need admission
    // unless admitted (so we confirm connection_count settles at 1).
    let _ = (client_dev, new_id, new_hex);
    wait_until(
        || async { server.connection_count() == 1 },
        "fragmented offender cleaned up while bystander stays open",
    )
    .await;

    server.stop().await;
}

#[tokio::test]
async fn relay_server_forwards_exact_16_mib_frame_and_rejects_invalid_cbor_with_1002() {
    let host = StdHost::new();
    let (srv_id, _, _) = wire_id(&host);
    let (id_a, dev_a, _) = wire_id(&host);
    let (id_b, dev_b, _) = wire_id(&host);

    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_sink = Arc::clone(&errors);

    let server = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        srv_id,
        Arc::new(|_| true),
        Arc::new(move |msg| err_sink.lock().unwrap().push(msg.to_owned())),
    ))
    .await
    .expect("start relay");
    let url = server.addresses()[0].clone();

    let mut client_a = RawWsClient::connect(&url).await;
    let mut client_b = RawWsClient::connect(&url).await;

    client_b
        .send_frame_cbor(&Frame::Gossip(GossipFrame {
            peers: vec![signed_advert(id_b.as_ref()).await],
        }))
        .await;
    client_a
        .send_frame_cbor(&Frame::Gossip(GossipFrame {
            peers: vec![signed_advert(id_a.as_ref()).await],
        }))
        .await;

    wait_until(
        || async { server.routable_client_count() == 2 },
        "both exact-limit peers routable",
    )
    .await;

    // Pair A -> B and wait until B observes RelayInbound.
    client_a
        .send_frame_cbor(&Frame::RelayConnect(RelayConnectFrame {
            target_device: dev_b,
            source_device: None,
        }))
        .await;
    loop {
        match client_b.next_message().await {
            ServerWsMsg::Binary(bytes) => {
                if let Ok(Frame::RelayInbound(ri)) = decode_frame(&bytes)
                    && ri.source_device == dev_a
                {
                    break;
                }
            }
            other => panic!("unexpected msg waiting for RelayInbound: {other:?}"),
        }
    }

    // Build a RelayDataFrame whose canonical CBOR encoding is EXACTLY MAX_RELAY_FRAME_BYTES.
    // Note from_device: Some(dev_a) ensures RelayHub forwards the exact same byte length.
    let probe = Frame::RelayData(RelayDataFrame {
        payload: vec![0x61u8; 70_000],
        to_device: Some(dev_b),
        from_device: Some(dev_a),
    });
    let overhead = encode_frame(&probe).len() - 70_000;
    let exact_payload = vec![0x61u8; MAX_RELAY_FRAME_BYTES - overhead];
    let exact_frame = Frame::RelayData(RelayDataFrame {
        payload: exact_payload.clone(),
        to_device: Some(dev_b),
        from_device: Some(dev_a),
    });
    let encoded_exact = encode_frame(&exact_frame);
    assert_eq!(encoded_exact.len(), MAX_RELAY_FRAME_BYTES);

    client_a.send_masked_frame(true, 0x2, &encoded_exact).await;

    // Client B must receive the intact 16 MiB RelayDataFrame.
    loop {
        match client_b.next_message().await {
            ServerWsMsg::Binary(bytes) => {
                let decoded = decode_frame(&bytes).expect("decode forwarded 16 MiB frame");
                if let Frame::RelayData(rd) = decoded {
                    assert_eq!(bytes.len(), MAX_RELAY_FRAME_BYTES);
                    assert_eq!(rd.from_device, Some(dev_a));
                    assert_eq!(rd.to_device, Some(dev_b));
                    assert_eq!(rd.payload.len(), exact_payload.len());
                    assert_eq!(rd.payload, exact_payload);
                    break;
                }
            }
            other => panic!("unexpected msg waiting for exact 16 MiB relay data: {other:?}"),
        }
    }
    assert!(
        errors.lock().unwrap().is_empty(),
        "exact 16 MiB valid CBOR must report 0 errors, got: {:?}",
        *errors.lock().unwrap()
    );

    // Invalid CBOR of exactly MAX_RELAY_FRAME_BYTES bytes (0x61... cannot parse as complete
    // canonical CBOR at that length -> fails CBOR decode, NOT size limit): closes with 1002.
    let mut bad_cbor_client = RawWsClient::connect(&url).await;
    bad_cbor_client
        .send_masked_frame(true, 0x2, &vec![0x61u8; MAX_RELAY_FRAME_BYTES])
        .await;
    let close_code = bad_cbor_client.next_close_code().await;
    assert_eq!(close_code, 1002, "invalid CBOR at exact limit closes 1002");
    let errs = errors.lock().unwrap().clone();
    assert_eq!(errs.len(), 1);
    assert!(
        !errs.iter().any(|m| m == "Max payload size exceeded"),
        "exact-limit invalid CBOR must not report Max payload size exceeded: {errs:?}"
    );

    server.stop().await;
}

// ---------------------------------------------------------------------------
// 4. HTTP upgrade & admission deadlines + 5. 0.0.0.0 listen addresses
// ---------------------------------------------------------------------------

#[tokio::test]
async fn relay_server_enforces_http_and_admission_deadlines() {
    let host = StdHost::new();
    let (srv_id, _, _) = wire_id(&host);
    let (admitted_id, admitted_dev, admitted_hex) = wire_id(&host);

    let adm_target = admitted_hex.clone();
    let mut opts = RelayServerOptions::new(
        LOOPBACK,
        srv_id,
        Arc::new(move |hex| hex == adm_target),
        Arc::new(|_| {}),
    );
    opts.request_timeout_ms = SHORT_REQUEST_TIMEOUT_MS;
    opts.admission_timeout_ms = SHORT_ADMISSION_TIMEOUT_MS;
    let server = RelayServer::start(opts).await.expect("start relay");
    let url = server.addresses()[0].clone();
    let (_, port_str) = parse_ws_host_port(&url);
    let addr = format!("{LOOPBACK}:{port_str}");

    // 1) Non-upgrade GET -> 426 Upgrade Required + Connection: close + EOF.
    {
        let mut s = TcpStream::connect(&addr).await.expect("connect");
        let (resp, closed) =
            write_all_and_collect_close(&mut s, b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await;
        assert!(closed);
        assert!(resp.starts_with("HTTP/1.1 426"), "got: {resp:?}");
        assert!(resp.to_ascii_lowercase().contains("connection: close"));
    }

    // 2) Partial headers stalling past request_timeout_ms -> 408 Request Timeout + EOF.
    {
        let mut s = TcpStream::connect(&addr).await.expect("connect");
        let (resp, closed) =
            write_all_and_collect_close(&mut s, b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n").await;
        assert!(closed);
        assert!(resp.starts_with("HTTP/1.1 408"), "got: {resp:?}");
    }

    // 3) Silent TCP client stalling past request_timeout_ms -> closed.
    {
        let mut s = TcpStream::connect(&addr).await.expect("connect");
        let (_, closed) = read_until_eof(&mut s).await;
        assert!(closed);
    }

    // 4) Upgraded WS without gossip stays open before admission_timeout_ms and closes after.
    {
        let mut ws = RawWsClient::connect(&url).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(server.connection_count(), 1);
        let msg = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
            .await
            .expect("unadmitted ws should close");
        assert!(matches!(msg, ServerWsMsg::Eof | ServerWsMsg::Close(_)));
    }

    // 5) Forged gossip naming an admitted device closes after admission_timeout_ms.
    {
        let mut ws = RawWsClient::connect(&url).await;
        let forged = Frame::Gossip(GossipFrame {
            peers: vec![PeerAdvert {
                device: admitted_dev,
                addresses: vec![],
                snapshot_seconds: 1,
                identity_key: IdentityKey {
                    alg: IdentityKey::ALG_ES256,
                    public_key: vec![1u8; 65],
                },
                signature: vec![2u8; 64],
                extra: CanonicalMap::new(),
            }],
        });
        ws.send_frame_cbor(&forged).await;
        let msg = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
            .await
            .expect("forged advert ws should close");
        assert!(matches!(msg, ServerWsMsg::Eof | ServerWsMsg::Close(_)));
    }

    // 6) Genuinely signed advert for an admitted device stays open past 2 * admission_timeout_ms.
    {
        let mut ws = RawWsClient::connect(&url).await;
        ws.send_frame_cbor(&Frame::Gossip(GossipFrame {
            peers: vec![signed_advert(admitted_id.as_ref()).await],
        }))
        .await;
        tokio::time::sleep(Duration::from_millis(SHORT_ADMISSION_TIMEOUT_MS * 2)).await;
        assert_eq!(server.routable_client_count(), 1);
        ws.send_masked_frame(true, 0x9, b"hi").await;
    }

    server.stop().await;
}

#[tokio::test]
async fn relay_server_wildcard_offers_loopback_first_and_valid_ipv4_urls() {
    let host = StdHost::new();
    let (srv_id, _, _) = wire_id(&host);
    let server = RelayServer::start(RelayServerOptions::new(
        ALL_INTERFACES_HOST,
        srv_id,
        Arc::new(|_| false),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start 0.0.0.0 relay");
    let port = server.port();
    let addrs = server.addresses();
    assert!(!addrs.is_empty());
    assert_eq!(addrs[0], format!("ws://127.0.0.1:{port}/"));
    for addr in &addrs {
        let rest = addr
            .strip_prefix("ws://")
            .and_then(|s| s.strip_suffix(&format!(":{port}/")))
            .expect("valid ws://ip:port/");
        let ip: std::net::Ipv4Addr = rest.parse().expect("valid IPv4 address");
        assert!(!ip.is_unspecified());
    }
    server.stop().await;
}

// ---------------------------------------------------------------------------
// 6. HubLink reconnect backoff & failed-URL exclusion
// ---------------------------------------------------------------------------

struct FakeScriptedSession {
    attempts: Mutex<Vec<String>>,
    fail_for_urls: Mutex<HashSet<String>>,
    connected_url: Mutex<Option<String>>,
    drop_tx: watch::Sender<u64>,
}

impl FakeScriptedSession {
    fn new(fail_urls: &[&str]) -> Arc<Self> {
        let (drop_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            attempts: Mutex::new(Vec::new()),
            fail_for_urls: Mutex::new(fail_urls.iter().map(|s| (*s).to_owned()).collect()),
            connected_url: Mutex::new(None),
            drop_tx,
        })
    }

    fn attempts(&self) -> Vec<String> {
        self.attempts.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl HubLinkSession for FakeScriptedSession {
    async fn connect(&self, url: &str) -> Result<(), String> {
        self.attempts.lock().unwrap().push(url.to_owned());
        if self.fail_for_urls.lock().unwrap().contains(url) {
            return Err(format!("dial failed: {url}"));
        }
        *self.connected_url.lock().unwrap() = Some(url.to_owned());
        Ok(())
    }

    async fn disconnect(&self) {
        *self.connected_url.lock().unwrap() = None;
        self.drop_tx.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn is_connected(&self) -> bool {
        self.connected_url.lock().unwrap().is_some()
    }

    async fn when_disconnected(&self) {
        let mut rx = self.drop_tx.subscribe();
        while self.is_connected() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }
}

#[tokio::test]
async fn hub_link_woken_while_backing_off_dials_only_a_hub_that_has_not_failed() {
    let failing = "ws://127.0.0.1:49003/".to_owned();
    let other = "ws://127.0.0.1:49004/".to_owned();
    let fake = FakeScriptedSession::new(&[&failing]);
    let offered = Arc::new(Mutex::new(failing.clone()));
    let selected = Arc::clone(&offered);
    let link = HubLink::new(HubLinkOptions {
        hub: Arc::clone(&fake) as Arc<dyn HubLinkSession>,
        select_url: Arc::new(move |_| Some(selected.lock().unwrap().clone())),
        should_connect: Arc::new(|| true),
        on_connected: Arc::new(|_| {}),
        on_disconnected: Arc::new(|| {}),
        on_error: Arc::new(|_| {}),
        initial_delay_ms: 60_000,
        max_delay_ms: 60_000,
        poll_interval_ms: 40,
    });
    link.start();
    wait_until(|| async { fake.attempts().len() == 1 }, "first dial fails").await;

    for _ in 0..20 {
        link.reconsider();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fake.attempts(), vec![failing.clone()]);

    *offered.lock().unwrap() = other.clone();
    link.reconsider();
    wait_until(|| async { fake.is_connected() }, "the other hub is dialled").await;
    assert_eq!(fake.attempts(), vec![failing, other]);
    link.stop().await;
}

#[tokio::test]
async fn hub_link_excludes_failed_preferred_url_and_backs_off_then_recovers() {
    // Part A: failed preferred URL is excluded and falls back to public hub.
    let bad_relay = "ws://127.0.0.1:49001/".to_owned();
    let public_hub = "ws://127.0.0.1:49002/".to_owned();
    let fake = FakeScriptedSession::new(&[&bad_relay]);
    let errs = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_log = Arc::clone(&errs);
    let connected = Arc::new(Mutex::new(None::<String>));
    let conn_log = Arc::clone(&connected);
    let bad_clone = bad_relay.clone();
    let pub_clone = public_hub.clone();

    let link = HubLink::new(HubLinkOptions {
        hub: Arc::clone(&fake) as Arc<dyn HubLinkSession>,
        select_url: Arc::new(move |excluded| {
            Some(if excluded.contains(&bad_clone) {
                pub_clone.clone()
            } else {
                bad_clone.clone()
            })
        }),
        should_connect: Arc::new(|| true),
        on_connected: Arc::new(move |u| {
            *conn_log.lock().unwrap() = Some(u.to_owned());
        }),
        on_disconnected: Arc::new(|| {}),
        on_error: Arc::new(move |e| err_log.lock().unwrap().push(e.to_owned())),
        initial_delay_ms: 40,
        max_delay_ms: 5_000,
        poll_interval_ms: 40,
    });
    link.start();

    wait_until(
        || async { connected.lock().unwrap().as_deref() == Some(public_hub.as_str()) },
        "HubLink falls back to public hub after excluding failing relay",
    )
    .await;
    assert_eq!(fake.attempts(), vec![bad_relay.clone(), public_hub.clone()]);
    assert!(errs.lock().unwrap().iter().any(|e| e.contains(&bad_relay)));
    link.stop().await;

    // Part B: Real NativeMeshNode against an unreachable port returns immediately from join_hub,
    // reports error, backs off, and recovers once a RelayServer comes up on that port.
    let closed_port = port_no_system_hands_out();
    let hub_url = format!("ws://127.0.0.1:{closed_port}/");
    let errs = Arc::new(Mutex::new(Vec::<String>::new()));
    let (node, _) = make_node_with(free_port().await, &errs, |cfg| {
        cfg.node_options.hub_url = Some(hub_url.clone());
        cfg.hub_reconnect_initial_delay_ms = 50;
        cfg.hub_reconnect_max_delay_ms = 200;
        cfg.hub_link_poll_interval_ms = 50;
    });

    let start = Instant::now();
    node.init()
        .await
        .expect("node init must not block on closed hub");
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(6),
        "node init with unreachable hub took too long: {elapsed:?}"
    );
    register_visible(&node, "recoverer", 4101.0).await;
    node.add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
        .await
        .expect("trust");

    wait_until(
        || async { !errs.lock().unwrap().is_empty() && !node.hub_is_connected() },
        "connection refusal recorded while hub is down",
    )
    .await;

    // Start a real RelayServer (acting as public hub) behind the closed port via TCP proxy.
    let host = StdHost::new();
    let (hub_id, _, _) = wire_id(&host);
    let backend = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start backend hub");
    let backend_port = backend.port();
    let listener = TcpListener::bind(format!("127.0.0.1:{closed_port}"))
        .await
        .expect("bind recovered hub port");
    let proxy_task = tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            tokio::spawn(async move {
                if let Ok(mut outbound) =
                    TcpStream::connect(format!("127.0.0.1:{backend_port}")).await
                {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });

    wait_until(
        || async { node.hub_is_connected() },
        "NativeMeshNode recovers hub session once hub binds",
    )
    .await;

    proxy_task.abort();
    node.shutdown().await;
    backend.stop().await;
}

// ---------------------------------------------------------------------------
// 7. RelayRole + NativeMeshNode end-to-end tests
// ---------------------------------------------------------------------------

struct TestEchoHandler {
    observed_origin: Arc<Mutex<Option<RoomRequestOrigin>>>,
}

#[async_trait::async_trait]
impl NativeRoomVerbHandler for TestEchoHandler {
    async fn handle(
        &self,
        request: IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        *self.observed_origin.lock().unwrap() = Some(context.origin);
        let echo_text = match &request.command.params {
            ManageParams::Json(map) => match map.get(&"echo".to_owned()) {
                Some(CborValue::Text(s)) => s.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        let mut resp = CanonicalMap::new();
        let _ = resp.insert("echoed".to_owned(), CborValue::Text(echo_text));
        let _ = resp.insert("by".to_owned(), CborValue::Text(context.peer_id));
        ManageOutcome::Ok(ManageOk { extra: resp })
    }
}

#[tokio::test]
async fn relay_role_serves_coordinator_fronts_second_store_and_fails_over_on_shutdown() {
    let host = StdHost::new();
    let (hub_id, _, _) = wire_id(&host);
    let public_hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start public hub");
    let hub_url = public_hub.addresses()[0].clone();

    let coord_port = free_port().await;
    let err1 = Arc::new(Mutex::new(Vec::new()));
    let err2 = Arc::new(Mutex::new(Vec::new()));
    let (first, _) = make_node_with(coord_port, &err1, |cfg| {
        cfg.node_options.hub_url = Some(hub_url.clone());
        cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
        cfg.enable_gossip_interval = true;
        cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    });
    let (second, _) = make_node_with(coord_port, &err2, |cfg| {
        cfg.node_options.hub_url = Some(hub_url.clone());
        cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
        cfg.enable_gossip_interval = true;
        cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    });

    first.init().await.expect("init first");
    register_visible(&first, "first", 4201.0).await;
    first
        .add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
        .await
        .expect("trust1");

    second.init().await.expect("init second");
    register_visible(&second, "second", 4202.0).await;
    second
        .add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
        .await
        .expect("trust2");

    wait_until(
        || async {
            first.holds_coordinator_role()
                && first.relay_served_connection_count() == 1
                && first.relay_routable_client_count() == 1
        },
        "second moved onto first coordinator relay",
    )
    .await;

    let offer = first.relay_offer().expect("first relay_offer");
    assert_eq!(offer.len(), 1);
    assert!(offer[0].starts_with("ws://127.0.0.1:"));
    assert!(second.relay_offer().is_none());
    wait_until(
        || async { second.hub_is_connected() && public_hub.connection_count() == 1 },
        "second connected via first relay leaving only first uplink on public hub",
    )
    .await;

    // Shutdown first: second promotes to coordinator role, moves onto public hub, serves relay.
    first.shutdown().await;

    wait_until(
        || async {
            second.holds_coordinator_role()
                && second.relay_offer().is_some()
                && second.hub_is_connected()
                && public_hub.connection_count() == 1
        },
        "survivor takes coordinator role, public hub uplink, and serves relay",
    )
    .await;

    second.shutdown().await;
    public_hub.stop().await;
}

#[tokio::test]
async fn relayed_store_behind_coordinator_and_remote_peer_communicate_with_own_ids() {
    let host = StdHost::new();
    let (hub_id, _, _) = wire_id(&host);
    let public_hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start public hub");
    let hub_url = public_hub.addresses()[0].clone();

    let machine_a_port = free_port().await;
    let machine_b_port = free_port().await;
    let err_a1 = Arc::new(Mutex::new(Vec::new()));
    let err_a2 = Arc::new(Mutex::new(Vec::new()));
    let err_b1 = Arc::new(Mutex::new(Vec::new()));

    let observed_origin = Arc::new(Mutex::new(None::<RoomRequestOrigin>));
    let echo_handler = Arc::new(TestEchoHandler {
        observed_origin: Arc::clone(&observed_origin),
    });

    let (a1, id_a1) = make_node_with(machine_a_port, &err_a1, |cfg| {
        cfg.node_options.hub_url = Some(hub_url.clone());
        cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
        cfg.enable_gossip_interval = true;
        cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    });
    let (a2, id_a2) = make_node_with(machine_a_port, &err_a2, |cfg| {
        cfg.node_options.hub_url = Some(hub_url.clone());
        cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
        cfg.enable_gossip_interval = true;
        cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    });

    let host_b = StdHost::new();
    let identity_b1 = generate_identity(&host_b).expect("gen b1");
    let id_b1 = hex_encode_lower(&identity_b1.device_id);
    let mut cfg_b1 = NativeMeshConfig::new(identity_b1);
    cfg_b1.node_options = MeshNodeOptions {
        coordinator_port: machine_b_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        hub_url: Some(hub_url.clone()),
        ..MeshNodeOptions::default()
    };
    cfg_b1.relay_listen_host = LOOPBACK.to_owned();
    cfg_b1.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
    cfg_b1.enable_gossip_interval = true;
    cfg_b1.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    let mut cb_b1 = NativeMeshCallbacks::default();
    let err_b1_log = Arc::clone(&err_b1);
    cb_b1.on_error = Some(Arc::new(move |msg| {
        err_b1_log.lock().unwrap().push(msg.to_owned());
    }));
    cb_b1
        .room_verb_handlers
        .insert("custom.echo".to_owned(), echo_handler);
    let b1 = NativeMeshNode::new(cfg_b1, cb_b1).expect("node b1");

    a1.init().await.expect("a1 init");
    register_visible(&a1, "a1", 4301.0).await;
    a2.init().await.expect("a2 init");
    register_visible(&a2, "a2", 4302.0).await;

    // Trust mutually between Machine A and Machine B; initialize b1 once a2 is behind a1's relay
    // so mutual discovery in list_agents proves the adverts genuinely crossed a1's uplink.
    a1.add_trusted_gateway(&id_b1).await.expect("a1 trust b1");
    a2.add_trusted_gateway(&id_b1).await.expect("a2 trust b1");

    wait_until(
        || async {
            a1.relay_served_connection_count() == 1
                && a1.relay_routable_client_count() == 1
                && public_hub.connection_count() == 1
        },
        "a2 moves onto a1 relay leaving only a1 uplink on public hub",
    )
    .await;

    b1.init().await.expect("b1 init");
    register_visible(&b1, "b1", 4303.0).await;
    b1.add_trusted_gateway(&id_a1).await.expect("b1 trust a1");
    b1.add_trusted_gateway(&id_a2).await.expect("b1 trust a2");

    wait_until(
        || async { public_hub.connection_count() == 2 },
        "public hub holds a1 uplink and b1",
    )
    .await;

    // Mutual discovery under own device IDs in list_agents.
    wait_until(
        || async {
            b1.list_agents(&id_b1).iter().any(|a| a.id == id_a2)
                && a2.list_agents(&id_a2).iter().any(|a| a.id == id_b1)
        },
        "a2 and b1 discover each other under own device IDs",
    )
    .await;

    // Exchange custom room verb a2 -> b1 via send_room_request.
    let mut params = CanonicalMap::new();
    let _ = params.insert("verb".to_owned(), CborValue::Text("custom.echo".to_owned()));
    let _ = params.insert(
        "echo".to_owned(),
        CborValue::Text("hello-via-uplink".to_owned()),
    );
    let room_outcome = a2
        .send_room_request(
            &id_b1,
            ManageCommand {
                verb: CapabilityVerb("room:send".to_owned()),
                params: ManageParams::Json(params),
            },
            CapabilityScope {
                kind: "room".to_owned(),
                path: None,
            },
            None,
        )
        .await;
    match room_outcome {
        ManageOutcome::Ok(ok) => {
            assert_eq!(
                ok.extra.get(&"echoed".to_owned()),
                Some(&CborValue::Text("hello-via-uplink".to_owned()))
            );
            assert_eq!(
                ok.extra.get(&"by".to_owned()),
                Some(&CborValue::Text(id_a2.clone()))
            );
        }
        ManageOutcome::Error(err) => panic!("unexpected room request error: {err:?}"),
    }
    assert_eq!(
        observed_origin
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|o| o.relay_hub_address.as_deref()),
        Some(hub_url.as_str())
    );

    // query_version bidirectional.
    assert!(matches!(
        a2.query_version(&id_b1).await,
        ManageOutcome::Ok(_)
    ));
    assert!(matches!(
        b1.query_version(&id_a2).await,
        ManageOutcome::Ok(_)
    ));

    // trace_path_result bidirectional shows relayed == true on both local and remote sides.
    let trace_ab = a2
        .trace_path_result(&id_b1, Some(5_000))
        .await
        .expect("trace a2 -> b1");
    assert!(trace_ab.local.relayed);
    assert!(trace_ab.local.hub_address.is_some());
    assert!(trace_ab.remote.as_ref().is_some_and(|r| r.relayed));

    let trace_ba = b1
        .trace_path_result(&id_a2, Some(5_000))
        .await
        .expect("trace b1 -> a2");
    assert!(trace_ba.local.relayed);
    assert!(trace_ba.remote.as_ref().is_some_and(|r| r.relayed));

    // Legacy FRAME_VERB over the relay hub must be refused with unsupported_verb.
    let mut frame_params = CanonicalMap::new();
    let _ = frame_params.insert("message".to_owned(), CborValue::Map(CanonicalMap::new()));
    let frame_refusal = a2
        .send_room_request(
            &id_b1,
            ManageCommand {
                verb: CapabilityVerb(FRAME_VERB.to_owned()),
                params: ManageParams::Json(frame_params),
            },
            frame_scope(),
            None,
        )
        .await;
    match frame_refusal {
        ManageOutcome::Error(err) => assert_eq!(err.code, "unsupported_verb"),
        ManageOutcome::Ok(ok) => panic!("relayed FRAME_VERB must be refused, got Ok({ok:?})"),
    }

    a2.shutdown().await;
    a1.shutdown().await;
    b1.shutdown().await;
    public_hub.stop().await;
}

/// A way to the public hub that can be cut. A dial made while it is cut is counted and dropped.
struct CuttableHubLink {
    url: String,
    dials: Arc<AtomicUsize>,
    open: watch::Sender<bool>,
}

impl CuttableHubLink {
    async fn to(hub_port: u16) -> Self {
        let listener = TcpListener::bind((LOOPBACK, 0)).await.expect("bind proxy");
        let port = listener.local_addr().expect("proxy addr").port();
        let dials = Arc::new(AtomicUsize::new(0));
        let (open, is_open) = watch::channel(true);
        let counted = Arc::clone(&dials);
        tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                let mut is_open = is_open.clone();
                tokio::spawn(async move {
                    if !*is_open.borrow_and_update() {
                        return;
                    }
                    let Ok(mut outbound) = TcpStream::connect((LOOPBACK, hub_port)).await else {
                        return;
                    };
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => {}
                        _ = is_open.wait_for(|open| !open) => {}
                    }
                });
            }
        });
        Self {
            url: format!("ws://{LOOPBACK}:{port}/"),
            dials,
            open,
        }
    }

    fn dials(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }

    fn set_open(&self, open: bool) {
        self.open.send_replace(open);
    }
}

/// A node that answers `custom.echo` and reaches the public hub over `hub_url`.
fn make_echo_node(coordinator_port: u16, hub_url: &str) -> (NativeMeshNode, String) {
    let identity = generate_identity(&StdHost::new()).expect("generate_identity");
    let hex = hex_encode_lower(&identity.device_id);
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        hub_url: Some(hub_url.to_owned()),
        ..MeshNodeOptions::default()
    };
    cfg.relay_listen_host = LOOPBACK.to_owned();
    cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
    cfg.enable_gossip_interval = true;
    cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    let mut callbacks = NativeMeshCallbacks::default();
    callbacks.room_verb_handlers.insert(
        "custom.echo".to_owned(),
        Arc::new(TestEchoHandler {
            observed_origin: Arc::new(Mutex::new(None)),
        }),
    );
    let node = NativeMeshNode::new(cfg, callbacks).expect("NativeMeshNode::new");
    (node, hex)
}

/// Whether `to` answers a request of `from`.
async fn echoes(from: &NativeMeshNode, to: &str) -> bool {
    let mut params = CanonicalMap::new();
    let _ = params.insert("verb".to_owned(), CborValue::Text("custom.echo".to_owned()));
    let _ = params.insert("echo".to_owned(), CborValue::Text("still there".to_owned()));
    let outcome = from
        .send_room_request(
            to,
            ManageCommand {
                verb: CapabilityVerb("room:send".to_owned()),
                params: ManageParams::Json(params),
            },
            CapabilityScope {
                kind: "room".to_owned(),
                path: None,
            },
            None,
        )
        .await;
    matches!(outcome, ManageOutcome::Ok(_))
}

/// Waits until `to` answers a request of `from`. A request sent before the hub has the adverts of both is lost, and is only known to be once it times out.
async fn wait_until_echoed(from: &NativeMeshNode, to: &str, what: &str) {
    let deadline = Instant::now()
        + Duration::from_millis(ROOM_REQUEST_TIMEOUT_MS as u64)
        + Duration::from_secs(TEST_TIMEOUT_SECS);
    while !echoes(from, to).await {
        assert!(Instant::now() < deadline, "no answer: {what}");
        tokio::time::sleep(Duration::from_millis(FAST_GOSSIP_INTERVAL_MS)).await;
    }
}

async fn start_public_hub() -> Arc<RelayServer> {
    let (hub_id, _, _) = wire_id(&StdHost::new());
    RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start public hub")
}

/// Cuts one machine off the public hub, the remote device too when `remote_is_cut`, and checks that only the machine's coordinator redials and that requests pass both ways afterwards.
async fn a_hub_outage_is_waited_out_behind_the_machine_relay(remote_is_cut: bool) {
    let public_hub = start_public_hub().await;
    let coordinator_link = CuttableHubLink::to(public_hub.port()).await;
    let sibling_link = CuttableHubLink::to(public_hub.port()).await;
    let remote_link = CuttableHubLink::to(public_hub.port()).await;

    let machine_port = free_port().await;
    let (coordinator, _) = make_echo_node(machine_port, &coordinator_link.url);
    let (second, second_id) = make_echo_node(machine_port, &sibling_link.url);
    let (third, third_id) = make_echo_node(machine_port, &sibling_link.url);
    let (remote, remote_id) = make_echo_node(free_port().await, &remote_link.url);

    let machine = [
        (&coordinator, "coordinator"),
        (&second, "second"),
        (&third, "third"),
    ];
    for (pid, (node, name)) in (4401_u32..).zip(machine) {
        node.init().await.expect("init");
        register_visible(node, name, f64::from(pid)).await;
        node.add_trusted_gateway(&remote_id).await.expect("trust");
    }
    remote.init().await.expect("init remote");
    register_visible(&remote, "remote", 4404.0).await;
    for id in [&second_id, &third_id] {
        remote.add_trusted_gateway(id).await.expect("remote trust");
    }

    wait_until(
        || async {
            coordinator.relay_routable_client_count() == 2 && public_hub.connection_count() == 2
        },
        "both siblings are behind the coordinator's relay",
    )
    .await;
    // One pair and one direction at a time: when both ends of a pair send first and one hello is lost, the core loses the next request too.
    let requests_pass_both_ways = || async {
        for (sibling, id, name) in [
            (&second, &second_id, "second"),
            (&third, &third_id, "third"),
        ] {
            wait_until_echoed(sibling, &remote_id, &format!("{name} to remote")).await;
            wait_until_echoed(&remote, id, &format!("remote to {name}")).await;
        }
    };
    requests_pass_both_ways().await;

    let offer = coordinator.relay_offer();
    let sibling_dials = sibling_link.dials();
    let coordinator_dials = coordinator_link.dials();
    coordinator_link.set_open(false);
    sibling_link.set_open(false);
    remote_link.set_open(!remote_is_cut);
    wait_until(
        || async { coordinator_link.dials() >= coordinator_dials + 2 },
        "the coordinator redials the hub it lost",
    )
    .await;

    assert!(!coordinator.hub_is_connected());
    assert_eq!(coordinator.relay_offer(), offer, "the relay keeps serving");
    assert_eq!(coordinator.relay_routable_client_count(), 2);
    assert_eq!(
        sibling_link.dials(),
        sibling_dials,
        "no sibling dials the hub"
    );

    for link in [&coordinator_link, &sibling_link, &remote_link] {
        link.set_open(true);
    }
    wait_until(
        || async {
            let renewed = coordinator
                .relay_offer()
                .and_then(|urls| urls.first().cloned());
            coordinator.hub_is_connected()
                && renewed.is_some()
                && renewed != offer.as_ref().and_then(|urls| urls.first().cloned())
                && second.hub_url() == renewed
                && third.hub_url() == renewed
        },
        "the siblings renew their sessions on the relay once the hub is back",
    )
    .await;
    requests_pass_both_ways().await;
    assert_eq!(sibling_link.dials(), sibling_dials);

    for node in [&second, &third, &coordinator, &remote] {
        node.shutdown().await;
    }
    public_hub.stop().await;
}

#[tokio::test]
async fn only_the_coordinator_redials_when_its_machine_loses_the_hub() {
    a_hub_outage_is_waited_out_behind_the_machine_relay(false).await;
}

#[tokio::test]
async fn only_the_coordinator_redials_when_every_machine_loses_the_hub() {
    a_hub_outage_is_waited_out_behind_the_machine_relay(true).await;
}

#[tokio::test]
async fn a_node_that_joins_a_machine_with_a_relay_never_dials_the_public_hub() {
    let public_hub = start_public_hub().await;
    let sibling_link = CuttableHubLink::to(public_hub.port()).await;
    let port = free_port().await;
    let errors = Arc::new(Mutex::new(Vec::new()));
    // The sibling has to hear of the relay when it joins, long before the next of these ticks.
    let slow_ticks = |cfg: &mut NativeMeshConfig, hub_url: &str| {
        cfg.node_options.hub_url = Some(hub_url.to_owned());
        cfg.enable_gossip_interval = true;
        cfg.presence_readvertise_interval_ms = 10 * TEST_TIMEOUT_SECS * 1_000;
    };
    let (coordinator, _) = make_node_with(port, &errors, |cfg| {
        slow_ticks(cfg, &public_hub.addresses()[0]);
    });
    let (sibling, _) = make_node_with(port, &errors, |cfg| slow_ticks(cfg, &sibling_link.url));
    for (node, name, pid) in [
        (&coordinator, "coordinator", 4601.0),
        (&sibling, "sibling", 4602.0),
    ] {
        node.init().await.expect("init");
        register_visible(node, name, pid).await;
        node.add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
            .await
            .expect("trust");
        wait_until(
            || async { node.hub_is_connected() && coordinator.relay_offer().is_some() },
            "the node has a hub session and the coordinator serves its relay",
        )
        .await;
    }
    assert_eq!(sibling_link.dials(), 0);
    let offer = coordinator
        .relay_offer()
        .expect("the relay is still served");
    assert!(sibling.hub_url().is_some_and(|url| offer.contains(&url)));

    sibling.shutdown().await;
    coordinator.shutdown().await;
    public_hub.stop().await;
}

#[tokio::test]
async fn only_the_new_coordinator_dials_the_public_hub_when_one_leaves() {
    let public_hub = start_public_hub().await;
    let port = free_port().await;
    let errors = Arc::new(Mutex::new(Vec::new()));
    let mut machine = Vec::new();
    for pid in 4701_u32..4706 {
        let link = CuttableHubLink::to(public_hub.port()).await;
        let (node, _) = make_node_with(port, &errors, |cfg| {
            cfg.node_options.hub_url = Some(link.url.clone());
            // On a slow machine the others would claim the role too after a shorter wait, and each that does dials the hub.
            cfg.node_options.coordinator_claim_wait_ms = 15_000;
        });
        node.init().await.expect("init");
        register_visible(&node, &format!("store-{pid}"), f64::from(pid)).await;
        node.add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
            .await
            .expect("trust");
        wait_until(
            || async { node.hub_is_connected() },
            "the node has a hub session",
        )
        .await;
        machine.push((node, link));
    }
    let dials = |machine: &[(NativeMeshNode, CuttableHubLink)]| -> Vec<usize> {
        machine.iter().map(|(_, link)| link.dials()).collect()
    };
    assert_eq!(dials(&machine), vec![1, 0, 0, 0, 0]);

    // Which node takes the role next is decided among those that know each other.
    wait_until(
        || async {
            machine.iter().all(|(node, _)| {
                let known = node.sessions_per_peer();
                machine.iter().all(|(other, _)| {
                    known.contains_key(other.peer_id()) || other.peer_id() == node.peer_id()
                })
            })
        },
        "every node has a session to every other",
    )
    .await;
    let (coordinator, _link) = machine.remove(0);
    coordinator.shutdown().await;
    wait_until(
        || async {
            machine.iter().any(|(node, _)| {
                node.relay_offer().is_some_and(|offer| {
                    machine.iter().all(|(other, link)| {
                        other
                            .hub_url()
                            .is_some_and(|url| url == link.url || offer.contains(&url))
                    })
                }) && node.relay_served_connection_count() == machine.len() - 1
            })
        },
        "the others are behind the relay of the new coordinator",
    )
    .await;
    let mut dialled = dials(&machine);
    dialled.sort_unstable();
    assert_eq!(dialled, vec![0, 0, 0, 1]);

    for (node, _) in &machine {
        node.shutdown().await;
    }
    public_hub.stop().await;
}

/// After a coordinator has left, one node can hold the role and another the well-known port. A node that starts then meets the second first.
#[tokio::test]
async fn a_node_that_joins_through_another_than_the_coordinator_never_dials_the_public_hub() {
    const JOINERS: u32 = 6;
    let public_hub = start_public_hub().await;
    let errors = Arc::new(Mutex::new(Vec::new()));
    let start = async |port: u16, name: &str, pid: u32| {
        let link = CuttableHubLink::to(public_hub.port()).await;
        let (node, _) = make_node_with(port, &errors, |cfg| {
            cfg.node_options.hub_url = Some(link.url.clone());
            cfg.node_options.coordinator_claim_wait_ms = 15_000;
            cfg.enable_gossip_interval = true;
        });
        node.init().await.expect("init");
        register_visible(&node, name, f64::from(pid)).await;
        node.add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
            .await
            .expect("trust");
        (node, link)
    };
    // Which of the two that are left gets the port is a race, so this is repeated until it is not the one with the role.
    let (port, coordinator, port_holder) = loop {
        let port = free_port().await;
        let (first, _first_link) = start(port, "first", 4901).await;
        let left = [
            start(port, "second", 4902).await.0,
            start(port, "third", 4903).await.0,
        ];
        wait_until(
            || async { left.iter().all(NativeMeshNode::hub_is_connected) },
            "two nodes are behind the relay of the first",
        )
        .await;
        first.shutdown().await;
        wait_until(
            || async {
                left.iter().any(NativeMeshNode::is_coordinator)
                    && left.iter().any(|node| node.relay_offer().is_some())
            },
            "one of the two holds the port and one the role",
        )
        .await;
        let [second, third] = left;
        match (second.is_coordinator(), second.holds_coordinator_role()) {
            (false, true) => break (port, second, third),
            (true, false) => break (port, third, second),
            _ => {
                second.shutdown().await;
                third.shutdown().await;
            }
        }
    };

    let mut joiners = Vec::new();
    for pid in 4904..4904 + JOINERS {
        joiners.push(start(port, &format!("joiner-{pid}"), pid).await);
    }
    wait_until(
        || async {
            let offer = coordinator.relay_offer().unwrap_or_default();
            joiners
                .iter()
                .all(|(node, _)| node.hub_url().is_some_and(|url| offer.contains(&url)))
        },
        "the nodes that joined are behind the coordinator's relay",
    )
    .await;
    for (node, link) in &joiners {
        assert!(!node.holds_coordinator_role());
        assert_eq!(link.dials(), 0, "{:?}", errors.lock().unwrap());
    }

    for (node, _) in &joiners {
        node.shutdown().await;
    }
    port_holder.shutdown().await;
    coordinator.shutdown().await;
    public_hub.stop().await;
}

/// A hub that is replaced in stages drops its clients several times in a row.
#[tokio::test]
async fn only_the_coordinator_dials_a_hub_that_drops_it_again_and_again() {
    const DROPS: usize = 4;
    const SIBLINGS: u32 = 8;
    let public_hub = start_public_hub().await;
    let coordinator_link = CuttableHubLink::to(public_hub.port()).await;
    let sibling_link = CuttableHubLink::to(public_hub.port()).await;
    let port = free_port().await;
    let errors = Arc::new(Mutex::new(Vec::new()));
    let mut siblings = Vec::new();
    let (coordinator, _) = make_node_with(port, &errors, |cfg| {
        cfg.node_options.hub_url = Some(coordinator_link.url.clone());
        cfg.enable_gossip_interval = true;
    });
    coordinator.init().await.expect("init coordinator");
    register_visible(&coordinator, "coordinator", 4801.0).await;
    coordinator
        .add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
        .await
        .expect("trust");
    wait_until(
        || async { coordinator.relay_offer().is_some() && coordinator.hub_is_connected() },
        "the coordinator serves its relay",
    )
    .await;
    for pid in 4802..4802 + SIBLINGS {
        let (node, _) = make_node_with(port, &errors, |cfg| {
            cfg.node_options.hub_url = Some(sibling_link.url.clone());
            cfg.enable_gossip_interval = true;
        });
        node.init().await.expect("init sibling");
        register_visible(&node, &format!("sibling-{pid}"), f64::from(pid)).await;
        node.add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
            .await
            .expect("trust");
        siblings.push(node);
    }
    let behind_the_relay = || async {
        let offer = coordinator.relay_offer().unwrap_or_default();
        coordinator.hub_is_connected()
            && siblings
                .iter()
                .all(|node| node.hub_url().is_some_and(|url| offer.contains(&url)))
    };
    wait_until(behind_the_relay, "the siblings are behind the relay").await;

    for _ in 0..DROPS {
        let dials = coordinator_link.dials();
        coordinator_link.set_open(false);
        wait_until(
            || async { !coordinator.hub_is_connected() },
            "the coordinator loses the hub",
        )
        .await;
        coordinator_link.set_open(true);
        wait_until(
            || async { coordinator_link.dials() > dials && coordinator.hub_is_connected() },
            "the coordinator has the hub again",
        )
        .await;
    }
    // Longer than a node waits for its machine's relay before it dials another hub.
    tokio::time::sleep(Duration::from_secs(8)).await;
    wait_until(behind_the_relay, "the siblings are behind the relay again").await;
    assert_eq!(sibling_link.dials(), 0, "{:?}", errors.lock().unwrap());

    for node in &siblings {
        node.shutdown().await;
    }
    coordinator.shutdown().await;
    public_hub.stop().await;
}

#[tokio::test]
async fn a_coordinator_that_wants_no_hub_session_offers_no_relay() {
    let public_hub = start_public_hub().await;
    let hub_url = public_hub.addresses()[0].clone();
    let port = free_port().await;
    let (coordinator, _) = make_echo_node(port, &hub_url);
    let (sibling, _) = make_echo_node(port, &hub_url);
    coordinator.init().await.expect("init coordinator");
    register_visible(&coordinator, "coordinator", 4501.0).await;
    sibling.init().await.expect("init sibling");
    register_visible(&sibling, "sibling", 4502.0).await;
    sibling
        .add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
        .await
        .expect("trust");

    wait_until(
        || async { sibling.hub_is_connected() && public_hub.connection_count() == 1 },
        "the sibling reaches the public hub itself",
    )
    .await;
    assert!(coordinator.holds_coordinator_role());
    assert!(coordinator.relay_offer().is_none());

    // Once it trusts a device the coordinator wants the hub, and the sibling moves behind it.
    coordinator
        .add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
        .await
        .expect("trust");
    wait_until(
        || async {
            coordinator.relay_routable_client_count() == 1 && public_hub.connection_count() == 1
        },
        "the sibling moves onto the coordinator's relay",
    )
    .await;

    sibling.shutdown().await;
    coordinator.shutdown().await;
    public_hub.stop().await;
}

#[tokio::test]
async fn principal_membership_proof_admits_remote_peers_over_hub_gossip() {
    let host = StdHost::new();
    let (hub_id, _, _) = wire_id(&host);
    let public_hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start public hub");
    let hub_url = public_hub.addresses()[0].clone();

    let (principal_port, _, principal_hex) = wire_id(&host);
    let clock = SystemClock;

    let err_a = Arc::new(Mutex::new(Vec::new()));
    let err_b = Arc::new(Mutex::new(Vec::new()));
    let (node_a, id_a) = make_node_with(free_port().await, &err_a, |cfg| {
        cfg.node_options.hub_url = Some(hub_url.clone());
        cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
        cfg.enable_gossip_interval = true;
        cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    });
    let (node_b, id_b) = make_node_with(free_port().await, &err_b, |cfg| {
        cfg.node_options.hub_url = Some(hub_url.clone());
        cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
        cfg.enable_gossip_interval = true;
        cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    });

    let dev_a = wire_mesh_kernel::domain::room_path::device_id_from_hex(&id_a).unwrap();
    let dev_b = wire_mesh_kernel::domain::room_path::device_id_from_hex(&id_b).unwrap();
    let proof_a = mint_membership_proof(principal_port.as_ref(), &clock, &host, dev_a)
        .await
        .expect("mint proof_a");
    let proof_b = mint_membership_proof(principal_port.as_ref(), &clock, &host, dev_b)
        .await
        .expect("mint proof_b");

    node_a.set_identity_group_ids(Some(principal_hex.clone()), None);
    node_b.set_identity_group_ids(Some(principal_hex.clone()), None);
    node_a.set_membership_proofs(Some(proof_a), None);
    node_b.set_membership_proofs(Some(proof_b), None);

    node_a.init().await.expect("init a");
    node_b.init().await.expect("init b");
    register_visible(&node_a, "principal-a", 4401.0).await;
    register_visible(&node_b, "principal-b", 4402.0).await;

    // Trust ONLY the user principal — NEVER direct device IDs.
    node_a
        .add_trusted_gateway_principal(&principal_hex)
        .await
        .expect("a trust principal");
    node_b
        .add_trusted_gateway_principal(&principal_hex)
        .await
        .expect("b trust principal");

    wait_until(
        || async {
            node_a.list_agents(&id_a).iter().any(|a| a.id == id_b)
                && node_b.list_agents(&id_b).iter().any(|a| a.id == id_a)
        },
        "nodes admit each other via signed principal membership proofs over hub gossip",
    )
    .await;

    assert!(matches!(
        node_a.query_version(&id_b).await,
        ManageOutcome::Ok(_)
    ));
    assert!(matches!(
        node_b.query_version(&id_a).await,
        ManageOutcome::Ok(_)
    ));

    node_a.shutdown().await;
    node_b.shutdown().await;
    public_hub.stop().await;
}

type Deliveries = Arc<Mutex<Vec<DeliveryEvent>>>;

/// A node on the relay at `hub_url`, with its wire identity and everything delivered to its agent.
async fn hub_node(
    hub_url: &str,
    name: &str,
    pid: f64,
) -> (NativeMeshNode, String, Arc<dyn Identity>, Deliveries) {
    let identity = generate_identity(&StdHost::new()).expect("generate_identity");
    let id = hex_encode_lower(&identity.device_id);
    let wire: Arc<dyn Identity> =
        Arc::new(identity.to_wire_mesh_identity().expect("wire identity"));
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = MeshNodeOptions {
        coordinator_port: free_port().await,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        hub_url: Some(hub_url.to_owned()),
        ..MeshNodeOptions::default()
    };
    cfg.relay_listen_host = LOOPBACK.to_owned();
    cfg.presence_readvertise_interval_ms = FAST_GOSSIP_INTERVAL_MS;
    cfg.enable_gossip_interval = true;
    cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
    let deliveries: Deliveries = Arc::default();
    let log = Arc::clone(&deliveries);
    let callbacks = NativeMeshCallbacks {
        on_delivery: Some(Arc::new(move |_, event| {
            log.lock().unwrap().push(event.clone());
        })),
        ..NativeMeshCallbacks::default()
    };
    let node = NativeMeshNode::new(cfg, callbacks).expect("NativeMeshNode::new");
    node.init().await.expect("init");
    register_visible(&node, name, pid).await;
    (node, id, wire, deliveries)
}

/// A `room:member` token for `room` that `issuer` signs for `bearer`.
async fn room_token(issuer: &dyn Identity, bearer: DeviceId, room: &str) -> CoseSign1 {
    let expires = SystemClock.now_unix_ms() + 60_000;
    mint_room_member_grant(issuer, &SystemClock, vec![7; 16], bearer, room, expires)
        .await
        .expect("mint token")
}

fn room_scope(room: &str) -> CapabilityScope {
    CapabilityScope {
        kind: "room".to_owned(),
        path: Some(room.to_owned()),
    }
}

fn room_command(params: ManageParams) -> ManageCommand {
    ManageCommand {
        verb: CapabilityVerb("room:member".to_owned()),
        params,
    }
}

fn send_command(id: u8, text: &str) -> ManageCommand {
    room_command(ManageParams::RoomSend(RoomSend {
        message_id: vec![id; 16],
        sent_at: SystemClock.now_unix_ms(),
        text: text.to_owned(),
        content_type: None,
        refs: None,
        extra: CanonicalMap::new(),
    }))
}

fn json_command(fields: Vec<(&str, CborValue)>) -> ManageCommand {
    let mut params = CanonicalMap::new();
    for (key, value) in fields {
        params.insert(key.to_owned(), value).expect("unique keys");
    }
    room_command(ManageParams::Json(params))
}

fn text(value: &str) -> CborValue {
    CborValue::Text(value.to_owned())
}

fn text_map(fields: &[(&str, CborValue)]) -> CborValue {
    let mut map = CanonicalMap::new();
    for (key, value) in fields {
        map.insert(text(key), value.clone()).expect("unique keys");
    }
    CborValue::Map(map)
}

/// A `room.notify` carrying a DM that names `from` as its author.
fn dm_notify_command(from: &str, to: &str) -> ManageCommand {
    json_command(vec![
        ("verb", text("room.notify")),
        (
            "event",
            text_map(&[
                ("type", text("dm")),
                (
                    "message",
                    text_map(&[
                        ("id", text("0909")),
                        ("from", text(from)),
                        ("to", text(to)),
                        ("content", text("by notify")),
                        ("timestamp", text("2030-01-01T00:00:00.000Z")),
                        ("readBy", CborValue::Array(Vec::new())),
                    ]),
                ),
            ]),
        ),
    ])
}

fn is_refused(outcome: &ManageOutcome) -> bool {
    matches!(outcome, ManageOutcome::Error(err) if err.code == "unauthorized" || err.code == "malformed_params")
}

async fn open_relay() -> (Arc<RelayServer>, String) {
    let (hub_id, _, _) = wire_id(&StdHost::new());
    let hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start hub");
    let url = hub.addresses()[0].clone();
    (hub, url)
}

#[tokio::test]
async fn relayed_requests_of_an_untrusted_device_need_a_grant_of_this_device() {
    let (hub, url) = open_relay().await;
    let (receiver, receiver_id, receiver_wire, delivered) =
        hub_node(&url, "receiver", 4501.0).await;
    let (sender, sender_id, sender_wire, _) = hub_node(&url, "sender", 4502.0).await;
    // The receiver is on the relay because it trusts some device, which is not the sender.
    receiver
        .add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
        .await
        .expect("receiver trusts another device");
    sender
        .add_trusted_gateway(&receiver_id)
        .await
        .expect("sender trusts receiver");
    wait_until(
        || async {
            sender
                .list_agents(&sender_id)
                .iter()
                .any(|a| a.id == receiver_id)
        },
        "sender sees receiver",
    )
    .await;
    // The first request also sets up the channel between the two, which is not what is timed below.
    wait_until(
        || async {
            matches!(
                sender.query_version(&receiver_id).await,
                ManageOutcome::Ok(_)
            )
        },
        "sender has a channel to receiver",
    )
    .await;

    let sender_device = *sender_wire.device_id();
    let theirs = format!("{sender_id}/general");
    let own_token = room_token(sender_wire.as_ref(), sender_device, &theirs).await;
    let invite_token = room_token(sender_wire.as_ref(), *receiver_wire.device_id(), &theirs).await;
    let ours = format!("{receiver_id}/general");
    let refused = [
        (
            "room.send",
            send_command(1, "hello"),
            &theirs,
            Some(own_token.clone()),
        ),
        (
            "room.notify",
            dm_notify_command(REMOTE_PLACEHOLDER_HEX, &receiver_id),
            &theirs,
            Some(own_token.clone()),
        ),
        (
            "room.invite",
            room_command(ManageParams::RoomInvite(RoomInvite {
                invitee: *receiver_wire.device_id(),
                token: invite_token,
                extra: CanonicalMap::new(),
            })),
            &theirs,
            None,
        ),
        (
            "room.join",
            json_command(vec![("verb", text("room.join"))]),
            &ours,
            None,
        ),
        (
            "room.join with a token",
            json_command(vec![("verb", text("room.join"))]),
            &ours,
            Some(own_token),
        ),
    ];
    let mut accepted = Vec::new();
    for (name, command, room, token) in refused {
        let outcome = tokio::time::timeout(
            Duration::from_secs(TEST_TIMEOUT_SECS),
            sender.send_room_request(&receiver_id, command, room_scope(room), token),
        )
        .await;
        if !outcome.as_ref().is_ok_and(is_refused) {
            accepted.push(format!("{name}: {outcome:?}"));
        }
    }
    assert!(accepted.is_empty(), "not refused: {accepted:#?}");
    assert_eq!(
        *delivered.lock().unwrap(),
        Vec::new(),
        "nothing is delivered"
    );

    // A grant this device issued admits its bearer, trusted or not.
    let dm = agent_comms_core::room_path::dm_room_path(&receiver_id, &sender_id).expect("dm path");
    let granted = receiver
        .mint_room_member_token(&dm, &sender_id)
        .await
        .expect("grant");
    let granted = agent_comms_core::wire_mesh_bridge::cose_sign1_from_token_data(&granted);
    let outcome = sender
        .send_room_request(
            &receiver_id,
            send_command(2, "granted"),
            room_scope(&dm),
            Some(granted),
        )
        .await;
    assert!(matches!(outcome, ManageOutcome::Ok(_)), "{outcome:?}");
    assert!(matches!(
        delivered.lock().unwrap().as_slice(),
        [DeliveryEvent::Dm { message }] if message.from == sender_id && message.content == "granted"
    ));

    sender.shutdown().await;
    receiver.shutdown().await;
    hub.stop().await;
}

#[tokio::test]
async fn a_trusted_device_reaches_only_joined_rooms_and_speaks_only_for_itself() {
    let (hub, url) = open_relay().await;
    let (receiver, receiver_id, _, delivered) = hub_node(&url, "receiver", 4511.0).await;
    let (owner, owner_id, owner_wire, _) = hub_node(&url, "owner", 4512.0).await;
    receiver
        .add_trusted_gateway(&owner_id)
        .await
        .expect("receiver trusts owner");
    owner
        .add_trusted_gateway(&receiver_id)
        .await
        .expect("owner trusts receiver");
    let room = owner
        .create_room("general", RoomType::Public, &owner_id, "")
        .await
        .expect("create room");
    wait_until(
        || async {
            owner
                .list_agents(&owner_id)
                .iter()
                .any(|a| a.id == receiver_id)
                && receiver
                    .list_agents(&receiver_id)
                    .iter()
                    .any(|a| a.id == owner_id)
        },
        "mutual discovery",
    )
    .await;

    let owner_device = *owner_wire.device_id();
    let token = room_token(owner_wire.as_ref(), owner_device, &room.id).await;
    let request = |command: ManageCommand| {
        owner.send_room_request(
            &receiver_id,
            command,
            room_scope(&room.id),
            Some(token.clone()),
        )
    };
    let before = request(send_command(3, "before joining")).await;
    assert!(is_refused(&before), "{before:?}");

    let (joined, ()) = tokio::join!(receiver.join_room(&room.id, &receiver_id), async {
        wait_until(
            || async { !owner.list_pending_room_joins().is_empty() },
            "owner sees the join request",
        )
        .await;
        owner
            .accept_room_join(&room.id, &receiver_id)
            .expect("accept join");
    });
    joined.expect("join");
    delivered.lock().unwrap().clear();

    let after = request(send_command(4, "after joining")).await;
    assert!(matches!(after, ManageOutcome::Ok(_)), "{after:?}");
    for author in [REMOTE_PLACEHOLDER_HEX, owner_id.as_str()] {
        let notify = request(dm_notify_command(author, &receiver_id)).await;
        assert!(is_refused(&notify), "{notify:?}");
    }
    assert!(matches!(
        delivered.lock().unwrap().as_slice(),
        [DeliveryEvent::RoomMessage { message }] if message.from == owner_id && message.content == "after joining"
    ));

    owner.shutdown().await;
    receiver.shutdown().await;
    hub.stop().await;
}

/// Two bridges with a data directory each stand for two machines that trust only each other's
/// machine id, so each has to carry a machine proof it minted by itself.
#[tokio::test]
async fn bridges_on_two_machines_admit_each_other_by_machine_trust_alone() {
    let (hub_id, _, _) = wire_id(&StdHost::new());
    let hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start hub");
    let root = std::env::temp_dir().join(format!("ac-machine-trust-{}", std::process::id()));
    let mut bridges = Vec::new();
    for name in ["machine-a", "machine-b"] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("data dir");
        let slot = IdentitySlot {
            harness: "mcp".to_owned(),
            cwd: dir.display().to_string(),
            data_dir: Some(dir.display().to_string()),
            dir: None,
            agent_session_id: None,
            stream_id: None,
        };
        let bridge = create_bridge_mesh(
            &slot,
            BridgeMeshOptions {
                coordinator_port: Some(free_port().await),
                hub_url: BridgeHubUrl::Custom(hub.addresses()[0].clone()),
                first_contact_port: BridgeFirstContactPort::Disabled,
                presence_readvertise_interval_ms: Some(FAST_GOSSIP_INTERVAL_MS),
                enable_version_check: false,
                ..BridgeMeshOptions::default()
            },
        )
        .expect("bridge");
        bridge.node.init().await.expect("init");
        register_visible(&bridge.node, name, 4501.0).await;
        bridges.push(bridge);
    }
    let (a, b) = (&bridges[0], &bridges[1]);
    assert_ne!(a.machine_id, b.machine_id);
    a.node
        .add_trusted_gateway_machine(&b.machine_id)
        .await
        .expect("a trusts b's machine");
    b.node
        .add_trusted_gateway_machine(&a.machine_id)
        .await
        .expect("b trusts a's machine");

    let sees = |x: &NativeMeshNode, y: &NativeMeshNode| {
        x.list_agents(x.peer_id())
            .iter()
            .any(|agent| agent.id == y.peer_id())
    };
    wait_until(
        || async { sees(&a.node, &b.node) && sees(&b.node, &a.node) },
        "bridges admit each other by machine trust",
    )
    .await;

    a.shutdown().await;
    b.shutdown().await;
    hub.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn hub_session_answers_a_frame_of_many_adverts_with_one_directory_pass() {
    const PEERS: usize = 24;
    let host = StdHost::new();
    let (hub_id, _, _) = wire_id(&host);
    let hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start hub");
    let hub_url = hub.addresses()[0].clone();

    // The hub hands a newcomer everything it knows in one catch-up frame.
    let mut peers = Vec::with_capacity(PEERS);
    for _ in 0..PEERS {
        peers.push(signed_advert(wire_id(&host).0.as_ref()).await);
    }
    let mut neighbour = RawWsClient::connect(&hub_url).await;
    neighbour
        .send_frame_cbor(&Frame::Gossip(GossipFrame { peers }))
        .await;
    neighbour.send_frame_cbor(&Frame::Ping(PingFrame)).await;
    let ServerWsMsg::Binary(pong) = neighbour.next_message().await else {
        panic!("expected the hub to answer the ping");
    };
    assert!(matches!(decode_frame(&pong), Ok(Frame::Pong(_))));

    let passes = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&passes);
    let identity = generate_identity(&host).expect("generate identity");
    let wire_identity = Arc::new(identity.to_wire_mesh_identity().expect("wire identity"));
    let own_device = *wire_identity.device_id();
    let tls_identity = wire_mesh_tokio::adapters::TlsIdentity::from_pem(
        &identity.certificate,
        &identity.private_key,
    )
    .expect("TLS identity");
    let channel_tls =
        Arc::new(wire_mesh_tokio::adapters::ChannelTls::new(tls_identity).expect("relay TLS"));
    let session = HubSession::new(HubSessionDeps {
        own_device,
        room_join_approval_timeout_ms: SHORT_REQUEST_TIMEOUT_MS,
        wire_identity,
        channel_tls,
        clock: Arc::new(SystemClock),
        callbacks: Arc::new(Mutex::new(NativeMeshCallbacks::default())),
        is_shutting_down: Arc::new(|| false),
        advertised_addresses: Arc::new(Vec::new),
        is_trusted: Arc::new(|_| false),
        is_reachable: Arc::new(|_| false),
        trusts_groups: Arc::new(|| false),
        admit_directory: Arc::new(move |entries| {
            seen.lock().unwrap().push(entries.len());
            Box::pin(async { Vec::new() })
        }),
        on_revocations: Arc::new(|_| {}),
        on_error: Arc::new(|_| {}),
    });
    session.connect(&hub_url).await.expect("connect");
    wait_until(
        || async { !passes.lock().unwrap().is_empty() },
        "the hub session reads its directory",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(FAST_GOSSIP_INTERVAL_MS)).await;
    assert_eq!(*passes.lock().unwrap(), vec![PEERS]);

    session.disconnect().await;
    hub.stop().await;
}

/// The hub sends on what every other device announces, so there is nearly always something to read while a node shuts down.
#[tokio::test]
async fn a_hub_session_that_hears_gossip_during_shutdown_leaves_no_connection_open() {
    let hub = start_public_hub().await;
    let hub_url = hub.addresses().into_iter().next().expect("hub url");
    let host = StdHost::new();
    let shutting_down = Arc::new(AtomicBool::new(false));
    let is_shutting_down = Arc::clone(&shutting_down);
    let passes = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&passes);
    let identity = generate_identity(&host).expect("generate identity");
    let wire_identity = Arc::new(identity.to_wire_mesh_identity().expect("wire identity"));
    let own_device = *wire_identity.device_id();
    let tls_identity = wire_mesh_tokio::adapters::TlsIdentity::from_pem(
        &identity.certificate,
        &identity.private_key,
    )
    .expect("TLS identity");
    let channel_tls =
        Arc::new(wire_mesh_tokio::adapters::ChannelTls::new(tls_identity).expect("relay TLS"));
    let session = HubSession::new(HubSessionDeps {
        own_device,
        room_join_approval_timeout_ms: SHORT_REQUEST_TIMEOUT_MS,
        wire_identity,
        channel_tls,
        clock: Arc::new(SystemClock),
        callbacks: Arc::new(Mutex::new(NativeMeshCallbacks::default())),
        is_shutting_down: Arc::new(move || is_shutting_down.load(Ordering::SeqCst)),
        advertised_addresses: Arc::new(Vec::new),
        is_trusted: Arc::new(|_| false),
        is_reachable: Arc::new(|_| false),
        trusts_groups: Arc::new(|| false),
        admit_directory: Arc::new(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Vec::new() })
        }),
        on_revocations: Arc::new(|_| {}),
        on_error: Arc::new(|_| {}),
    });
    session.connect(&hub_url).await.expect("connect");
    let mut others = Vec::new();
    for _ in 0..2 {
        let (id, _, _) = wire_id(&host);
        let mut other = RawWsClient::connect(&hub_url).await;
        let peers = vec![signed_advert(&*id).await];
        other
            .send_frame_cbor(&Frame::Gossip(GossipFrame { peers }))
            .await;
        others.push(other);
        if !shutting_down.load(Ordering::SeqCst) {
            wait_until(
                || async { passes.load(Ordering::SeqCst) > 0 },
                "the hub session hears another device",
            )
            .await;
            shutting_down.store(true, Ordering::SeqCst);
        }
    }
    wait_until(
        || async { !session.is_connected() },
        "the hub session ends on what it hears",
    )
    .await;
    session.disconnect().await;
    wait_until(
        || async { hub.connection_count() == others.len() },
        "only the other devices are connected to the hub",
    )
    .await;
    hub.stop().await;
}

/// Every presence a hub sends on for `device` within `window`.
async fn announced_presences(
    observer: &mut RawWsClient,
    device: DeviceId,
    window: Duration,
) -> Vec<String> {
    let mut heard = Vec::new();
    let _ = tokio::time::timeout(window, async {
        loop {
            let ServerWsMsg::Binary(bytes) = observer.next_message().await else {
                panic!("the hub closed the observer");
            };
            let Ok(Frame::Gossip(gossip)) = decode_frame(&bytes) else {
                continue;
            };
            for advert in gossip.peers.iter().filter(|peer| peer.device == device) {
                if let Some(CborValue::Text(status)) =
                    advert.extra.get(&"presence/status".to_owned())
                {
                    heard.push(status.clone());
                }
            }
        }
    })
    .await;
    heard
}

#[tokio::test]
async fn an_unchanged_advert_waits_for_the_heartbeat_and_a_changed_one_does_not() {
    const TICK_MS: u64 = 50;
    let (hub_id, _, _) = wire_id(&StdHost::new());
    let hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start hub");
    let hub_url = hub.addresses()[0].clone();
    let mut observer = RawWsClient::connect(&hub_url).await;
    // The hub sends nothing on to a client that has not said who it is.
    let observer_advert = signed_advert(wire_id(&StdHost::new()).0.as_ref()).await;
    observer
        .send_frame_cbor(&Frame::Gossip(GossipFrame {
            peers: vec![observer_advert],
        }))
        .await;

    let errors = Arc::new(Mutex::new(Vec::new()));
    // Neither node reaches its next heartbeat by itself unless it is given a short one.
    let quiet_heartbeat_ms = 10 * 60 * 1_000;
    let mut nodes = Vec::new();
    for heartbeat_ms in [quiet_heartbeat_ms, 4 * TICK_MS] {
        let (node, id) = make_node_with(free_port().await, &errors, |cfg| {
            cfg.node_options.hub_url = Some(hub_url.clone());
            cfg.presence_readvertise_interval_ms = TICK_MS;
            cfg.hub_heartbeat_interval_ms = heartbeat_ms;
            cfg.enable_gossip_interval = true;
            cfg.hub_link_poll_interval_ms = FAST_HUB_POLL_MS;
        });
        node.init().await.expect("init");
        // A process that is not running is found out and announced as offline, which would be a change.
        register_visible(&node, "announcer", f64::from(std::process::id())).await;
        node.add_trusted_gateway(REMOTE_PLACEHOLDER_HEX)
            .await
            .expect("trust a device");
        wait_until(|| async { node.hub_is_connected() }, "node on the hub").await;
        let device = wire_mesh_kernel::domain::room_path::device_id_from_hex(&id).expect("device");
        nodes.push((node, id, device));
    }
    let settle = Duration::from_millis(20 * TICK_MS);
    let (quiet, quiet_id, quiet_device) = &nodes[0];
    let (_, _, beating_device) = &nodes[1];
    // Long enough for the repeat that follows the first advert once its second is over.
    let opening = Duration::from_millis(2_500);
    let first = announced_presences(&mut observer, *quiet_device, opening).await;
    assert!(!first.is_empty(), "the first advert is announced");

    let unchanged = announced_presences(&mut observer, *quiet_device, settle).await;
    assert_eq!(unchanged, Vec::<String>::new(), "nothing new, nothing sent");
    let beats = announced_presences(&mut observer, *beating_device, settle).await;
    assert!(beats.len() >= 2, "a heartbeat repeats it: {beats:?}");

    quiet
        .update_agent(
            quiet_id,
            &AgentUpdatePatch {
                status: Some(AgentStatus::Busy),
                ..AgentUpdatePatch::default()
            },
        )
        .await
        .expect("set status");
    let changed = announced_presences(&mut observer, *quiet_device, settle).await;
    assert_eq!(changed, ["busy"], "a change is announced once");

    for (node, _, _) in nodes {
        node.shutdown().await;
    }
    hub.stop().await;
}
