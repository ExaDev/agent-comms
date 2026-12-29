//! State holder for one grouping issuer's rolling self display name claim.

use wire_mesh_kernel::ports::{Clock, CoreError, Identity};

use crate::membership_proof::MEMBERSHIP_PROOF_LIFETIME_MS;
use crate::name_claim::mint_name_claim;

/// Sans-IO state for one [`crate::name_claim`] broadcaster (`SelfNameClaim`).
#[derive(Clone, Debug, Default)]
pub struct SelfNameClaimCore {
    claim: Option<String>,
}

impl SelfNameClaimCore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn current(&self) -> Option<&str> {
        self.claim.as_deref()
    }

    pub fn set_claim(&mut self, claim: Option<String>) {
        self.claim = claim;
    }

    /// Re-mints the claim when `name` is `Some`, or clears `claim` when `None`. Keeps any prior
    /// claim intact if minting returns an error (matching TS `SelfNameClaim.refresh`).
    ///
    /// # Errors
    ///
    /// Returns [`CoreError`] when signing fails; caller reports it and keeps prior claim.
    pub async fn refresh(
        &mut self,
        issuer: &dyn Identity,
        clock: &dyn Clock,
        name: Option<&str>,
    ) -> Result<(), CoreError> {
        let Some(display_name) = name else {
            self.claim = None;
            return Ok(());
        };
        let next =
            mint_name_claim(issuer, clock, display_name, MEMBERSHIP_PROOF_LIFETIME_MS).await?;
        self.claim = Some(next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire_mesh_bridge::{FixedClock, VerifierIdentity, block_on_ready};
    use wire_mesh_kernel::adapters::NodeIdentity;

    #[test]
    fn refresh_sets_and_clears_and_preserves_on_error() {
        let machine = NodeIdentity::generate_es256();
        let fail_id = VerifierIdentity::new(*machine.device_id(), machine.identity_key().clone());
        let clock = FixedClock(1_893_456_000_000);
        let mut core = SelfNameClaimCore::new();

        assert_eq!(core.current(), None);
        block_on_ready(core.refresh(&machine, &clock, Some("box-1")))
            .unwrap()
            .unwrap();
        let first = core.current().expect("minted").to_owned();

        // Failing mint keeps previous claim intact
        assert!(
            block_on_ready(core.refresh(&fail_id, &clock, Some("box-2")))
                .unwrap()
                .is_err()
        );
        assert_eq!(core.current(), Some(first.as_str()));

        // Clearing name clears claim
        block_on_ready(core.refresh(&machine, &clock, None))
            .unwrap()
            .unwrap();
        assert_eq!(core.current(), None);
    }
}
