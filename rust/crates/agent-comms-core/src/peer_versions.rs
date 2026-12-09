//! Version gossip extraction and live `version.get` outcome parsing (`#198`, `#508`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Gossip extension key carrying this peer's `agent-comms` and optional `cc-peer` versions.
pub const AGENT_COMMS_VERSION_GOSSIP_KEY: &str = "agent-comms/version";

/// `wire-mesh-core`'s own gossip extension key (`spec/version.cddl`).
pub const WIRE_MESH_CORE_VERSION_GOSSIP_KEY: &str = "wire-mesh/version";

/// Error returned when a transport does not support live `version.get` queries.
pub const UNSUPPORTED_QUERY_VERSION_ERROR: &str =
    "this transport does not support querying a peer's version";

/// Error returned when a live `version.get` response lacks a string `version`.
pub const MISSING_VERSION_STRING_ERROR: &str = "peer answered version.get with no version string";

/// Gossip-safe package version payload carried under [`AGENT_COMMS_VERSION_GOSSIP_KEY`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommsVersionsAdvert {
    pub agent_comms: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc_peer: Option<String>,
}

/// Device entry carrying its lowercase hex ID and decoded advert object.
#[derive(Clone, Debug, PartialEq)]
pub struct KnownDeviceAdvertSummary<'a> {
    pub device_id: &'a str,
    pub advert: &'a Map<String, Value>,
}

/// Validates and narrows an untrusted gossiped `agent-comms/version` extension value.
#[must_use]
pub fn parse_agent_comms_versions_advert(value: &Value) -> Option<AgentCommsVersionsAdvert> {
    let obj = value.as_object()?;
    let agent_comms = obj.get("agentComms")?.as_str()?.to_owned();
    let cc_peer = match obj.get("ccPeer") {
        Some(raw) => Some(raw.as_str()?.to_owned()),
        None => None,
    };
    Some(AgentCommsVersionsAdvert {
        agent_comms,
        cc_peer,
    })
}

/// Extracts `wire-mesh/version` for `device_id` from a known-devices slice.
#[must_use]
pub fn extract_peer_wire_mesh_core_version(
    devices: &[KnownDeviceAdvertSummary<'_>],
    device_id: &str,
) -> Option<String> {
    let entry = devices.iter().find(|d| d.device_id == device_id)?;
    entry
        .advert
        .get(WIRE_MESH_CORE_VERSION_GOSSIP_KEY)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Extracts `agent-comms/version` for `device_id` from a known-devices slice.
#[must_use]
pub fn extract_peer_agent_comms_versions(
    devices: &[KnownDeviceAdvertSummary<'_>],
    device_id: &str,
) -> Option<AgentCommsVersionsAdvert> {
    let entry = devices.iter().find(|d| d.device_id == device_id)?;
    let raw = entry.advert.get(AGENT_COMMS_VERSION_GOSSIP_KEY)?;
    parse_agent_comms_versions_advert(raw)
}

/// Extracts `{ version }` or `{ error }` from a raw `ManageOutcome` JSON object.
///
/// # Errors
///
/// Returns an error message when the peer refused `version.get` or returned no string `version`.
pub fn parse_query_version_outcome(outcome: &Value) -> Result<String, String> {
    let obj = outcome
        .as_object()
        .ok_or_else(|| MISSING_VERSION_STRING_ERROR.to_owned())?;
    if obj.get("result").and_then(Value::as_str) == Some("error") {
        let msg = obj
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| obj.get("code").and_then(Value::as_str))
            .unwrap_or("")
            .to_owned();
        return Err(msg);
    }
    obj.get("version")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| MISSING_VERSION_STRING_ERROR.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_wire_mesh_core_version_when_string() {
        let adv1: Map<String, Value> =
            serde_json::from_value(json!({ "wire-mesh/version": "1.50.0" })).expect("map");
        let adv2: Map<String, Value> =
            serde_json::from_value(json!({ "wire-mesh/version": 42 })).expect("map");
        let list = [
            KnownDeviceAdvertSummary {
                device_id: "d1",
                advert: &adv1,
            },
            KnownDeviceAdvertSummary {
                device_id: "d2",
                advert: &adv2,
            },
        ];
        assert_eq!(
            extract_peer_wire_mesh_core_version(&list, "d1"),
            Some("1.50.0".to_owned())
        );
        assert_eq!(extract_peer_wire_mesh_core_version(&list, "d2"), None);
        assert_eq!(extract_peer_wire_mesh_core_version(&list, "missing"), None);
    }

    #[test]
    fn validates_agent_comms_versions_strictly() {
        assert_eq!(
            parse_agent_comms_versions_advert(&json!({ "ccPeer": "1.0.0" })),
            None
        );
        assert_eq!(
            parse_agent_comms_versions_advert(&json!({ "agentComms": "3.0.0", "ccPeer": 7 })),
            None
        );
        assert_eq!(
            parse_agent_comms_versions_advert(&json!({ "agentComms": "3.0.0" })),
            Some(AgentCommsVersionsAdvert {
                agent_comms: "3.0.0".to_owned(),
                cc_peer: None,
            })
        );
        assert_eq!(
            parse_agent_comms_versions_advert(&json!({ "agentComms": "3.0.0", "ccPeer": "1.5.0" })),
            Some(AgentCommsVersionsAdvert {
                agent_comms: "3.0.0".to_owned(),
                cc_peer: Some("1.5.0".to_owned()),
            })
        );
    }

    #[test]
    fn parses_query_version_outcomes() {
        assert_eq!(
            parse_query_version_outcome(&json!({ "result": "ok", "version": "1.2.3" })),
            Ok("1.2.3".to_owned())
        );
        assert_eq!(
            parse_query_version_outcome(
                &json!({ "result": "error", "code": "unsupported", "message": "nope" })
            ),
            Err("nope".to_owned())
        );
        assert_eq!(
            parse_query_version_outcome(&json!({ "result": "error", "code": "timeout" })),
            Err("timeout".to_owned())
        );
        assert_eq!(
            parse_query_version_outcome(&json!({ "result": "ok" })),
            Err(MISSING_VERSION_STRING_ERROR.to_owned())
        );
    }
}
