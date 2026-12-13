//! Per-socket authentication key file (`<pid>.<hash>.key`) parsing and constant-time checks.

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;

use crate::error::{CcPeerError, PEER_TOKEN_BYTES, PEER_TOKEN_HEX_LENGTH, hex_encode_lower};

/// Contents of a `.claude/sessions/<pid>.<sha256>.key` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerKeyFile {
    pub peer_token: String,
    pub proc_start: String,
    pub pid_domain: String,
}

/// Returns `true` iff `token` is exactly 32 lowercase ASCII hexadecimal characters.
#[must_use]
pub fn is_valid_peer_token(token: &str) -> bool {
    token.len() == PEER_TOKEN_HEX_LENGTH
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Encodes 16 random bytes as a 32-character lowercase hex `peerToken`.
#[must_use]
pub fn generate_peer_token_hex(random_bytes: &[u8; PEER_TOKEN_BYTES]) -> String {
    hex_encode_lower(random_bytes)
}

/// Constant-time equality check over valid 32-char lowercase hex `peerToken` strings.
#[must_use]
pub fn verify_peer_token(expected: &str, actual: &str) -> bool {
    if !is_valid_peer_token(expected) || !is_valid_peer_token(actual) {
        return false;
    }
    bool::from(expected.as_bytes().ct_eq(actual.as_bytes()))
}

/// Validates every field of a [`PeerKeyFile`] against `peer-key-file.schema.json`.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidKeyFile`] when any required invariant fails.
pub fn validate_key_file(key: &PeerKeyFile) -> Result<(), CcPeerError> {
    if !is_valid_peer_token(&key.peer_token) {
        return Err(CcPeerError::InvalidKeyFile(format!(
            "peerToken must be {PEER_TOKEN_HEX_LENGTH} lowercase hex characters"
        )));
    }
    if key.proc_start.is_empty() {
        return Err(CcPeerError::InvalidKeyFile(
            "procStart must not be empty".to_owned(),
        ));
    }
    if key.pid_domain.is_empty() {
        return Err(CcPeerError::InvalidKeyFile(
            "pidDomain must not be empty".to_owned(),
        ));
    }
    Ok(())
}

/// Parses and validates a JSON key file read from disk.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidKeyFile`] on malformed JSON or schema violations.
pub fn parse_key_file(raw: &str) -> Result<PeerKeyFile, CcPeerError> {
    let parsed: PeerKeyFile = serde_json::from_str(raw)
        .map_err(|e| CcPeerError::InvalidKeyFile(format!("invalid key file JSON: {e}")))?;
    validate_key_file(&parsed)?;
    Ok(parsed)
}

/// Validates and serializes a [`PeerKeyFile`] as newline-terminated JSON matching `FsKeyStore`.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidKeyFile`] on invalid fields or serialization failure.
pub fn serialize_key_file(key: &PeerKeyFile) -> Result<String, CcPeerError> {
    validate_key_file(key)?;
    let mut json = serde_json::to_string(key)
        .map_err(|e| CcPeerError::InvalidKeyFile(format!("failed to serialize key file: {e}")))?;
    json.push('\n');
    Ok(json)
}
