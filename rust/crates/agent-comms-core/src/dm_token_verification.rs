//! Receiver-side verification of a `dm:send` capability token rooted at the receiving user principal.

use wire_mesh_kernel::domain::revocation::RevocationCheck;
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::domain::tokens::{TokenRejection, TokenVerdict, verify_capability_token};
use wire_mesh_kernel::ports::{Clock, Identity};
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::tokens::{CoseSign1, TokenClaims};

/// The capability a user principal issues to admit a device into its DM-communication scope.
pub const DM_SEND_CAPABILITY: &str = "dm:send";

/// The scope kind every `dm:send` grant carries.
pub const DM_SEND_SCOPE_KIND: &str = "user";

/// Rejection reasons returned by [`verify_dm_send_token`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DmSendTokenVerdictReason {
    Token(TokenRejection),
    WrongCapability,
    WrongScopeKind,
    WrongScopePath,
    WrongChainRoot,
}

impl DmSendTokenVerdictReason {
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

/// Verdict returned by [`verify_dm_send_token`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DmSendTokenVerdict {
    Valid { claims: Box<TokenClaims> },
    Invalid(DmSendTokenVerdictReason),
}

/// Verifies a `dm:send` token against the receiver's own user-principal identity and the
/// authenticated sender's device-id.
pub async fn verify_dm_send_token(
    identity: &dyn Identity,
    clock: &dyn Clock,
    revocation: &dyn RevocationCheck,
    token: &CoseSign1,
    expected_bearer: DeviceId,
    user_principal_device_id: DeviceId,
) -> DmSendTokenVerdict {
    let verdict =
        verify_capability_token(identity, clock, revocation, token, Some(expected_bearer)).await;
    let (claims, root_issuer) = match verdict {
        TokenVerdict::Valid {
            claims,
            root_issuer,
            ..
        } => (claims, root_issuer),
        TokenVerdict::Invalid(rejection) => {
            return DmSendTokenVerdict::Invalid(DmSendTokenVerdictReason::Token(rejection));
        }
    };

    if claims.capability.0 != DM_SEND_CAPABILITY {
        return DmSendTokenVerdict::Invalid(DmSendTokenVerdictReason::WrongCapability);
    }
    if claims.scope.kind != DM_SEND_SCOPE_KIND {
        return DmSendTokenVerdict::Invalid(DmSendTokenVerdictReason::WrongScopeKind);
    }
    let expected_path = device_id_to_hex(&user_principal_device_id);
    if claims.scope.path.as_deref() != Some(expected_path.as_str()) {
        return DmSendTokenVerdict::Invalid(DmSendTokenVerdictReason::WrongScopePath);
    }
    if device_id_to_hex(&root_issuer) != expected_path {
        return DmSendTokenVerdict::Invalid(DmSendTokenVerdictReason::WrongChainRoot);
    }

    DmSendTokenVerdict::Valid { claims }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire_mesh_bridge::{FixedClock, block_on_ready};
    use wire_mesh_kernel::adapters::NodeIdentity;
    use wire_mesh_kernel::domain::mint::{MintCapabilityToken, mint_capability_token};
    use wire_mesh_kernel::domain::revocation::RevocationView;
    use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb};

    const NOW_MS: u64 = 1_893_456_000_000;
    const TTL_MS: u64 = 60_000;

    fn mint_dm(
        issuer: &NodeIdentity,
        bearer: DeviceId,
        capability: &str,
        scope_kind: &str,
        scope_path: &str,
    ) -> CoseSign1 {
        block_on_ready(mint_capability_token(MintCapabilityToken {
            identity: issuer,
            clock: &FixedClock(NOW_MS),
            token_id: vec![7; 16],
            bearer,
            capability: CapabilityVerb(capability.to_owned()),
            scope: CapabilityScope {
                kind: scope_kind.to_owned(),
                path: Some(scope_path.to_owned()),
            },
            expires: NOW_MS + TTL_MS,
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
    fn verifies_valid_and_rejects_invalid_dm_send_tokens() {
        let user = NodeIdentity::generate_es256();
        let bearer = NodeIdentity::generate_es256();
        let stranger = NodeIdentity::generate_es256();
        let revocations = RevocationView::new();
        let user_hex = device_id_to_hex(user.device_id());

        let valid = mint_dm(
            &user,
            *bearer.device_id(),
            DM_SEND_CAPABILITY,
            DM_SEND_SCOPE_KIND,
            &user_hex,
        );
        let verdict = block_on_ready(verify_dm_send_token(
            &bearer,
            &FixedClock(NOW_MS),
            &revocations,
            &valid,
            *bearer.device_id(),
            *user.device_id(),
        ))
        .unwrap();
        assert!(matches!(verdict, DmSendTokenVerdict::Valid { .. }));

        for (tok, expected_bearer, expected_reason) in [
            (
                mint_dm(
                    &user,
                    *bearer.device_id(),
                    "room:member",
                    DM_SEND_SCOPE_KIND,
                    &user_hex,
                ),
                *bearer.device_id(),
                "wrong_capability",
            ),
            (
                mint_dm(
                    &user,
                    *bearer.device_id(),
                    DM_SEND_CAPABILITY,
                    "room",
                    &user_hex,
                ),
                *bearer.device_id(),
                "wrong_scope_kind",
            ),
            (
                mint_dm(
                    &user,
                    *bearer.device_id(),
                    DM_SEND_CAPABILITY,
                    DM_SEND_SCOPE_KIND,
                    &device_id_to_hex(stranger.device_id()),
                ),
                *bearer.device_id(),
                "wrong_scope_path",
            ),
            (
                mint_dm(
                    &bearer,
                    *bearer.device_id(),
                    DM_SEND_CAPABILITY,
                    DM_SEND_SCOPE_KIND,
                    &user_hex,
                ),
                *bearer.device_id(),
                "wrong_chain_root",
            ),
            (valid, *stranger.device_id(), "bearer_mismatch"),
        ] {
            let v = block_on_ready(verify_dm_send_token(
                &bearer,
                &FixedClock(NOW_MS),
                &revocations,
                &tok,
                expected_bearer,
                *user.device_id(),
            ))
            .unwrap();
            assert!(
                matches!(v, DmSendTokenVerdict::Invalid(ref r) if r.reason_code() == expected_reason),
                "expected {expected_reason}, got {v:?}"
            );
        }
    }
}
