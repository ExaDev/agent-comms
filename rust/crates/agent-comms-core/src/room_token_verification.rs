//! `core/room`'s verifier obligations layered over `wire_mesh_kernel::domain::tokens::verify_capability_token`.
//!
//! Specifically enforces `capability == "room:member"` (`wrong_capability`), `scope.kind == "room"`
//! (`wrong_scope_kind`), `scope.path == room_path` (`wrong_scope_path`), and root issuer equality
//! (`wrong_chain_root`: room owner for an owner-named room, or verifier itself for a DM).

use std::collections::HashMap;

use agent_comms_types::CommsError;
use wire_mesh_kernel::domain::revocation::RevocationCheck;
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::domain::tokens::{TokenRejection, TokenVerdict, verify_capability_token};
use wire_mesh_kernel::ports::{Clock, Identity};
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::tokens::{CoseSign1, TokenClaims};

use crate::delegation_policy::DelegationPolicy;
use crate::room_path::{ParsedRoomPath, parse_room_path};

/// The capability that authorises every ordinary room-membership verb (`room.send`, `room.read`,
/// `room.leave`, `room.members`).
pub const ROOM_MEMBER_CAPABILITY: &str = "room:member";

/// Issuer-side delegation policy for `room:member`: unconditionally non-delegable.
#[must_use]
pub fn room_member_delegation_policy() -> DelegationPolicy {
    DelegationPolicy {
        non_delegable: vec![ROOM_MEMBER_CAPABILITY.to_owned()],
        per_agent_overrides: HashMap::new(),
    }
}

/// Rejection reasons returned by [`verify_room_token`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomTokenVerdictReason {
    Token(TokenRejection),
    WrongCapability,
    WrongScopeKind,
    WrongScopePath,
    WrongChainRoot,
}

impl RoomTokenVerdictReason {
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

/// Verdict returned by [`verify_room_token`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomTokenVerdict {
    Valid { claims: Box<TokenClaims> },
    Invalid(RoomTokenVerdictReason),
}

/// Verifies a `room:member` capability token against a room path and authenticated peer bearer.
///
/// # Errors
///
/// Returns [`CommsError`] (`INVALID_NAME`) if `room_path` passes token-scope equality but is not
/// a valid owner-named or DM room path (matching TypeScript `parseRoomPath`).
pub async fn verify_room_token(
    identity: &dyn Identity,
    clock: &dyn Clock,
    revocation: &dyn RevocationCheck,
    token: &CoseSign1,
    expected_bearer: DeviceId,
    room_path: &str,
) -> Result<RoomTokenVerdict, CommsError> {
    let verdict =
        verify_capability_token(identity, clock, revocation, token, Some(expected_bearer)).await;
    let (claims, root_issuer) = match verdict {
        TokenVerdict::Valid {
            claims,
            root_issuer,
            ..
        } => (claims, root_issuer),
        TokenVerdict::Invalid(rejection) => {
            return Ok(RoomTokenVerdict::Invalid(RoomTokenVerdictReason::Token(
                rejection,
            )));
        }
    };

    if claims.capability.0 != ROOM_MEMBER_CAPABILITY {
        return Ok(RoomTokenVerdict::Invalid(
            RoomTokenVerdictReason::WrongCapability,
        ));
    }
    if claims.scope.kind != "room" {
        return Ok(RoomTokenVerdict::Invalid(
            RoomTokenVerdictReason::WrongScopeKind,
        ));
    }
    if claims.scope.path.as_deref() != Some(room_path) {
        return Ok(RoomTokenVerdict::Invalid(
            RoomTokenVerdictReason::WrongScopePath,
        ));
    }

    let parsed = parse_room_path(room_path)?;
    let expected_root_hex = match parsed {
        ParsedRoomPath::OwnerNamed { owner, .. } => owner,
        ParsedRoomPath::Dm { .. } => device_id_to_hex(identity.device_id()),
    };
    if device_id_to_hex(&root_issuer) != expected_root_hex {
        return Ok(RoomTokenVerdict::Invalid(
            RoomTokenVerdictReason::WrongChainRoot,
        ));
    }

    Ok(RoomTokenVerdict::Valid { claims })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room_path::{dm_room_path, owner_named_room_path};
    use crate::wire_mesh_bridge::{FixedClock, block_on_ready};
    use wire_mesh_kernel::adapters::NodeIdentity;
    use wire_mesh_kernel::domain::mint::{
        MintCapabilityToken, mint_capability_token, mint_revocation_entry,
    };
    use wire_mesh_kernel::domain::revocation::RevocationView;
    use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb};

    const NOW_MS: u64 = 1_893_456_000_000;
    const HOUR_MS: u64 = 3_600_000;

    fn mint_room(
        issuer: &NodeIdentity,
        bearer: DeviceId,
        capability: &str,
        scope_kind: &str,
        scope_path: Option<&str>,
        token_id: u8,
    ) -> CoseSign1 {
        block_on_ready(mint_capability_token(MintCapabilityToken {
            identity: issuer,
            clock: &FixedClock(NOW_MS),
            token_id: vec![token_id],
            bearer,
            capability: CapabilityVerb(capability.to_owned()),
            scope: CapabilityScope {
                kind: scope_kind.to_owned(),
                path: scope_path.map(str::to_owned),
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
        .expect("ready")
        .expect("mint")
    }

    #[test]
    fn room_token_verification_covers_owner_named_dm_and_failures() {
        let owner = NodeIdentity::generate_es256();
        let member = NodeIdentity::generate_es256();
        let impostor = NodeIdentity::generate_es256();
        let room_path =
            owner_named_room_path(&device_id_to_hex(owner.device_id()), "general").unwrap();
        let other_path =
            owner_named_room_path(&device_id_to_hex(owner.device_id()), "other-room").unwrap();
        let revocations = RevocationView::new();

        // Owner-named valid
        let tok = mint_room(
            &owner,
            *member.device_id(),
            ROOM_MEMBER_CAPABILITY,
            "room",
            Some(&room_path),
            1,
        );
        let verdict = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &tok,
            *member.device_id(),
            &room_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(verdict, RoomTokenVerdict::Valid { .. }));

        // Wrong chain root
        let bad_root = mint_room(
            &impostor,
            *member.device_id(),
            ROOM_MEMBER_CAPABILITY,
            "room",
            Some(&room_path),
            2,
        );
        let verdict = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &bad_root,
            *member.device_id(),
            &room_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            verdict,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "wrong_chain_root"
        ));

        // DM valid (self-rooted) vs stranger-rooted
        let dm_path = dm_room_path(
            &device_id_to_hex(owner.device_id()),
            &device_id_to_hex(member.device_id()),
        )
        .unwrap();
        let dm_tok = mint_room(
            &owner,
            *member.device_id(),
            ROOM_MEMBER_CAPABILITY,
            "room",
            Some(&dm_path),
            3,
        );
        let dm_ok = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &dm_tok,
            *member.device_id(),
            &dm_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(dm_ok, RoomTokenVerdict::Valid { .. }));

        let dm_stranger = mint_room(
            &impostor,
            *member.device_id(),
            ROOM_MEMBER_CAPABILITY,
            "room",
            Some(&dm_path),
            4,
        );
        let dm_bad = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &dm_stranger,
            *member.device_id(),
            &dm_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            dm_bad,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "wrong_chain_root"
        ));

        // Wrong scope path
        let wrong_path = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &tok,
            *member.device_id(),
            &other_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            wrong_path,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "wrong_scope_path"
        ));

        // Wrong capability even with matching room scope
        let wrong_cap_tok = mint_room(
            &owner,
            *member.device_id(),
            "exec:pty",
            "room",
            Some(&room_path),
            5,
        );
        let wrong_cap = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &wrong_cap_tok,
            *member.device_id(),
            &room_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            wrong_cap,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "wrong_capability"
        ));

        // Wrong scope kind
        let wrong_kind_tok = mint_room(
            &owner,
            *member.device_id(),
            ROOM_MEMBER_CAPABILITY,
            "group",
            Some(&room_path),
            6,
        );
        let wrong_kind = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &wrong_kind_tok,
            *member.device_id(),
            &room_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            wrong_kind,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "wrong_scope_kind"
        ));

        // Bearer mismatch
        let wrong_bearer = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &revocations,
            &tok,
            *impostor.device_id(),
            &room_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            wrong_bearer,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "bearer_mismatch"
        ));

        // Expired
        let expired = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS + HOUR_MS + HOUR_MS),
            &revocations,
            &tok,
            *member.device_id(),
            &room_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            expired,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "expired"
        ));

        // Revoked
        let mut rev_view = RevocationView::new();
        let entry = block_on_ready(mint_revocation_entry(&owner, vec![1], NOW_MS))
            .unwrap()
            .unwrap();
        block_on_ready(rev_view.verify_and_insert(&entry, &owner))
            .unwrap()
            .unwrap();
        let revoked = block_on_ready(verify_room_token(
            &owner,
            &FixedClock(NOW_MS),
            &rev_view,
            &tok,
            *member.device_id(),
            &room_path,
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(
            revoked,
            RoomTokenVerdict::Invalid(ref r) if r.reason_code() == "revoked"
        ));
    }
}
