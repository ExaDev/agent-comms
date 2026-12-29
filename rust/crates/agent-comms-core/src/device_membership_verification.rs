//! Verification of `group:member` capability tokens proving a grouping issuer
//! (user principal or machine) admitted a device.

use wire_mesh_kernel::domain::revocation::RevocationCheck;
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::domain::tokens::{TokenRejection, TokenVerdict, verify_capability_token};
use wire_mesh_kernel::ports::{Clock, Identity};
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::tokens::{CoseSign1, TokenClaims};

use crate::wire_mesh_bridge::chain_depth;

/// Capability proving a grouping issuer (user principal or machine) admitted a device.
pub const DEVICE_MEMBER_CAPABILITY: &str = "group:member";

/// Returns a grouping issuer's group scope path (lowercase hex device-id).
#[must_use]
pub fn group_path(issuer_device_id: &DeviceId) -> String {
    device_id_to_hex(issuer_device_id)
}

/// Rejection reasons returned by [`verify_device_membership`] and [`identify_group_issuer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceMembershipVerdictReason {
    Token(TokenRejection),
    WrongCapability,
    WrongScopeKind,
    WrongScopePath,
    WrongChainRoot,
}

impl DeviceMembershipVerdictReason {
    /// Returns the wire/TS snake-case refusal code.
    #[must_use]
    pub fn reason_code(&self) -> &'static str {
        match self {
            Self::Token(rejection) => rejection.reason_code(),
            Self::WrongCapability => "wrong_capability",
            Self::WrongScopeKind => "wrong_scope_kind",
            Self::WrongScopePath => "wrong_scope_path",
            Self::WrongChainRoot => "wrong_chain_root",
        }
    }
}

/// Verdict returned by [`verify_device_membership`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceMembershipVerdict {
    Valid {
        claims: Box<TokenClaims>,
        depth: usize,
    },
    Invalid(DeviceMembershipVerdictReason),
}

/// Verdict returned by [`identify_group_issuer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupIssuerVerdict {
    Valid {
        issuer_hex: String,
        claims: Box<TokenClaims>,
        depth: usize,
    },
    Invalid(DeviceMembershipVerdictReason),
}

struct VerifiedGroupToken {
    claims: Box<TokenClaims>,
    depth: usize,
    root_hex: String,
}

async fn verify_group_token(
    identity: &dyn Identity,
    clock: &dyn Clock,
    revocation: &dyn RevocationCheck,
    token: &CoseSign1,
    expected_bearer: DeviceId,
) -> Result<VerifiedGroupToken, DeviceMembershipVerdictReason> {
    let verdict =
        verify_capability_token(identity, clock, revocation, token, Some(expected_bearer)).await;
    let (claims, root_issuer) = match verdict {
        TokenVerdict::Valid {
            claims,
            root_issuer,
            ..
        } => (claims, root_issuer),
        TokenVerdict::Invalid(rejection) => {
            return Err(DeviceMembershipVerdictReason::Token(rejection));
        }
    };

    if claims.capability.0 != DEVICE_MEMBER_CAPABILITY {
        return Err(DeviceMembershipVerdictReason::WrongCapability);
    }
    if claims.scope.kind != "group" {
        return Err(DeviceMembershipVerdictReason::WrongScopeKind);
    }

    Ok(VerifiedGroupToken {
        claims,
        depth: chain_depth(token),
        root_hex: device_id_to_hex(&root_issuer),
    })
}

/// Verifies a `group:member` token against a known `group_issuer_id`.
pub async fn verify_device_membership(
    identity: &dyn Identity,
    clock: &dyn Clock,
    revocation: &dyn RevocationCheck,
    token: &CoseSign1,
    expected_bearer: DeviceId,
    group_issuer_id: DeviceId,
) -> DeviceMembershipVerdict {
    let group = match verify_group_token(identity, clock, revocation, token, expected_bearer).await
    {
        Ok(g) => g,
        Err(reason) => return DeviceMembershipVerdict::Invalid(reason),
    };
    let expected_group_path = group_path(&group_issuer_id);
    if group.claims.scope.path.as_deref() != Some(expected_group_path.as_str()) {
        return DeviceMembershipVerdict::Invalid(DeviceMembershipVerdictReason::WrongScopePath);
    }
    if group.root_hex != expected_group_path {
        return DeviceMembershipVerdict::Invalid(DeviceMembershipVerdictReason::WrongChainRoot);
    }
    DeviceMembershipVerdict::Valid {
        claims: group.claims,
        depth: group.depth,
    }
}

/// Verifies a `group:member` token without knowing its issuer beforehand and reports the
/// chain's root issuer hex when the token's scope path matches that root.
pub async fn identify_group_issuer(
    identity: &dyn Identity,
    clock: &dyn Clock,
    revocation: &dyn RevocationCheck,
    token: &CoseSign1,
    expected_bearer: DeviceId,
) -> GroupIssuerVerdict {
    let group = match verify_group_token(identity, clock, revocation, token, expected_bearer).await
    {
        Ok(g) => g,
        Err(reason) => return GroupIssuerVerdict::Invalid(reason),
    };
    if group.claims.scope.path.as_deref() != Some(group.root_hex.as_str()) {
        return GroupIssuerVerdict::Invalid(DeviceMembershipVerdictReason::WrongChainRoot);
    }
    GroupIssuerVerdict::Valid {
        issuer_hex: group.root_hex,
        claims: group.claims,
        depth: group.depth,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire_mesh_bridge::{FixedClock, block_on_ready};
    use wire_mesh_kernel::adapters::NodeIdentity;
    use wire_mesh_kernel::domain::mint::{
        MintCapabilityToken, mint_capability_token, mint_revocation_entry,
    };
    use wire_mesh_kernel::domain::revocation::RevocationView;
    use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb};

    const NOW_MS: u64 = 1_893_456_000_000;
    const HOUR_MS: u64 = 3_600_000;

    fn mint_group(
        issuer: &NodeIdentity,
        bearer: DeviceId,
        cap: &str,
        kind: &str,
        path: &str,
        id: u8,
    ) -> CoseSign1 {
        block_on_ready(mint_capability_token(MintCapabilityToken {
            identity: issuer,
            clock: &FixedClock(NOW_MS),
            token_id: vec![id],
            bearer,
            capability: CapabilityVerb(cap.to_owned()),
            scope: CapabilityScope {
                kind: kind.to_owned(),
                path: Some(path.to_owned()),
            },
            expires: NOW_MS + HOUR_MS,
            not_before: None,
            delegations_remaining: Some(0),
            parent: None,
            conditions: None,
            authorised_by: None,
            grants_capability: None,
            requests_capability: None,
        }))
        .unwrap()
        .unwrap()
    }

    #[test]
    fn verifies_membership_and_identifies_issuer() {
        let user = NodeIdentity::generate_es256();
        let impostor = NodeIdentity::generate_es256();
        let device = NodeIdentity::generate_es256();
        let user_path = group_path(user.device_id());
        let revocations = RevocationView::new();

        let tok = mint_group(
            &user,
            *device.device_id(),
            DEVICE_MEMBER_CAPABILITY,
            "group",
            &user_path,
            1,
        );
        let ok = block_on_ready(verify_device_membership(
            &user,
            &FixedClock(NOW_MS),
            &revocations,
            &tok,
            *device.device_id(),
            *user.device_id(),
        ))
        .unwrap();
        assert!(matches!(
            ok,
            DeviceMembershipVerdict::Valid { depth: 0, .. }
        ));

        let id_ok = block_on_ready(identify_group_issuer(
            &user,
            &FixedClock(NOW_MS),
            &revocations,
            &tok,
            *device.device_id(),
        ))
        .unwrap();
        assert!(matches!(
            id_ok,
            GroupIssuerVerdict::Valid { ref issuer_hex, depth: 0, .. } if issuer_hex == &user_path
        ));

        let spoofed = mint_group(
            &impostor,
            *device.device_id(),
            DEVICE_MEMBER_CAPABILITY,
            "group",
            &user_path,
            2,
        );
        let bad_id = block_on_ready(identify_group_issuer(
            &user,
            &FixedClock(NOW_MS),
            &revocations,
            &spoofed,
            *device.device_id(),
        ))
        .unwrap();
        assert!(matches!(
            bad_id,
            GroupIssuerVerdict::Invalid(DeviceMembershipVerdictReason::WrongChainRoot)
        ));

        // Revocation rejects
        let mut rev = RevocationView::new();
        let entry = block_on_ready(mint_revocation_entry(&user, vec![1], NOW_MS))
            .unwrap()
            .unwrap();
        block_on_ready(rev.verify_and_insert(&entry, &user))
            .unwrap()
            .unwrap();
        let rev_v = block_on_ready(verify_device_membership(
            &user,
            &FixedClock(NOW_MS),
            &rev,
            &tok,
            *device.device_id(),
            *user.device_id(),
        ))
        .unwrap();
        assert!(matches!(
            rev_v,
            DeviceMembershipVerdict::Invalid(ref r) if r.reason_code() == "revoked"
        ));
    }
}
