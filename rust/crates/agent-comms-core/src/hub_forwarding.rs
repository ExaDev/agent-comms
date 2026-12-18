//! Local-to-remote hub forwarding route decision (`#155`, `#508`).

use serde::Serialize;
use serde_json::{Value, json};

/// Routing decision for `routeRoomRequestViaHub`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HubForwardDecision {
    SendViaHub,
    NotConnected,
}

/// Returns whether a room request may be routed through the hub or should answer `not_connected`.
#[must_use]
pub const fn plan_hub_forwarding(hub_connected: bool) -> HubForwardDecision {
    if hub_connected {
        HubForwardDecision::SendViaHub
    } else {
        HubForwardDecision::NotConnected
    }
}

/// Offline `ManageOutcome` returned when no hub connection is active.
#[must_use]
pub fn not_connected_manage_outcome() -> Value {
    json!({ "result": "error", "code": "not_connected" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_via_hub_when_connected_and_returns_not_connected_otherwise() {
        assert_eq!(plan_hub_forwarding(true), HubForwardDecision::SendViaHub);
        assert_eq!(plan_hub_forwarding(false), HubForwardDecision::NotConnected);
        assert_eq!(
            not_connected_manage_outcome(),
            json!({ "result": "error", "code": "not_connected" })
        );
    }
}
