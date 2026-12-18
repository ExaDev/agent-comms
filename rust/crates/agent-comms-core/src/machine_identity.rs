//! Persistent machine identity (`machine-identity.json`) shared by all bridges on the account.

use crate::data_directory::resolve_data_dir;
use crate::host::{Host, join_path};
use crate::identity::PeerIdentity;
use crate::issuer_identity_file::{
    IssuerIdentityError, is_stored_issuer_key, load_or_create_issuer_identity, read_issuer_record,
    write_issuer_record,
};
use crate::ordered_json::OrderedJsonValue;
use crate::pid_lock_file::{WithWriteLockError, with_write_lock};

/// Options selecting where `machine-identity.json` lives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineIdentityOptions {
    pub dir: Option<String>,
}

/// Validates a parsed `machine-identity.json` value.
#[must_use]
pub fn is_stored_machine_identity(value: &OrderedJsonValue) -> bool {
    if !is_stored_issuer_key(value) {
        return false;
    }
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.get("displayName").is_none_or(|v| v.as_str().is_some())
}

/// Path to `machine-identity.json` for `options`.
///
/// # Errors
///
/// Returns an error if the configured data directory is not absolute.
pub fn machine_identity_file(
    host: &dyn Host,
    options: Option<&MachineIdentityOptions>,
) -> Result<String, String> {
    let dir = resolve_data_dir(host, options.and_then(|o| o.dir.as_deref()), None)?;
    Ok(join_path(host.path_style(), &dir, "machine-identity.json"))
}

/// Loads or creates the persistent machine identity for this host.
///
/// # Errors
///
/// Refuses existing unusable files or host failures.
pub fn load_or_create_machine_identity(
    host: &dyn Host,
    options: Option<&MachineIdentityOptions>,
) -> Result<PeerIdentity, IssuerIdentityError> {
    let file = machine_identity_file(host, options).map_err(IssuerIdentityError::Other)?;
    load_or_create_issuer_identity(host, &file, &mut is_stored_machine_identity)
}

/// Reads the machine's asserted `displayName`, if present.
///
/// # Errors
///
/// Refuses existing unusable files or invalid directories.
pub fn load_machine_display_name(
    host: &dyn Host,
    options: Option<&MachineIdentityOptions>,
) -> Result<Option<String>, IssuerIdentityError> {
    let file = machine_identity_file(host, options).map_err(IssuerIdentityError::Other)?;
    let stored = read_issuer_record(host, &file, &mut is_stored_machine_identity)?;
    Ok(stored.and_then(|s| s.get_str("displayName").map(str::to_owned)))
}

/// Lock-inner step setting or clearing `displayName` inside `machine-identity.json`.
///
/// # Errors
///
/// Fails if no machine identity exists yet or the record is unusable.
pub fn apply_save_machine_display_name(
    host: &dyn Host,
    options: Option<&MachineIdentityOptions>,
    display_name: Option<&str>,
) -> Result<(), IssuerIdentityError> {
    let file = machine_identity_file(host, options).map_err(IssuerIdentityError::Other)?;
    let Some(mut stored) = read_issuer_record(host, &file, &mut is_stored_machine_identity)? else {
        return Err(IssuerIdentityError::Other(format!(
            "no machine identity persisted yet; call loadOrCreateMachineIdentity first ({file})"
        )));
    };
    match display_name {
        Some(name) => stored.set("displayName", OrderedJsonValue::String(name.to_owned())),
        None => {
            let _ = stored.remove("displayName");
        }
    }
    write_issuer_record(host, &file, &stored)?;
    Ok(())
}

/// Synchronous wrapper for [`apply_save_machine_display_name`].
///
/// # Errors
///
/// Propagates lock timeout, missing machine identity, or I/O errors.
pub fn save_machine_display_name_sync(
    host: &dyn Host,
    options: Option<&MachineIdentityOptions>,
    display_name: Option<&str>,
) -> Result<(), IssuerIdentityError> {
    let file = machine_identity_file(host, options).map_err(IssuerIdentityError::Other)?;
    match with_write_lock(host, &file, || {
        apply_save_machine_display_name(host, options, display_name)
    }) {
        Ok(()) => Ok(()),
        Err(WithWriteLockError::Timeout(e)) => Err(IssuerIdentityError::WriteLockTimeout(e)),
        Err(WithWriteLockError::Host(e)) => Err(IssuerIdentityError::Other(e.message)),
        Err(WithWriteLockError::Action(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn machine_identity_and_display_name_roundtrip() {
        let host = MemoryHost::default();
        let opts = MachineIdentityOptions {
            dir: Some("/m".to_owned()),
        };
        let early =
            save_machine_display_name_sync(&host, Some(&opts), Some("too early")).unwrap_err();
        assert!(
            early
                .to_string()
                .contains("no machine identity persisted yet")
        );

        let id = load_or_create_machine_identity(&host, Some(&opts)).unwrap();
        assert_eq!(load_machine_display_name(&host, Some(&opts)).unwrap(), None);

        save_machine_display_name_sync(&host, Some(&opts), Some("laptop")).unwrap();
        assert_eq!(
            load_machine_display_name(&host, Some(&opts))
                .unwrap()
                .as_deref(),
            Some("laptop")
        );
        save_machine_display_name_sync(&host, Some(&opts), None).unwrap();
        assert_eq!(load_machine_display_name(&host, Some(&opts)).unwrap(), None);
        assert_eq!(
            load_or_create_machine_identity(&host, Some(&opts))
                .unwrap()
                .device_id,
            id.device_id
        );
    }
}
