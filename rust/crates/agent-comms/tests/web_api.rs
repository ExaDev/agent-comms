//! Native dashboard HTTP API routes, action dispatcher, SSE event stream, and limits tests (`#543`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_comms::chat_controller::{ChatController, ChatControllerOptions};
use agent_comms::mesh::{NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use agent_comms::std_host::StdHost;
use agent_comms::web::api::{
    DashboardApiHandler, DashboardBackend, DashboardError, DashboardWebServerOptions,
    create_dashboard_web_server,
};
use agent_comms::web::event_publisher::{MeshEventPublisher, PublisherClock};
use agent_comms::web::pairing::rotate_pairing_secret;
use agent_comms::web::server::WebConsoleMount;
use agent_comms::web::{PairingOptions, WebServerOptions, start_web_server};
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::mesh_graph::MeshGraph;
use agent_comms_core::mesh_node::MeshNodeOptions;
use agent_comms_core::message_limits::MAX_MESSAGE_BYTES;
use agent_comms_core::naming::DisplayNameParts;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::room_path::dm_room_path;
use agent_comms_core::tool::CommsContext;
use agent_comms_core::web_access::{HOSTED_DASHBOARD_ORIGIN, SESSION_HEADER, TICKET_HEADER};
use agent_comms_core::web_events::{
    ActionResult, BrowserSerialisedState, EVENT_STREAM_KEEPALIVE, LAST_EVENT_ID_HEADER,
};
use agent_comms_core::web_pairing::{ProofRole, ProofTranscript, compute_proof};
use agent_comms_types::{AgentIdentity, Room, RoomMessage, RoomType, Visibility};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "agent-comms-{prefix}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

async fn wait_until<F, Fut>(mut pred: F, what: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if pred().await {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

struct RawHttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl RawHttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|err| {
            panic!(
                "invalid JSON response (status {}): {err}: {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn send_raw_http(port: u16, raw: &[u8]) -> RawHttpResponse {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut reader, mut writer) = stream.into_split();
    let req_owned = raw.to_vec();
    let write_task = tokio::spawn(async move {
        // Server may respond with 413/400 and close early before consuming large request bodies.
        let _ = writer.write_all(&req_owned).await;
        let _ = writer.flush().await;
        // Avoid sending TCP FIN via OwnedWriteHalf::drop before reading the HTTP response;
        // Hyper treats early client FIN with half_close(false) as an aborted connection.
        writer.forget();
    });

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read(&mut tmp))
            .await
            .expect("timed out waiting for HTTP headers")
            .unwrap();
        assert!(n > 0, "unexpected EOF before HTTP headers");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos;
        }
    };

    let header_text = std::str::from_utf8(&buf[..header_end]).unwrap();
    let mut lines = header_text.split("\r\n");
    let status_line = lines.next().unwrap();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let is_no_body = status == 204 || status == 304;
    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();

    if !is_no_body {
        if let Some(cl) = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
        {
            while body.len() < cl {
                let n = tokio::time::timeout(Duration::from_secs(5), reader.read(&mut tmp))
                    .await
                    .expect("timed out waiting for HTTP body")
                    .unwrap();
                assert!(n > 0, "unexpected EOF before Content-Length satisfied");
                body.extend_from_slice(&tmp[..n]);
            }
            body.truncate(cl);
        } else {
            let mut rest = Vec::new();
            let _ = tokio::time::timeout(Duration::from_secs(5), reader.read_to_end(&mut rest))
                .await
                .expect("timed out reading EOF body");
            body.extend_from_slice(&rest);
        }
    }

    write_task.abort();
    RawHttpResponse {
        status,
        headers,
        body,
    }
}

async fn http_request(
    method: &str,
    port: u16,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> RawHttpResponse {
    let mut has_host = false;
    let mut raw = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    for (k, v) in extra_headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        raw.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    if !body.is_empty() || method == "POST" {
        raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw.push_str("\r\n");

    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    send_raw_http(port, &bytes).await
}

async fn http_get(port: u16, path: &str, extra_headers: &[(&str, &str)]) -> RawHttpResponse {
    http_request("GET", port, path, extra_headers, &[]).await
}

async fn post_action(port: u16, body: &Value, extra_headers: &[(&str, &str)]) -> RawHttpResponse {
    let encoded = serde_json::to_vec(body).unwrap();
    let mut headers = vec![("Content-Type", "application/json")];
    headers.extend_from_slice(extra_headers);
    http_request("POST", port, "/api/action", &headers, &encoded).await
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn build_masked_ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut mask = [0u8; 4];
    getrandom::fill(&mut mask).unwrap();

    let mut out = Vec::with_capacity(14 + payload.len());
    out.push(0x80 | (opcode & 0x0f));
    let len = payload.len();
    if len <= 125 {
        out.push(0x80 | (len as u8));
    } else if len <= usize::from(u16::MAX) {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    for (idx, b) in payload.iter().enumerate() {
        out.push(b ^ mask[idx % 4]);
    }
    out
}

enum WsServerFrame {
    Text(String),
    Close(Option<u16>),
}

async fn read_server_ws_frame(stream: &mut TcpStream) -> WsServerFrame {
    let mut hdr = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut hdr))
        .await
        .expect("ws frame header timeout")
        .unwrap();
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    assert!(!masked, "server WebSocket frames must be unmasked");
    let len_code = hdr[1] & 0x7f;
    let len = match len_code {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.unwrap();
            usize::from(u16::from_be_bytes(ext))
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await.unwrap();
            usize::try_from(u64::from_be_bytes(ext)).unwrap()
        }
        n => usize::from(n),
    };
    let mut payload = vec![0u8; len];
    if len > 0 {
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut payload))
            .await
            .expect("ws payload timeout")
            .unwrap();
    }
    match opcode {
        0x1 => WsServerFrame::Text(String::from_utf8(payload).unwrap()),
        0x8 => {
            let code = if payload.len() >= 2 {
                Some(u16::from_be_bytes([payload[0], payload[1]]))
            } else {
                None
            };
            WsServerFrame::Close(code)
        }
        other => panic!("unexpected server ws opcode {other}"),
    }
}

async fn acquire_ticket_over_ws(port: u16, secret: &str) -> String {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let key = base64_encode(&nonce);

    let req = format!(
        "GET /ws/hello HTTP/1.1\r\n\
Host: 127.0.0.1:{port}\r\n\
Origin: {HOSTED_DASHBOARD_ORIGIN}\r\n\
Upgrade: websocket\r\n\
Connection: Upgrade\r\n\
Sec-WebSocket-Key: {key}\r\n\
Sec-WebSocket-Version: 13\r\n\r\n"
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();

    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp))
            .await
            .expect("ws handshake header timeout")
            .unwrap();
        assert!(n > 0, "EOF during ws upgrade");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos;
        }
    };
    let head = std::str::from_utf8(&buf[..header_end]).unwrap();
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    assert_eq!(status, 101);

    let mut client_nonce_bytes = [0u8; 32];
    getrandom::fill(&mut client_nonce_bytes).unwrap();
    let client_nonce = hex_encode_lower(&client_nonce_bytes);
    let hello_msg = json!({ "type": "hello", "nonce": client_nonce }).to_string();
    stream
        .write_all(&build_masked_ws_frame(0x1, hello_msg.as_bytes()))
        .await
        .unwrap();

    let reply_text = match read_server_ws_frame(&mut stream).await {
        WsServerFrame::Text(t) => t,
        WsServerFrame::Close(c) => panic!("unexpected close before hello-ok: {c:?}"),
    };
    let reply: Value = serde_json::from_str(&reply_text).unwrap();
    assert_eq!(reply["type"], "hello-ok");
    let bridge_nonce = reply["nonce"].as_str().unwrap();
    let bridge_proof = reply["proof"].as_str().unwrap();
    let expected_bridge_proof = compute_proof(
        secret,
        &ProofTranscript {
            role: ProofRole::Bridge,
            client_nonce: &client_nonce,
            bridge_nonce,
            port,
        },
    )
    .unwrap();
    assert_eq!(bridge_proof, expected_bridge_proof);

    let client_proof = compute_proof(
        secret,
        &ProofTranscript {
            role: ProofRole::Client,
            client_nonce: &client_nonce,
            bridge_nonce,
            port,
        },
    )
    .unwrap();
    let auth_msg = json!({ "type": "auth", "proof": client_proof }).to_string();
    stream
        .write_all(&build_masked_ws_frame(0x1, auth_msg.as_bytes()))
        .await
        .unwrap();

    let ticket_text = match read_server_ws_frame(&mut stream).await {
        WsServerFrame::Text(t) => t,
        WsServerFrame::Close(c) => panic!("unexpected close before ticket: {c:?}"),
    };
    let ticket_json: Value = serde_json::from_str(&ticket_text).unwrap();
    assert_eq!(ticket_json["type"], "ticket");
    assert!(matches!(
        read_server_ws_frame(&mut stream).await,
        WsServerFrame::Close(Some(1000))
    ));
    ticket_json["ticket"].as_str().unwrap().to_owned()
}

#[derive(Debug, PartialEq)]
enum SseFrame {
    Keepalive,
    Event { id: Option<String>, data: Value },
}

struct TestSseStream {
    stream: TcpStream,
    status: u16,
    headers: HashMap<String, String>,
    chunked: bool,
    eof: bool,
    raw_buf: Vec<u8>,
    decoded_buf: String,
}

impl TestSseStream {
    async fn connect(port: u16, path: &str, extra_headers: &[(&str, &str)]) -> Self {
        let mut has_host = false;
        let mut req =
            format!("GET {path} HTTP/1.1\r\nConnection: close\r\nAccept: text/event-stream\r\n");
        for (k, v) in extra_headers {
            if k.eq_ignore_ascii_case("host") {
                has_host = true;
            }
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        if !has_host {
            req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
        }
        req.push_str("\r\n");

        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();

        let mut raw_buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp))
                .await
                .expect("SSE header timeout")
                .unwrap();
            assert!(n > 0, "unexpected EOF before SSE headers");
            raw_buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = find_subslice(&raw_buf, b"\r\n\r\n") {
                break pos;
            }
        };

        let head = std::str::from_utf8(&raw_buf[..header_end]).unwrap();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        let chunked = headers
            .get("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let rest = raw_buf.split_off(header_end + 4);
        let mut this = Self {
            stream,
            status,
            headers,
            chunked,
            eof: false,
            raw_buf: rest,
            decoded_buf: String::new(),
        };
        this.pump_chunks();
        this
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn pump_chunks(&mut self) {
        if !self.chunked {
            if !self.raw_buf.is_empty() {
                self.decoded_buf
                    .push_str(&String::from_utf8_lossy(&self.raw_buf));
                self.raw_buf.clear();
            }
            return;
        }
        while let Some(line_end) = find_subslice(&self.raw_buf, b"\r\n") {
            let size_line = std::str::from_utf8(&self.raw_buf[..line_end])
                .unwrap()
                .trim();
            let size_hex = size_line.split(';').next().unwrap().trim();
            let chunk_len = usize::from_str_radix(size_hex, 16)
                .unwrap_or_else(|e| panic!("invalid HTTP chunk length '{size_line}': {e}"));
            if chunk_len == 0 {
                if self.raw_buf.len() >= line_end + 4 {
                    self.raw_buf.drain(..line_end + 4);
                    self.eof = true;
                }
                break;
            }
            let total_need = line_end + 2 + chunk_len + 2;
            if self.raw_buf.len() < total_need {
                break;
            }
            let data_start = line_end + 2;
            let data_end = data_start + chunk_len;
            let chunk_str = std::str::from_utf8(&self.raw_buf[data_start..data_end]).unwrap();
            self.decoded_buf.push_str(chunk_str);
            self.raw_buf.drain(..total_need);
        }
    }

    fn take_complete_frame(&mut self) -> Option<SseFrame> {
        loop {
            let sep = self.decoded_buf.find("\n\n")?;
            let block = self.decoded_buf[..sep].to_owned();
            self.decoded_buf.drain(..sep + 2);
            if block == EVENT_STREAM_KEEPALIVE.trim_end_matches("\n\n") {
                return Some(SseFrame::Keepalive);
            }
            let mut id: Option<String> = None;
            let mut data_lines = Vec::new();
            for line in block.split('\n') {
                if line.starts_with(':') || line.is_empty() {
                    continue;
                }
                if let Some(rest) = line.strip_prefix("id:") {
                    id = Some(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
                } else if let Some(rest) = line.strip_prefix("data:") {
                    data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
                }
            }
            if data_lines.is_empty() {
                continue;
            }
            let data_str = data_lines.join("\n");
            let data: Value = serde_json::from_str(&data_str)
                .unwrap_or_else(|err| panic!("invalid SSE JSON '{data_str}': {err}"));
            return Some(SseFrame::Event { id, data });
        }
    }

    async fn next_frame(&mut self, timeout: Duration) -> Option<SseFrame> {
        tokio::time::timeout(timeout, async {
            loop {
                self.pump_chunks();
                if let Some(frame) = self.take_complete_frame() {
                    return Some(frame);
                }
                if self.eof {
                    return None;
                }
                let mut tmp = [0u8; 4096];
                match self.stream.read(&mut tmp).await {
                    Ok(0) => {
                        self.eof = true;
                        self.pump_chunks();
                        return self.take_complete_frame();
                    }
                    Ok(n) => {
                        self.raw_buf.extend_from_slice(&tmp[..n]);
                    }
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::BrokenPipe
                                | std::io::ErrorKind::UnexpectedEof
                        ) =>
                    {
                        self.eof = true;
                        return None;
                    }
                    Err(err) => panic!("SSE read failed: {err}"),
                }
            }
        })
        .await
        .expect("timed out waiting for SSE frame")
    }

    async fn collect_events_until_idle(&mut self, idle: Duration) -> Vec<SseFrame> {
        let mut out = Vec::new();
        let mut deadline = Instant::now() + idle;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return out;
            }
            match tokio::time::timeout(remaining, self.next_frame(Duration::from_secs(5))).await {
                Ok(Some(SseFrame::Keepalive)) => continue,
                Ok(Some(frame @ SseFrame::Event { .. })) => {
                    out.push(frame);
                    deadline = Instant::now() + idle;
                }
                Ok(None) | Err(_) => return out,
            }
        }
    }
}

fn make_hermetic_node(coordinator_port: u16, errors: &Arc<Mutex<Vec<String>>>) -> NativeMeshNode {
    let host = StdHost::new();
    let identity = generate_identity(&host).unwrap();
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        hub_url: None,
        first_contact_port: None,
        ..MeshNodeOptions::default()
    };
    cfg.enable_gossip_interval = false;
    let err_log = Arc::clone(errors);
    let callbacks = NativeMeshCallbacks {
        on_error: Some(Arc::new(move |msg| {
            err_log.lock().unwrap().push(msg.to_owned());
        })),
        ..NativeMeshCallbacks::default()
    };
    NativeMeshNode::new(cfg, callbacks).unwrap()
}

fn default_dashboard_options(dir: &Path, coord_port: u16) -> DashboardWebServerOptions {
    let data_dir = dir.join("data");
    let work_dir = dir.join("work");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();
    DashboardWebServerOptions {
        server: WebServerOptions {
            port: Some(0),
            pairing: PairingOptions {
                dir: Some(data_dir.clone()),
                sweep_ms: 50,
                watch_file: true,
                ..PairingOptions::default()
            },
            web_console: WebConsoleMount::Disabled,
            enable_beacon: false,
            ..WebServerOptions::default()
        },
        controller_init: Some(ChatControllerOptions {
            user_name: "alice".to_owned(),
            cwd: Some(work_dir.to_string_lossy().into_owned()),
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
            coordinator_port: Some(coord_port),
            hub_url: None,
            first_contact_port: None,
            enable_gossip_interval: false,
            ..ChatControllerOptions::default()
        }),
        keepalive_ms: Some(15_000),
        max_body_bytes: Some(MAX_MESSAGE_BYTES),
        ..DashboardWebServerOptions::default()
    }
}

fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[tokio::test]
async fn rest_reads_percent_encoded_routes_hardening_and_all_13_actions() {
    let tmp_a = TempDir::new("w12-api-a");
    let tmp_b = TempDir::new("w12-api-b");
    let coord_port = free_port().await;

    let handle = create_dashboard_web_server(default_dashboard_options(tmp_a.path(), coord_port))
        .await
        .unwrap();
    let port = handle.port();
    let ctrl_a = handle.controller().clone();
    let alice_id = ctrl_a.agent_id().to_owned();

    // Bring up peer Bob over real TCP loopback mesh on the same hermetic coordinator port.
    let bob_errors = Arc::new(Mutex::new(Vec::new()));
    let node_b = make_hermetic_node(coord_port, &bob_errors);
    node_b.init().await.unwrap();
    let bob_cwd = tmp_b.path().to_string_lossy().into_owned();
    let bob_agent = node_b
        .register_agent(&RegisterAgentInput {
            name: "peer-bob".to_owned(),
            harness: "test".to_owned(),
            cwd: bob_cwd.clone(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: vec!["peer".to_owned()],
        })
        .await
        .unwrap();
    let bob_id = bob_agent.id.clone();
    let ctrl_b = ChatController::from_existing(
        node_b.clone(),
        CommsContext {
            agent_id: bob_id.clone(),
            harness: "test".to_owned(),
            cwd: bob_cwd,
            pid: std::process::id(),
        },
    );

    // Wait until both peers discover each other over TCP.
    wait_until(
        || async { ctrl_a.get_agents().iter().any(|a| a.id == bob_id) },
        "alice sees peer bob",
    )
    .await;
    wait_until(
        || async { ctrl_b.get_agents().iter().any(|a| a.id == alice_id) },
        "bob sees peer alice",
    )
    .await;

    // 1. POST /api/action: create_room (public + private)
    let r_pub = post_action(
        port,
        &json!({
            "action": "create_room",
            "name": "pub-alpha",
            "type": "public",
            "description": "Public test room"
        }),
        &[],
    )
    .await;
    assert_eq!(r_pub.status, 200);
    let r_pub_json = r_pub.json();
    assert_eq!(r_pub_json["isError"], false, "{r_pub_json}");

    let r_sec = post_action(
        port,
        &json!({
            "action": "create_room",
            "name": "sec-alpha",
            "type": "private",
            "description": "Private test room"
        }),
        &[],
    )
    .await;
    assert_eq!(r_sec.status, 200);
    assert_eq!(r_sec.json()["isError"], false);

    let rooms = ctrl_a.get_rooms();
    let pub_alpha_id = rooms
        .iter()
        .find(|r| r.name == "pub-alpha")
        .unwrap()
        .id
        .clone();
    let sec_alpha_id = rooms
        .iter()
        .find(|r| r.name == "sec-alpha")
        .unwrap()
        .id
        .clone();
    assert!(pub_alpha_id.contains('/'));

    // 2. list_rooms & list_agents
    let lr = post_action(port, &json!({ "action": "list_rooms" }), &[]).await;
    assert_eq!(lr.status, 200);
    assert_eq!(lr.json()["isError"], false);
    assert!(lr.json()["content"].as_str().unwrap().contains("pub-alpha"));

    let la = post_action(port, &json!({ "action": "list_agents" }), &[]).await;
    assert_eq!(la.status, 200);
    assert_eq!(la.json()["isError"], false);
    assert!(la.json()["content"].as_str().unwrap().contains("peer-bob"));

    // 3. send & read_room (using composite room ID)
    let send1 = post_action(
        port,
        &json!({
            "action": "send",
            "target": pub_alpha_id,
            "content": "first room hello"
        }),
        &[],
    )
    .await;
    assert_eq!(send1.status, 200);
    assert_eq!(send1.json()["isError"], false);

    let read1 = post_action(
        port,
        &json!({
            "action": "read_room",
            "room": pub_alpha_id
        }),
        &[],
    )
    .await;
    assert_eq!(read1.status, 200);
    assert_eq!(read1.json()["isError"], false);
    assert!(
        read1.json()["content"]
            .as_str()
            .unwrap()
            .contains("first room hello")
    );

    // 4. join_room (join Bob's public room) + invite + kick + decline_invite
    let b_pub = node_b
        .create_room("bob-pub", RoomType::Public, &bob_id, "Bob public")
        .await
        .unwrap();
    let b_priv = node_b
        .create_room("bob-priv", RoomType::Private, &bob_id, "Bob private")
        .await
        .unwrap();
    wait_until(
        || async { ctrl_a.get_rooms().iter().any(|r| r.id == b_pub.id) },
        "alice sees bob-pub",
    )
    .await;

    let join_body = json!({ "action": "join_room", "room": b_pub.id });
    let (joined, ()) = tokio::join!(post_action(port, &join_body, &[]), async {
        wait_until(
            || async {
                node_b
                    .list_pending_room_joins()
                    .iter()
                    .any(|j| j.room_path == b_pub.id && j.requester_id == alice_id)
            },
            "bob sees pending join from alice",
        )
        .await;
        node_b
            .accept_room_join(&b_pub.id, &alice_id)
            .expect("bob accepts alice join");
    });
    assert_eq!(joined.status, 200);
    assert_eq!(joined.json()["isError"], false, "{}", joined.json());

    // Invite Bob to sec-alpha
    let inv = post_action(
        port,
        &json!({
            "action": "invite",
            "room": sec_alpha_id,
            "agent": bob_id
        }),
        &[],
    )
    .await;
    assert_eq!(inv.status, 200);
    assert_eq!(inv.json()["isError"], false, "{}", inv.json());

    // Bob joins pub-alpha -> wait for alice to see member -> alice kicks bob
    wait_until(
        || async { ctrl_b.get_rooms().iter().any(|r| r.id == pub_alpha_id) },
        "bob sees pub-alpha",
    )
    .await;
    let (bob_join, ()) = tokio::join!(ctrl_b.join_room(&pub_alpha_id), async {
        wait_until(
            || async {
                ctrl_a
                    .mesh_node()
                    .list_pending_room_joins()
                    .iter()
                    .any(|j| j.room_path == pub_alpha_id && j.requester_id == bob_id)
            },
            "alice sees pending join from bob",
        )
        .await;
        ctrl_a
            .mesh_node()
            .accept_room_join(&pub_alpha_id, &bob_id)
            .expect("alice accepts bob join");
    });
    assert!(!bob_join.is_error, "{}", bob_join.content);
    wait_until(
        || async {
            ctrl_a
                .get_rooms()
                .iter()
                .find(|r| r.id == pub_alpha_id)
                .is_some_and(|r| r.members.iter().any(|m| m == &bob_id))
        },
        "alice sees bob in pub-alpha",
    )
    .await;
    let kicked = post_action(
        port,
        &json!({
            "action": "kick",
            "room": pub_alpha_id,
            "agent": bob_id
        }),
        &[],
    )
    .await;
    assert_eq!(kicked.status, 200);
    assert_eq!(kicked.json()["isError"], false, "{}", kicked.json());

    // Bob invites alice to bob-priv -> alice declines invite over wire room.leave
    let inv_res = node_b.invite_to_room(&b_priv.id, &alice_id, &bob_id).await;
    assert!(inv_res.is_ok(), "{inv_res:?}");
    let declined = post_action(
        port,
        &json!({
            "action": "decline_invite",
            "room": b_priv.id,
            "reason": "busy right now"
        }),
        &[],
    )
    .await;
    assert_eq!(declined.status, 200);
    assert_eq!(declined.json()["isError"], false, "{}", declined.json());

    // 5. dm
    let dm_path = dm_room_path(&alice_id, &bob_id).expect("dm path");
    let dm_body = json!({
        "action": "dm",
        "target": bob_id,
        "content": "hello bob dm"
    });
    let (dm_res, ()) = tokio::join!(post_action(port, &dm_body, &[]), async {
        wait_until(
            || async {
                node_b
                    .list_pending_room_joins()
                    .iter()
                    .any(|j| j.room_path == dm_path && j.requester_id == alice_id)
            },
            "bob sees pending dm join from alice",
        )
        .await;
        node_b
            .accept_room_join(&dm_path, &alice_id)
            .expect("bob accepts dm");
    });
    assert_eq!(dm_res.status, 200);
    assert_eq!(dm_res.json()["isError"], false, "{}", dm_res.json());

    // 6. rename_agent (valid self + missing agent -> HTTP 200 isError true)
    let rename_ok = post_action(
        port,
        &json!({
            "action": "rename_agent",
            "agent": alice_id,
            "name": "alice-renamed"
        }),
        &[],
    )
    .await;
    assert_eq!(rename_ok.status, 200);
    assert_eq!(rename_ok.json()["isError"], false, "{}", rename_ok.json());
    assert!(
        rename_ok.json()["content"]
            .as_str()
            .unwrap()
            .contains("alice-renamed")
    );

    let rename_missing = post_action(
        port,
        &json!({
            "action": "rename_agent",
            "agent": "nonexistent-agent",
            "name": "ghost"
        }),
        &[],
    )
    .await;
    assert_eq!(rename_missing.status, 200);
    assert_eq!(rename_missing.json()["isError"], true);

    // 7. leave_room & destroy_room
    let left = post_action(
        port,
        &json!({ "action": "leave_room", "room": b_pub.id }),
        &[],
    )
    .await;
    assert_eq!(left.status, 200);
    assert_eq!(left.json()["isError"], false, "{}", left.json());

    let destroyed = post_action(
        port,
        &json!({ "action": "destroy_room", "room": sec_alpha_id }),
        &[],
    )
    .await;
    assert_eq!(destroyed.status, 200);
    assert_eq!(destroyed.json()["isError"], false, "{}", destroyed.json());

    // 8. Validation errors, unknown action, invalid JSON, non-object JSON, double-slash normalization
    let bad_send = post_action(
        port,
        &json!({ "action": "send", "target": "", "content": "" }),
        &[],
    )
    .await;
    assert_eq!(bad_send.status, 200);
    assert_eq!(
        bad_send.json(),
        json!({ "content": "Missing target or content", "isError": true })
    );

    let unknown = post_action(port, &json!({ "action": "no_such_action" }), &[]).await;
    assert_eq!(unknown.status, 200);
    assert_eq!(
        unknown.json(),
        json!({ "content": "Unknown action: no_such_action", "isError": true })
    );

    let bad_json = http_request("POST", port, "/api/action", &[], b"{broken").await;
    assert_eq!(bad_json.status, 400);
    assert_eq!(bad_json.json()["error"], "Invalid JSON");

    let arr_json = http_request("POST", port, "/api/action", &[], b"[1,2]").await;
    assert_eq!(arr_json.status, 400);
    assert_eq!(arr_json.json()["error"], "Invalid JSON");

    let double_slash = http_get(port, "//evil", &[]).await;
    assert_eq!(double_slash.status, 400);

    // 9. REST read routes + %2F composite room ID + since query + bad room routes
    let agents_resp = http_get(port, "/api/agents", &[]).await;
    assert_eq!(agents_resp.status, 200);
    let agents_arr = agents_resp.json();
    assert!(
        agents_arr
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "alice-renamed")
    );

    let rooms_resp = http_get(port, "/api/rooms", &[]).await;
    assert_eq!(rooms_resp.status, 200);
    assert!(
        rooms_resp
            .json()
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == pub_alpha_id)
    );

    let names_resp = http_get(port, "/api/display-names", &[]).await;
    assert_eq!(names_resp.status, 200);
    assert!(
        names_resp
            .json()
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.get("selfName").and_then(Value::as_str).is_some())
    );

    // Send a second room message so we can test ?since=<first_ts>
    tokio::time::sleep(Duration::from_millis(5)).await;
    let _ = post_action(
        port,
        &json!({
            "action": "send",
            "target": pub_alpha_id,
            "content": "second room hello"
        }),
        &[],
    )
    .await;

    let enc_room = percent_encode_component(&pub_alpha_id);
    let msgs_all = http_get(port, &format!("/api/rooms/{enc_room}/messages"), &[]).await;
    assert_eq!(msgs_all.status, 200);
    let msgs_list = msgs_all.json().as_array().unwrap().clone();
    assert!(msgs_list.iter().any(|m| m["content"] == "first room hello"));
    assert!(
        msgs_list
            .iter()
            .any(|m| m["content"] == "second room hello")
    );

    let first_ts = msgs_list
        .iter()
        .find(|m| m["content"] == "first room hello")
        .unwrap()["timestamp"]
        .as_str()
        .unwrap()
        .to_owned();
    let msgs_since = http_get(
        port,
        &format!(
            "/api/rooms/{enc_room}/messages?since={}",
            percent_encode_component(&first_ts)
        ),
        &[],
    )
    .await;
    assert_eq!(msgs_since.status, 200);
    let since_list = msgs_since.json().as_array().unwrap().clone();
    assert!(
        !since_list
            .iter()
            .any(|m| m["content"] == "first room hello")
    );
    assert!(
        since_list
            .iter()
            .any(|m| m["content"] == "second room hello")
    );

    let empty_room = http_get(port, "/api/rooms//messages", &[]).await;
    assert_eq!(empty_room.status, 400);
    assert_eq!(empty_room.json()["error"], "Room ID required");

    for bad_seg in ["%ZZ", "%FF"] {
        let bad_room = http_get(port, &format!("/api/rooms/{bad_seg}/messages"), &[]).await;
        assert_eq!(bad_room.status, 400);
        assert_eq!(bad_room.json()["error"], "Invalid room ID");
    }

    // 10. Mesh graph and trace routes
    let graph_resp = http_get(port, "/api/mesh/graph", &[]).await;
    assert_eq!(graph_resp.status, 200);
    let graph_json = graph_resp.json();
    assert!(graph_json["nodes"].is_array());
    assert!(graph_json["edges"].is_array());

    let missing_target = http_get(port, "/api/mesh/trace", &[]).await;
    assert_eq!(missing_target.status, 400);
    assert_eq!(
        missing_target.json()["error"],
        "target query parameter required"
    );

    let bob_peer_hex = node_b.peer_id();
    let trace_bob = http_get(port, &format!("/api/mesh/trace?target={bob_peer_hex}"), &[]).await;
    assert_eq!(trace_bob.status, 200);
    assert!(trace_bob.json().get("outcome").is_some());

    let trace_zero = http_get(
        port,
        &format!("/api/mesh/trace?target={}&timeoutMs=250", "0".repeat(64)),
        &[],
    )
    .await;
    assert_eq!(trace_zero.status, 200);
    assert_eq!(trace_zero.json()["outcome"]["result"], "error");
    assert_eq!(trace_zero.json()["outcome"]["code"], "not_connected");

    // 11. Exact MAX_MESSAGE_BYTES boundary on POST /api/action (accepted at exact limit, 413 + close at +1)
    let probe = serde_json::to_vec(&json!({
        "action": "send",
        "target": pub_alpha_id,
        "content": ""
    }))
    .unwrap();
    let exact_pad = "a".repeat(MAX_MESSAGE_BYTES - probe.len());
    let exact_body = serde_json::to_vec(&json!({
        "action": "send",
        "target": pub_alpha_id,
        "content": exact_pad
    }))
    .unwrap();
    assert_eq!(exact_body.len(), MAX_MESSAGE_BYTES);
    let exact_resp = http_request(
        "POST",
        port,
        "/api/action",
        &[("Content-Type", "application/json")],
        &exact_body,
    )
    .await;
    assert_eq!(exact_resp.status, 200);
    assert_eq!(exact_resp.json()["isError"], false);

    let mut over_body = exact_body;
    over_body.push(b' ');
    assert_eq!(over_body.len(), MAX_MESSAGE_BYTES + 1);
    let over_resp = http_request(
        "POST",
        port,
        "/api/action",
        &[("Content-Type", "application/json")],
        &over_body,
    )
    .await;
    assert_eq!(over_resp.status, 413);
    assert_eq!(over_resp.header("connection"), Some("close"));
    assert_eq!(
        over_resp.json()["error"],
        format!("Request body exceeds {MAX_MESSAGE_BYTES} bytes")
    );

    ctrl_b.shutdown().await;
    node_b.shutdown().await;
    handle.close().await;
    assert!(
        bob_errors.lock().unwrap().is_empty(),
        "unexpected bob errors: {:?}",
        *bob_errors.lock().unwrap()
    );
}

#[derive(Clone, Copy)]
enum MockMode {
    Ok,
    NotSupported,
    Client,
    Internal,
}

struct MockDashboardBackend {
    mode: Mutex<MockMode>,
}

#[async_trait]
impl DashboardBackend for MockDashboardBackend {
    async fn get_agents(&self) -> Result<Vec<AgentIdentity>, DashboardError> {
        Ok(Vec::new())
    }

    async fn get_rooms(&self) -> Result<Vec<Room>, DashboardError> {
        Ok(Vec::new())
    }

    async fn get_room_messages(
        &self,
        _room_id: &str,
        _since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, DashboardError> {
        Ok(Vec::new())
    }

    async fn get_display_names(&self) -> Result<Vec<DisplayNameParts>, DashboardError> {
        Ok(Vec::new())
    }

    async fn get_mesh_graph(&self) -> Result<MeshGraph, DashboardError> {
        match *self.mode.lock().unwrap() {
            MockMode::Ok => Ok(MeshGraph {
                nodes: Vec::new(),
                edges: Vec::new(),
            }),
            MockMode::NotSupported => Err(DashboardError::NotSupported("graph unsupported".into())),
            MockMode::Client => Err(DashboardError::Client("graph client error".into())),
            MockMode::Internal => Err(DashboardError::Internal("secret graph stack".into())),
        }
    }

    async fn get_mesh_trace(
        &self,
        target: &str,
        _timeout_ms: Option<u64>,
    ) -> Result<Value, DashboardError> {
        match *self.mode.lock().unwrap() {
            MockMode::Ok => Ok(json!({ "target": target, "outcome": { "result": "direct" } })),
            MockMode::NotSupported => Err(DashboardError::NotSupported("trace unsupported".into())),
            MockMode::Client => Err(DashboardError::Client("invalid trace target".into())),
            MockMode::Internal => Err(DashboardError::Internal("secret trace stack".into())),
        }
    }

    async fn execute_web_action(
        &self,
        _params: &Map<String, Value>,
    ) -> Result<ActionResult, DashboardError> {
        match *self.mode.lock().unwrap() {
            MockMode::Internal => Err(DashboardError::Internal("secret action failure".into())),
            _ => Ok(ActionResult {
                content: "mock ok".into(),
                is_error: false,
            }),
        }
    }

    fn serialise_browser_state(&self) -> BrowserSerialisedState {
        BrowserSerialisedState {
            agents: Default::default(),
            rooms: Default::default(),
            messages: Default::default(),
            dms: Default::default(),
        }
    }
}

#[tokio::test]
async fn mocked_backend_error_boundaries_and_small_body_caps() {
    let tmp = TempDir::new("w12-mock");
    let backend = Arc::new(MockDashboardBackend {
        mode: Mutex::new(MockMode::Ok),
    });
    let publisher = Arc::new(MeshEventPublisher::new());
    let api = Arc::new(DashboardApiHandler::with_limits(
        Arc::clone(&backend) as Arc<dyn DashboardBackend>,
        publisher,
        500,
        64,
    ));

    let handle = start_web_server(WebServerOptions {
        port: Some(0),
        pairing: PairingOptions {
            dir: Some(tmp.path().to_path_buf()),
            watch_file: false,
            ..PairingOptions::default()
        },
        web_console: WebConsoleMount::Disabled,
        enable_beacon: false,
        api_handler: Some(api),
        ..WebServerOptions::default()
    })
    .await
    .unwrap();
    let port = handle.port();

    // NotSupported -> 501 on both mesh/graph and mesh/trace
    *backend.mode.lock().unwrap() = MockMode::NotSupported;
    let g_ns = http_get(port, "/api/mesh/graph", &[]).await;
    assert_eq!(g_ns.status, 501);
    assert_eq!(g_ns.json()["error"], "graph unsupported");

    let t_ns = http_get(port, "/api/mesh/trace?target=abc", &[]).await;
    assert_eq!(t_ns.status, 501);
    assert_eq!(t_ns.json()["error"], "trace unsupported");

    // Client -> 500 with message on graph, 400 with message on trace
    *backend.mode.lock().unwrap() = MockMode::Client;
    let g_cli = http_get(port, "/api/mesh/graph", &[]).await;
    assert_eq!(g_cli.status, 500);
    assert_eq!(g_cli.json()["error"], "graph client error");

    let t_cli = http_get(port, "/api/mesh/trace?target=abc", &[]).await;
    assert_eq!(t_cli.status, 400);
    assert_eq!(t_cli.json()["error"], "invalid trace target");

    // Internal -> opaque "Internal server error" (never leaks internal details)
    *backend.mode.lock().unwrap() = MockMode::Internal;
    let g_int = http_get(port, "/api/mesh/graph", &[]).await;
    assert_eq!(g_int.status, 500);
    assert_eq!(g_int.json()["error"], "Internal server error");

    let t_int = http_get(port, "/api/mesh/trace?target=abc", &[]).await;
    assert_eq!(t_int.status, 400);
    assert_eq!(t_int.json()["error"], "Internal server error");

    let a_int = post_action(port, &json!({ "action": "list_rooms" }), &[]).await;
    assert_eq!(a_int.status, 500);
    assert_eq!(a_int.json()["error"], "Internal server error");

    // Small cap 413 for chunked body and declared Content-Length
    let chunked_over = format!(
        "POST /api/action HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n46\r\n{}\r\n0\r\n\r\n",
        "z".repeat(70)
    );
    let resp_chunked = send_raw_http(port, chunked_over.as_bytes()).await;
    assert_eq!(resp_chunked.status, 413);
    assert_eq!(resp_chunked.header("connection"), Some("close"));
    assert_eq!(
        resp_chunked.json()["error"],
        "Request body exceeds 64 bytes"
    );

    let resp_len = http_request("POST", port, "/api/action", &[], &[b'x'; 65]).await;
    assert_eq!(resp_len.status, 413);
    assert_eq!(resp_len.header("connection"), Some("close"));
    assert_eq!(resp_len.json()["error"], "Request body exceeds 64 bytes");

    handle.close().await;
}

#[tokio::test]
async fn sse_stream_resume_gap_pruning_keepalive_delivery_and_hosted_rotation() {
    let tmp_a = TempDir::new("w12-sse-a");
    let tmp_b = TempDir::new("w12-sse-b");
    let coord_port = free_port().await;
    let clock_ms = Arc::new(AtomicU64::new(10_000));
    let clock: PublisherClock = {
        let c = Arc::clone(&clock_ms);
        Arc::new(move || c.load(Ordering::Acquire))
    };

    let mut opts = default_dashboard_options(tmp_a.path(), coord_port);
    opts.keepalive_ms = Some(40);
    opts.retention_ms = Some(1_000);
    opts.max_buffered_events = Some(64);
    opts.clock = Some(clock);

    let handle = create_dashboard_web_server(opts).await.unwrap();
    let port = handle.port();
    let ctrl_a = handle.controller().clone();

    // 1. Initial loopback GET /api/events sends state_sync with no id: and no deliveryQueues.
    let mut s1 = TestSseStream::connect(port, "/api/events", &[]).await;
    assert_eq!(s1.status, 200);
    assert_eq!(
        s1.header("content-type"),
        Some("text/event-stream; charset=utf-8")
    );
    assert_eq!(s1.header("cache-control"), Some("no-store"));

    let first = s1.next_frame(Duration::from_secs(3)).await.unwrap();
    let SseFrame::Event { id, data } = first else {
        panic!("expected initial state_sync, got keepalive");
    };
    assert!(id.is_none(), "state_sync must omit SSE id");
    assert_eq!(data["kind"], "state_sync");
    assert!(data["state"].get("deliveryQueues").is_none());
    assert!(data["state"]["agents"].is_object());
    assert_eq!(handle.open_event_streams(), 1);

    // 2. Idle keepalive arrives within keepalive window.
    let keep = s1.next_frame(Duration::from_secs(1)).await.unwrap();
    assert_eq!(keep, SseFrame::Keepalive);

    // 3. Live state_patch with <instance>.<seq> on room creation.
    let cr1 = post_action(
        port,
        &json!({ "action": "create_room", "name": "sse-room-1", "type": "public" }),
        &[],
    )
    .await;
    assert_eq!(cr1.json()["isError"], false);

    let frames1 = s1
        .collect_events_until_idle(Duration::from_millis(120))
        .await;
    let room_patch = frames1
        .iter()
        .find_map(|f| match f {
            SseFrame::Event {
                id: Some(ev_id),
                data,
            } if data["kind"] == "state_patch"
                && data["patch"]["type"] == "room_upsert"
                && data["patch"]["room"]["name"] == "sse-room-1" =>
            {
                Some((ev_id.clone(), data.clone()))
            }
            _ => None,
        })
        .expect("expected live room_upsert state_patch");
    let (id_after_r1, _) = room_patch;
    let instance_id = id_after_r1.split('.').next().unwrap().to_owned();
    assert_eq!(instance_id.len(), 16);

    // 4. Live delivery event pushed over TCP mesh when peer B sends to sse-room-1.
    let bob_errors = Arc::new(Mutex::new(Vec::new()));
    let node_b = make_hermetic_node(coord_port, &bob_errors);
    node_b.init().await.unwrap();
    let bob_cwd = tmp_b.path().to_string_lossy().into_owned();
    let bob_agent = node_b
        .register_agent(&RegisterAgentInput {
            name: "sse-bob".to_owned(),
            harness: "test".to_owned(),
            cwd: bob_cwd.clone(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: vec!["peer".to_owned()],
        })
        .await
        .unwrap();
    let ctrl_b = ChatController::from_existing(
        node_b.clone(),
        CommsContext {
            agent_id: bob_agent.id.clone(),
            harness: "test".to_owned(),
            cwd: bob_cwd,
            pid: std::process::id(),
        },
    );
    wait_until(
        || async {
            ctrl_b
                .get_agents()
                .iter()
                .any(|a| a.id == ctrl_a.agent_id())
        },
        "bob sees alice agent",
    )
    .await;
    let b_room = node_b
        .create_room(
            "bob-sse-room",
            RoomType::Private,
            &bob_agent.id,
            "Bob SSE room",
        )
        .await
        .unwrap();
    let inv = ctrl_b.invite(&b_room.id, ctrl_a.agent_id()).await;
    assert!(!inv.is_error, "{}", inv.content);

    let deliv_frames = s1
        .collect_events_until_idle(Duration::from_millis(150))
        .await;
    let delivery_ev = deliv_frames
        .iter()
        .find_map(|f| match f {
            SseFrame::Event {
                id: Some(ev_id),
                data,
            } if data["kind"] == "delivery"
                && data["event"]["type"] == "room_invite"
                && data["event"]["room"] == b_room.id =>
            {
                Some((ev_id.clone(), data.clone()))
            }
            _ => None,
        })
        .expect("expected live room_invite delivery event on SSE");
    assert!(delivery_ev.0.starts_with(&format!("{instance_id}.")));

    drop(s1);
    wait_until(
        || async { handle.open_event_streams() == 0 },
        "s1 dropped cleanup",
    )
    .await;

    // 5. Disconnected room creation -> resume via Last-Event-ID header and via ?lastEventId query param.
    let cr2 = post_action(
        port,
        &json!({ "action": "create_room", "name": "sse-room-while-away", "type": "public" }),
        &[],
    )
    .await;
    assert_eq!(cr2.json()["isError"], false);

    let mut resumed_hdr =
        TestSseStream::connect(port, "/api/events", &[(LAST_EVENT_ID_HEADER, &id_after_r1)]).await;
    let replay_hdr = resumed_hdr
        .collect_events_until_idle(Duration::from_millis(120))
        .await;
    assert!(
        !replay_hdr.iter().any(|f| matches!(
            f,
            SseFrame::Event { data, .. } if data["kind"] == "state_sync"
        )),
        "valid resume must not send state_sync"
    );
    assert!(replay_hdr.iter().any(|f| matches!(
        f,
        SseFrame::Event { data, .. }
            if data["kind"] == "state_patch"
                && data["patch"]["type"] == "room_upsert"
                && data["patch"]["room"]["name"] == "sse-room-while-away"
    )));
    drop(resumed_hdr);

    let mut resumed_query =
        TestSseStream::connect(port, &format!("/api/events?lastEventId={id_after_r1}"), &[]).await;
    let replay_query = resumed_query
        .collect_events_until_idle(Duration::from_millis(120))
        .await;
    assert!(!replay_query.iter().any(|f| matches!(
        f,
        SseFrame::Event { data, .. } if data["kind"] == "state_sync"
    )));
    assert!(replay_query.iter().any(|f| matches!(
        f,
        SseFrame::Event { data, .. }
            if data["kind"] == "state_patch"
                && data["patch"]["type"] == "room_upsert"
                && data["patch"]["room"]["name"] == "sse-room-while-away"
    )));
    drop(resumed_query);

    // 6. Foreign instance, malformed ID, future seq, and retention-pruned ID fall back to state_sync.
    let future_id = format!("{instance_id}.999999");
    for fallback_id in ["0000000000000000.1", "malformed", future_id.as_str()] {
        let mut s =
            TestSseStream::connect(port, "/api/events", &[(LAST_EVENT_ID_HEADER, fallback_id)])
                .await;
        match s.next_frame(Duration::from_secs(2)).await.unwrap() {
            SseFrame::Event { id, data } => {
                assert!(id.is_none());
                assert_eq!(data["kind"], "state_sync", "fallback for {fallback_id}");
            }
            SseFrame::Keepalive => panic!("expected state_sync fallback for {fallback_id}"),
        }
        drop(s);
    }

    // Advance deterministic clock beyond 1000ms retention and emit a fresh event to prune older ones.
    clock_ms.store(20_000, Ordering::Release);
    let _ = post_action(
        port,
        &json!({ "action": "create_room", "name": "sse-room-pruner", "type": "public" }),
        &[],
    )
    .await;
    let mut s_pruned =
        TestSseStream::connect(port, "/api/events", &[(LAST_EVENT_ID_HEADER, &id_after_r1)]).await;
    match s_pruned.next_frame(Duration::from_secs(2)).await.unwrap() {
        SseFrame::Event { id, data } => {
            assert!(id.is_none());
            assert_eq!(data["kind"], "state_sync");
        }
        SseFrame::Keepalive => panic!("expected state_sync fallback after retention pruning"),
    }
    drop(s_pruned);

    // 7. Hosted origin pairing: /ws/hello -> ticket -> /api/events session -> actions -> secret rotation ends stream.
    let secret = handle.pairing().current().unwrap();
    let ticket = acquire_ticket_over_ws(port, &secret).await;

    let mut hosted_sse = TestSseStream::connect(
        port,
        "/api/events",
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (TICKET_HEADER, &ticket),
        ],
    )
    .await;
    assert_eq!(hosted_sse.status, 200);
    assert_eq!(
        hosted_sse.header("access-control-allow-origin"),
        Some(HOSTED_DASHBOARD_ORIGIN)
    );
    assert_eq!(
        hosted_sse.header("access-control-expose-headers"),
        Some(SESSION_HEADER)
    );
    let session_tok = hosted_sse
        .header(SESSION_HEADER)
        .expect("hosted stream must issue session header")
        .to_owned();
    assert!(!session_tok.is_empty());

    // Initial state_sync arrives on hosted stream too.
    assert!(matches!(
        hosted_sse.next_frame(Duration::from_secs(2)).await.unwrap(),
        SseFrame::Event { data, .. } if data["kind"] == "state_sync"
    ));

    // Hosted REST + action succeed with X-Agent-Comms-Session, rejected without it.
    let hosted_rooms = http_get(
        port,
        "/api/rooms",
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (SESSION_HEADER, &session_tok),
        ],
    )
    .await;
    assert_eq!(hosted_rooms.status, 200);

    let hosted_act = post_action(
        port,
        &json!({ "action": "list_rooms" }),
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (SESSION_HEADER, &session_tok),
        ],
    )
    .await;
    assert_eq!(hosted_act.status, 200);
    assert_eq!(hosted_act.json()["isError"], false);

    let unauth_act = post_action(
        port,
        &json!({ "action": "list_rooms" }),
        &[("Origin", HOSTED_DASHBOARD_ORIGIN)],
    )
    .await;
    assert_eq!(unauth_act.status, 403);

    // Rotate pairing secret -> active hosted stream ends cleanly and old session is rejected.
    let pairing_dir = tmp_a.path().join("data");
    rotate_pairing_secret(Some(&pairing_dir)).unwrap();
    wait_until(
        || async { !handle.sessions().check(Some(&session_tok)) },
        "session invalidated after pairing secret rotation",
    )
    .await;

    // Drain any keepalive buffered before close until EOF (None).
    let mut eof_seen = false;
    for _ in 0..8 {
        match hosted_sse.next_frame(Duration::from_secs(2)).await {
            None => {
                eof_seen = true;
                break;
            }
            Some(SseFrame::Keepalive) => continue,
            Some(other) => panic!("unexpected frame after rotation: {other:?}"),
        }
    }
    assert!(
        eof_seen,
        "hosted SSE stream must terminate on secret rotation"
    );

    let stale_session_act = post_action(
        port,
        &json!({ "action": "list_rooms" }),
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (SESSION_HEADER, &session_tok),
        ],
    )
    .await;
    assert_eq!(stale_session_act.status, 403);

    // 8. Open stream is torn down cleanly by handle.close().
    let mut s_close = TestSseStream::connect(port, "/api/events", &[]).await;
    assert!(matches!(
        s_close.next_frame(Duration::from_secs(2)).await.unwrap(),
        SseFrame::Event { .. }
    ));
    wait_until(
        || async { handle.open_event_streams() == 1 },
        "one open stream before close",
    )
    .await;

    ctrl_b.shutdown().await;
    node_b.shutdown().await;

    handle.close().await;
    let mut closed_eof = false;
    for _ in 0..8 {
        match s_close.next_frame(Duration::from_secs(2)).await {
            None => {
                closed_eof = true;
                break;
            }
            Some(SseFrame::Keepalive) => continue,
            Some(_) => continue,
        }
    }
    assert!(closed_eof, "open SSE stream must EOF on server close");
    assert_eq!(handle.open_event_streams(), 0);

    let bob_errs = bob_errors.lock().unwrap().clone();
    assert!(bob_errs.is_empty(), "unexpected bob errors: {bob_errs:?}");
}
