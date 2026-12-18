//! Bounded, expiring buffer for coordinator state arriving ahead of its claim (`#507`).

use std::collections::HashMap;

use crate::ordered_json::OrderedJsonValue;

/// Maximum peer connections whose pre-claim state may be held concurrently.
pub const MAX_HELD_SENDERS: usize = 16;

/// Maximum agent records held for one sender.
pub const MAX_HELD_AGENTS_PER_SENDER: usize = 256;

/// Maximum offline departure reports held for one sender.
pub const MAX_HELD_DEPARTURES_PER_SENDER: usize = 64;

#[derive(Clone, Debug)]
struct HeldSenderState<A> {
    held_at_ms: i64,
    agent_order: Vec<String>,
    agents: HashMap<String, A>,
    departure_order: Vec<String>,
    departures: HashMap<String, Option<f64>>,
}

impl<A> HeldSenderState<A> {
    fn new(held_at_ms: i64) -> Self {
        Self {
            held_at_ms,
            agent_order: Vec::new(),
            agents: HashMap::new(),
            departure_order: Vec::new(),
            departures: HashMap::new(),
        }
    }
}

/// State released when a claim naming `holder_id` is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasedIntake<A = OrderedJsonValue> {
    pub agents: Vec<A>,
    pub departures: Vec<String>,
}

/// Holds foreign snapshots and departure patches sent ahead of coordinator claim acceptance.
#[derive(Clone, Debug)]
pub struct DeferredIntake<A = OrderedJsonValue> {
    ttl_ms: i64,
    by_sender: HashMap<String, HeldSenderState<A>>,
}

impl<A: Clone> DeferredIntake<A> {
    #[must_use]
    pub fn new(ttl_ms: i64) -> Self {
        Self {
            ttl_ms,
            by_sender: HashMap::new(),
        }
    }

    fn ensure_sender_mut(
        &mut self,
        now_ms: i64,
        sender_id: &str,
    ) -> Option<&mut HeldSenderState<A>> {
        if let Some(existing) = self.by_sender.get(sender_id)
            && now_ms.saturating_sub(existing.held_at_ms) <= self.ttl_ms
        {
            return self.by_sender.get_mut(sender_id);
        }
        self.by_sender.remove(sender_id);
        let expired: Vec<String> = self
            .by_sender
            .iter()
            .filter(|(_, held)| now_ms.saturating_sub(held.held_at_ms) > self.ttl_ms)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.by_sender.remove(&id);
        }
        if self.by_sender.len() >= MAX_HELD_SENDERS {
            return None;
        }
        self.by_sender
            .insert(sender_id.to_owned(), HeldSenderState::new(now_ms));
        self.by_sender.get_mut(sender_id)
    }

    /// Buffers an agent record from `sender_id` awaiting coordinator authority.
    pub fn hold_agent(&mut self, now_ms: i64, sender_id: &str, agent_id: &str, agent: A) {
        let Some(held) = self.ensure_sender_mut(now_ms, sender_id) else {
            return;
        };
        if held.agents.len() >= MAX_HELD_AGENTS_PER_SENDER && !held.agents.contains_key(agent_id) {
            return;
        }
        if !held.agents.contains_key(agent_id) {
            held.agent_order.push(agent_id.to_owned());
        }
        held.agents.insert(agent_id.to_owned(), agent);
    }

    /// Buffers a departure report from `sender_id`, recording the agent's version at hold time.
    pub fn hold_departure(
        &mut self,
        now_ms: i64,
        sender_id: &str,
        agent_id: &str,
        current_version: Option<f64>,
    ) {
        let Some(held) = self.ensure_sender_mut(now_ms, sender_id) else {
            return;
        };
        if held.departures.len() >= MAX_HELD_DEPARTURES_PER_SENDER
            && !held.departures.contains_key(agent_id)
        {
            return;
        }
        if !held.departures.contains_key(agent_id) {
            held.departure_order.push(agent_id.to_owned());
        }
        held.departures.insert(agent_id.to_owned(), current_version);
    }

    /// Releases non-expired state held for `holder_id` and discards every other sender's buffer.
    pub fn release<F>(
        &mut self,
        now_ms: i64,
        holder_id: &str,
        mut version_of: F,
    ) -> ReleasedIntake<A>
    where
        F: FnMut(&str) -> Option<f64>,
    {
        let held = self.by_sender.remove(holder_id);
        self.by_sender.clear();
        let Some(mut held) = held else {
            return ReleasedIntake {
                agents: Vec::new(),
                departures: Vec::new(),
            };
        };
        if now_ms.saturating_sub(held.held_at_ms) > self.ttl_ms {
            return ReleasedIntake {
                agents: Vec::new(),
                departures: Vec::new(),
            };
        }
        let agents = held
            .agent_order
            .into_iter()
            .filter_map(|id| held.agents.remove(&id))
            .collect();
        let departures = held
            .departure_order
            .into_iter()
            .filter(|id| held.departures.get(id).copied().flatten() == version_of(id))
            .collect();
        ReleasedIntake { agents, departures }
    }

    /// Drops state held for `sender_id` when its connection closes.
    pub fn drop_sender(&mut self, sender_id: &str) {
        self.by_sender.remove(sender_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_after_ttl_and_filters_stale_departures() {
        let mut intake = DeferredIntake::<String>::new(15_000);
        intake.hold_agent(100, "s1", "a1", "agent-1".to_owned());
        intake.hold_departure(200, "s1", "gone", Some(1.0));
        intake.hold_agent(300, "s2", "a2", "agent-2".to_owned());

        // Version mismatch suppresses stale departure; release drops s2 too.
        let released = intake.release(15_100, "s1", |_| Some(2.0));
        assert_eq!(released.agents, vec!["agent-1".to_owned()]);
        assert!(released.departures.is_empty());

        let other = intake.release(15_100, "s2", |_| None);
        assert!(other.agents.is_empty());

        // Past TTL releases nothing.
        intake.hold_agent(100, "s1", "a1", "agent-1".to_owned());
        let expired = intake.release(15_101, "s1", |_| None);
        assert!(expired.agents.is_empty());
    }
}
