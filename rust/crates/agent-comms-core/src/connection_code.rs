//! ConnectionCode generation, single-use redemption, and persistence (`#188`, `#498`).
//!
//! Enforces expiry, single-use nonces, and optional detached OpenPGP verification via a
//! caller-supplied [`OpenPgpSigner`] trait or 2-step async Wasm state machine.

use std::fmt;

use agent_comms_types::{
    ConnectionCode, format_iso_timestamp_ms, parse_iso_timestamp_ms, parse_typed,
};
use trilean_json_shape::Value as ShapeValue;

use crate::host::Host;
use crate::identity_store::{
    ConnectionCodeLedgerData, IdentitySlot, StoredConnectionCode, load_connection_code_ledger,
    save_connection_code_ledger,
};
use crate::nanoid::nanoid;
use crate::ordered_json::{OrderedJsonObject, OrderedJsonValue};

/// Length of generated single-use connection-code nonces.
pub const CONNECTION_CODE_NONCE_LENGTH: usize = 32;

const DEFAULT_CONNECTION_CODE_TTL_MINUTES: u64 = 15;
const SECONDS_PER_MINUTE: u64 = 60;
const MS_PER_SECOND: u64 = 1_000;

/// Default validity window (15 minutes in ms) when no explicit `ttlMs` is passed.
pub const DEFAULT_CONNECTION_CODE_TTL_MS: u64 =
    DEFAULT_CONNECTION_CODE_TTL_MINUTES * SECONDS_PER_MINUTE * MS_PER_SECOND;

/// Every rejection reason raised by [`ConnectionCodeLedger`] during redemption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionCodeInvalidReason {
    Expired,
    AlreadyRedeemed,
    InvalidExpiry,
    SignatureRequired,
    SignatureMissing,
    SignatureInvalid,
    FingerprintMismatch,
}

impl ConnectionCodeInvalidReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::AlreadyRedeemed => "already_redeemed",
            Self::InvalidExpiry => "invalid_expiry",
            Self::SignatureRequired => "signature_required",
            Self::SignatureMissing => "signature_missing",
            Self::SignatureInvalid => "signature_invalid",
            Self::FingerprintMismatch => "fingerprint_mismatch",
        }
    }
}

/// Typed error matching JavaScript `ConnectionCodeError` with `.reason` and `.message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionCodeError {
    pub reason: ConnectionCodeInvalidReason,
    pub message: String,
}

impl ConnectionCodeError {
    #[must_use]
    pub fn new(reason: ConnectionCodeInvalidReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

impl fmt::Display for ConnectionCodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConnectionCodeError {}

/// Error returned by ledger operations when either validation rejects or host persistence fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionCodeOpError {
    Rejected(ConnectionCodeError),
    Host(String),
}

impl From<ConnectionCodeError> for ConnectionCodeOpError {
    fn from(err: ConnectionCodeError) -> Self {
        Self::Rejected(err)
    }
}

impl fmt::Display for ConnectionCodeOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(err) => err.fmt(f),
            Self::Host(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ConnectionCodeOpError {}

/// Outcome of verifying a detached OpenPGP signature over a canonical connection-code message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgpVerifyResult {
    pub valid: bool,
    pub fingerprint: Option<String>,
}

/// Caller-supplied OpenPGP signing and verification adapter (no OpenPGP crate in `agent-comms-core`).
pub trait OpenPgpSigner {
    /// Signs `message` with `private_key_armored` (optionally decrypted by `passphrase`), returning an armored detached signature.
    ///
    /// # Errors
    ///
    /// Returns an error message if key parsing, decryption, or signing fails.
    fn sign_detached(
        &self,
        message: &str,
        private_key_armored: &str,
        passphrase: Option<&str>,
    ) -> Result<String, String>;

    /// Verifies `signature_armored` over `message` against `public_key_armored`.
    ///
    /// # Errors
    ///
    /// Returns an error message only when armored key or signature blocks cannot be parsed.
    fn verify_detached(
        &self,
        message: &str,
        signature_armored: &str,
        public_key_armored: &str,
    ) -> Result<PgpVerifyResult, String>;
}

/// Canonical message signed and verified for connection codes (`<code>:<expiresAt>:<deviceId>`).
#[must_use]
pub fn connection_code_message(code: &str, expires_at: &str, device_id: &str) -> String {
    format!("{code}:{expires_at}:{device_id}")
}

/// Normalises an OpenPGP fingerprint for comparison (removes whitespace & colons, lowercases hex).
#[must_use]
pub fn normalize_fingerprint(fingerprint: &str) -> String {
    fingerprint
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != ':')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Formats `code` as a compact JSON line in the canonical field order `code, expiresAt, deviceId, signature?`.
#[must_use]
pub fn format_connection_code_line(code: &ConnectionCode) -> String {
    let mut obj = OrderedJsonObject::new();
    obj.set("code", OrderedJsonValue::String(code.code.clone()));
    obj.set(
        "expiresAt",
        OrderedJsonValue::String(code.expires_at.clone()),
    );
    obj.set("deviceId", OrderedJsonValue::String(code.device_id.clone()));
    if let Some(ref sig) = code.signature {
        obj.set("signature", OrderedJsonValue::String(sig.clone()));
    }
    serde_json::to_string(&obj)
        .unwrap_or_else(|_| unreachable!("OrderedJson serialization is infallible"))
}

/// Options accepted by [`ConnectionCodeLedger::generate`].
#[derive(Clone, Debug, Default)]
pub struct GenerateConnectionCodeOptions<'a> {
    pub ttl_ms: Option<i64>,
    pub private_key_armored: Option<&'a str>,
    pub passphrase: Option<&'a str>,
    pub now_ms: Option<i64>,
}

/// Options accepted by [`ConnectionCodeLedger::redeem`].
#[derive(Clone, Debug, Default)]
pub struct RedeemConnectionCodeOptions<'a> {
    pub public_key_armored: Option<&'a str>,
    pub expected_fingerprint: Option<&'a str>,
    pub now_ms: Option<i64>,
}

/// Result of a valid connection-code redemption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedeemConnectionCodeResult {
    pub device_id: String,
    pub fingerprint: Option<String>,
}

/// Uncommitted generated code returned by [`ConnectionCodeLedger::begin_generate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingConnectionCodeGenerate {
    pub code: String,
    pub expires_at: String,
    pub device_id: String,
    pub message: String,
}

/// First phase result of [`ConnectionCodeLedger::begin_redeem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedeemStep {
    Done(RedeemConnectionCodeResult),
    NeedVerify { message: String },
}

fn has_expired(expires_at: &str, now_ms: i64) -> bool {
    parse_iso_timestamp_ms(expires_at).is_none_or(|exp| exp <= now_ms)
}

fn upsert_issued(
    map: &mut Vec<(String, StoredConnectionCode)>,
    nonce: String,
    rec: StoredConnectionCode,
) {
    if let Some((_, slot)) = map.iter_mut().find(|(k, _)| *k == nonce) {
        *slot = rec;
    } else {
        map.push((nonce, rec));
    }
}

fn upsert_redeemed(map: &mut Vec<(String, String)>, nonce: String, expires_at: String) {
    if let Some((_, slot)) = map.iter_mut().find(|(k, _)| *k == nonce) {
        *slot = expires_at;
    } else {
        map.push((nonce, expires_at));
    }
}

/// Sans-IO connection-code ledger enforcing expiry, single-use nonces, and optional PGP verification.
#[derive(Clone, Debug, Default)]
pub struct ConnectionCodeLedger {
    issued: Vec<(String, StoredConnectionCode)>,
    redeemed: Vec<(String, String)>,
    slot: Option<IdentitySlot>,
}

impl ConnectionCodeLedger {
    /// Creates an in-memory or slot-persisted connection-code ledger.
    ///
    /// # Errors
    ///
    /// Returns an error if `slot`'s configured data directory is invalid.
    pub fn new(host: &dyn Host, slot: Option<IdentitySlot>) -> Result<Self, String> {
        let mut issued = Vec::new();
        let mut redeemed = Vec::new();
        if let Some(ref s) = slot {
            let loaded = load_connection_code_ledger(host, s)?;
            issued = loaded.issued;
            redeemed = loaded.redeemed;
        }
        Ok(Self {
            issued,
            redeemed,
            slot,
        })
    }

    /// Whether an issued code nonce is currently tracked in the ledger.
    #[must_use]
    pub fn has_issued(&self, code: &str) -> bool {
        self.issued.iter().any(|(c, _)| c == code)
    }

    fn prune(&mut self, now_ms: i64) {
        self.issued
            .retain(|(_, rec)| !has_expired(&rec.expires_at, now_ms));
        self.redeemed.retain(|(_, exp)| !has_expired(exp, now_ms));
    }

    fn persist(&self, host: &dyn Host) -> Result<(), String> {
        if let Some(ref s) = self.slot {
            save_connection_code_ledger(
                host,
                s,
                &ConnectionCodeLedgerData {
                    issued: self.issued.clone(),
                    redeemed: self.redeemed.clone(),
                },
            )?;
        }
        Ok(())
    }

    /// Starts generating a connection code by pruning stale records and minting a fresh nonce + expiry.
    ///
    /// # Errors
    ///
    /// Returns an error if host RNG fails.
    pub fn begin_generate(
        &mut self,
        host: &dyn Host,
        device_id: &str,
        ttl_ms: Option<i64>,
        now_ms: Option<i64>,
    ) -> Result<PendingConnectionCodeGenerate, String> {
        let now = now_ms.unwrap_or_else(|| host.now_ms() as i64);
        self.prune(now);
        let code = nanoid(host, CONNECTION_CODE_NONCE_LENGTH).map_err(|e| e.message)?;
        let ttl = ttl_ms.unwrap_or(DEFAULT_CONNECTION_CODE_TTL_MS as i64);
        let expires_at = format_iso_timestamp_ms(now.saturating_add(ttl));
        let message = connection_code_message(&code, &expires_at, device_id);
        Ok(PendingConnectionCodeGenerate {
            code,
            expires_at,
            device_id: device_id.to_owned(),
            message,
        })
    }

    /// Commits an issued code (with optional detached PGP signature) to memory and disk.
    ///
    /// # Errors
    ///
    /// Returns an error if saving the ledger fails.
    pub fn finish_generate(
        &mut self,
        host: &dyn Host,
        pending: PendingConnectionCodeGenerate,
        signature: Option<String>,
    ) -> Result<ConnectionCode, String> {
        upsert_issued(
            &mut self.issued,
            pending.code.clone(),
            StoredConnectionCode {
                expires_at: pending.expires_at.clone(),
                device_id: pending.device_id.clone(),
                signature: signature.clone(),
            },
        );
        self.persist(host)?;
        Ok(ConnectionCode {
            code: pending.code,
            expires_at: pending.expires_at,
            device_id: pending.device_id,
            signature,
        })
    }

    /// Synchronous generate using a host [`OpenPgpSigner`].
    ///
    /// # Errors
    ///
    /// Returns an error if RNG, signing, or persistence fails.
    pub fn generate(
        &mut self,
        host: &dyn Host,
        signer: Option<&dyn OpenPgpSigner>,
        device_id: &str,
        options: &GenerateConnectionCodeOptions<'_>,
    ) -> Result<ConnectionCode, String> {
        let pending = self.begin_generate(host, device_id, options.ttl_ms, options.now_ms)?;
        let signature = match options.private_key_armored {
            None => None,
            Some(priv_key) => {
                let s = signer.ok_or_else(|| {
                    "Cannot sign connection code without an OpenPGP signer".to_owned()
                })?;
                Some(s.sign_detached(&pending.message, priv_key, options.passphrase)?)
            }
        };
        self.finish_generate(host, pending, signature)
    }

    /// Validates expiry, single-use status, and unsigned-pin rules prior to async OpenPGP verification.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectionCodeOpError::Rejected`] for invalid/expired/reused/unauthenticated codes
    /// (without consuming the nonce), or [`ConnectionCodeOpError::Host`] on storage failure.
    pub fn begin_redeem(
        &mut self,
        host: &dyn Host,
        candidate: &ConnectionCode,
        public_key_armored: Option<&str>,
        expected_fingerprint: Option<&str>,
        now_ms: Option<i64>,
    ) -> Result<RedeemStep, ConnectionCodeOpError> {
        let now = now_ms.unwrap_or_else(|| host.now_ms() as i64);
        self.prune(now);

        if parse_iso_timestamp_ms(&candidate.expires_at).is_none() {
            return Err(ConnectionCodeError::new(
                ConnectionCodeInvalidReason::InvalidExpiry,
                "Connection code expiry is not an ISO 8601 timestamp",
            )
            .into());
        }
        if has_expired(&candidate.expires_at, now) {
            return Err(ConnectionCodeError::new(
                ConnectionCodeInvalidReason::Expired,
                format!("Connection code expired at {}", candidate.expires_at),
            )
            .into());
        }
        if self
            .redeemed
            .iter()
            .any(|(nonce, _)| nonce == &candidate.code)
        {
            return Err(ConnectionCodeError::new(
                ConnectionCodeInvalidReason::AlreadyRedeemed,
                "Connection code has already been redeemed",
            )
            .into());
        }

        if candidate.signature.is_none() {
            if public_key_armored.is_some() || expected_fingerprint.is_some() {
                return Err(ConnectionCodeError::new(
                    ConnectionCodeInvalidReason::SignatureMissing,
                    "A public key or fingerprint was supplied to check the issuer against, but this connection code is not signed",
                )
                .into());
            }
            upsert_redeemed(
                &mut self.redeemed,
                candidate.code.clone(),
                candidate.expires_at.clone(),
            );
            self.persist(host).map_err(ConnectionCodeOpError::Host)?;
            return Ok(RedeemStep::Done(RedeemConnectionCodeResult {
                device_id: candidate.device_id.clone(),
                fingerprint: None,
            }));
        }

        if public_key_armored.is_none() {
            return Err(ConnectionCodeError::new(
                ConnectionCodeInvalidReason::SignatureRequired,
                "Connection code carries a signature but no public key was supplied to verify it against",
            )
            .into());
        }

        Ok(RedeemStep::NeedVerify {
            message: connection_code_message(
                &candidate.code,
                &candidate.expires_at,
                &candidate.device_id,
            ),
        })
    }

    /// Completes redemption after the host has verified a signed connection code's OpenPGP signature.
    ///
    /// # Errors
    ///
    /// Rejects invalid signatures or mismatched fingerprints without consuming the nonce.
    pub fn finish_redeem_verified(
        &mut self,
        host: &dyn Host,
        candidate: &ConnectionCode,
        expected_fingerprint: Option<&str>,
        verification: PgpVerifyResult,
    ) -> Result<RedeemConnectionCodeResult, ConnectionCodeOpError> {
        if !verification.valid {
            return Err(ConnectionCodeError::new(
                ConnectionCodeInvalidReason::SignatureInvalid,
                "Connection code signature does not verify against the supplied public key",
            )
            .into());
        }
        if let Some(expected) = expected_fingerprint {
            let matches = verification
                .fingerprint
                .as_deref()
                .is_some_and(|fp| normalize_fingerprint(fp) == normalize_fingerprint(expected));
            if !matches {
                let shown = verification.fingerprint.as_deref().unwrap_or("(unknown)");
                return Err(ConnectionCodeError::new(
                    ConnectionCodeInvalidReason::FingerprintMismatch,
                    format!(
                        "Signing key fingerprint {shown} does not match the expected fingerprint {expected}"
                    ),
                )
                .into());
            }
        }
        upsert_redeemed(
            &mut self.redeemed,
            candidate.code.clone(),
            candidate.expires_at.clone(),
        );
        self.persist(host).map_err(ConnectionCodeOpError::Host)?;
        Ok(RedeemConnectionCodeResult {
            device_id: candidate.device_id.clone(),
            fingerprint: verification.fingerprint,
        })
    }

    /// Synchronous redeem using a host [`OpenPgpSigner`].
    ///
    /// # Errors
    ///
    /// Propagates [`ConnectionCodeOpError`].
    pub fn redeem(
        &mut self,
        host: &dyn Host,
        signer: Option<&dyn OpenPgpSigner>,
        candidate: &ConnectionCode,
        options: &RedeemConnectionCodeOptions<'_>,
    ) -> Result<RedeemConnectionCodeResult, ConnectionCodeOpError> {
        match self.begin_redeem(
            host,
            candidate,
            options.public_key_armored,
            options.expected_fingerprint,
            options.now_ms,
        )? {
            RedeemStep::Done(result) => Ok(result),
            RedeemStep::NeedVerify { message } => {
                let sig = candidate.signature.as_deref().unwrap_or("");
                let pub_key = options.public_key_armored.unwrap_or("");
                let s = signer.ok_or_else(|| {
                    ConnectionCodeOpError::Host(
                        "Cannot verify signed connection code without an OpenPGP signer".to_owned(),
                    )
                })?;
                let verification = s
                    .verify_detached(&message, sig, pub_key)
                    .map_err(ConnectionCodeOpError::Host)?;
                self.finish_redeem_verified(
                    host,
                    candidate,
                    options.expected_fingerprint,
                    verification,
                )
            }
        }
    }
}

/// Parses a serialized JSON [`ConnectionCode`] payload and validates it against `ConnectionCodeSchema`.
#[must_use]
pub fn parse_connection_code_str(raw: &str) -> Option<ConnectionCode> {
    let val = serde_json::from_str::<ShapeValue>(raw).ok()?;
    parse_typed::<ConnectionCode>("ConnectionCodeSchema", &val).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    struct FakeSigner;

    impl OpenPgpSigner for FakeSigner {
        fn sign_detached(
            &self,
            message: &str,
            private_key_armored: &str,
            _passphrase: Option<&str>,
        ) -> Result<String, String> {
            Ok(format!("sig:{private_key_armored}:{message}"))
        }

        fn verify_detached(
            &self,
            message: &str,
            signature_armored: &str,
            public_key_armored: &str,
        ) -> Result<PgpVerifyResult, String> {
            let expected = format!("sig:{public_key_armored}:{message}");
            Ok(PgpVerifyResult {
                valid: signature_armored == expected,
                fingerprint: Some(format!("AA:BB {}", public_key_armored.to_lowercase())),
            })
        }
    }

    #[test]
    fn bare_signed_pin_expiry_single_use_and_restart_persistence() {
        let host = MemoryHost::default();
        let slot = IdentitySlot {
            harness: "pi".to_owned(),
            cwd: "/tmp/p".to_owned(),
            dir: Some("/codes".to_owned()),
            data_dir: None,
            agent_session_id: None,
            stream_id: None,
        };
        let t0 = 1_770_000_000_000i64;
        let mut issuer = ConnectionCodeLedger::new(&host, Some(slot.clone())).unwrap();
        let code = issuer
            .generate(
                &host,
                None,
                "device-1",
                &GenerateConnectionCodeOptions {
                    ttl_ms: Some(1_000),
                    now_ms: Some(t0),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(code.code.len(), 32);
        assert_eq!(code.expires_at, "2026-02-02T02:40:01.000Z");

        // Display line preserves exact field order.
        let line = format_connection_code_line(&code);
        assert!(line.starts_with(r#"{"code":""#));
        assert!(line.contains(r#"","expiresAt":""#));
        assert!(line.contains(r#"","deviceId":"device-1"}"#));

        let mut redeemer = ConnectionCodeLedger::new(&host, Some(slot.clone())).unwrap();
        // Pinned unsigned code is refused without consuming it.
        let pin_err = redeemer
            .redeem(
                &host,
                None,
                &code,
                &RedeemConnectionCodeOptions {
                    expected_fingerprint: Some("aabb"),
                    now_ms: Some(t0),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert_eq!(
            pin_err,
            ConnectionCodeOpError::Rejected(ConnectionCodeError::new(
                ConnectionCodeInvalidReason::SignatureMissing,
                "A public key or fingerprint was supplied to check the issuer against, but this connection code is not signed"
            ))
        );

        // Invalid expiry refused cleanly.
        let bad_exp = ConnectionCode {
            expires_at: "not-iso".to_owned(),
            ..code.clone()
        };
        assert!(matches!(
            redeemer
                .redeem(
                    &host,
                    None,
                    &bad_exp,
                    &RedeemConnectionCodeOptions {
                        now_ms: Some(t0),
                        ..Default::default()
                    }
                )
                .unwrap_err(),
            ConnectionCodeOpError::Rejected(ConnectionCodeError {
                reason: ConnectionCodeInvalidReason::InvalidExpiry,
                ..
            })
        ));

        // Exact expiry instant refused.
        assert!(matches!(
            redeemer
                .redeem(
                    &host,
                    None,
                    &code,
                    &RedeemConnectionCodeOptions {
                        now_ms: Some(t0 + 1_000),
                        ..Default::default()
                    }
                )
                .unwrap_err(),
            ConnectionCodeOpError::Rejected(ConnectionCodeError {
                reason: ConnectionCodeInvalidReason::Expired,
                ..
            })
        ));

        // Succeeds before expiry, then single-use persists across restart.
        let ok = redeemer
            .redeem(
                &host,
                None,
                &code,
                &RedeemConnectionCodeOptions {
                    now_ms: Some(t0 + 500),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(ok.device_id, "device-1");

        let mut restarted = ConnectionCodeLedger::new(&host, Some(slot)).unwrap();
        assert!(matches!(
            restarted
                .redeem(
                    &host,
                    None,
                    &code,
                    &RedeemConnectionCodeOptions {
                        now_ms: Some(t0 + 600),
                        ..Default::default()
                    }
                )
                .unwrap_err(),
            ConnectionCodeOpError::Rejected(ConnectionCodeError {
                reason: ConnectionCodeInvalidReason::AlreadyRedeemed,
                ..
            })
        ));
    }

    #[test]
    fn signed_connection_code_verifies_key_and_pins_normalised_fingerprint() {
        let host = MemoryHost::default();
        let signer = FakeSigner;
        let t0 = 1_770_000_000_000i64;
        let mut ledger = ConnectionCodeLedger::new(&host, None).unwrap();
        let code = ledger
            .generate(
                &host,
                Some(&signer),
                "device-2",
                &GenerateConnectionCodeOptions {
                    ttl_ms: Some(60_000),
                    private_key_armored: Some("key1"),
                    now_ms: Some(t0),
                    ..Default::default()
                },
            )
            .unwrap();

        assert!(matches!(
            ledger
                .redeem(
                    &host,
                    Some(&signer),
                    &code,
                    &RedeemConnectionCodeOptions {
                        now_ms: Some(t0),
                        ..Default::default()
                    }
                )
                .unwrap_err(),
            ConnectionCodeOpError::Rejected(ConnectionCodeError {
                reason: ConnectionCodeInvalidReason::SignatureRequired,
                ..
            })
        ));

        assert!(matches!(
            ledger
                .redeem(
                    &host,
                    Some(&signer),
                    &code,
                    &RedeemConnectionCodeOptions {
                        public_key_armored: Some("wrong"),
                        now_ms: Some(t0),
                        ..Default::default()
                    },
                )
                .unwrap_err(),
            ConnectionCodeOpError::Rejected(ConnectionCodeError {
                reason: ConnectionCodeInvalidReason::SignatureInvalid,
                ..
            })
        ));

        assert!(matches!(
            ledger
                .redeem(
                    &host,
                    Some(&signer),
                    &code,
                    &RedeemConnectionCodeOptions {
                        public_key_armored: Some("key1"),
                        expected_fingerprint: Some("0000"),
                        now_ms: Some(t0),
                    },
                )
                .unwrap_err(),
            ConnectionCodeOpError::Rejected(ConnectionCodeError {
                reason: ConnectionCodeInvalidReason::FingerprintMismatch,
                ..
            })
        ));

        let res = ledger
            .redeem(
                &host,
                Some(&signer),
                &code,
                &RedeemConnectionCodeOptions {
                    public_key_armored: Some("key1"),
                    expected_fingerprint: Some(" aabbkey1 "),
                    now_ms: Some(t0),
                },
            )
            .unwrap();
        assert_eq!(res.device_id, "device-2");
        assert_eq!(res.fingerprint.as_deref(), Some("AA:BB key1"));
    }
}
