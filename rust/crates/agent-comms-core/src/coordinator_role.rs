//! Sans-IO coordinator role election state machine (`#341`, `#507`).
//!
//! Wraps `wire_mesh_kernel::domain::coordinator_election::CoordinatorElection` with
//! agent-comms' machine-local claim gating, per-sender pending wait buffer, reply
//! deduplication (`term:holder`), exponential takeover backoff capped at `0x7fff_ffff` ms,
//! lowest-survivor recovery, and serialized holding transition tracking.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde::Serialize;
use wire_mesh_kernel::domain::coordinator_election::{
    ClaimRefusal, CoordinatorClaim, CoordinatorElection, EvaluationOutcome, is_supersedable_term,
};
use wire_mesh_kernel::domain::room_path::{device_id_from_hex, device_id_to_hex};
use wire_mesh_kernel::wire::transport::CoordinatorFrame;

/// Maximum delay accepted by JS/Tokio timers: longer delays clamp here so backoff cannot burst.
pub const MAX_TIMER_MS: u64 = 0x7fff_ffff;

/// Maximum waiting claims held per sending peer while their named holder has no session here.
pub const PENDING_CLAIMS_PER_SENDER: usize = 4;

/// Currently accepted coordinator claim in hex form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorClaimView {
    pub term: u64,
    pub holder: String,
}

#[derive(Clone, Debug)]
struct PendingClaim {
    id: u64,
    frame: CoordinatorFrame,
    holder: String,
}

/// Timer schedule emitted when a claim wait starts or restarts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimWaitSchedule {
    pub generation: u64,
    pub wait_ms: u64,
}

/// Waiting claim released upon its holder's machine-local session enrolment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasedPendingClaim {
    pub sender_id: String,
    pub frame: CoordinatorFrame,
}

/// Plan returned by [`CoordinatorRoleState::announce_to_begin`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnounceToPlan {
    pub current_frame: Option<CoordinatorFrame>,
    pub cancelled_pending_ids: Vec<u64>,
    pub released: Vec<ReleasedPendingClaim>,
}

/// Plan returned by [`CoordinatorRoleState::handle_claim`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandleClaimPlan {
    Noop,
    SetAside {
        schedule_pending_id: Option<u64>,
        cancelled_pending_ids: Vec<u64>,
        wait_ms: u64,
    },
    Accepted {
        holder_hex: String,
        broadcast_frame: CoordinatorFrame,
    },
    RetainedReply {
        reply_frame: CoordinatorFrame,
    },
}

/// Plan returned by [`CoordinatorRoleState::handle_departure`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeparturePlan {
    Ignore,
    ClaimNow { frame: CoordinatorFrame },
    WaitForTakeover(ClaimWaitSchedule),
}

/// Outcome of computing a holding state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldingTransition {
    Gained,
    Lost,
}

/// Plan returned by [`CoordinatorRoleState::stop`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopPlan {
    pub cancelled_pending_ids: Vec<u64>,
}

fn ranked_first(left: &PendingClaim, right: &PendingClaim) -> Ordering {
    if left.frame.term != right.frame.term {
        return right.frame.term.cmp(&left.frame.term);
    }
    left.frame.coordinator.cmp(&right.frame.coordinator)
}

fn ranked_released_first(left: &ReleasedPendingClaim, right: &ReleasedPendingClaim) -> Ordering {
    if left.frame.term != right.frame.term {
        return right.frame.term.cmp(&left.frame.term);
    }
    left.frame.coordinator.cmp(&right.frame.coordinator)
}

fn same_claim(frame: &CoordinatorFrame, claim: &CoordinatorClaim) -> bool {
    frame.term == claim.term && frame.coordinator == claim.coordinator
}

fn claim_to_frame(claim: &CoordinatorClaim) -> CoordinatorFrame {
    CoordinatorFrame {
        term: claim.term,
        coordinator: claim.coordinator,
        capacity_hint: claim.capacity_hint,
    }
}

fn format_refusal(refusal: ClaimRefusal) -> String {
    refusal.to_string()
}

/// Sans-IO state machine for the machine-local coordinator role election.
#[derive(Debug)]
pub struct CoordinatorRoleState {
    election: Option<CoordinatorElection>,
    holding: bool,
    stopped: bool,
    claim_wait_ms: u64,
    claim_wait_gen: u64,
    takeover_streak: u32,
    answered: HashMap<String, String>,
    pending: HashMap<String, Vec<PendingClaim>>,
    next_pending_id: u64,
}

impl CoordinatorRoleState {
    #[must_use]
    pub fn new(claim_wait_ms: u64) -> Self {
        Self {
            election: None,
            holding: false,
            stopped: false,
            claim_wait_ms,
            claim_wait_gen: 0,
            takeover_streak: 0,
            answered: HashMap::new(),
            pending: HashMap::new(),
            next_pending_id: 1,
        }
    }

    fn ensure_election(&mut self, own_peer_id: &str) -> Result<&mut CoordinatorElection, String> {
        if self.election.is_none() {
            let own_device = device_id_from_hex(own_peer_id)
                .ok_or_else(|| format!("invalid own device id hex: {own_peer_id}"))?;
            self.election = Some(CoordinatorElection::new(own_device));
        }
        Ok(self
            .election
            .as_mut()
            .unwrap_or_else(|| unreachable!("initialized immediately above")))
    }

    /// Whether this side currently holds the coordinator role (after transition application).
    #[must_use]
    pub const fn is_holder(&self) -> bool {
        self.holding
    }

    /// Whether [`Self::stop`] has been called.
    #[must_use]
    pub const fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Currently accepted claim in hex form, or `None` before any claim was made or accepted.
    #[must_use]
    pub fn current(&self) -> Option<CoordinatorClaimView> {
        let claim = self
            .election
            .as_ref()
            .and_then(CoordinatorElection::current)?;
        Some(CoordinatorClaimView {
            term: claim.term,
            holder: device_id_to_hex(&claim.coordinator),
        })
    }

    /// Whether a claim has been accepted, or is set aside until its holder has a session here.
    #[must_use]
    pub fn knows_of_coordinator(&self) -> bool {
        self.current().is_some() || !self.pending.is_empty()
    }

    /// Computes whether this side is currently the self-elected incumbent and not stopped.
    #[must_use]
    pub fn desired_holding(&self) -> bool {
        !self.stopped
            && self
                .election
                .as_ref()
                .is_some_and(CoordinatorElection::is_self)
    }

    /// Applies the transition from the last recorded `holding` state to the current desired state.
    pub fn apply_holding_transition(&mut self) -> Option<HoldingTransition> {
        let holds = self.desired_holding();
        if holds == self.holding {
            return None;
        }
        self.holding = holds;
        Some(if holds {
            HoldingTransition::Gained
        } else {
            HoldingTransition::Lost
        })
    }

    /// Claims the role immediately when no incumbent is known.
    ///
    /// # Errors
    ///
    /// Returns an error if `own_peer_id` is invalid or the term ceiling is reached.
    pub fn claim_if_vacant(
        &mut self,
        own_peer_id: &str,
    ) -> Result<Option<CoordinatorFrame>, String> {
        if self.stopped {
            return Ok(None);
        }
        let election = self.ensure_election(own_peer_id)?;
        if election.current().is_some() {
            return Ok(None);
        }
        election.claim(None).map(Some).map_err(format_refusal)
    }

    /// Starts the initial startup wait when no incumbent is known yet.
    ///
    /// # Errors
    ///
    /// Returns an error if `own_peer_id` is invalid.
    pub fn claim_if_vacant_after_wait(
        &mut self,
        own_peer_id: &str,
    ) -> Result<Option<ClaimWaitSchedule>, String> {
        if self.stopped {
            return Ok(None);
        }
        let election = self.ensure_election(own_peer_id)?;
        if election.current().is_some() {
            return Ok(None);
        }
        Ok(Some(self.start_claim_wait()))
    }

    /// Prepares the announcement and releases waiting claims for a newly enrolled session.
    pub fn announce_to_begin(
        &mut self,
        handle_id: &str,
        election_peers: &HashSet<String>,
    ) -> AnnounceToPlan {
        self.answered.remove(handle_id);
        let mut cancelled_pending_ids = Vec::new();
        let mut released = Vec::new();

        let senders: Vec<String> = self.pending.keys().cloned().collect();
        for sender in senders {
            let Some(mut entries) = self.pending.remove(&sender) else {
                continue;
            };
            let mut kept = Vec::with_capacity(entries.len());
            for entry in entries.drain(..) {
                if entry.holder == handle_id {
                    cancelled_pending_ids.push(entry.id);
                    if election_peers.contains(&sender) {
                        released.push(ReleasedPendingClaim {
                            sender_id: sender.clone(),
                            frame: entry.frame,
                        });
                    }
                } else {
                    kept.push(entry);
                }
            }
            if !kept.is_empty() {
                self.pending.insert(sender, kept);
            }
        }
        released.sort_by(ranked_released_first);

        let current_frame = self
            .election
            .as_ref()
            .and_then(CoordinatorElection::announce_current);

        AnnounceToPlan {
            current_frame,
            cancelled_pending_ids,
            released,
        }
    }

    /// Evaluates or sets aside an incoming coordinator claim from `sender_id`.
    ///
    /// # Errors
    ///
    /// Returns an error if `own_peer_id` is not a valid 64-character lowercase hex device ID.
    pub fn handle_claim(
        &mut self,
        own_peer_id: &str,
        sender_id: &str,
        frame: CoordinatorFrame,
        election_peers: &HashSet<String>,
    ) -> Result<HandleClaimPlan, String> {
        if self.stopped {
            return Ok(HandleClaimPlan::Noop);
        }

        let holder_hex = device_id_to_hex(&frame.coordinator);
        let holder_is_here = holder_hex == own_peer_id
            || holder_hex == sender_id
            || election_peers.contains(&holder_hex);
        if !holder_is_here {
            return Ok(self.set_aside(sender_id, frame, holder_hex));
        }

        let election = self.ensure_election(own_peer_id)?;
        match election.evaluate(&frame) {
            EvaluationOutcome::Accepted { .. } => {
                self.answered.clear();
                self.claim_wait_gen = self.claim_wait_gen.wrapping_add(1);
                self.takeover_streak = 0;
                Ok(HandleClaimPlan::Accepted {
                    holder_hex,
                    broadcast_frame: frame,
                })
            }
            EvaluationOutcome::Retained { incumbent } => {
                if same_claim(&frame, &incumbent) {
                    return Ok(HandleClaimPlan::Noop);
                }
                let answer = format!(
                    "{}:{}",
                    incumbent.term,
                    device_id_to_hex(&incumbent.coordinator)
                );
                if self.answered.get(sender_id) == Some(&answer) {
                    return Ok(HandleClaimPlan::Noop);
                }
                self.answered.insert(sender_id.to_owned(), answer);
                Ok(HandleClaimPlan::RetainedReply {
                    reply_frame: claim_to_frame(&incumbent),
                })
            }
            EvaluationOutcome::Rejected => Ok(HandleClaimPlan::Noop),
        }
    }

    fn set_aside(
        &mut self,
        sender_id: &str,
        frame: CoordinatorFrame,
        holder_hex: String,
    ) -> HandleClaimPlan {
        if !is_supersedable_term(frame.term) {
            return HandleClaimPlan::Noop;
        }
        let mut cancelled_pending_ids = Vec::new();
        let entries = self.pending.entry(sender_id.to_owned()).or_default();
        if let Some(pos) = entries.iter().position(|entry| entry.holder == holder_hex) {
            if entries[pos].frame.term >= frame.term {
                return HandleClaimPlan::Noop;
            }
            let replaced = entries.remove(pos);
            cancelled_pending_ids.push(replaced.id);
        }

        let new_id = self.next_pending_id;
        self.next_pending_id = self.next_pending_id.wrapping_add(1);
        entries.push(PendingClaim {
            id: new_id,
            frame,
            holder: holder_hex,
        });
        entries.sort_by(ranked_first);

        let mut schedule_pending_id = Some(new_id);
        if entries.len() > PENDING_CLAIMS_PER_SENDER {
            for extra in entries.drain(PENDING_CLAIMS_PER_SENDER..) {
                if extra.id == new_id {
                    schedule_pending_id = None;
                } else {
                    cancelled_pending_ids.push(extra.id);
                }
            }
        }

        HandleClaimPlan::SetAside {
            schedule_pending_id,
            cancelled_pending_ids,
            wait_ms: self.claim_wait_ms,
        }
    }

    /// Expires one waiting claim by timer ID.
    pub fn expire_pending(&mut self, pending_id: u64) {
        let mut empty_senders = Vec::new();
        for (sender, entries) in &mut self.pending {
            entries.retain(|entry| entry.id != pending_id);
            if entries.is_empty() {
                empty_senders.push(sender.clone());
            }
        }
        for sender in empty_senders {
            self.pending.remove(&sender);
        }
    }

    /// Handles departure of `departed_peer_id`.
    ///
    /// # Errors
    ///
    /// Returns an error if device IDs are malformed or the term limit is exceeded.
    pub fn handle_departure(
        &mut self,
        own_peer_id: &str,
        departed_peer_id: &str,
        election_peers: &HashSet<String>,
    ) -> Result<DeparturePlan, String> {
        if self.stopped {
            return Ok(DeparturePlan::Ignore);
        }
        let Some(current) = self.current() else {
            return Ok(DeparturePlan::Ignore);
        };
        if current.holder != departed_peer_id {
            return Ok(DeparturePlan::Ignore);
        }
        if self.is_lowest_survivor(own_peer_id, departed_peer_id, election_peers)? {
            let frame = self
                .ensure_election(own_peer_id)?
                .claim(None)
                .map_err(format_refusal)?;
            return Ok(DeparturePlan::ClaimNow { frame });
        }
        Ok(DeparturePlan::WaitForTakeover(self.start_claim_wait()))
    }

    /// Handles expiration of the claim wait timer for `generation`.
    ///
    /// # Errors
    ///
    /// Returns an error if `own_peer_id` is invalid or the term ceiling is reached.
    pub fn on_claim_wait_fired(
        &mut self,
        own_peer_id: &str,
        generation: u64,
        election_peers: &HashSet<String>,
    ) -> Result<Option<CoordinatorFrame>, String> {
        if self.stopped || generation != self.claim_wait_gen {
            return Ok(None);
        }
        if !self.incumbent_unreachable(own_peer_id, election_peers) {
            return Ok(None);
        }
        self.takeover_streak = self.takeover_streak.saturating_add(1);
        let frame = self
            .ensure_election(own_peer_id)?
            .claim(None)
            .map_err(format_refusal)?;
        Ok(Some(frame))
    }

    fn is_lowest_survivor(
        &self,
        own_peer_id: &str,
        departed_peer_id: &str,
        election_peers: &HashSet<String>,
    ) -> Result<bool, String> {
        let own = device_id_from_hex(own_peer_id)
            .ok_or_else(|| format!("invalid own device id hex: {own_peer_id}"))?;
        for id in election_peers {
            if id == departed_peer_id || id == own_peer_id {
                continue;
            }
            if let Some(other) = device_id_from_hex(id)
                && other < own
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Starts the wait for another coordinator if `peer_id` is the current one, without claiming the role now even if nobody else is there to claim it.
    pub fn wait_for_takeover_from(&mut self, peer_id: &str) -> Option<ClaimWaitSchedule> {
        if self.stopped || self.current()?.holder != peer_id {
            return None;
        }
        Some(self.start_claim_wait())
    }

    /// Whether no coordinator is known, or the known one is another node this side has no election session to.
    #[must_use]
    pub fn incumbent_unreachable(
        &self,
        own_peer_id: &str,
        election_peers: &HashSet<String>,
    ) -> bool {
        let Some(claim) = self.current() else {
            return true;
        };
        if claim.holder == own_peer_id {
            return false;
        }
        !election_peers.contains(&claim.holder)
    }

    fn start_claim_wait(&mut self) -> ClaimWaitSchedule {
        self.claim_wait_gen = self.claim_wait_gen.wrapping_add(1);
        let shift = self.takeover_streak.min(31);
        let wait_ms = self
            .claim_wait_ms
            .saturating_mul(1u64 << shift)
            .min(MAX_TIMER_MS);
        ClaimWaitSchedule {
            generation: self.claim_wait_gen,
            wait_ms,
        }
    }

    /// Stops participating in elections and drains all pending claim timers.
    pub fn stop(&mut self) -> StopPlan {
        self.stopped = true;
        self.claim_wait_gen = self.claim_wait_gen.wrapping_add(1);
        let mut cancelled_pending_ids = Vec::new();
        for (_, entries) in self.pending.drain() {
            for entry in entries {
                cancelled_pending_ids.push(entry.id);
            }
        }
        StopPlan {
            cancelled_pending_ids,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn frame(holder_hex: &str, term: u64) -> CoordinatorFrame {
        CoordinatorFrame {
            term,
            coordinator: device_id_from_hex(holder_hex).expect("valid hex"),
            capacity_hint: None,
        }
    }

    #[test]
    fn lone_claim_holds_at_term_zero_and_dedups_stale_replies() {
        let holder = hex('9');
        let stale_peer = hex('1');
        let peers = HashSet::from([stale_peer.clone()]);

        let mut role = CoordinatorRoleState::new(15_000);
        let claimed = role
            .claim_if_vacant(&holder)
            .expect("claim")
            .expect("vacant claim");
        assert_eq!(claimed.term, 0);
        // Advance incumbent to term 1 so stale_peer's term-0 claim loses cleanly.
        assert!(matches!(
            role.handle_claim(&holder, &holder, frame(&holder, 1), &peers)
                .expect("raise"),
            HandleClaimPlan::Accepted { .. }
        ));
        assert_eq!(
            role.apply_holding_transition(),
            Some(HoldingTransition::Gained)
        );
        assert!(role.is_holder());

        assert!(matches!(
            role.handle_claim(&holder, &stale_peer, frame(&stale_peer, 0), &peers)
                .expect("eval"),
            HandleClaimPlan::RetainedReply { .. }
        ));
        assert_eq!(
            role.handle_claim(&holder, &stale_peer, frame(&stale_peer, 0), &peers)
                .expect("dedup"),
            HandleClaimPlan::Noop
        );
    }

    #[test]
    fn pending_claims_cap_at_four_rank_and_release_in_order() {
        let self_id = hex('5');
        let sender = hex('7');
        let peers = HashSet::from([sender.clone()]);
        let mut role = CoordinatorRoleState::new(15_000);

        for idx in 0..=4 {
            let mut h = format!("{idx:01x}").repeat(64);
            h.replace_range(0..1, "a");
            let plan = role
                .handle_claim(&self_id, &sender, frame(&h, 4 + idx as u64), &peers)
                .expect("set aside");
            match plan {
                HandleClaimPlan::SetAside { .. } => {}
                other => panic!("unexpected plan: {other:?}"),
            }
        }

        let mut dropped_holder = "0".repeat(64);
        dropped_holder.replace_range(0..1, "a");
        let peers_with_zero = HashSet::from([sender.clone(), dropped_holder.clone()]);
        let plan0 = role.announce_to_begin(&dropped_holder, &peers_with_zero);
        assert!(plan0.released.is_empty());

        let mut kept_holder = "1".repeat(64);
        kept_holder.replace_range(0..1, "a");
        let peers_with_one = HashSet::from([sender.clone(), kept_holder.clone()]);
        let plan1 = role.announce_to_begin(&kept_holder, &peers_with_one);
        assert_eq!(plan1.released.len(), 1);
        assert_eq!(plan1.released[0].frame.term, 5);
    }

    #[test]
    fn a_claim_set_aside_tells_of_a_coordinator_until_it_expires() {
        let (self_id, sender, holder) = (hex('5'), hex('7'), hex('1'));
        let peers = HashSet::from([sender.clone()]);
        let mut role = CoordinatorRoleState::new(15_000);
        assert!(!role.knows_of_coordinator());

        let HandleClaimPlan::SetAside {
            schedule_pending_id: Some(pending_id),
            ..
        } = role
            .handle_claim(&self_id, &sender, frame(&holder, 0), &peers)
            .expect("evaluated")
        else {
            panic!("the holder has no session here");
        };
        assert_eq!(role.current(), None);
        assert!(role.knows_of_coordinator());
        role.expire_pending(pending_id);
        assert!(!role.knows_of_coordinator());

        let _ = role
            .handle_claim(&self_id, &holder, frame(&holder, 0), &peers)
            .expect("evaluated");
        assert!(role.knows_of_coordinator());
    }

    #[test]
    fn takeover_backoff_doubles_and_resets_when_reachable_claim_accepted() {
        let self_id = hex('5');
        let absent = hex('1');
        let lower_survivor = hex('2');
        let reachable = hex('3');
        let mut role = CoordinatorRoleState::new(1_000);

        let _ = role
            .handle_claim(
                &self_id,
                &absent,
                frame(&absent, 0),
                &HashSet::from([absent.clone()]),
            )
            .expect("accept absent");
        // Another lower-ID survivor exists in election_peers, so self waits before claiming.
        let survivor_peers = HashSet::from([lower_survivor.clone()]);
        let wait0 = match role
            .handle_departure(&self_id, &absent, &survivor_peers)
            .expect("dep")
        {
            DeparturePlan::WaitForTakeover(s) => s,
            other => panic!("expected WaitForTakeover, got {other:?}"),
        };
        assert_eq!(wait0.wait_ms, 1_000);

        // Incumbent (`absent`) is still not in survivor_peers -> fires and claims at raised term.
        let taken = role
            .on_claim_wait_fired(&self_id, wait0.generation, &survivor_peers)
            .expect("fire")
            .expect("claim");
        assert_eq!(taken.term, 1);
        assert_eq!(role.takeover_streak, 1);
        assert_eq!(role.start_claim_wait().wait_ms, 2_000);

        // Accepting a reachable claim resets streak to 0, restoring the base wait.
        let _ = role
            .handle_claim(
                &self_id,
                &reachable,
                frame(&reachable, 3),
                &HashSet::from([reachable.clone()]),
            )
            .expect("accept reachable");
        assert_eq!(role.takeover_streak, 0);
        assert_eq!(role.start_claim_wait().wait_ms, 1_000);
    }

    #[test]
    fn backoff_clamps_to_max_timer_ms() {
        let mut role = CoordinatorRoleState::new(15_000);
        role.takeover_streak = 25;
        let schedule = role.start_claim_wait();
        assert_eq!(schedule.wait_ms, MAX_TIMER_MS);
    }

    #[test]
    fn unsupersedable_term_and_stop_behavior() {
        let self_id = hex('2');
        let other = hex('9');
        let peers = HashSet::from([other.clone()]);
        let mut role = CoordinatorRoleState::new(15_000);
        assert!(matches!(
            role.handle_claim(&self_id, &other, frame(&other, (1u64 << 53) - 1), &peers)
                .expect("rejected cleanly"),
            HandleClaimPlan::Noop
        ));
        assert_eq!(role.current(), None);

        let _ = role.claim_if_vacant(&self_id).expect("claim");
        assert_eq!(
            role.apply_holding_transition(),
            Some(HoldingTransition::Gained)
        );
        let _ = role.stop();
        assert_eq!(
            role.apply_holding_transition(),
            Some(HoldingTransition::Lost)
        );
        assert!(!role.is_holder());
    }
}
