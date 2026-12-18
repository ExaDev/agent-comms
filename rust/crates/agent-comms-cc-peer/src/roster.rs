//! Live session roster admission checks and target `PeerRef` resolution.

use serde::{Deserialize, Serialize};

use crate::error::CcPeerError;
use crate::paths::{PathConfig, Platform, socket_path_for_pid};
use crate::registry::RegistryEntry;

/// Reason a candidate registry entry was excluded from the live roster (`checkEntry`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RosterRejectionReason {
    NoSocket,
    OwnSocket,
    PidDead,
    ProcStartMismatch,
    SocketDead,
}

/// Host probe observations supplied for a single candidate [`RegistryEntry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterProbe {
    pub pid_alive: bool,
    pub observed_lstart: Option<String>,
    pub socket_reachable: bool,
}

/// Admission outcome for one candidate registry entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RosterVerdict {
    Admitted,
    Rejected(RosterRejectionReason),
}

/// Applies `cc-peer`'s exact 5-step admission check order (`checkEntry`):
/// empty socket -> own socket -> PID dead -> `procStart` mismatch -> unreachable socket.
#[must_use]
pub fn check_roster_entry(
    entry: &RegistryEntry,
    own_socket_path: Option<&str>,
    probe: &RosterProbe,
) -> RosterVerdict {
    if entry.messaging_socket_path.is_empty() {
        return RosterVerdict::Rejected(RosterRejectionReason::NoSocket);
    }
    if own_socket_path.is_some_and(|own| own == entry.messaging_socket_path) {
        return RosterVerdict::Rejected(RosterRejectionReason::OwnSocket);
    }
    if !probe.pid_alive {
        return RosterVerdict::Rejected(RosterRejectionReason::PidDead);
    }
    if probe.observed_lstart.as_deref() != Some(entry.proc_start.as_str()) {
        return RosterVerdict::Rejected(RosterRejectionReason::ProcStartMismatch);
    }
    if !probe.socket_reachable {
        return RosterVerdict::Rejected(RosterRejectionReason::SocketDead);
    }
    RosterVerdict::Admitted
}

/// Filters candidate entries keeping only those admitted by [`check_roster_entry`].
pub fn filter_roster<'a>(
    entries: &'a [RegistryEntry],
    own_socket_path: Option<&str>,
    mut probe_fn: impl FnMut(&RegistryEntry) -> RosterProbe,
) -> Vec<&'a RegistryEntry> {
    entries
        .iter()
        .filter(|entry| {
            let probe = probe_fn(entry);
            check_roster_entry(entry, own_socket_path, &probe) == RosterVerdict::Admitted
        })
        .collect()
}

/// Target addressing variants matching `cc-peer`'s `PeerRef`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PeerRef {
    Pid(u32),
    Name(String),
    Address(String),
}

/// Resolves a [`PeerRef`] into its target socket path / named pipe (`CcPeer::resolveTarget`).
///
/// # Errors
///
/// Returns [`CcPeerError::UnknownPeer`] when resolving by `Name` finds no matching entry in `roster`.
pub fn resolve_peer_ref(
    target: &PeerRef,
    roster: &[RegistryEntry],
    config: &PathConfig,
    platform: Platform,
) -> Result<String, CcPeerError> {
    match target {
        PeerRef::Pid(pid) => Ok(socket_path_for_pid(*pid, config, platform)),
        PeerRef::Address(address) => Ok(address
            .strip_prefix("uds:")
            .unwrap_or(address.as_str())
            .to_owned()),
        PeerRef::Name(name) => roster
            .iter()
            .find(|entry| entry.name.as_deref() == Some(name.as_str()))
            .map(|entry| entry.messaging_socket_path.clone())
            .ok_or_else(|| CcPeerError::UnknownPeer(format!("no roster entry named {name}"))),
    }
}
