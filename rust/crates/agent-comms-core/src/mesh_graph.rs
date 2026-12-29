//! Mesh connection graph assembly and `path.trace` response/routing (`#199`, `#201`, `#216`, `#508`).

use std::collections::HashSet;

use serde::Serialize;
use serde_json::{Value, json};
use wire_mesh_kernel::domain::path_trace::build_path_trace_response;
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::domain::topology::{
    DirectoryEntry, TOPOLOGY_PEERS_GOSSIP_KEY, TopologyEdge, assemble_topology_graph,
};
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::introspection::{RelayedPeer, TopologyPeers};
use wire_mesh_kernel::wire::minicbor;
use wire_mesh_kernel::wire::transport::PeerAdvert;
use wire_mesh_kernel::wire::value::{CanonicalMap, CborValue};

/// Hex-addressed edge of the assembled mesh connection graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MeshGraphEdge {
    Direct {
        from: String,
        to: String,
    },
    Relay {
        from: String,
        to: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        via: Option<String>,
    },
}

/// Hex-addressed mesh topology graph with every edge endpoint unioned into `nodes`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshGraph {
    pub nodes: Vec<String>,
    pub edges: Vec<MeshGraphEdge>,
}

/// Routing selection for `traceMeshPath`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TracePathRoute {
    Direct,
    Hub,
    NotConnected,
}

/// Builds a synthetic [`DirectoryEntry`] carrying optional `TopologyPeers` under `topology/peers`.
#[must_use]
pub fn build_topology_directory_entry(
    device: DeviceId,
    direct: Vec<DeviceId>,
    relayed: Vec<RelayedPeer>,
) -> DirectoryEntry {
    let mut extra = CanonicalMap::new();
    let topology = TopologyPeers { direct, relayed };
    if let Ok(bytes) = minicbor::to_vec(&topology)
        && let Ok(cbor) = minicbor::decode::<CborValue>(&bytes)
    {
        let _ = extra.insert(TOPOLOGY_PEERS_GOSSIP_KEY.to_owned(), cbor);
    }
    DirectoryEntry {
        device,
        advert: PeerAdvert {
            device,
            addresses: Vec::new(),
            snapshot_seconds: 0,
            identity_key: IdentityKey {
                alg: -7,
                public_key: Vec::new(),
            },
            signature: Vec::new(),
            extra,
        },
    }
}

/// Assembles a best-effort [`MeshGraph`] from `directory`, unioning every edge's `from`/`to`/`via`
/// into `nodes` without duplicates so force layouts and tables see declared endpoints only.
#[must_use]
pub fn compute_mesh_graph(directory: &[DirectoryEntry]) -> MeshGraph {
    let graph = assemble_topology_graph(directory);
    let mut seen_nodes = HashSet::new();
    let mut nodes = Vec::new();
    let mut push_node = |hex: String| {
        if seen_nodes.insert(hex.clone()) {
            nodes.push(hex);
        }
    };

    for dev in &graph.nodes {
        push_node(device_id_to_hex(dev));
    }

    let mut edges = Vec::with_capacity(graph.edges.len());
    for edge in graph.edges {
        match edge {
            TopologyEdge::Direct { from, to } => {
                let from_hex = device_id_to_hex(&from);
                let to_hex = device_id_to_hex(&to);
                push_node(from_hex.clone());
                push_node(to_hex.clone());
                edges.push(MeshGraphEdge::Direct {
                    from: from_hex,
                    to: to_hex,
                });
            }
            TopologyEdge::Relay { from, to, via } => {
                let from_hex = device_id_to_hex(&from);
                let to_hex = device_id_to_hex(&to);
                let via_hex = via.as_ref().map(device_id_to_hex);
                push_node(from_hex.clone());
                push_node(to_hex.clone());
                if let Some(ref v) = via_hex {
                    push_node(v.clone());
                }
                edges.push(MeshGraphEdge::Relay {
                    from: from_hex,
                    to: to_hex,
                    via: via_hex,
                });
            }
        }
    }

    MeshGraph { nodes, edges }
}

/// Computes the `path.trace` manage outcome JSON using `wire_mesh_kernel::domain::path_trace`.
#[must_use]
pub fn handle_path_trace_request(relayed: bool, relay_hub_address: Option<&str>) -> Value {
    let outcome = build_path_trace_response(relayed, relay_hub_address);
    let wire_mesh_kernel::wire::management::ManageOutcome::Ok(ok) = outcome else {
        return json!({ "result": "error", "code": "internal_error" });
    };
    let Ok(parsed) = wire_mesh_kernel::wire::introspection::PathTraceOk::from_ok(&ok) else {
        return json!({ "result": "error", "code": "malformed" });
    };
    let mut obj = serde_json::Map::new();
    obj.insert("result".to_owned(), Value::String("ok".to_owned()));
    obj.insert("relayed".to_owned(), Value::Bool(parsed.relayed));
    if let Some(addr) = parsed.hub_address {
        obj.insert("hub-address".to_owned(), Value::String(addr));
    }
    Value::Object(obj)
}

/// Chooses direct, hub-relayed, or offline route for `traceMeshPath`.
#[must_use]
pub const fn plan_trace_mesh_path(has_direct_session: bool, hub_connected: bool) -> TracePathRoute {
    if has_direct_session {
        TracePathRoute::Direct
    } else if hub_connected {
        TracePathRoute::Hub
    } else {
        TracePathRoute::NotConnected
    }
}

/// Result returned by `traceMeshPath` when neither direct session nor hub connection exists.
#[must_use]
pub fn not_connected_trace_result() -> Value {
    json!({
        "rttMs": 0,
        "local": { "relayed": false },
        "outcome": { "result": "error", "code": "not_connected" },
    })
}

fn parse_device_id_value(val: &Value) -> Option<DeviceId> {
    if let Some(hex) = val.as_str() {
        return wire_mesh_kernel::domain::room_path::device_id_from_hex(hex);
    }
    if let Some(arr) = val.as_array()
        && arr.len() == 32
    {
        let mut bytes = [0u8; 32];
        for (slot, item) in bytes.iter_mut().zip(arr.iter()) {
            let num = item.as_u64()?;
            *slot = u8::try_from(num).ok()?;
        }
        return Some(DeviceId(bytes));
    }
    None
}

/// Assembles a [`MeshGraph`] from `(device_hex, raw_advert_json)` tuples (native `MeshNode::list_known_devices` output).
#[must_use]
pub fn compute_mesh_graph_from_adverts(known_devices: &[(String, Value)]) -> MeshGraph {
    let mut directory = Vec::with_capacity(known_devices.len());
    for (device_hex, advert) in known_devices {
        let Some(device) = wire_mesh_kernel::domain::room_path::device_id_from_hex(device_hex)
            .or_else(|| advert.get("device").and_then(parse_device_id_value))
        else {
            continue;
        };

        let mut direct = Vec::new();
        let mut relayed = Vec::new();
        if let Some(topo) = advert
            .get(TOPOLOGY_PEERS_GOSSIP_KEY)
            .and_then(Value::as_object)
        {
            if let Some(items) = topo.get("direct").and_then(Value::as_array)
                && items.iter().all(|v| parse_device_id_value(v).is_some())
            {
                direct = items.iter().filter_map(parse_device_id_value).collect();
            }
            if let Some(items) = topo.get("relayed").and_then(Value::as_array) {
                let mut valid = true;
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    let Some(obj) = item.as_object() else {
                        valid = false;
                        break;
                    };
                    let Some(dev) = obj.get("device").and_then(parse_device_id_value) else {
                        valid = false;
                        break;
                    };
                    let via = match obj.get("via") {
                        None | Some(Value::Null) => None,
                        Some(v) => match parse_device_id_value(v) {
                            Some(id) => Some(id),
                            None => {
                                valid = false;
                                break;
                            }
                        },
                    };
                    parsed.push(RelayedPeer { device: dev, via });
                }
                if valid {
                    relayed = parsed;
                }
            }
        }
        directory.push(build_topology_directory_entry(device, direct, relayed));
    }
    compute_mesh_graph(&directory)
}

fn cbor_value_to_json(val: &CborValue) -> Value {
    match val {
        CborValue::Null => Value::Null,
        CborValue::Bool(b) => Value::Bool(*b),
        CborValue::Int(i) => Value::Number((*i).into()),
        CborValue::UInt(u) => Value::Number((*u).into()),
        CborValue::Bytes(b) => Value::Array(b.iter().map(|v| Value::Number((*v).into())).collect()),
        CborValue::Text(s) => Value::String(s.clone()),
        CborValue::Array(arr) => Value::Array(arr.iter().map(cbor_value_to_json).collect()),
        CborValue::Map(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                if let CborValue::Text(s) = k {
                    obj.insert(s.clone(), cbor_value_to_json(v));
                }
            }
            Value::Object(obj)
        }
    }
}

/// Converts a `wire_mesh_kernel::domain::path_trace::PathTraceResult` into the TS `MeshTraceResult` JSON object.
#[must_use]
pub fn format_mesh_trace_result_json(
    result: &wire_mesh_kernel::domain::path_trace::PathTraceResult,
) -> Value {
    let mut local = serde_json::Map::new();
    local.insert("relayed".to_owned(), Value::Bool(result.local.relayed));
    if let Some(addr) = &result.local.hub_address {
        local.insert("hubAddress".to_owned(), Value::String(addr.clone()));
    }

    let mut root = serde_json::Map::new();
    root.insert("rttMs".to_owned(), Value::Number(result.rtt_ms.into()));
    root.insert("local".to_owned(), Value::Object(local));

    if let Some(remote) = &result.remote {
        let mut r_obj = serde_json::Map::new();
        r_obj.insert("relayed".to_owned(), Value::Bool(remote.relayed));
        if let Some(addr) = &remote.hub_address {
            r_obj.insert("hubAddress".to_owned(), Value::String(addr.clone()));
        }
        root.insert("remote".to_owned(), Value::Object(r_obj));
    }

    let outcome_val = match &result.outcome {
        wire_mesh_kernel::wire::management::ManageOutcome::Ok(ok) => {
            let mut obj = serde_json::Map::new();
            obj.insert("result".to_owned(), Value::String("ok".to_owned()));
            for (k, v) in ok.extra.iter() {
                obj.insert(k.clone(), cbor_value_to_json(v));
            }
            Value::Object(obj)
        }
        wire_mesh_kernel::wire::management::ManageOutcome::Error(err) => {
            let mut obj = serde_json::Map::new();
            obj.insert("result".to_owned(), Value::String("error".to_owned()));
            obj.insert("code".to_owned(), Value::String(err.code.clone()));
            if let Some(msg) = &err.message {
                obj.insert("message".to_owned(), Value::String(msg.clone()));
            }
            Value::Object(obj)
        }
    };
    root.insert("outcome".to_owned(), outcome_val);

    Value::Object(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_graph_unions_undeclared_endpoints_and_deduplicates_nodes() {
        let a = DeviceId([0xaa; 32]);
        let b = DeviceId([0xbb; 32]);
        let c = DeviceId([0xcc; 32]);

        let entry_a = build_topology_directory_entry(
            a,
            vec![b],
            vec![RelayedPeer {
                device: c,
                via: Some(b),
            }],
        );
        let graph = compute_mesh_graph(&[entry_a]);
        assert_eq!(
            graph.nodes,
            vec![
                device_id_to_hex(&a),
                device_id_to_hex(&b),
                device_id_to_hex(&c),
            ]
        );
        assert_eq!(graph.edges.len(), 2);
    }

    #[test]
    fn handle_path_trace_includes_hub_address_only_when_relayed() {
        assert_eq!(
            handle_path_trace_request(true, Some("wss://hub.example/")),
            json!({ "result": "ok", "relayed": true, "hub-address": "wss://hub.example/" })
        );
        assert_eq!(
            handle_path_trace_request(true, None),
            json!({ "result": "ok", "relayed": true })
        );
        assert_eq!(
            handle_path_trace_request(false, Some("wss://hub.example/")),
            json!({ "result": "ok", "relayed": false })
        );
    }

    #[test]
    fn compute_graph_from_adverts_supports_hex_and_byte_arrays() {
        let a_hex = "aa".repeat(32);
        let b_hex = "bb".repeat(32);
        let c_bytes: Vec<u8> = vec![0xcc; 32];
        let advert = json!({
            "device": a_hex,
            "topology/peers": {
                "direct": [b_hex],
                "relayed": [{ "device": c_bytes, "via": b_hex }]
            }
        });
        let graph = compute_mesh_graph_from_adverts(&[(a_hex.clone(), advert)]);
        assert_eq!(graph.nodes, vec![a_hex, b_hex, "cc".repeat(32)]);
        assert_eq!(graph.edges.len(), 2);
    }

    #[test]
    fn format_mesh_trace_result_serializes_ok_and_error() {
        use wire_mesh_kernel::domain::path_trace::{
            PathTraceLocal, PathTraceRemote, PathTraceResult,
        };
        use wire_mesh_kernel::wire::management::{ManageError, ManageOk, ManageOutcome};

        let mut extra = CanonicalMap::new();
        let _ = extra.insert("relayed".to_owned(), CborValue::Bool(true));
        let _ = extra.insert(
            "hub-address".to_owned(),
            CborValue::Text("wss://hub.example/".to_owned()),
        );
        let ok_res = PathTraceResult {
            rtt_ms: 17,
            local: PathTraceLocal {
                relayed: true,
                hub_address: Some("wss://hub.local/".to_owned()),
            },
            remote: Some(PathTraceRemote {
                relayed: false,
                hub_address: None,
            }),
            outcome: ManageOutcome::Ok(ManageOk { extra }),
        };
        let encoded_ok = format_mesh_trace_result_json(&ok_res);
        assert_eq!(encoded_ok["rttMs"], 17);
        assert_eq!(encoded_ok["local"]["relayed"], true);
        assert_eq!(encoded_ok["local"]["hubAddress"], "wss://hub.local/");
        assert_eq!(encoded_ok["remote"]["relayed"], false);
        assert_eq!(encoded_ok["outcome"]["result"], "ok");
        assert_eq!(encoded_ok["outcome"]["hub-address"], "wss://hub.example/");

        let err_res = PathTraceResult {
            rtt_ms: 0,
            local: PathTraceLocal {
                relayed: false,
                hub_address: None,
            },
            remote: None,
            outcome: ManageOutcome::Error(ManageError {
                code: "not_connected".to_owned(),
                message: Some("offline".to_owned()),
            }),
        };
        let encoded_err = format_mesh_trace_result_json(&err_res);
        assert_eq!(encoded_err["outcome"]["result"], "error");
        assert_eq!(encoded_err["outcome"]["code"], "not_connected");
        assert_eq!(encoded_err["outcome"]["message"], "offline");
        assert!(encoded_err.get("remote").is_none());
    }
}
