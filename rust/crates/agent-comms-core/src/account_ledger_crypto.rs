//! Confidentiality and writer-log authentication for the replicated account grant ledger (`#344`, `#509`).
//!
//! Derives independent `entry_key` (AES-256-GCM) and `writer_key` (HMAC-SHA256) keys via
//! HKDF-SHA256 with empty salt over the OpenSSL-re-encoded PKCS#8 DER of the account key.
//! Writer log IDs are 16 random bytes followed by the 16-byte truncated HMAC tag under `writer_key`,
//! checked with [`constant_time_eq`] backed by `subtle`.

use aes_gcm::{
    Aes256Gcm, Nonce, Tag,
    aead::{AeadInPlace, KeyInit as AeadKeyInit},
};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit as MacKeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq as _;
use wire_mesh_kernel::wire::identity::DeviceId;
use zeroize::Zeroizing;

use crate::host::{Host, HostError};
use crate::identity::{IdentityError, pkcs8_der_from_private_key};

/// Length of an AES-256 or HMAC-SHA256 key in bytes.
pub const LEDGER_KEY_BYTES: usize = 32;
/// 96-bit AES-GCM IV length in bytes.
pub const LEDGER_IV_BYTES: usize = 12;
/// Full-length AES-GCM authentication tag length in bytes.
pub const LEDGER_TAG_BYTES: usize = 16;
/// Version byte prefixed to every sealed ledger entry.
pub const SEALED_ENTRY_VERSION: u8 = 1;
/// Total length of a `core/data` writer log ID (`nonce || tag`).
pub const WRITER_LOG_ID_BYTES: usize = 32;
/// Random nonce prefix length of a writer log ID.
pub const WRITER_NONCE_BYTES: usize = WRITER_LOG_ID_BYTES / 2;

const VERSION_BYTES: usize = 1;
const SEALED_HEADER_BYTES: usize = VERSION_BYTES + LEDGER_IV_BYTES + LEDGER_TAG_BYTES;
const ENTRY_KEY_INFO: &[u8] = b"agent-comms/account-ledger/entry/v1";
const WRITER_KEY_INFO: &[u8] = b"agent-comms/account-ledger/writer/v1";
const ASSOCIATED_DATA_LABEL: &[u8] = b"agent-comms/account-ledger/v1";

type HmacSha256 = Hmac<Sha256>;

/// Compares two byte slices in constant time using `subtle::ConstantTimeEq`.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    bool::from(a.ct_eq(b))
}

/// The two symmetric keys every account ledger operation uses, derived from the account key.
#[derive(Clone)]
pub struct AccountLedgerKeys {
    entry_key: Zeroizing<[u8; LEDGER_KEY_BYTES]>,
    writer_key: Zeroizing<[u8; LEDGER_KEY_BYTES]>,
}

impl std::fmt::Debug for AccountLedgerKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountLedgerKeys")
            .field("entry_key", &"[REDACTED]")
            .field("writer_key", &"[REDACTED]")
            .finish()
    }
}

impl AccountLedgerKeys {
    /// Wraps pre-derived raw key bytes (e.g., at the Wasm boundary).
    #[must_use]
    pub fn from_raw_keys(
        entry_key: [u8; LEDGER_KEY_BYTES],
        writer_key: [u8; LEDGER_KEY_BYTES],
    ) -> Self {
        Self {
            entry_key: Zeroizing::new(entry_key),
            writer_key: Zeroizing::new(writer_key),
        }
    }

    #[must_use]
    pub fn entry_key(&self) -> &[u8; LEDGER_KEY_BYTES] {
        &self.entry_key
    }

    #[must_use]
    pub fn writer_key(&self) -> &[u8; LEDGER_KEY_BYTES] {
        &self.writer_key
    }
}

/// Derives `entry_key` and `writer_key` from the account's PEM P-256 private key via
/// HKDF-SHA256 with an empty salt over its canonical OpenSSL PKCS#8 DER bytes.
///
/// # Errors
///
/// Returns [`IdentityError`] if `account_private_key_pem` is not a valid P-256 key.
pub fn derive_account_ledger_keys(
    account_private_key_pem: &str,
) -> Result<AccountLedgerKeys, IdentityError> {
    let ikm = Zeroizing::new(pkcs8_der_from_private_key(account_private_key_pem)?);
    let hk = Hkdf::<Sha256>::new(Some(&[]), &ikm);

    let mut entry_key = Zeroizing::new([0u8; LEDGER_KEY_BYTES]);
    hk.expand(ENTRY_KEY_INFO, &mut *entry_key)
        .unwrap_or_else(|_| unreachable!("32-byte HKDF-SHA256 output is always within bound"));

    let mut writer_key = Zeroizing::new([0u8; LEDGER_KEY_BYTES]);
    hk.expand(WRITER_KEY_INFO, &mut *writer_key)
        .unwrap_or_else(|_| unreachable!("32-byte HKDF-SHA256 output is always within bound"));

    Ok(AccountLedgerKeys {
        entry_key,
        writer_key,
    })
}

fn writer_tag(writer_key: &[u8; LEDGER_KEY_BYTES], nonce: &[u8]) -> [u8; WRITER_NONCE_BYTES] {
    let mut mac = <HmacSha256 as MacKeyInit>::new_from_slice(writer_key)
        .unwrap_or_else(|_| unreachable!("32-byte HMAC-SHA256 key is always accepted"));
    mac.update(nonce);
    let digest = mac.finalize().into_bytes();
    let mut tag = [0u8; WRITER_NONCE_BYTES];
    tag.copy_from_slice(&digest[..WRITER_NONCE_BYTES]);
    tag
}

/// Generates a fresh 16-byte random writer nonce.
///
/// # Errors
///
/// Propagates host RNG errors.
pub fn generate_writer_nonce(host: &dyn Host) -> Result<[u8; WRITER_NONCE_BYTES], HostError> {
    let mut nonce = [0u8; WRITER_NONCE_BYTES];
    host.fill_random(&mut nonce)?;
    Ok(nonce)
}

/// Computes this machine's self-authenticating writer log ID (`nonce || tag`) under `keys`.
///
/// # Errors
///
/// Returns a message if `nonce.len() != WRITER_NONCE_BYTES`.
pub fn writer_log_id(keys: &AccountLedgerKeys, nonce: &[u8]) -> Result<DeviceId, String> {
    if nonce.len() != WRITER_NONCE_BYTES {
        return Err(format!(
            "a writer nonce is {WRITER_NONCE_BYTES} bytes, got {}",
            nonce.len()
        ));
    }
    let tag = writer_tag(&keys.writer_key, nonce);
    let mut id = [0u8; WRITER_LOG_ID_BYTES];
    id[..WRITER_NONCE_BYTES].copy_from_slice(nonce);
    id[WRITER_NONCE_BYTES..].copy_from_slice(&tag);
    Ok(DeviceId(id))
}

/// Returns `true` when `log_id` is a valid writer log ID authenticated under `keys.writer_key`.
#[must_use]
pub fn is_writer_log_id(keys: &AccountLedgerKeys, log_id: &[u8]) -> bool {
    if log_id.len() != WRITER_LOG_ID_BYTES {
        return false;
    }
    let expected = writer_tag(&keys.writer_key, &log_id[..WRITER_NONCE_BYTES]);
    constant_time_eq(&expected, &log_id[WRITER_NONCE_BYTES..])
}

fn associated_data(log_id: &[u8], seq: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(ASSOCIATED_DATA_LABEL.len() + log_id.len() + 8);
    aad.extend_from_slice(ASSOCIATED_DATA_LABEL);
    aad.extend_from_slice(log_id);
    aad.extend_from_slice(&seq.to_be_bytes());
    aad
}

/// Seals `plaintext` with an explicit 12-byte IV (`0x01 || iv || tag || ciphertext`).
///
/// # Errors
///
/// Returns a message if AES-GCM encryption fails.
pub fn seal_ledger_entry_with_iv(
    keys: &AccountLedgerKeys,
    log_id: &[u8],
    seq: u64,
    iv: &[u8; LEDGER_IV_BYTES],
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    let cipher = <Aes256Gcm as AeadKeyInit>::new_from_slice(&*keys.entry_key)
        .map_err(|_| "Failed to initialize AES-256-GCM".to_owned())?;
    let nonce = Nonce::from(*iv);
    let aad = associated_data(log_id, seq);
    let mut buffer = plaintext.to_vec();
    let tag = cipher
        .encrypt_in_place_detached(&nonce, &aad, &mut buffer)
        .map_err(|_| "Failed to seal account ledger entry".to_owned())?;

    let mut out = Vec::with_capacity(SEALED_HEADER_BYTES + buffer.len());
    out.push(SEALED_ENTRY_VERSION);
    out.extend_from_slice(iv);
    out.extend_from_slice(tag.as_slice());
    out.extend_from_slice(&buffer);
    Ok(out)
}

/// Seals `plaintext` for position `seq` (1-indexed) of `log_id` with a fresh random IV.
///
/// # Errors
///
/// Returns a message if RNG or AES-GCM encryption fails.
pub fn seal_ledger_entry(
    host: &dyn Host,
    keys: &AccountLedgerKeys,
    log_id: &[u8],
    seq: u64,
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    let mut iv = [0u8; LEDGER_IV_BYTES];
    host.fill_random(&mut iv).map_err(|err| err.message)?;
    seal_ledger_entry_with_iv(keys, log_id, seq, &iv, plaintext)
}

/// Opens a sealed ledger entry for `log_id` and `seq`, returning `None` if authentication or
/// layout validation fails.
#[must_use]
pub fn open_ledger_entry(
    keys: &AccountLedgerKeys,
    log_id: &[u8],
    seq: u64,
    sealed: &[u8],
) -> Option<Vec<u8>> {
    if sealed.len() < SEALED_HEADER_BYTES || sealed[0] != SEALED_ENTRY_VERSION {
        return None;
    }
    let iv_arr: [u8; LEDGER_IV_BYTES] = sealed[VERSION_BYTES..VERSION_BYTES + LEDGER_IV_BYTES]
        .try_into()
        .ok()?;
    let tag_arr: [u8; LEDGER_TAG_BYTES] = sealed
        [VERSION_BYTES + LEDGER_IV_BYTES..SEALED_HEADER_BYTES]
        .try_into()
        .ok()?;
    let cipher = <Aes256Gcm as AeadKeyInit>::new_from_slice(&*keys.entry_key).ok()?;
    let nonce = Nonce::from(iv_arr);
    let tag = Tag::from(tag_arr);
    let aad = associated_data(log_id, seq);
    let mut buffer = sealed[SEALED_HEADER_BYTES..].to_vec();
    cipher
        .decrypt_in_place_detached(&nonce, &aad, &mut buffer, &tag)
        .ok()?;
    Some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;
    use crate::identity::generate_identity;

    #[test]
    fn opens_same_log_and_position_and_refuses_moved_or_other_account() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let account = generate_identity(&host).unwrap();
        let other = generate_identity(&host).unwrap();
        let keys = derive_account_ledger_keys(&account.private_key).unwrap();
        let copy = derive_account_ledger_keys(&account.private_key).unwrap();
        let other_keys = derive_account_ledger_keys(&other.private_key).unwrap();

        let nonce = generate_writer_nonce(&host).unwrap();
        let log = writer_log_id(&keys, &nonce).unwrap();
        let other_nonce = generate_writer_nonce(&host).unwrap();
        let other_log = writer_log_id(&keys, &other_nonce).unwrap();

        let plaintext = b"ledger-entry-plaintext";
        let sealed = seal_ledger_entry(&host, &keys, &log.0, 1, plaintext).unwrap();

        assert_eq!(
            open_ledger_entry(&keys, &log.0, 1, &sealed),
            Some(plaintext.to_vec())
        );
        assert_eq!(
            open_ledger_entry(&copy, &log.0, 1, &sealed),
            Some(plaintext.to_vec())
        );
        assert_eq!(open_ledger_entry(&keys, &log.0, 2, &sealed), None);
        assert_eq!(open_ledger_entry(&keys, &other_log.0, 1, &sealed), None);
        assert_eq!(open_ledger_entry(&other_keys, &log.0, 1, &sealed), None);
    }

    #[test]
    fn rejects_shortened_tags_and_unknown_writer_logs() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let account = generate_identity(&host).unwrap();
        let other = generate_identity(&host).unwrap();
        let keys = derive_account_ledger_keys(&account.private_key).unwrap();
        let other_keys = derive_account_ledger_keys(&other.private_key).unwrap();

        let nonce = generate_writer_nonce(&host).unwrap();
        let log = writer_log_id(&keys, &nonce).unwrap();

        assert!(is_writer_log_id(&keys, &log.0));
        assert!(!is_writer_log_id(&other_keys, &log.0));
        assert!(!is_writer_log_id(&keys, &[0xaa; 32]));
        assert!(!is_writer_log_id(&keys, &[0xaa; 31]));
        assert!(writer_log_id(&keys, &[0; 15]).is_err());

        let sealed = seal_ledger_entry(&host, &keys, &log.0, 1, b"abc").unwrap();
        let iv_end = VERSION_BYTES + LEDGER_IV_BYTES;
        for dropped in 1..=LEDGER_TAG_BYTES {
            let mut shortened = Vec::with_capacity(sealed.len() - dropped);
            shortened.extend_from_slice(&sealed[..iv_end + LEDGER_TAG_BYTES - dropped]);
            shortened.extend_from_slice(&sealed[iv_end + LEDGER_TAG_BYTES..]);
            assert_eq!(open_ledger_entry(&keys, &log.0, 1, &shortened), None);
        }

        assert!(constant_time_eq(b"hello", b"hello"));
        assert!(!constant_time_eq(b"hello", b"world"));
        assert!(!constant_time_eq(b"hello", b"hell"));
    }
}
