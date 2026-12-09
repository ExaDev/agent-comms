//! Hub directory admission: proof budget (8 per batch), 60 s negative cache,
//! 1024-entry FIFO verdict cache, and issuer-trust read checks (`#156`, `#187`, `#266`, `#343`, `#508`).

use std::collections::{HashMap, VecDeque};

use serde::Serialize;

use crate::gateway_trust::GroupKind;
use crate::gossip_directory::MembershipProofField;

/// Maximum new proofs verified per directory batch.
pub const MAX_VERIFICATIONS_PER_BATCH: usize = 8;

/// TTL in milliseconds before a refused proof is re-verified (60 seconds).
pub const NEGATIVE_VERDICT_TTL_MS: f64 = 60_000.0;

/// Maximum proof verdicts retained in the FIFO admission cache.
pub const VERDICT_CACHE_LIMIT: usize = 1024;

/// Advertised proof source pairs checked per directory entry: `(field, issuer kind)`.
pub const PROOF_SOURCES: [(MembershipProofField, GroupKind); 2] = [
    (MembershipProofField::Membership, GroupKind::Principal),
    (MembershipProofField::Machine, GroupKind::Machine),
];

#[derive(Clone, Copy, Debug)]
struct CachedVerdict {
    ok: bool,
    until_ms: f64,
}

/// Action returned for one `(kind, device_hex, proof)` candidate in a batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProofCheckDecision {
    CachedAdmitted,
    CachedRefused,
    BudgetExhausted,
    Verify { key: String },
}

/// Whether a hub-learned device remains admitted on read.
#[must_use]
pub const fn stays_admitted(is_reachable: bool, is_trusted_principal: bool) -> bool {
    is_reachable || is_trusted_principal
}

/// Stateful FIFO verdict cache + per-batch verification budget tracker.
#[derive(Debug, Default)]
pub struct DirectoryAdmissionState {
    verdicts: HashMap<String, CachedVerdict>,
    order: VecDeque<String>,
}

impl DirectoryAdmissionState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn cache_key(kind: GroupKind, device_hex: &str, proof: &str) -> String {
        format!("{}:{}:{}", kind.as_str(), device_hex, proof)
    }

    /// Evaluates cached verdict and remaining batch budget for one proof source of an entry.
    pub fn check_proof(
        &self,
        kind: GroupKind,
        device_hex: &str,
        proof: &str,
        is_vouched_by: bool,
        now_ms: f64,
        budget: &mut usize,
    ) -> ProofCheckDecision {
        let key = Self::cache_key(kind, device_hex, proof);
        if let Some(known) = self.verdicts.get(&key) {
            if known.ok && is_vouched_by {
                return ProofCheckDecision::CachedAdmitted;
            }
            if !known.ok && known.until_ms > now_ms {
                return ProofCheckDecision::CachedRefused;
            }
        }
        if *budget == 0 {
            return ProofCheckDecision::BudgetExhausted;
        }
        *budget -= 1;
        ProofCheckDecision::Verify { key }
    }

    /// Records the verdict of verifying `key` at `now_ms`, maintaining the 1,024-entry FIFO bound.
    pub fn record_verdict(&mut self, key: String, ok: bool, now_ms: f64) {
        if self.verdicts.contains_key(&key) {
            self.order.retain(|existing| existing != &key);
        }
        self.verdicts.insert(
            key.clone(),
            CachedVerdict {
                ok,
                until_ms: now_ms + NEGATIVE_VERDICT_TTL_MS,
            },
        );
        self.order.push_back(key);
        while self.verdicts.len() > VERDICT_CACHE_LIMIT {
            if let Some(oldest) = self.order.pop_front() {
                self.verdicts.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_batch_budget_negative_ttl_fifo_eviction_and_untrust_invalidation() {
        let mut state = DirectoryAdmissionState::new();
        let mut budget = MAX_VERIFICATIONS_PER_BATCH;

        // First 8 consume budget.
        for i in 0..MAX_VERIFICATIONS_PER_BATCH {
            let decision = state.check_proof(
                GroupKind::Principal,
                "dev",
                &format!("p-{i}"),
                false,
                1_000.0,
                &mut budget,
            );
            assert!(matches!(decision, ProofCheckDecision::Verify { .. }));
        }
        assert_eq!(
            state.check_proof(
                GroupKind::Principal,
                "dev",
                "p-over",
                false,
                1_000.0,
                &mut budget
            ),
            ProofCheckDecision::BudgetExhausted
        );

        // Record negative verdict and verify TTL expiry at 60s.
        let mut b2 = MAX_VERIFICATIONS_PER_BATCH;
        let dec = state.check_proof(GroupKind::Principal, "dev", "bad", false, 1_000.0, &mut b2);
        let ProofCheckDecision::Verify { key } = dec else {
            panic!("expected Verify");
        };
        state.record_verdict(key, false, 1_000.0);
        assert_eq!(
            state.check_proof(GroupKind::Principal, "dev", "bad", false, 60_999.0, &mut b2),
            ProofCheckDecision::CachedRefused
        );
        assert!(matches!(
            state.check_proof(GroupKind::Principal, "dev", "bad", false, 61_001.0, &mut b2),
            ProofCheckDecision::Verify { .. }
        ));

        // Positive verdict is reused ONLY while issuer still vouches (is_vouched_by = true).
        let pos = state.check_proof(GroupKind::Principal, "dev", "good", false, 1_000.0, &mut b2);
        let ProofCheckDecision::Verify { key: pos_key } = pos else {
            panic!("expected Verify");
        };
        state.record_verdict(pos_key, true, 1_000.0);
        assert_eq!(
            state.check_proof(GroupKind::Principal, "dev", "good", true, 2_000.0, &mut b2),
            ProofCheckDecision::CachedAdmitted
        );
        // Untrusted issuer => re-verifies.
        assert!(matches!(
            state.check_proof(GroupKind::Principal, "dev", "good", false, 2_000.0, &mut b2),
            ProofCheckDecision::Verify { .. }
        ));
    }

    #[test]
    fn fifo_cache_never_exceeds_limit() {
        let mut state = DirectoryAdmissionState::new();
        for i in 0..=VERDICT_CACHE_LIMIT {
            state.record_verdict(format!("k-{i}"), false, 1_000.0);
        }
        assert_eq!(state.verdicts.len(), VERDICT_CACHE_LIMIT);
        assert!(!state.verdicts.contains_key("k-0"));
        assert!(state.verdicts.contains_key("k-1024"));
    }
}
