//! Sans-IO pairing protocol, hosted-dashboard secret/ticket/session state machines,
//! bridge port-range validation, and static asset metadata (`#519`).
//!
//! Pure domain logic shared with `agent-comms`'s native HTTP/WebSocket server:
//! random bytes, monotonic/wall timestamps, and file I/O are injected by the caller.

use std::collections::HashMap;
use std::fmt;

use hmac::{Hmac, KeyInit as MacKeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;

use agent_comms_types::CommsError;
use agent_comms_types::errors::CODE_INVALID_POLICY;

use crate::account_ledger_crypto::constant_time_eq;
use crate::ordered_json::hex_encode_lower;
use crate::web_access::HOSTED_DASHBOARD_ORIGIN;

type HmacSha256 = Hmac<Sha256>;

/// First TCP port of the range a bridge's web server binds and the dashboard probes.
pub const BRIDGE_PORT_BASE: u16 = 19_877;
/// Number of consecutive TCP ports tried from the base before falling back to an OS port.
pub const BRIDGE_PORT_COUNT: u16 = 10;
/// Lowest unprivileged TCP port permitted as a bridge port base.
pub const LOWEST_UNPRIVILEGED_PORT: u16 = 1_024;
/// Highest valid TCP port.
pub const HIGHEST_PORT: u16 = 65_535;
/// Default wait (in milliseconds) per port during a hosted dashboard probe.
pub const BRIDGE_PROBE_TIMEOUT_MS: u64 = 1_000;

/// HTTP path where the bridge serves its loopback-only pairing page.
pub const PAIRING_PAGE_PATH: &str = "/pair";
/// Fragment parameter carrying the pairing secret from the pairing page to the hosted dashboard.
pub const PAIRING_FRAGMENT_PARAM: &str = "pair";
/// Hosted GitHub Pages dashboard URL.
pub const HOSTED_DASHBOARD_URL: &str = "https://exadev.github.io/agent-comms/";

/// Random byte count in a pairing secret (256 bits / 64 lower-case hex characters).
pub const PAIRING_SECRET_BYTES: usize = 32;
/// Random byte count in a nonce, ticket, or session token (256 bits / 64 lower-case hex chars).
pub const NONCE_BYTES: usize = 32;
/// Expected hex character length of a 32-byte secret, nonce, ticket, session, or proof.
pub const HEX_32_LEN: usize = 64;

/// How long an issued single-use ticket remains valid to open an event stream (ms).
pub const TICKET_LIFETIME_MS: u64 = 10_000;
/// Maximum number of unclaimed tickets held in flight simultaneously.
pub const MAX_PENDING_TICKETS: usize = 16;
/// Maximum lifetime of one `/ws/hello` pairing handshake socket (ms).
pub const HELLO_TIMEOUT_MS: u64 = 5_000;
/// Maximum concurrent `/ws/hello` pairing sockets.
pub const MAX_HELLO_SOCKETS: usize = 16;
/// Maximum inbound WebSocket frame/message size on `/ws/hello`.
pub const MAX_HELLO_MESSAGE_BYTES: usize = 1_024;
/// Fallback poll interval checking hosted sessions against secret rotations (ms).
pub const ROTATION_SWEEP_MS: u64 = 1_000;

/// Service name returned by `GET /api/probe`.
pub const PROBE_IDENTITY_SERVICE: &str = "agent-comms";
/// API identifier returned by `GET /api/probe`.
pub const PROBE_IDENTITY_API: &str = "dashboard-events/1";

/// Body served with `503 Service Unavailable` on frontend routes when the bundle was not built.
pub const FRONTEND_NOT_BUILT_BODY: &str = "The web frontend is not built. A git checkout does not include the build output; install the npm package, or run `pnpm build:frontend` in a checkout with its development dependencies installed.";

/// Placeholder returned for `/mesh-worker.js` when a build omitted `mesh-worker.js`.
pub const MESH_WORKER_PLACEHOLDER: &[u8] = b"/* mesh-worker not built */";

/// Fixed PWA icon filenames included in every complete frontend build.
pub const ICON_FILENAMES: &[&str] = &["icon-96x96.svg", "icon-192x192.svg", "icon-512x512.svg"];

/// Headers sent on the `/pair` page response so it cannot be framed, cached, or leaked via Referer.
pub const PAIRING_PAGE_HEADERS: &[(&str, &str)] = &[
    ("Content-Type", "text/html; charset=utf-8"),
    ("Cache-Control", "no-store"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Frame-Options", "DENY"),
    (
        "Content-Security-Policy",
        "default-src 'none'; style-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    ),
];

/// Returns `true` when `value` is exactly 64 lower-case hexadecimal digits.
#[must_use]
pub fn is_hex_32(value: &str) -> bool {
    value.len() == HEX_32_LEN
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Decodes a 64-char lower-case hex string into 32 raw bytes.
#[must_use]
pub fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if !is_hex_32(hex) {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Returns the 10 consecutive TCP ports starting at `base` (default [`BRIDGE_PORT_BASE`]).
///
/// # Errors
///
/// Returns [`CommsError`] (`INVALID_POLICY`) when `base < 1024` or the range would exceed `65535`.
pub fn bridge_port_range(base: Option<u16>) -> Result<Vec<u16>, CommsError> {
    let start = base.unwrap_or(BRIDGE_PORT_BASE);
    let end = u32::from(start) + u32::from(BRIDGE_PORT_COUNT) - 1;
    if start < LOWEST_UNPRIVILEGED_PORT || end > u32::from(HIGHEST_PORT) {
        return Err(CommsError::new(
            format!(
                "Bridge port base {start} is not an integer whose {BRIDGE_PORT_COUNT} ports all lie in {LOWEST_UNPRIVILEGED_PORT} to {HIGHEST_PORT}"
            ),
            CODE_INVALID_POLICY,
        ));
    }
    Ok((0..BRIDGE_PORT_COUNT)
        .map(|offset| start + offset)
        .collect())
}

/// Base loopback HTTP URL of a bridge on `port`.
#[must_use]
pub fn bridge_base_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// Loopback probe URL of a bridge on `port`.
#[must_use]
pub fn bridge_probe_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/api/probe")
}

/// Loopback pairing page URL of a bridge on `port`.
#[must_use]
pub fn bridge_pairing_page_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{PAIRING_PAGE_PATH}")
}

/// Which side of the `/ws/hello` challenge-response exchange produced an HMAC proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofRole {
    Bridge,
    Client,
}

impl ProofRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bridge => "bridge",
            Self::Client => "client",
        }
    }
}

impl fmt::Display for ProofRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parameters signed in each `/ws/hello` HMAC-SHA256 proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProofTranscript<'a> {
    pub role: ProofRole,
    pub client_nonce: &'a str,
    pub bridge_nonce: &'a str,
    pub port: u16,
}

/// Canonical NUL-delimited byte transcript hashed by HMAC-SHA256.
#[must_use]
pub fn proof_input(transcript: &ProofTranscript<'_>) -> Vec<u8> {
    format!(
        "{}\0{}\0{}\0{}",
        transcript.role.as_str(),
        transcript.client_nonce,
        transcript.bridge_nonce,
        transcript.port
    )
    .into_bytes()
}

/// Computes the 64-character lower-hex HMAC-SHA256 proof for `transcript` keyed by `secret_hex`.
/// Returns `None` if `secret_hex` is not a valid 32-byte lower-hex secret.
#[must_use]
pub fn compute_proof(secret_hex: &str, transcript: &ProofTranscript<'_>) -> Option<String> {
    let key_bytes = decode_hex_32(secret_hex)?;
    let mut mac = <HmacSha256 as MacKeyInit>::new_from_slice(&key_bytes)
        .unwrap_or_else(|_| unreachable!("32-byte HMAC-SHA256 key is always accepted"));
    mac.update(&proof_input(transcript));
    let digest = mac.finalize().into_bytes();
    Some(hex_encode_lower(&digest))
}

/// Verifies `presented_hex` against the expected HMAC-SHA256 proof in constant time.
#[must_use]
pub fn proof_matches(
    presented_hex: &str,
    secret_hex: &str,
    transcript: &ProofTranscript<'_>,
) -> bool {
    let Some(given) = decode_hex_32(presented_hex) else {
        return false;
    };
    let Some(expected_hex) = compute_proof(secret_hex, transcript) else {
        return false;
    };
    let Some(expected) = decode_hex_32(&expected_hex) else {
        return false;
    };
    constant_time_eq(&given, &expected)
}

/// Client's opening `/ws/hello` message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelloRequest {
    pub nonce: String,
}

/// Bridge's challenge-response message on `/ws/hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloReply {
    #[serde(rename = "type")]
    pub kind: String,
    pub nonce: String,
    pub proof: String,
}

/// Client's proof message on `/ws/hello`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelloAuth {
    pub proof: String,
}

/// Bridge's ticket response closing `/ws/hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloTicket {
    #[serde(rename = "type")]
    pub kind: String,
    pub ticket: String,
}

/// Parses `{ "type": "hello", "nonce": "<64-hex>" }`.
#[must_use]
pub fn parse_hello_request(text: &str) -> Option<HelloRequest> {
    let value: Value = serde_json::from_str(text).ok()?;
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "hello" {
        return None;
    }
    let nonce = obj.get("nonce")?.as_str()?;
    if !is_hex_32(nonce) {
        return None;
    }
    Some(HelloRequest {
        nonce: nonce.to_owned(),
    })
}

/// Parses `{ "type": "auth", "proof": "<64-hex>" }`.
#[must_use]
pub fn parse_hello_auth(text: &str) -> Option<HelloAuth> {
    let value: Value = serde_json::from_str(text).ok()?;
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "auth" {
        return None;
    }
    let proof = obj.get("proof")?.as_str()?;
    if !is_hex_32(proof) {
        return None;
    }
    Some(HelloAuth {
        proof: proof.to_owned(),
    })
}

/// Serializes `{ "type": "hello-ok", "nonce": ..., "proof": ... }`.
#[must_use]
pub fn encode_hello_reply(nonce: &str, proof: &str) -> String {
    json!({
        "type": "hello-ok",
        "nonce": nonce,
        "proof": proof,
    })
    .to_string()
}

/// Serializes `{ "type": "ticket", "ticket": ... }`.
#[must_use]
pub fn encode_hello_ticket(ticket: &str) -> String {
    json!({
        "type": "ticket",
        "ticket": ticket,
    })
    .to_string()
}

/// Hosted dashboard URL with `#pair=<secret>` fragment.
#[must_use]
pub fn dashboard_pairing_url(secret: &str) -> String {
    format!("{HOSTED_DASHBOARD_URL}#{PAIRING_FRAGMENT_PARAM}={secret}")
}

/// HTML body served at `/pair`, matching TS `pairingPageHtml` byte-for-byte.
#[must_use]
pub fn pairing_page_html(secret: &str) -> String {
    let href = dashboard_pairing_url(secret);
    format!(
        "<!doctype html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<meta name=\"referrer\" content=\"no-referrer\">\n\
<title>Pair the hosted dashboard</title>\n\
</head>\n\
<body>\n\
<h1>Pair the hosted dashboard</h1>\n\
<p>This browser is on the machine running the bridge. Pairing lets the hosted dashboard at {HOSTED_DASHBOARD_URL} talk to this bridge from this browser profile.</p>\n\
<p>Only pair a browser you use yourself. The link below hands the dashboard a secret; run <code>agent-comms pairing rotate</code> to revoke every pairing.</p>\n\
<p><a rel=\"noopener noreferrer\" href=\"{href}\">Pair this browser</a></p>\n\
</body>\n\
</html>\n"
    )
}

/// Ensure [`HOSTED_DASHBOARD_URL`] starts with [`HOSTED_DASHBOARD_ORIGIN`].
#[must_use]
pub fn is_valid_hosted_url() -> bool {
    HOSTED_DASHBOARD_URL.starts_with(HOSTED_DASHBOARD_ORIGIN)
}

/// Serializes the fixed probe response for `GET /api/probe`.
#[must_use]
pub fn probe_identity_json() -> String {
    json!({
        "service": PROBE_IDENTITY_SERVICE,
        "api": PROBE_IDENTITY_API,
    })
    .to_string()
}

/// Returns `true` when `value` matches `{ service: "agent-comms", api: "dashboard-events/1" }`.
#[must_use]
pub fn is_probe_identity(value: &Value) -> bool {
    value.as_object().is_some_and(|obj| {
        obj.get("service").and_then(Value::as_str) == Some(PROBE_IDENTITY_SERVICE)
            && obj.get("api").and_then(Value::as_str) == Some(PROBE_IDENTITY_API)
    })
}

/// Maps a static file extension (including leading `.`) under `/web-console` to its MIME type.
#[must_use]
pub fn web_console_content_type(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        ".html" => "text/html; charset=utf-8",
        ".js" | ".mjs" => "application/javascript; charset=utf-8",
        ".css" => "text/css; charset=utf-8",
        ".json" | ".map" => "application/json; charset=utf-8",
        ".svg" => "image/svg+xml",
        ".png" => "image/png",
        ".ico" => "image/x-icon",
        ".woff" => "font/woff",
        ".woff2" => "font/woff2",
        ".txt" => "text/plain; charset=utf-8",
        ".wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Maps an emitted asset filename under `/assets/*` to its Content-Type header value.
#[must_use]
pub fn frontend_asset_content_type(filename: &str) -> &'static str {
    if filename.ends_with(".wasm") {
        "application/wasm"
    } else if filename.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if filename.ends_with(".css") {
        "text/css; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

#[derive(Clone, Debug)]
struct TicketEntry {
    expires_ms: u64,
    generation: u64,
}

/// Single-use, short-lived pairing tickets bound to a pairing-secret generation.
#[derive(Debug, Default)]
pub struct TicketBook {
    pending: HashMap<String, TicketEntry>,
}

impl TicketBook {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Prunes expired tickets and records `ticket_hex` unless `MAX_PENDING_TICKETS` are already pending.
    pub fn issue(&mut self, now_ms: u64, generation: u64, ticket_hex: String) -> Option<String> {
        self.prune(now_ms);
        if self.pending.len() >= MAX_PENDING_TICKETS {
            return None;
        }
        if !is_hex_32(&ticket_hex) {
            return None;
        }
        self.pending.insert(
            ticket_hex.clone(),
            TicketEntry {
                expires_ms: now_ms.saturating_add(TICKET_LIFETIME_MS),
                generation,
            },
        );
        Some(ticket_hex)
    }

    /// Spends `presented` unconditionally when present and returns `true` only if it was
    /// issued, unexpired, and bound to `current_generation`.
    pub fn consume(
        &mut self,
        now_ms: u64,
        current_generation: u64,
        presented: Option<&str>,
    ) -> bool {
        let Some(token) = presented else {
            return false;
        };
        self.prune(now_ms);
        let Some(entry) = self.pending.remove(token) else {
            return false;
        };
        entry.generation == current_generation
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    fn prune(&mut self, now_ms: u64) {
        self.pending.retain(|_, entry| entry.expires_ms > now_ms);
    }
}

/// Callback run when an active hosted SSE session is revoked due to pairing-secret rotation or shutdown.
pub type RevokeCallback = Box<dyn FnOnce() + Send>;

struct HostedSessionEntry {
    generation: u64,
    on_revoked: RevokeCallback,
}

/// Active sessions opened by ticket-admitted hosted event streams, bound to secret generation.
#[derive(Default)]
pub struct HostedSessionBook {
    sessions: HashMap<String, HostedSessionEntry>,
}

impl fmt::Debug for HostedSessionBook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedSessionBook")
            .field("len", &self.sessions.len())
            .finish()
    }
}

impl HostedSessionBook {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new hosted session bound to `generation`.
    pub fn open(&mut self, token_hex: String, generation: u64, on_revoked: RevokeCallback) {
        self.sessions.insert(
            token_hex,
            HostedSessionEntry {
                generation,
                on_revoked,
            },
        );
    }

    /// Closes a session cleanly without invoking `on_revoked`. Idempotent.
    pub fn close(&mut self, token_hex: &str) {
        let _ = self.sessions.remove(token_hex);
    }

    /// Checks whether `presented` is an active session under `current_generation`.
    ///
    /// Returns `(true, None)` if valid, `(false, Some(cb))` if the token exists under an older
    /// generation (caller must invoke `cb` outside any lock), or `(false, None)` otherwise.
    pub fn check(
        &mut self,
        current_generation: u64,
        presented: Option<&str>,
    ) -> (bool, Option<RevokeCallback>) {
        let Some(token) = presented else {
            return (false, None);
        };
        if !is_hex_32(token) {
            return (false, None);
        }
        let Some(entry) = self.sessions.get(token) else {
            return (false, None);
        };
        if entry.generation == current_generation {
            return (true, None);
        }
        let revoked = self.sessions.remove(token).map(|item| item.on_revoked);
        (false, revoked)
    }

    /// Removes every session whose generation does not match `current_generation`, returning
    /// their revocation callbacks for invocation outside any lock.
    pub fn sweep(&mut self, current_generation: u64) -> Vec<RevokeCallback> {
        let stale: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, entry)| entry.generation != current_generation)
            .map(|(token, _)| token.clone())
            .collect();
        stale
            .into_iter()
            .filter_map(|token| self.sessions.remove(&token).map(|entry| entry.on_revoked))
            .collect()
    }

    /// Drains all open sessions and returns their callbacks for server teardown.
    pub fn close_all(&mut self) -> Vec<RevokeCallback> {
        self.sessions
            .drain()
            .map(|(_, entry)| entry.on_revoked)
            .collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn port_range_validates_bounds_and_returns_ten_ports() {
        let default = bridge_port_range(None).unwrap();
        assert_eq!(default.len(), usize::from(BRIDGE_PORT_COUNT));
        assert_eq!(default[0], BRIDGE_PORT_BASE);
        assert_eq!(
            *default.last().unwrap(),
            BRIDGE_PORT_BASE + BRIDGE_PORT_COUNT - 1
        );

        assert!(bridge_port_range(Some(LOWEST_UNPRIVILEGED_PORT)).is_ok());
        assert!(bridge_port_range(Some(LOWEST_UNPRIVILEGED_PORT - 1)).is_err());
        assert!(bridge_port_range(Some(HIGHEST_PORT - BRIDGE_PORT_COUNT + 1)).is_ok());
        assert!(bridge_port_range(Some(HIGHEST_PORT)).is_err());

        assert_eq!(bridge_base_url(19_877), "http://127.0.0.1:19877");
        assert_eq!(bridge_probe_url(19_877), "http://127.0.0.1:19877/api/probe");
        assert_eq!(
            bridge_pairing_page_url(19_877),
            "http://127.0.0.1:19877/pair"
        );
    }

    #[test]
    fn hmac_proof_separates_roles_and_ports() {
        let secret = "a".repeat(64);
        let client_nonce = "1".repeat(64);
        let bridge_nonce = "2".repeat(64);

        let bridge_t = ProofTranscript {
            role: ProofRole::Bridge,
            client_nonce: &client_nonce,
            bridge_nonce: &bridge_nonce,
            port: 19_877,
        };
        let client_t = ProofTranscript {
            role: ProofRole::Client,
            client_nonce: &client_nonce,
            bridge_nonce: &bridge_nonce,
            port: 19_877,
        };
        let other_port_t = ProofTranscript {
            role: ProofRole::Bridge,
            client_nonce: &client_nonce,
            bridge_nonce: &bridge_nonce,
            port: 19_878,
        };

        let bridge_proof = compute_proof(&secret, &bridge_t).unwrap();
        assert!(proof_matches(&bridge_proof, &secret, &bridge_t));
        assert!(!proof_matches(&bridge_proof, &secret, &client_t));
        assert!(!proof_matches(&bridge_proof, &secret, &other_port_t));
        assert!(!proof_matches(&bridge_proof, &"b".repeat(64), &bridge_t));
        assert!(!proof_matches("not-hex", &secret, &bridge_t));
    }

    #[test]
    fn hello_messages_validate_strictly() {
        let valid_nonce = "f".repeat(64);
        let req = parse_hello_request(&format!(r#"{{"type":"hello","nonce":"{valid_nonce}"}}"#))
            .expect("valid request");
        assert_eq!(req.nonce, valid_nonce);

        assert!(parse_hello_request(r#"{"type":"hello","nonce":"short"}"#).is_none());
        assert!(
            parse_hello_request(&format!(
                r#"{{"type":"hello","nonce":"{}"}}"#,
                "F".repeat(64)
            ))
            .is_none()
        );
        assert!(parse_hello_request("not json").is_none());

        let auth = parse_hello_auth(&format!(r#"{{"type":"auth","proof":"{valid_nonce}"}}"#))
            .expect("valid auth");
        assert_eq!(auth.proof, valid_nonce);
        assert!(
            parse_hello_auth(&format!(r#"{{"type":"hello","proof":"{valid_nonce}"}}"#)).is_none()
        );
    }

    #[test]
    fn ticket_book_enforces_single_use_expiry_capacity_and_generation() {
        let mut book = TicketBook::new();
        for i in 0..MAX_PENDING_TICKETS {
            let tok = format!("{i:064x}");
            assert!(book.issue(1_000, 1, tok).is_some());
        }
        assert!(book.issue(1_000, 1, "a".repeat(64)).is_none());

        let t0 = format!("{:064x}", 0usize);
        // Generation mismatch rejects and consumes.
        assert!(!book.consume(1_500, 2, Some(&t0)));
        assert!(!book.consume(1_500, 1, Some(&t0)));

        let t1 = format!("{:064x}", 1usize);
        assert!(book.consume(1_500, 1, Some(&t1)));
        assert!(!book.consume(1_500, 1, Some(&t1)));

        let t2 = format!("{:064x}", 2usize);
        assert!(!book.consume(1_000 + TICKET_LIFETIME_MS, 1, Some(&t2)));
    }

    #[test]
    fn hosted_session_book_revokes_on_rotation_and_closes_cleanly() {
        let mut book = HostedSessionBook::new();
        let revoked_a = Arc::new(AtomicUsize::new(0));
        let revoked_b = Arc::new(AtomicUsize::new(0));
        let ra = Arc::clone(&revoked_a);
        let rb = Arc::clone(&revoked_b);

        let tok_a = "1".repeat(64);
        let tok_b = "2".repeat(64);
        book.open(
            tok_a.clone(),
            1,
            Box::new(move || {
                ra.fetch_add(1, Ordering::SeqCst);
            }),
        );
        book.open(
            tok_b.clone(),
            2,
            Box::new(move || {
                rb.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert_eq!(book.len(), 2);

        let (ok, cb) = book.check(1, Some(&tok_a));
        assert!(ok);
        assert!(cb.is_none());

        // Check of tok_a after generation moved to 2 refuses and returns revocation callback.
        let (ok, cb) = book.check(2, Some(&tok_a));
        assert!(!ok);
        cb.expect("revocation callback")();
        assert_eq!(revoked_a.load(Ordering::SeqCst), 1);
        assert_eq!(book.len(), 1);

        // Close removes tok_b without triggering revocation.
        book.close(&tok_b);
        assert_eq!(revoked_b.load(Ordering::SeqCst), 0);
        assert!(book.is_empty());
    }

    #[test]
    fn pairing_html_and_probe_identity_match_contract() {
        let secret = "c".repeat(64);
        let html = pairing_page_html(&secret);
        assert!(html.contains(&format!("href=\"{HOSTED_DASHBOARD_URL}#pair={secret}\"")));
        assert!(html.ends_with('\n'));
        assert!(is_valid_hosted_url());

        let parsed: Value = serde_json::from_str(&probe_identity_json()).unwrap();
        assert!(is_probe_identity(&parsed));
        assert!(!is_probe_identity(
            &json!({"service":"agent-comms","api":"other"})
        ));
    }
}
