//! Coordinator-only stale agent PID probe and long-offline agent purge (`#500`).

use agent_comms_types::{AgentIdentity, AgentStatus, MeshStatePatch, parse_iso_timestamp_ms};
use serde::Deserialize;

use crate::host::Host;

/// Interval between coordinator stale-agent PID probes in milliseconds.
pub const PROBE_INTERVAL_MS: u64 = 5_000;

/// Duration after which an offline agent is purged from store memory (30 minutes).
pub const OFFLINE_PURGE_THRESHOLD_MS: u64 = 30 * 60 * 1_000;

/// Lightweight projection of an agent entry required for stale/purge evaluation.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeAgentSummary {
    pub id: String,
    pub status: AgentStatus,
    pub pid: f64,
    pub started_at: String,
}

impl From<&AgentIdentity> for ProbeAgentSummary {
    fn from(agent: &AgentIdentity) -> Self {
        Self {
            id: agent.id.clone(),
            status: agent.status,
            pid: agent.pid,
            started_at: agent.started_at.clone(),
        }
    }
}

/// Returns IDs of active agents whose PID fails `is_alive`.
#[must_use]
pub fn find_dead_active_agents<F: FnMut(f64) -> bool>(
    agents: &[ProbeAgentSummary],
    mut is_alive: F,
) -> Vec<String> {
    let mut dead_ids = Vec::new();
    for agent in agents {
        if agent.status != AgentStatus::Active {
            continue;
        }
        if !is_alive(agent.pid) {
            dead_ids.push(agent.id.clone());
        }
    }
    dead_ids
}

/// Returns IDs of active agents whose PID fails [`Host::is_pid_alive`].
#[must_use]
pub fn find_dead_active_agents_with_host(host: &dyn Host, agents: &[AgentIdentity]) -> Vec<String> {
    let summaries: Vec<ProbeAgentSummary> = agents.iter().map(ProbeAgentSummary::from).collect();
    find_dead_active_agents(&summaries, |pid| {
        if !pid.is_finite() || pid.fract() != 0.0 || pid < 0.0 || pid > f64::from(u32::MAX) {
            return false;
        }
        host.is_pid_alive(pid as u32)
    })
}

/// Returns IDs of offline agents whose `startedAt` is strictly older than
/// `now_ms - OFFLINE_PURGE_THRESHOLD_MS`.
#[must_use]
pub fn find_purgeable_offline_agents(agents: &[ProbeAgentSummary], now_ms: f64) -> Vec<String> {
    let offline_threshold = now_ms - (OFFLINE_PURGE_THRESHOLD_MS as f64);
    let mut purge_ids = Vec::new();
    for agent in agents {
        if agent.status != AgentStatus::Offline {
            continue;
        }
        // Unparseable startedAt cannot establish recency, matching JS `?? 0`.
        let started_at_ms = parse_iso_timestamp_ms(&agent.started_at).unwrap_or(0) as f64;
        if started_at_ms < offline_threshold {
            purge_ids.push(agent.id.clone());
        }
    }
    purge_ids
}

/// Effect produced by a stale-agent probe pass.
#[derive(Clone, Debug, PartialEq)]
pub enum StaleAgentEffect {
    MarkOfflineAndBump(String),
    NotifyRoomsOfStatus {
        agent_id: String,
        status: AgentStatus,
    },
    BroadcastPatch(Box<MeshStatePatch>),
    DropPeerInfo(String),
    ForgetAgent(String),
}

/// Sans-IO timer state machine for coordinator stale-agent probing.
#[derive(Clone, Debug, Default)]
pub struct StaleAgentCheckerCore {
    running: bool,
}

impl StaleAgentCheckerCore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Requests starting the probe timer; returns `true` only if transitioned from stopped.
    pub fn start(&mut self) -> bool {
        if self.running {
            return false;
        }
        self.running = true;
        true
    }

    /// Requests stopping the probe timer; returns `true` only if transitioned from running.
    pub fn stop(&mut self) -> bool {
        if !self.running {
            return false;
        }
        self.running = false;
        true
    }

    /// Runs one stale-agent detection and purge pass against `host`.
    pub fn probe_tick(&self, host: &dyn Host, agents: &[AgentIdentity]) -> Vec<StaleAgentEffect> {
        let mut effects = Vec::new();
        let dead_ids = find_dead_active_agents_with_host(host, agents);
        for id in &dead_ids {
            effects.push(StaleAgentEffect::MarkOfflineAndBump(id.clone()));
            effects.push(StaleAgentEffect::NotifyRoomsOfStatus {
                agent_id: id.clone(),
                status: AgentStatus::Offline,
            });
            effects.push(StaleAgentEffect::BroadcastPatch(Box::new(
                MeshStatePatch::AgentOffline {
                    agent_id: id.clone(),
                },
            )));
            effects.push(StaleAgentEffect::DropPeerInfo(id.clone()));
        }

        let after_mark: Vec<ProbeAgentSummary> = agents
            .iter()
            .map(|a| ProbeAgentSummary {
                id: a.id.clone(),
                status: if dead_ids.contains(&a.id) {
                    AgentStatus::Offline
                } else {
                    a.status
                },
                pid: a.pid,
                started_at: a.started_at.clone(),
            })
            .collect();
        for id in find_purgeable_offline_agents(&after_mark, host.now_ms() as f64) {
            effects.push(StaleAgentEffect::ForgetAgent(id));
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use agent_comms_types::{Visibility, format_iso_timestamp_ms};

    use crate::host::MemoryHost;

    use super::*;

    fn make_agent(id: &str, status: AgentStatus, pid: f64, started_at: String) -> AgentIdentity {
        AgentIdentity {
            id: id.to_owned(),
            version: 1.0,
            name: id.to_owned(),
            harness: "pi".to_owned(),
            cwd: "/tmp".to_owned(),
            pid,
            started_at,
            visibility: Visibility::Visible,
            status,
            tags: Vec::new(),
            subscribed_rooms: Vec::new(),
        }
    }

    #[test]
    fn start_stop_dead_pid_and_strict_purge_boundary() {
        let mut checker = StaleAgentCheckerCore::new();
        assert!(!checker.stop());
        assert!(checker.start());
        assert!(!checker.start());
        assert!(checker.stop());

        let now_ms: i64 = 1_700_000_005_000;
        let threshold_ms = i64::try_from(OFFLINE_PURGE_THRESHOLD_MS).unwrap();
        let host = MemoryHost::new("/home/u", "h", 1);
        host.set_now_ms(now_ms as u64);
        host.set_process(111, None);

        let exact_threshold = format_iso_timestamp_ms(now_ms - threshold_ms);
        let past_threshold = format_iso_timestamp_ms(now_ms - threshold_ms - 1);
        let recent = format_iso_timestamp_ms(now_ms);

        let agents = vec![
            make_agent("alive", AgentStatus::Active, 111.0, past_threshold.clone()),
            make_agent("dead", AgentStatus::Active, 222.0, recent),
            make_agent("at-boundary", AgentStatus::Offline, 222.0, exact_threshold),
            make_agent("past-boundary", AgentStatus::Offline, 222.0, past_threshold),
            make_agent(
                "bad-date",
                AgentStatus::Offline,
                222.0,
                "not a date".to_owned(),
            ),
        ];

        let fx = checker.probe_tick(&host, &agents);
        assert!(fx.contains(&StaleAgentEffect::MarkOfflineAndBump("dead".to_owned())));
        assert!(!fx.contains(&StaleAgentEffect::MarkOfflineAndBump("alive".to_owned())));
        assert!(!fx.contains(&StaleAgentEffect::ForgetAgent("at-boundary".to_owned())));
        assert!(!fx.contains(&StaleAgentEffect::ForgetAgent("alive".to_owned())));
        assert!(fx.contains(&StaleAgentEffect::ForgetAgent("past-boundary".to_owned())));
        assert!(fx.contains(&StaleAgentEffect::ForgetAgent("bad-date".to_owned())));
    }
}
