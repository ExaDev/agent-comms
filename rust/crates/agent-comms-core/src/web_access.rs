//! Web dashboard bind host resolution, access URLs, timing-safe token checks, and HTTP/WS request authorisation.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv6Addr};

use serde::{Deserialize, Serialize};

use agent_comms_types::errors::CODE_INVALID_POLICY;
use agent_comms_types::{CommsError, NetworkInterface, NetworkInterfaceFamily};

/// Environment variable configuring the web server bind IP.
pub const WEB_HOST_ENV: &str = "AGENT_COMMS_WEB_HOST";
/// Default loopback bind host.
pub const LOOPBACK_HOST: &str = "127.0.0.1";
/// Cookie name prefix paired with the bound TCP port.
pub const ACCESS_COOKIE_PREFIX: &str = "agent_comms_web_token_";
/// Query parameter carrying the one-shot access token for cookie exchange.
pub const ACCESS_QUERY_PARAM: &str = "token";
/// Hosted GitHub Pages dashboard origin: admitted from a client on this machine to the probe, the
/// `/ws/hello` pairing exchange, the event stream (with a ticket) and the API routes (with a
/// session issued by a ticketed stream).
pub const HOSTED_DASHBOARD_ORIGIN: &str = "https://exadev.github.io";
/// Path of the probe the hosted dashboard walks the bridge port range with.
pub const PROBE_PATH: &str = "/api/probe";
/// Path of the server-sent event stream.
pub const EVENTS_PATH: &str = "/api/events";
/// Path of the pairing exchange's WebSocket.
pub const HELLO_PATH: &str = "/ws/hello";
/// Request header carrying the single-use ticket that admits a hosted event stream.
pub const TICKET_HEADER: &str = "x-agent-comms-ticket";
/// Request and response header carrying the session a ticketed hosted event stream issues.
pub const SESSION_HEADER: &str = "x-agent-comms-session";

/// Whether `path` (without its query) is a route the hosted dashboard may read cross-origin: the
/// probe, the event stream, the action route and the structured reads.
#[must_use]
pub fn is_hosted_api_path(path: &str) -> bool {
    matches!(
        path,
        PROBE_PATH
            | EVENTS_PATH
            | "/api/action"
            | "/api/agents"
            | "/api/rooms"
            | "/api/mesh/graph"
            | "/api/mesh/trace"
            | "/api/display-names"
    ) || path
        .strip_prefix("/api/rooms/")
        .and_then(|rest| rest.strip_suffix("/messages"))
        .is_some_and(|room| !room.is_empty() && !room.contains('/'))
}

/// Classification of resolved bind address with respect to wildcard & token policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WildcardClassification {
    pub wildcard: bool,
    pub requires_access_token: bool,
}

/// Configuration passed into [`authorise`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoriseConfig {
    pub bind_host: String,
    pub port: u16,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub accepted_ticket: Option<String>,
    /// A live session the caller has matched to this request's session header.
    #[serde(default)]
    pub accepted_session: Option<String>,
    #[serde(default)]
    pub local_client_addresses: Vec<String>,
}

/// Minimal HTTP or WebSocket upgrade request metadata inspected by [`authorise`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoriseRequest {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub remote_address: String,
}

/// Authorisation verdict returned by [`authorise`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthoriseDecision {
    Allow,
    Exchange {
        status: u16,
        location: String,
        cookie: String,
    },
    Deny {
        status: u16,
        message: String,
    },
}

/// Returns the per-port HTTP cookie name storing the web UI token.
#[must_use]
pub fn access_cookie_name(port: u16) -> String {
    format!("{ACCESS_COOKIE_PREFIX}{port}")
}

/// Returns whether `origin` is the hosted dashboard origin (`https://exadev.github.io`).
#[must_use]
pub fn is_hosted_dashboard_origin(origin: &str) -> bool {
    origin == HOSTED_DASHBOARD_ORIGIN
}

fn split_zone(addr: &str) -> (&str, Option<&str>) {
    match addr.split_once('%') {
        Some((ip, zone)) => (ip, Some(zone)),
        None => (addr, None),
    }
}

/// Normalises IP address spellings (unmapping `::ffff:127.0.0.1` -> `127.0.0.1`, compressing IPv6, keeping `%zone`).
#[must_use]
pub fn canonical_address(address: &str) -> String {
    let trimmed = address.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let (ip_part, zone) = split_zone(unbracketed);
    let Ok(ip) = ip_part.parse::<IpAddr>() else {
        return unbracketed.to_owned();
    };
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            if zone.is_none()
                && let Some(mapped) = v6.to_ipv4_mapped()
            {
                return mapped.to_string();
            }
            match zone {
                Some(z) => format!("{v6}%{z}"),
                None => v6.to_string(),
            }
        }
    }
}

/// Returns `true` if `address` is IPv4/IPv6 loopback (`127.0.0.0/8`, `::1`, or mapped `::ffff:127.*`).
#[must_use]
pub fn is_loopback_address(address: &str) -> bool {
    let canon = canonical_address(address);
    let (ip_part, _) = split_zone(&canon);
    ip_part.parse::<IpAddr>().is_ok_and(|ip| match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    })
}

/// Returns `true` if `host` represents a wildcard/unspecified bind address (`0.0.0.0`, `::`, `::ffff:0.0.0.0`, etc.).
#[must_use]
pub fn is_wildcard_host(host: &str) -> bool {
    let canon = canonical_address(host);
    let (ip_part, _) = split_zone(&canon);
    ip_part.parse::<IpAddr>().is_ok_and(|ip| match ip {
        IpAddr::V4(v4) => v4.is_unspecified(),
        IpAddr::V6(v6) => {
            v6.is_unspecified() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_unspecified())
        }
    })
}

/// Brackets IPv6 addresses for use in URL authorities while leaving IPv4/hostnames bare.
#[must_use]
pub fn url_host(address: &str) -> String {
    let canon = canonical_address(address);
    if canon.contains(':') {
        format!("[{canon}]")
    } else {
        canon
    }
}

/// Formats `http://<host>:<port>`, substituting `127.0.0.1` for wildcard binds.
#[must_use]
pub fn local_web_url(bind_host: &str, port: u16) -> String {
    let target = if is_wildcard_host(bind_host) {
        LOOPBACK_HOST.to_owned()
    } else {
        canonical_address(bind_host)
    };
    format!("http://{}:{port}", url_host(&target))
}

/// Resolves the bind host from explicit flag or `AGENT_COMMS_WEB_HOST`, validating it is an IP literal.
///
/// # Errors
///
/// Returns `CommsError` naming `AGENT_COMMS_WEB_HOST` when the resolved value is not a valid IP address.
pub fn resolve_web_bind_host(
    explicit: Option<&str>,
    env: &HashMap<String, String>,
) -> Result<String, CommsError> {
    let raw = explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env.get(WEB_HOST_ENV)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let Some(candidate) = raw else {
        return Ok(LOOPBACK_HOST.to_owned());
    };
    let (ip_part, _) = split_zone(candidate);
    if ip_part.parse::<IpAddr>().is_err() {
        return Err(CommsError::new(
            format!(
                "Invalid {WEB_HOST_ENV} bind host {candidate:?}: must be an IPv4 or IPv6 address"
            ),
            CODE_INVALID_POLICY,
        ));
    }
    Ok(canonical_address(candidate))
}

/// Returns `true` when remote HTTP/WS access to `bind_host` requires an access token.
#[must_use]
pub fn requires_access_token(bind_host: &str) -> bool {
    !is_loopback_address(bind_host)
}

/// Classifies a resolved bind host as wildcard and token-requiring.
#[must_use]
pub fn wildcard_after_resolve(bind_host: &str) -> WildcardClassification {
    WildcardClassification {
        wildcard: is_wildcard_host(bind_host),
        requires_access_token: requires_access_token(bind_host),
    }
}

/// Compares two shared secrets in constant time using SHA-256 digests so prefix/length differences never leak.
#[must_use]
pub fn tokens_match(provided: &str, expected: &str) -> bool {
    if provided.is_empty() || expected.is_empty() {
        return false;
    }
    let a = sha256(provided.as_bytes());
    let b = sha256(expected.as_bytes());
    crate::account_ledger_crypto::constant_time_eq(&a, &b)
}

/// Returns `true` when `remote_address` is a loopback peer or belongs to this machine's local addresses.
#[must_use]
pub fn is_own_client(remote_address: &str, local_client_addresses: &[String]) -> bool {
    if is_loopback_address(remote_address) {
        return true;
    }
    let canon_remote = canonical_address(remote_address);
    local_client_addresses
        .iter()
        .any(|addr| canonical_address(addr) == canon_remote)
}

fn is_ipv6_link_local(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xffc0) == 0xfe80
}

/// Builds clickable access URLs (with `?token=...` when supplied) matching the bound interface scope.
#[must_use]
pub fn access_urls(cfg: &AuthoriseConfig, interfaces: &[NetworkInterface]) -> Vec<String> {
    let suffix = match cfg.token.as_deref().filter(|t| !t.is_empty()) {
        Some(t) => format!("/?{ACCESS_QUERY_PARAM}={t}"),
        None => "/".to_owned(),
    };
    if !is_wildcard_host(&cfg.bind_host) {
        let host = canonical_address(&cfg.bind_host);
        return vec![format!("http://{}:{}{suffix}", url_host(&host), cfg.port)];
    }

    let canon_bind = canonical_address(&cfg.bind_host);
    let ipv4_only = canon_bind == "0.0.0.0";
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for iface in interfaces {
        if iface.internal {
            continue;
        }
        if ipv4_only && iface.family == NetworkInterfaceFamily::IPv6 {
            continue;
        }
        let canon = canonical_address(&iface.address);
        if is_loopback_address(&canon) {
            continue;
        }
        let (ip_part, _) = split_zone(&canon);
        if let Ok(IpAddr::V6(v6)) = ip_part.parse::<IpAddr>()
            && is_ipv6_link_local(v6)
        {
            continue;
        }
        let url = format!("http://{}:{}{suffix}", url_host(&canon), cfg.port);
        if seen.insert(url.clone()) {
            urls.push(url);
        }
    }
    urls
}

fn parse_host_header(raw: &str) -> Option<(String, Option<u16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_bracket) = trimmed.strip_prefix('[') {
        let end = after_bracket.find(']')?;
        let host = after_bracket[..end].to_owned();
        if host.is_empty() {
            return None;
        }
        let rest = &after_bracket[end + 1..];
        if rest.is_empty() {
            return Some((host, None));
        }
        let port_str = rest.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
    {
        let port = port_str.parse::<u16>().ok()?;
        if host.is_empty() {
            return None;
        }
        return Some((host.to_owned(), Some(port)));
    }
    Some((trimmed.to_owned(), None))
}

fn is_loopback_hostname(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || is_loopback_address(host)
}

fn parse_origin_url(raw: &str) -> Option<(&str, String, Option<u16>)> {
    let (scheme, rest) = raw.split_once("://")?;
    if rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return None;
    }
    let (host, port) = parse_host_header(rest)?;
    Some((scheme, host, port))
}

fn header<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn extract_cookie_token<'a>(cookie_header: &'a str, cookie_name: &str) -> Option<&'a str> {
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        if let Some((name, val)) = trimmed.split_once('=')
            && name.trim() == cookie_name
        {
            return Some(val.trim());
        }
    }
    None
}

/// The rules for a request carrying the hosted dashboard's Origin from a client on this machine.
fn authorise_hosted(cfg: &AuthoriseConfig, req: &AuthoriseRequest) -> AuthoriseDecision {
    let is_ws =
        header(&req.headers, "upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    if is_ws {
        return if req.url == HELLO_PATH {
            AuthoriseDecision::Allow
        } else {
            deny(403, "Forbidden")
        };
    }
    let path = req.url.split_once('?').map_or(req.url.as_str(), |(p, _)| p);
    if !is_hosted_api_path(path) {
        return deny(403, "Forbidden");
    }
    // A preflight carries no credentials and is answered with the CORS headers alone.
    if req.method.eq_ignore_ascii_case("OPTIONS") {
        return AuthoriseDecision::Allow;
    }
    // The probe answers a fixed identity with no mesh data, so it needs no paired secret.
    if path == PROBE_PATH && req.url == PROBE_PATH && req.method.eq_ignore_ascii_case("GET") {
        return AuthoriseDecision::Allow;
    }
    if path == EVENTS_PATH {
        if req.method.eq_ignore_ascii_case("GET")
            && let Some(expected) = cfg.accepted_ticket.as_deref()
            && let Some(presented) = header(&req.headers, TICKET_HEADER)
            && tokens_match(presented.trim(), expected)
        {
            return AuthoriseDecision::Allow;
        }
        return deny(403, "Forbidden");
    }
    if path != PROBE_PATH
        && let Some(expected) = cfg.accepted_session.as_deref()
        && let Some(presented) = header(&req.headers, SESSION_HEADER)
        && tokens_match(presented.trim(), expected)
    {
        return AuthoriseDecision::Allow;
    }
    deny(403, "Forbidden")
}

fn split_query_token(url: &str) -> Option<(String, String)> {
    let (path, query) = url.split_once('?')?;
    let mut kept = Vec::new();
    let mut found = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == ACCESS_QUERY_PARAM {
            found = Some(v.to_owned());
        } else {
            kept.push(pair);
        }
    }
    let tok = found?;
    let location = if kept.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", kept.join("&"))
    };
    Some((tok, location))
}

fn deny(status: u16, message: &str) -> AuthoriseDecision {
    AuthoriseDecision::Deny {
        status,
        message: message.to_owned(),
    }
}

/// Evaluates Host-header, Origin/WebSocket CSRF, loopback/local-client admission, and bearer/cookie/query token auth.
#[must_use]
pub fn authorise(cfg: &AuthoriseConfig, req: &AuthoriseRequest) -> AuthoriseDecision {
    let Some(host_raw) = header(&req.headers, "host") else {
        return deny(403, "Forbidden");
    };
    let Some((host_name, host_port)) = parse_host_header(host_raw) else {
        return deny(403, "Forbidden");
    };
    if host_port != Some(cfg.port) || is_wildcard_host(&host_name) {
        return deny(403, "Forbidden");
    }

    let own_client = is_own_client(&req.remote_address, &cfg.local_client_addresses);
    let host_ok = if is_wildcard_host(&cfg.bind_host) {
        is_loopback_hostname(&host_name) || {
            let canon = canonical_address(&host_name);
            let (ip_part, _) = split_zone(&canon);
            ip_part.parse::<IpAddr>().is_ok()
        }
    } else {
        canonical_address(&host_name) == canonical_address(&cfg.bind_host)
            || (is_loopback_address(&cfg.bind_host) && is_loopback_hostname(&host_name))
            || (is_loopback_address(&req.remote_address) && is_loopback_hostname(&host_name))
    };
    if !host_ok {
        return deny(403, "Forbidden");
    }

    if let Some(origin) = header(&req.headers, "origin") {
        if is_hosted_dashboard_origin(origin) {
            if !own_client {
                return deny(403, "Forbidden");
            }
            return authorise_hosted(cfg, req);
        }

        let Some((scheme, orig_host, orig_port)) = parse_origin_url(origin) else {
            return deny(403, "Forbidden");
        };
        if !scheme.eq_ignore_ascii_case("http") {
            return deny(403, "Forbidden");
        }
        if orig_port.unwrap_or(80) != cfg.port {
            return deny(403, "Forbidden");
        }
        let origin_matches_host = canonical_address(&orig_host) == canonical_address(&host_name)
            || (is_loopback_hostname(&orig_host) && is_loopback_hostname(&host_name));
        if !origin_matches_host {
            return deny(403, "Forbidden");
        }
    }

    if own_client {
        return AuthoriseDecision::Allow;
    }

    if !req.url.starts_with('/') || req.url.starts_with("//") {
        return deny(400, "Bad request");
    }

    let Some(expected_token) = cfg.token.as_deref() else {
        return deny(401, "Unauthorized");
    };

    if let Some(auth) = header(&req.headers, "authorization")
        && let Some((scheme, bearer)) = auth.split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
        && tokens_match(bearer.trim(), expected_token)
    {
        return AuthoriseDecision::Allow;
    }

    let cookie_name = access_cookie_name(cfg.port);
    if let Some(cookie_hdr) = header(&req.headers, "cookie")
        && let Some(cookie_val) = extract_cookie_token(cookie_hdr, &cookie_name)
        && tokens_match(cookie_val, expected_token)
    {
        return AuthoriseDecision::Allow;
    }

    if req.method.eq_ignore_ascii_case("GET")
        && let Some((query_tok, location)) = split_query_token(&req.url)
        && tokens_match(&query_tok, expected_token)
    {
        return AuthoriseDecision::Exchange {
            status: 302,
            location,
            cookie: format!("{cookie_name}={expected_token}; HttpOnly; SameSite=Lax; Path=/"),
        };
    }

    deny(401, "Unauthorized")
}

#[allow(clippy::unreadable_literal)]
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    #[allow(clippy::unreadable_literal)]
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut padded = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, _) = padded.as_chunks::<64>();
    for block in blocks {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut digest = [0u8; 32];
    for (idx, word) in state.iter().enumerate() {
        digest[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

pub use crate::message_limits::MAX_MESSAGE_BYTES;
