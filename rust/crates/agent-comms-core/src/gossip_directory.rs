//! Gossip directory aggregation, snapshot merge/prune index, extension readers,
//! and privacy-filtered gossip re-advertisement payloads (`#48`, `#156`, `#198`, `#322`, `#342`, `#343`, `#508`).

use std::collections::HashMap;

use agent_comms_types::{AgentStatus, OrderedMap};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::gossip_extensions::{
    AGENT_SELF_GOSSIP_KEY, HOSTED_ROOMS_GOSSIP_KEY, PRESENCE_GOSSIP_KEY,
    PRESENCE_READVERTISE_INTERVAL_MS, summarise_agent_self_advert, summarise_hosted_rooms,
};
use crate::peer_versions::{AGENT_COMMS_VERSION_GOSSIP_KEY, AgentCommsVersionsAdvert};
use crate::room_discovery::HostedRoomAdvert;

/// Gossip extension key carrying a node's offered relay addresses (`wire-mesh/relay-offer`).
pub const RELAY_OFFER_GOSSIP_KEY: &str = "wire-mesh/relay-offer";

/// Which issuer proof field to read from `agent/self`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipProofField {
    Membership,
    Machine,
}

impl MembershipProofField {
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Membership => "membership",
            Self::Machine => "machine",
        }
    }
}

/// Which issuer name-claim field to read from `agent/self`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameClaimField {
    MachineName,
    PrincipalName,
}

impl NameClaimField {
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::MachineName => "machineName",
            Self::PrincipalName => "principalName",
        }
    }
}

/// Builds a `wire-mesh/relay-offer` extension map or fails when `addresses` is empty.
///
/// # Errors
///
/// Returns an error matching wire-mesh's `buildRelayOfferExtension` if `addresses` is empty.
pub fn build_relay_offer_extension(addresses: &[String]) -> Result<Map<String, Value>, String> {
    if addresses.is_empty() {
        return Err("a relay offer names at least one address".to_owned());
    }
    let mut map = Map::new();
    map.insert(
        RELAY_OFFER_GOSSIP_KEY.to_owned(),
        Value::Array(addresses.iter().cloned().map(Value::String).collect()),
    );
    Ok(map)
}

/// How long after a device was last heard over a direct connection a hub's copy of its advert is still passed over: two of the ticks at which it speaks there.
const HEARD_LOCALLY_SECONDS: i64 = (2 * PRESENCE_READVERTISE_INTERVAL_MS / 1_000) as i64;

/// Tracks latest `snapshot-seconds` and local-mesh hearing status per device hex for `KnownDevices`.
#[derive(Clone, Debug, Default)]
pub struct KnownDevicesIndex {
    snapshots: OrderedMap<i64>,
    /// The `snapshot-seconds` each device last gave over a direct connection.
    heard_locally: HashMap<String, i64>,
}

impl KnownDevicesIndex {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates incoming `(device_hex, snapshot_seconds)` entries and returns indices that win
    /// (`snapshot_seconds >= existing` or unseen), recording local origin when `is_local` is true.
    ///
    /// The advert a device sends to a hub says less than the one it gives its direct peers, so while it is heard directly the hub's copy does not take its place.
    pub fn merge_decisions(&mut self, incoming: &[(String, i64)], is_local: bool) -> Vec<usize> {
        let mut accepted_indices = Vec::new();
        for (idx, (device_hex, snapshot_seconds)) in incoming.iter().enumerate() {
            let existing = self.snapshots.get(device_hex).copied();
            let heard_directly = !is_local
                && self.heard_locally.get(device_hex).is_some_and(|heard| {
                    *snapshot_seconds <= heard.saturating_add(HEARD_LOCALLY_SECONDS)
                });
            if !heard_directly && existing.is_none_or(|prev| *snapshot_seconds >= prev) {
                self.snapshots.set(device_hex.clone(), *snapshot_seconds);
                accepted_indices.push(idx);
            }
            if is_local {
                let heard = self
                    .heard_locally
                    .entry(device_hex.clone())
                    .or_insert(*snapshot_seconds);
                *heard = (*heard).max(*snapshot_seconds);
            }
        }
        accepted_indices
    }

    /// Returns device IDs in insertion order that were heard only from the hub and are no longer
    /// admitted, removing them from the tracked index.
    pub fn prune_unadmitted<F>(&mut self, mut is_admitted: F) -> Vec<String>
    where
        F: FnMut(&str) -> bool,
    {
        let drop_keys: Vec<String> = self
            .snapshots
            .iter()
            .filter_map(|(device_hex, _)| {
                if !self.heard_locally.contains_key(device_hex.as_str()) && !is_admitted(device_hex)
                {
                    Some(device_hex.clone())
                } else {
                    None
                }
            })
            .collect();
        for key in &drop_keys {
            let _ = self.snapshots.remove(key);
        }
        drop_keys
    }

    /// Whether a device is tracked in the index.
    #[must_use]
    pub fn contains(&self, device_hex: &str) -> bool {
        self.snapshots.get(device_hex).is_some()
    }
}

/// Parses a `presence/status` extension string into an [`AgentStatus`].
#[must_use]
pub fn parse_presence_status(raw: &str) -> Option<AgentStatus> {
    serde_json::from_value::<AgentStatus>(Value::String(raw.to_owned())).ok()
}

/// Reads the `presence/status` extension for `device_id_hex` from `entries` (`deviceId, advert`).
#[must_use]
pub fn find_presence_advert(
    device_id_hex: &str,
    entries: &[(String, Map<String, Value>)],
) -> Option<AgentStatus> {
    let (_, advert) = entries.iter().find(|(id, _)| id == device_id_hex)?;
    let raw = advert.get(PRESENCE_GOSSIP_KEY)?;
    serde_json::from_value::<AgentStatus>(raw.clone()).ok()
}

/// Reads an optional string proof from `advert["agent/self"][field]`.
#[must_use]
pub fn read_membership_proof(
    advert: &Map<String, Value>,
    field: MembershipProofField,
) -> Option<String> {
    let self_obj = advert.get(AGENT_SELF_GOSSIP_KEY)?.as_object()?;
    self_obj
        .get(field.as_key())
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Reads an optional string name claim from `advert["agent/self"][field]`.
#[must_use]
pub fn read_name_claim(advert: &Map<String, Value>, field: NameClaimField) -> Option<String> {
    let self_obj = advert.get(AGENT_SELF_GOSSIP_KEY)?.as_object()?;
    self_obj
        .get(field.as_key())
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Inputs required to assemble one gossip re-advertisement tick's hub and direct-peer maps.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadvertiseGossipInput {
    pub has_any_trusted_gateway: bool,
    #[serde(default)]
    pub status: Option<AgentStatus>,
    #[serde(default)]
    pub self_agent_advert: Option<Map<String, Value>>,
    #[serde(default)]
    pub hosted_rooms: Option<Vec<HostedRoomAdvert>>,
    pub agent_comms_version: String,
    #[serde(default)]
    pub cc_peer_version: Option<String>,
    #[serde(default)]
    pub relay_offer: Option<Vec<String>>,
}

/// Built gossip extension bags for direct peer sessions and (when allowed) the hub session.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadvertiseGossipPayloads {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hub_extensions: Option<Map<String, Value>>,
    pub peer_extensions: Map<String, Value>,
}

/// Constructs both the privacy-filtered hub extension bag and the full direct-peer extension bag.
///
/// # Errors
///
/// Returns an error if `relay_offer` is non-empty=false (an empty address slice was provided).
pub fn build_readvertise_gossip_payloads(
    input: &ReadvertiseGossipInput,
) -> Result<ReadvertiseGossipPayloads, String> {
    let versions_advert = AgentCommsVersionsAdvert {
        agent_comms: input.agent_comms_version.clone(),
        cc_peer: input.cc_peer_version.clone(),
    };
    let mut hub_extensions = Map::new();
    if let Some(status) = input.status
        && let Ok(val) = serde_json::to_value(status)
    {
        hub_extensions.insert(PRESENCE_GOSSIP_KEY.to_owned(), val);
    }
    if let Some(ref self_advert) = input.self_agent_advert
        && let Some(summary) = summarise_agent_self_advert(self_advert)
    {
        hub_extensions.insert(AGENT_SELF_GOSSIP_KEY.to_owned(), Value::Object(summary));
    }
    if let Ok(versions_val) = serde_json::to_value(&versions_advert) {
        hub_extensions.insert(AGENT_COMMS_VERSION_GOSSIP_KEY.to_owned(), versions_val);
    }
    if let Some(ref hosted) = input.hosted_rooms
        && let Ok(summarised) = serde_json::to_value(summarise_hosted_rooms(hosted))
    {
        hub_extensions.insert(HOSTED_ROOMS_GOSSIP_KEY.to_owned(), summarised);
    }

    let mut peer_extensions = hub_extensions.clone();
    // The hosted hub refuses an advert whole when it carries a relay offer, and the offer names addresses on the local network.
    if let Some(ref relay_offer) = input.relay_offer {
        peer_extensions.extend(build_relay_offer_extension(relay_offer)?);
    }
    if let Some(ref hosted) = input.hosted_rooms
        && let Ok(full_rooms) = serde_json::to_value(hosted)
    {
        peer_extensions.insert(HOSTED_ROOMS_GOSSIP_KEY.to_owned(), full_rooms);
    }
    if let Some(ref self_advert) = input.self_agent_advert {
        peer_extensions.insert(
            AGENT_SELF_GOSSIP_KEY.to_owned(),
            Value::Object(self_advert.clone()),
        );
    }

    let hub_payload = if input.has_any_trusted_gateway && input.self_agent_advert.is_some() {
        Some(hub_extensions)
    } else {
        None
    };

    Ok(ReadvertiseGossipPayloads {
        hub_extensions: hub_payload,
        peer_extensions,
    })
}

/// What was last announced over one hub session, so that a tick with nothing new to say is not sent.
///
/// The first advert of a session is repeated once its second is over. A hub that knows the device by another connection, as a relay does when the device has just moved to it, keeps that one until it hears an advert with later `snapshot-seconds`.
#[derive(Clone, Debug, Default)]
pub struct HubAnnouncement {
    last: Option<(Map<String, Value>, u64)>,
    repeated: bool,
}

impl HubAnnouncement {
    /// Whether `extensions` is to be announced at `now_ms`: it differs from what was, or `heartbeat_ms` has passed since.
    #[must_use]
    pub fn is_due(&self, extensions: &Map<String, Value>, now_ms: u64, heartbeat_ms: u64) -> bool {
        self.last.as_ref().is_none_or(|(announced, at_ms)| {
            announced != extensions
                || now_ms.saturating_sub(*at_ms) >= heartbeat_ms
                || (!self.repeated && now_ms / 1_000 > *at_ms / 1_000)
        })
    }

    /// Notes that `extensions` was announced at `now_ms`.
    pub fn announced(&mut self, extensions: Map<String, Value>, now_ms: u64) {
        self.repeated |= self
            .last
            .as_ref()
            .is_some_and(|(_, at_ms)| now_ms / 1_000 > *at_ms / 1_000);
        self.last = Some((extensions, now_ms));
    }
}

/// Whether `startGossipInterval` should arm the periodic tick.
#[must_use]
pub const fn should_start_gossip_interval(
    has_current_presence: bool,
    has_hosted_rooms: bool,
    has_self_agent_advert: bool,
) -> bool {
    has_current_presence || has_hosted_rooms || has_self_agent_advert
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room_discovery::HostedRoomType;
    use serde_json::json;

    #[test]
    fn known_devices_merge_keeps_newer_or_equal_and_prunes_hub_only_when_unadmitted() {
        let mut idx = KnownDevicesIndex::new();
        assert_eq!(
            idx.merge_decisions(&[("a".into(), 1), ("b".into(), 1)], false),
            vec![0, 1]
        );
        assert_eq!(idx.merge_decisions(&[("b".into(), 1)], true), vec![0]);
        // Equal snapshot replaces, older snapshot is ignored.
        assert_eq!(idx.merge_decisions(&[("a".into(), 1)], false), vec![0]);
        assert!(idx.merge_decisions(&[("a".into(), 0)], false).is_empty());

        // The hub's copy of a device heard directly waits until it has gone quiet there.
        assert!(
            idx.merge_decisions(&[("b".into(), 1 + HEARD_LOCALLY_SECONDS)], false)
                .is_empty()
        );
        assert_eq!(
            idx.merge_decisions(&[("b".into(), 2 + HEARD_LOCALLY_SECONDS)], false),
            vec![0]
        );

        let pruned = idx.prune_unadmitted(|_| false);
        assert_eq!(pruned, vec!["a".to_owned()]);
        assert!(!idx.contains("a"));
        assert!(idx.contains("b"));
    }

    #[test]
    fn a_hub_hears_a_change_at_once_and_an_unchanged_advert_once_a_heartbeat() {
        let advert = |status: &str| {
            let mut map = Map::new();
            map.insert(PRESENCE_GOSSIP_KEY.to_owned(), json!(status));
            map
        };
        let mut announcement = HubAnnouncement::default();
        assert!(announcement.is_due(&advert("active"), 0, 100_000));
        announcement.announced(advert("active"), 0);
        assert!(!announcement.is_due(&advert("active"), 999, 100_000));
        assert!(
            announcement.is_due(&advert("active"), 1_000, 100_000),
            "repeated with a later second"
        );
        announcement.announced(advert("active"), 1_000);
        assert!(!announcement.is_due(&advert("active"), 100_999, 100_000));
        assert!(announcement.is_due(&advert("busy"), 1_001, 100_000));
        assert!(announcement.is_due(&advert("active"), 101_000, 100_000));
    }

    #[test]
    fn readvertise_filters_private_fields_for_hub_and_withholds_when_untrusted_or_hidden() {
        let full_self: Map<String, Value> = serde_json::from_value(json!({
            "name": "agent-a",
            "harness": "claude-code",
            "cwd": "/secret/cwd",
            "pid": 4242,
            "membership": "proof",
        }))
        .expect("self map");
        let rooms = vec![
            HostedRoomAdvert {
                path: "o/pub".into(),
                name: "pub".into(),
                r#type: HostedRoomType::Public,
                description: Some("desc".into()),
            },
            HostedRoomAdvert {
                path: "o/priv".into(),
                name: "priv".into(),
                r#type: HostedRoomType::Private,
                description: Some("secret".into()),
            },
        ];

        let payloads = build_readvertise_gossip_payloads(&ReadvertiseGossipInput {
            has_any_trusted_gateway: true,
            status: Some(AgentStatus::Active),
            self_agent_advert: Some(full_self.clone()),
            hosted_rooms: Some(rooms.clone()),
            agent_comms_version: "10.0.0".into(),
            cc_peer_version: None,
            relay_offer: Some(vec!["ws://127.0.0.1:4100/".into()]),
        })
        .expect("payloads");

        let hub = payloads.hub_extensions.expect("hub allowed");
        assert_eq!(
            hub[AGENT_SELF_GOSSIP_KEY],
            json!({ "name": "agent-a", "harness": "claude-code", "membership": "proof" })
        );
        assert_eq!(
            hub[HOSTED_ROOMS_GOSSIP_KEY],
            json!([{ "path": "o/pub", "name": "pub", "type": "public" }])
        );
        assert!(!hub.contains_key(RELAY_OFFER_GOSSIP_KEY));
        assert_eq!(
            payloads.peer_extensions[RELAY_OFFER_GOSSIP_KEY],
            json!(["ws://127.0.0.1:4100/"])
        );
        assert_eq!(
            payloads.peer_extensions[AGENT_SELF_GOSSIP_KEY]["cwd"],
            json!("/secret/cwd")
        );

        let no_trust = build_readvertise_gossip_payloads(&ReadvertiseGossipInput {
            has_any_trusted_gateway: false,
            status: Some(AgentStatus::Active),
            self_agent_advert: Some(full_self),
            hosted_rooms: Some(rooms),
            agent_comms_version: "10.0.0".into(),
            cc_peer_version: None,
            relay_offer: None,
        })
        .expect("no trust");
        assert_eq!(no_trust.hub_extensions, None);
    }
}
