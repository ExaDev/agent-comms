//! Membership proof minting, decoding, verification, and issuer identification.
//!
//! A membership proof is a short-lived (15 min) root-level `group:member` token encoded as one
//! line of text (`<= 4096` UTF-16 code units).

use agent_comms_types::{CODE_MINT_FAILED, CommsError};
use wire_mesh_kernel::domain::mint::MintError;
use wire_mesh_kernel::domain::revocation::RevocationCheck;
use wire_mesh_kernel::ports::{Clock, Identity};
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::tokens::CoseSign1;

use crate::device_membership::mint_group_membership;
use crate::device_membership_verification::{
    DeviceMembershipVerdict, GroupIssuerVerdict, identify_group_issuer, verify_device_membership,
};
use crate::host::Host;
use crate::token_text::{decode_cose_token_text, encode_cose_token_text};

const MS_PER_MINUTE: u64 = 60_000;
const MEMBERSHIP_PROOF_LIFETIME_MINUTES: u64 = 15;

/// Maximum UTF-16 length of an accepted membership proof text.
pub const MAX_MEMBERSHIP_PROOF_LENGTH: usize = 4096;

/// Lifetime of a minted membership proof (15 minutes in milliseconds).
pub const MEMBERSHIP_PROOF_LIFETIME_MS: u64 = MEMBERSHIP_PROOF_LIFETIME_MINUTES * MS_PER_MINUTE;

/// Verdict returned by [`verify_membership_proof`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembershipProofVerdict {
    Valid { expires: u64 },
    Invalid(String),
}

/// Verdict returned by [`identify_membership_proof_issuer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentifiedMembershipProof {
    Valid { issuer_hex: String, expires: u64 },
    Invalid(String),
}

/// Decodes membership proof text after enforcing [`MAX_MEMBERSHIP_PROOF_LENGTH`] in UTF-16 code units.
///
/// # Errors
///
/// Returns `"too_long"` if over 4096 UTF-16 code units, or `"not_a_token"` if decoding fails.
pub fn decode_membership_proof(proof: &str) -> Result<CoseSign1, &'static str> {
    if proof.encode_utf16().count() > MAX_MEMBERSHIP_PROOF_LENGTH {
        return Err("too_long");
    }
    decode_cose_token_text(proof).map_err(|_| "not_a_token")
}

/// Mints a fresh membership proof that `issuer` vouches for `device_id`.
///
/// # Errors
///
/// Returns `CommsError` (`MINT_FAILED`) if random bytes cannot be read or token minting refuses/fails.
pub fn mint_membership_proof<'a>(
    issuer: &'a dyn Identity,
    clock: &'a dyn Clock,
    host: &dyn Host,
    device_id: DeviceId,
) -> impl Future<Output = Result<String, CommsError>> + use<'a> {
    // Drawn before the future starts: `Host` is not `Sync`, and a held one would keep it off `tokio::spawn`.
    let mut token_id = vec![0u8; 16];
    let filled = host.fill_random(&mut token_id);
    async move {
        filled.map_err(|e| {
            CommsError::new(
                format!("Failed to mint a membership proof: {e}"),
                CODE_MINT_FAILED,
            )
        })?;
        let expires = clock.now_unix_ms() + MEMBERSHIP_PROOF_LIFETIME_MS;
        match mint_group_membership(issuer, clock, token_id, device_id, expires).await {
            Ok(token) => Ok(encode_cose_token_text(&token)),
            Err(MintError::Refused(reason)) => Err(CommsError::new(
                format!("Failed to mint a membership proof: {}", reason.as_str()),
                CODE_MINT_FAILED,
            )),
            Err(MintError::Port(err)) => Err(CommsError::new(
                format!("Failed to mint a membership proof: {err}"),
                CODE_MINT_FAILED,
            )),
        }
    }
}

/// Verifies whether `proof` proves `issuer_id` vouches for `device_id` right now at depth 0.
pub async fn verify_membership_proof(
    proof: &str,
    device_id: DeviceId,
    issuer_id: DeviceId,
    identity: &dyn Identity,
    clock: &dyn Clock,
    revocation: &dyn RevocationCheck,
) -> MembershipProofVerdict {
    let token = match decode_membership_proof(proof) {
        Ok(tok) => tok,
        Err(reason) => return MembershipProofVerdict::Invalid(reason.to_owned()),
    };
    match verify_device_membership(identity, clock, revocation, &token, device_id, issuer_id).await
    {
        DeviceMembershipVerdict::Valid { claims, depth } => {
            if depth != 0 {
                return MembershipProofVerdict::Invalid("not_root_level".to_owned());
            }
            MembershipProofVerdict::Valid {
                expires: claims.expires,
            }
        }
        DeviceMembershipVerdict::Invalid(reason) => {
            MembershipProofVerdict::Invalid(reason.reason_code().to_owned())
        }
    }
}

/// Identifies which grouping issuer signed `proof` for `device_id` right now at depth 0.
pub async fn identify_membership_proof_issuer(
    proof: &str,
    device_id: DeviceId,
    identity: &dyn Identity,
    clock: &dyn Clock,
    revocation: &dyn RevocationCheck,
) -> IdentifiedMembershipProof {
    let token = match decode_membership_proof(proof) {
        Ok(tok) => tok,
        Err(reason) => return IdentifiedMembershipProof::Invalid(reason.to_owned()),
    };
    match identify_group_issuer(identity, clock, revocation, &token, device_id).await {
        GroupIssuerVerdict::Valid {
            issuer_hex,
            claims,
            depth,
        } => {
            if depth != 0 {
                return IdentifiedMembershipProof::Invalid("not_root_level".to_owned());
            }
            IdentifiedMembershipProof::Valid {
                issuer_hex,
                expires: claims.expires,
            }
        }
        GroupIssuerVerdict::Invalid(reason) => {
            IdentifiedMembershipProof::Invalid(reason.reason_code().to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_membership_verification::DEVICE_MEMBER_CAPABILITY;
    use crate::host::MemoryHost;
    use crate::ordered_json::base64_encode;
    use crate::wire_mesh_bridge::{FixedClock, block_on_ready};
    use wire_mesh_kernel::adapters::NodeIdentity;
    use wire_mesh_kernel::domain::mint::{MintCapabilityToken, mint_capability_token};
    use wire_mesh_kernel::domain::revocation::RevocationView;
    use wire_mesh_kernel::domain::room_path::device_id_to_hex;
    use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb};

    const NOW_MS: u64 = 1_893_456_000_000;

    #[test]
    fn mint_verify_identify_and_lenient_base64_and_depth_checks() {
        let user = NodeIdentity::generate_es256();
        let machine = NodeIdentity::generate_es256();
        let device = NodeIdentity::generate_es256();
        let other = NodeIdentity::generate_es256();
        let host = MemoryHost::new("/home/test", "host-1", 1001);
        let clock = FixedClock(NOW_MS);
        let rev = RevocationView::new();

        let proof = block_on_ready(mint_membership_proof(
            &user,
            &clock,
            &host,
            *device.device_id(),
        ))
        .unwrap()
        .unwrap();
        assert!(!proof.contains(char::is_whitespace));
        assert!(proof.len() < MAX_MEMBERSHIP_PROOF_LENGTH / 2);

        // Standard base64url + padded base64 form both accepted (lenient Node decoder parity)
        let json_bytes = crate::ordered_json::base64_decode_lenient(&proof);
        let padded_std = base64_encode(&json_bytes);
        assert!(matches!(
            block_on_ready(verify_membership_proof(
                &padded_std,
                *device.device_id(),
                *user.device_id(),
                &other,
                &clock,
                &rev,
            ))
            .unwrap(),
            MembershipProofVerdict::Valid { .. }
        ));

        // Too long
        let too_long = "a".repeat(MAX_MEMBERSHIP_PROOF_LENGTH + 1);
        assert_eq!(
            block_on_ready(verify_membership_proof(
                &too_long,
                *device.device_id(),
                *user.device_id(),
                &other,
                &clock,
                &rev,
            ))
            .unwrap(),
            MembershipProofVerdict::Invalid("too_long".to_owned())
        );

        // Wrong issuer / expired / not a proof
        assert_eq!(
            block_on_ready(verify_membership_proof(
                &proof,
                *device.device_id(),
                *machine.device_id(),
                &other,
                &clock,
                &rev,
            ))
            .unwrap(),
            MembershipProofVerdict::Invalid("wrong_scope_path".to_owned())
        );
        assert_eq!(
            block_on_ready(verify_membership_proof(
                "not a proof",
                *device.device_id(),
                *user.device_id(),
                &other,
                &clock,
                &rev,
            ))
            .unwrap(),
            MembershipProofVerdict::Invalid("not_a_token".to_owned())
        );
        assert_eq!(
            block_on_ready(verify_membership_proof(
                &proof,
                *device.device_id(),
                *user.device_id(),
                &other,
                &FixedClock(NOW_MS + MEMBERSHIP_PROOF_LIFETIME_MS + 1),
                &rev,
            ))
            .unwrap(),
            MembershipProofVerdict::Invalid("expired".to_owned())
        );

        // Identify machine proof
        let m_proof = block_on_ready(mint_membership_proof(
            &machine,
            &clock,
            &host,
            *device.device_id(),
        ))
        .unwrap()
        .unwrap();
        let identified = block_on_ready(identify_membership_proof_issuer(
            &m_proof,
            *device.device_id(),
            &other,
            &clock,
            &rev,
        ))
        .unwrap();
        assert!(matches!(
            identified,
            IdentifiedMembershipProof::Valid { ref issuer_hex, .. } if issuer_hex == &device_id_to_hex(machine.device_id())
        ));

        // Delegated (depth != 0) rejected as not_root_level
        let parent = block_on_ready(mint_capability_token(MintCapabilityToken {
            identity: &user,
            clock: &clock,
            token_id: vec![1; 16],
            bearer: *other.device_id(),
            capability: CapabilityVerb(DEVICE_MEMBER_CAPABILITY.to_owned()),
            scope: CapabilityScope {
                kind: "group".to_owned(),
                path: Some(device_id_to_hex(user.device_id())),
            },
            expires: NOW_MS + MEMBERSHIP_PROOF_LIFETIME_MS,
            not_before: None,
            delegations_remaining: Some(1),
            parent: None,
            conditions: None,
            authorised_by: None,
            grants_capability: None,
            requests_capability: None,
        }))
        .unwrap()
        .unwrap();
        let child = block_on_ready(mint_capability_token(MintCapabilityToken {
            identity: &other,
            clock: &clock,
            token_id: vec![2; 16],
            bearer: *device.device_id(),
            capability: CapabilityVerb(DEVICE_MEMBER_CAPABILITY.to_owned()),
            scope: CapabilityScope {
                kind: "group".to_owned(),
                path: Some(device_id_to_hex(user.device_id())),
            },
            expires: NOW_MS + MEMBERSHIP_PROOF_LIFETIME_MS,
            not_before: None,
            delegations_remaining: Some(0),
            parent: Some(&parent),
            conditions: None,
            authorised_by: None,
            grants_capability: None,
            requests_capability: None,
        }))
        .unwrap()
        .unwrap();
        let child_text = encode_cose_token_text(&child);
        assert_eq!(
            block_on_ready(verify_membership_proof(
                &child_text,
                *device.device_id(),
                *user.device_id(),
                &other,
                &clock,
                &rev,
            ))
            .unwrap(),
            MembershipProofVerdict::Invalid("not_root_level".to_owned())
        );
        assert_eq!(
            block_on_ready(identify_membership_proof_issuer(
                &child_text,
                *device.device_id(),
                &other,
                &clock,
                &rev,
            ))
            .unwrap(),
            IdentifiedMembershipProof::Invalid("not_root_level".to_owned())
        );
    }
}
