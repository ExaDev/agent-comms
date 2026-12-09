//! Core/data frame connection tracking and routing state machine (`#509`).
//!
//! Keeps connection/session admission and fallback handover in pure Rust state so ending one
//! session of a peer either hands the peer's active slot to the latest remaining live session or
//! releases the connection reference cleanly for disposal/GC.

use std::collections::{HashMap, HashSet};

/// Maximum entries included in a single `data-entries` response.
pub const DATA_ENTRIES_RESPONSE_LIMIT: u64 = 100;

/// Routing decision for a direct `core/data` or generic mesh frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectRouteDecision {
    Drop,
    AccountLedger,
    DataStorage,
}

/// Transport path selected to send a `data-request` to a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestRoute {
    Direct,
    Hub,
}

/// Decides how an incoming frame on an already-admitted connection should be routed.
#[must_use]
pub const fn decide_direct_data_route(
    has_peer_session: bool,
    is_data_frame: bool,
    ledger_owns_log: bool,
    has_data_storage: bool,
) -> DirectRouteDecision {
    if !has_peer_session {
        return DirectRouteDecision::Drop;
    }
    if is_data_frame && ledger_owns_log {
        return DirectRouteDecision::AccountLedger;
    }
    if has_data_storage {
        return DirectRouteDecision::DataStorage;
    }
    DirectRouteDecision::Drop
}

/// Returns whether a relayed `core/data` frame should be processed by the account ledger.
#[must_use]
pub const fn decide_relayed_data_route(
    has_account: bool,
    has_hub: bool,
    ledger_owns_log: bool,
) -> bool {
    has_account && has_hub && ledger_owns_log
}

/// Returns whether an account-ledger offer round reached at least one account peer.
#[must_use]
pub const fn ledger_offer_round_reached(
    sent_count: usize,
    frame_count: usize,
    device_count: usize,
) -> bool {
    sent_count > 0 || (frame_count == 0 && device_count > 0)
}

/// Plans whether a `data-request` to `source` goes directly or via the relay hub.
///
/// # Errors
///
/// Returns an error message when neither a direct live session nor a hub channel is available.
pub fn plan_request_from(
    has_direct_connection: bool,
    has_peer_session: bool,
    has_hub: bool,
    source: &str,
) -> Result<RequestRoute, String> {
    if has_direct_connection && has_peer_session {
        return Ok(RequestRoute::Direct);
    }
    if has_hub {
        return Ok(RequestRoute::Hub);
    }
    Err(format!("no route to {source} to ask it for ledger entries"))
}

/// Exact error message thrown when sending on a peer without a recorded connection.
#[must_use]
pub fn no_live_connection_error(peer_device_hex: &str) -> String {
    format!("WireMeshTransport: no live connection for peer {peer_device_hex}")
}

/// Stateful registry mapping admitted connections, live sessions per peer, and active send
/// connections per peer.
#[derive(Clone, Debug, Default)]
pub struct DataConnectionRegistry {
    admitted: HashSet<u64>,
    connections_by_session: HashMap<u64, u64>,
    sessions_by_peer: Vec<(String, Vec<u64>)>,
    connections_by_peer: Vec<(String, u64)>,
}

impl DataConnectionRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `conn_id` as open or opening so incoming frames may record it.
    pub fn admit_connection(&mut self, conn_id: u64) {
        self.admitted.insert(conn_id);
    }

    /// Removes `conn_id` from admitted connections and clears any peer entries pointing at it
    /// (used when a session fails to open before binding). Returns `true` if `conn_id` has no
    /// remaining session references and may be released by the host.
    pub fn forget_connection(&mut self, conn_id: u64) -> bool {
        self.admitted.remove(&conn_id);
        self.connections_by_peer.retain(|(_, cid)| *cid != conn_id);
        !self.is_conn_in_use(conn_id)
    }

    /// Records `session_id` running over `conn_id`, admitting `conn_id` and registering the
    /// session under `peer_hex` if present.
    pub fn bind(&mut self, session_id: u64, conn_id: u64, peer_hex: Option<&str>) {
        self.connections_by_session.insert(session_id, conn_id);
        self.admitted.insert(conn_id);
        let Some(hex) = peer_hex else {
            return;
        };
        if let Some((_, list)) = self.sessions_by_peer.iter_mut().find(|(p, _)| p == hex) {
            if !list.contains(&session_id) {
                list.push(session_id);
            }
        } else {
            self.sessions_by_peer
                .push((hex.to_owned(), vec![session_id]));
        }
    }

    /// Releases `session_id` for `peer_hex`. Hands the active peer slot to the peer's latest
    /// remaining open session if `connections_by_peer[peer_hex]` was `session_id`'s connection;
    /// otherwise drops the peer's active connection entry. Returns `Some(conn_id)` when the
    /// session's connection is no longer referenced anywhere so callers can dispose it.
    pub fn release(&mut self, session_id: u64, peer_hex: &str) -> Option<u64> {
        let conn_id = self.connections_by_session.remove(&session_id);
        if let Some(cid) = conn_id {
            self.admitted.remove(&cid);
        }

        let mut latest_session: Option<u64> = None;
        if let Some(pos) = self
            .sessions_by_peer
            .iter()
            .position(|(p, _)| p == peer_hex)
        {
            self.sessions_by_peer[pos].1.retain(|&s| s != session_id);
            if self.sessions_by_peer[pos].1.is_empty() {
                self.sessions_by_peer.remove(pos);
            } else {
                latest_session = self.sessions_by_peer[pos].1.last().copied();
            }
        }

        if let Some(cid) = conn_id
            && let Some(peer_pos) = self
                .connections_by_peer
                .iter()
                .position(|(p, _)| p == peer_hex)
            && self.connections_by_peer[peer_pos].1 == cid
        {
            let next_conn =
                latest_session.and_then(|s| self.connections_by_session.get(&s).copied());
            match next_conn {
                Some(next_cid) => {
                    self.connections_by_peer[peer_pos].1 = next_cid;
                }
                None => {
                    self.connections_by_peer.remove(peer_pos);
                }
            }
        }

        conn_id.filter(|cid| !self.is_conn_in_use(*cid))
    }

    fn is_conn_in_use(&self, conn_id: u64) -> bool {
        self.admitted.contains(&conn_id)
            || self.connections_by_session.values().any(|&c| c == conn_id)
            || self.connections_by_peer.iter().any(|(_, c)| *c == conn_id)
    }

    #[must_use]
    pub fn is_admitted(&self, conn_id: u64) -> bool {
        self.admitted.contains(&conn_id)
    }

    /// Records `conn_id` as the active connection for `peer_hex` if `conn_id` is currently admitted.
    /// Returns `true` when admitted and recorded.
    pub fn record_incoming_connection(&mut self, conn_id: u64, peer_hex: &str) -> bool {
        if !self.admitted.contains(&conn_id) {
            return false;
        }
        if let Some((_, existing)) = self
            .connections_by_peer
            .iter_mut()
            .find(|(p, _)| p == peer_hex)
        {
            *existing = conn_id;
        } else {
            self.connections_by_peer
                .push((peer_hex.to_owned(), conn_id));
        }
        true
    }

    #[must_use]
    pub fn active_connection(&self, peer_hex: &str) -> Option<u64> {
        self.connections_by_peer
            .iter()
            .find(|(p, _)| p == peer_hex)
            .map(|(_, cid)| *cid)
    }

    #[must_use]
    pub fn active_peers(&self) -> Vec<(String, u64)> {
        self.connections_by_peer.clone()
    }

    #[must_use]
    pub fn held_connections(&self) -> usize {
        self.connections_by_peer.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_active_connection_to_latest_remaining_session_and_ignores_in_flight() {
        let mut reg = DataConnectionRegistry::new();
        let peer = "aa".repeat(32);

        // Frame on unadmitted connection is ignored.
        assert!(!reg.record_incoming_connection(99, &peer));
        assert_eq!(reg.held_connections(), 0);

        // Two sessions open for the same peer.
        reg.bind(1, 10, Some(&peer));
        reg.bind(2, 20, Some(&peer));
        assert!(reg.record_incoming_connection(10, &peer));
        assert_eq!(reg.active_connection(&peer), Some(10));

        // Releasing session 1 hands over to session 2's connection 20.
        assert_eq!(reg.release(1, &peer), Some(10));
        assert_eq!(reg.active_connection(&peer), Some(20));
        assert_eq!(reg.held_connections(), 1);

        // Late in-flight frame on released connection 10 does not put it back.
        assert!(!reg.record_incoming_connection(10, &peer));
        assert_eq!(reg.active_connection(&peer), Some(20));

        // Releasing session 2 drops the peer completely.
        assert_eq!(reg.release(2, &peer), Some(20));
        assert_eq!(reg.held_connections(), 0);
    }

    #[test]
    fn releasing_older_session_keeps_newer_session_active_and_forget_clears_unopened() {
        let mut reg = DataConnectionRegistry::new();
        let peer = "bb".repeat(32);

        reg.bind(1, 10, Some(&peer));
        reg.bind(2, 20, Some(&peer));
        assert!(reg.record_incoming_connection(10, &peer));
        assert!(reg.record_incoming_connection(20, &peer));
        assert_eq!(reg.release(1, &peer), Some(10));
        assert_eq!(reg.active_connection(&peer), Some(20));
        assert_eq!(reg.release(2, &peer), Some(20));
        assert_eq!(reg.held_connections(), 0);

        // Admitted connection whose session never opened is forgotten cleanly.
        reg.admit_connection(30);
        assert!(reg.record_incoming_connection(30, &peer));
        assert_eq!(reg.held_connections(), 1);
        assert!(reg.forget_connection(30));
        assert_eq!(reg.held_connections(), 0);
    }
}
