//! Construction options, defaults, listener policies, and store guard errors for [`MeshNode`](super::MeshNode).

use agent_comms_types::{CODE_INVALID_POLICY, CODE_NOT_SUPPORTED, CommsError};
use serde::{Deserialize, Serialize};

use crate::gossip_extensions::DEFAULT_PRESENCE_STALE_AFTER_MS;
use crate::identity_store::IdentitySlot;
use crate::request_timeouts::{ROOM_JOIN_APPROVAL_TIMEOUT_MS, ROOM_REQUEST_TIMEOUT_MS};

/// Default localhost TCP port on which the bootstrap coordinator listener is contested.
pub const DEFAULT_COORDINATOR_PORT: u16 = 19876;

/// Length in bytes of a SHA-256 device ID and random stand-in peer ID.
pub const DEVICE_ID_BYTE_LENGTH: usize = 32;

/// Default human approval window for pending inbound `connect_request` frames (5 minutes).
pub const DEFAULT_PENDING_CONNECTION_TIMEOUT_MS: u64 = 5 * 60 * 1_000;

/// Error message thrown when a transport-using method runs before a transport is attached.
pub const REQUIRE_TRANSPORT_ERROR: &str =
    "MeshStore: no transport set; call setTransport() before using the store";

/// Error message thrown when an identity-using method runs before an identity is attached.
pub const REQUIRE_IDENTITY_ERROR: &str =
    "MeshStore: no identity set; call setIdentity() before using the store";

/// Configuration options for [`MeshNode`](super::MeshNode).
#[derive(Clone, Debug, PartialEq)]
pub struct MeshNodeOptions {
    pub coordinator_port: u16,
    pub hub_url: Option<String>,
    pub room_join_approval_timeout_ms: u64,
    pub presence_stale_after_ms: f64,
    pub first_contact_port: Option<u16>,
    pub coordinator_claim_wait_ms: u64,
    pub pending_connection_timeout_ms: u64,
    pub slot: Option<IdentitySlot>,
}

impl Default for MeshNodeOptions {
    fn default() -> Self {
        Self {
            coordinator_port: DEFAULT_COORDINATOR_PORT,
            hub_url: None,
            room_join_approval_timeout_ms: ROOM_JOIN_APPROVAL_TIMEOUT_MS as u64,
            presence_stale_after_ms: DEFAULT_PRESENCE_STALE_AFTER_MS as f64,
            first_contact_port: None,
            coordinator_claim_wait_ms: ROOM_REQUEST_TIMEOUT_MS as u64,
            pending_connection_timeout_ms: DEFAULT_PENDING_CONNECTION_TIMEOUT_MS,
            slot: None,
        }
    }
}

/// Admission policy configured on a coordinator/remote listener (`addListener`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ListenerPolicy {
    Full,
    Observe,
    RoomsOnly,
    Gateway,
}

impl ListenerPolicy {
    /// Canonical wire/string name matching TypeScript `ListenerPolicy`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Observe => "observe",
            Self::RoomsOnly => "rooms-only",
            Self::Gateway => "gateway",
        }
    }
}

/// Validates and narrows a caller-supplied listener policy string.
///
/// # Errors
///
/// Returns [`CommsError`] (`INVALID_POLICY`) when `policy` is not one of the four recognised names.
pub fn parse_listener_policy(policy: &str) -> Result<ListenerPolicy, CommsError> {
    match policy {
        "full" => Ok(ListenerPolicy::Full),
        "observe" => Ok(ListenerPolicy::Observe),
        "rooms-only" => Ok(ListenerPolicy::RoomsOnly),
        "gateway" => Ok(ListenerPolicy::Gateway),
        _ => Err(CommsError::new(
            format!("Invalid policy \"{policy}\""),
            CODE_INVALID_POLICY,
        )),
    }
}

/// Returns the `NOT_SUPPORTED` [`CommsError`] raised when `mesh_graph` lacks transport support.
#[must_use]
pub fn require_mesh_graph_error() -> CommsError {
    CommsError::new(
        "mesh_graph requires a transport that supports it",
        CODE_NOT_SUPPORTED,
    )
}

/// Returns the `NOT_SUPPORTED` [`CommsError`] raised when `mesh_trace` lacks transport support.
#[must_use]
pub fn require_mesh_trace_error() -> CommsError {
    CommsError::new(
        "mesh_trace requires a transport that supports it",
        CODE_NOT_SUPPORTED,
    )
}

/// Normalises an arbitrary error string for forwarding onto a node's error channel.
#[must_use]
pub fn normalise_error_message(raw: &str) -> String {
    raw.to_owned()
}
