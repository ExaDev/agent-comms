//! Sub-delegation of a received `dm:send` grant to one of the recipient principal's own devices.

use std::fmt;

use wire_mesh_kernel::domain::mint::{
    MintCapabilityToken, MintError, MintRefusal, mint_capability_token,
};
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::ports::{Clock, CoreError, Identity};
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb, CoseSign1};

use crate::dm_token_verification::{DM_SEND_CAPABILITY, DM_SEND_SCOPE_KIND};
use crate::grant_ledger::{GrantKind, GrantLedger, GrantLedgerError};
use crate::wire_mesh_bridge::{
    CaptureSigningIdentity, FixedClock, PreparedCoseSign1, block_on_ready,
};

const LEAF_NOT_DELEGABLE: u64 = 0;

/// Error raised by [`delegate_dm_send_to_device`].
#[derive(Debug)]
pub enum DelegateDmSendError {
    Port(CoreError),
    Ledger(GrantLedgerError),
}

impl fmt::Display for DelegateDmSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port(e) => write!(f, "identity port failed: {e}"),
            Self::Ledger(e) => write!(f, "ledger failed: {e}"),
        }
    }
}

impl std::error::Error for DelegateDmSendError {}

/// Outcome of [`delegate_dm_send_to_device`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateDmSendOutcome {
    Minted(CoseSign1),
    Refused(MintRefusal),
}

/// Synchronously validates and assembles a delegated `dm:send` COSE_Sign1 + `Sig_structure` bytes
/// for external signing.
///
/// # Errors
///
/// Returns [`MintError`] if narrowing/expiry validation refuses the delegation or internal sync
/// capture fails.
#[allow(clippy::too_many_arguments)]
pub fn prepare_dm_send_delegation_mint(
    user_id: DeviceId,
    user_key: IdentityKey,
    now_ms: u64,
    token_id: Vec<u8>,
    parent: &CoseSign1,
    device_id: DeviceId,
    remote_user_principal_device_id: DeviceId,
    expires: u64,
    delegations_remaining: Option<u64>,
) -> Result<PreparedCoseSign1, MintError> {
    let capture = CaptureSigningIdentity::new(user_id, user_key);
    let clock = FixedClock(now_ms);
    let unsigned_cose = block_on_ready(mint_capability_token(MintCapabilityToken {
        identity: &capture,
        clock: &clock,
        token_id,
        bearer: device_id,
        capability: CapabilityVerb(DM_SEND_CAPABILITY.to_owned()),
        scope: CapabilityScope {
            kind: DM_SEND_SCOPE_KIND.to_owned(),
            path: Some(device_id_to_hex(&remote_user_principal_device_id)),
        },
        expires,
        not_before: None,
        delegations_remaining: Some(delegations_remaining.unwrap_or(LEAF_NOT_DELEGABLE)),
        parent: Some(parent),
        conditions: None,
        authorised_by: None,
        grants_capability: None,
        requests_capability: None,
    }))
    .map_err(|msg| MintError::Port(CoreError::Crypto(msg.to_owned())))??;
    let signing_input = capture.take_signing_input().ok_or_else(|| {
        MintError::Port(CoreError::Crypto("missing captured signing input".into()))
    })?;
    Ok(PreparedCoseSign1 {
        unsigned_cose,
        signing_input,
    })
}

/// Mints a delegated `dm:send` token bearing `device_id` under `parent` and records the issued
/// `dm` grant in `ledger`. If minting refuses, nothing is recorded in `ledger`.
///
/// # Errors
///
/// Returns [`DelegateDmSendError`] if signing or ledger persistence fails.
#[allow(clippy::too_many_arguments)]
pub async fn delegate_dm_send_to_device(
    user_identity: &dyn Identity,
    ledger: &dyn GrantLedger,
    clock: &dyn Clock,
    token_id: Vec<u8>,
    parent: &CoseSign1,
    device_id: DeviceId,
    remote_user_principal_device_id: DeviceId,
    expires: u64,
    delegations_remaining: Option<u64>,
) -> Result<DelegateDmSendOutcome, DelegateDmSendError> {
    let outcome = mint_capability_token(MintCapabilityToken {
        identity: user_identity,
        clock,
        token_id: token_id.clone(),
        bearer: device_id,
        capability: CapabilityVerb(DM_SEND_CAPABILITY.to_owned()),
        scope: CapabilityScope {
            kind: DM_SEND_SCOPE_KIND.to_owned(),
            path: Some(device_id_to_hex(&remote_user_principal_device_id)),
        },
        expires,
        not_before: None,
        delegations_remaining: Some(delegations_remaining.unwrap_or(LEAF_NOT_DELEGABLE)),
        parent: Some(parent),
        conditions: None,
        authorised_by: None,
        grants_capability: None,
        requests_capability: None,
    })
    .await;

    match outcome {
        Ok(token) => {
            ledger
                .record_grant(GrantKind::Dm, &device_id_to_hex(&device_id), &token_id)
                .await
                .map_err(DelegateDmSendError::Ledger)?;
            Ok(DelegateDmSendOutcome::Minted(token))
        }
        Err(MintError::Refused(reason)) => Ok(DelegateDmSendOutcome::Refused(reason)),
        Err(MintError::Port(err)) => Err(DelegateDmSendError::Port(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dm_token_verification::{DmSendTokenVerdict, verify_dm_send_token};
    use crate::grant_ledger::MemoryGrantLedger;
    use wire_mesh_kernel::adapters::NodeIdentity;
    use wire_mesh_kernel::domain::revocation::RevocationView;

    const NOW_MS: u64 = 1_893_456_000_000;
    const TTL_MS: u64 = 60_000;

    #[test]
    fn delegates_and_checks_narrowing_rules() {
        let alice = NodeIdentity::generate_es256();
        let bob_principal = NodeIdentity::generate_es256();
        let bob_device = NodeIdentity::generate_es256();
        let someone_else = NodeIdentity::generate_es256();
        let clock = FixedClock(NOW_MS);
        let expires = NOW_MS + TTL_MS;

        let mint_grant = |delegations: u64| {
            block_on_ready(mint_capability_token(MintCapabilityToken {
                identity: &alice,
                clock: &clock,
                token_id: vec![1; 16],
                bearer: *bob_principal.device_id(),
                capability: CapabilityVerb(DM_SEND_CAPABILITY.to_owned()),
                scope: CapabilityScope {
                    kind: DM_SEND_SCOPE_KIND.to_owned(),
                    path: Some(device_id_to_hex(alice.device_id())),
                },
                expires,
                not_before: None,
                delegations_remaining: Some(delegations),
                parent: None,
                conditions: None,
                authorised_by: None,
                grants_capability: None,
                requests_capability: None,
            }))
            .unwrap()
            .unwrap()
        };

        let ledger = MemoryGrantLedger::new();
        let grant_1 = mint_grant(1);
        let delegated = match block_on_ready(delegate_dm_send_to_device(
            &bob_principal,
            &ledger,
            &clock,
            vec![2; 16],
            &grant_1,
            *bob_device.device_id(),
            *alice.device_id(),
            expires,
            None,
        ))
        .unwrap()
        .unwrap()
        {
            DelegateDmSendOutcome::Minted(t) => t,
            DelegateDmSendOutcome::Refused(r) => panic!("unexpected refusal: {r}"),
        };

        let checked = block_on_ready(verify_dm_send_token(
            &alice,
            &clock,
            &RevocationView::new(),
            &delegated,
            *bob_device.device_id(),
            *alice.device_id(),
        ))
        .unwrap();
        assert!(matches!(checked, DmSendTokenVerdict::Valid { .. }));

        // Non-delegable grant refuses without recording
        let grant_0 = mint_grant(0);
        let refused = block_on_ready(delegate_dm_send_to_device(
            &bob_principal,
            &ledger,
            &clock,
            vec![3; 16],
            &grant_0,
            *bob_device.device_id(),
            *alice.device_id(),
            expires,
            None,
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            refused,
            DelegateDmSendOutcome::Refused(MintRefusal::DelegationExceedsParent)
        );

        // Wrong caller refuses
        let wrong_caller = block_on_ready(delegate_dm_send_to_device(
            &someone_else,
            &ledger,
            &clock,
            vec![4; 16],
            &grant_1,
            *bob_device.device_id(),
            *alice.device_id(),
            expires,
            None,
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            wrong_caller,
            DelegateDmSendOutcome::Refused(MintRefusal::ParentBearerMismatch)
        );
    }
}
