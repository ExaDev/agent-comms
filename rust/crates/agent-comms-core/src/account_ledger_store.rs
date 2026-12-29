//! Account ledger directory layout and legacy `user-identity.json` grant migration (`#344`, `#509`).

use wire_mesh_kernel::domain::room_path::bytes_to_hex;

use crate::account_ledger::{AccountLedger, AccountLedgerError};
use crate::grant_ledger::GrantKind;
use crate::host::{Host, join_path};
use crate::user_identity::{
    LegacyGrantKind, LegacyIssuedGrant, UserIdentityOptions, clear_legacy_issued_grants_sync,
    read_legacy_issued_grants, user_identity_dir,
};

/// Returns the account-specific ledger storage directory beside `user-identity.json`:
/// `<userIdentityDir>/account-ledger-<principalDeviceIdHex>`.
///
/// # Errors
///
/// Returns an error message if resolving the user-identity directory fails.
pub fn account_ledger_dir(
    host: &dyn Host,
    user_identity_options: Option<&UserIdentityOptions>,
    principal_device_id: &[u8],
) -> Result<String, String> {
    let base = user_identity_dir(host, user_identity_options)?;
    Ok(join_path(
        host.path_style(),
        &base,
        &format!("account-ledger-{}", bytes_to_hex(principal_device_id)),
    ))
}

/// Returns the cross-process lock file path `<ledgerDir>.lock`.
#[must_use]
pub fn account_ledger_lock_file(ledger_dir: &str) -> String {
    format!("{ledger_dir}.lock")
}

/// Error raised while migrating legacy grants into an opened [`AccountLedger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerMigrationError(pub String);

impl std::fmt::Display for LedgerMigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LedgerMigrationError {}

impl From<AccountLedgerError> for LedgerMigrationError {
    fn from(err: AccountLedgerError) -> Self {
        Self(err.0)
    }
}

/// Migrates any legacy `issuedDeviceGrants` / `issuedDmGrants` in `user-identity.json` into
/// `ledger`, clearing them from `user-identity.json` only after the ledger append succeeds.
///
/// # Errors
///
/// Returns [`LedgerMigrationError`] if reading, appending, or clearing legacy grants fails.
pub async fn migrate_legacy_issued_grants(
    host: &dyn Host,
    user_identity_options: Option<&UserIdentityOptions>,
    ledger: &AccountLedger,
) -> Result<usize, LedgerMigrationError> {
    let legacy: Vec<LegacyIssuedGrant> = read_legacy_issued_grants(host, user_identity_options)
        .map_err(|e| LedgerMigrationError(e.to_string()))?;
    if legacy.is_empty() {
        return Ok(0);
    }
    let converted: Vec<(GrantKind, String, Vec<u8>)> = legacy
        .iter()
        .map(|entry| {
            let kind = match entry.kind {
                LegacyGrantKind::Device => GrantKind::Device,
                LegacyGrantKind::Dm => GrantKind::Dm,
            };
            (kind, entry.subject.clone(), entry.token_id.clone())
        })
        .collect();
    ledger.record_grants(&converted).await?;
    clear_legacy_issued_grants_sync(host, user_identity_options, &legacy)
        .map_err(|e| LedgerMigrationError(e.to_string()))?;
    Ok(legacy.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_ledger::{InProcessLedgerLock, LedgerHost};
    use crate::account_ledger_crypto::generate_writer_nonce;
    use crate::grant_ledger::GrantLedger as _;
    use crate::host::MemoryHost;
    use crate::user_identity::load_or_create_user_identity;
    use crate::wire_mesh_bridge::{FixedClock, block_on_ready};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use wire_mesh_kernel::adapters::MemoryStorage;

    struct CounterHost(AtomicU64);
    impl LedgerHost for CounterHost {
        fn fill_random(&self, dest: &mut [u8]) -> Result<(), String> {
            for b in dest {
                *b = (self.0.fetch_add(1, Ordering::Relaxed) & 0xff) as u8;
            }
            Ok(())
        }
        fn log_stderr(&self, _message: &str) {}
    }

    #[test]
    fn derives_account_scoped_dir_and_migrates_legacy_grants_once() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let opts = UserIdentityOptions {
            dir: Some("/scratch/user".to_owned()),
        };
        let identity = load_or_create_user_identity(&host, Some(&opts)).unwrap();
        let dir = account_ledger_dir(&host, Some(&opts), &identity.device_id).unwrap();
        assert_eq!(
            dir,
            format!(
                "/scratch/user/account-ledger-{}",
                bytes_to_hex(&identity.device_id)
            )
        );
        assert_eq!(account_ledger_lock_file(&dir), format!("{dir}.lock"));

        // Inject legacy grants into user-identity.json.
        let id_file = "/scratch/user/user-identity.json";
        let raw = host.read_text(id_file).unwrap();
        let mut parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        parsed.as_object_mut().unwrap().insert(
            "issuedDeviceGrants".to_owned(),
            serde_json::json!({ "dev-a": "AQE=" }),
        );
        host.write_text(id_file, &serde_json::to_string(&parsed).unwrap(), None)
            .unwrap();

        let nonce = generate_writer_nonce(&host).unwrap();
        let storage = Arc::new(MemoryStorage::new());
        let ledger_host = Arc::new(CounterHost(AtomicU64::new(1)));
        let ledger = AccountLedger::new(
            &identity.private_key,
            &nonce,
            storage,
            Arc::new(InProcessLedgerLock::new()),
            Arc::new(FixedClock(100)),
            ledger_host,
            None,
        )
        .unwrap();

        assert_eq!(
            block_on_ready(migrate_legacy_issued_grants(&host, Some(&opts), &ledger))
                .unwrap()
                .unwrap(),
            1
        );
        assert!(
            read_legacy_issued_grants(&host, Some(&opts))
                .unwrap()
                .is_empty()
        );
        let dev = block_on_ready(ledger.outstanding_grants_checked(GrantKind::Device, "dev-a"))
            .unwrap()
            .unwrap();
        assert_eq!(dev.grants.len(), 1);
        assert_eq!(dev.grants[0].token_id, vec![1, 1]);

        // Second migration is a no-op.
        assert_eq!(
            block_on_ready(migrate_legacy_issued_grants(&host, Some(&opts), &ledger))
                .unwrap()
                .unwrap(),
            0
        );
    }
}
