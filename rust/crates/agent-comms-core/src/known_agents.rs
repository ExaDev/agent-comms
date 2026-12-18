//! Insertion-ordered registry of known agents tracking oldest-first offline order (`#500`).

use agent_comms_types::{AgentIdentity, AgentStatus, OrderedMap};

/// Tracks IDs of offline agents in the order they were first observed offline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OfflineOrderTracker {
    offline_order: Vec<String>,
}

impl OfflineOrderTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates offline tracking when an agent record is inserted or updated with status `offline`.
    pub fn set_status(&mut self, agent_id: &str, offline: bool) {
        if offline {
            if !self.offline_order.iter().any(|id| id == agent_id) {
                self.offline_order.push(agent_id.to_owned());
            }
        } else {
            self.offline_order.retain(|id| id != agent_id);
        }
    }

    /// Removes `agent_id` from the offline order when deleted.
    pub fn delete(&mut self, agent_id: &str) {
        self.offline_order.retain(|id| id != agent_id);
    }

    /// Clears the offline order list.
    pub fn clear(&mut self) {
        self.offline_order.clear();
    }

    /// Returns offline agent IDs in oldest-offline-first order.
    #[must_use]
    pub fn oldest_first(&self) -> &[String] {
        &self.offline_order
    }
}

/// Known agent map preserving insertion order and tracking oldest-first offline order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KnownAgents {
    agents: OrderedMap<AgentIdentity>,
    tracker: OfflineOrderTracker,
}

impl KnownAgents {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn get(&self, agent_id: &str) -> Option<&AgentIdentity> {
        self.agents.get(agent_id)
    }

    #[must_use]
    pub fn get_mut(&mut self, agent_id: &str) -> Option<&mut AgentIdentity> {
        self.agents.get_mut(agent_id)
    }

    #[must_use]
    pub fn contains_key(&self, agent_id: &str) -> bool {
        self.agents.get(agent_id).is_some()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.agents.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &AgentIdentity)> {
        self.agents.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn values(&self) -> impl Iterator<Item = &AgentIdentity> {
        self.agents.iter().map(|(_, v)| v)
    }

    /// Inserts or replaces `agent` under `agent_id`, updating offline-order tracking.
    pub fn set(&mut self, agent_id: impl Into<String>, agent: AgentIdentity) {
        let key = agent_id.into();
        let is_offline = agent.status == AgentStatus::Offline;
        self.agents.set(key.clone(), agent);
        self.tracker.set_status(&key, is_offline);
    }

    /// Deletes `agent_id` from the map and offline order, returning whether it existed.
    pub fn delete(&mut self, agent_id: &str) -> bool {
        self.tracker.delete(agent_id);
        self.agents.remove(agent_id).is_some()
    }

    /// Clears all agents and offline order entries, returning removed agent IDs in order.
    pub fn clear(&mut self) -> Vec<String> {
        let ids: Vec<String> = self.agents.iter().map(|(k, _)| k.clone()).collect();
        self.tracker.clear();
        self.agents.0.clear();
        ids
    }

    /// Returns offline agent IDs in oldest-offline-first order.
    #[must_use]
    pub fn offline_oldest_first(&self) -> &[String] {
        self.tracker.oldest_first()
    }
}

#[cfg(test)]
mod tests {
    use agent_comms_types::Visibility;

    use super::*;

    fn sample_agent(id: &str, status: AgentStatus) -> AgentIdentity {
        AgentIdentity {
            id: id.to_owned(),
            version: 1.0,
            name: id.to_owned(),
            harness: "pi".to_owned(),
            cwd: "/tmp".to_owned(),
            pid: 123.0,
            started_at: "2026-01-01T00:00:00.000Z".to_owned(),
            visibility: Visibility::Visible,
            status,
            tags: Vec::new(),
            subscribed_rooms: Vec::new(),
        }
    }

    #[test]
    fn offline_order_tracks_transitions_preserves_first_seen_and_clears() {
        let mut known = KnownAgents::new();
        known.set("a", sample_agent("a", AgentStatus::Offline));
        known.set("b", sample_agent("b", AgentStatus::Active));
        known.set("c", sample_agent("c", AgentStatus::Offline));
        // Updating an already-offline agent keeps its earlier slot before c.
        known.set("a", sample_agent("a", AgentStatus::Offline));
        assert_eq!(
            known.offline_oldest_first(),
            &["a".to_owned(), "c".to_owned()]
        );

        // Bringing a back removes it from offline order.
        known.set("a", sample_agent("a", AgentStatus::Active));
        assert_eq!(known.offline_oldest_first(), &["c".to_owned()]);

        // Taking a offline again puts it at the back after c.
        known.set("a", sample_agent("a", AgentStatus::Offline));
        assert_eq!(
            known.offline_oldest_first(),
            &["c".to_owned(), "a".to_owned()]
        );

        assert!(known.delete("c"));
        assert!(!known.delete("c"));
        assert_eq!(known.offline_oldest_first(), &["a".to_owned()]);

        let cleared = known.clear();
        assert_eq!(cleared, vec!["a".to_owned(), "b".to_owned()]);
        assert!(known.is_empty());
        assert!(known.offline_oldest_first().is_empty());
    }
}
