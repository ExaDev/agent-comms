//! Trusted-peer `agent.details` verb handler, parser, cache, and background refresh (`#323`, `#508`).

use std::collections::{HashMap, HashSet};

use agent_comms_types::AgentIdentity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent_registry::details_shared;
use crate::room_discovery::HostedRoomAdvert;

/// Inner `params.verb` dispatched by `room-router` for `agent.details`.
pub const AGENT_DETAILS_VERB: &str = "agent.details";

/// Outer `manage-command.verb` carrying an `agent.details` request.
pub const AGENT_DETAILS_CAPABILITY_VERB: &str = "agent:details";

/// Total route-retry deadline in milliseconds when fetching remote agent details (30 seconds).
pub const DETAILS_ROUTE_WAIT_MS: f64 = 30_000.0;

/// Delay in milliseconds between transient route retries when fetching details (250 ms).
pub const DETAILS_ROUTE_RETRY_MS: f64 = 250.0;

/// Room metadata carried inside an `agent.details` response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDetailsRoom {
    pub path: String,
    pub name: String,
    pub description: String,
}

/// Private agent details fetched from a trusted peer over an end-to-end session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDetails {
    pub cwd: String,
    pub tags: Vec<String>,
    pub rooms: Vec<AgentDetailsRoom>,
}

/// Builds the response payload for an incoming `agent.details` manage request.
#[must_use]
pub fn handle_agent_details_request(is_trusted: bool, details: Option<&AgentDetails>) -> Value {
    if !is_trusted {
        return json!({ "result": "error", "code": "untrusted_requester" });
    }
    let Some(details) = details else {
        return json!({ "result": "error", "code": "no_agent" });
    };
    json!({
        "result": "ok",
        "cwd": details.cwd,
        "tags": details.tags,
        "rooms": details.rooms,
    })
}

/// Narrows a raw `ManageOutcome` value into valid `AgentDetails`, or `None` when refused or malformed.
#[must_use]
pub fn parse_agent_details(outcome: &Value) -> Option<AgentDetails> {
    let obj = outcome.as_object()?;
    if obj.get("result").and_then(Value::as_str) != Some("ok") {
        return None;
    }
    let cwd = obj.get("cwd")?.as_str()?.to_owned();
    let tags_arr = obj.get("tags")?.as_array()?;
    let mut tags = Vec::with_capacity(tags_arr.len());
    for tag in tags_arr {
        tags.push(tag.as_str()?.to_owned());
    }
    let rooms_arr = obj.get("rooms")?.as_array()?;
    let mut rooms = Vec::with_capacity(rooms_arr.len());
    for room in rooms_arr {
        let r = room.as_object()?;
        rooms.push(AgentDetailsRoom {
            path: r.get("path")?.as_str()?.to_owned(),
            name: r.get("name")?.as_str()?.to_owned(),
            description: r.get("description")?.as_str()?.to_owned(),
        });
    }
    Some(AgentDetails { cwd, tags, rooms })
}

/// Builds this bridge's own [`AgentDetails`] answer from its registered agent and hosted rooms.
#[must_use]
pub fn own_agent_details_of(
    cwd: &str,
    tags: &[String],
    hosted_rooms: &[HostedRoomAdvert],
) -> AgentDetails {
    AgentDetails {
        cwd: cwd.to_owned(),
        tags: tags.to_vec(),
        rooms: hosted_rooms
            .iter()
            .map(|room| AgentDetailsRoom {
                path: room.path.clone(),
                name: room.name.clone(),
                description: room.description.clone().unwrap_or_default(),
            })
            .collect(),
    }
}

/// Lightweight agent summary `(id, cwd)` for refresh planning.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshAgentSummary {
    pub id: String,
    #[serde(default)]
    pub cwd: String,
}

/// Returns which listed agents need a background fetch (`to_fetch`) and which IDs should remain cached (`shown`).
#[must_use]
pub fn plan_agent_details_refresh<F>(
    agents: &[AgentIdentity],
    self_peer_id: &str,
    is_trusted: F,
) -> (Vec<String>, Vec<String>)
where
    F: Fn(&str) -> bool,
{
    let mut shown = Vec::with_capacity(agents.len());
    let mut to_fetch = Vec::new();
    for agent in agents {
        shown.push(agent.id.clone());
        if agent.id == self_peer_id || details_shared(agent) || !is_trusted(&agent.id) {
            continue;
        }
        to_fetch.push(agent.id.clone());
    }
    (shown, to_fetch)
}

/// Plans agent-details refresh from lightweight `{ id, cwd }` summaries.
#[must_use]
pub fn plan_agent_details_refresh_summaries<F>(
    agents: &[RefreshAgentSummary],
    self_peer_id: &str,
    is_trusted: F,
) -> (Vec<String>, Vec<String>)
where
    F: Fn(&str) -> bool,
{
    let mut shown = Vec::with_capacity(agents.len());
    let mut to_fetch = Vec::new();
    for agent in agents {
        shown.push(agent.id.clone());
        if agent.id == self_peer_id || !agent.cwd.is_empty() || !is_trusted(&agent.id) {
            continue;
        }
        to_fetch.push(agent.id.clone());
    }
    (shown, to_fetch)
}

/// Returns whether a failed `agent.details` response is transient (`no_route`, `not_connected`, `timeout`).
#[must_use]
pub fn is_transient_details_outcome(outcome: &Value) -> bool {
    let Some(obj) = outcome.as_object() else {
        return false;
    };
    if obj.get("result").and_then(Value::as_str) != Some("error") {
        return false;
    }
    matches!(
        obj.get("code").and_then(Value::as_str),
        Some("no_route" | "not_connected" | "timeout")
    )
}

/// In-memory cache of details fetched from trusted remote peers, retained across the latest listing.
#[derive(Clone, Debug, Default)]
pub struct AgentDetailsCache {
    entries: HashMap<String, AgentDetails>,
}

impl AgentDetailsCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, agent_id: &str, details: AgentDetails) {
        self.entries.insert(agent_id.to_owned(), details);
    }

    #[must_use]
    pub fn get(&self, agent_id: &str) -> Option<&AgentDetails> {
        self.entries.get(agent_id)
    }

    pub fn retain(&mut self, agent_ids: &HashSet<String>) {
        self.entries.retain(|id, _| agent_ids.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_comms_types::{AgentStatus, Visibility};

    fn sample_details() -> AgentDetails {
        AgentDetails {
            cwd: "/test/b".into(),
            tags: vec!["nightly".into()],
            rooms: vec![AgentDetailsRoom {
                path: "b-room".into(),
                name: "B".into(),
                description: "desc".into(),
            }],
        }
    }

    #[test]
    fn handler_parser_and_cache_behave_as_specified() {
        assert_eq!(
            handle_agent_details_request(false, Some(&sample_details())),
            json!({ "result": "error", "code": "untrusted_requester" })
        );
        assert_eq!(
            handle_agent_details_request(true, None),
            json!({ "result": "error", "code": "no_agent" })
        );
        let ok = handle_agent_details_request(true, Some(&sample_details()));
        assert_eq!(parse_agent_details(&ok), Some(sample_details()));
        assert_eq!(
            parse_agent_details(
                &json!({ "result": "ok", "cwd": "/x", "tags": "bad", "rooms": [] })
            ),
            None
        );

        let mut cache = AgentDetailsCache::new();
        cache.set("gone", sample_details());
        cache.set("kept", sample_details());
        cache.retain(&HashSet::from(["kept".to_owned()]));
        assert_eq!(cache.get("gone"), None);
        assert!(cache.get("kept").is_some());
    }

    #[test]
    fn refresh_filters_self_already_shared_and_untrusted() {
        let make = |id: &str, cwd: &str| AgentIdentity {
            id: id.into(),
            version: 1.0,
            name: id.into(),
            harness: "test".into(),
            cwd: cwd.into(),
            pid: 1.0,
            started_at: "2026-01-01T00:00:00.000Z".into(),
            visibility: Visibility::Visible,
            status: AgentStatus::Active,
            tags: Vec::new(),
            subscribed_rooms: Vec::new(),
        };
        let (shown, to_fetch) = plan_agent_details_refresh(
            &[
                make("self", ""),
                make("untrusted", ""),
                make("shared", "/already"),
                make("trusted", ""),
            ],
            "self",
            |id| id == "trusted" || id == "shared",
        );
        assert_eq!(shown.len(), 4);
        assert_eq!(to_fetch, vec!["trusted".to_owned()]);
        assert!(is_transient_details_outcome(
            &json!({ "result": "error", "code": "no_route" })
        ));
        assert!(!is_transient_details_outcome(
            &json!({ "result": "error", "code": "untrusted_requester" })
        ));
    }
}
