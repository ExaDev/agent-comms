//! State intake admission and per-source/global agent slot bounds (`#507`).
//!
//! Checks snapshots and patches at the wire boundary before the delivery engine applies them:
//! agent records are admitted only from their own store or the coordinator (plus offline
//! reports about this store's own agent), and snapshot collections/slot counts are bounded.

use std::collections::{HashMap, HashSet};

use agent_comms_types::parse_display_name;

use crate::ordered_json::{OrderedJsonObject, OrderedJsonValue};

/// Maximum entries accepted in any collection of one state snapshot.
pub const MAX_SNAPSHOT_ENTRIES: usize = 4096;

/// Maximum total agent records held in a store before offline eviction is required.
pub const MAX_KNOWN_AGENTS: usize = 4096;

/// Maximum agent records attributable to a single source connection.
pub const MAX_AGENTS_PER_SOURCE: usize = 512;

/// Who sent state, and whether this side takes that peer to be the coordinator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateSender {
    pub id: String,
    pub is_coordinator: bool,
}

/// Backend operations needed by [`AgentSlotsState`] to inspect and evict store agents.
pub trait AgentSlotsBackend {
    fn has_agent(&self, agent_id: &str) -> bool;
    fn agent_count(&self) -> usize;
    fn is_offline_agent(&self, agent_id: &str) -> bool;
    fn own_id(&self) -> String;
    fn evict_first_matching(
        &mut self,
        keep: &HashSet<String>,
        own_id: &str,
        source_filter: Option<&HashMap<String, String>>,
        source: Option<&str>,
    ) -> Option<String>;
    fn take_deferred_deletions(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// Returns whether `sender` may describe `agent_id`.
#[must_use]
pub fn may_describe_agent(sender: &StateSender, agent_id: &str) -> bool {
    sender.id == agent_id || sender.is_coordinator
}

/// Validates that an agent JSON value sits under its own `id` with a canonical `name`.
#[must_use]
pub fn is_well_formed_agent_value(key: &str, agent: &OrderedJsonValue) -> bool {
    let Some(obj) = agent.as_object() else {
        return false;
    };
    let Some(id) = obj.get_str("id") else {
        return false;
    };
    if id != key {
        return false;
    }
    let Some(name) = obj.get_str("name") else {
        return false;
    };
    parse_display_name(name).as_deref() == Some(name)
}

/// Tracks which connection source introduced each agent currently held in the store.
#[derive(Clone, Debug, Default)]
pub struct AgentSlotsState {
    by_source: HashMap<String, HashSet<String>>,
    source_of: HashMap<String, String>,
}

impl AgentSlotsState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes source attribution when an agent is deleted or cleared from the store.
    pub fn on_agent_deleted(&mut self, agent_id: &str) {
        let Some(source) = self.source_of.remove(agent_id) else {
            return;
        };
        if let Some(ids) = self.by_source.get_mut(&source) {
            ids.remove(agent_id);
            if ids.is_empty() {
                self.by_source.remove(&source);
            }
        }
    }

    /// Returns the recorded source that introduced `agent_id`, if any.
    #[must_use]
    pub fn source_of(&self, agent_id: &str) -> Option<&str> {
        self.source_of.get(agent_id).map(String::as_str)
    }

    /// Forgets agents attributed to `source` that the store no longer holds once `source` closes.
    pub fn release(&mut self, source: &str, backend: &dyn AgentSlotsBackend) {
        let empty = HashSet::new();
        let _ = self.held_from(source, &empty, backend);
    }

    /// Counts how many agents introduced by `source` the store still holds (plus any in `keep`).
    pub fn held_from(
        &mut self,
        source: &str,
        keep: &HashSet<String>,
        backend: &dyn AgentSlotsBackend,
    ) -> usize {
        let Some(ids) = self.by_source.get_mut(source) else {
            return 0;
        };
        let stale: Vec<String> = ids
            .iter()
            .filter(|id| !backend.has_agent(id) && !keep.contains(id.as_str()))
            .cloned()
            .collect();
        for id in stale {
            ids.remove(&id);
            self.source_of.remove(&id);
        }
        if ids.is_empty() {
            self.by_source.remove(source);
            return 0;
        }
        ids.len()
    }

    /// Associates `agent_id` with connection `source`.
    pub fn tag(&mut self, agent_id: &str, source: &str) {
        if let Some(prev_source) = self
            .source_of
            .insert(agent_id.to_owned(), source.to_owned())
            && prev_source != source
            && let Some(prev_set) = self.by_source.get_mut(&prev_source)
        {
            prev_set.remove(agent_id);
            if prev_set.is_empty() {
                self.by_source.remove(&prev_source);
            }
        }
        self.by_source
            .entry(source.to_owned())
            .or_default()
            .insert(agent_id.to_owned());
    }

    /// Evicts the oldest-offline record (optionally scoped to `source`), returning whether one
    /// was found and forgotten.
    pub fn evict_one(
        &mut self,
        keep: &HashSet<String>,
        source: Option<&str>,
        backend: &mut dyn AgentSlotsBackend,
    ) -> bool {
        let own_id = backend.own_id();
        let evicted = backend.evict_first_matching(keep, &own_id, Some(&self.source_of), source);
        for id in backend.take_deferred_deletions() {
            self.on_agent_deleted(&id);
        }
        if let Some(evicted) = evicted {
            self.on_agent_deleted(&evicted);
            true
        } else {
            false
        }
    }

    /// Claims a slot for `agent_id` within one message's `claimed` set from `source`.
    pub fn claim(
        &mut self,
        source: &str,
        claimed: &mut HashSet<String>,
        agent_id: &str,
        backend: &mut dyn AgentSlotsBackend,
    ) -> bool {
        if backend.has_agent(agent_id) || claimed.contains(agent_id) {
            return true;
        }
        if self.held_from(source, claimed, backend) >= MAX_AGENTS_PER_SOURCE
            && !self.evict_one(claimed, Some(source), backend)
        {
            return false;
        }
        if backend.agent_count() + claimed.len() >= MAX_KNOWN_AGENTS
            && !self.evict_one(claimed, None, backend)
        {
            return false;
        }
        claimed.insert(agent_id.to_owned());
        self.tag(agent_id, source);
        true
    }
}

/// Outcome of admitting a normalised state snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct AdmittedSnapshotJson {
    pub value: OrderedJsonObject,
    pub refused: usize,
    pub awaiting_authority: Vec<OrderedJsonValue>,
    pub added_claims: Vec<String>,
}

fn empty_obj_or_ref(value: Option<&OrderedJsonValue>) -> OrderedJsonObject {
    value
        .and_then(OrderedJsonValue::as_object)
        .cloned()
        .unwrap_or_default()
}

fn capped_object(obj: OrderedJsonObject, limit: usize) -> (OrderedJsonObject, usize) {
    let total = obj.len();
    if total <= limit {
        return (obj, 0);
    }
    let mut kept = OrderedJsonObject::new();
    for (k, v) in obj.entries().iter().take(limit) {
        kept.set(k.clone(), v.clone());
    }
    (kept, total - limit)
}

/// Filters and bounds a state snapshot against sender authority and slot limits.
pub fn admit_snapshot_json(
    state: &OrderedJsonObject,
    sender: &StateSender,
    own_id: &str,
    slots: &mut AgentSlotsState,
    source: &str,
    backend: &mut dyn AgentSlotsBackend,
) -> AdmittedSnapshotJson {
    let mut claimed = HashSet::new();
    admit_snapshot_json_with_claimed(state, sender, own_id, slots, source, &mut claimed, backend)
}

/// Filters and bounds a state snapshot using an existing per-message `claimed` set.
pub fn admit_snapshot_json_with_claimed(
    state: &OrderedJsonObject,
    sender: &StateSender,
    own_id: &str,
    slots: &mut AgentSlotsState,
    source: &str,
    claimed: &mut HashSet<String>,
    backend: &mut dyn AgentSlotsBackend,
) -> AdmittedSnapshotJson {
    let mut refused = 0usize;
    let mut awaiting_authority = Vec::new();
    let mut added_claims = Vec::new();
    let mut kept_agents = OrderedJsonObject::new();

    if let Some(agents_obj) = state.get("agents").and_then(OrderedJsonValue::as_object) {
        for (key, agent) in agents_obj.entries() {
            let status_offline =
                agent.as_object().and_then(|obj| obj.get_str("status")) == Some("offline");
            let contradictable = key == own_id && status_offline && backend.has_agent(key);
            let well_formed = is_well_formed_agent_value(key, agent);
            let authorised = may_describe_agent(sender, key) || contradictable;
            let before_len = claimed.len();
            if !well_formed || !authorised || !slots.claim(source, claimed, key, backend) {
                refused += 1;
                if well_formed && !authorised {
                    awaiting_authority.push(agent.clone());
                }
                continue;
            }
            if claimed.len() > before_len {
                added_claims.push(key.clone());
            }
            kept_agents.set(key.clone(), agent.clone());
        }
    }

    let (agents_capped, dropped_agents) = capped_object(kept_agents, MAX_SNAPSHOT_ENTRIES);
    let (rooms_capped, dropped_rooms) =
        capped_object(empty_obj_or_ref(state.get("rooms")), MAX_SNAPSHOT_ENTRIES);
    let (messages_capped, dropped_messages) = capped_object(
        empty_obj_or_ref(state.get("messages")),
        MAX_SNAPSHOT_ENTRIES,
    );
    let (dms_capped, dropped_dms) =
        capped_object(empty_obj_or_ref(state.get("dms")), MAX_SNAPSHOT_ENTRIES);
    let (queues_capped, dropped_queues) = capped_object(
        empty_obj_or_ref(state.get("deliveryQueues")),
        MAX_SNAPSHOT_ENTRIES,
    );

    refused += dropped_agents + dropped_rooms + dropped_messages + dropped_dms + dropped_queues;

    let mut value = OrderedJsonObject::new();
    value.set("agents", OrderedJsonValue::Object(agents_capped));
    value.set("rooms", OrderedJsonValue::Object(rooms_capped));
    value.set("messages", OrderedJsonValue::Object(messages_capped));
    value.set("dms", OrderedJsonValue::Object(dms_capped));
    value.set("deliveryQueues", OrderedJsonValue::Object(queues_capped));

    AdmittedSnapshotJson {
        value,
        refused,
        awaiting_authority,
        added_claims,
    }
}

/// Checks whether a patch JSON value is admitted under sender authority and slot limits.
pub fn admit_patch_json(
    patch: &OrderedJsonObject,
    sender: &StateSender,
    own_id: &str,
    slots: &mut AgentSlotsState,
    source: &str,
    backend: &mut dyn AgentSlotsBackend,
) -> bool {
    let mut claimed = HashSet::new();
    admit_patch_json_with_claimed(patch, sender, own_id, slots, source, &mut claimed, backend).0
}

/// Checks patch admission using an existing per-message `claimed` set, returning `(admitted, added_id)`.
pub fn admit_patch_json_with_claimed(
    patch: &OrderedJsonObject,
    sender: &StateSender,
    own_id: &str,
    slots: &mut AgentSlotsState,
    source: &str,
    claimed: &mut HashSet<String>,
    backend: &mut dyn AgentSlotsBackend,
) -> (bool, Option<String>) {
    let Some(patch_type) = patch.get_str("type") else {
        return (true, None);
    };
    if patch_type == "agent_upsert" {
        let Some(agent) = patch.get("agent") else {
            return (false, None);
        };
        let Some(id) = agent.as_object().and_then(|obj| obj.get_str("id")) else {
            return (false, None);
        };
        if !is_well_formed_agent_value(id, agent) || !may_describe_agent(sender, id) {
            return (false, None);
        }
        let before_len = claimed.len();
        let admitted = slots.claim(source, claimed, id, backend);
        let added = if admitted && claimed.len() > before_len {
            Some(id.to_owned())
        } else {
            None
        };
        return (admitted, added);
    }
    if patch_type == "agent_offline" {
        let Some(agent_id) = patch.get_str("agentId") else {
            return (false, None);
        };
        return (
            agent_id == own_id || may_describe_agent(sender, agent_id),
            None,
        );
    }
    (true, None)
}

/// Checks whether a patch JSON value was refused solely for lacking coordinator authority.
#[must_use]
pub fn is_awaiting_authority_json(patch: &OrderedJsonObject, sender: &StateSender) -> bool {
    let Some(patch_type) = patch.get_str("type") else {
        return false;
    };
    if patch_type == "agent_upsert" {
        let Some(agent) = patch.get("agent") else {
            return false;
        };
        let Some(id) = agent.as_object().and_then(|obj| obj.get_str("id")) else {
            return false;
        };
        return is_well_formed_agent_value(id, agent) && !may_describe_agent(sender, id);
    }
    if patch_type == "agent_offline" {
        let Some(agent_id) = patch.get_str("agentId") else {
            return false;
        };
        return !may_describe_agent(sender, agent_id);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::known_agents::KnownAgents;
    use agent_comms_types::{AgentIdentity, AgentStatus, Visibility};

    struct TestBackend {
        agents: KnownAgents,
        forgotten: Vec<String>,
        own: String,
    }

    impl TestBackend {
        fn new(own: &str) -> Self {
            Self {
                agents: KnownAgents::new(),
                forgotten: Vec::new(),
                own: own.to_owned(),
            }
        }
    }

    impl AgentSlotsBackend for TestBackend {
        fn has_agent(&self, agent_id: &str) -> bool {
            self.agents.contains_key(agent_id)
        }
        fn agent_count(&self) -> usize {
            self.agents.len()
        }
        fn is_offline_agent(&self, agent_id: &str) -> bool {
            self.agents
                .get(agent_id)
                .is_some_and(|a| a.status == AgentStatus::Offline)
        }
        fn own_id(&self) -> String {
            self.own.clone()
        }
        fn evict_first_matching(
            &mut self,
            keep: &HashSet<String>,
            own_id: &str,
            source_filter: Option<&HashMap<String, String>>,
            source: Option<&str>,
        ) -> Option<String> {
            let victim = self
                .agents
                .offline_oldest_first()
                .iter()
                .find(|id| {
                    !keep.contains(id.as_str())
                        && id.as_str() != own_id
                        && self.is_offline_agent(id)
                        && source.is_none_or(|src| {
                            source_filter
                                .and_then(|map| map.get(id.as_str()))
                                .map(String::as_str)
                                == Some(src)
                        })
                })
                .cloned()?;
            self.agents.delete(&victim);
            self.forgotten.push(victim.clone());
            Some(victim)
        }
    }

    fn agent_identity(id: &str, name: &str, status: AgentStatus) -> AgentIdentity {
        AgentIdentity {
            id: id.to_owned(),
            version: 1.0,
            name: name.to_owned(),
            harness: "pi".to_owned(),
            cwd: "/tmp".to_owned(),
            pid: 1.0,
            started_at: "2026-01-01T00:00:00.000Z".to_owned(),
            visibility: Visibility::Visible,
            status,
            tags: Vec::new(),
            subscribed_rooms: Vec::new(),
        }
    }

    fn agent_json(id: &str, name: &str, status: &str) -> OrderedJsonValue {
        let mut obj = OrderedJsonObject::new();
        obj.set("id", OrderedJsonValue::String(id.to_owned()));
        obj.set("name", OrderedJsonValue::String(name.to_owned()));
        obj.set("status", OrderedJsonValue::String(status.to_owned()));
        OrderedJsonValue::Object(obj)
    }

    fn state_with(agents: Vec<(&str, OrderedJsonValue)>) -> OrderedJsonObject {
        let mut agents_obj = OrderedJsonObject::new();
        for (k, v) in agents {
            agents_obj.set(k, v);
        }
        let mut root = OrderedJsonObject::new();
        root.set("agents", OrderedJsonValue::Object(agents_obj));
        root
    }

    #[test]
    fn snapshot_refuses_foreign_non_coordinator_and_holds_awaiting_authority() {
        let mut backend = TestBackend::new("self-id");
        let mut slots = AgentSlotsState::new();
        let state = state_with(vec![
            ("peer-a", agent_json("peer-a", "a", "active")),
            ("peer-b", agent_json("peer-b", "b", "active")),
        ]);
        let sender = StateSender {
            id: "peer-a".to_owned(),
            is_coordinator: false,
        };
        let res = admit_snapshot_json(
            &state,
            &sender,
            "self-id",
            &mut slots,
            "peer-a",
            &mut backend,
        );
        assert_eq!(res.refused, 1);
        assert_eq!(res.awaiting_authority.len(), 1);
        assert_eq!(
            res.value
                .get("agents")
                .and_then(OrderedJsonValue::as_object)
                .map(OrderedJsonObject::len),
            Some(1)
        );
    }

    #[test]
    fn evicts_oldest_offline_when_at_source_or_global_limit() {
        let mut backend = TestBackend::new("self-id");
        let mut slots = AgentSlotsState::new();
        let mut claimed = HashSet::new();

        // Fill per-source quota starting with one offline record.
        assert!(slots.claim("conn-a", &mut claimed, "a-offline", &mut backend));
        backend.agents.set(
            "a-offline",
            agent_identity("a-offline", "off", AgentStatus::Offline),
        );
        for i in 1..MAX_AGENTS_PER_SOURCE {
            let id = format!("a-{i}");
            assert!(slots.claim("conn-a", &mut claimed, &id, &mut backend));
            backend
                .agents
                .set(id.clone(), agent_identity(&id, &id, AgentStatus::Active));
        }
        let mut fresh_claim = HashSet::new();
        assert!(slots.claim("conn-a", &mut fresh_claim, "a-new", &mut backend));
        assert_eq!(backend.forgotten, vec!["a-offline".to_owned()]);
        assert_eq!(slots.source_of("a-offline"), None);
    }

    #[test]
    fn rejects_mismatched_key_or_malformed_name() {
        let mut backend = TestBackend::new("self-id");
        let mut slots = AgentSlotsState::new();
        let state = state_with(vec![
            ("other", agent_json("peer-a", "worker", "active")),
            ("peer-a", agent_json("peer-a", "bad\u{001b}[2J", "active")),
        ]);
        let sender = StateSender {
            id: "coord".to_owned(),
            is_coordinator: true,
        };
        let res = admit_snapshot_json(
            &state,
            &sender,
            "self-id",
            &mut slots,
            "coord",
            &mut backend,
        );
        assert_eq!(res.refused, 2);
        assert!(res.awaiting_authority.is_empty());
    }
}
