//! Sans-IO room verb router and legacy frame dispatcher (`#506`).

use std::collections::{HashMap, VecDeque};

use serde::Serialize;
use serde_json::Value;

use crate::account_join::ACCOUNT_JOIN_VERB;
use crate::room_path::{ParsedRoomPath, parse_room_path};
use crate::wire_protocol::is_mesh_message;

/// Command verb carrying legacy `MeshMessage` payloads over wire-mesh management commands.
pub const FRAME_VERB: &str = "exadev.io/agent-comms-v1:frame";

/// Legacy `TransportEvents` action derived from an un-migrated `FRAME_VERB` message.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LegacyRouteAction {
    OnIntroduction {
        peer_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        data_port: Option<Value>,
    },
    OnPeerList {
        #[serde(skip_serializing_if = "Option::is_none")]
        peers: Option<Value>,
    },
    OnPeerJoined {
        #[serde(skip_serializing_if = "Option::is_none")]
        peer: Option<Value>,
    },
    OnBecomeCoordinator {
        #[serde(skip_serializing_if = "Option::is_none")]
        peer_list: Option<Value>,
    },
    IgnoreConnectRequest,
    OnMessage {
        message: Value,
    },
}

/// Outcome returned by [`plan_incoming_request`] for one incoming manage request.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RoomRouterDecision {
    LegacyNoopOk,
    LegacyRoute { action: LegacyRouteAction },
    DispatchRoomVerb { verb: String },
    UnsupportedVerb,
}

/// Extracts and validates the carried `MeshMessage` from an incoming `FRAME_VERB` command.
#[must_use]
pub fn extract_router_message(command_verb: &str, params: Option<&Value>) -> Option<Value> {
    if command_verb != FRAME_VERB {
        return None;
    }
    let message = params.and_then(Value::as_object)?.get("message")?;
    is_mesh_message(message).then(|| message.clone())
}

/// Reads `params.verb` when `params` is a JSON object with a string `"verb"` property.
#[must_use]
pub fn extract_params_verb(params: Option<&Value>) -> Option<&str> {
    params
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("verb"))
        .and_then(Value::as_str)
}

/// Maps an already-validated legacy `MeshMessage` object into its [`LegacyRouteAction`].
#[must_use]
pub fn route_legacy_message(handle_id: &str, message: &Value) -> LegacyRouteAction {
    let method = message
        .as_object()
        .and_then(|obj| obj.get("method"))
        .and_then(Value::as_str);
    match method {
        Some("introduce") => LegacyRouteAction::OnIntroduction {
            peer_id: handle_id.to_owned(),
            data_port: message.get("dataPort").filter(|v| !v.is_null()).cloned(),
        },
        Some("peer_list") => LegacyRouteAction::OnPeerList {
            peers: message.get("peers").cloned(),
        },
        Some("peer_joined") => LegacyRouteAction::OnPeerJoined {
            peer: message.get("peer").cloned(),
        },
        Some("become_coordinator") => LegacyRouteAction::OnBecomeCoordinator {
            peer_list: message.get("peerList").cloned(),
        },
        Some("connect_request") => LegacyRouteAction::IgnoreConnectRequest,
        _ => LegacyRouteAction::OnMessage {
            message: message.clone(),
        },
    }
}

/// Whether a request that came through a relay is handled at all.
///
/// Anyone can connect to a relay, and what authenticates there is only which device is asking. So
/// the right to ask has to come from this device: it trusts the sender (`sender_is_trusted`), or it
/// issued the token the request carries, which is so for a room it owns and for a DM. The handler
/// still verifies that token. An account invite is redeemed by a device nobody trusts yet, and its
/// single-use code is checked by its own handler.
#[must_use]
pub fn admits_relayed_request(
    peer_id: &str,
    verb: &str,
    room_path: Option<&str>,
    has_token: bool,
    sender_is_trusted: bool,
) -> bool {
    if sender_is_trusted || verb == ACCOUNT_JOIN_VERB {
        return true;
    }
    if !has_token {
        return false;
    }
    match (verb, room_path.map(parse_room_path)) {
        (
            "room.join" | "room.send" | "room.read" | "room.leave" | "room.notify",
            Some(Ok(ParsedRoomPath::Dm { participants })),
        ) => participants
            .iter()
            .any(|participant| participant == peer_id),
        // Joining a room takes no token, so one says nothing about the sender.
        (
            "room.send" | "room.read" | "room.members" | "room.leave" | "room.notify",
            Some(Ok(ParsedRoomPath::OwnerNamed { owner, .. })),
        ) => owner == peer_id,
        _ => false,
    }
}

/// Plans how an incoming manage request should be routed across legacy frames vs registered room verbs.
#[must_use]
pub fn plan_incoming_request(
    is_relayed: bool,
    handle_id: &str,
    command_verb: &str,
    params: Option<&Value>,
    registered_verbs: &[String],
) -> RoomRouterDecision {
    if command_verb == FRAME_VERB {
        if is_relayed {
            return RoomRouterDecision::UnsupportedVerb;
        }
        return match extract_router_message(command_verb, params) {
            Some(message) => RoomRouterDecision::LegacyRoute {
                action: route_legacy_message(handle_id, &message),
            },
            None => RoomRouterDecision::LegacyNoopOk,
        };
    }
    match extract_params_verb(params) {
        Some(verb) if registered_verbs.iter().any(|registered| registered == verb) => {
            RoomRouterDecision::DispatchRoomVerb {
                verb: verb.to_owned(),
            }
        }
        _ => RoomRouterDecision::UnsupportedVerb,
    }
}

/// Transport-level origin metadata supplied to room-verb handlers (`#216`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomRequestOrigin {
    pub relay_hub_address: Option<String>,
}

/// One queued or in-flight request tracked per session by [`RoomRouterCore`].
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedSessionRequest {
    pub request_id: u64,
    pub is_relayed: bool,
    pub handle_id: String,
    pub command_verb: String,
    pub params: Option<Value>,
    pub origin: RoomRequestOrigin,
}

/// Sans-IO sequential per-session queue enforcing one active manage request per session (`#506`).
#[derive(Clone, Debug, Default)]
pub struct RoomRouterCore {
    in_flight: HashMap<String, u64>,
    waiting: HashMap<String, VecDeque<QueuedSessionRequest>>,
}

impl RoomRouterCore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueues an incoming request for `session_key`, returning it immediately when no request
    /// is currently active on that session (so the caller dispatches it at once) or holding it in
    /// FIFO order behind the active request.
    pub fn enqueue(
        &mut self,
        session_key: &str,
        request: QueuedSessionRequest,
    ) -> Option<QueuedSessionRequest> {
        if self.in_flight.contains_key(session_key) {
            self.waiting
                .entry(session_key.to_owned())
                .or_default()
                .push_back(request);
            None
        } else {
            self.in_flight
                .insert(session_key.to_owned(), request.request_id);
            Some(request)
        }
    }

    /// Marks the active request for `session_key` finished and returns the next queued request if
    /// any.
    pub fn finish_active(&mut self, session_key: &str) -> Option<QueuedSessionRequest> {
        self.in_flight.remove(session_key);
        let next = self
            .waiting
            .get_mut(session_key)
            .and_then(VecDeque::pop_front);
        if self
            .waiting
            .get(session_key)
            .is_some_and(VecDeque::is_empty)
        {
            self.waiting.remove(session_key);
        }
        if let Some(ref req) = next {
            self.in_flight
                .insert(session_key.to_owned(), req.request_id);
        }
        next
    }

    /// Drops any active and queued state when a session closes.
    pub fn remove_session(&mut self, session_key: &str) {
        self.in_flight.remove(session_key);
        self.waiting.remove(session_key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_and_relayed_routing_match_contract() {
        let registered = vec!["room.send".to_owned()];

        let peer_list = json!({ "message": { "method": "peer_list", "peers": [] } });
        assert!(matches!(
            plan_incoming_request(false, "a", FRAME_VERB, Some(&peer_list), &registered),
            RoomRouterDecision::LegacyRoute {
                action: LegacyRouteAction::OnPeerList { .. }
            }
        ));

        let unknown = json!({ "message": { "method": "not-a-real-method" } });
        assert!(matches!(
            plan_incoming_request(false, "a", FRAME_VERB, Some(&unknown), &registered),
            RoomRouterDecision::LegacyRoute {
                action: LegacyRouteAction::OnMessage { .. }
            }
        ));

        assert_eq!(
            plan_incoming_request(false, "a", FRAME_VERB, Some(&json!({})), &registered),
            RoomRouterDecision::LegacyNoopOk
        );

        let room_send = json!({ "verb": "room.send", "text": "hi" });
        assert_eq!(
            plan_incoming_request(false, "a", "room:member", Some(&room_send), &registered),
            RoomRouterDecision::DispatchRoomVerb {
                verb: "room.send".to_owned()
            }
        );
        assert_eq!(
            plan_incoming_request(true, "a", "room:member", Some(&room_send), &registered),
            RoomRouterDecision::DispatchRoomVerb {
                verb: "room.send".to_owned()
            }
        );

        assert_eq!(
            plan_incoming_request(
                false,
                "a",
                "exec:pty",
                Some(&json!({ "verb": "exec.list" })),
                &registered
            ),
            RoomRouterDecision::UnsupportedVerb
        );

        let spoofed =
            json!({ "verb": "room.send", "message": { "method": "peer_list", "peers": [] } });
        assert_eq!(
            plan_incoming_request(true, "a", FRAME_VERB, Some(&spoofed), &registered),
            RoomRouterDecision::UnsupportedVerb
        );
    }
}
