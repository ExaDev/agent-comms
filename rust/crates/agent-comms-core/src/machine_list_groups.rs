//! Agent grouping by machine provenance for `list_agents`.

use std::cmp::Ordering;
use std::collections::HashMap;

use serde::Serialize;

use crate::ordering::compare_code_units;

/// One heading-and-agent-list section produced by [`group_agents_by_machine`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentMachineGroup {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub agents: Vec<String>,
}

/// Groups `agents` by their proven machine identity (local machine first, then sorted machine IDs,
/// then agents without a proven machine). Returns a single unheaded group if no agent has provenance.
#[must_use]
pub fn group_agents_by_machine<F>(
    agents: &[String],
    machines: Option<&HashMap<String, String>>,
    own_machine: Option<&str>,
    mut namer: F,
) -> Vec<AgentMachineGroup>
where
    F: FnMut(&str) -> String,
{
    let Some(map) = machines else {
        return vec![AgentMachineGroup {
            heading: None,
            agents: agents.to_vec(),
        }];
    };

    let mut by_machine: HashMap<&str, Vec<String>> = HashMap::new();
    let mut unplaced: Vec<String> = Vec::new();
    for agent in agents {
        if let Some(machine_id) = map.get(agent) {
            by_machine
                .entry(machine_id.as_str())
                .or_default()
                .push(agent.clone());
        } else {
            unplaced.push(agent.clone());
        }
    }

    if by_machine.is_empty() {
        return vec![AgentMachineGroup {
            heading: None,
            agents: agents.to_vec(),
        }];
    }

    let mut machine_ids: Vec<&str> = by_machine.keys().copied().collect();
    machine_ids.sort_by(|a, b| {
        let a_own = own_machine == Some(*a);
        let b_own = own_machine == Some(*b);
        if a_own != b_own {
            return if a_own {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        match compare_code_units(a, b) {
            -1 => Ordering::Less,
            1 => Ordering::Greater,
            _ => Ordering::Equal,
        }
    });

    let mut groups: Vec<AgentMachineGroup> = machine_ids
        .into_iter()
        .map(|machine_id| {
            let label = namer(machine_id);
            let suffix = if own_machine == Some(machine_id) {
                " (this machine)"
            } else {
                ""
            };
            AgentMachineGroup {
                heading: Some(format!("Machine {label}{suffix}:")),
                agents: by_machine.remove(machine_id).unwrap_or_default(),
            }
        })
        .collect();

    if !unplaced.is_empty() {
        groups.push(AgentMachineGroup {
            heading: Some("Machine not proven:".to_owned()),
            agents: unplaced,
        });
    }

    groups
}
