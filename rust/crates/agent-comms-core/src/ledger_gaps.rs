//! Gap detection for the account ledger's replicated writer logs (`#344`, `#509`).
//!
//! Tracks each live source's announced `head-seq` per writer log, compares against this side's
//! local heads on each replication round, reports logs that remain behind for
//! [`LEDGER_STALL_ROUNDS`], and requests missing entries from every source that announced a higher
//! head.

use std::collections::{HashMap, HashSet, VecDeque};

use wire_mesh_kernel::domain::room_path::bytes_to_hex;

/// Consecutive replication rounds a log may stay behind without advancing before being reported.
pub const LEDGER_STALL_ROUNDS: u64 = 3;

/// Rounds between repeated stall reports when the gap continues to grow, and between over-limit reports.
pub const LEDGER_REPORT_REPEAT_ROUNDS: u64 = 10;

/// Maximum number of writer logs tracked simultaneously.
pub const MAX_TRACKED_LEDGER_LOGS: usize = 256;

const REMEMBERED_REPORTS_PER_LOG: usize = 4;
const MAX_REMEMBERED_REPORTS: usize = REMEMBERED_REPORTS_PER_LOG * MAX_TRACKED_LEDGER_LOGS;

/// Furthest ahead of local head an announced head is accepted without being ignored as out-of-range.
pub const MAX_ANNOUNCED_HEAD_DISTANCE: u64 = 1_000_000;

/// Summary of one stalled writer log for `whoami` reporting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StalledLedgerLog {
    pub log: String,
    pub local_head: u64,
    pub announced_head: u64,
    pub rounds: u64,
}

/// Planned `data-request` frame emitted by [`LedgerGapTrackerState::round`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerGapRequest {
    pub source: String,
    pub peer: Vec<u8>,
    pub from_seq: u64,
}

/// Errors and requests produced by one round of [`LedgerGapTrackerState::round`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerRoundPlan {
    pub errors: Vec<String>,
    pub requests: Vec<LedgerGapRequest>,
}

#[derive(Clone, Debug)]
struct LogState {
    id: Vec<u8>,
    heads: Vec<(String, u64)>,
    last_local: Option<u64>,
    rounds: u64,
    reported_gap: u64,
    reported_at_round: Option<u64>,
}

/// Sans-IO state machine for account-ledger gap detection.
#[derive(Clone, Debug, Default)]
pub struct LedgerGapTrackerState {
    logs: Vec<(String, LogState)>,
    round_number: u64,
    over_limit_reported_at_round: Option<u64>,
    held: HashSet<String>,
    reported_out_of_range_set: HashSet<String>,
    reported_out_of_range_order: VecDeque<String>,
    pending_errors: Vec<String>,
}

impl LedgerGapTrackerState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the head `source` announced for `log`. Any over-limit notice generated synchronously
    /// is queued and drained via [`Self::take_pending_errors`] or included in the next round.
    pub fn note_have(&mut self, source: &str, log: &[u8], head: u64) {
        let key = bytes_to_hex(log);
        if let Some((_, state)) = self.logs.iter_mut().find(|(k, _)| k == &key) {
            if let Some((_, existing_head)) = state.heads.iter_mut().find(|(s, _)| s == source) {
                *existing_head = head;
            } else {
                state.heads.push((source.to_owned(), head));
            }
            return;
        }
        if self.logs.len() >= MAX_TRACKED_LEDGER_LOGS && !self.make_room_for(&key) {
            self.report_over_limit();
            return;
        }
        self.logs.push((
            key,
            LogState {
                id: log.to_vec(),
                heads: vec![(source.to_owned(), head)],
                last_local: None,
                rounds: 0,
                reported_gap: 0,
                reported_at_round: None,
            },
        ));
    }

    /// Returns any error messages emitted synchronously since the previous call (e.g. from `note_have`).
    pub fn take_pending_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_errors)
    }

    /// Unique source peer IDs currently holding at least one announced head.
    #[must_use]
    pub fn candidate_sources(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (_, state) in &self.logs {
            for (source, _) in &state.heads {
                if seen.insert(source.clone()) {
                    out.push(source.clone());
                }
            }
        }
        out
    }

    fn make_room_for(&mut self, key: &str) -> bool {
        if !self.held.contains(key) {
            return false;
        }
        if let Some(pos) = self.logs.iter().position(|(k, _)| !self.held.contains(k)) {
            self.logs.remove(pos);
            return true;
        }
        false
    }

    fn report_over_limit(&mut self) {
        if let Some(last) = self.over_limit_reported_at_round
            && self.round_number.saturating_sub(last) < LEDGER_REPORT_REPEAT_ROUNDS
        {
            return;
        }
        self.over_limit_reported_at_round = Some(self.round_number);
        self.pending_errors.push(format!(
            "the account ledger announces more than {MAX_TRACKED_LEDGER_LOGS} writer logs, which is more than any account has: the logs beyond them that this machine holds nothing of are ignored, so one of them that stays behind is not reported"
        ));
    }

    fn first_report_of_out_of_range(&mut self, key: &str, source: &str) -> bool {
        let id = format!("{key}:{source}");
        if self.reported_out_of_range_set.contains(&id) {
            return false;
        }
        self.reported_out_of_range_set.insert(id.clone());
        self.reported_out_of_range_order.push_back(id);
        if self.reported_out_of_range_set.len() > MAX_REMEMBERED_REPORTS
            && let Some(oldest) = self.reported_out_of_range_order.pop_front()
        {
            self.reported_out_of_range_set.remove(&oldest);
        }
        true
    }

    fn remove_out_of_range_remembered(&mut self, id: &str) {
        if self.reported_out_of_range_set.remove(id) {
            self.reported_out_of_range_order.retain(|entry| entry != id);
        }
    }

    /// Runs one replication round comparing announced heads against `local_heads`, returning
    /// errors to emit and `data-request` frames to dispatch.
    pub fn round<F>(
        &mut self,
        local_heads: &HashMap<String, u64>,
        offline: bool,
        mut is_live: F,
    ) -> LedgerRoundPlan
    where
        F: FnMut(&str) -> bool,
    {
        self.round_number += 1;
        self.held = local_heads.keys().cloned().collect();
        let mut plan = LedgerRoundPlan {
            errors: self.take_pending_errors(),
            requests: Vec::new(),
        };

        let mut log_idx = 0usize;
        while log_idx < self.logs.len() {
            let key = self.logs[log_idx].0.clone();
            let local = local_heads.get(&key).copied().unwrap_or(0);

            let heads_snapshot = self.logs[log_idx].1.heads.clone();
            let mut kept_heads = Vec::with_capacity(heads_snapshot.len());
            for (source, head) in heads_snapshot {
                if !is_live(&source) {
                    continue;
                }
                if head > local && head - local > MAX_ANNOUNCED_HEAD_DISTANCE {
                    if self.first_report_of_out_of_range(&key, &source) {
                        plan.errors.push(format!(
                            "a peer announced head {head} for account ledger log {key}, which is out of range for a log this machine holds up to entry {local} of, and the announcement is ignored"
                        ));
                    }
                    continue;
                }
                let remembered_id = format!("{key}:{source}");
                self.remove_out_of_range_remembered(&remembered_id);
                kept_heads.push((source, head));
            }
            self.logs[log_idx].1.heads = kept_heads;

            let announced = self.logs[log_idx]
                .1
                .heads
                .iter()
                .map(|(_, h)| *h)
                .max()
                .unwrap_or(0);
            if announced <= local {
                self.logs.remove(log_idx);
                continue;
            }
            if offline {
                log_idx += 1;
                continue;
            }

            let state = &mut self.logs[log_idx].1;
            if state.last_local == Some(local) {
                state.rounds += 1;
            } else {
                state.rounds = 1;
                state.reported_gap = 0;
            }
            state.last_local = Some(local);
            if state.rounds < LEDGER_STALL_ROUNDS {
                log_idx += 1;
                continue;
            }

            let gap = announced - local;
            let due = state
                .reported_at_round
                .is_none_or(|at| self.round_number - at >= LEDGER_REPORT_REPEAT_ROUNDS);
            if gap > state.reported_gap && due {
                state.reported_gap = gap;
                state.reported_at_round = Some(self.round_number);
                plan.errors.push(format!(
                    "account ledger log {key} has stayed behind for {} rounds: this machine holds up to entry {local} and a peer announces {announced}; a grant or a revocation in the missing entries is not applied here, and the entries are being asked of every peer that announced them",
                    state.rounds
                ));
            }

            for (source, head) in &state.heads {
                if *head <= local {
                    continue;
                }
                plan.requests.push(LedgerGapRequest {
                    source: source.clone(),
                    peer: state.id.clone(),
                    from_seq: local,
                });
            }

            log_idx += 1;
        }

        plan
    }

    /// Logs that have stayed behind for at least [`LEDGER_STALL_ROUNDS`] rounds as of the last round.
    #[must_use]
    pub fn stalled(&self) -> Vec<StalledLedgerLog> {
        let mut out = Vec::new();
        for (key, state) in &self.logs {
            if state.rounds < LEDGER_STALL_ROUNDS {
                continue;
            }
            let announced = state.heads.iter().map(|(_, h)| *h).max().unwrap_or(0);
            out.push(StalledLedgerLog {
                log: key.clone(),
                local_head: state.last_local.unwrap_or(0),
                announced_head: announced,
                rounds: state.rounds,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_id(seed: u32) -> Vec<u8> {
        seed.to_be_bytes().to_vec()
    }

    #[test]
    fn reports_stall_on_third_round_asks_every_ahead_source_and_clears_on_catchup() {
        let mut tracker = LedgerGapTrackerState::new();
        let log = log_id(0x0102_0304);
        let log_hex = bytes_to_hex(&log);
        let empty = HashMap::new();

        tracker.note_have("relay", &log, 5);
        for _ in 0..(LEDGER_STALL_ROUNDS - 1) {
            let p = tracker.round(&empty, false, |_| true);
            assert!(p.errors.is_empty());
            assert!(p.requests.is_empty());
            assert!(tracker.stalled().is_empty());
        }

        tracker.note_have("direct", &log, 5);
        tracker.note_have("behind", &log, 1);
        let mut local = HashMap::new();
        local.insert(log_hex.clone(), 2);

        // Because local changed from 0 to 2, round count resets to 1; run until stall threshold.
        for r in 0..LEDGER_STALL_ROUNDS {
            let p = tracker.round(&local, false, |_| true);
            if r + 1 < LEDGER_STALL_ROUNDS {
                assert!(p.errors.is_empty());
            } else {
                assert_eq!(p.errors.len(), 1);
                assert!(p.errors[0].contains(&log_hex));
                assert!(p.errors[0].contains("revocation"));
                let mut sources: Vec<String> = p.requests.into_iter().map(|r| r.source).collect();
                sources.sort();
                assert_eq!(sources, vec!["direct", "relay"]);
            }
        }
        assert_eq!(tracker.stalled().len(), 1);

        let mut caught_up = HashMap::new();
        caught_up.insert(log_hex, 5);
        let _ = tracker.round(&caught_up, true, |_| true);
        assert!(tracker.stalled().is_empty());
    }

    #[test]
    fn enforces_max_tracked_logs_prefers_held_and_ignores_out_of_range() {
        let mut tracker = LedgerGapTrackerState::new();
        for i in 0..MAX_TRACKED_LEDGER_LOGS {
            tracker.note_have("relay", &log_id(i as u32), 5);
        }
        let extra = log_id(MAX_TRACKED_LEDGER_LOGS as u32 + 1);
        tracker.note_have("relay", &extra, 5);
        let errs = tracker.take_pending_errors();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("writer logs"));

        // Held log takes room from unheld log.
        let held = log_id(MAX_TRACKED_LEDGER_LOGS as u32 + 2);
        let mut local = HashMap::new();
        local.insert(bytes_to_hex(&held), 1);
        let _ = tracker.round(&local, false, |_| true);
        tracker.note_have("relay", &held, 5);
        for _ in 0..LEDGER_STALL_ROUNDS {
            let _ = tracker.round(&local, false, |_| true);
        }
        let stalled_hexes: Vec<String> = tracker.stalled().into_iter().map(|s| s.log).collect();
        assert!(stalled_hexes.contains(&bytes_to_hex(&held)));

        // Out-of-range head is reported once per (log, source) even if log is forgotten.
        let mut oor_tracker = LedgerGapTrackerState::new();
        let oor = log_id(0x0909_0909);
        let mut oor_errors = 0usize;
        for _ in 0..5 {
            oor_tracker.note_have("relay", &oor, MAX_ANNOUNCED_HEAD_DISTANCE + 1);
            let plan = oor_tracker.round(&HashMap::new(), false, |_| true);
            oor_errors += plan
                .errors
                .iter()
                .filter(|e| e.contains("out of range"))
                .count();
        }
        assert_eq!(oor_errors, 1);
    }

    #[test]
    fn offline_rounds_neither_increment_nor_reset_stall_count() {
        let mut tracker = LedgerGapTrackerState::new();
        let log = log_id(7);
        tracker.note_have("relay", &log, 5);
        let empty = HashMap::new();
        let _ = tracker.round(&empty, false, |_| true);
        let _ = tracker.round(&empty, false, |_| true);
        for _ in 0..5 {
            let p = tracker.round(&empty, true, |_| true);
            assert!(p.errors.is_empty());
        }
        let p = tracker.round(&empty, false, |_| true);
        assert_eq!(p.errors.len(), 1);
        assert_eq!(tracker.stalled().len(), 1);
    }
}
