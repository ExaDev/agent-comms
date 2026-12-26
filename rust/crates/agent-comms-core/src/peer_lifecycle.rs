//! Sans-IO peer lifecycle state machine and host traits (`#170`, `#285`, `#341`, `#507`).

use std::cmp::Ordering;
use std::collections::HashSet;

use agent_comms_types::{PeerInfo, parse_iso_timestamp_ms};
use serde::Serialize;

use crate::bind_retry::{
    BECOME_COORDINATOR_BIND_RETRIES, BECOME_COORDINATOR_BIND_RETRY_DELAY_MS, is_addr_in_use,
    is_connection_refused,
};
use crate::deferred_intake::DeferredIntake;
use crate::ordered_json::{OrderedJsonObject, OrderedJsonValue};
use crate::request_timeouts::ROOM_REQUEST_TIMEOUT_MS;
use crate::state_intake::{
    AgentSlotsBackend, AgentSlotsState, StateSender, admit_patch_json, admit_snapshot_json,
    is_awaiting_authority_json,
};

/// Maximum distinct refusing peers recorded before resetting deduplication.
pub const MAX_REPORTED_PEERS: usize = 1024;

/// Prefix length of peer IDs included in refusal log messages.
pub const SHORT_ID_LENGTH: usize = 12;

/// Number of bind-and-rejoin rounds attempted on coordinator crash within `ROOM_REQUEST_TIMEOUT_MS`.
#[must_use]
pub fn coordinator_takeover_rounds() -> u32 {
    let per_round =
        u64::from(BECOME_COORDINATOR_BIND_RETRIES) * BECOME_COORDINATOR_BIND_RETRY_DELAY_MS;
    let total = ROOM_REQUEST_TIMEOUT_MS as u64;
    total.div_ceil(per_round) as u32
}

/// Collaborator trait for peer-lifecycle delivery operations (`#513` node wiring).
pub trait PeerLifecycleDelivery {
    fn apply_state_sync(&mut self, value: OrderedJsonObject);
    fn apply_patch(&mut self, patch: OrderedJsonObject);
    fn notify_rooms_of_status(&mut self, peer_id: &str, status: &str);
    fn broadcast_patch(&mut self, patch: OrderedJsonObject);
}

/// Collaborator trait for flushing queued room requests on peer connect (`#513` node wiring).
pub trait PeerLifecycleRoomProtocol {
    fn flush_pending_room_requests(&mut self, peer_id: &str);
}

/// Collaborator trait for UDP first-contact lifecycle control (`#513` node wiring).
pub trait PeerLifecycleFirstContact {
    fn start(&mut self);
    fn stop(&mut self);
}

/// Decision when binding the well-known coordinator port fails during startup `joinWellKnownPort`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum JoinBindErrorPlan {
    Rethrow,
    ReportAndClaim { message: String },
}

/// Strategy to claim the elected coordinator role while alone on startup or takeover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ClaimWhileAlonePlan {
    ClaimNow,
    ClaimAfterWait,
}

/// Graceful port-handover plan computed by [`plan_coordinator_handover`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorHandoverPlan {
    pub successor_id: String,
    pub handoff_list: Vec<PeerInfo>,
}

/// State machine stepping through crash-race coordinator port takeover rounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContestCoordinatorState {
    pub self_id: String,
    pub lost_coordinator_id: String,
    pub round: u32,
    pub max_rounds: u32,
    pub last_dial_failure: Option<String>,
}

/// Next step after a bind or dial attempt in [`ContestCoordinatorState`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContestStepPlan {
    Done,
    ReportError { message: String },
    Rejoin,
    NextRoundBind,
}

impl ContestCoordinatorState {
    #[must_use]
    pub fn new(self_id: String, lost_coordinator_id: String) -> Self {
        Self {
            self_id,
            lost_coordinator_id,
            round: 0,
            max_rounds: coordinator_takeover_rounds(),
            last_dial_failure: None,
        }
    }

    /// Evaluates failure of `handleBecomeCoordinator(survivors)` in the current round.
    #[must_use]
    pub fn on_bind_failed(
        &self,
        errno_code: Option<&str>,
        error_message: &str,
        is_now_coordinator: bool,
    ) -> ContestStepPlan {
        if !is_addr_in_use(errno_code, error_message) {
            return ContestStepPlan::ReportError {
                message: format!(
                    "PeerLifecycle: could not take over the vacated coordinator port: {error_message}"
                ),
            };
        }
        if is_now_coordinator {
            return ContestStepPlan::Done;
        }
        ContestStepPlan::Rejoin
    }

    /// Evaluates outcome of dialing whoever currently holds the well-known port.
    #[must_use]
    pub fn on_rejoin_outcome(
        &mut self,
        dial_error: Option<(Option<&str>, &str)>,
        reached_peer_id: Option<&str>,
    ) -> ContestStepPlan {
        let unsettled_cause = if let Some((errno_code, message)) = dial_error {
            if is_connection_refused(errno_code, message) {
                None
            } else {
                Some(message.to_owned())
            }
        } else if reached_peer_id == Some(self.lost_coordinator_id.as_str()) {
            None
        } else {
            return ContestStepPlan::Done;
        };

        self.last_dial_failure = unsettled_cause;
        self.round += 1;
        if self.round < self.max_rounds {
            return ContestStepPlan::NextRoundBind;
        }
        let suffix = self
            .last_dial_failure
            .as_ref()
            .map_or_else(String::new, |msg| format!("; the last dial failed: {msg}"));
        ContestStepPlan::ReportError {
            message: format!(
                "PeerLifecycle: the vacated coordinator port kept changing hands and this peer neither took it nor found a successor holding it{suffix}"
            ),
        }
    }
}

/// Filters `peers` to those this store (`own_id`) should dial, by the rule of [`should_dial_joined_peer`].
#[must_use]
pub fn plan_peer_list_dials(own_id: &str, peers: &[PeerInfo]) -> Vec<PeerInfo> {
    peers
        .iter()
        .filter(|peer| should_dial_joined_peer(own_id, &peer.id))
        .cloned()
        .collect()
}

/// Whether the store `own_id` is the side of the pair that dials `peer_id` for a data connection: the one with the lower device id. Both sides learn of each other (peer list and peer-joined, or each other's first-contact beacon), so if both dialled, every pair would hold two connections.
#[must_use]
pub fn should_dial_joined_peer(own_id: &str, peer_id: &str) -> bool {
    own_id < peer_id
}

/// Constructs a `PeerInfo` record at introduction time.
#[must_use]
pub fn build_introduced_peer(peer_id: &str, data_port: f64, started_at: &str) -> PeerInfo {
    PeerInfo {
        id: peer_id.to_owned(),
        port: data_port,
        started_at: started_at.to_owned(),
        host: None,
    }
}

/// Filters a serialised snapshot for initial sync: coordinators share full agents, non-coordinators
/// share only their own agent record.
#[must_use]
pub fn state_to_share(
    mut state: OrderedJsonObject,
    own_id: &str,
    is_coordinator_or_holder: bool,
) -> OrderedJsonObject {
    if is_coordinator_or_holder {
        return state;
    }
    let own_agent = state
        .get("agents")
        .and_then(OrderedJsonValue::as_object)
        .and_then(|agents| agents.get(own_id))
        .cloned();
    let mut filtered_agents = OrderedJsonObject::new();
    if let Some(own) = own_agent {
        filtered_agents.set(own_id, own);
    }
    state.set("agents", OrderedJsonValue::Object(filtered_agents));
    state
}

/// Builds the startup bind-failure error plan for `joinWellKnownPort`.
#[must_use]
pub fn plan_join_bind_error(
    port: u16,
    errno_code: Option<&str>,
    error_message: &str,
) -> JoinBindErrorPlan {
    if !is_addr_in_use(errno_code, error_message) {
        return JoinBindErrorPlan::Rethrow;
    }
    JoinBindErrorPlan::ReportAndClaim {
        message: format!(
            "MeshStore: could not join or create a mesh on port {port}. \
port {port} is already in use by something that never answered as a reachable coordinator: \
a stale process from a previous run, or an incompatible agent-comms version. \
agent-comms will reach other peers through first contact only until this is resolved. \
({error_message})"
        ),
    }
}

/// Chooses immediate claim vs waiting claim depending on whether first contact is configured.
#[must_use]
pub const fn plan_claim_while_alone(has_first_contact: bool) -> ClaimWhileAlonePlan {
    if has_first_contact {
        ClaimWhileAlonePlan::ClaimAfterWait
    } else {
        ClaimWhileAlonePlan::ClaimNow
    }
}

/// Computes the longest-running successor and remaining peer handoff list for graceful handover.
#[must_use]
pub fn plan_coordinator_handover(
    is_coordinator: bool,
    own_id: &str,
    peers: &[PeerInfo],
) -> Option<CoordinatorHandoverPlan> {
    if !is_coordinator {
        return None;
    }
    let mut remaining: Vec<PeerInfo> = peers
        .iter()
        .filter(|peer| peer.id != own_id)
        .cloned()
        .collect();
    if remaining.is_empty() {
        return None;
    }
    remaining.sort_by(|a, b| {
        let earlier = parse_iso_timestamp_ms(&a.started_at);
        let later = parse_iso_timestamp_ms(&b.started_at);
        match (earlier, later) {
            (Some(ea), Some(lb)) => ea.cmp(&lb),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
    });
    let successor = remaining.remove(0);
    Some(CoordinatorHandoverPlan {
        successor_id: successor.id,
        handoff_list: remaining,
    })
}

/// Whether `retireDepartedAgent` should mark `peer_id` offline and broadcast it.
#[must_use]
pub fn should_retire_departed_agent(is_holder: bool, agent_status: Option<&str>) -> bool {
    is_holder && matches!(agent_status, Some(status) if status != "offline")
}

fn normalise_ordered_state(state: &OrderedJsonObject) -> OrderedJsonObject {
    let mut out = state.clone();
    for key in ["agents", "rooms", "messages", "dms", "deliveryQueues"] {
        if !out.contains_key(key) || matches!(out.get(key), Some(OrderedJsonValue::Null)) {
            out.set(key, OrderedJsonValue::Object(OrderedJsonObject::new()));
        } else if matches!(key, "agents" | "rooms")
            && let Some(OrderedJsonValue::Object(collection)) = out.get(key).cloned()
        {
            let mut updated = OrderedJsonObject::new();
            for (ek, ev) in collection.entries() {
                if let Some(entry_obj) = ev.as_object()
                    && (!entry_obj.contains_key("version")
                        || matches!(entry_obj.get("version"), Some(OrderedJsonValue::Null)))
                {
                    let mut copy = entry_obj.clone();
                    copy.set("version", OrderedJsonValue::Number(1.into()));
                    updated.set(ek.clone(), OrderedJsonValue::Object(copy));
                } else {
                    updated.set(ek.clone(), ev.clone());
                }
            }
            out.set(key, OrderedJsonValue::Object(updated));
        }
    }
    out
}

/// Output of [`PeerLifecycleState::handle_data_message_json`].
#[derive(Clone, Debug, PartialEq)]
pub enum HandleDataMessagePlan {
    Noop,
    ApplyStateSync {
        value: OrderedJsonObject,
        refusal_warning: Option<String>,
    },
    ApplyPatch,
    RefusedPatch {
        refusal_warning: Option<String>,
    },
}

/// Output of [`PeerLifecycleState::handle_holder_accepted_json`].
#[derive(Clone, Debug, PartialEq)]
pub struct HolderAcceptedPlan {
    pub state_sync: Option<OrderedJsonObject>,
    pub departures: Vec<String>,
}

/// Owns per-lifecycle slot accounting, deferred intake, refusal reporting, and crash-contest guard.
#[derive(Debug)]
pub struct PeerLifecycleState {
    slots: AgentSlotsState,
    deferred: DeferredIntake<OrderedJsonValue>,
    reported_peers: HashSet<String>,
    contesting_coordinator_role: bool,
}

impl Default for PeerLifecycleState {
    fn default() -> Self {
        Self::new()
    }
}

impl PeerLifecycleState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: AgentSlotsState::new(),
            deferred: DeferredIntake::new(ROOM_REQUEST_TIMEOUT_MS as i64),
            reported_peers: HashSet::new(),
            contesting_coordinator_role: false,
        }
    }

    pub fn on_agent_deleted(&mut self, agent_id: &str) {
        self.slots.on_agent_deleted(agent_id);
    }

    pub fn forget_source(&mut self, peer_id: &str, backend: &dyn AgentSlotsBackend) {
        self.slots.release(peer_id, backend);
        self.deferred.drop_sender(peer_id);
        self.reported_peers.remove(peer_id);
    }

    pub fn try_begin_contest(&mut self) -> bool {
        if self.contesting_coordinator_role {
            return false;
        }
        self.contesting_coordinator_role = true;
        true
    }

    pub fn end_contest(&mut self) {
        self.contesting_coordinator_role = false;
    }

    /// Formats and deduplicates refusal warnings per peer.
    pub fn record_refused(&mut self, peer_id: &str, refused: usize) -> Option<String> {
        if refused == 0 || self.reported_peers.contains(peer_id) {
            return None;
        }
        if self.reported_peers.len() >= MAX_REPORTED_PEERS {
            self.reported_peers.clear();
        }
        self.reported_peers.insert(peer_id.to_owned());
        let short_id: String = peer_id.chars().take(SHORT_ID_LENGTH).collect();
        Some(format!(
            "PeerLifecycle: refused {refused} record(s) of state from peer {short_id}: an agent is described by its own store or the coordinator, and a snapshot is bounded"
        ))
    }

    /// Processes an incoming `state_sync` or `state_update` message.
    pub fn handle_data_message_json<V>(
        &mut self,
        now_ms: i64,
        sender: &StateSender,
        own_id: &str,
        msg: &OrderedJsonObject,
        backend: &mut dyn AgentSlotsBackend,
        version_of: V,
    ) -> HandleDataMessagePlan
    where
        V: Fn(&str) -> Option<f64>,
    {
        let Some(method) = msg.get_str("method") else {
            return HandleDataMessagePlan::Noop;
        };
        if method == "state_sync" {
            let raw_state = msg
                .get("state")
                .and_then(OrderedJsonValue::as_object)
                .cloned()
                .unwrap_or_default();
            let normalised = normalise_ordered_state(&raw_state);
            let admitted = admit_snapshot_json(
                &normalised,
                sender,
                own_id,
                &mut self.slots,
                &sender.id,
                backend,
            );
            for agent in &admitted.awaiting_authority {
                if let Some(id) = agent.as_object().and_then(|o| o.get_str("id")) {
                    self.deferred
                        .hold_agent(now_ms, &sender.id, id, agent.clone());
                }
            }
            let refusal_warning = self.record_refused(&sender.id, admitted.refused);
            return HandleDataMessagePlan::ApplyStateSync {
                value: admitted.value,
                refusal_warning,
            };
        }
        if method == "state_update" {
            let Some(patch) = msg.get("patch").and_then(OrderedJsonValue::as_object) else {
                return HandleDataMessagePlan::Noop;
            };
            if !admit_patch_json(patch, sender, own_id, &mut self.slots, &sender.id, backend) {
                if is_awaiting_authority_json(patch, sender) {
                    let patch_type = patch.get_str("type");
                    if patch_type == Some("agent_upsert")
                        && let Some(agent_val) = patch.get("agent")
                        && let Some(id) = agent_val.as_object().and_then(|o| o.get_str("id"))
                    {
                        self.deferred
                            .hold_agent(now_ms, &sender.id, id, agent_val.clone());
                    } else if patch_type == Some("agent_offline")
                        && let Some(agent_id) = patch.get_str("agentId")
                    {
                        self.deferred.hold_departure(
                            now_ms,
                            &sender.id,
                            agent_id,
                            version_of(agent_id),
                        );
                    }
                }
                let refusal_warning = self.record_refused(&sender.id, 1);
                return HandleDataMessagePlan::RefusedPatch { refusal_warning };
            }
            return HandleDataMessagePlan::ApplyPatch;
        }
        HandleDataMessagePlan::Noop
    }

    /// Releases deferred state held for newly accepted coordinator `holder_id`.
    pub fn handle_holder_accepted_json<V>(
        &mut self,
        now_ms: i64,
        holder_id: &str,
        own_id: &str,
        backend: &mut dyn AgentSlotsBackend,
        version_of: V,
    ) -> HolderAcceptedPlan
    where
        V: FnMut(&str) -> Option<f64>,
    {
        let released = self.deferred.release(now_ms, holder_id, version_of);
        if released.agents.is_empty() && released.departures.is_empty() {
            return HolderAcceptedPlan {
                state_sync: None,
                departures: Vec::new(),
            };
        }
        let mut agents_map = OrderedJsonObject::new();
        for agent in released.agents {
            if let Some(id) = agent
                .as_object()
                .and_then(|o| o.get_str("id"))
                .map(str::to_owned)
            {
                agents_map.set(id, agent);
            }
        }
        let mut snapshot = OrderedJsonObject::new();
        snapshot.set("agents", OrderedJsonValue::Object(agents_map));
        let sender = StateSender {
            id: holder_id.to_owned(),
            is_coordinator: true,
        };
        let admitted = admit_snapshot_json(
            &snapshot,
            &sender,
            own_id,
            &mut self.slots,
            holder_id,
            backend,
        );
        HolderAcceptedPlan {
            state_sync: Some(admitted.value),
            departures: released.departures,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_side_of_a_pair_dials() {
        let peers = [peer("aa", ""), peer("bb", ""), peer("cc", "")];
        let dialled: Vec<(&str, String)> = peers
            .iter()
            .flat_map(|own| {
                plan_peer_list_dials(&own.id, &peers)
                    .into_iter()
                    .map(move |other| (own.id.as_str(), other.id))
            })
            .collect();
        assert_eq!(
            dialled,
            [
                ("aa", "bb".to_owned()),
                ("aa", "cc".to_owned()),
                ("bb", "cc".to_owned())
            ]
        );
    }

    fn peer(id: &str, started_at: &str) -> PeerInfo {
        PeerInfo {
            id: id.to_owned(),
            port: 1.0,
            started_at: started_at.to_owned(),
            host: None,
        }
    }

    #[test]
    fn handover_picks_earliest_valid_timestamp_and_sorts_unreadable_last() {
        let peers = vec![
            peer("self", "2026-01-01T00:00:00.000Z"),
            peer("bad-ts", "not a date"),
            peer("newer", "2026-05-01T00:00:00.000Z"),
            peer("oldest", "2026-02-01T00:00:00.000Z"),
        ];
        let plan = plan_coordinator_handover(true, "self", &peers).expect("handover");
        assert_eq!(plan.successor_id, "oldest");
        assert_eq!(plan.handoff_list.len(), 2);
        assert_eq!(plan.handoff_list[0].id, "newer");
        assert_eq!(plan.handoff_list[1].id, "bad-ts");
    }

    #[test]
    fn crash_contest_rounds_and_unsettled_clearing() {
        let mut contest = ContestCoordinatorState::new("low".into(), "lost".into());
        assert_eq!(contest.max_rounds, 100);
        // EADDRINUSE when not already coordinator leads to Rejoin.
        assert_eq!(
            contest.on_bind_failed(Some("EADDRINUSE"), "in use", false),
            ContestStepPlan::Rejoin
        );
        // Rejoining the dying lost holder leaves no dial cause and continues.
        assert_eq!(
            contest.on_rejoin_outcome(None, Some("lost")),
            ContestStepPlan::NextRoundBind
        );
        assert_eq!(contest.last_dial_failure, None);
        // Rejoining a real winner succeeds.
        assert_eq!(
            contest.on_rejoin_outcome(None, Some("winner")),
            ContestStepPlan::Done
        );
    }

    #[test]
    fn record_refused_dedups_and_resets_at_cap() {
        let mut state = PeerLifecycleState::new();
        let first = state.record_refused("peer-abcdef1234567890", 2);
        assert!(
            first
                .as_deref()
                .is_some_and(|m| m.contains("refused 2 record(s)") && m.contains("peer-abcdef1"))
        );
        assert_eq!(state.record_refused("peer-abcdef1234567890", 2), None);
        assert_eq!(state.record_refused("peer-x", 0), None);
    }

    #[test]
    fn state_to_share_keeps_only_own_for_non_coordinator() {
        let mut agents = OrderedJsonObject::new();
        agents.set("self", OrderedJsonValue::String("s".into()));
        agents.set("other", OrderedJsonValue::String("o".into()));
        let mut snap = OrderedJsonObject::new();
        snap.set("agents", OrderedJsonValue::Object(agents));

        let non_coord = state_to_share(snap.clone(), "self", false);
        assert_eq!(
            non_coord
                .get("agents")
                .and_then(OrderedJsonValue::as_object)
                .map(OrderedJsonObject::len),
            Some(1)
        );
        let coord = state_to_share(snap, "self", true);
        assert_eq!(
            coord
                .get("agents")
                .and_then(OrderedJsonValue::as_object)
                .map(OrderedJsonObject::len),
            Some(2)
        );
    }
}
