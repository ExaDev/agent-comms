//! Manage request timeout constants and room-join approval window calculation.

/// Default network deadline for ordinary wire-mesh manage requests (15 seconds).
pub const ROOM_REQUEST_TIMEOUT_MS: f64 = 15_000.0;
/// Default waiting window for a peer to approve an incoming `room.join` request (5 minutes).
pub const ROOM_JOIN_APPROVAL_TIMEOUT_MS: f64 = 300_000.0;
/// Grace buffer added after the peer's approval window so the approval response arrives cleanly (10 seconds).
pub const APPROVAL_RESPONSE_GRACE_MS: f64 = 10_000.0;

/// Computes the outbound timeout for a `manage` request given `params.verb` and the room-join approval window.
#[must_use]
pub fn manage_request_timeout_ms(params_verb: Option<&str>, approval_window_ms: f64) -> f64 {
    if params_verb == Some("room.join") {
        approval_window_ms + APPROVAL_RESPONSE_GRACE_MS
    } else {
        ROOM_REQUEST_TIMEOUT_MS
    }
}
