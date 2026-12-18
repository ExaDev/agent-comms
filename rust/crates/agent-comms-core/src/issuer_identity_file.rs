//! Shared persistence helpers for grouping-issuer identity files (`user-identity.json`, `machine-identity.json`, slot identities).

use std::fmt;

use agent_comms_types::{CommsError, parse_iso_timestamp_ms};

use crate::atomic_file::{create_file_exclusive, write_file_atomic};
use crate::host::{Host, HostError, HostErrorKind, dirname_path};
use crate::identity::{
    CERTIFICATE_VALIDITY_MS, PeerIdentity, certify_key_pair, derive_device_id, format_iso_utc,
    generate_identity, get_certificate_fingerprint,
};
use crate::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, parse_json_ordered, to_pretty_json_line,
};
use crate::pid_lock_file::{WithWriteLockError, WriteLockTimeoutError, with_write_lock};

/// Renewal margin is 1/12th of total certificate validity (~30.4 days).
pub const RENEWAL_MARGIN_FRACTION: u64 = 12;
pub const RENEWAL_MARGIN_MS: u64 = CERTIFICATE_VALIDITY_MS / RENEWAL_MARGIN_FRACTION;
/// Owner-only permissions for persisted identity files (`0o600`).
pub const IDENTITY_FILE_MODE: u32 = 0o600;
/// Owner-only permissions for identity directories (`0o700`).
pub const IDENTITY_DIR_MODE: u32 = 0o700;

/// Error code emitted when an identity record file exists but cannot be parsed or used.
pub const IDENTITY_RECORD_UNUSABLE: &str = "IDENTITY_RECORD_UNUSABLE";

/// Refusal of an existing identity file without modifying or revealing its contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnusableIdentityRecordError {
    pub file: String,
    pub reason: String,
    pub message: String,
    pub code: String,
}

impl UnusableIdentityRecordError {
    #[must_use]
    pub fn new(file: impl Into<String>, reason: impl Into<String>) -> Self {
        let file = file.into();
        let reason = reason.into();
        let message = format!(
            "{file} exists but does not hold a usable identity record ({reason}). It has been left as it was. Restore it from a backup, or move it aside to start a new identity, which changes this identity's id for every peer that knows it."
        );
        Self {
            file,
            reason,
            message,
            code: IDENTITY_RECORD_UNUSABLE.to_owned(),
        }
    }

    #[must_use]
    pub fn into_comms_error(self) -> CommsError {
        CommsError::new(self.message, self.code)
    }
}

impl fmt::Display for UnusableIdentityRecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UnusableIdentityRecordError {}

/// Failure loading, renewing, or persisting an issuer identity file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssuerIdentityError {
    Unusable(UnusableIdentityRecordError),
    WriteLockTimeout(WriteLockTimeoutError),
    Other(String),
}

impl fmt::Display for IssuerIdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unusable(e) => f.write_str(&e.message),
            Self::WriteLockTimeout(e) => f.write_str(&e.message),
            Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for IssuerIdentityError {}

impl From<HostError> for IssuerIdentityError {
    fn from(err: HostError) -> Self {
        Self::Other(err.message)
    }
}

/// Checks whether a parsed JSON value holds the base `StoredIssuerKey` string fields.
#[must_use]
pub fn is_stored_issuer_key(value: &OrderedJsonValue) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.get_str("privateKey").is_some()
        && obj.get_str("certificate").is_some()
        && obj.get_str("expiresAt").is_some()
}

fn read_failure_code(err: &HostError) -> &str {
    err.code.as_deref().unwrap_or("unknown error")
}

fn read_raw_file(host: &dyn Host, file: &str) -> Result<Option<String>, IssuerIdentityError> {
    match host.read_text(file) {
        Ok(raw) => Ok(Some(raw)),
        Err(err) if err.kind == HostErrorKind::NotFound => Ok(None),
        Err(err) => Err(IssuerIdentityError::Unusable(
            UnusableIdentityRecordError::new(
                file,
                format!("it cannot be read ({})", read_failure_code(&err)),
            ),
        )),
    }
}

/// Reads and validates an issuer identity record from `file`, returning `None` if absent.
///
/// # Errors
///
/// Returns [`IssuerIdentityError::Unusable`] if `file` exists but is unreadable, invalid JSON,
/// or fails `guard`.
pub fn read_issuer_record(
    host: &dyn Host,
    file: &str,
    guard: &mut dyn FnMut(&OrderedJsonValue) -> bool,
) -> Result<Option<OrderedJsonObject>, IssuerIdentityError> {
    let Some(raw) = read_raw_file(host, file)? else {
        return Ok(None);
    };
    let parsed = parse_json_ordered(&raw).map_err(|_| {
        IssuerIdentityError::Unusable(UnusableIdentityRecordError::new(
            file,
            "it is not valid JSON",
        ))
    })?;
    if !guard(&parsed) {
        return Err(IssuerIdentityError::Unusable(
            UnusableIdentityRecordError::new(
                file,
                "a field is missing or is not in a form this version accepts",
            ),
        ));
    }
    let obj = parsed.as_object().ok_or_else(|| {
        IssuerIdentityError::Unusable(UnusableIdentityRecordError::new(
            file,
            "a field is missing or is not in a form this version accepts",
        ))
    })?;
    Ok(Some(obj.clone()))
}

/// Serializes and atomically writes `record` to `file` with mode `0o600`.
///
/// # Errors
///
/// Propagates host write/rename errors.
pub fn write_issuer_record(
    host: &dyn Host,
    file: &str,
    record: &OrderedJsonObject,
) -> Result<(), HostError> {
    write_file_atomic(host, file, &to_pretty_json_line(record), IDENTITY_FILE_MODE)
}

/// Derives the [`PeerIdentity`] from a stored record object's `privateKey` and `certificate`.
///
/// # Errors
///
/// Returns an error description if key or certificate fields are missing or invalid.
pub fn issuer_peer_identity(stored: &OrderedJsonObject) -> Result<PeerIdentity, String> {
    let private_key = stored
        .get_str("privateKey")
        .ok_or_else(|| "missing privateKey".to_owned())?;
    let certificate = stored
        .get_str("certificate")
        .ok_or_else(|| "missing certificate".to_owned())?;
    let device_id = derive_device_id(private_key).map_err(|e| e.message)?;
    Ok(PeerIdentity {
        private_key: private_key.to_owned(),
        certificate: certificate.to_owned(),
        fingerprint: get_certificate_fingerprint(certificate),
        device_id,
    })
}

/// Encodes `identity` into an [`OrderedJsonObject`] with a fresh `expiresAt` timestamp.
#[must_use]
pub fn issuer_key_record(host: &dyn Host, identity: &PeerIdentity) -> OrderedJsonObject {
    let mut obj = OrderedJsonObject::new();
    obj.set(
        "privateKey",
        OrderedJsonValue::String(identity.private_key.clone()),
    );
    obj.set(
        "certificate",
        OrderedJsonValue::String(identity.certificate.clone()),
    );
    obj.set(
        "expiresAt",
        OrderedJsonValue::String(format_iso_utc(
            host.now_ms().saturating_add(CERTIFICATE_VALIDITY_MS),
        )),
    );
    obj
}

fn identity_of_record(
    file: &str,
    stored: &OrderedJsonObject,
) -> Result<PeerIdentity, IssuerIdentityError> {
    issuer_peer_identity(stored).map_err(|_| {
        IssuerIdentityError::Unusable(UnusableIdentityRecordError::new(
            file,
            "its key or certificate cannot be read",
        ))
    })
}

/// Returns true if `stored.expiresAt` fails to parse or is within [`RENEWAL_MARGIN_MS`] of expiry.
#[must_use]
pub fn needs_renewal(host: &dyn Host, stored: &OrderedJsonObject) -> bool {
    let Some(expires_raw) = stored.get_str("expiresAt") else {
        return true;
    };
    let Some(expires_ms) = parse_iso_timestamp_ms(expires_raw) else {
        return true;
    };
    let now_ms = i64::try_from(host.now_ms()).unwrap_or(i64::MAX);
    let margin_ms = i64::try_from(RENEWAL_MARGIN_MS).unwrap_or(i64::MAX);
    now_ms > expires_ms.saturating_sub(margin_ms)
}

fn renew_if_needed(
    host: &dyn Host,
    file: &str,
    stored: &OrderedJsonObject,
    guard: &mut dyn FnMut(&OrderedJsonValue) -> bool,
) -> Result<PeerIdentity, IssuerIdentityError> {
    if !needs_renewal(host, stored) {
        return identity_of_record(file, stored);
    }
    match with_write_lock(
        host,
        file,
        || -> Result<PeerIdentity, IssuerIdentityError> {
            let Some(mut current) = read_issuer_record(host, file, guard)? else {
                return Err(IssuerIdentityError::Other(format!(
                    "{file} was removed while its certificate was being renewed; nothing was written"
                )));
            };
            if !needs_renewal(host, &current) {
                return identity_of_record(file, &current);
            }
            let private_key = current
                .get_str("privateKey")
                .ok_or_else(|| {
                    IssuerIdentityError::Unusable(UnusableIdentityRecordError::new(
                        file,
                        "its key cannot be certified again",
                    ))
                })?
                .to_owned();
            let renewed = certify_key_pair(host, &private_key).map_err(|_| {
                IssuerIdentityError::Unusable(UnusableIdentityRecordError::new(
                    file,
                    "its key cannot be certified again",
                ))
            })?;
            current.merge_from(issuer_key_record(host, &renewed));
            write_issuer_record(host, file, &current)?;
            Ok(renewed)
        },
    ) {
        Ok(id) => Ok(id),
        Err(WithWriteLockError::Timeout(err)) => Err(IssuerIdentityError::WriteLockTimeout(err)),
        Err(WithWriteLockError::Host(err)) => Err(IssuerIdentityError::Other(err.message)),
        Err(WithWriteLockError::Action(err)) => Err(err),
    }
}

fn create_issuer_identity(
    host: &dyn Host,
    file: &str,
    guard: &mut dyn FnMut(&OrderedJsonValue) -> bool,
) -> Result<PeerIdentity, IssuerIdentityError> {
    let identity = generate_identity(host).map_err(|e| IssuerIdentityError::Other(e.message))?;
    let payload = to_pretty_json_line(&issuer_key_record(host, &identity));
    if create_file_exclusive(host, file, &payload, IDENTITY_FILE_MODE)? {
        return Ok(identity);
    }
    let Some(winner) = read_issuer_record(host, file, guard)? else {
        return Err(IssuerIdentityError::Other(format!(
            "{file} was created and removed again while loading it"
        )));
    };
    renew_if_needed(host, file, &winner, guard)
}

/// Loads the issuer identity persisted at `file`, creating it on first use or renewing in place.
///
/// # Errors
///
/// Refuses existing unusable files via [`IssuerIdentityError::Unusable`], lock timeouts via
/// [`IssuerIdentityError::WriteLockTimeout`], or unexpected host/crypto failures.
pub fn load_or_create_issuer_identity(
    host: &dyn Host,
    file: &str,
    guard: &mut dyn FnMut(&OrderedJsonValue) -> bool,
) -> Result<PeerIdentity, IssuerIdentityError> {
    let parent = dirname_path(host.path_style(), file);
    host.mkdir_p(&parent, Some(IDENTITY_DIR_MODE))?;
    let stored = read_issuer_record(host, file, guard)?;
    match stored {
        None => create_issuer_identity(host, file, guard),
        Some(record) => renew_if_needed(host, file, &record, guard),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn creates_renews_in_place_preserving_extra_fields_and_handles_race() {
        let host = MemoryHost::default();
        let file = "/tmp/issuer.json";
        let first = load_or_create_issuer_identity(&host, file, &mut is_stored_issuer_key).unwrap();
        assert_eq!(host.file_snapshot(file).unwrap().mode, 0o600);

        // Inject extra field and expire certificate.
        let mut obj = read_issuer_record(&host, file, &mut is_stored_issuer_key)
            .unwrap()
            .unwrap();
        obj.set("customNote", OrderedJsonValue::String("keep me".to_owned()));
        obj.set(
            "expiresAt",
            OrderedJsonValue::String("1970-01-01T00:00:00.000Z".to_owned()),
        );
        write_issuer_record(&host, file, &obj).unwrap();

        let renewed =
            load_or_create_issuer_identity(&host, file, &mut is_stored_issuer_key).unwrap();
        assert_eq!(renewed.device_id, first.device_id);
        assert_ne!(renewed.fingerprint, first.fingerprint);
        let after = read_issuer_record(&host, file, &mut is_stored_issuer_key)
            .unwrap()
            .unwrap();
        assert_eq!(after.get_str("customNote"), Some("keep me"));

        // Corrupt file is refused without leaking secret content.
        let corrupted = r#"{"privateKey":"SECRET-XYZ" oops"#;
        host.write_text(file, corrupted, Some(0o600)).unwrap();
        let err =
            load_or_create_issuer_identity(&host, file, &mut is_stored_issuer_key).unwrap_err();
        assert!(!err.to_string().contains("SECRET-XYZ"));
        assert_eq!(host.read_text(file).unwrap(), corrupted);
    }

    #[test]
    fn race_loser_uses_winner_record() {
        let host = MemoryHost::default();
        let winner_host = MemoryHost::default();
        let winner = generate_identity(&winner_host).unwrap();
        let winner_json = to_pretty_json_line(&issuer_key_record(&host, &winner));

        let file = "/race/issuer.json";
        let winner_json_clone = winner_json.clone();
        host.set_on_link(Some(Box::new(move |h, _src, dst| {
            h.write_text(dst, &winner_json_clone, Some(0o600))?;
            Err(HostError::already_exists(dst))
        })));

        let loaded =
            load_or_create_issuer_identity(&host, file, &mut is_stored_issuer_key).unwrap();
        assert_eq!(loaded.device_id, winner.device_id);
        assert_eq!(loaded.fingerprint, winner.fingerprint);
    }
}
