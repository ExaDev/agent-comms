//! Bridge utilities adapting `agent-comms` types to `wire-mesh-core` ports and domain helpers.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use wire_mesh_kernel::adapters::node_identity::{
    derive_device_id_from_public_key, verify_with_identity_key,
};
use wire_mesh_kernel::domain::revocation::{RevocationCheck, RevocationUnavailable};
use wire_mesh_kernel::domain::tokens::MAX_CHAIN_DEPTH;
use wire_mesh_kernel::ports::{Clock, CoreError, Identity};
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::management::RevocationClaims;
use wire_mesh_kernel::wire::tokens::{CoseSign1, CoseTokenHeaders};
use wire_mesh_kernel::wire::value::CanonicalMap;

use crate::identity_store::CapabilityTokenData;

/// Converts [`CapabilityTokenData`] into a `wire_mesh_wire` [`CoseSign1`].
#[must_use]
pub fn cose_sign1_from_token_data(token: &CapabilityTokenData) -> CoseSign1 {
    CoseSign1 {
        protected: token.protected_header.clone(),
        unprotected: CoseTokenHeaders {
            alg: token.alg,
            kid: token.kid.clone(),
            extra: CanonicalMap::new(),
        },
        payload: token.payload.clone(),
        signature: token.signature.clone(),
    }
}

/// Converts a `wire_mesh_wire` [`CoseSign1`] into [`CapabilityTokenData`].
#[must_use]
pub fn token_data_from_cose_sign1(cose: &CoseSign1) -> CapabilityTokenData {
    CapabilityTokenData {
        protected_header: cose.protected.clone(),
        alg: cose.unprotected.alg(),
        kid: cose.unprotected.kid().map(<[u8]>::to_vec),
        payload: cose.payload.clone(),
        signature: cose.signature.clone(),
    }
}

/// Returns the delegation hop depth of `token` (0 for a root token, +1 per `parent` or
/// `authorised-by` link). Stops cleanly on malformed or cyclic chains.
#[must_use]
pub fn chain_depth(token: &CoseSign1) -> usize {
    let mut current = token.clone();
    let mut depth = 0usize;
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for _ in 0..MAX_CHAIN_DEPTH {
        let Ok(claims) = current.decode_claims() else {
            break;
        };
        if seen.contains(&claims.token_id) {
            break;
        }
        seen.push(claims.token_id);
        let next_bytes = claims.parent.as_deref().or(claims.authorised_by.as_deref());
        let Some(bytes) = next_bytes else {
            break;
        };
        let Ok(next) = CoseSign1::decode_bytes(bytes) else {
            break;
        };
        current = next;
        depth += 1;
    }
    depth
}

/// Collects every `token-id` reachable along `token`'s `parent` and `authorised-by` links.
#[must_use]
pub fn collect_token_chain_ids(token: &CoseSign1) -> Vec<Vec<u8>> {
    let mut ids = Vec::new();
    let mut seen_payloads: HashSet<Vec<u8>> = HashSet::new();
    let mut current = token.clone();
    for _ in 0..MAX_CHAIN_DEPTH {
        let Some(ref payload) = current.payload else {
            break;
        };
        if !seen_payloads.insert(payload.clone()) {
            break;
        }
        let Ok(claims) = current.decode_claims() else {
            break;
        };
        if !ids.contains(&claims.token_id) {
            ids.push(claims.token_id.clone());
        }
        let next_bytes = claims.parent.as_deref().or(claims.authorised_by.as_deref());
        let Some(bytes) = next_bytes else {
            break;
        };
        let Ok(next) = CoseSign1::decode_bytes(bytes) else {
            break;
        };
        current = next;
    }
    ids
}

/// Decodes a canonical CBOR `COSE_Sign1` byte slice and collects its chain `token-id`s.
#[must_use]
pub fn collect_token_chain_ids_from_bytes(bytes: &[u8]) -> Vec<Vec<u8>> {
    match CoseSign1::decode_bytes(bytes) {
        Ok(token) => collect_token_chain_ids(&token),
        Err(_) => Vec::new(),
    }
}

/// Fixed wall-clock implementation of `wire_mesh_kernel::ports::Clock`.
#[derive(Clone, Copy, Debug)]
pub struct FixedClock(pub u64);

impl Clock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        self.0
    }
}

/// Read-only `wire_mesh_kernel::ports::Identity` verifier using `wire-mesh-core`'s pure
/// ES256/Ed25519 signature checks and matching TS `verifiesOrRefuses` (crypto parse/import
/// errors return `Ok(false)` rather than failing with `Malformed`).
#[derive(Clone, Debug)]
pub struct VerifierIdentity {
    pub device_id: DeviceId,
    pub identity_key: IdentityKey,
}

impl VerifierIdentity {
    #[must_use]
    pub fn new(device_id: DeviceId, identity_key: IdentityKey) -> Self {
        Self {
            device_id,
            identity_key,
        }
    }
}

#[async_trait]
impl Identity for VerifierIdentity {
    fn device_id(&self) -> &DeviceId {
        &self.device_id
    }

    fn identity_key(&self) -> &IdentityKey {
        &self.identity_key
    }

    async fn sign(&self, _message: &[u8]) -> Result<Vec<u8>, CoreError> {
        Err(CoreError::Crypto(
            "VerifierIdentity cannot sign payloads".to_owned(),
        ))
    }

    async fn verify(
        &self,
        key: &IdentityKey,
        message: &[u8],
        signature: &[u8],
    ) -> Result<bool, CoreError> {
        Ok(verify_with_identity_key(key, message, signature).unwrap_or(false))
    }

    fn derive_device_id(&self, public_key: &[u8]) -> DeviceId {
        derive_device_id_from_public_key(public_key)
    }
}

/// Synchronous `Identity` adapter that drives `wire-mesh-core`'s async minting builders and
/// captures the assembled RFC 9052 `Sig_structure` bytes for external signing (e.g. via TS
/// `IdentityPort.sign` across the Wasm boundary).
pub struct CaptureSigningIdentity {
    device_id: DeviceId,
    identity_key: IdentityKey,
    captured: Mutex<Option<Vec<u8>>>,
}

impl CaptureSigningIdentity {
    #[must_use]
    pub fn new(device_id: DeviceId, identity_key: IdentityKey) -> Self {
        Self {
            device_id,
            identity_key,
            captured: Mutex::new(None),
        }
    }

    /// Returns the captured `Sig_structure` bytes written during the mint step.
    pub fn take_signing_input(&self) -> Option<Vec<u8>> {
        self.captured.lock().ok().and_then(|mut guard| guard.take())
    }
}

#[async_trait]
impl Identity for CaptureSigningIdentity {
    fn device_id(&self) -> &DeviceId {
        &self.device_id
    }

    fn identity_key(&self) -> &IdentityKey {
        &self.identity_key
    }

    async fn sign(&self, message: &[u8]) -> Result<Vec<u8>, CoreError> {
        if let Ok(mut guard) = self.captured.lock() {
            *guard = Some(message.to_vec());
        }
        Ok(vec![0u8; 64])
    }

    async fn verify(
        &self,
        key: &IdentityKey,
        message: &[u8],
        signature: &[u8],
    ) -> Result<bool, CoreError> {
        Ok(verify_with_identity_key(key, message, signature).unwrap_or(false))
    }

    fn derive_device_id(&self, public_key: &[u8]) -> DeviceId {
        derive_device_id_from_public_key(public_key)
    }
}

/// Result of preparing a signed COSE_Sign1 structure (token or revocation entry) whose final
/// signature is supplied asynchronously by the host/JS identity port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedCoseSign1 {
    pub unsigned_cose: CoseSign1,
    pub signing_input: Vec<u8>,
}

/// Pre-loaded `RevocationCheck` backed by an in-memory map from `token-id` to verified
/// [`RevocationClaims`]. Used when revocation entries have already been gathered asynchronously
/// from the runtime's revocation view.
#[derive(Clone, Debug, Default)]
pub struct PreloadedRevocationCheck {
    entries: HashMap<Vec<u8>, Vec<RevocationClaims>>,
}

impl PreloadedRevocationCheck {
    #[must_use]
    pub fn new(entries: HashMap<Vec<u8>, Vec<RevocationClaims>>) -> Self {
        Self { entries }
    }
}

#[async_trait]
impl RevocationCheck for PreloadedRevocationCheck {
    async fn entries_for(
        &self,
        token_id: &[u8],
    ) -> Result<Vec<RevocationClaims>, RevocationUnavailable> {
        Ok(self.entries.get(token_id).cloned().unwrap_or_default())
    }
}

/// Polls an immediately-ready sans-IO future to completion without a runtime executor.
///
/// # Errors
///
/// Returns an error string if the future yields `Poll::Pending`.
pub fn block_on_ready<F: Future>(future: F) -> Result<F::Output, &'static str> {
    let mut future = pin!(future);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(out) => Ok(out),
        Poll::Pending => Err("sans-IO future unexpectedly returned Pending"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity_store::CapabilityTokenData;
    use wire_mesh_kernel::adapters::NodeIdentity;

    #[test]
    fn capability_token_data_roundtrips_through_cose_sign1() {
        let data = CapabilityTokenData {
            protected_header: vec![1, 2, 3],
            alg: Some(-7),
            kid: Some(vec![4; 32]),
            payload: Some(vec![5, 6, 7]),
            signature: vec![8; 64],
        };
        let cose = cose_sign1_from_token_data(&data);
        let back = token_data_from_cose_sign1(&cose);
        assert_eq!(back, data);
    }

    #[test]
    fn block_on_ready_drives_immediate_future() {
        let id = NodeIdentity::generate_es256();
        let cap = CaptureSigningIdentity::new(*id.device_id(), id.identity_key().clone());
        let sig = block_on_ready(cap.sign(b"hello"))
            .expect("ready")
            .expect("ok");
        assert_eq!(sig.len(), 64);
        assert_eq!(
            cap.take_signing_input().as_deref(),
            Some(b"hello".as_slice())
        );
    }
}
