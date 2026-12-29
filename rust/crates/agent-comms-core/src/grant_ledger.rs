//! Abstract grant-ledger port used by device-membership and DM send delegation
//! without coupling to the replicated ledger implementation (#509).

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use async_trait::async_trait;
use wire_mesh_kernel::wire::management::RevocationEntry;

/// Category of capability grant recorded in an account's grant ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GrantKind {
    Device,
    Dm,
}

impl GrantKind {
    /// Wire/storage discriminator matching the TypeScript literal union `"device" | "dm"`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Dm => "dm",
        }
    }
}

/// One still-outstanding grant returned by [`GrantLedger::outstanding_grants_checked`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutstandingGrant {
    pub token_id: Vec<u8>,
}

/// Result of checking outstanding grants for a subject, together with the count of
/// unreadable ledger entries encountered along the way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckedOutstandingGrants {
    pub grants: Vec<OutstandingGrant>,
    pub unreadable: usize,
}

/// Error returned by a [`GrantLedger`] implementation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantLedgerError(pub String);

impl fmt::Display for GrantLedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GrantLedgerError {}

/// Replicated account grant ledger interface used by `device_membership` and
/// `dm_send_delegation` (#502). Implemented over disk-backed replicated logs in #509.
#[async_trait]
pub trait GrantLedger: Send + Sync {
    async fn record_grant(
        &self,
        kind: GrantKind,
        subject: &str,
        token_id: &[u8],
    ) -> Result<(), GrantLedgerError>;

    async fn outstanding_grants_checked(
        &self,
        kind: GrantKind,
        subject: &str,
    ) -> Result<CheckedOutstandingGrants, GrantLedgerError>;

    async fn record_revocation(
        &self,
        kind: GrantKind,
        subject: &str,
        token_id: &[u8],
        entry: &RevocationEntry,
    ) -> Result<(), GrantLedgerError>;
}

/// In-memory [`GrantLedger`] implementation useful for unit testing and ephemeral ledgers.
#[derive(Debug, Default)]
pub struct MemoryGrantLedger {
    inner: Mutex<MemoryGrantLedgerState>,
}

#[derive(Debug, Default)]
struct MemoryGrantLedgerState {
    grants: HashMap<(GrantKind, String), Vec<Vec<u8>>>,
    unreadable: usize,
}

impl MemoryGrantLedger {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures a synthetic unreadable-entry count for tests checking incomplete revocation
    /// reporting.
    pub fn set_unreadable(&self, count: usize) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.unreadable = count;
        }
    }
}

#[async_trait]
impl GrantLedger for MemoryGrantLedger {
    async fn record_grant(
        &self,
        kind: GrantKind,
        subject: &str,
        token_id: &[u8],
    ) -> Result<(), GrantLedgerError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| GrantLedgerError(format!("ledger mutex poisoned: {e}")))?;
        guard
            .grants
            .entry((kind, subject.to_owned()))
            .or_default()
            .push(token_id.to_vec());
        Ok(())
    }

    async fn outstanding_grants_checked(
        &self,
        kind: GrantKind,
        subject: &str,
    ) -> Result<CheckedOutstandingGrants, GrantLedgerError> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| GrantLedgerError(format!("ledger mutex poisoned: {e}")))?;
        let grants = guard
            .grants
            .get(&(kind, subject.to_owned()))
            .map(|ids| {
                ids.iter()
                    .map(|id| OutstandingGrant {
                        token_id: id.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(CheckedOutstandingGrants {
            grants,
            unreadable: guard.unreadable,
        })
    }

    async fn record_revocation(
        &self,
        kind: GrantKind,
        subject: &str,
        token_id: &[u8],
        _entry: &RevocationEntry,
    ) -> Result<(), GrantLedgerError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| GrantLedgerError(format!("ledger mutex poisoned: {e}")))?;
        if let Some(list) = guard.grants.get_mut(&(kind, subject.to_owned())) {
            list.retain(|id| id.as_slice() != token_id);
        }
        Ok(())
    }
}
