//! Host network interface inspection and runtime enforcement wrapper around `agent_comms_core::web_access`.

use std::collections::{HashMap, HashSet};
#[cfg(target_os = "linux")]
use std::fs;
use std::net::IpAddr;
#[cfg(target_os = "linux")]
use std::net::Ipv6Addr;

use agent_comms_core::web_access::{
    AuthoriseConfig, AuthoriseDecision, AuthoriseRequest, EVENTS_PATH, HOSTED_DASHBOARD_ORIGIN,
    LOOPBACK_HOST, SESSION_HEADER, TICKET_HEADER, access_urls, authorise, canonical_address,
    is_own_client, is_wildcard_host, url_host,
};
use agent_comms_types::{NetworkInterface, NetworkInterfaceFamily};
use http::HeaderMap;

const HTTP_DEFAULT_PORT: u16 = 80;
const HTTP_FORBIDDEN: u16 = 403;

/// Enumerates host IPv4 and IPv6 addresses cleanly without `unsafe`.
#[must_use]
pub fn own_network_interfaces() -> Vec<NetworkInterface> {
    let mut out = Vec::new();
    let mut seen: HashSet<(u8, String)> = HashSet::new();

    #[cfg(target_os = "linux")]
    collect_linux_interfaces(&mut out, &mut seen);

    #[cfg(not(target_os = "linux"))]
    collect_fallback_interfaces(&mut out, &mut seen);

    out
}

#[cfg(target_os = "linux")]
fn collect_linux_interfaces(out: &mut Vec<NetworkInterface>, seen: &mut HashSet<(u8, String)>) {
    if let Ok(trie) = fs::read_to_string("/proc/net/fib_trie") {
        let mut prev_candidate: Option<String> = None;
        for line in trie.lines() {
            let trimmed = line.trim();
            if let Some(ip_str) = trimmed.strip_prefix("|-- ") {
                prev_candidate = Some(ip_str.trim().to_owned());
            } else if trimmed == "/32 host LOCAL"
                && let Some(addr_str) = prev_candidate.take()
                && let Ok(IpAddr::V4(ipv4)) = addr_str.parse::<IpAddr>()
            {
                let addr = ipv4.to_string();
                let internal = ipv4.is_loopback();
                if seen.insert((4, addr.clone())) {
                    out.push(NetworkInterface {
                        name: if internal {
                            "lo".to_owned()
                        } else {
                            "eth0".to_owned()
                        },
                        address: addr,
                        family: NetworkInterfaceFamily::IPv4,
                        internal,
                    });
                }
            } else {
                prev_candidate = None;
            }
        }
    }

    if let Ok(if_inet6) = fs::read_to_string("/proc/net/if_inet6") {
        for line in if_inet6.lines() {
            let mut parts = line.split_whitespace();
            let Some(hex_addr) = parts.next() else {
                continue;
            };
            let Some(iface_name) = parts.nth(4) else {
                continue;
            };
            if let Some(ipv6) = parse_proc_inet6_addr(hex_addr) {
                let addr = ipv6.to_string();
                let internal = iface_name == "lo" || ipv6.is_loopback();
                if seen.insert((6, addr.clone())) {
                    out.push(NetworkInterface {
                        name: iface_name.to_owned(),
                        address: addr,
                        family: NetworkInterfaceFamily::IPv6,
                        internal,
                    });
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn parse_proc_inet6_addr(hex_32: &str) -> Option<Ipv6Addr> {
    if hex_32.len() != 32 || !hex_32.is_ascii() {
        return None;
    }
    let mut segs = [0u16; 8];
    for (idx, slot) in segs.iter_mut().enumerate() {
        let start = idx * 4;
        *slot = u16::from_str_radix(&hex_32[start..start + 4], 16).ok()?;
    }
    Some(Ipv6Addr::new(
        segs[0], segs[1], segs[2], segs[3], segs[4], segs[5], segs[6], segs[7],
    ))
}

#[cfg(not(target_os = "linux"))]
fn collect_fallback_interfaces(out: &mut Vec<NetworkInterface>, seen: &mut HashSet<(u8, String)>) {
    if seen.insert((4, "127.0.0.1".to_owned())) {
        out.push(NetworkInterface {
            name: "lo0".to_owned(),
            address: "127.0.0.1".to_owned(),
            family: NetworkInterfaceFamily::IPv4,
            internal: true,
        });
    }
    if seen.insert((6, "::1".to_owned())) {
        out.push(NetworkInterface {
            name: "lo0".to_owned(),
            address: "::1".to_owned(),
            family: NetworkInterfaceFamily::IPv6,
            internal: true,
        });
    }
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
        && sock.connect("8.8.8.8:80").is_ok()
        && let Ok(local) = sock.local_addr()
        && let IpAddr::V4(v4) = local.ip()
        && !v4.is_unspecified()
        && !v4.is_loopback()
    {
        let addr = v4.to_string();
        if seen.insert((4, addr.clone())) {
            out.push(NetworkInterface {
                name: "en0".to_owned(),
                address: addr,
                family: NetworkInterfaceFamily::IPv4,
                internal: false,
            });
        }
    }
}

/// Returns strictly the machine's own interface IP addresses (canonicalised), excluding hostnames.
#[must_use]
pub fn own_interface_addresses() -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for builtin in ["127.0.0.1", "::1"] {
        if seen.insert(builtin.to_owned()) {
            out.push(builtin.to_owned());
        }
    }

    for iface in own_network_interfaces() {
        let canonical = canonical_address(&iface.address);
        if !canonical.is_empty() && seen.insert(canonical.clone()) {
            out.push(canonical);
        }
    }

    out
}

fn is_ip_literal(host: &str) -> bool {
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    let ip_part = bare.split('%').next().unwrap_or(bare);
    ip_part.parse::<IpAddr>().is_ok()
}

fn canonical_address_or_name(hostname: &str) -> String {
    let bare = hostname
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if is_ip_literal(&bare) {
        canonical_address(&bare)
    } else {
        bare
    }
}

fn parse_authority(authority: &str) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        if host.is_empty() {
            return None;
        }
        let tail = &rest[end + 1..];
        let port = if tail.is_empty() {
            HTTP_DEFAULT_PORT
        } else {
            let port_str = tail.strip_prefix(':')?;
            port_str.parse::<u16>().ok()?
        };
        return Some((canonical_address_or_name(host), port));
    }

    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
    {
        if host.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((canonical_address_or_name(host), port));
    }

    if trimmed.contains(':') {
        return None;
    }

    Some((canonical_address_or_name(trimmed), HTTP_DEFAULT_PORT))
}

fn parse_origin_parts(raw: &str) -> Option<(String, String, Option<u16>)> {
    let trimmed = raw.trim();
    let (scheme, rest) = trimmed.split_once("://")?;
    if rest.is_empty()
        || rest.contains('/')
        || rest.contains('?')
        || rest.contains('#')
        || rest.contains('@')
        || rest.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(bracketed) = rest.strip_prefix('[') {
        let end = bracketed.find(']')?;
        let host = &bracketed[..end];
        if host.is_empty() {
            return None;
        }
        let tail = &bracketed[end + 1..];
        let port = if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':')?.parse::<u16>().ok()?)
        };
        return Some((
            scheme.to_ascii_lowercase(),
            canonical_address_or_name(host),
            port,
        ));
    }
    if let Some((host, port_str)) = rest.rsplit_once(':')
        && !host.contains(':')
    {
        if host.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((
            scheme.to_ascii_lowercase(),
            canonical_address_or_name(host),
            Some(port),
        ));
    }
    if rest.contains(':') {
        return None;
    }
    Some((
        scheme.to_ascii_lowercase(),
        canonical_address_or_name(rest),
        None,
    ))
}

/// Returns `true` when `origin` parses cleanly as the hosted dashboard origin
/// (`https://exadev.github.io` or `https://exadev.github.io:443`).
#[must_use]
pub fn is_normalised_hosted_origin(origin: &str) -> bool {
    let Some((_, hosted_host, _)) = parse_origin_parts(HOSTED_DASHBOARD_ORIGIN) else {
        return false;
    };
    let Some((scheme, host, port)) = parse_origin_parts(origin) else {
        return false;
    };
    scheme == "https" && host == hosted_host && matches!(port, None | Some(443))
}

/// Holds the resolved bind configuration, allowed hostnames, and host interfaces
/// used to enforce network exposure policy.
#[derive(Clone, Debug)]
pub struct WebAccessPolicy {
    pub config: AuthoriseConfig,
    pub interfaces: Vec<NetworkInterface>,
    pub allowed_hostnames: HashSet<String>,
}

impl WebAccessPolicy {
    /// Builds a policy for a server already bound to `port` on `bind_host`.
    #[must_use]
    pub fn new(
        bind_host: String,
        port: u16,
        token: Option<String>,
        hostname: Option<&str>,
    ) -> Self {
        let interfaces = own_network_interfaces();
        let local_client_addresses = own_interface_addresses();

        let mut allowed_hostnames = HashSet::new();
        for name in ["localhost", "127.0.0.1", "::1"] {
            allowed_hostnames.insert(name.to_owned());
        }
        if is_wildcard_host(&bind_host) {
            for addr in &local_client_addresses {
                allowed_hostnames.insert(addr.to_ascii_lowercase());
            }
        } else {
            allowed_hostnames.insert(canonical_address(&bind_host).to_ascii_lowercase());
        }
        if let Some(raw) = hostname.map(str::trim).filter(|s| !s.is_empty()) {
            let lower = raw.to_ascii_lowercase();
            let machine = lower.strip_suffix(".local").unwrap_or(&lower);
            if !machine.is_empty() {
                allowed_hostnames.insert(machine.to_owned());
                allowed_hostnames.insert(format!("{machine}.local"));
            }
        }

        Self {
            config: AuthoriseConfig {
                bind_host,
                port,
                token,
                accepted_ticket: None,
                accepted_session: None,
                local_client_addresses,
            },
            interfaces,
            allowed_hostnames,
        }
    }

    /// Returns the URLs where this server is reachable (embedding `?token=...` when non-loopback).
    #[must_use]
    pub fn access_urls(&self) -> Vec<String> {
        access_urls(&self.config, &self.interfaces)
    }

    /// Returns `true` when `remote_address` belongs to loopback or one of this host's own interfaces.
    #[must_use]
    pub fn is_own_client(&self, remote_address: &str) -> bool {
        is_own_client(remote_address, &self.config.local_client_addresses)
    }

    /// Validates the `Host` header against allowed hostnames/interfaces and exact bound port.
    #[must_use]
    pub fn host_header_allowed(&self, host_header: Option<&str>) -> bool {
        let Some(host_raw) = host_header else {
            return false;
        };
        let Some((hostname, port)) = parse_authority(host_raw) else {
            return false;
        };
        if port != self.config.port {
            return false;
        }
        self.allowed_hostnames.contains(&hostname)
    }

    /// Evaluates full HTTP/WebSocket upgrade authorisation matching TS `web-access.ts`.
    #[must_use]
    pub fn authorise_http<FTicket, FSession>(
        &self,
        method: &str,
        url: &str,
        headers: &HeaderMap,
        remote_address: &str,
        consume_ticket: FTicket,
        check_session: FSession,
    ) -> AuthoriseDecision
    where
        FTicket: FnOnce(Option<&str>) -> bool,
        FSession: FnOnce(Option<&str>) -> bool,
    {
        let norm_headers = headers_to_authorise_map(headers);
        let host_ok = self.host_header_allowed(norm_headers.get("host").map(String::as_str));
        if !host_ok {
            return AuthoriseDecision::Deny {
                status: HTTP_FORBIDDEN,
                message: "Forbidden host".to_owned(),
            };
        }

        let fallback_authority_host = url_host(if is_wildcard_host(&self.config.bind_host) {
            LOOPBACK_HOST
        } else {
            &self.config.bind_host
        });
        let mut forwarded_headers = norm_headers.clone();

        if let Some(host_raw) = forwarded_headers.get("host").cloned()
            && let Some((host_name, host_port)) = parse_authority(&host_raw)
            && host_port == self.config.port
            && !is_ip_literal(&host_name)
            && host_name != "localhost"
            && self.allowed_hostnames.contains(&host_name)
        {
            forwarded_headers.insert(
                "host".to_owned(),
                format!("{fallback_authority_host}:{host_port}"),
            );
        }

        if let Some(origin_raw) = forwarded_headers.get("origin").cloned()
            && let Some((scheme, orig_host, orig_port)) = parse_origin_parts(&origin_raw)
            && scheme == "http"
            && orig_port.unwrap_or(HTTP_DEFAULT_PORT) == self.config.port
            && !is_ip_literal(&orig_host)
            && orig_host != "localhost"
            && self.allowed_hostnames.contains(&orig_host)
        {
            forwarded_headers.insert(
                "origin".to_owned(),
                format!(
                    "http://{fallback_authority_host}:{}",
                    orig_port.unwrap_or(HTTP_DEFAULT_PORT)
                ),
            );
        }

        let own_client = self.is_own_client(remote_address);
        let origin_is_hosted = norm_headers
            .get("origin")
            .is_some_and(|origin| is_normalised_hosted_origin(origin));
        if origin_is_hosted {
            forwarded_headers.insert("origin".to_owned(), HOSTED_DASHBOARD_ORIGIN.to_owned());
        }

        let mut accepted_ticket = None;
        let mut accepted_session = None;
        if origin_is_hosted && own_client && host_ok && !norm_headers.contains_key("upgrade") {
            let path = url.split_once('?').map_or(url, |(p, _)| p);
            if method.eq_ignore_ascii_case("GET") && path == EVENTS_PATH {
                let candidate = single_header_value(headers, TICKET_HEADER);
                if consume_ticket(candidate.as_deref()) {
                    accepted_ticket = candidate;
                }
            } else if !method.eq_ignore_ascii_case("OPTIONS") {
                let candidate = single_header_value(headers, SESSION_HEADER);
                if check_session(candidate.as_deref()) {
                    accepted_session = candidate;
                }
            }
        }

        let decision = authorise(
            &AuthoriseConfig {
                bind_host: self.config.bind_host.clone(),
                port: self.config.port,
                token: self.config.token.clone(),
                accepted_ticket,
                accepted_session,
                local_client_addresses: self.config.local_client_addresses.clone(),
            },
            &AuthoriseRequest {
                method: method.to_owned(),
                url: url.to_owned(),
                headers: forwarded_headers,
                remote_address: remote_address.to_owned(),
            },
        );

        match decision {
            AuthoriseDecision::Deny {
                status: HTTP_FORBIDDEN,
                ..
            } => AuthoriseDecision::Deny {
                status: HTTP_FORBIDDEN,
                message: if !host_ok {
                    "Forbidden host".to_owned()
                } else {
                    "Forbidden origin".to_owned()
                },
            },
            other => other,
        }
    }
}

/// Converts a `hyper` [`HeaderMap`] into the normalised map expected by `agent_comms_core::web_access`.
///
/// Duplicate `host` becomes `""` (rejected as Forbidden host); duplicate `origin`,
/// `x-agent-comms-ticket`, or `x-agent-comms-session` are dropped/forced invalid so smuggling fails.
#[must_use]
pub fn headers_to_authorise_map(headers: &HeaderMap) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for name in headers.keys() {
        let lower = name.as_str().to_ascii_lowercase();
        let count = headers.get_all(name).iter().count();
        if count == 0 {
            continue;
        }
        if lower == "host" && count > 1 {
            out.insert(lower, String::new());
            continue;
        }
        if matches!(
            lower.as_str(),
            "origin" | "x-agent-comms-ticket" | "x-agent-comms-session"
        ) && count > 1
        {
            if lower == "origin" {
                out.insert(lower, "null".to_owned());
            }
            continue;
        }
        if lower == "cookie" {
            let joined: Vec<&str> = headers
                .get_all(name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !joined.is_empty() {
                out.insert(lower, joined.join("; "));
            }
            continue;
        }
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok()) {
            out.insert(lower, val.trim().to_owned());
        }
    }
    out
}

/// Extracts a trimmed value ONLY if `headers` contains exactly one header entry for `name`.
#[must_use]
pub fn single_header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut iter = headers.get_all(name).iter();
    let first = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    let text = first.to_str().ok()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

/// Top-level authorisation helper delegating directly to `agent_comms_core::web_access::authorise`.
#[must_use]
pub fn authorise_request(config: &AuthoriseConfig, req: &AuthoriseRequest) -> AuthoriseDecision {
    authorise(config, req)
}
