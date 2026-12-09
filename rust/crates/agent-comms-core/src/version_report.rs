//! Version reporting helpers for `whoami`, `list_agents`, and `query_version`.

use serde::{Deserialize, Serialize};

/// Versions published or queried for a peer agent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerVersions {
    #[serde(default)]
    pub agent_comms: Option<String>,
    #[serde(default)]
    pub wire_mesh_core: Option<String>,
    #[serde(default)]
    pub cc_peer: Option<String>,
}

/// Result returned by [`handle_query_version`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryVersionResult {
    pub content: String,
    pub is_error: bool,
}

/// Formats `whoami` version lines from package versions.
#[must_use]
pub fn format_self_version_lines(versions: &PeerVersions) -> Vec<String> {
    let mut lines = vec![
        format!(
            "agent-comms: {}",
            versions.agent_comms.as_deref().unwrap_or("unknown")
        ),
        format!(
            "wire-mesh-core: {}",
            versions.wire_mesh_core.as_deref().unwrap_or("unknown")
        ),
    ];
    if let Some(cc) = &versions.cc_peer {
        lines.push(format!("cc-peer: {cc}"));
    }
    lines
}

/// Formats a compact parenthetical version summary (`(agent-comms X, wire-mesh-core Y)`).
#[must_use]
pub fn format_listed_agent_versions(versions: &PeerVersions) -> String {
    let ac = versions.agent_comms.as_deref().unwrap_or("unknown");
    let wmc = versions.wire_mesh_core.as_deref().unwrap_or("unknown");
    match versions.cc_peer.as_deref() {
        Some(cc) => format!("agent-comms {ac}, wire-mesh-core {wmc}, cc-peer {cc}"),
        None => format!("agent-comms {ac}, wire-mesh-core {wmc}"),
    }
}

/// Formats a `query_version` tool response given an optional mesh store query outcome.
#[must_use]
pub fn handle_query_version(
    outcome: Option<Result<&str, &str>>,
    device: &str,
) -> QueryVersionResult {
    match outcome {
        None => QueryVersionResult {
            content:
                "query_version requires a mesh-backed store (this session is running on FileStore)"
                    .to_owned(),
            is_error: true,
        },
        Some(Ok(version)) => QueryVersionResult {
            content: format!("{device} is running wire-mesh-core {version}."),
            is_error: false,
        },
        Some(Err(err)) => QueryVersionResult {
            content: format!("Failed to query {device}'s version: {err}"),
            is_error: true,
        },
    }
}
