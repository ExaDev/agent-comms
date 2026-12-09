//! Mesh connection graph assembly and `path.trace` response/routing (`#199`, `#201`, `#216`, `#508`).

use std::collections::HashSet;

use serde::Serialize;
use serde_json::{Value, json};
use wire_mesh_core::domain::path_trace::build_path_trace_response;
use wire_mesh_core::domain::room_path::device_id_to_hex;
use wire_mesh_core::domain::topology::{
    DirectoryEntry, TOPOLOGY_PEERS_GOSSIP_KEY, TopologyEdge, assemble_topology_graph,
};
use wire_mesh_wire::identity::{DeviceId, IdentityKey};
use wire_mesh_wire::introspection::{RelayedPeer, TopologyPeers};
use wire_mesh_wire::minicbor;
use wire_mesh_wire::transport::PeerAdvert;
use wire_mesh_wire::value::{CanonicalMap, CborValue};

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

/// Computes the `path.trace` manage outcome JSON using `wire_mesh_core::domain::path_trace`.
#[must_use]
pub fn handle_path_trace_request(relayed: bool, relay_hub_address: Option<&str>) -> Value {
    let outcome = build_path_trace_response(relayed, relay_hub_address);
    let wire_mesh_wire::management::ManageOutcome::Ok(ok) = outcome else {
        return json!({ "result": "error", "code": "internal_error" });
    };
    let Ok(parsed) = wire_mesh_wire::introspection::PathTraceOk::from_ok(&ok) else {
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
}
