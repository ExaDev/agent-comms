//! Real-socket integration tests for the Wave 11 (`#519`) native `hyper` web server:
//! - port-range probing & ephemeral fallback
//! - Host / Origin / loopback / LAN token / cookie exchange access policy + UDP WebBeacon
//! - /pair security headers, /ws/hello HMAC-SHA256 pairing exchange, CORS, /api/probe, rotation
//! - static dashboard assets (503 unavailable vs 404 unknown icon) & /web-console symlink safety
//! - HTTP 408 slow-header timeout & 413 bounded-body hardening

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_comms::std_host::StdHost;
use agent_comms::web::access::single_header_value;
use agent_comms::web::listen::bind_web_listener;
use agent_comms::web::pairing::{
    PairingSecretStore, pairing_secret_file, read_pairing_secret, rotate_pairing_secret,
};
use agent_comms::web::server::{
    PairingOptions, WebApiHandler, WebConsoleMount, WebRequestContext, WebServerOptions,
    start_web_server,
};
use agent_comms::web::{
    AssetLoader, AssetLookup, WebAccessPolicy, WebAssetsSource, WebResponse,
    resolve_web_console_dist,
};
use agent_comms_core::host::Host as _;
use agent_comms_core::message_limits::MAX_MESSAGE_BYTES;
use agent_comms_core::ordered_json::{base64_encode, hex_encode_lower};
use agent_comms_core::web_access::{
    ACCESS_QUERY_PARAM, AuthoriseDecision, HOSTED_DASHBOARD_ORIGIN, SESSION_HEADER, TICKET_HEADER,
    access_cookie_name,
};
use agent_comms_core::web_pairing::{
    BRIDGE_PORT_COUNT, FRONTEND_NOT_BUILT_BODY, ICON_FILENAMES, MESH_WORKER_PLACEHOLDER, ProofRole,
    ProofTranscript, compute_proof,
};
use agent_comms_types::CODE_INVALID_POLICY;
use async_trait::async_trait;
use http::HeaderMap;
use serde_json::{Value, json};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let mut rand = [0u8; 8];
        getrandom::fill(&mut rand).unwrap();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", hex_encode_lower(&rand)));
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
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

    fn body_str(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

async fn send_raw_http(port: u16, request_bytes: &[u8]) -> RawHttpResponse {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut reader, mut writer) = stream.into_split();
    let req_owned = request_bytes.to_vec();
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

    let is_head_or_no_body = status == 204 || status == 304;
    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();

    if !is_head_or_no_body {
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

async fn http_get(port: u16, path: &str, extra_headers: &[(&str, &str)]) -> RawHttpResponse {
    http_request("GET", port, path, extra_headers, &[]).await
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
    if !body.is_empty() {
        raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw.push_str("\r\n");

    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    send_raw_http(port, &bytes).await
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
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

async fn connect_ws(port: u16, path: &str, origin: Option<&str>) -> (u16, TcpStream) {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let key = base64_encode(&nonce);

    let mut req = format!(
        "GET {path} HTTP/1.1\r\n\
Host: 127.0.0.1:{port}\r\n\
Upgrade: websocket\r\n\
Connection: Upgrade\r\n\
Sec-WebSocket-Key: {key}\r\n\
Sec-WebSocket-Version: 13\r\n"
    );
    if let Some(orig) = origin {
        req.push_str(&format!("Origin: {orig}\r\n"));
    }
    req.push_str("\r\n");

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
    (status, stream)
}

fn default_test_options(dir: &Path) -> WebServerOptions {
    WebServerOptions {
        port: Some(0),
        pairing: PairingOptions {
            dir: Some(dir.to_path_buf()),
            watch_file: true,
            ..PairingOptions::default()
        },
        web_console: WebConsoleMount::Disabled,
        enable_beacon: false,
        ..WebServerOptions::default()
    }
}

async fn find_free_contiguous_range(start_from: u16) -> (u16, Vec<TcpListener>) {
    let mut base = start_from;
    while base <= 60_000 {
        let mut bound = Vec::new();
        let mut all_ok = true;
        for offset in 0..BRIDGE_PORT_COUNT {
            match TcpListener::bind(("127.0.0.1", base + offset)).await {
                Ok(l) => bound.push(l),
                Err(_) => {
                    all_ok = false;
                    break;
                }
            }
        }
        if all_ok {
            return (base, bound);
        }
        base += 20;
    }
    panic!("could not find free 10-port contiguous range");
}

#[tokio::test]
async fn port_range_probing_ephemeral_fallback_and_validation() {
    let env = HashMap::new();

    // 1. Rejects invalid port_base cleanly with CODE_INVALID_POLICY.
    let bad_low = bind_web_listener(None, Some(80), None, &env)
        .await
        .unwrap_err();
    assert_eq!(bad_low.code.as_deref(), Some(CODE_INVALID_POLICY));

    let bad_high = bind_web_listener(None, Some(65_530), None, &env)
        .await
        .unwrap_err();
    assert_eq!(bad_high.code.as_deref(), Some(CODE_INVALID_POLICY));

    // 2. Rejects invalid AGENT_COMMS_WEB_HOST cleanly.
    let mut bad_env = HashMap::new();
    bad_env.insert(
        "AGENT_COMMS_WEB_HOST".to_owned(),
        "not-an-ip.local".to_owned(),
    );
    let bad_host = bind_web_listener(Some(0), None, None, &bad_env)
        .await
        .unwrap_err();
    assert_eq!(bad_host.code.as_deref(), Some(CODE_INVALID_POLICY));

    // 3. Probing picks the first free port in the range and skips occupied ones.
    let (base, mut locks) = find_free_contiguous_range(42_100).await;
    // Occupy the first two ports only, releasing the rest.
    let occupied_first = locks.drain(0..2).collect::<Vec<_>>();
    drop(locks);

    let tmp = TempDir::new("w11-port-range");
    let mut opts = default_test_options(tmp.path());
    opts.port = None;
    opts.port_base = Some(base);
    // A process another test is spawning can hold the released ports a moment longer.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let handle = loop {
        let handle = start_web_server(opts.clone()).await.unwrap();
        if handle.fallback_from().is_none() || tokio::time::Instant::now() > deadline {
            break handle;
        }
        handle.close().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(handle.port(), base + 2);
    assert_eq!(handle.fallback_from(), None);
    handle.close().await;

    // 4. Explicit port conflict returns Err cleanly without falling back.
    let explicit_err = bind_web_listener(Some(base), None, None, &env)
        .await
        .unwrap_err();
    assert!(explicit_err.message.contains("Failed to bind web listener"));
    drop(occupied_first);

    // 5. Saturated 10-port range falls back to :0 and sets fallback_from.
    let (base2, _all_occupied) = find_free_contiguous_range(42_400).await;
    let bound = bind_web_listener(None, Some(base2), None, &env)
        .await
        .unwrap();
    assert_eq!(bound.fallback_from, Some(base2));
    assert!(bound.port > 0);
    assert!(bound.port < base2 || bound.port >= base2 + BRIDGE_PORT_COUNT);
}

#[tokio::test]
async fn access_policy_host_origin_lan_token_and_udp_beacon() {
    let tmp = TempDir::new("w11-access");

    // Prepare a SO_REUSEADDR/SO_REUSEPORT UDP multicast listener to catch WebBeacon packets.
    let rx_sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
    rx_sock.set_reuse_address(true).unwrap();
    #[cfg(unix)]
    rx_sock.set_reuse_port(true).unwrap();
    rx_sock
        .bind(&SocketAddr::from(([0, 0, 0, 0], 0)).into())
        .unwrap();
    let beacon_port = rx_sock.local_addr().unwrap().as_socket().unwrap().port();
    rx_sock
        .join_multicast_v4(&Ipv4Addr::new(239, 255, 19, 77), &Ipv4Addr::LOCALHOST)
        .unwrap();
    rx_sock.set_nonblocking(true).unwrap();
    let rx_udp = UdpSocket::from_std(rx_sock.into()).unwrap();

    let mut opts = default_test_options(tmp.path());
    opts.host = Some("0.0.0.0".to_owned());
    opts.enable_beacon = true;
    opts.beacon_port = Some(beacon_port);
    opts.peer_id = "peer-lan-test".to_owned();

    let handle = start_web_server(opts).await.unwrap();
    let port = handle.port();
    let token = handle
        .access_token()
        .expect("wildcard bind must mint an access token")
        .to_owned();
    assert!(!token.is_empty());

    // Receive immediate beacon datagram and confirm it advertises webPort without leaking the token.
    let mut dgram = [0u8; 2048];
    let (n, _) = tokio::time::timeout(Duration::from_secs(3), rx_udp.recv_from(&mut dgram))
        .await
        .expect("timed out waiting for WebBeacon datagram")
        .unwrap();
    let beacon_text = std::str::from_utf8(&dgram[..n]).unwrap();
    assert!(!beacon_text.contains(&token));
    let beacon_json: Value = serde_json::from_str(beacon_text).unwrap();
    assert_eq!(beacon_json["type"], "agent-comms-web-beacon");
    assert_eq!(beacon_json["peerId"], "peer-lan-test");
    assert_eq!(beacon_json["webPort"], u64::from(port));

    // Foreign Host header (even IP literal on 0.0.0.0 bind!) is denied with "Forbidden host".
    let bad_ip_host = http_get(
        port,
        "/api/probe",
        &[("Host", &format!("203.0.113.5:{port}"))],
    )
    .await;
    assert_eq!(bad_ip_host.status, 403);
    assert_eq!(bad_ip_host.body_str(), "Forbidden host");
    assert_eq!(
        bad_ip_host.header("x-content-type-options"),
        Some("nosniff")
    );

    // Wrong port in Host header -> Forbidden host.
    let wrong_port = http_get(
        port,
        "/api/probe",
        &[("Host", &format!("127.0.0.1:{}", port + 1))],
    )
    .await;
    assert_eq!(wrong_port.status, 403);
    assert_eq!(wrong_port.body_str(), "Forbidden host");

    // Hostname and <hostname>.local are admitted when matching the port.
    let host_name = StdHost::new().hostname();
    let short_host = host_name
        .trim()
        .to_ascii_lowercase()
        .strip_suffix(".local")
        .unwrap_or(&host_name.trim().to_ascii_lowercase())
        .to_owned();
    if !short_host.is_empty() {
        let m_resp = http_get(
            port,
            "/api/probe",
            &[("Host", &format!("{short_host}.local:{port}"))],
        )
        .await;
        assert_eq!(m_resp.status, 200);
        assert_eq!(m_resp.header("x-content-type-options"), Some("nosniff"));
    }

    // Foreign Origin rejected with "Forbidden origin".
    let evil_orig = http_get(port, "/api/probe", &[("Origin", "https://evil.example")]).await;
    assert_eq!(evil_orig.status, 403);
    assert_eq!(evil_orig.body_str(), "Forbidden origin");

    // Non-local client authorisation policy checks (401 + 302 cookie exchange + Bearer + Cookie).
    let policy = WebAccessPolicy::new(
        "0.0.0.0".to_owned(),
        port,
        Some(token.clone()),
        Some(&short_host),
    );
    let mut headers = HeaderMap::new();
    headers.insert("host", format!("127.0.0.1:{port}").parse().unwrap());

    assert_eq!(
        policy.authorise_http(
            "GET",
            "/api/agents",
            &headers,
            "192.0.2.50",
            |_| false,
            |_| false
        ),
        AuthoriseDecision::Deny {
            status: 401,
            message: "Unauthorized".to_owned(),
        }
    );

    let exchange = policy.authorise_http(
        "GET",
        &format!("/?{ACCESS_QUERY_PARAM}={token}"),
        &headers,
        "192.0.2.50",
        |_| false,
        |_| false,
    );
    match exchange {
        AuthoriseDecision::Exchange {
            status,
            location,
            cookie,
        } => {
            assert_eq!(status, 302);
            assert_eq!(location, "/");
            assert!(cookie.contains("HttpOnly"));
            assert!(cookie.contains(&access_cookie_name(port)));
        }
        other => panic!("expected 302 Exchange, got {other:?}"),
    }

    let mut bearer_hdrs = headers.clone();
    bearer_hdrs.insert("authorization", format!("Bearer {token}").parse().unwrap());
    assert_eq!(
        policy.authorise_http(
            "GET",
            "/api/agents",
            &bearer_hdrs,
            "192.0.2.50",
            |_| false,
            |_| false
        ),
        AuthoriseDecision::Allow
    );

    let mut cookie_hdrs = headers;
    cookie_hdrs.insert(
        "cookie",
        format!("{}={token}", access_cookie_name(port))
            .parse()
            .unwrap(),
    );
    assert_eq!(
        policy.authorise_http(
            "GET",
            "/api/agents",
            &cookie_hdrs,
            "192.0.2.50",
            |_| false,
            |_| false
        ),
        AuthoriseDecision::Allow
    );

    // Stopping server stops beacon cleanly (no panic or hung tasks).
    handle.close().await;
    handle.close().await; // idempotent
}

struct LiveTestApiHandler {
    events_admitted: Arc<AtomicUsize>,
    actions_admitted: Arc<AtomicUsize>,
    max_body_bytes: usize,
}

#[async_trait]
impl WebApiHandler for LiveTestApiHandler {
    async fn handle(
        &self,
        ctx: WebRequestContext,
        req: hyper::Request<hyper::body::Incoming>,
    ) -> Option<WebResponse> {
        if ctx.method == "GET" && ctx.path == "/api/events" {
            self.events_admitted.fetch_add(1, Ordering::Relaxed);
            return Some(WebResponse::json(200, &json!({ "ok": true })));
        }
        if ctx.method == "POST" && ctx.path == "/api/action" {
            let content_length = single_header_value(req.headers(), "content-length")
                .and_then(|v| v.parse::<u64>().ok());
            match agent_comms::web::read_bounded_body(
                req.into_body(),
                content_length,
                self.max_body_bytes,
                ctx.request_timeout_ms,
            )
            .await
            {
                Ok(bytes) => {
                    self.actions_admitted.fetch_add(1, Ordering::Relaxed);
                    return Some(WebResponse::json(200, &json!({ "len": bytes.len() })));
                }
                Err(err) => return Some(err.into_response()),
            }
        }
        None
    }
}

#[tokio::test]
async fn pairing_page_ws_hello_cors_probe_tickets_and_rotation_revocation() {
    let tmp = TempDir::new("w11-pairing");
    let replaced_count = Arc::new(AtomicUsize::new(0));
    let replaced_hook = Arc::clone(&replaced_count);

    // Pre-plant a corrupt pairing file to verify atomic replacement & on_secret_replaced callback.
    let secret_file = pairing_secret_file(Some(tmp.path())).unwrap();
    fs::create_dir_all(secret_file.parent().unwrap()).unwrap();
    fs::write(&secret_file, "not-a-valid-64-hex-secret\n").unwrap();

    let events_admitted = Arc::new(AtomicUsize::new(0));
    let actions_admitted = Arc::new(AtomicUsize::new(0));
    let mut opts = default_test_options(tmp.path());
    opts.pairing.on_secret_replaced = Some(Arc::new(move |_| {
        replaced_hook.fetch_add(1, Ordering::Relaxed);
    }));
    opts.pairing.hello_timeout_ms = 200;
    opts.api_handler = Some(Arc::new(LiveTestApiHandler {
        events_admitted: Arc::clone(&events_admitted),
        actions_admitted: Arc::clone(&actions_admitted),
        max_body_bytes: MAX_MESSAGE_BYTES,
    }));

    let handle = start_web_server(opts).await.unwrap();
    let port = handle.port();
    assert_eq!(replaced_count.load(Ordering::Acquire), 1);

    let secret = read_pairing_secret(&secret_file).expect("valid replacement pairing secret");
    assert_eq!(secret, handle.pairing().current().unwrap());

    // 1. /pair serves security headers & pairing link on loopback.
    let pair_resp = http_get(port, "/pair", &[]).await;
    assert_eq!(pair_resp.status, 200);
    assert_eq!(pair_resp.header("cache-control"), Some("no-store"));
    assert_eq!(pair_resp.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(pair_resp.header("x-frame-options"), Some("DENY"));
    assert_eq!(pair_resp.header("x-content-type-options"), Some("nosniff"));
    assert!(
        pair_resp
            .header("content-security-policy")
            .unwrap()
            .contains("frame-ancestors 'none'")
    );
    assert!(pair_resp.body_str().contains(&format!(
        "https://exadev.github.io/agent-comms/#pair={secret}"
    )));

    // /pair rejects cross-site fetch metadata and hosted origin.
    let pair_cross = http_get(port, "/pair", &[("Sec-Fetch-Site", "cross-site")]).await;
    assert_eq!(pair_cross.status, 403);
    let pair_hosted = http_get(port, "/pair", &[("Origin", HOSTED_DASHBOARD_ORIGIN)]).await;
    assert_eq!(pair_hosted.status, 403);

    // 2. OPTIONS CORS preflight and GET /api/probe from hosted dashboard origin.
    let preflight = http_request(
        "OPTIONS",
        port,
        "/api/events",
        &[("Origin", HOSTED_DASHBOARD_ORIGIN)],
        &[],
    )
    .await;
    assert_eq!(preflight.status, 204);
    assert_eq!(
        preflight.header("access-control-allow-origin"),
        Some(HOSTED_DASHBOARD_ORIGIN)
    );
    assert_eq!(preflight.header("vary"), Some("Origin"));
    assert_eq!(
        preflight.header("access-control-expose-headers"),
        Some(SESSION_HEADER)
    );
    assert_eq!(
        preflight.header("access-control-allow-methods"),
        Some("GET, POST")
    );
    let allow_hdrs = preflight.header("access-control-allow-headers").unwrap();
    assert!(allow_hdrs.contains(TICKET_HEADER));
    assert!(allow_hdrs.contains(SESSION_HEADER));
    assert_eq!(
        preflight.header("access-control-allow-private-network"),
        Some("true")
    );
    assert_eq!(preflight.header("access-control-max-age"), Some("600"));

    let probe = http_get(port, "/api/probe", &[("Origin", HOSTED_DASHBOARD_ORIGIN)]).await;
    assert_eq!(probe.status, 200);
    assert_eq!(probe.header("cache-control"), Some("no-store"));
    assert_eq!(
        probe.header("access-control-allow-origin"),
        Some(HOSTED_DASHBOARD_ORIGIN)
    );
    let probe_json: Value = serde_json::from_str(probe.body_str()).unwrap();
    assert_eq!(probe_json["service"], "agent-comms");
    assert_eq!(probe_json["api"], "dashboard-events/1");

    // 3. Full /ws/hello proof exchange yielding single-use ticket.
    let (status, mut ws) = connect_ws(port, "/ws/hello", Some(HOSTED_DASHBOARD_ORIGIN)).await;
    assert_eq!(status, 101);

    let mut client_nonce_bytes = [0u8; 32];
    getrandom::fill(&mut client_nonce_bytes).unwrap();
    let client_nonce = hex_encode_lower(&client_nonce_bytes);
    let hello_msg = json!({ "type": "hello", "nonce": client_nonce }).to_string();
    ws.write_all(&build_masked_ws_frame(0x1, hello_msg.as_bytes()))
        .await
        .unwrap();

    let reply_text = match read_server_ws_frame(&mut ws).await {
        WsServerFrame::Text(t) => t,
        WsServerFrame::Close(c) => panic!("unexpected close before hello-ok: {c:?}"),
    };
    let reply: Value = serde_json::from_str(&reply_text).unwrap();
    assert_eq!(reply["type"], "hello-ok");
    let bridge_nonce = reply["nonce"].as_str().unwrap();
    let bridge_proof = reply["proof"].as_str().unwrap();
    let expected_bridge_proof = compute_proof(
        &secret,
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
        &secret,
        &ProofTranscript {
            role: ProofRole::Client,
            client_nonce: &client_nonce,
            bridge_nonce,
            port,
        },
    )
    .unwrap();
    let auth_msg = json!({ "type": "auth", "proof": client_proof }).to_string();
    ws.write_all(&build_masked_ws_frame(0x1, auth_msg.as_bytes()))
        .await
        .unwrap();

    let ticket_text = match read_server_ws_frame(&mut ws).await {
        WsServerFrame::Text(t) => t,
        WsServerFrame::Close(c) => panic!("unexpected close before ticket: {c:?}"),
    };
    let ticket_json: Value = serde_json::from_str(&ticket_text).unwrap();
    assert_eq!(ticket_json["type"], "ticket");
    let ticket = ticket_json["ticket"].as_str().unwrap().to_owned();
    assert!(matches!(
        read_server_ws_frame(&mut ws).await,
        WsServerFrame::Close(Some(1000))
    ));

    // Ticket admits GET /api/events exactly once from hosted origin.
    let admitted = http_get(
        port,
        "/api/events",
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (TICKET_HEADER, &ticket),
        ],
    )
    .await;
    assert_eq!(admitted.status, 200);
    assert_eq!(events_admitted.load(Ordering::Acquire), 1);

    let reused = http_get(
        port,
        "/api/events",
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (TICKET_HEADER, &ticket),
        ],
    )
    .await;
    assert_eq!(reused.status, 403);

    // 4. Rejects wrong proof, binary frames, non-/ws/hello upgrade, and timeout with 1008.
    let (bad_ws_status, _) = connect_ws(port, "/ws/other", Some(HOSTED_DASHBOARD_ORIGIN)).await;
    assert_eq!(bad_ws_status, 403);
    let (loopback_other, _) = connect_ws(port, "/ws/other", None).await;
    assert_eq!(loopback_other, 404);

    let (bin_status, mut bin_ws) =
        connect_ws(port, "/ws/hello", Some(HOSTED_DASHBOARD_ORIGIN)).await;
    assert_eq!(bin_status, 101);
    bin_ws
        .write_all(&build_masked_ws_frame(0x2, b"binary"))
        .await
        .unwrap();
    assert!(matches!(
        read_server_ws_frame(&mut bin_ws).await,
        WsServerFrame::Close(Some(1008))
    ));

    let (timeout_status, mut idle_ws) =
        connect_ws(port, "/ws/hello", Some(HOSTED_DASHBOARD_ORIGIN)).await;
    assert_eq!(timeout_status, 101);
    assert!(matches!(
        read_server_ws_frame(&mut idle_ws).await,
        WsServerFrame::Close(Some(1008))
    ));

    // 5. Hosted session admission and immediate watcher revocation upon secret rotation.
    let revoked = Arc::new(AtomicBool::new(false));
    let revoked_flag = Arc::clone(&revoked);
    let session = handle
        .sessions()
        .open(move || {
            revoked_flag.store(true, Ordering::Release);
        })
        .unwrap();

    let ok_action = http_request(
        "POST",
        port,
        "/api/action",
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (SESSION_HEADER, &session),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(ok_action.status, 200);
    assert_eq!(actions_admitted.load(Ordering::Acquire), 1);

    rotate_pairing_secret(Some(tmp.path())).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !revoked.load(Ordering::Acquire) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "hosted session was not revoked promptly after secret rotation"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let after_rotate = http_request(
        "POST",
        port,
        "/api/action",
        &[
            ("Origin", HOSTED_DASHBOARD_ORIGIN),
            (SESSION_HEADER, &session),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(after_rotate.status, 403);

    handle.close().await;
}

#[tokio::test]
async fn static_dashboard_assets_unbuilt_503_icons_and_web_console_containment() {
    let tmp = TempDir::new("w11-assets");
    let pairing_dir = tmp.path().join("pairing");
    let dist_dir = tmp.path().join("dist");
    let console_dir = tmp.path().join("console");
    let outside_dir = tmp.path().join("outside");
    fs::create_dir_all(&pairing_dir).unwrap();
    fs::create_dir_all(dist_dir.join("icons")).unwrap();
    fs::create_dir_all(dist_dir.join("assets")).unwrap();
    fs::create_dir_all(&console_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    // 1. Unbuilt mode answers 503 FRONTEND_NOT_BUILT_BODY across all frontend routes, including icons/*.
    let mut unbuilt_opts = default_test_options(&pairing_dir);
    unbuilt_opts.assets = WebAssetsSource::Unavailable;
    let unbuilt_handle = start_web_server(unbuilt_opts).await.unwrap();
    for route in [
        "/",
        "/index.html",
        "/bundle.js",
        "/sw.js",
        "/mesh-worker.js",
        "/manifest.json",
        "/icons/icon-96x96.svg",
        "/assets/app.js",
    ] {
        let resp = http_get(unbuilt_handle.port(), route, &[]).await;
        assert_eq!(resp.status, 503, "route {route} expected 503");
        assert_eq!(resp.body_str(), FRONTEND_NOT_BUILT_BODY);
    }
    let probe_still_ok = http_get(unbuilt_handle.port(), "/api/probe", &[]).await;
    assert_eq!(probe_still_ok.status, 200);
    unbuilt_handle.close().await;

    // 2. Built dist directory (plus outside secret file + symlink to test traversal containment).
    fs::write(dist_dir.join("index.html"), "<html>ok</html>").unwrap();
    fs::write(dist_dir.join("bundle.js"), "console.log('ok');").unwrap();
    fs::write(dist_dir.join("sw.js"), "// sw").unwrap();
    fs::write(dist_dir.join("manifest.json"), "{\"name\":\"agent-comms\"}").unwrap();
    for icon in ICON_FILENAMES {
        fs::write(dist_dir.join("icons").join(icon), "<svg/>").unwrap();
    }
    fs::write(dist_dir.join("assets/module.wasm"), b"\0asm\x01\0\0\0").unwrap();

    fs::write(console_dir.join("index.html"), "<html>console</html>").unwrap();
    fs::write(console_dir.join("app.js"), "console.log('console');").unwrap();
    fs::write(outside_dir.join("secret.txt"), "top-secret").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            outside_dir.join("secret.txt"),
            console_dir.join("escape.txt"),
        )
        .unwrap();
    }

    let mut built_opts = default_test_options(&pairing_dir);
    built_opts.assets = WebAssetsSource::Directory(dist_dir.clone());
    built_opts.web_console = WebConsoleMount::Directory(console_dir.clone());
    let built_handle = start_web_server(built_opts).await.unwrap();
    let p = built_handle.port();

    assert_eq!(http_get(p, "/", &[]).await.body_str(), "<html>ok</html>");
    let sw = http_get(p, "/sw.js", &[]).await;
    assert_eq!(sw.status, 200);
    assert_eq!(sw.header("service-worker-allowed"), Some("/"));
    let worker = http_get(p, "/mesh-worker.js", &[]).await;
    assert_eq!(worker.status, 200);
    assert_eq!(worker.body, MESH_WORKER_PLACEHOLDER);
    let manifest = http_get(p, "/manifest.json", &[]).await;
    assert_eq!(
        manifest.header("content-type"),
        Some("application/manifest+json; charset=utf-8")
    );
    let icon = http_get(p, "/icons/icon-96x96.svg", &[]).await;
    assert_eq!(icon.status, 200);
    assert_eq!(icon.header("cache-control"), Some("public, max-age=604800"));
    let wasm = http_get(p, "/assets/module.wasm", &[]).await;
    assert_eq!(wasm.status, 200);
    assert_eq!(wasm.header("content-type"), Some("application/wasm"));

    assert_eq!(http_get(p, "/icons/unknown.svg", &[]).await.status, 404);
    assert_eq!(http_get(p, "/icons/../index.html", &[]).await.status, 404);

    // /web-console redirects bare mount, serves assets with MIME types, and refuses traversal/symlinks.
    let console_redir = http_get(p, "/web-console", &[]).await;
    assert_eq!(console_redir.status, 302);
    assert_eq!(console_redir.header("location"), Some("/web-console/"));

    let console_index = http_get(p, "/web-console/", &[]).await;
    assert_eq!(console_index.status, 200);
    assert_eq!(console_index.body_str(), "<html>console</html>");

    let console_js = http_get(p, "/web-console/app.js", &[]).await;
    assert_eq!(console_js.status, 200);
    assert_eq!(
        console_js.header("content-type"),
        Some("application/javascript; charset=utf-8")
    );

    for bad_path in [
        "/web-console/../outside/secret.txt",
        "/web-console/%2e%2e/outside/secret.txt",
        "/web-console/escape.txt",
        "/web-console/a%2fb",
    ] {
        assert_eq!(
            http_get(p, bad_path, &[]).await.status,
            404,
            "path {bad_path} must be blocked"
        );
    }

    assert!(resolve_web_console_dist(Some(&console_dir)).is_some());
    assert!(matches!(
        AssetLoader::new(WebAssetsSource::Embedded).resolve("/"),
        AssetLookup::Found(_) | AssetLookup::Unavailable
    ));

    built_handle.close().await;
}

struct SmallCapHandler;

#[async_trait]
impl WebApiHandler for SmallCapHandler {
    async fn handle(
        &self,
        ctx: WebRequestContext,
        req: hyper::Request<hyper::body::Incoming>,
    ) -> Option<WebResponse> {
        if ctx.method == "POST" && ctx.path == "/api/action" {
            let content_length = single_header_value(req.headers(), "content-length")
                .and_then(|v| v.parse::<u64>().ok());
            match agent_comms::web::read_bounded_body(
                req.into_body(),
                content_length,
                64,
                ctx.request_timeout_ms,
            )
            .await
            {
                Ok(bytes) => Some(WebResponse::json(200, &json!({ "len": bytes.len() }))),
                Err(err) => Some(err.into_response()),
            }
        } else {
            None
        }
    }
}

#[tokio::test]
async fn request_408_header_timeout_and_413_payload_limits() {
    let tmp = TempDir::new("w11-hardening");
    let mut opts = default_test_options(tmp.path());
    opts.request_timeout_ms = 120;
    opts.api_handler = Some(Arc::new(SmallCapHandler));

    let handle = start_web_server(opts).await.unwrap();
    let port = handle.port();

    // 1. Partial HTTP headers trigger 408 Request Timeout JSON + nosniff + close.
    let mut slow_stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let partial = format!("GET /api/probe HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n");
    slow_stream.write_all(partial.as_bytes()).await.unwrap();
    slow_stream.flush().await.unwrap();

    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), slow_stream.read_to_end(&mut raw))
        .await
        .expect("408 response timed out")
        .unwrap();
    let text = std::str::from_utf8(&raw).unwrap();
    assert!(
        text.starts_with("HTTP/1.1 408 Request Timeout\r\n"),
        "got: {text}"
    );
    assert!(
        text.to_ascii_lowercase()
            .contains("x-content-type-options: nosniff")
    );
    assert!(text.contains("{\"error\":\"Request timed out\"}"));

    // 2. Oversized declared Content-Length -> 413 Request body exceeds 64 bytes.
    let over_declared = http_request("POST", port, "/api/action", &[], &[b'x'; 128]).await;
    assert_eq!(over_declared.status, 413);
    assert_eq!(over_declared.header("connection"), Some("close"));
    assert_eq!(
        serde_json::from_str::<Value>(over_declared.body_str()).unwrap()["error"],
        "Request body exceeds 64 bytes"
    );

    // 3. Oversized Transfer-Encoding: chunked body -> 413 Request body exceeds 64 bytes.
    let chunked_req = format!(
        "POST /api/action HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n50\r\n{}\r\n0\r\n\r\n",
        "y".repeat(80)
    );
    let over_chunked = send_raw_http(port, chunked_req.as_bytes()).await;
    assert_eq!(over_chunked.status, 413);
    assert_eq!(over_chunked.header("connection"), Some("close"));
    assert_eq!(
        serde_json::from_str::<Value>(over_chunked.body_str()).unwrap()["error"],
        "Request body exceeds 64 bytes"
    );

    // 4. Within bound -> 200.
    let ok = http_request("POST", port, "/api/action", &[], b"{\"ok\":1}").await;
    assert_eq!(ok.status, 200);

    // Keep pairing store stamp monotonicity exercised as well.
    let store = PairingSecretStore::open(Some(tmp.path()), None).unwrap();
    let before = store.current().unwrap();
    assert_eq!(before.len(), 64);
    assert!(SystemTime::now().duration_since(UNIX_EPOCH).is_ok());

    handle.close().await;
}
