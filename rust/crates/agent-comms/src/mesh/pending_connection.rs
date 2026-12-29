//! Pending `connect_request` quarantine bookkeeping so an unapproved inbound
//! session is held open until accepted, rejected, timed out, disconnected, or shut down.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use wire_mesh_kernel::domain::Session;
use wire_mesh_kernel::wire::management::ManageOutcome;

pub(crate) struct PendingConnectionEntry {
    pub session_id: u64,
    pub session: Arc<Session>,
    pub machine_local: bool,
    pub reply_tx: oneshot::Sender<(ManageOutcome, bool)>,
    pub timeout_abort: Option<AbortHandle>,
}

/// Map of `connection_id` (peer device hex) to held inbound `connect_request` responder state.
#[derive(Default)]
pub(crate) struct PendingConnections {
    entries: HashMap<String, PendingConnectionEntry>,
}

impl PendingConnections {
    pub fn insert(
        &mut self,
        connection_id: String,
        entry: PendingConnectionEntry,
    ) -> Option<PendingConnectionEntry> {
        self.entries.insert(connection_id, entry)
    }

    pub fn remove(&mut self, connection_id: &str) -> Option<PendingConnectionEntry> {
        let mut removed = self.entries.remove(connection_id)?;
        if let Some(abort) = removed.timeout_abort.take() {
            abort.abort();
        }
        Some(removed)
    }

    pub fn remove_if_session(
        &mut self,
        connection_id: &str,
        session_id: u64,
    ) -> Option<PendingConnectionEntry> {
        if self
            .entries
            .get(connection_id)
            .is_some_and(|e| e.session_id == session_id)
        {
            self.remove(connection_id)
        } else {
            None
        }
    }

    pub fn set_timeout_abort(&mut self, connection_id: &str, abort: AbortHandle) {
        if let Some(entry) = self.entries.get_mut(connection_id) {
            if let Some(prev) = entry.timeout_abort.replace(abort) {
                prev.abort();
            }
        } else {
            abort.abort();
        }
    }

    pub fn cancel_timeout(&mut self, connection_id: &str) {
        if let Some(entry) = self.entries.get_mut(connection_id)
            && let Some(abort) = entry.timeout_abort.take()
        {
            abort.abort();
        }
    }
}
