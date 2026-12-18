//! Rendering the `list_agents` table, rooms/versions sublines, and machine sections (`#500`).

use std::collections::HashMap;

use agent_comms_types::{AgentIdentity, AgentStatus, OrderedMap, Visibility};
use serde::Deserialize;

use crate::agent_registry::details_shared;
use crate::agent_table::{AgentTableRow, agent_table};
use crate::machine_list_groups::group_agents_by_machine;
use crate::naming_actions::NamingActionResult;
use crate::version_report::{PeerVersions, format_listed_agent_versions};

/// Cached agent details fetched over `agent.details` for a hub-only agent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedAgentDetailsInput {
    pub cwd: String,
    pub room_paths: Vec<String>,
}

/// Complete rendering input passed to [`render_agent_list`].
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderAgentListInput {
    pub agents: Vec<AgentIdentity>,
    pub self_id: String,
    pub home_dir: String,
    pub agent_names_beside_id: OrderedMap<String>,
    pub cached_details: OrderedMap<CachedAgentDetailsInput>,
    pub versions: OrderedMap<PeerVersions>,
    #[serde(default)]
    pub machines: Option<OrderedMap<String>>,
    #[serde(default)]
    pub own_machine: Option<String>,
    #[serde(default)]
    pub machine_labels: OrderedMap<String>,
}

const fn status_str(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Active => "active",
        AgentStatus::Idle => "idle",
        AgentStatus::Busy => "busy",
        AgentStatus::Offline => "offline",
    }
}

const fn visibility_str(vis: Visibility) -> &'static str {
    match vis {
        Visibility::Visible => "visible",
        Visibility::Hidden => "hidden",
        Visibility::Ghost => "ghost",
    }
}

/// Replaces a leading `home_dir` prefix with `~` when `home_dir` is non-empty.
#[must_use]
pub fn abbreviate_cwd(cwd: &str, home_dir: &str) -> String {
    if !home_dir.is_empty()
        && let Some(rest) = cwd.strip_prefix(home_dir)
    {
        format!("~{rest}")
    } else {
        cwd.to_owned()
    }
}

/// Renders the `list_agents` output from pre-resolved per-agent and per-machine names.
#[must_use]
pub fn render_agent_list(input: &RenderAgentListInput) -> NamingActionResult {
    let rows: Vec<AgentTableRow> = input
        .agents
        .iter()
        .map(|agent| {
            let asked = input.cached_details.get(&agent.id);
            let shared = details_shared(agent) || asked.is_some();
            let raw_cwd = asked.map_or(agent.cwd.as_str(), |d| d.cwd.as_str());
            let cwd_part = if shared {
                abbreviate_cwd(raw_cwd, &input.home_dir)
            } else {
                "(not shared)".to_owned()
            };
            let you_suffix = if agent.id == input.self_id {
                " (you)"
            } else {
                ""
            };
            AgentTableRow {
                id: agent.id.clone(),
                name: input
                    .agent_names_beside_id
                    .get(&agent.id)
                    .cloned()
                    .unwrap_or_default(),
                harness: agent.harness.clone(),
                status: status_str(agent.status).to_owned(),
                visibility: visibility_str(agent.visibility).to_owned(),
                cwd: format!("{cwd_part}{you_suffix}"),
            }
        })
        .collect();

    let table = agent_table(&rows);
    let mut described_by_id: HashMap<&str, String> = HashMap::with_capacity(input.agents.len());
    for (idx, agent) in input.agents.iter().enumerate() {
        let asked = input.cached_details.get(&agent.id);
        let shared = details_shared(agent) || asked.is_some();
        let room_paths: &[String] = asked.map_or(agent.subscribed_rooms.as_slice(), |d| {
            d.room_paths.as_slice()
        });
        let rooms = if !shared {
            "not shared".to_owned()
        } else if room_paths.is_empty() {
            "none".to_owned()
        } else {
            room_paths.join(", ")
        };
        let versions = input
            .versions
            .get(&agent.id)
            .map(format_listed_agent_versions)
            .unwrap_or_else(|| format_listed_agent_versions(&PeerVersions::default()));
        let line = table.lines.get(idx).map_or("", String::as_str);
        described_by_id.insert(
            agent.id.as_str(),
            format!("{line}\n        Rooms: {rooms}\n        Versions: {versions}"),
        );
    }

    let agent_ids: Vec<String> = input.agents.iter().map(|a| a.id.clone()).collect();
    let machines_map: Option<HashMap<String, String>> = input.machines.as_ref().map(|om| {
        om.iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<HashMap<String, String>>()
    });
    let groups = group_agents_by_machine(
        &agent_ids,
        machines_map.as_ref(),
        input.own_machine.as_deref(),
        |machine_id| {
            input
                .machine_labels
                .get(machine_id)
                .cloned()
                .unwrap_or_default()
        },
    );

    let body = groups
        .into_iter()
        .map(|group| {
            let formatted_rows: Vec<String> = group
                .agents
                .iter()
                .filter_map(|id| {
                    described_by_id
                        .get(id.as_str())
                        .map(|desc| format!("  {desc}"))
                })
                .collect();
            match group.heading {
                None => formatted_rows.join("\n"),
                Some(heading) => {
                    let mut section = Vec::with_capacity(1 + formatted_rows.len());
                    section.push(format!("  {heading}"));
                    section.extend(formatted_rows);
                    section.join("\n")
                }
            }
        })
        .collect::<Vec<String>>()
        .join("\n");

    NamingActionResult {
        content: format!("Agents:\n  {}\n{}", table.header, body),
        is_error: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_agent(id: &str, name: &str, cwd: &str) -> AgentIdentity {
        AgentIdentity {
            id: id.to_owned(),
            version: 1.0,
            name: name.to_owned(),
            harness: "pi".to_owned(),
            cwd: cwd.to_owned(),
            pid: 1.0,
            started_at: "2026-01-01T00:00:00.000Z".to_owned(),
            visibility: Visibility::Visible,
            status: AgentStatus::Active,
            tags: vec![],
            subscribed_rooms: if cwd.is_empty() {
                vec![]
            } else {
                vec!["room-a".to_owned()]
            },
        }
    }

    #[test]
    fn renders_home_abbreviation_unshared_cached_details_and_machine_groups() {
        let a1 = sample_agent("a".repeat(64).as_str(), "self", "/home/u/proj");
        let a2 = sample_agent("b".repeat(64).as_str(), "remote", "");
        let m1 = "1".repeat(64);
        let input = RenderAgentListInput {
            agents: vec![a1.clone(), a2.clone()],
            self_id: a1.id.clone(),
            home_dir: "/home/u".to_owned(),
            agent_names_beside_id: OrderedMap::from(vec![
                (a1.id.clone(), "\"self\"".to_owned()),
                (a2.id.clone(), "\"remote\"".to_owned()),
            ]),
            cached_details: OrderedMap::default(),
            versions: OrderedMap::from(vec![(
                a1.id.clone(),
                PeerVersions {
                    agent_comms: Some("10.0.0".to_owned()),
                    wire_mesh_core: Some("4.4.2".to_owned()),
                    cc_peer: None,
                },
            )]),
            machines: Some(OrderedMap::from(vec![(a1.id.clone(), m1.clone())])),
            own_machine: Some(m1.clone()),
            machine_labels: OrderedMap::from(vec![(m1, "box".to_owned())]),
        };

        let rendered = render_agent_list(&input);
        assert!(!rendered.is_error);
        assert!(rendered.content.contains("~/proj (you)"));
        assert!(rendered.content.contains("(not shared)"));
        assert!(rendered.content.contains("Rooms: not shared"));
        assert!(rendered.content.contains("Rooms: room-a"));
        assert!(rendered.content.contains("  Machine box (this machine):"));
        assert!(rendered.content.contains("  Machine not proven:"));
    }
}
