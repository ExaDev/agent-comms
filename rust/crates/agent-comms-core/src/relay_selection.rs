//! Relay selection tiers (`machine`, `lan`, `trusted`, `public`) using WebSocket offer evaluation,
//! plus shared relay frame size cap.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

use crate::ordering::compare_code_units;

const RELAY_FRAME_MIB: usize = 16;
const KIB_PER_MIB: usize = 1024;
const BYTES_PER_KIB: usize = 1024;

/// Maximum byte length of one WebSocket message accepted by the relay server (16 MiB).
/// Matches `wire_mesh_tokio::adapters::framing::MAX_FRAME_BYTES` and TS `MAX_RELAY_FRAME_BYTES`.
pub const MAX_RELAY_FRAME_BYTES: usize = RELAY_FRAME_MIB * KIB_PER_MIB * BYTES_PER_KIB;

/// Single gossipped relay offer from a peer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayOffer {
    pub device_hex: String,
    pub addresses: Vec<String>,
    pub machine_local: bool,
}

/// Input arguments to [`select_relay`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectRelayInput {
    pub offers: Vec<RelayOffer>,
    pub own: String,
    pub public_hub: String,
    pub trusted: Vec<String>,
    #[serde(default)]
    pub local_networks: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParsedCidr {
    V4 { net: u32, mask: u32 },
    V6 { net: u128, mask: u128 },
}

fn parse_cidrs(raw: &[String]) -> Vec<ParsedCidr> {
    let mut out = Vec::new();
    for cidr in raw {
        let Some((addr_str, prefix_str)) = cidr.split_once('/') else {
            continue;
        };
        if prefix_str.is_empty() || !prefix_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(prefix) = prefix_str.parse::<u8>() else {
            continue;
        };
        match addr_str.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) if prefix <= 32 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    !0u32 << (32 - u32::from(prefix))
                };
                out.push(ParsedCidr::V4 {
                    net: u32::from(v4) & mask,
                    mask,
                });
            }
            Ok(IpAddr::V6(v6)) if prefix <= 128 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    !0u128 << (128 - u32::from(prefix))
                };
                out.push(ParsedCidr::V6 {
                    net: u128::from(v6) & mask,
                    mask,
                });
            }
            _ => {}
        }
    }
    out
}

fn ip_in_cidrs(ip: IpAddr, cidrs: &[ParsedCidr]) -> bool {
    cidrs.iter().any(|cidr| match (ip, *cidr) {
        (IpAddr::V4(v4), ParsedCidr::V4 { net, mask }) => (u32::from(v4) & mask) == net,
        (IpAddr::V6(v6), ParsedCidr::V4 { net, mask }) => v6
            .to_ipv4_mapped()
            .is_some_and(|v4| (u32::from(v4) & mask) == net),
        (IpAddr::V6(v6), ParsedCidr::V6 { net, mask }) => (u128::from(v6) & mask) == net,
        (IpAddr::V4(_), ParsedCidr::V6 { .. }) => false,
    })
}

/// Preference tier of the chosen relay endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayTier {
    Machine,
    Lan,
    Trusted,
    Public,
}

/// Selected relay URL and trust tier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedRelay {
    pub url: String,
    pub tier: RelayTier,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_hex: Option<String>,
}

fn parse_ws_host(raw_url: &str) -> Option<&str> {
    let rest = raw_url
        .strip_prefix("ws://")
        .or_else(|| raw_url.strip_prefix("wss://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if host_port.is_empty() {
        return None;
    }
    if let Some(after_bracket) = host_port.strip_prefix('[') {
        let end = after_bracket.find(']')?;
        let inner = &after_bracket[..end];
        if inner.is_empty() {
            return None;
        }
        return Some(inner);
    }
    let host = match host_port.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host_port,
    };
    if host.is_empty() { None } else { Some(host) }
}

fn parse_ip_host(host: &str) -> Option<IpAddr> {
    let no_zone = host.split('%').next().unwrap_or(host);
    no_zone.parse::<IpAddr>().ok()
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match parse_ip_host(host) {
        Some(IpAddr::V4(v4)) => v4.is_loopback(),
        Some(IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

/// Whether a relay offer's URL is one only its own machine can dial.
#[must_use]
pub fn is_loopback_relay_url(url: &str) -> bool {
    parse_ws_host(url).is_some_and(is_loopback_host)
}

fn is_private_v4(v4: Ipv4Addr) -> bool {
    v4.is_private() || v4.is_link_local()
}

fn is_private_v6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_private_v4(mapped);
    }
    let segments = v6.segments();
    // Unique local (fc00::/7) or link-local unicast (fe80::/10)
    (segments[0] & 0xfe00) == 0xfc00 || (segments[0] & 0xffc0) == 0xfe80
}

fn is_lan_host(host: &str) -> bool {
    match parse_ip_host(host) {
        Some(IpAddr::V4(v4)) => !v4.is_loopback() && is_private_v4(v4),
        Some(IpAddr::V6(v6)) => !v6.is_loopback() && is_private_v6(v6),
        None => false,
    }
}

fn on_local_network(host: &str, local: Option<&[ParsedCidr]>) -> bool {
    let Some(cidrs) = local else {
        return true;
    };
    let Some(ip) = parse_ip_host(host) else {
        return true;
    };
    ip_in_cidrs(ip, cidrs)
}

/// Selects the best relay endpoint across `machine` -> `lan` -> `trusted` -> `public`.
#[must_use]
pub fn select_relay(input: &SelectRelayInput) -> SelectedRelay {
    let trusted: HashSet<&str> = input.trusted.iter().map(String::as_str).collect();
    let local_cidrs = input.local_networks.as_deref().map(parse_cidrs);
    let local_ref = local_cidrs.as_deref();
    let mut sorted: Vec<&RelayOffer> = input
        .offers
        .iter()
        .filter(|offer| offer.device_hex != input.own)
        .collect();
    sorted.sort_by(
        |a, b| match compare_code_units(&a.device_hex, &b.device_hex) {
            -1 => std::cmp::Ordering::Less,
            1 => std::cmp::Ordering::Greater,
            _ => std::cmp::Ordering::Equal,
        },
    );

    // Tier 1: relay on this machine reachable via a loopback WebSocket URL.
    for offer in &sorted {
        if !offer.machine_local {
            continue;
        }
        for url in &offer.addresses {
            if let Some(host) = parse_ws_host(url)
                && is_loopback_host(host)
            {
                return SelectedRelay {
                    url: url.clone(),
                    tier: RelayTier::Machine,
                    device_hex: Some(offer.device_hex.clone()),
                };
            }
        }
    }

    // Tier 2: trusted relay reachable via an on-subnet private LAN address.
    for offer in &sorted {
        if !trusted.contains(offer.device_hex.as_str()) {
            continue;
        }
        for url in &offer.addresses {
            if let Some(host) = parse_ws_host(url)
                && is_lan_host(host)
                && on_local_network(host, local_ref)
            {
                return SelectedRelay {
                    url: url.clone(),
                    tier: RelayTier::Lan,
                    device_hex: Some(offer.device_hex.clone()),
                };
            }
        }
    }

    // Tier 3: trusted relay reachable via a non-loopback, non-private address (tailnet/public).
    for offer in &sorted {
        if !trusted.contains(offer.device_hex.as_str()) {
            continue;
        }
        for url in &offer.addresses {
            if let Some(host) = parse_ws_host(url)
                && !is_loopback_host(host)
                && !is_lan_host(host)
            {
                return SelectedRelay {
                    url: url.clone(),
                    tier: RelayTier::Trusted,
                    device_hex: Some(offer.device_hex.clone()),
                };
            }
        }
    }

    // Tier 4: trusted relay reachable via an off-subnet private address as routed fallback.
    for offer in &sorted {
        if !trusted.contains(offer.device_hex.as_str()) {
            continue;
        }
        for url in &offer.addresses {
            if let Some(host) = parse_ws_host(url)
                && is_lan_host(host)
            {
                return SelectedRelay {
                    url: url.clone(),
                    tier: RelayTier::Trusted,
                    device_hex: Some(offer.device_hex.clone()),
                };
            }
        }
    }

    SelectedRelay {
        url: input.public_hub.clone(),
        tier: RelayTier::Public,
        device_hex: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_relay_frame_bytes_is_16_mib() {
        assert_eq!(MAX_RELAY_FRAME_BYTES, 16_777_216);
    }

    #[test]
    fn off_subnet_private_ipv6_and_malformed_cidrs_behave_cleanly() {
        let peer = "11".repeat(32);
        let selected = select_relay(&SelectRelayInput {
            offers: vec![RelayOffer {
                device_hex: peer.clone(),
                addresses: vec![
                    "ws://[fd12:3456:789a::2]:36937/".to_owned(),
                    "ws://relay.example.com:36937/".to_owned(),
                ],
                machine_local: false,
            }],
            own: "00".repeat(32),
            public_hub: "wss://mesh.example.com/".to_owned(),
            trusted: vec![peer.clone()],
            local_networks: Some(vec![
                "not-a-cidr".to_owned(),
                "192.168.1.0/99".to_owned(),
                "fd00::/64".to_owned(),
            ]),
        });
        assert_eq!(
            selected,
            SelectedRelay {
                url: "ws://relay.example.com:36937/".to_owned(),
                tier: RelayTier::Trusted,
                device_hex: Some(peer),
            }
        );
    }
}
