//! Sans-IO machine-local election session registry and single-slot coalescing
//! outbound claim queue (`#434`, `#507`).

use std::collections::{HashMap, HashSet};

use wire_mesh_kernel::wire::transport::CoordinatorFrame;

#[derive(Clone, Debug)]
struct OutboundSlot {
    sending: bool,
    waiting: Option<CoordinatorFrame>,
}

/// Manages enrolled machine-local sessions and single-slot coalesced claim queues.
#[derive(Debug, Default)]
pub struct ElectionSessionsState {
    /// Enrolled sessions `(session_id, peer_id)` preserving insertion order.
    enrolled: Vec<(u64, String)>,
    /// Per-session outbound queue state: at most one send in flight and one latest waiting claim.
    outbound: HashMap<u64, OutboundSlot>,
}

impl ElectionSessionsState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enrols or updates a machine-local session `(session_id, peer_id)`.
    pub fn enrol(&mut self, session_id: u64, peer_id: impl Into<String>) {
        let peer_id = peer_id.into();
        if let Some((_, existing_peer)) = self.enrolled.iter_mut().find(|(id, _)| *id == session_id)
        {
            *existing_peer = peer_id;
        } else {
            self.enrolled.push((session_id, peer_id));
        }
    }

    /// Whether `session_id` is currently enrolled.
    #[must_use]
    pub fn is_enrolled(&self, session_id: u64) -> bool {
        self.enrolled.iter().any(|(id, _)| *id == session_id)
    }

    /// Removes `session_id` from enrolled sessions and cancels any waiting outbound claim.
    pub fn delete(&mut self, session_id: u64) {
        self.enrolled.retain(|(id, _)| *id != session_id);
        self.outbound.remove(&session_id);
    }

    /// Clears all enrolled sessions and outbound queues.
    pub fn clear(&mut self) {
        self.enrolled.clear();
        self.outbound.clear();
    }

    /// Returns deduplicated peer IDs across all currently enrolled sessions in insertion order.
    #[must_use]
    pub fn peer_ids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for (_, peer_id) in &self.enrolled {
            if seen.insert(peer_id.clone()) {
                ids.push(peer_id.clone());
            }
        }
        ids
    }

    /// Whether any enrolled session belongs to `device_hex`.
    #[must_use]
    pub fn has_peer(&self, device_hex: &str) -> bool {
        self.enrolled.iter().any(|(_, id)| id == device_hex)
    }

    /// Enqueues `frame` for every enrolled session, returning `(session_id, frame)` pairs that
    /// should immediately begin sending. Sessions already sending have their `waiting` slot
    /// overwritten with `frame`.
    pub fn begin_broadcast(&mut self, frame: &CoordinatorFrame) -> Vec<u64> {
        let session_ids: Vec<u64> = self.enrolled.iter().map(|(id, _)| *id).collect();
        self.enqueue_for_sessions(&session_ids, frame)
    }

    /// Enqueues `frame` for every enrolled session belonging to `peer_id`.
    pub fn begin_send_to(&mut self, peer_id: &str, frame: &CoordinatorFrame) -> Vec<u64> {
        let session_ids: Vec<u64> = self
            .enrolled
            .iter()
            .filter(|(_, id)| id == peer_id)
            .map(|(session_id, _)| *session_id)
            .collect();
        self.enqueue_for_sessions(&session_ids, frame)
    }

    fn enqueue_for_sessions(&mut self, session_ids: &[u64], frame: &CoordinatorFrame) -> Vec<u64> {
        let mut start_sending = Vec::new();
        for &session_id in session_ids {
            let slot = self.outbound.entry(session_id).or_insert(OutboundSlot {
                sending: false,
                waiting: None,
            });
            if slot.sending {
                slot.waiting = Some(frame.clone());
            } else {
                slot.sending = true;
                start_sending.push(session_id);
            }
        }
        start_sending
    }

    /// Called after one `sendCoordinatorClaim` resolves on `session_id`.
    /// Returns the newest queued claim to send next if still enrolled/open, or `None`.
    pub fn finish_send(&mut self, session_id: u64) -> Option<CoordinatorFrame> {
        let slot = self.outbound.get_mut(&session_id)?;
        if let Some(next) = slot.waiting.take() {
            Some(next)
        } else {
            slot.sending = false;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_mesh_kernel::wire::identity::DeviceId;

    fn frame(term: u64) -> CoordinatorFrame {
        CoordinatorFrame {
            term,
            coordinator: DeviceId([1; 32]),
            capacity_hint: None,
        }
    }

    #[test]
    fn coalesces_burst_to_latest_waiting_claim() {
        let mut state = ElectionSessionsState::new();
        state.enrol(1, "a");

        assert_eq!(state.begin_broadcast(&frame(0)), vec![1]);
        for term in 1..=3 {
            assert!(state.begin_broadcast(&frame(term)).is_empty());
        }
        assert_eq!(state.finish_send(1), Some(frame(3)));
        assert_eq!(state.finish_send(1), None);
    }

    #[test]
    fn sequential_sends_preserve_every_frame_and_delete_drops_waiting() {
        let mut state = ElectionSessionsState::new();
        state.enrol(1, "slow");
        state.enrol(2, "quick");

        assert_eq!(state.begin_broadcast(&frame(0)), vec![1, 2]);
        assert!(state.begin_broadcast(&frame(1)).is_empty());

        // Quick session finishes immediately and grabs queued claim 1; slow has not.
        assert_eq!(state.finish_send(2), Some(frame(1)));
        assert_eq!(state.finish_send(2), None);

        // Slow session closes before finishing claim 0.
        state.delete(1);
        assert_eq!(state.finish_send(1), None);
        assert!(!state.has_peer("slow"));
        assert!(state.has_peer("quick"));
        assert_eq!(state.peer_ids(), vec!["quick".to_owned()]);
    }
}
