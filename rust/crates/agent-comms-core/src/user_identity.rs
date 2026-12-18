//! Persistent user-principal identity (`user-identity.json`), legacy grant migration,
//! ledger writer nonce, account display name, and set-aside key import.

use std::collections::HashSet;
use std::fmt;

use agent_comms_types::CommsError;

use crate::data_directory::resolve_data_dir;
use crate::host::{Host, HostError, join_path};
use crate::identity::{PeerIdentity, certify_key_pair};
use crate::issuer_identity_file::{
    IDENTITY_DIR_MODE, IssuerIdentityError, is_stored_issuer_key, issuer_key_record,
    issuer_peer_identity, load_or_create_issuer_identity, read_issuer_record, write_issuer_record,
};
use crate::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, base64_decode_lenient, base64_encode, hex_encode_lower,
};
use crate::pid_lock_file::{WithWriteLockError, with_write_lock};

/// Error code emitted when importing an account key encounters a set-aside conflict.
pub const ACCOUNT_SET_ASIDE_CONFLICT: &str = "ACCOUNT_SET_ASIDE_CONFLICT";

/// Options selecting where the user-principal identity lives (`user-identity.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserIdentityOptions {
    pub dir: Option<String>,
}

/// Legacy issued grant stored in `user-identity.json` prior to the replicated ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyIssuedGrant {
    pub kind: LegacyGrantKind,
    pub subject: String,
    pub token_id: Vec<u8>,
}

/// Grant category for [`LegacyIssuedGrant`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyGrantKind {
    Device,
    Dm,
}

impl LegacyGrantKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Dm => "dm",
        }
    }
}

/// Exportable user-principal payload (`privateKey` + optional `displayName`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountContents {
    pub private_key: String,
    pub display_name: Option<String>,
}

/// Outcome of importing an account key onto this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportAccountResult {
    pub identity: PeerIdentity,
    pub replaced_file: Option<String>,
}

/// Failure loading or mutating `user-identity.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserIdentityError {
    Issuer(IssuerIdentityError),
    Comms(CommsError),
    Other(String),
}

impl fmt::Display for UserIdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Issuer(e) => fmt::Display::fmt(e, f),
            Self::Comms(e) => fmt::Display::fmt(e, f),
            Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for UserIdentityError {}

impl From<IssuerIdentityError> for UserIdentityError {
    fn from(err: IssuerIdentityError) -> Self {
        Self::Issuer(err)
    }
}

impl From<HostError> for UserIdentityError {
    fn from(err: HostError) -> Self {
        Self::Other(err.message)
    }
}

fn is_string_record(value: &OrderedJsonValue) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.entries().iter().all(|(_, v)| v.as_str().is_some())
}

/// Validates a parsed `user-identity.json` object shape.
#[must_use]
pub fn is_stored_user_identity(value: &OrderedJsonValue) -> bool {
    if !is_stored_issuer_key(value) {
        return false;
    }
    let Some(obj) = value.as_object() else {
        return false;
    };
    if let Some(v) = obj.get("issuedDeviceGrants")
        && !is_string_record(v)
    {
        return false;
    }
    if let Some(v) = obj.get("issuedDmGrants")
        && !is_string_record(v)
    {
        return false;
    }
    if let Some(v) = obj.get("ledgerWriter")
        && v.as_str().is_none()
    {
        return false;
    }
    if let Some(v) = obj.get("displayName")
        && v.as_str().is_none()
    {
        return false;
    }
    true
}

/// Directory storing `user-identity.json` and shared account files.
///
/// # Errors
///
/// Returns an error if the configured data directory is not absolute.
pub fn user_identity_dir(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
) -> Result<String, String> {
    resolve_data_dir(host, options.and_then(|o| o.dir.as_deref()), None)
}

/// Path to `user-identity.json` for `options`.
///
/// # Errors
///
/// Returns an error if the configured data directory is not absolute.
pub fn user_identity_file(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
) -> Result<String, String> {
    let dir = user_identity_dir(host, options)?;
    Ok(join_path(host.path_style(), &dir, "user-identity.json"))
}

fn read_stored_user_identity(
    host: &dyn Host,
    file: &str,
) -> Result<Option<OrderedJsonObject>, IssuerIdentityError> {
    read_issuer_record(host, file, &mut is_stored_user_identity)
}

fn require_stored_user_identity(
    host: &dyn Host,
    file: &str,
) -> Result<OrderedJsonObject, UserIdentityError> {
    read_stored_user_identity(host, file)?.ok_or_else(|| {
        UserIdentityError::Other(format!(
            "no user identity persisted yet; call loadOrCreateUserIdentity first ({file})"
        ))
    })
}

/// Loads or creates the user-principal identity at `user-identity.json`.
///
/// # Errors
///
/// Refuses existing unusable files or host failures.
pub fn load_or_create_user_identity(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
) -> Result<PeerIdentity, UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    Ok(load_or_create_issuer_identity(
        host,
        &file,
        &mut is_stored_user_identity,
    )?)
}

/// Fast-path read of `ledgerWriter`; returns `Ok(None)` if not yet generated.
///
/// # Errors
///
/// Fails if no user identity exists yet or the record file is unusable.
pub fn read_existing_ledger_writer_nonce(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
) -> Result<Option<Vec<u8>>, UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let stored = require_stored_user_identity(host, &file)?;
    Ok(stored.get_str("ledgerWriter").map(base64_decode_lenient))
}

/// Read-modify-write under write lock to persist `nonce` if still absent.
///
/// # Errors
///
/// Fails if no user identity exists yet or the record file is unusable.
pub fn apply_ledger_writer_nonce(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    nonce: &[u8],
) -> Result<Vec<u8>, UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let mut stored = require_stored_user_identity(host, &file)?;
    if let Some(existing) = stored.get_str("ledgerWriter") {
        return Ok(base64_decode_lenient(existing));
    }
    let copied = nonce.to_vec();
    stored.set(
        "ledgerWriter",
        OrderedJsonValue::String(base64_encode(&copied)),
    );
    write_issuer_record(host, &file, &stored)?;
    Ok(copied)
}

/// Synchronous wrapper for loading or generating the persisted ledger writer nonce.
///
/// # Errors
///
/// Propagates missing user identity, unusable files, lock timeouts, and I/O errors.
pub fn load_or_create_ledger_writer_nonce_sync(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    mut generate: impl FnMut() -> Vec<u8>,
) -> Result<Vec<u8>, UserIdentityError> {
    if let Some(existing) = read_existing_ledger_writer_nonce(host, options)? {
        return Ok(existing);
    }
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let generated = generate();
    match with_write_lock(host, &file, || {
        apply_ledger_writer_nonce(host, options, &generated)
    }) {
        Ok(nonce) => Ok(nonce),
        Err(WithWriteLockError::Timeout(e)) => Err(UserIdentityError::Issuer(
            IssuerIdentityError::WriteLockTimeout(e),
        )),
        Err(WithWriteLockError::Host(e)) => Err(UserIdentityError::Other(e.message)),
        Err(WithWriteLockError::Action(e)) => Err(e),
    }
}

/// Reads legacy pre-ledger grants awaiting migration from `user-identity.json`.
///
/// # Errors
///
/// Fails if no user identity exists yet or the record file is unusable.
pub fn read_legacy_issued_grants(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
) -> Result<Vec<LegacyIssuedGrant>, UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let stored = require_stored_user_identity(host, &file)?;
    let mut out = Vec::new();
    for (field, kind) in [
        ("issuedDeviceGrants", LegacyGrantKind::Device),
        ("issuedDmGrants", LegacyGrantKind::Dm),
    ] {
        if let Some(obj) = stored.get(field).and_then(OrderedJsonValue::as_object) {
            for (subject, val) in obj.entries() {
                if let Some(encoded) = val.as_str() {
                    out.push(LegacyIssuedGrant {
                        kind,
                        subject: subject.clone(),
                        token_id: base64_decode_lenient(encoded),
                    });
                }
            }
        }
    }
    Ok(out)
}

fn without_migrated(
    record: Option<OrderedJsonValue>,
    kind: LegacyGrantKind,
    migrated: &[LegacyIssuedGrant],
) -> Option<OrderedJsonObject> {
    let obj = record?.as_object()?.clone();
    let done: HashSet<String> = migrated
        .iter()
        .filter(|g| g.kind == kind)
        .map(|g| format!("{}:{}", g.subject, base64_encode(&g.token_id)))
        .collect();
    let mut remaining = OrderedJsonObject::new();
    for (subject, val) in obj.entries() {
        if let Some(encoded) = val.as_str()
            && !done.contains(&format!("{subject}:{encoded}"))
        {
            remaining.set(
                subject.clone(),
                OrderedJsonValue::String(encoded.to_owned()),
            );
        }
    }
    if remaining.is_empty() {
        None
    } else {
        Some(remaining)
    }
}

/// Lock-inner step removing migrated legacy grants from `user-identity.json`.
///
/// # Errors
///
/// Fails if no user identity exists yet or the file is unusable.
pub fn apply_clear_legacy_issued_grants(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    migrated: &[LegacyIssuedGrant],
) -> Result<(), UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let mut stored = require_stored_user_identity(host, &file)?;
    let old_device = stored.remove("issuedDeviceGrants");
    let old_dm = stored.remove("issuedDmGrants");
    if let Some(device) = without_migrated(old_device, LegacyGrantKind::Device, migrated) {
        stored.set("issuedDeviceGrants", OrderedJsonValue::Object(device));
    }
    if let Some(dm) = without_migrated(old_dm, LegacyGrantKind::Dm, migrated) {
        stored.set("issuedDmGrants", OrderedJsonValue::Object(dm));
    }
    write_issuer_record(host, &file, &stored)?;
    Ok(())
}

/// Synchronous wrapper for [`apply_clear_legacy_issued_grants`].
///
/// # Errors
///
/// Propagates lock timeout, missing user identity, or host I/O errors.
pub fn clear_legacy_issued_grants_sync(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    migrated: &[LegacyIssuedGrant],
) -> Result<(), UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    match with_write_lock(host, &file, || {
        apply_clear_legacy_issued_grants(host, options, migrated)
    }) {
        Ok(()) => Ok(()),
        Err(WithWriteLockError::Timeout(e)) => Err(UserIdentityError::Issuer(
            IssuerIdentityError::WriteLockTimeout(e),
        )),
        Err(WithWriteLockError::Host(e)) => Err(UserIdentityError::Other(e.message)),
        Err(WithWriteLockError::Action(e)) => Err(e),
    }
}

/// Reads `displayName` from `user-identity.json` (`None` if absent or file missing).
///
/// # Errors
///
/// Refuses invalid data directories or unusable files.
pub fn load_user_display_name(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
) -> Result<Option<String>, UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let stored = read_stored_user_identity(host, &file)?;
    Ok(stored.and_then(|s| s.get_str("displayName").map(str::to_owned)))
}

/// Lock-inner step setting or clearing `displayName` in `user-identity.json`.
///
/// # Errors
///
/// Fails if no user identity exists yet or the record file is unusable.
pub fn apply_save_user_display_name(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    display_name: Option<&str>,
) -> Result<(), UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let mut stored = require_stored_user_identity(host, &file)?;
    match display_name {
        Some(name) => stored.set("displayName", OrderedJsonValue::String(name.to_owned())),
        None => {
            let _ = stored.remove("displayName");
        }
    }
    write_issuer_record(host, &file, &stored)?;
    Ok(())
}

/// Synchronous wrapper for [`apply_save_user_display_name`].
///
/// # Errors
///
/// Propagates lock timeout, missing identity, or I/O errors.
pub fn save_user_display_name_sync(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    display_name: Option<&str>,
) -> Result<(), UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    match with_write_lock(host, &file, || {
        apply_save_user_display_name(host, options, display_name)
    }) {
        Ok(()) => Ok(()),
        Err(WithWriteLockError::Timeout(e)) => Err(UserIdentityError::Issuer(
            IssuerIdentityError::WriteLockTimeout(e),
        )),
        Err(WithWriteLockError::Host(e)) => Err(UserIdentityError::Other(e.message)),
        Err(WithWriteLockError::Action(e)) => Err(e),
    }
}

/// Reads exportable [`AccountContents`] (`privateKey` + optional `displayName`).
///
/// # Errors
///
/// Fails if no user identity exists yet or the record file is unusable.
pub fn read_account_contents(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
) -> Result<AccountContents, UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let stored = require_stored_user_identity(host, &file)?;
    let private_key = stored
        .get_str("privateKey")
        .ok_or_else(|| UserIdentityError::Other("missing privateKey".to_owned()))?
        .to_owned();
    let display_name = stored.get_str("displayName").map(str::to_owned);
    Ok(AccountContents {
        private_key,
        display_name,
    })
}

/// Set-aside path where a replaced account record is saved on import.
///
/// # Errors
///
/// Returns an error if the configured data directory is not absolute.
pub fn replaced_user_identity_file(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    replaced: &PeerIdentity,
) -> Result<String, String> {
    let dir = user_identity_dir(host, options)?;
    let name = format!(
        "user-identity.replaced-{}.json",
        hex_encode_lower(&replaced.device_id)
    );
    Ok(join_path(host.path_style(), &dir, &name))
}

fn set_aside(
    host: &dyn Host,
    replaced_file: &str,
    record: &OrderedJsonObject,
    current_file: &str,
) -> Result<(), UserIdentityError> {
    let earlier = read_stored_user_identity(host, replaced_file)?;
    if let Some(earlier_obj) = earlier
        && earlier_obj.get_str("privateKey") != record.get_str("privateKey")
    {
        return Err(UserIdentityError::Comms(CommsError::new(
            format!(
                "Cannot set aside the account in {current_file}: {replaced_file} already exists and holds a different key. Move one of them away and import again."
            ),
            ACCOUNT_SET_ASIDE_CONFLICT,
        )));
    }
    write_issuer_record(host, replaced_file, record)?;
    Ok(())
}

/// Prepares directory and certifies the imported private key prior to acquiring the write lock.
///
/// # Errors
///
/// Fails if `dir` is invalid, directory creation fails, or `contents.private_key` is invalid.
pub fn prepare_import_account_key(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    contents: &AccountContents,
) -> Result<PeerIdentity, UserIdentityError> {
    let dir = user_identity_dir(host, options).map_err(UserIdentityError::Other)?;
    host.mkdir_p(&dir, Some(IDENTITY_DIR_MODE))?;
    certify_key_pair(host, &contents.private_key).map_err(|e| UserIdentityError::Other(e.message))
}

/// Lock-inner step completing [`prepare_import_account_key`].
///
/// # Errors
///
/// Propagates [`ACCOUNT_SET_ASIDE_CONFLICT`], unusable existing files, or host write failures.
pub fn apply_import_account_key(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    contents: &AccountContents,
    imported: &PeerIdentity,
) -> Result<ImportAccountResult, UserIdentityError> {
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    let with_name = |mut rec: OrderedJsonObject| {
        if let Some(ref name) = contents.display_name {
            rec.set("displayName", OrderedJsonValue::String(name.clone()));
        }
        rec
    };

    let Some(existing) = read_stored_user_identity(host, &file)? else {
        let rec = with_name(issuer_key_record(host, imported));
        write_issuer_record(host, &file, &rec)?;
        return Ok(ImportAccountResult {
            identity: imported.clone(),
            replaced_file: None,
        });
    };

    let current = issuer_peer_identity(&existing).map_err(UserIdentityError::Other)?;
    if current.device_id == imported.device_id {
        if contents.display_name.is_some() {
            let updated = with_name(existing);
            write_issuer_record(host, &file, &updated)?;
        }
        return Ok(ImportAccountResult {
            identity: current,
            replaced_file: None,
        });
    }

    let replaced_file =
        replaced_user_identity_file(host, options, &current).map_err(UserIdentityError::Other)?;
    set_aside(host, &replaced_file, &existing, &file)?;

    let mut next = issuer_key_record(host, imported);
    if let Some(writer) = existing.get_str("ledgerWriter") {
        next.set("ledgerWriter", OrderedJsonValue::String(writer.to_owned()));
    }
    let next = with_name(next);
    write_issuer_record(host, &file, &next)?;
    Ok(ImportAccountResult {
        identity: imported.clone(),
        replaced_file: Some(replaced_file),
    })
}

/// Synchronous wrapper for importing an account key onto this machine.
///
/// # Errors
///
/// Propagates certification failures, lock timeouts, set-aside conflicts, or I/O errors.
pub fn import_account_key_sync(
    host: &dyn Host,
    options: Option<&UserIdentityOptions>,
    contents: &AccountContents,
) -> Result<ImportAccountResult, UserIdentityError> {
    let imported = prepare_import_account_key(host, options, contents)?;
    let file = user_identity_file(host, options).map_err(UserIdentityError::Other)?;
    match with_write_lock(host, &file, || {
        apply_import_account_key(host, options, contents, &imported)
    }) {
        Ok(res) => Ok(res),
        Err(WithWriteLockError::Timeout(e)) => Err(UserIdentityError::Issuer(
            IssuerIdentityError::WriteLockTimeout(e),
        )),
        Err(WithWriteLockError::Host(e)) => Err(UserIdentityError::Other(e.message)),
        Err(WithWriteLockError::Action(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;
    use crate::identity::generate_identity;

    #[test]
    fn legacy_grants_display_name_nonce_and_import_conflict() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let opts = UserIdentityOptions {
            dir: Some("/acc".to_owned()),
        };
        let first = load_or_create_user_identity(&host, Some(&opts)).unwrap();
        let nonce =
            load_or_create_ledger_writer_nonce_sync(&host, Some(&opts), || vec![9, 8, 7]).unwrap();
        assert_eq!(nonce, vec![9, 8, 7]);
        save_user_display_name_sync(&host, Some(&opts), Some("work account")).unwrap();
        assert_eq!(
            load_user_display_name(&host, Some(&opts))
                .unwrap()
                .as_deref(),
            Some("work account")
        );

        // Inject legacy grants and clear partially.
        let file = user_identity_file(&host, Some(&opts)).unwrap();
        let mut raw_obj = read_stored_user_identity(&host, &file).unwrap().unwrap();
        let mut dg = OrderedJsonObject::new();
        dg.set("dev-a", OrderedJsonValue::String(base64_encode(&[1, 2])));
        dg.set("dev-b", OrderedJsonValue::String(base64_encode(&[3, 4])));
        let mut dmg = OrderedJsonObject::new();
        dmg.set("peer-a", OrderedJsonValue::String(base64_encode(&[5, 6])));
        raw_obj.set("issuedDeviceGrants", OrderedJsonValue::Object(dg));
        raw_obj.set("issuedDmGrants", OrderedJsonValue::Object(dmg));
        write_issuer_record(&host, &file, &raw_obj).unwrap();

        let grants = read_legacy_issued_grants(&host, Some(&opts)).unwrap();
        assert_eq!(grants.len(), 3);
        let to_clear: Vec<_> = grants
            .into_iter()
            .filter(|g| g.subject != "dev-b")
            .collect();
        clear_legacy_issued_grants_sync(&host, Some(&opts), &to_clear).unwrap();
        let left = read_legacy_issued_grants(&host, Some(&opts)).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].subject, "dev-b");

        // Prepare conflict in replaced file before importing a second key.
        let other_host = MemoryHost::new("/home/u2", "host-b", 2);
        let mut discard = [0u8; 64];
        other_host.fill_random(&mut discard).unwrap();
        let second = generate_identity(&other_host).unwrap();
        let third = generate_identity(&other_host).unwrap();
        let set_aside_path = replaced_user_identity_file(&host, Some(&opts), &first).unwrap();
        let bogus_rec = issuer_key_record(&host, &third);
        write_issuer_record(&host, &set_aside_path, &bogus_rec).unwrap();

        let err = import_account_key_sync(
            &host,
            Some(&opts),
            &AccountContents {
                private_key: second.private_key.clone(),
                display_name: None,
            },
        )
        .unwrap_err();
        let UserIdentityError::Comms(ce) = err else {
            panic!("expected CommsError, got {err:?}");
        };
        assert_eq!(ce.code, ACCOUNT_SET_ASIDE_CONFLICT);
    }
}
