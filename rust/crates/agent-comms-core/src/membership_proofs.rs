//! State machine for a single grouping issuer's rolling membership proof and
//! per-device account-membership verdict caching.

use std::collections::HashMap;

use wire_mesh_kernel::domain::revocation::RevocationCheck;
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::ports::{Clock, Identity};
use wire_mesh_kernel::wire::identity::DeviceId;

use crate::membership_proof::{
    MEMBERSHIP_PROOF_LIFETIME_MS, MembershipProofVerdict, verify_membership_proof,
};

const REFRESHES_PER_LIFETIME: u64 = 3;

/// Cadence at which advertised membership proofs and self name claims are refreshed (5 minutes).
pub const PROOF_REFRESH_INTERVAL_MS: u64 = MEMBERSHIP_PROOF_LIFETIME_MS / REFRESHES_PER_LIFETIME;

#[derive(Clone, Debug)]
struct AccountMemberVerdict {
    proof: String,
    principal: String,
    until_ms: Option<u64>,
}

/// Sans-IO state for one [`crate::membership_proof`] issuer's proof refresh and account cache.
#[derive(Clone, Debug, Default)]
pub struct MembershipProofsCore {
    proof: Option<String>,
    minting: bool,
    account_verdicts: HashMap<String, AccountMemberVerdict>,
}

impl MembershipProofsCore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn current(&self) -> Option<&str> {
        self.proof.as_deref()
    }

    /// Marks a refresh cycle as starting if not already in flight.
    /// Returns `true` when the caller should proceed to mint a fresh proof.
    pub fn begin_refresh(&mut self) -> bool {
        if self.minting {
            return false;
        }
        self.minting = true;
        true
    }

    pub fn finish_refresh_ok(&mut self, proof: String) {
        self.proof = Some(proof);
        self.minting = false;
    }

    pub fn finish_refresh_err(&mut self) {
        self.minting = false;
    }

    /// Checks whether a cached account-membership verdict exists and still applies for
    /// `(device_hex, proof, principal)` at `now_ms`.
    #[must_use]
    pub fn check_account_member_cache(
        &self,
        device_hex: &str,
        proof: &str,
        principal: &str,
        now_ms: u64,
    ) -> Option<bool> {
        let known = self.account_verdicts.get(device_hex)?;
        if known.proof == proof && known.principal == principal {
            match known.until_ms {
                None => Some(false),
                Some(until) if until > now_ms => Some(true),
                Some(_) => None,
            }
        } else {
            None
        }
    }

    /// Records the latest account-membership verdict (`expires = None` for refusal).
    pub fn record_account_member_verdict(
        &mut self,
        device_hex: &str,
        proof: String,
        principal: String,
        expires: Option<u64>,
    ) {
        self.account_verdicts.insert(
            device_hex.to_owned(),
            AccountMemberVerdict {
                proof,
                principal,
                until_ms: expires,
            },
        );
    }

    /// Pure-Rust check whether `proof` proves `device_id` belongs to `user_principal_id`.
    pub async fn is_account_member(
        &mut self,
        proof: &str,
        device_id: DeviceId,
        user_principal_id: DeviceId,
        verifier: &dyn Identity,
        clock: &dyn Clock,
        revocation: &dyn RevocationCheck,
    ) -> bool {
        let device_hex = device_id_to_hex(&device_id);
        let principal = device_id_to_hex(&user_principal_id);
        let now_ms = clock.now_unix_ms();
        if let Some(cached) =
            self.check_account_member_cache(&device_hex, proof, &principal, now_ms)
        {
            return cached;
        }
        let verdict = verify_membership_proof(
            proof,
            device_id,
            user_principal_id,
            verifier,
            clock,
            revocation,
        )
        .await;
        let expires = match &verdict {
            MembershipProofVerdict::Valid { expires } => Some(*expires),
            MembershipProofVerdict::Invalid(_) => None,
        };
        let ok = expires.is_some();
        self.record_account_member_verdict(&device_hex, proof.to_owned(), principal, expires);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;
    use crate::membership_proof::mint_membership_proof;
    use crate::wire_mesh_bridge::{FixedClock, block_on_ready};
    use wire_mesh_kernel::adapters::NodeIdentity;
    use wire_mesh_kernel::domain::revocation::RevocationView;

    #[test]
    fn refresh_guard_and_account_verdict_cache_work() {
        let mut core = MembershipProofsCore::new();
        assert_eq!(core.current(), None);
        assert!(core.begin_refresh());
        assert!(!core.begin_refresh());
        core.finish_refresh_err();
        assert!(core.begin_refresh());
        core.finish_refresh_ok("proof-1".to_owned());
        assert_eq!(core.current(), Some("proof-1"));

        let user = NodeIdentity::generate_es256();
        let device = NodeIdentity::generate_es256();
        let other = NodeIdentity::generate_es256();
        let host = MemoryHost::new("/tmp", "host-1", 1001);
        let now = 1_893_456_000_000;
        let proof = block_on_ready(mint_membership_proof(
            &user,
            &FixedClock(now),
            &host,
            *device.device_id(),
        ))
        .unwrap()
        .unwrap();

        let rev = RevocationView::new();
        assert!(
            block_on_ready(core.is_account_member(
                &proof,
                *device.device_id(),
                *user.device_id(),
                &other,
                &FixedClock(now),
                &rev,
            ))
            .unwrap()
        );
        // Cached hit
        let p_hex = device_id_to_hex(user.device_id());
        let d_hex = device_id_to_hex(device.device_id());
        assert_eq!(
            core.check_account_member_cache(&d_hex, &proof, &p_hex, now),
            Some(true)
        );
        assert_eq!(
            core.check_account_member_cache(
                &d_hex,
                &proof,
                &p_hex,
                now + MEMBERSHIP_PROOF_LIFETIME_MS + 1
            ),
            None
        );

        // Negative cached
        assert!(
            !block_on_ready(core.is_account_member(
                "bad-proof",
                *device.device_id(),
                *user.device_id(),
                &other,
                &FixedClock(now),
                &rev,
            ))
            .unwrap()
        );
        assert_eq!(
            core.check_account_member_cache(&d_hex, "bad-proof", &p_hex, now + 999_999_999),
            Some(false)
        );
    }
}
