//! Device-to-user group membership minting, ledger admission, and revocation removal.

use std::fmt;

use wire_mesh_kernel::domain::mint::{
    MintCapabilityToken, MintError, MintRefusal, mint_capability_token, mint_revocation_entry,
};
use wire_mesh_kernel::domain::revocation::{RevocationError, RevocationView};
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::ports::{Clock, CoreError, Identity};
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::management::RevocationEntry;
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb, CoseSign1};

use crate::device_membership_verification::{DEVICE_MEMBER_CAPABILITY, group_path};
use crate::grant_ledger::{GrantKind, GrantLedger, GrantLedgerError};
use crate::wire_mesh_bridge::{
    CaptureSigningIdentity, FixedClock, PreparedCoseSign1, block_on_ready,
};

const NOT_DELEGABLE: u64 = 0;

/// Mints a non-delegable root `group:member` token scoped to `issuer`'s own group.
///
/// # Errors
///
/// Returns [`MintError`] if candidate validation fails (`MintError::Refused`) or signing fails.
pub async fn mint_group_membership(
    issuer: &dyn Identity,
    clock: &dyn Clock,
    token_id: Vec<u8>,
    device_id: DeviceId,
    expires: u64,
) -> Result<CoseSign1, MintError> {
    mint_capability_token(MintCapabilityToken {
        identity: issuer,
        clock,
        token_id,
        bearer: device_id,
        capability: CapabilityVerb(DEVICE_MEMBER_CAPABILITY.to_owned()),
        scope: CapabilityScope {
            kind: "group".to_owned(),
            path: Some(group_path(issuer.device_id())),
        },
        expires,
        not_before: None,
        delegations_remaining: Some(NOT_DELEGABLE),
        parent: None,
        conditions: None,
        authorised_by: None,
        grants_capability: None,
        requests_capability: None,
    })
    .await
}

/// Synchronously runs `mint_group_membership`'s validation and CBOR encoding, returning the
/// assembled unsigned COSE_Sign1 together with RFC 9052 `Sig_structure` bytes for external signing.
///
/// # Errors
///
/// Returns [`MintError`] if validation refuses the token or internal sync capture fails.
pub fn prepare_group_membership_mint(
    issuer_id: DeviceId,
    issuer_key: IdentityKey,
    now_ms: u64,
    token_id: Vec<u8>,
    device_id: DeviceId,
    expires: u64,
) -> Result<PreparedCoseSign1, MintError> {
    let capture = CaptureSigningIdentity::new(issuer_id, issuer_key);
    let clock = FixedClock(now_ms);
    let unsigned_cose = block_on_ready(mint_group_membership(
        &capture, &clock, token_id, device_id, expires,
    ))
    .map_err(|msg| MintError::Port(CoreError::Crypto(msg.to_owned())))??;
    let signing_input = capture.take_signing_input().ok_or_else(|| {
        MintError::Port(CoreError::Crypto("missing captured signing input".into()))
    })?;
    Ok(PreparedCoseSign1 {
        unsigned_cose,
        signing_input,
    })
}

/// Synchronously prepares a signed `revocation-entry` COSE_Sign1 and returns its RFC 9052
/// `Sig_structure` bytes for external signing.
///
/// # Errors
///
/// Returns [`CoreError`] if internal sync capture fails.
pub fn prepare_revocation_entry_mint(
    issuer_id: DeviceId,
    issuer_key: IdentityKey,
    token_id: Vec<u8>,
    revoked_at: u64,
) -> Result<PreparedCoseSign1, CoreError> {
    let capture = CaptureSigningIdentity::new(issuer_id, issuer_key);
    let entry = block_on_ready(mint_revocation_entry(&capture, token_id, revoked_at))
        .map_err(|msg| CoreError::Crypto(msg.to_owned()))??;
    let signing_input = capture
        .take_signing_input()
        .ok_or_else(|| CoreError::Crypto("missing captured signing input".into()))?;
    Ok(PreparedCoseSign1 {
        unsigned_cose: entry.0,
        signing_input,
    })
}

/// Error raised by [`admit_device`].
#[derive(Debug)]
pub enum AdmitDeviceError {
    Port(CoreError),
    Ledger(GrantLedgerError),
}

impl fmt::Display for AdmitDeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port(e) => write!(f, "identity port failed: {e}"),
            Self::Ledger(e) => write!(f, "ledger failed: {e}"),
        }
    }
}

impl std::error::Error for AdmitDeviceError {}

/// Outcome of [`admit_device`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitDeviceOutcome {
    Minted(CoseSign1),
    Refused(MintRefusal),
}

/// Mints a device's `group:member` token from `user_identity` and records the grant in `ledger`.
/// If minting refuses, nothing is recorded in `ledger`.
///
/// # Errors
///
/// Returns [`AdmitDeviceError`] if signing or ledger persistence fails.
pub async fn admit_device(
    user_identity: &dyn Identity,
    ledger: &dyn GrantLedger,
    clock: &dyn Clock,
    token_id: Vec<u8>,
    device_id: DeviceId,
    expires: u64,
) -> Result<AdmitDeviceOutcome, AdmitDeviceError> {
    match mint_group_membership(user_identity, clock, token_id.clone(), device_id, expires).await {
        Ok(token) => {
            ledger
                .record_grant(GrantKind::Device, &device_id_to_hex(&device_id), &token_id)
                .await
                .map_err(AdmitDeviceError::Ledger)?;
            Ok(AdmitDeviceOutcome::Minted(token))
        }
        Err(MintError::Refused(reason)) => Ok(AdmitDeviceOutcome::Refused(reason)),
        Err(MintError::Port(err)) => Err(AdmitDeviceError::Port(err)),
    }
}

/// Outcome of [`remove_device`]: minted revocation entries plus the count of unreadable ledger entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoveDeviceResult {
    pub entries: Vec<RevocationEntry>,
    pub unreadable: usize,
}

/// Error raised by [`remove_device`].
#[derive(Debug)]
pub enum RemoveDeviceError {
    Port(CoreError),
    Revocation(RevocationError),
    Ledger(GrantLedgerError),
}

impl fmt::Display for RemoveDeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port(e) => write!(f, "identity port failed: {e}"),
            Self::Revocation(e) => write!(f, "revocation view failed: {e}"),
            Self::Ledger(e) => write!(f, "ledger failed: {e}"),
        }
    }
}

impl std::error::Error for RemoveDeviceError {}

/// Revokes every outstanding `group:member` grant for `device_id`, recording each entry in both
/// `revocation` and `ledger`.
///
/// # Errors
///
/// Returns [`RemoveDeviceError`] if ledger I/O, signing, or revocation recording fails.
pub async fn remove_device(
    user_identity: &dyn Identity,
    ledger: &dyn GrantLedger,
    clock: &dyn Clock,
    revocation: &mut RevocationView,
    device_id: DeviceId,
) -> Result<RemoveDeviceResult, RemoveDeviceError> {
    let device_hex = device_id_to_hex(&device_id);
    let checked = ledger
        .outstanding_grants_checked(GrantKind::Device, &device_hex)
        .await
        .map_err(RemoveDeviceError::Ledger)?;
    let mut entries = Vec::with_capacity(checked.grants.len());
    for grant in checked.grants {
        let entry =
            mint_revocation_entry(user_identity, grant.token_id.clone(), clock.now_unix_ms())
                .await
                .map_err(RemoveDeviceError::Port)?;
        revocation
            .verify_and_insert(&entry, user_identity)
            .await
            .map_err(RemoveDeviceError::Revocation)?;
        ledger
            .record_revocation(GrantKind::Device, &device_hex, &grant.token_id, &entry)
            .await
            .map_err(RemoveDeviceError::Ledger)?;
        entries.push(entry);
    }
    Ok(RemoveDeviceResult {
        entries,
        unreadable: checked.unreadable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_membership_verification::{
        DeviceMembershipVerdict, verify_device_membership,
    };
    use crate::grant_ledger::MemoryGrantLedger;
    use wire_mesh_kernel::adapters::NodeIdentity;

    const NOW_MS: u64 = 1_893_456_000_000;
    const TTL_MS: u64 = 60_000;

    #[test]
    fn admit_and_remove_device_round_trip() {
        let user = NodeIdentity::generate_es256();
        let device = NodeIdentity::generate_es256();
        let ledger = MemoryGrantLedger::new();
        let clock = FixedClock(NOW_MS);

        let token = match block_on_ready(admit_device(
            &user,
            &ledger,
            &clock,
            vec![1; 16],
            *device.device_id(),
            NOW_MS + TTL_MS,
        ))
        .unwrap()
        .unwrap()
        {
            AdmitDeviceOutcome::Minted(t) => t,
            AdmitDeviceOutcome::Refused(r) => panic!("unexpected refusal: {r}"),
        };

        let refused = block_on_ready(admit_device(
            &user,
            &ledger,
            &clock,
            vec![2; 16],
            *device.device_id(),
            NOW_MS - 1,
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            refused,
            AdmitDeviceOutcome::Refused(MintRefusal::AlreadyExpired)
        );

        let outstanding =
            block_on_ready(ledger.outstanding_grants_checked(
                GrantKind::Device,
                &device_id_to_hex(device.device_id()),
            ))
            .unwrap()
            .unwrap();
        assert_eq!(outstanding.grants.len(), 1);

        ledger.set_unreadable(2);
        let mut rev = RevocationView::new();
        let removed = block_on_ready(remove_device(
            &user,
            &ledger,
            &clock,
            &mut rev,
            *device.device_id(),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(removed.entries.len(), 1);
        assert_eq!(removed.unreadable, 2);

        let verdict = block_on_ready(verify_device_membership(
            &user,
            &clock,
            &rev,
            &token,
            *device.device_id(),
            *user.device_id(),
        ))
        .unwrap();
        assert!(matches!(verdict, DeviceMembershipVerdict::Invalid(_)));
    }
}
