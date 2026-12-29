//! Sans-IO dashboard SSE publisher replay buffer, event wire shapes, and web action parsing (`#543`).
//!
//! Pure domain logic shared with `agent-comms`'s native web server: random instance generation,
//! wall/monotonic clock timestamps, async streams, and mesh side effects live at the binary edge.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use agent_comms_types::{
    AgentIdentity, DeliveryEvent, DmMessage, MeshStatePatch, OrderedMap, Room, RoomMessage,
    RoomType, SerialisedState,
};

use crate::tool_format::CommsResult;

/// Number of random bytes in an SSE publisher instance identifier.
pub const INSTANCE_BYTES: usize = 8;
/// Character count of the hexadecimal SSE instance identifier (`16`).
pub const INSTANCE_HEX_LEN: usize = INSTANCE_BYTES * 2;
/// Separator between the instance identifier and sequence number in an event ID (`"."`).
pub const ID_SEPARATOR: char = '.';
/// Maximum length of a valid event ID (`16 + 1 + 16 = 33`, matching JS `MAX_SAFE_INTEGER` digits).
pub const MAX_EVENT_ID_LENGTH: usize = 33;
/// JavaScript `Number.MAX_SAFE_INTEGER` upper bound on event sequence numbers.
pub const MAX_SAFE_SEQUENCE: u64 = 9_007_199_254_740_991;

/// Default replay retention window (60 seconds).
pub const DEFAULT_RETENTION_MS: u64 = 60_000;
/// Maximum retained events inside a single publisher replay buffer.
pub const DEFAULT_MAX_BUFFERED_EVENTS: usize = 1_000;

/// Keepalive comment interval for active SSE connections (15 seconds).
pub const EVENT_STREAM_KEEPALIVE_MS: u64 = 15_000;
/// Wire text emitted for idle SSE keepalives.
pub const EVENT_STREAM_KEEPALIVE: &str = ": keepalive\n\n";
/// Standard resume request header name.
pub const LAST_EVENT_ID_HEADER: &str = "last-event-id";

/// Wire result shape returned by `POST /api/action`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub content: String,
    pub is_error: bool,
}

impl From<CommsResult> for ActionResult {
    fn from(value: CommsResult) -> Self {
        Self {
            content: value.content,
            is_error: value.is_error,
        }
    }
}

/// Snapshot payload carried by `MeshEvent::StateSync`, intentionally omitting internal
/// offline `deliveryQueues` replay state.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSerialisedState {
    pub agents: OrderedMap<AgentIdentity>,
    pub rooms: OrderedMap<Room>,
    pub messages: OrderedMap<Vec<RoomMessage>>,
    pub dms: OrderedMap<Vec<DmMessage>>,
}

impl From<SerialisedState> for BrowserSerialisedState {
    fn from(state: SerialisedState) -> Self {
        Self {
            agents: state.agents,
            rooms: state.rooms,
            messages: state.messages,
            dms: state.dms,
        }
    }
}

/// Event union streamed on `GET /api/events`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MeshEvent {
    StateSync { state: BrowserSerialisedState },
    StatePatch { patch: MeshStatePatch },
    Delivery { event: DeliveryEvent },
}

/// One SSE item with an optional replay ID (`None` for fresh `state_sync` snapshots so a client's
/// `Last-Event-ID` does not advance past un-replayed events).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StreamedMeshEvent {
    pub id: Option<String>,
    pub event: MeshEvent,
}

/// Formats one [`StreamedMeshEvent`] as an RFC/WHATWG SSE frame.
#[must_use]
pub fn format_event_stream_event(published: &StreamedMeshEvent) -> String {
    let payload = serde_json::to_string(&published.event).unwrap_or_else(|_| "{}".to_owned());
    match &published.id {
        Some(id) => format!("id: {id}\ndata: {payload}\n\n"),
        None => format!("data: {payload}\n\n"),
    }
}

/// Selects the resume ID from `Last-Event-ID` header (preferred) or `?lastEventId=...` query
/// parameter, rejecting empty strings and strings longer than [`MAX_EVENT_ID_LENGTH`].
#[must_use]
pub fn extract_resume_id(header_value: Option<&str>, query_value: Option<&str>) -> Option<String> {
    let candidate = header_value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| query_value.filter(|s| !s.is_empty()))?;
    if candidate.len() > MAX_EVENT_ID_LENGTH {
        return None;
    }
    Some(candidate.to_owned())
}

#[derive(Clone, Debug)]
struct BufferedEvent {
    seq: u64,
    id: String,
    event: MeshEvent,
    published_at_ms: u64,
}

/// Bounded 60 s in-memory replay buffer keyed by `<instance>.<seq>`.
#[derive(Debug)]
pub struct EventReplayBuffer {
    instance: String,
    seq: u64,
    retention_ms: u64,
    max_buffered_events: usize,
    buffer: VecDeque<BufferedEvent>,
}

impl EventReplayBuffer {
    /// Creates an empty replay buffer tagged with `instance`.
    #[must_use]
    pub fn new(instance: String, retention_ms: u64, max_buffered_events: usize) -> Self {
        Self {
            instance,
            seq: 0,
            retention_ms,
            max_buffered_events: max_buffered_events.max(1),
            buffer: VecDeque::new(),
        }
    }

    #[must_use]
    pub fn instance(&self) -> &str {
        &self.instance
    }

    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Prunes entries strictly older than `now_ms - retention_ms`.
    pub fn prune(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(self.retention_ms);
        while let Some(front) = self.buffer.front() {
            if front.published_at_ms < cutoff {
                self.buffer.pop_front();
            } else {
                break;
            }
        }
    }

    /// Records `event`, assigns `<instance>.<next_seq>`, trims expired/excess items, and returns the
    /// live broadcast item.
    pub fn publish(&mut self, now_ms: u64, event: MeshEvent) -> StreamedMeshEvent {
        self.prune(now_ms);
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        let id = format!("{}{}{seq}", self.instance, ID_SEPARATOR);
        self.buffer.push_back(BufferedEvent {
            seq,
            id: id.clone(),
            event: event.clone(),
            published_at_ms: now_ms,
        });
        while self.buffer.len() > self.max_buffered_events {
            self.buffer.pop_front();
        }
        StreamedMeshEvent {
            id: Some(id),
            event,
        }
    }

    /// Resolves missed events after `last_event_id`, or `None` when the subscriber must restart from
    /// a fresh `state_sync` snapshot (foreign instance, malformed/oversized/future ID, or pruned gap).
    pub fn missed_since(
        &mut self,
        now_ms: u64,
        last_event_id: &str,
    ) -> Option<Vec<StreamedMeshEvent>> {
        self.prune(now_ms);
        if last_event_id.len() > MAX_EVENT_ID_LENGTH {
            return None;
        }
        let mut parts = last_event_id.split(ID_SEPARATOR);
        let inst = parts.next()?;
        let raw_seq = parts.next()?;
        if parts.next().is_some() || inst != self.instance {
            return None;
        }
        if raw_seq.is_empty() || !raw_seq.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let seq = raw_seq.parse::<u64>().ok()?;
        if seq > MAX_SAFE_SEQUENCE || seq > self.seq {
            return None;
        }
        let Some(oldest) = self.buffer.front() else {
            return (seq == self.seq).then(Vec::new);
        };
        if seq < oldest.seq.saturating_sub(1) {
            return None;
        }
        Some(
            self.buffer
                .iter()
                .filter(|item| item.seq > seq)
                .map(|item| StreamedMeshEvent {
                    id: Some(item.id.clone()),
                    event: item.event.clone(),
                })
                .collect(),
        )
    }
}

/// Parsed and pre-validated command from `POST /api/action`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedWebAction {
    Send {
        target: String,
        content: String,
    },
    Dm {
        target: String,
        content: String,
    },
    JoinRoom {
        room: String,
    },
    LeaveRoom {
        room: Option<String>,
    },
    CreateRoom {
        name: String,
        room_type: RoomType,
        description: Option<String>,
    },
    ListRooms,
    ListAgents,
    ReadRoom {
        room: Option<String>,
    },
    DestroyRoom {
        room: String,
    },
    Invite {
        room: String,
        agent: String,
    },
    DeclineInvite {
        room: String,
        reason: String,
    },
    Kick {
        room: String,
        agent: String,
    },
    RenameAgent {
        agent: String,
        name: String,
    },
    ValidationError(String),
    Unknown(String),
}

fn get_string(params: &Map<String, Value>, key: &str) -> Option<String> {
    params.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn get_room_type(params: &Map<String, Value>, key: &str) -> RoomType {
    match params.get(key).and_then(Value::as_str) {
        Some("private") => RoomType::Private,
        Some("secret") => RoomType::Secret,
        _ => RoomType::Public,
    }
}

fn format_js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => format_js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// Parses and validates an untrusted JSON object posted to `POST /api/action`,
/// matching `src/bridges/user/web/actions.ts`'s exact validation messages and fallbacks.
#[must_use]
pub fn parse_web_action(params: &Map<String, Value>) -> ParsedWebAction {
    let action_val = params.get("action");
    let Some(action_str) = action_val.and_then(Value::as_str) else {
        return ParsedWebAction::Unknown(format!(
            "Unknown action: {}",
            format_js_string(action_val)
        ));
    };

    match action_str {
        "send" => {
            let target = get_string(params, "target").unwrap_or_default();
            let content = get_string(params, "content").unwrap_or_default();
            if target.is_empty() || content.is_empty() {
                return ParsedWebAction::ValidationError("Missing target or content".to_owned());
            }
            ParsedWebAction::Send { target, content }
        }
        "dm" => {
            let target = get_string(params, "target").unwrap_or_default();
            let content = get_string(params, "content").unwrap_or_default();
            if target.is_empty() || content.is_empty() {
                return ParsedWebAction::ValidationError("Missing target or content".to_owned());
            }
            ParsedWebAction::Dm { target, content }
        }
        "join_room" => {
            let room = get_string(params, "room").unwrap_or_default();
            if room.is_empty() {
                return ParsedWebAction::ValidationError("Missing room".to_owned());
            }
            ParsedWebAction::JoinRoom { room }
        }
        "leave_room" => ParsedWebAction::LeaveRoom {
            room: get_string(params, "room"),
        },
        "create_room" => {
            let name = get_string(params, "name").unwrap_or_default();
            if name.is_empty() {
                return ParsedWebAction::ValidationError("Missing name".to_owned());
            }
            ParsedWebAction::CreateRoom {
                name,
                room_type: get_room_type(params, "type"),
                description: get_string(params, "description"),
            }
        }
        "list_rooms" => ParsedWebAction::ListRooms,
        "list_agents" => ParsedWebAction::ListAgents,
        "read_room" => ParsedWebAction::ReadRoom {
            room: get_string(params, "room"),
        },
        "destroy_room" => {
            let room = get_string(params, "room").unwrap_or_default();
            if room.is_empty() {
                return ParsedWebAction::ValidationError("Missing room".to_owned());
            }
            ParsedWebAction::DestroyRoom { room }
        }
        "invite" => {
            let room = get_string(params, "room").unwrap_or_default();
            let agent = get_string(params, "agent").unwrap_or_default();
            if room.is_empty() || agent.is_empty() {
                return ParsedWebAction::ValidationError("Missing room or agent".to_owned());
            }
            ParsedWebAction::Invite { room, agent }
        }
        "decline_invite" => {
            let room = get_string(params, "room").unwrap_or_default();
            let reason = get_string(params, "reason").unwrap_or_default();
            if room.is_empty() || reason.is_empty() {
                return ParsedWebAction::ValidationError("Missing room or reason".to_owned());
            }
            ParsedWebAction::DeclineInvite { room, reason }
        }
        "kick" => {
            let room = get_string(params, "room").unwrap_or_default();
            let agent = get_string(params, "agent").unwrap_or_default();
            if room.is_empty() || agent.is_empty() {
                return ParsedWebAction::ValidationError("Missing room or agent".to_owned());
            }
            ParsedWebAction::Kick { room, agent }
        }
        "rename_agent" => {
            let agent = get_string(params, "agent").unwrap_or_default();
            let name = get_string(params, "name").unwrap_or_default();
            if agent.is_empty() || name.is_empty() {
                return ParsedWebAction::ValidationError("Missing agent or name".to_owned());
            }
            ParsedWebAction::RenameAgent { agent, name }
        }
        other => ParsedWebAction::Unknown(format!("Unknown action: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_comms_types::{AgentStatus, Visibility};
    use serde_json::json;

    #[test]
    fn browser_serialised_state_omits_delivery_queues_and_sse_formatting_matches_contract() {
        let mut agents = OrderedMap::default();
        agents.set(
            "a1".to_owned(),
            AgentIdentity {
                id: "a1".to_owned(),
                version: 1.0,
                name: "alice".to_owned(),
                harness: "pi".to_owned(),
                cwd: "/tmp".to_owned(),
                pid: 1.0,
                started_at: "2026-01-01T00:00:00.000Z".to_owned(),
                visibility: Visibility::Visible,
                status: AgentStatus::Active,
                tags: Vec::new(),
                subscribed_rooms: Vec::new(),
            },
        );
        let mut delivery_queues = OrderedMap::default();
        delivery_queues.set(
            "a1".to_owned(),
            vec![DeliveryEvent::MemberJoined {
                id: None,
                room: "r".to_owned(),
                agent: "a1".to_owned(),
            }],
        );
        let full = SerialisedState {
            agents,
            rooms: OrderedMap::default(),
            messages: OrderedMap::default(),
            dms: OrderedMap::default(),
            delivery_queues,
        };

        let snapshot = StreamedMeshEvent {
            id: None,
            event: MeshEvent::StateSync {
                state: BrowserSerialisedState::from(full),
            },
        };
        let encoded = format_event_stream_event(&snapshot);
        assert!(encoded.starts_with("data: {"));
        assert!(encoded.ends_with("\n\n"));
        assert!(!encoded.contains("deliveryQueues"));
        assert!(!encoded.contains("id: "));

        let patch_evt = StreamedMeshEvent {
            id: Some("0123456789abcdef.4".to_owned()),
            event: MeshEvent::StatePatch {
                patch: MeshStatePatch::AgentOffline {
                    agent_id: "a1".to_owned(),
                },
            },
        };
        let encoded_patch = format_event_stream_event(&patch_evt);
        assert!(encoded_patch.starts_with("id: 0123456789abcdef.4\ndata: "));
        assert!(encoded_patch.ends_with("\n\n"));
    }

    #[test]
    fn replay_buffer_handles_retention_eviction_and_resume_boundaries() {
        let mut replay = EventReplayBuffer::new("0123456789abcdef".to_owned(), 60_000, 3);
        let make_evt = |i: usize| MeshEvent::StatePatch {
            patch: MeshStatePatch::AgentOffline {
                agent_id: format!("a{i}"),
            },
        };

        let e1 = replay.publish(1_000, make_evt(1));
        let e2 = replay.publish(2_000, make_evt(2));
        let e3 = replay.publish(3_000, make_evt(3));

        assert_eq!(e1.id.as_deref(), Some("0123456789abcdef.1"));
        assert_eq!(
            replay.missed_since(3_000, "0123456789abcdef.1").unwrap(),
            vec![e2.clone(), e3.clone()]
        );
        assert_eq!(
            replay.missed_since(3_000, "0123456789abcdef.0").unwrap(),
            vec![e1.clone(), e2.clone(), e3.clone()]
        );
        assert!(
            replay
                .missed_since(3_000, "0123456789abcdef.3")
                .unwrap()
                .is_empty()
        );

        // Overflow max_buffered_events=3 drops seq=1 -> seq=0 becomes an unrecoverable gap, seq=1 stays exact boundary.
        let e4 = replay.publish(4_000, make_evt(4));
        assert!(replay.missed_since(4_000, "0123456789abcdef.0").is_none());
        assert_eq!(
            replay.missed_since(4_000, "0123456789abcdef.1").unwrap(),
            vec![e2, e3, e4.clone()]
        );

        // Foreign, malformed, overlong, or future IDs force a snapshot.
        assert!(replay.missed_since(4_000, "fedcba9876543210.1").is_none());
        assert!(replay.missed_since(4_000, "0123456789abcdef.99").is_none());
        assert!(replay.missed_since(4_000, "0123456789abcdef.abc").is_none());
        assert!(
            replay
                .missed_since(4_000, &format!("0123456789abcdef.{}", "9".repeat(25)))
                .is_none()
        );

        // Expiry prunes all entries after retention_ms; latest seq still returns empty, older needs snapshot.
        assert!(replay.missed_since(70_000, "0123456789abcdef.3").is_none());
        assert!(
            replay
                .missed_since(70_000, "0123456789abcdef.4")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn extract_resume_id_validates_precedence_and_length() {
        assert_eq!(
            extract_resume_id(Some(" abc.1 "), Some("xyz.2")),
            Some("abc.1".to_owned())
        );
        assert_eq!(
            extract_resume_id(Some("  "), Some("xyz.2")),
            Some("xyz.2".to_owned())
        );
        assert_eq!(extract_resume_id(None, Some("")), None);
        assert_eq!(
            extract_resume_id(Some(&"a".repeat(MAX_EVENT_ID_LENGTH + 1)), None),
            None
        );
    }

    #[test]
    fn parse_web_action_covers_all_actions_validation_and_unknown_formatting() {
        let obj = |v: Value| v.as_object().cloned().unwrap();

        assert_eq!(
            parse_web_action(&obj(
                json!({ "action": "send", "target": "", "content": "hi" })
            )),
            ParsedWebAction::ValidationError("Missing target or content".to_owned())
        );
        assert_eq!(
            parse_web_action(&obj(
                json!({ "action": "dm", "target": 123, "content": "hi" })
            )),
            ParsedWebAction::ValidationError("Missing target or content".to_owned())
        );
        assert_eq!(
            parse_web_action(&obj(json!({ "action": "join_room" }))),
            ParsedWebAction::ValidationError("Missing room".to_owned())
        );
        assert_eq!(
            parse_web_action(&obj(json!({ "action": "create_room", "name": "" }))),
            ParsedWebAction::ValidationError("Missing name".to_owned())
        );
        assert_eq!(
            parse_web_action(&obj(
                json!({ "action": "create_room", "name": "eng", "type": "secret" })
            )),
            ParsedWebAction::CreateRoom {
                name: "eng".to_owned(),
                room_type: RoomType::Secret,
                description: None,
            }
        );
        assert_eq!(
            parse_web_action(&obj(
                json!({ "action": "rename_agent", "agent": "a1", "name": "bob" })
            )),
            ParsedWebAction::RenameAgent {
                agent: "a1".to_owned(),
                name: "bob".to_owned(),
            }
        );
        assert_eq!(
            parse_web_action(&obj(json!({ "action": "no_such_action" }))),
            ParsedWebAction::Unknown("Unknown action: no_such_action".to_owned())
        );
        assert_eq!(
            parse_web_action(&obj(json!({}))),
            ParsedWebAction::Unknown("Unknown action: undefined".to_owned())
        );
        assert_eq!(
            parse_web_action(&obj(json!({ "action": null }))),
            ParsedWebAction::Unknown("Unknown action: null".to_owned())
        );
    }
}
