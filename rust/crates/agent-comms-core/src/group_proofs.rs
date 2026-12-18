//! Aggregated group membership proofs and self-name claims for a node's `agent/self` advert.

use serde::Serialize;

use crate::issuer_grouping::{IssuerGroupingCore, MembershipProofField};
use crate::membership_proofs::MembershipProofsCore;
use crate::self_name_claim::SelfNameClaimCore;

/// Optional `agent/self` proof/claim fields carried on gossiped adverts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupAdvertFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub membership: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal_name: Option<String>,
}

/// Sans-IO composition of user-principal and machine proofs, name claims, and grouping caches.
#[derive(Clone, Debug)]
pub struct GroupProofsCore {
    pub principal: MembershipProofsCore,
    pub machine: MembershipProofsCore,
    pub machine_grouping: IssuerGroupingCore,
    pub principal_grouping: IssuerGroupingCore,
    pub machine_name: SelfNameClaimCore,
    pub principal_name: SelfNameClaimCore,
}

impl Default for GroupProofsCore {
    fn default() -> Self {
        Self::new()
    }
}

impl GroupProofsCore {
    #[must_use]
    pub fn new() -> Self {
        Self {
            principal: MembershipProofsCore::new(),
            machine: MembershipProofsCore::new(),
            machine_grouping: IssuerGroupingCore::new(MembershipProofField::Machine),
            principal_grouping: IssuerGroupingCore::new(MembershipProofField::Membership),
            machine_name: SelfNameClaimCore::new(),
            principal_name: SelfNameClaimCore::new(),
        }
    }

    /// Returns the currently minted proofs/claims present on this device's `agent/self` advert.
    #[must_use]
    pub fn advert_fields(&self) -> GroupAdvertFields {
        GroupAdvertFields {
            membership: self.principal.current().map(str::to_owned),
            machine: self.machine.current().map(str::to_owned),
            machine_name: self.machine_name.current().map(str::to_owned),
            principal_name: self.principal_name.current().map(str::to_owned),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advert_fields_omits_unminted_entries() {
        let mut gp = GroupProofsCore::new();
        assert_eq!(
            serde_json::to_value(gp.advert_fields()).unwrap(),
            serde_json::json!({})
        );
        gp.principal.finish_refresh_ok("u-proof".to_owned());
        gp.machine_name.set_claim(Some("m-claim".to_owned()));
        assert_eq!(
            serde_json::to_value(gp.advert_fields()).unwrap(),
            serde_json::json!({
                "membership": "u-proof",
                "machineName": "m-claim",
            })
        );
    }
}
