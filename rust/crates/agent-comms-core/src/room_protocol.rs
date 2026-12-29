//! Sans-IO room wire protocol handlers, retry queues, and pending join table (`#505`).

use std::collections::{BTreeMap, HashSet, VecDeque};

use agent_comms_types::errors::CODE_MINT_FAILED;
use agent_comms_types::{
    CommsError, DeliveryEvent, DmMessage, MessageDelivery, OrderedMap, Room, RoomMessage, RoomType,
    StreamingBehavior, TransientSendFailure, format_iso_timestamp_ms, parse_typed,
};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use trilean_json_shape::{Shape, Value as ShapeValue};
use wire_mesh_kernel::domain::room_path::bytes_to_hex;

use crate::delivery_engine::{DirectedRoomPayload, DirectedRoomRequest, RoomRequestSender};
use crate::identity_store::TokenHolder;
use crate::mesh_store_shared::{MAX_PENDING_ROOM_REQUESTS_PER_MEMBER, PENDING_ROOM_REQUEST_TTL_MS};
use crate::room_path::{ParsedRoomPath, parse_room_path};
use crate::room_wire_extensions::{
    InviterAgentExtension, RoomStateExtension, parse_inviter_agent_extension,
    parse_room_state_extension, room_state_extension,
};

/// Maximum timestamp accepted by JavaScript `Date` (exact match to `ECMA-262`).
pub const MAX_ECMA_DATE_MS: u64 = 8_640_000_000_000_000;

/// Error code raised when `acceptRoomJoin` or `rejectRoomJoin` has no matching pending request.
pub const CODE_NOT_PENDING: &str = "NOT_PENDING";

/// One directed room request held in [`PendingRoomRequestQueue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRoomRequestEntry<P> {
    pub room_path: String,
    pub params: P,
    pub queued_at: u64,
    pub reason: TransientSendFailure,
    pub message_id: Option<String>,
}

/// Entry removed from [`PendingRoomRequestQueue`] by eviction or expiry, together with any
/// `delivery_status` event emitted back to the local sender.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvictedPendingRequest<P> {
    pub member_id: String,
    pub params: P,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_event: Option<DeliveryEvent>,
}

/// Result of inspecting a flushed retry outcome via [`finish_flushed_request`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FlushRetryDecision {
    DeliverStatus {
        #[serde(skip_serializing_if = "Option::is_none")]
        event: Option<DeliveryEvent>,
    },
    Requeue {
        reason: TransientSendFailure,
    },
}

/// Builds a `delivery_status` event when `message_id` is `Some`, omitting `room` for DM paths.
#[must_use]
pub fn build_delivery_status_event(
    member_id: &str,
    room_path: &str,
    message_id: Option<&str>,
    delivery: MessageDelivery,
) -> Option<DeliveryEvent> {
    let msg_id = message_id?;
    let is_dm = matches!(parse_room_path(room_path), Ok(ParsedRoomPath::Dm { .. }));
    Some(DeliveryEvent::DeliveryStatus {
        id: None,
        message_id: msg_id.to_owned(),
        agent: member_id.to_owned(),
        delivery,
        room: if is_dm {
            None
        } else {
            Some(room_path.to_owned())
        },
    })
}

/// Bounded per-member FIFO retry queue for undelivered `room:member` requests (`#505`).
#[derive(Clone, Debug, Default)]
pub struct PendingRoomRequestQueue<P> {
    queues: BTreeMap<String, VecDeque<PendingRoomRequestEntry<P>>>,
}

impl<P> PendingRoomRequestQueue<P> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            queues: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queues.is_empty()
    }

    /// Pushes `entry` into `member_id`'s queue and evicts oldest items beyond `100`.
    pub fn enqueue(
        &mut self,
        member_id: &str,
        entry: PendingRoomRequestEntry<P>,
    ) -> Vec<EvictedPendingRequest<P>> {
        let queue = self.queues.entry(member_id.to_owned()).or_default();
        queue.push_back(entry);
        let mut evicted = Vec::new();
        while queue.len() > MAX_PENDING_ROOM_REQUESTS_PER_MEMBER {
            if let Some(removed) = queue.pop_front() {
                let delivery_event = build_delivery_status_event(
                    member_id,
                    &removed.room_path,
                    removed.message_id.as_deref(),
                    MessageDelivery::Dropped,
                );
                evicted.push(EvictedPendingRequest {
                    member_id: member_id.to_owned(),
                    params: removed.params,
                    delivery_event,
                });
            }
        }
        evicted
    }

    /// Expires entries older than [`PENDING_ROOM_REQUEST_TTL_MS`] as of `now_ms`, removing any
    /// queues left empty.
    pub fn expire(&mut self, now_ms: u64) -> Vec<EvictedPendingRequest<P>> {
        if self.queues.is_empty() {
            return Vec::new();
        }
        let cutoff = i128::from(now_ms) - i128::from(PENDING_ROOM_REQUEST_TTL_MS);
        let mut expired_out = Vec::new();
        let keys: Vec<String> = self.queues.keys().cloned().collect();
        for member_id in keys {
            let Some(mut queue) = self.queues.remove(&member_id) else {
                continue;
            };
            let mut live = VecDeque::new();
            let mut changed = false;
            while let Some(entry) = queue.pop_front() {
                if i128::from(entry.queued_at) <= cutoff {
                    changed = true;
                    let delivery_event = build_delivery_status_event(
                        &member_id,
                        &entry.room_path,
                        entry.message_id.as_deref(),
                        MessageDelivery::Expired,
                    );
                    expired_out.push(EvictedPendingRequest {
                        member_id: member_id.clone(),
                        params: entry.params,
                        delivery_event,
                    });
                } else {
                    live.push_back(entry);
                }
            }
            if !live.is_empty() {
                self.queues.insert(member_id, live);
            } else if !changed {
                // empty queue cannot occur unless pre-empty
            }
        }
        expired_out
    }

    /// Removes and returns `member_id`'s entire pending queue prior to flushing retries.
    pub fn take_member_queue(&mut self, member_id: &str) -> Vec<PendingRoomRequestEntry<P>> {
        self.queues
            .remove(member_id)
            .map(Vec::from)
            .unwrap_or_default()
    }
}

/// Entry describing a held `room.join` awaiting owner approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRoomJoinEntry {
    pub room_path: String,
    pub requester_id: String,
}

/// Key format `${roomPath}::${requesterId}` used for pending `room.join` lookup.
#[must_use]
pub fn pending_join_key(room_path: &str, requester_id: &str) -> String {
    format!("{room_path}::{requester_id}")
}

/// Pending `room.join` table preserving insertion order and rejecting unknown resolutions with `NOT_PENDING`.
#[derive(Clone, Debug, Default)]
pub struct PendingRoomJoinTable {
    entries: OrderedMap<PendingRoomJoinEntry>,
}

impl PendingRoomJoinTable {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, room_path: &str, requester_id: &str) -> String {
        let key = pending_join_key(room_path, requester_id);
        self.entries.set(
            key.clone(),
            PendingRoomJoinEntry {
                room_path: room_path.to_owned(),
                requester_id: requester_id.to_owned(),
            },
        );
        key
    }

    pub fn remove(&mut self, key: &str) -> bool {
        self.entries.remove(key).is_some()
    }

    #[must_use]
    pub fn list(&self) -> Vec<PendingRoomJoinEntry> {
        self.entries
            .iter()
            .map(|(_, entry)| entry.clone())
            .collect()
    }

    /// Returns the lookup key for `(room_path, requester_id)` if currently pending, or `NOT_PENDING`.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] (`NOT_PENDING`) if no pending request matches.
    pub fn require_key(&self, room_path: &str, requester_id: &str) -> Result<String, CommsError> {
        let key = pending_join_key(room_path, requester_id);
        if self.entries.get(&key).is_some() {
            Ok(key)
        } else {
            Err(CommsError::new(
                format!("No pending room.join for {requester_id} on {room_path}"),
                CODE_NOT_PENDING,
            ))
        }
    }
}

/// Output produced by [`plan_handle_room_send`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RoomSendReceivePlan {
    Dm {
        room_path: String,
        message: DmMessage,
        event: DeliveryEvent,
    },
    Room {
        room_path: String,
        message: RoomMessage,
        event: DeliveryEvent,
    },
}

/// Parses an untrusted wire `"streaming-behavior"` extension value, dropping unrecognized shapes.
#[must_use]
pub fn parse_streaming_behavior_extension(raw: Option<&Value>) -> Option<StreamingBehavior> {
    let value = raw?;
    let shape: ShapeValue = serde_json::from_value(value.clone()).ok()?;
    parse_typed::<StreamingBehavior>("StreamingBehavior", &shape).ok()
}

/// Validates and builds the incoming message + delivery event for a verified `room.send`.
///
/// # Errors
///
/// Returns `"malformed_params"` when `sent_at` is outside ECMAScript Date bounds.
#[allow(clippy::too_many_arguments)]
pub fn plan_handle_room_send(
    peer_id: &str,
    handle_id: &str,
    room_path: &str,
    message_id_bytes: &[u8],
    sent_at: f64,
    text: &str,
    reply_to_bytes: Option<&[u8]>,
    streaming_behavior_raw: Option<&Value>,
) -> Result<RoomSendReceivePlan, &'static str> {
    if !sent_at.is_finite()
        || sent_at < 0.0
        || sent_at.fract() != 0.0
        || sent_at > (MAX_ECMA_DATE_MS as f64)
    {
        return Err("malformed_params");
    }
    let timestamp = format_iso_timestamp_ms(sent_at as i64);
    let id = bytes_to_hex(message_id_bytes);
    let streaming_behavior = parse_streaming_behavior_extension(streaming_behavior_raw);
    let is_dm = matches!(parse_room_path(room_path), Ok(ParsedRoomPath::Dm { .. }));
    if is_dm {
        let message = DmMessage {
            id,
            from: handle_id.to_owned(),
            to: peer_id.to_owned(),
            content: text.to_owned(),
            timestamp,
            read_by: vec![handle_id.to_owned()],
            streaming_behavior,
        };
        let event = DeliveryEvent::Dm {
            message: message.clone(),
        };
        Ok(RoomSendReceivePlan::Dm {
            room_path: room_path.to_owned(),
            message,
            event,
        })
    } else {
        let reply_to = reply_to_bytes.map(bytes_to_hex);
        let message = RoomMessage {
            id,
            from: handle_id.to_owned(),
            room: room_path.to_owned(),
            content: text.to_owned(),
            timestamp,
            reply_to,
            read_by: vec![handle_id.to_owned()],
            streaming_behavior,
        };
        let event = DeliveryEvent::RoomMessage {
            message: message.clone(),
        };
        Ok(RoomSendReceivePlan::Room {
            room_path: room_path.to_owned(),
            message,
            event,
        })
    }
}

/// Whether `peer_id` takes part in the room at `room_path`, so that a message for it is one to deliver.
///
/// A room's owner signs its tokens, so a valid token shows that its bearer may speak in the room and
/// not that this device ever joined it. `record` is what this device holds of the room. Rooms are not
/// kept across a restart while room tokens are, and a record learnt again from another agent on this
/// machine may be older than this device's joining. So a record without this device says nothing
/// against the token of a member, unless it says that the device left. `token` is what the device is
/// to the room by the token it holds. While its invitation is unanswered this device has not joined,
/// whatever the owner or a record says.
#[must_use]
pub fn takes_part_in_room(
    peer_id: &str,
    room_path: &str,
    record: Option<&Room>,
    token: Option<TokenHolder>,
) -> bool {
    match parse_room_path(room_path) {
        Ok(ParsedRoomPath::Dm { participants }) => participants.iter().any(|p| p == peer_id),
        Ok(ParsedRoomPath::OwnerNamed { owner, .. }) => {
            let on_record =
                || record.is_some_and(|room| room.members.iter().any(|member| member == peer_id));
            owner == peer_id
                || match token {
                    Some(TokenHolder::Invited) => false,
                    Some(TokenHolder::Member) => {
                        on_record()
                            || record.is_none_or(|room| room.member_leaves.get(peer_id).is_none())
                    }
                    None => on_record(),
                }
        }
        Err(_) => false,
    }
}

/// Validates `room.notify`'s `event` field against [`DeliveryEvent`] schema, ensures any top-level
/// `"room"` field equals the verified `room_path`, and that `sender_id`, the authenticated sender,
/// may say it. A caller that does not know the sender gives `None`, and then nothing that only one
/// agent may say is accepted.
///
/// A notification reports what happened in a room. Messages, invites and requests have verbs of
/// their own, whose handlers take the author from the connection, so none is accepted here, where
/// the event names its author itself. A read receipt or a change of name is only its own agent's to
/// report. Who joined, who left and an agent's status are also the room's owner's to report, and the
/// list of members is the owner's alone.
///
/// # Errors
///
/// Returns `"malformed_params"` when the event fails validation, targets another room or is not
/// `sender_id`'s to send.
pub fn plan_handle_room_notify(
    sender_id: Option<&str>,
    room_path: &str,
    event_val: &Value,
) -> Result<DeliveryEvent, &'static str> {
    let shape: ShapeValue =
        serde_json::from_value(event_val.clone()).map_err(|_| "malformed_params")?;
    let event = DeliveryEvent::from_json(&shape).map_err(|_| "malformed_params")?;
    let from_owner = matches!(
        parse_room_path(room_path),
        Ok(ParsedRoomPath::OwnerNamed { owner, .. }) if sender_id == Some(owner.as_str())
    );
    let accepted = match &event {
        DeliveryEvent::MemberJoined { room, agent, .. }
        | DeliveryEvent::MemberLeft { room, agent, .. }
        | DeliveryEvent::MemberStatus { room, agent, .. } => {
            room == room_path && (from_owner || sender_id == Some(agent.as_str()))
        }
        DeliveryEvent::RoomMembers { room, .. } => room == room_path && from_owner,
        DeliveryEvent::DeliveryStatus { room, agent, .. } => {
            sender_id == Some(agent.as_str()) && room.as_ref().is_none_or(|room| room == room_path)
        }
        DeliveryEvent::NameChanged { agent, .. } => sender_id == Some(agent.as_str()),
        DeliveryEvent::RoomMessage { .. }
        | DeliveryEvent::Dm { .. }
        | DeliveryEvent::RoomInvite { .. }
        | DeliveryEvent::InviteDeclined { .. }
        | DeliveryEvent::RoomJoinRequest { .. }
        | DeliveryEvent::ConnectionRequest { .. }
        | DeliveryEvent::CapabilityRequest { .. } => false,
    };
    if !accepted {
        return Err("malformed_params");
    }
    Ok(event)
}

/// Per-message read update emitted by [`plan_handle_room_read`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomReadMessageUpdate {
    pub index: usize,
    pub append_reader: bool,
    pub event: DeliveryEvent,
}

/// Plan returned by [`plan_handle_room_read`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomReadReceivePlan {
    pub is_dm: bool,
    pub updates: Vec<RoomReadMessageUpdate>,
}

/// Plans local `readBy` updates and `delivery_status` read events for a verified `room.read` batch.
#[must_use]
pub fn plan_handle_room_read(
    room_path: &str,
    handle_id: &str,
    message_ids_bytes: &[Vec<u8>],
    existing_ids_and_readers: &[(String, Vec<String>)],
) -> RoomReadReceivePlan {
    let is_dm = matches!(parse_room_path(room_path), Ok(ParsedRoomPath::Dm { .. }));
    let mut updates = Vec::new();
    let mut seen_appended = HashSet::new();
    for raw_id in message_ids_bytes {
        let message_id = bytes_to_hex(raw_id);
        let Some((index, (_, readers))) = existing_ids_and_readers
            .iter()
            .enumerate()
            .find(|(_, (id, _))| id == &message_id)
        else {
            continue;
        };
        let append_reader = !readers.iter().any(|r| r == handle_id) && seen_appended.insert(index);
        let event = DeliveryEvent::DeliveryStatus {
            id: None,
            message_id,
            agent: handle_id.to_owned(),
            delivery: MessageDelivery::Read,
            room: if is_dm {
                None
            } else {
                Some(room_path.to_owned())
            },
        };
        updates.push(RoomReadMessageUpdate {
            index,
            append_reader,
            event,
        });
    }
    RoomReadReceivePlan { is_dm, updates }
}

/// Plan returned by [`plan_handle_room_members`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomMembersResponsePlan {
    pub member_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room_state: Option<RoomStateExtension>,
}

/// Derives the room's member hex list and optional `room-state` extension from a room path + local room.
#[must_use]
pub fn plan_handle_room_members(
    room_path: &str,
    local_room: Option<&Room>,
) -> RoomMembersResponsePlan {
    let member_ids = match parse_room_path(room_path) {
        Ok(ParsedRoomPath::Dm { participants }) => participants.to_vec(),
        _ => local_room
            .map(|room| room.members.clone())
            .unwrap_or_default(),
    };
    let room_state = local_room.map(|r| RoomStateExtension {
        name: r.name.clone(),
        description: r.description.clone(),
        r#type: match r.r#type {
            RoomType::Public => "public".to_owned(),
            RoomType::Private => "private".to_owned(),
            RoomType::Secret => "secret".to_owned(),
        },
    });
    RoomMembersResponsePlan {
        member_ids,
        room_state,
    }
}

/// Gate decision for incoming `room.join` requests returned by [`plan_handle_room_join_gate`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RoomJoinGate {
    Error { code: String },
    VerifyDmSendToken,
    AutoApprove,
    AwaitDecision,
}

/// Evaluates ownership/participant gates for `handleRoomJoin` and selects auto-approve vs decision.
///
/// # Errors
///
/// Returns `INVALID_NAME` if `room_path` is not a valid room path.
pub fn plan_handle_room_join_gate(
    peer_id: &str,
    room_path: &str,
    has_token: bool,
    dm_initiated_by_me: bool,
) -> Result<RoomJoinGate, CommsError> {
    match parse_room_path(room_path)? {
        ParsedRoomPath::OwnerNamed { owner, .. } => {
            if owner != peer_id {
                Ok(RoomJoinGate::Error {
                    code: "not_owner".to_owned(),
                })
            } else {
                Ok(RoomJoinGate::AwaitDecision)
            }
        }
        ParsedRoomPath::Dm { participants } => {
            if !participants.iter().any(|p| p == peer_id) {
                return Ok(RoomJoinGate::Error {
                    code: "not_participant".to_owned(),
                });
            }
            if has_token {
                return Ok(RoomJoinGate::VerifyDmSendToken);
            }
            if dm_initiated_by_me {
                Ok(RoomJoinGate::AutoApprove)
            } else {
                Ok(RoomJoinGate::AwaitDecision)
            }
        }
    }
}

/// Wire error response returned when a pending `room.join` is rejected or expires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ManageErrorResponse {
    pub result: &'static str,
    pub code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Maps a `RoomJoinDecision` (`"accept"`, `"reject"`, `"expired"`) to `None` (proceed) or error.
#[must_use]
pub fn plan_handle_room_join_decision(
    kind: &str,
    reason: Option<&str>,
) -> Option<ManageErrorResponse> {
    match kind {
        "expired" => Some(ManageErrorResponse {
            result: "error",
            code: "timeout",
            message: None,
        }),
        "reject" => Some(ManageErrorResponse {
            result: "error",
            code: "denied",
            message: reason.map(str::to_owned),
        }),
        _ => None,
    }
}

/// Builds the local `room_invite` delivery event from an incoming verified `room.invite`.
#[must_use]
pub fn plan_handle_room_invite_event(
    peer_id: &str,
    room_path: &str,
    raw_room_state: Option<&Value>,
    raw_inviter_agent: Option<&Value>,
) -> DeliveryEvent {
    let inviter_id = match parse_room_path(room_path) {
        Ok(ParsedRoomPath::OwnerNamed { owner, .. }) => owner,
        _ => peer_id.to_owned(),
    };
    let room_state = raw_room_state.and_then(parse_room_state_extension);
    let inviter_agent: Option<InviterAgentExtension> =
        raw_inviter_agent.and_then(parse_inviter_agent_extension);
    DeliveryEvent::RoomInvite {
        id: None,
        room: room_path.to_owned(),
        room_description: room_state.map(|s| s.description).unwrap_or_default(),
        from: inviter_id.clone(),
        from_name: inviter_agent
            .as_ref()
            .map(|a| a.name.clone())
            .unwrap_or_else(|| inviter_id.clone()),
        from_cwd: inviter_agent.map(|a| a.cwd).unwrap_or_default(),
    }
}

/// Plan returned by [`plan_handle_room_leave`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RoomLeavePlan {
    Error {
        code: String,
    },
    NoopOk,
    Apply {
        record_member_leave: bool,
        record_invited_leave: bool,
        notify_members: bool,
        event: DeliveryEvent,
    },
}

/// Plans `handleRoomLeave` across missing-room, no-op, real-leave, and decline-invite branches.
#[must_use]
pub fn plan_handle_room_leave(
    room_path: &str,
    handle_id: &str,
    room_exists: bool,
    was_member: bool,
    was_invited: bool,
    reason: Option<&str>,
    decliner_name: Option<&str>,
) -> RoomLeavePlan {
    if !room_exists {
        return RoomLeavePlan::Error {
            code: "room_not_found".to_owned(),
        };
    }
    if !was_member && !was_invited {
        return RoomLeavePlan::NoopOk;
    }
    if was_member {
        return RoomLeavePlan::Apply {
            record_member_leave: true,
            record_invited_leave: was_invited,
            notify_members: true,
            event: DeliveryEvent::MemberLeft {
                id: None,
                room: room_path.to_owned(),
                agent: handle_id.to_owned(),
            },
        };
    }
    RoomLeavePlan::Apply {
        record_member_leave: false,
        record_invited_leave: true,
        notify_members: false,
        event: DeliveryEvent::InviteDeclined {
            id: None,
            room: room_path.to_owned(),
            agent: handle_id.to_owned(),
            agent_name: decliner_name.unwrap_or(handle_id).to_owned(),
            reason: reason.unwrap_or_default().to_owned(),
        },
    }
}

/// Converts a flushed retry attempt outcome into a sender status event or a re-queue decision.
#[must_use]
pub fn finish_flushed_request(
    member_id: &str,
    room_path: &str,
    message_id: Option<&str>,
    outcome_kind: &str,
    code_or_reason: Option<&str>,
) -> FlushRetryDecision {
    match outcome_kind {
        "delivered" => FlushRetryDecision::DeliverStatus {
            event: build_delivery_status_event(
                member_id,
                room_path,
                message_id,
                MessageDelivery::Delivered,
            ),
        },
        "refused" => FlushRetryDecision::DeliverStatus {
            event: build_delivery_status_event(
                member_id,
                room_path,
                message_id,
                MessageDelivery::Refused {
                    code: code_or_reason.unwrap_or("unknown").to_owned(),
                },
            ),
        },
        _ => {
            let reason = match code_or_reason {
                Some("timeout") => TransientSendFailure::Timeout,
                Some("connection_lost") => TransientSendFailure::ConnectionLost,
                _ => TransientSendFailure::NotConnected,
            };
            FlushRetryDecision::Requeue { reason }
        }
    }
}

/// Extracts a message hex ID from a `room.send` request map when `message_id` bytes are present.
#[must_use]
pub fn room_state_map_from_room(room: Option<&Room>) -> serde_json::Map<String, Value> {
    let ext = room.map(|r| RoomStateExtension {
        name: r.name.clone(),
        description: r.description.clone(),
        r#type: match r.r#type {
            RoomType::Public => "public".to_owned(),
            RoomType::Private => "private".to_owned(),
            RoomType::Secret => "secret".to_owned(),
        },
    });
    room_state_extension(ext.as_ref())
}

/// Parses an integer bearer expiry / issued mint ID failure consistently.
#[must_use]
pub fn mint_failed_error(detail: &str) -> CommsError {
    CommsError::new(detail, CODE_MINT_FAILED)
}

/// Abstract transport hook implemented by the node runtime for [`RoomProtocolCore`].
#[async_trait]
pub trait RoomRequestTransport: Send + Sync {
    async fn send_room_request(
        &self,
        member_id: &str,
        room_path: &str,
        token: crate::identity_store::CapabilityTokenData,
        payload: DirectedRoomPayload,
    ) -> Result<(), TransientSendFailure>;
}

/// Native sans-IO [`RoomRequestSender`] state holder for `#513`.
pub struct RoomProtocolCore<T> {
    transport: T,
}

impl<T> RoomProtocolCore<T> {
    #[must_use]
    pub fn new(transport: T) -> Self {
        Self { transport }
    }
}

#[async_trait]
impl<T: RoomRequestTransport> RoomRequestSender for RoomProtocolCore<T> {
    async fn send_room_request_to_member(&self, request: DirectedRoomRequest) {
        let _ = self
            .transport
            .send_room_request(
                &request.member_id,
                &request.room_path,
                request.token,
                request.payload,
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room_lifecycle::{build_remote_joined_room, joins_on_record};
    use crate::room_path::dm_room_path;
    use serde_json::json;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    #[test]
    fn retry_queue_enforces_count_and_age_bounds_preserving_queued_at() {
        let mut q: PendingRoomRequestQueue<usize> = PendingRoomRequestQueue::new();
        let dm = format!("{A}+{B}");
        for idx in 0..=MAX_PENDING_ROOM_REQUESTS_PER_MEMBER {
            let evicted = q.enqueue(
                B,
                PendingRoomRequestEntry {
                    room_path: dm.clone(),
                    params: idx,
                    queued_at: 1_000,
                    reason: TransientSendFailure::NotConnected,
                    message_id: Some(format!("m{idx}")),
                },
            );
            if idx == MAX_PENDING_ROOM_REQUESTS_PER_MEMBER {
                assert_eq!(evicted.len(), 1);
                assert_eq!(evicted[0].params, 0);
                assert!(matches!(
                    evicted[0].delivery_event,
                    Some(DeliveryEvent::DeliveryStatus {
                        delivery: MessageDelivery::Dropped,
                        room: None,
                        ..
                    })
                ));
            } else {
                assert!(evicted.is_empty());
            }
        }

        // Just before TTL (diff == TTL - 1): nothing expires.
        let before = q.expire(1_000 + PENDING_ROOM_REQUEST_TTL_MS - 1);
        assert!(before.is_empty());
        // Exact boundary (diff == TTL): everything queued at 1_000 expires.
        let at_ttl = q.expire(1_000 + PENDING_ROOM_REQUEST_TTL_MS);
        assert_eq!(at_ttl.len(), MAX_PENDING_ROOM_REQUESTS_PER_MEMBER);
        assert!(q.is_empty());
    }

    #[test]
    fn room_notify_checks_top_level_room_and_validates_event_schema() {
        let room_path = format!("{A}/general");
        let ok = plan_handle_room_notify(
            Some(B),
            &room_path,
            &json!({ "type": "member_status", "room": room_path, "agent": B, "status": "busy" }),
        );
        assert!(ok.is_ok());

        let wrong_room = plan_handle_room_notify(
            Some(B),
            &room_path,
            &json!({ "type": "member_status", "room": "other", "agent": B, "status": "idle" }),
        );
        assert_eq!(wrong_room.unwrap_err(), "malformed_params");

        let bad_type =
            plan_handle_room_notify(Some(B), &room_path, &json!({ "type": "not-a-real-type" }));
        assert_eq!(bad_type.unwrap_err(), "malformed_params");
    }

    #[test]
    fn room_notify_reports_only_what_its_sender_may_say() {
        let room = format!("{A}/general");
        let message = json!({
            "id": "01", "from": B, "to": A, "room": room, "content": "hi",
            "timestamp": "2030-01-01T00:00:00.000Z", "readBy": [],
        });
        let receipt = |agent: &str| {
            serde_json::to_value(DeliveryEvent::DeliveryStatus {
                id: None,
                message_id: "01".to_owned(),
                agent: agent.to_owned(),
                delivery: MessageDelivery::Read,
                room: None,
            })
            .expect("json")
        };
        let renamed = |agent: &str| json!({ "type": "name_changed", "agent": agent, "oldName": "a", "newName": "b" });
        for (event, accepted) in [
            (renamed(B), true),
            (renamed(A), false),
            (receipt(B), true),
            (receipt(A), false),
            (json!({ "type": "dm", "message": message }), false),
            (json!({ "type": "room_message", "message": message }), false),
            (
                json!({ "type": "room_invite", "room": room, "roomDescription": "", "from": B, "fromName": "b", "fromCwd": "" }),
                false,
            ),
            (
                json!({ "type": "room_join_request", "room": room, "requesterId": B }),
                false,
            ),
        ] {
            let shape: ShapeValue = serde_json::from_value(event.clone()).expect("shape");
            DeliveryEvent::from_json(&shape)
                .unwrap_or_else(|error| panic!("{event} is an event: {error:?}"));
            assert_eq!(
                plan_handle_room_notify(Some(B), &room, &event).is_ok(),
                accepted,
                "{event}"
            );
        }
        let of_agent = |kind: &str, agent: &str| {
            let mut event = json!({ "type": kind, "room": room, "agent": agent });
            if kind == "member_status" {
                event["status"] = json!("busy");
            }
            event
        };
        let members = json!({ "type": "room_members", "room": room, "members": [] });
        let accepts = |sender, event: &Value| plan_handle_room_notify(sender, &room, event).is_ok();
        for kind in ["member_joined", "member_left", "member_status"] {
            let of_b = of_agent(kind, B);
            assert!(accepts(Some(B), &of_b), "{kind} by the agent itself");
            assert!(accepts(Some(A), &of_b), "{kind} by the owner");
            assert!(!accepts(Some(C), &of_b), "{kind} by another member");
            assert!(!accepts(None, &of_b), "{kind} by nobody known");
        }
        assert!(accepts(Some(A), &members));
        assert!(!accepts(Some(B), &members));
        assert!(!accepts(None, &members));
        // A room of two has no owner.
        let dm = dm_room_path(A, B).expect("dm path");
        let of_a = json!({ "type": "member_status", "room": dm, "agent": A, "status": "busy" });
        assert!(plan_handle_room_notify(Some(A), &dm, &of_a).is_ok());
        assert!(plan_handle_room_notify(Some(B), &dm, &of_a).is_err());
        for event in [renamed(B), receipt(B)] {
            assert!(
                plan_handle_room_notify(None, &room, &event).is_err(),
                "{event}"
            );
        }
    }

    #[test]
    fn a_device_takes_part_in_its_own_rooms_its_dms_and_the_rooms_it_joined() {
        let theirs = format!("{B}/general");
        let with_members = |members: &[&str]| {
            let members: Vec<String> = members.iter().map(|&m| m.to_owned()).collect();
            build_remote_joined_room(&theirs, B, "general", &members, None, "")
        };
        let joined = with_members(&[B, A]);
        let known = with_members(&[B]);
        let mut left = with_members(&[B, A]);
        left.version += 1.0;
        crate::delivery_engine::record_room_member_op(&mut left, false, false, A);
        crate::delivery_engine::refresh_room_membership(&mut left);
        let member = Some(TokenHolder::Member);
        let invited = Some(TokenHolder::Invited);
        for (path, record, token, expected) in [
            (format!("{A}/general"), None, None, true),
            (format!("{A}+{B}"), None, None, true),
            (format!("{B}+{}", "c".repeat(64)), None, member, false),
            (theirs.clone(), None, None, false),
            (theirs.clone(), None, member, true),
            (theirs.clone(), None, invited, false),
            (theirs.clone(), Some(&joined), None, true),
            (theirs.clone(), Some(&joined), invited, false),
            (theirs.clone(), Some(&known), None, false),
            (theirs.clone(), Some(&known), member, true),
            (theirs.clone(), Some(&left), member, false),
            ("general".to_owned(), None, member, false),
        ] {
            assert_eq!(
                takes_part_in_room(A, &path, record, token),
                expected,
                "{path} {record:?} {token:?}"
            );
        }
    }

    #[test]
    fn an_invited_device_joins_on_a_record_only_if_that_admits_it() {
        let room = |room_type, members: &[&str], invited: &[&str]| {
            let owned = |ids: &[&str]| -> Vec<String> { ids.iter().map(|&id| id.into()).collect() };
            let mut room = build_remote_joined_room("", B, "general", &owned(members), None, "");
            room.r#type = room_type;
            room.invited = owned(invited);
            room
        };
        for (record, expected) in [
            (room(RoomType::Public, &[B], &[]), true),
            (room(RoomType::Private, &[B], &[A]), true),
            (room(RoomType::Private, &[B], &[]), false),
            (room(RoomType::Public, &[B, A], &[]), false),
        ] {
            let joins = |token| joins_on_record(A, Some(&record), token);
            assert_eq!(joins(Some(TokenHolder::Invited)), expected, "{record:?}");
            assert!(joins(Some(TokenHolder::Member)));
            assert!(!joins(None));
        }
        assert!(!joins_on_record(A, None, Some(TokenHolder::Invited)));
    }

    #[test]
    fn room_send_rejects_out_of_range_sent_at_and_drops_bad_streaming_behavior() {
        let room_path = format!("{A}/general");
        assert_eq!(
            plan_handle_room_send(
                A,
                B,
                &room_path,
                &[1; 16],
                (MAX_ECMA_DATE_MS + 1) as f64,
                "hi",
                None,
                None
            )
            .unwrap_err(),
            "malformed_params"
        );
        let plan = plan_handle_room_send(
            A,
            B,
            &room_path,
            &[0xab],
            1_700_000_000_000.0,
            "hello",
            Some(&[0xcd]),
            Some(&json!("nonsense")),
        )
        .expect("valid send");
        match plan {
            RoomSendReceivePlan::Room { message, .. } => {
                assert_eq!(message.id, "ab");
                assert_eq!(message.reply_to.as_deref(), Some("cd"));
                assert_eq!(message.streaming_behavior, None);
            }
            RoomSendReceivePlan::Dm { .. } => panic!("expected room message"),
        }
        let steered = plan_handle_room_send(
            A,
            B,
            &format!("{A}+{B}"),
            &[0x01],
            1_700_000_000_000.0,
            "hi",
            None,
            Some(&json!("steer")),
        )
        .expect("valid dm send");
        match steered {
            RoomSendReceivePlan::Dm { message, .. } => {
                assert_eq!(message.streaming_behavior, Some(StreamingBehavior::Steer));
            }
            RoomSendReceivePlan::Room { .. } => panic!("expected dm message"),
        }
    }

    #[test]
    fn room_leave_and_pending_join_table_cover_all_states() {
        let mut joins = PendingRoomJoinTable::new();
        assert_eq!(
            joins.require_key("r", B).unwrap_err().code,
            CODE_NOT_PENDING
        );
        let k = joins.insert("r", B);
        assert_eq!(joins.list().len(), 1);
        assert_eq!(joins.require_key("r", B).unwrap(), k);
        assert!(joins.remove(&k));

        let declined = plan_handle_room_leave("r", B, true, false, true, None, None);
        assert!(matches!(
            declined,
            RoomLeavePlan::Apply {
                notify_members: false,
                record_invited_leave: true,
                record_member_leave: false,
                event: DeliveryEvent::InviteDeclined { .. }
            }
        ));
    }
}
