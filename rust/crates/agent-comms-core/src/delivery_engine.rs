//! Sans-IO delivery engine: queued/local delivery, room membership CRDT merge, state sync,
//! patch application, FIFO local delivery dedup, and directed `room.notify` / `room.read` plans (`#501`).

use crate::bridge_pure::is_actionable_event;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashSet, VecDeque};

use agent_comms_types::{
    AgentIdentity, AgentStatus, CommsError, DeliveryEvent, DmMessage, MeshMessage, MeshStatePatch,
    MessageDelivery, OrderedMap, Room, RoomMessage, SerialisedState, parse_display_name,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wire_mesh_kernel::domain::room_path::bytes_from_hex;

use crate::identity_store::{
    CapabilityTokenData, IdentitySlot, SlotStore, deserialize_token, load_room_tokens,
};
use crate::mesh_store_shared::{MAX_QUEUED_DELIVERIES_PER_AGENT, merge_message_histories};
use crate::name_claim::format_ecma_number;
use crate::room_path::dm_room_path;

/// Cap on per-process local delivery deduplication keys (`MAX_LOCAL_DELIVERY_DEDUP_KEYS`).
pub const MAX_LOCAL_DELIVERY_DEDUP_KEYS: usize = 50;

/// Directed room-domain payload produced by [`DeliveryEngineCore`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "verb")]
pub enum DirectedRoomPayload {
    #[serde(rename = "room.notify")]
    RoomNotify { event: DeliveryEvent },
    #[serde(rename = "room.read")]
    RoomRead { messages: Vec<Vec<u8>>, at: u64 },
}

/// Parameters for a directed room request dispatched via [`RoomRequestSender`].
#[derive(Clone, Debug, PartialEq)]
pub struct DirectedRoomRequest {
    pub member_id: String,
    pub room_path: String,
    pub token: CapabilityTokenData,
    pub payload: DirectedRoomPayload,
}

/// Abstract directed room-request sender implemented by the room protocol (`#505`).
#[async_trait]
pub trait RoomRequestSender: Send + Sync {
    async fn send_room_request_to_member(&self, request: DirectedRoomRequest);
}

/// Decodes a lowercase even-length hex message ID string to raw bytes (`wire-mesh-core` `bytes_from_hex`).
///
/// # Errors
///
/// Returns a message describing the malformed hex input if `hex` has odd length or non-hex bytes.
pub fn decode_message_id_hex(hex: &str) -> Result<Vec<u8>, String> {
    bytes_from_hex(hex).ok_or_else(|| format!("Invalid lowercase hex message id: {hex:?}"))
}

fn push_ecma_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else if let Some(f) = n.as_f64() {
                out.push_str(&format_ecma_number(f));
            } else {
                out.push_str("null");
            }
        }
        Value::String(s) => {
            out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()));
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                push_ecma_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (idx, (k, v)) in map.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_owned()));
                out.push(':');
                push_ecma_json(v, out);
            }
            out.push('}');
        }
    }
}

/// Canonical deterministic JSON key for a [`DeliveryEvent`] (key-sorted, JS-exact numbers).
#[must_use]
pub fn canonical_event_key(event: &DeliveryEvent) -> String {
    let Ok(val) = serde_json::to_value(event) else {
        return String::new();
    };
    let mut out = String::new();
    push_ecma_json(&val, &mut out);
    out
}

/// Computes how many oldest entries must be trimmed from a queue of `queue_len` items to enforce
/// [`MAX_QUEUED_DELIVERIES_PER_AGENT`].
#[must_use]
pub const fn delivery_queue_evict_count(queue_len: usize) -> usize {
    queue_len.saturating_sub(MAX_QUEUED_DELIVERIES_PER_AGENT)
}

/// Appends `event` to `queue`, holding it to [`MAX_QUEUED_DELIVERIES_PER_AGENT`] by evicting the
/// oldest informational entry, or the oldest of all when every one asks to be acted on.
pub fn append_delivery_queue(queue: &mut Vec<DeliveryEvent>, event: DeliveryEvent) {
    queue.push(event);
    for _ in 0..delivery_queue_evict_count(queue.len()) {
        let oldest = queue
            .iter()
            .position(|queued| !is_actionable_event(queued))
            .unwrap_or(0);
        queue.remove(oldest);
    }
}

/// How many handed-over events are remembered, so that copies other peers still queue are not
/// offered again: ten full queues' worth.
const HANDED_OVER_MEMORY: usize = 10 * MAX_QUEUED_DELIVERIES_PER_AGENT;

/// Assign once before queueing and encoding, so retries carry the same occurrence ID.
fn assign_occurrence_id(event: &mut DeliveryEvent, host: &dyn crate::host::Host) {
    let id = match event {
        DeliveryEvent::RoomInvite { id, .. }
        | DeliveryEvent::MemberJoined { id, .. }
        | DeliveryEvent::MemberLeft { id, .. }
        | DeliveryEvent::RoomMembers { id, .. }
        | DeliveryEvent::MemberStatus { id, .. }
        | DeliveryEvent::DeliveryStatus { id, .. }
        | DeliveryEvent::InviteDeclined { id, .. }
        | DeliveryEvent::NameChanged { id, .. } => id,
        _ => return,
    };
    if id.is_none() {
        *id = crate::nanoid::nanoid(host, crate::nanoid::DEFAULT_NANOID_SIZE).ok();
    }
}

/// An equal legacy event without its own ID can be a new occurrence.
fn has_own_id(event: &DeliveryEvent) -> bool {
    matches!(
        event,
        DeliveryEvent::RoomMessage { .. }
            | DeliveryEvent::Dm { .. }
            | DeliveryEvent::CapabilityRequest { .. }
            | DeliveryEvent::RoomInvite { id: Some(_), .. }
            | DeliveryEvent::MemberJoined { id: Some(_), .. }
            | DeliveryEvent::MemberLeft { id: Some(_), .. }
            | DeliveryEvent::RoomMembers { id: Some(_), .. }
            | DeliveryEvent::MemberStatus { id: Some(_), .. }
            | DeliveryEvent::DeliveryStatus { id: Some(_), .. }
            | DeliveryEvent::InviteDeclined { id: Some(_), .. }
            | DeliveryEvent::NameChanged { id: Some(_), .. }
    )
}

fn handed_over_key(event: &DeliveryEvent) -> [u8; 32] {
    Sha256::digest(canonical_event_key(event).as_bytes()).into()
}

/// Merges two per-agent operation stamp maps by keeping the strictly highest revision per agent.
#[must_use]
pub fn merge_member_ops(local: &OrderedMap<f64>, incoming: &OrderedMap<f64>) -> OrderedMap<f64> {
    let mut merged = local.clone();
    for (id, stamp) in incoming.iter() {
        let current = merged.get(id).copied().unwrap_or(0.0);
        if *stamp > current {
            merged.set(id.clone(), *stamp);
        }
    }
    merged
}

/// Re-derives `members` and `invited` from per-agent join/leave stamps (strictly greater wins, so
/// equal-revision leave beats join). Preserves insertion order of first join.
pub fn refresh_room_membership(room: &mut Room) {
    room.members = room
        .member_joins
        .iter()
        .filter(|(id, join)| *join > room.member_leaves.get(id).copied().unwrap_or(0.0))
        .map(|(id, _)| id.clone())
        .collect();
    room.invited = room
        .invited_joins
        .iter()
        .filter(|(id, join)| *join > room.invited_leaves.get(id).copied().unwrap_or(0.0))
        .map(|(id, _)| id.clone())
        .collect();
}

/// Stamps `room.version` into the target membership list's join or leave map for `agent_id`.
pub fn record_room_member_op(room: &mut Room, is_invited: bool, is_join: bool, agent_id: &str) {
    let stamp = room.version;
    let map = match (is_invited, is_join) {
        (false, true) => &mut room.member_joins,
        (false, false) => &mut room.member_leaves,
        (true, true) => &mut room.invited_joins,
        (true, false) => &mut room.invited_leaves,
    };
    map.set(agent_id.to_owned(), stamp);
}

/// Merges an incoming [`Room`] record into `existing` (or inserts `incoming` after refreshing views).
#[must_use]
pub fn merge_room_records(existing: Option<&Room>, mut incoming: Room) -> Room {
    let Some(local) = existing else {
        refresh_room_membership(&mut incoming);
        return incoming;
    };
    let mut merged = Room {
        id: local.id.clone(),
        version: local.version.max(incoming.version),
        name: incoming.name,
        r#type: incoming.r#type,
        owner: incoming.owner,
        created_at: incoming.created_at,
        description: incoming.description,
        members: local.members.clone(),
        invited: local.invited.clone(),
        member_joins: merge_member_ops(&local.member_joins, &incoming.member_joins),
        member_leaves: merge_member_ops(&local.member_leaves, &incoming.member_leaves),
        invited_joins: merge_member_ops(&local.invited_joins, &incoming.invited_joins),
        invited_leaves: merge_member_ops(&local.invited_leaves, &incoming.invited_leaves),
    };
    refresh_room_membership(&mut merged);
    merged
}

/// Applies a gossiped presence status to `existing`, returning the bumped updated record on change.
#[must_use]
pub fn plan_presence_advert(
    existing: Option<&AgentIdentity>,
    status: AgentStatus,
) -> Option<AgentIdentity> {
    let current = existing?;
    if current.status == status {
        return None;
    }
    let mut updated = current.clone();
    updated.status = status;
    updated.version += 1.0;
    Some(updated)
}

/// Merges an incoming `agent_upsert` agent record, rejecting invalid display names and stale copies.
#[must_use]
pub fn plan_agent_upsert(
    existing: Option<&AgentIdentity>,
    mut incoming: AgentIdentity,
) -> Option<AgentIdentity> {
    if parse_display_name(&incoming.name).as_deref() != Some(incoming.name.as_str()) {
        return None;
    }
    if let Some(local) = existing {
        if incoming.version < local.version {
            return None;
        }
        if incoming.version == local.version {
            for r in &local.subscribed_rooms {
                if !incoming.subscribed_rooms.contains(r) {
                    incoming.subscribed_rooms.push(r.clone());
                }
            }
        }
    }
    Some(incoming)
}

/// Outcome of handling an `agent_offline` patch or snapshot entry for `agent_id`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentOfflinePlan {
    NotFound,
    MarkOffline { agent: AgentIdentity },
    ReassertOwn { agent: AgentIdentity },
}

/// Computes the response to an incoming `agent_offline` patch for `agent_id`.
#[must_use]
pub fn plan_agent_offline(
    peer_id: &str,
    existing: Option<&AgentIdentity>,
    agent_id: &str,
) -> AgentOfflinePlan {
    let Some(local) = existing else {
        return AgentOfflinePlan::NotFound;
    };
    if agent_id == peer_id && local.status != AgentStatus::Offline {
        let mut own = local.clone();
        own.version += 1.0;
        return AgentOfflinePlan::ReassertOwn { agent: own };
    }
    let mut updated = local.clone();
    updated.status = AgentStatus::Offline;
    updated.version += 1.0;
    AgentOfflinePlan::MarkOffline { agent: updated }
}

/// Computes whether a `room_upsert` patch should be merged (`None` when strictly behind local version).
#[must_use]
pub fn plan_room_upsert(existing: Option<&Room>, incoming: Room) -> Option<Room> {
    if let Some(local) = existing
        && incoming.version < local.version
    {
        return None;
    }
    Some(merge_room_records(existing, incoming))
}

/// Record/eviction decision produced for `localDeliveryKeys` deduplication.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DedupDecision {
    pub fire: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evict_key: Option<String>,
    pub schedule_mark_read: bool,
}

fn check_and_record_dedup_key(
    local_keys: &[String],
    event_key: String,
    is_shut_down: bool,
) -> DedupDecision {
    if local_keys.iter().any(|k| k == &event_key) {
        return DedupDecision {
            fire: false,
            event_key: None,
            evict_key: None,
            schedule_mark_read: false,
        };
    }
    let evict_key = if local_keys.len() + 1 > MAX_LOCAL_DELIVERY_DEDUP_KEYS {
        local_keys.first().cloned()
    } else {
        None
    };
    DedupDecision {
        fire: true,
        event_key: Some(event_key),
        evict_key,
        schedule_mark_read: !is_shut_down,
    }
}

/// Decides local delivery + timer scheduling for `applyPatch({ type: "delivery", ... })`.
#[must_use]
pub fn plan_apply_patch_delivery(
    peer_id: &str,
    agent_id: &str,
    has_on_delivery: bool,
    event: &DeliveryEvent,
    local_keys: &[String],
    is_shut_down: bool,
) -> DedupDecision {
    if agent_id != peer_id || !has_on_delivery {
        return DedupDecision {
            fire: false,
            event_key: None,
            evict_key: None,
            schedule_mark_read: false,
        };
    }
    check_and_record_dedup_key(local_keys, canonical_event_key(event), is_shut_down)
}

/// Local delivery decision for `fireLocalDelivery` (includes `readBy` filter & queue removal).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FireLocalDeliveryDecision {
    pub fire: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evict_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_queue_index: Option<usize>,
    pub schedule_mark_read: bool,
}

/// Returns whether `event` is a `room_message` or `dm` already containing `agent_id` in `readBy`.
#[must_use]
pub fn is_event_already_read(agent_id: &str, event: &DeliveryEvent) -> bool {
    match event {
        DeliveryEvent::RoomMessage { message } => message.read_by.iter().any(|id| id == agent_id),
        DeliveryEvent::Dm { message } => message.read_by.iter().any(|id| id == agent_id),
        _ => false,
    }
}

/// Computes `fireLocalDelivery` actions, checking `readBy`, 50-key FIFO dedup, queue removal, and timer.
#[must_use]
pub fn plan_fire_local_delivery(
    peer_id: &str,
    agent_id: &str,
    has_on_delivery: bool,
    event: &DeliveryEvent,
    queued: &[DeliveryEvent],
    local_keys: &[String],
    is_shut_down: bool,
) -> FireLocalDeliveryDecision {
    if agent_id != peer_id || !has_on_delivery || is_event_already_read(agent_id, event) {
        return FireLocalDeliveryDecision {
            fire: false,
            event_key: None,
            evict_key: None,
            remove_queue_index: None,
            schedule_mark_read: false,
        };
    }
    let event_key = canonical_event_key(event);
    let dedup = check_and_record_dedup_key(local_keys, event_key.clone(), is_shut_down);
    if !dedup.fire {
        return FireLocalDeliveryDecision {
            fire: false,
            event_key: None,
            evict_key: None,
            remove_queue_index: None,
            schedule_mark_read: false,
        };
    }
    let remove_queue_index = queued
        .iter()
        .position(|queued_event| canonical_event_key(queued_event) == event_key);
    FireLocalDeliveryDecision {
        fire: true,
        event_key: dedup.event_key,
        evict_key: dedup.evict_key,
        remove_queue_index,
        schedule_mark_read: dedup.schedule_mark_read,
    }
}

/// Target dispatch planned for a single member delivery.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DeliverToMemberPlan {
    Local {
        agent_id: String,
        event: DeliveryEvent,
    },
    RemoteNotify {
        member_id: String,
        room_path: String,
        event: DeliveryEvent,
    },
}

/// Plans `deliverToMember` routing (local fire vs remote `room.notify`).
#[must_use]
pub fn plan_deliver_to_member(
    peer_id: &str,
    member_id: &str,
    room_path: &str,
    event: DeliveryEvent,
) -> DeliverToMemberPlan {
    if member_id == peer_id {
        DeliverToMemberPlan::Local {
            agent_id: member_id.to_owned(),
            event,
        }
    } else {
        DeliverToMemberPlan::RemoteNotify {
            member_id: member_id.to_owned(),
            room_path: room_path.to_owned(),
            event,
        }
    }
}

/// Plans `deliverToRoom` across current room members excluding `exclude_agent`.
#[must_use]
pub fn plan_deliver_to_room(
    peer_id: &str,
    room_id: &str,
    members: &[String],
    event: &DeliveryEvent,
    exclude_agent: Option<&str>,
) -> Vec<DeliverToMemberPlan> {
    let mut plans = Vec::new();
    for member_id in members {
        if exclude_agent == Some(member_id.as_str()) {
            continue;
        }
        plans.push(plan_deliver_to_member(
            peer_id,
            member_id,
            room_id,
            event.clone(),
        ));
    }
    plans
}

/// Plans `notifyRoomsOfStatus` deliveries across every subscribed room whose state is present.
#[must_use]
pub fn plan_notify_rooms_of_status(
    peer_id: &str,
    agent_id: &str,
    status: AgentStatus,
    subscribed_rooms: &[(String, Vec<String>)],
) -> Vec<DeliverToMemberPlan> {
    let mut plans = Vec::new();
    for (room_id, members) in subscribed_rooms {
        let event = DeliveryEvent::MemberStatus {
            id: None,
            room: room_id.clone(),
            agent: agent_id.to_owned(),
            status,
        };
        plans.extend(plan_deliver_to_room(
            peer_id, room_id, members, &event, None,
        ));
    }
    plans
}

/// Plans `notifyRoomsOfNameChange` deliveries to every subscribed room and the renamed agent itself.
///
/// # Errors
///
/// Returns `INVALID_NAME` if `dm_room_path(peer_id, agent_id)` fails for a remote agent.
pub fn plan_notify_rooms_of_name_change(
    peer_id: &str,
    agent_id: &str,
    old_name: &str,
    new_name: &str,
    subscribed_rooms: &[(String, Vec<String>)],
) -> Result<Vec<DeliverToMemberPlan>, CommsError> {
    let event = DeliveryEvent::NameChanged {
        id: None,
        agent: agent_id.to_owned(),
        old_name: old_name.to_owned(),
        new_name: new_name.to_owned(),
    };
    let mut plans = Vec::new();
    for (room_id, members) in subscribed_rooms {
        plans.extend(plan_deliver_to_room(
            peer_id,
            room_id,
            members,
            &event,
            Some(agent_id),
        ));
    }
    if agent_id == peer_id {
        plans.push(DeliverToMemberPlan::Local {
            agent_id: agent_id.to_owned(),
            event,
        });
    } else {
        let path = dm_room_path(peer_id, agent_id)?;
        plans.push(DeliverToMemberPlan::RemoteNotify {
            member_id: agent_id.to_owned(),
            room_path: path,
            event,
        });
    }
    Ok(plans)
}

/// Locates a message by `message_id` either inside `room` or across all DM histories.
#[must_use]
pub fn find_message_location(
    messages: &OrderedMap<Vec<RoomMessage>>,
    dms: &OrderedMap<Vec<DmMessage>>,
    message_id: &str,
    room: Option<&str>,
) -> Option<(String, String)> {
    if let Some(room_id) = room {
        let list = messages.get(room_id)?;
        let msg = list.iter().find(|m| m.id == message_id)?;
        return Some((room_id.to_owned(), msg.from.clone()));
    }
    for (key, list) in dms.iter() {
        if let Some(msg) = list.iter().find(|m| m.id == message_id) {
            return Some((key.clone(), msg.from.clone()));
        }
    }
    None
}

/// Plans emitting a `delivery_status` notification to the sender of `message_id`.
#[must_use]
pub fn plan_emit_delivery_status(
    peer_id: &str,
    message_id: &str,
    agent_id: &str,
    delivery: MessageDelivery,
    room: Option<&str>,
    location: Option<(String, String)>,
) -> Option<DeliverToMemberPlan> {
    let (room_path, sender_id) = location?;
    let event = DeliveryEvent::DeliveryStatus {
        id: None,
        message_id: message_id.to_owned(),
        agent: agent_id.to_owned(),
        delivery,
        room: room.map(str::to_owned),
    };
    Some(plan_deliver_to_member(
        peer_id, &sender_id, &room_path, event,
    ))
}

/// Read-receipt execution plan produced by [`plan_mark_read`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkReadPlan {
    pub append_read_by: bool,
    pub send_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id_bytes: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

/// Plans `markRead` for an already-located message.
///
/// # Errors
///
/// Returns an error string if a remote read receipt needs to be sent and `message_id` is not valid
/// even-length lowercase hex.
pub fn plan_mark_read(
    message_id: &str,
    read_by: &str,
    room_path: &str,
    sender_id: &str,
    already_read: bool,
    has_token: bool,
    now_ms: u64,
) -> Result<MarkReadPlan, String> {
    let append_read_by = !already_read;
    if sender_id == read_by || !has_token {
        return Ok(MarkReadPlan {
            append_read_by,
            send_remote: false,
            member_id: None,
            room_path: None,
            message_id_bytes: None,
            at: None,
        });
    }
    let bytes = decode_message_id_hex(message_id)?;
    Ok(MarkReadPlan {
        append_read_by,
        send_remote: true,
        member_id: Some(sender_id.to_owned()),
        room_path: Some(room_path.to_owned()),
        message_id_bytes: Some(bytes),
        at: Some(now_ms),
    })
}

/// Message reference queued for `markRead` during `drainDelivery`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainMarkReadTarget {
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
}

/// Extracts ordered mark-read targets for all `room_message` and `dm` events in `events`.
#[must_use]
pub fn plan_drain_delivery(events: &[DeliveryEvent]) -> Vec<DrainMarkReadTarget> {
    let mut targets = Vec::new();
    for event in events {
        match event {
            DeliveryEvent::RoomMessage { message } => targets.push(DrainMarkReadTarget {
                message_id: message.id.clone(),
                room: Some(message.room.clone()),
            }),
            DeliveryEvent::Dm { message } => targets.push(DrainMarkReadTarget {
                message_id: message.id.clone(),
                room: None,
            }),
            _ => {}
        }
    }
    targets
}

/// Input local state slice for [`plan_state_sync`].
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverySyncLocalState {
    pub agents: OrderedMap<AgentIdentity>,
    pub rooms: OrderedMap<Room>,
    pub messages: OrderedMap<Vec<Value>>,
    pub dms: OrderedMap<Vec<Value>>,
    pub delivery_queues: OrderedMap<Vec<DeliveryEvent>>,
}

/// Replay delivery event emitted by [`plan_state_sync`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayDeliveryItem {
    pub agent_id: String,
    pub event: DeliveryEvent,
}

/// Output updates produced by [`plan_state_sync`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSyncPlan {
    pub updated_agents: OrderedMap<AgentIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reassert_own: Option<AgentIdentity>,
    pub updated_rooms: OrderedMap<Room>,
    pub updated_messages: OrderedMap<Vec<Value>>,
    pub updated_dms: OrderedMap<Vec<Value>>,
    pub updated_queues: OrderedMap<Vec<DeliveryEvent>>,
    pub replays: Vec<ReplayDeliveryItem>,
}

/// Computes merged state updates and replayable deliveries for `applyStateSync`.
#[must_use]
pub fn plan_state_sync(
    peer_id: &str,
    local: &DeliverySyncLocalState,
    incoming: &SerialisedState,
) -> StateSyncPlan {
    let mut updated_agents = OrderedMap::default();
    let mut reassert_own: Option<AgentIdentity> = None;

    for (id, incoming_agent) in incoming.agents.iter() {
        let local_agent = local.agents.get(id);
        if let Some(existing) = local_agent
            && incoming_agent.version < existing.version
        {
            continue;
        }
        if let Some(own) = local_agent
            && id == peer_id
        {
            if own.status != AgentStatus::Offline && incoming_agent.status == AgentStatus::Offline {
                let mut reasserted = own.clone();
                reasserted.version = reasserted.version.max(incoming_agent.version) + 1.0;
                reassert_own = Some(reasserted.clone());
                updated_agents.set(id.clone(), reasserted);
            }
            continue;
        }
        let mut merged = incoming_agent.clone();
        if let Some(existing) = local_agent
            && existing.version == merged.version
        {
            for r in &existing.subscribed_rooms {
                if !merged.subscribed_rooms.contains(r) {
                    merged.subscribed_rooms.push(r.clone());
                }
            }
        }
        updated_agents.set(id.clone(), merged);
    }

    let mut effective_rooms = local.rooms.clone();
    let mut updated_rooms = OrderedMap::default();
    for (id, incoming_room) in incoming.rooms.iter() {
        let existing = effective_rooms.get(id);
        if let Some(local_room) = existing
            && incoming_room.version < local_room.version
        {
            continue;
        }
        let merged = merge_room_records(existing, incoming_room.clone());
        effective_rooms.set(id.clone(), merged.clone());
        updated_rooms.set(id.clone(), merged);
    }

    let mut updated_messages = OrderedMap::default();
    for (id, msgs) in incoming.messages.iter() {
        let incoming_vals: Vec<Value> = msgs
            .iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect();
        match local.messages.get(id) {
            None => updated_messages.set(id.clone(), incoming_vals),
            Some(existing) => {
                updated_messages.set(
                    id.clone(),
                    merge_message_histories(existing, &incoming_vals),
                );
            }
        }
    }

    let mut updated_dms = OrderedMap::default();
    for (id, dm_msgs) in incoming.dms.iter() {
        let incoming_vals: Vec<Value> = dm_msgs
            .iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect();
        match local.dms.get(id) {
            None => updated_dms.set(id.clone(), incoming_vals),
            Some(existing) => {
                updated_dms.set(
                    id.clone(),
                    merge_message_histories(existing, &incoming_vals),
                );
            }
        }
    }

    let mut updated_queues = OrderedMap::default();
    let mut replays = Vec::new();
    for (agent_id, events) in incoming.delivery_queues.iter() {
        let mut queue = local
            .delivery_queues
            .get(agent_id)
            .cloned()
            .unwrap_or_default();
        let seen: HashSet<String> = queue.iter().map(canonical_event_key).collect();
        let mut changed = false;
        for event in events {
            let key = canonical_event_key(event);
            if seen.contains(&key) {
                continue;
            }
            append_delivery_queue(&mut queue, event.clone());
            changed = true;
            match event {
                DeliveryEvent::RoomMessage { .. } | DeliveryEvent::Dm { .. } => {
                    replays.push(ReplayDeliveryItem {
                        agent_id: agent_id.clone(),
                        event: event.clone(),
                    });
                }
                DeliveryEvent::RoomInvite { room, .. } => {
                    let still_invited = effective_rooms
                        .get(room)
                        .is_some_and(|r| r.invited.iter().any(|id| id == agent_id));
                    if still_invited {
                        replays.push(ReplayDeliveryItem {
                            agent_id: agent_id.clone(),
                            event: event.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        if changed {
            updated_queues.set(agent_id.clone(), queue);
        }
    }

    StateSyncPlan {
        updated_agents,
        reassert_own,
        updated_rooms,
        updated_messages,
        updated_dms,
        updated_queues,
        replays,
    }
}

/// Sans-IO effect emitted by [`DeliveryEngineCore`].
#[derive(Clone, Debug, PartialEq)]
pub enum DeliveryEffect {
    DeliverLocally {
        agent_id: String,
        event: DeliveryEvent,
    },
    ScheduleMarkReadTimer {
        timer_id: u64,
        message_id: String,
        read_by: String,
        room: Option<String>,
    },
    CancelMarkReadTimers(Vec<u64>),
    BroadcastStateUpdate(MeshMessage),
    NotifyPatch(MeshStatePatch),
    SendRoomRequest(DirectedRoomRequest),
    /// An event for this peer reached its queue, for listeners that watch without consuming it.
    ObserveDelivery {
        agent_id: String,
        event: DeliveryEvent,
    },
}

/// Full sans-IO `DeliveryEngine` holding convergent mesh state, delivery queues, FIFO dedup keys,
/// and mark-read timer handles (`#501`).
#[derive(Clone, Debug, Default)]
pub struct DeliveryEngineCore {
    pub peer_id: String,
    pub agents: crate::known_agents::KnownAgents,
    pub rooms: OrderedMap<Room>,
    pub messages: OrderedMap<Vec<RoomMessage>>,
    pub dms: OrderedMap<Vec<DmMessage>>,
    pub delivery_queues: OrderedMap<Vec<DeliveryEvent>>,
    pub local_delivery_keys: VecDeque<String>,
    pending_timers: BTreeMap<u64, DrainMarkReadTarget>,
    next_timer_id: u64,
    pub shut_down: bool,
    pub has_on_delivery: bool,
    pub has_on_patch: bool,
    /// Whether anything watches arrivals without consuming them (see [`DeliveryEffect::ObserveDelivery`]).
    pub has_delivery_observer: bool,
    observed_delivery_keys: VecDeque<String>,
    /// Digests of events a listener or consumer has had, oldest first.
    handed_over: VecDeque<[u8; 32]>,
}

/// Slot/host context required when loading persisted room capability tokens for directed requests.
pub struct DeliveryTokenEnv<'a> {
    pub slot_store: &'a SlotStore,
    pub host: &'a dyn crate::host::Host,
    pub slot: &'a IdentitySlot,
}

impl DeliveryEngineCore {
    #[must_use]
    pub fn new(peer_id: impl Into<String>) -> Self {
        Self {
            peer_id: peer_id.into(),
            next_timer_id: 1,
            ..Self::default()
        }
    }

    /// Cancels all pending auto-mark-read timers on shutdown.
    pub fn shutdown(&mut self) -> Vec<DeliveryEffect> {
        self.shut_down = true;
        if self.pending_timers.is_empty() {
            return Vec::new();
        }
        let cancelled: Vec<u64> = self.pending_timers.keys().copied().collect();
        self.pending_timers.clear();
        vec![DeliveryEffect::CancelMarkReadTimers(cancelled)]
    }

    pub fn queue_delivery(&mut self, agent_id: &str, event: DeliveryEvent) {
        if agent_id == self.peer_id {
            self.renew(&event);
        }
        self.append_to_queue(agent_id, event);
    }

    /// Queues `event` as it is, for a replicated copy of a delivery made elsewhere.
    fn append_to_queue(&mut self, agent_id: &str, event: DeliveryEvent) {
        // Copies already handed over give way before anything unread is evicted.
        if agent_id == self.peer_id
            && let Some(queue) = self.delivery_queues.get(agent_id)
            && queue.len() >= MAX_QUEUED_DELIVERIES_PER_AGENT
        {
            let unread: Vec<DeliveryEvent> = queue
                .iter()
                .filter(|queued| !self.was_handed_over(queued))
                .cloned()
                .collect();
            self.delivery_queues.set(agent_id.to_owned(), unread);
        }
        let mut queue = self
            .delivery_queues
            .get(agent_id)
            .cloned()
            .unwrap_or_default();
        append_delivery_queue(&mut queue, event);
        self.delivery_queues.set(agent_id.to_owned(), queue);
    }

    pub fn refresh_membership(&mut self, room_id: &str) {
        if let Some(room) = self.rooms.get_mut(room_id) {
            refresh_room_membership(room);
        }
    }

    fn load_room_token_for(
        env: &DeliveryTokenEnv<'_>,
        room_path: &str,
    ) -> Option<CapabilityTokenData> {
        let entries = load_room_tokens(env.slot_store, env.host, env.slot).ok()?;
        let (_, serialized) = entries.into_iter().find(|(path, _)| path == room_path)?;
        Some(deserialize_token(&serialized))
    }

    pub fn handle_presence_advert(
        &mut self,
        agent_id: &str,
        status: AgentStatus,
        env: &DeliveryTokenEnv<'_>,
        now_ms: u64,
    ) -> Vec<DeliveryEffect> {
        let Some(updated) = plan_presence_advert(self.agents.get(agent_id), status) else {
            return Vec::new();
        };
        self.agents.set(agent_id.to_owned(), updated);
        self.notify_rooms_of_status(agent_id, status, env, now_ms)
    }

    pub fn broadcast_patch(&self, patch: MeshStatePatch) -> Vec<DeliveryEffect> {
        let mut fx = vec![DeliveryEffect::BroadcastStateUpdate(
            MeshMessage::StateUpdate {
                patch: patch.clone(),
            },
        )];
        if self.has_on_patch {
            fx.push(DeliveryEffect::NotifyPatch(patch));
        }
        fx
    }

    pub fn deliver_locally_and_broadcast(
        &mut self,
        agent_id: &str,
        event: DeliveryEvent,
        env: &DeliveryTokenEnv<'_>,
        now_ms: u64,
    ) -> Vec<DeliveryEffect> {
        self.queue_delivery(agent_id, event.clone());
        let mut fx = Vec::new();
        match &event {
            DeliveryEvent::RoomMessage { message } => {
                fx.extend(self.emit_delivery_status(
                    &message.id,
                    agent_id,
                    MessageDelivery::Delivered,
                    Some(&message.room),
                    env,
                ));
            }
            DeliveryEvent::Dm { message } => {
                fx.extend(self.emit_delivery_status(
                    &message.id,
                    agent_id,
                    MessageDelivery::Delivered,
                    None,
                    env,
                ));
            }
            _ => {}
        }
        fx.extend(self.fire_local_delivery(agent_id, &event, now_ms));
        fx.extend(self.broadcast_patch(MeshStatePatch::Delivery {
            agent_id: agent_id.to_owned(),
            event,
        }));
        fx
    }

    pub fn fire_local_delivery(
        &mut self,
        agent_id: &str,
        event: &DeliveryEvent,
        _now_ms: u64,
    ) -> Vec<DeliveryEffect> {
        let mut fx: Vec<DeliveryEffect> =
            self.observe_delivery(agent_id, event).into_iter().collect();
        let queued = self
            .delivery_queues
            .get(agent_id)
            .map_or(&[][..], Vec::as_slice);
        let current_keys: Vec<String> = self.local_delivery_keys.iter().cloned().collect();
        let decision = plan_fire_local_delivery(
            &self.peer_id,
            agent_id,
            self.has_on_delivery,
            event,
            queued,
            &current_keys,
            self.shut_down,
        );
        if !decision.fire {
            return fx;
        }
        if decision.evict_key.is_some() {
            let _ = self.local_delivery_keys.pop_front();
        }
        if let Some(key) = decision.event_key {
            self.local_delivery_keys.push_back(key);
        }
        if let Some(idx) = decision.remove_queue_index
            && let Some(q) = self.delivery_queues.get_mut(agent_id)
            && idx < q.len()
        {
            q.remove(idx);
        }

        self.remember_handed_over(event);
        fx.push(DeliveryEffect::DeliverLocally {
            agent_id: agent_id.to_owned(),
            event: event.clone(),
        });
        if decision.schedule_mark_read
            && let Some(timer_fx) = self.maybe_schedule_mark_read(agent_id, event)
        {
            fx.push(timer_fx);
        }
        fx
    }

    fn was_handed_over(&self, event: &DeliveryEvent) -> bool {
        self.handed_over.contains(&handed_over_key(event))
    }

    fn remember_handed_over(&mut self, event: &DeliveryEvent) {
        if self.was_handed_over(event) {
            return;
        }
        if self.handed_over.len() >= HANDED_OVER_MEMORY {
            let _ = self.handed_over.pop_front();
        }
        self.handed_over.push_back(handed_over_key(event));
    }

    /// Called for a delivery made now, not a replicated copy: an equal event without an id of its
    /// own is a new occurrence, to be offered and announced again.
    fn renew(&mut self, event: &DeliveryEvent) {
        if !has_own_id(event) {
            let key = handed_over_key(event);
            self.handed_over.retain(|seen| seen != &key);
            let fired = canonical_event_key(event);
            self.observed_delivery_keys.retain(|seen| seen != &fired);
            self.local_delivery_keys.retain(|seen| seen != &fired);
        }
    }

    /// Reports a new arrival for this peer to watchers, once per distinct event.
    fn observe_delivery(
        &mut self,
        agent_id: &str,
        event: &DeliveryEvent,
    ) -> Option<DeliveryEffect> {
        if !self.has_delivery_observer
            || self.shut_down
            || agent_id != self.peer_id
            || is_event_already_read(agent_id, event)
            || self.was_handed_over(event)
        {
            return None;
        }
        let seen: Vec<String> = self.observed_delivery_keys.iter().cloned().collect();
        let decision = check_and_record_dedup_key(&seen, canonical_event_key(event), false);
        if !decision.fire {
            return None;
        }
        if decision.evict_key.is_some() {
            let _ = self.observed_delivery_keys.pop_front();
        }
        self.observed_delivery_keys.extend(decision.event_key);
        Some(DeliveryEffect::ObserveDelivery {
            agent_id: agent_id.to_owned(),
            event: event.clone(),
        })
    }

    /// The unread events queued for `agent_id` that no listener has been handed, in arrival order
    /// and without repeats. Nothing is removed or marked read: pass what was actually handed over to [`Self::consume_delivery`].
    #[must_use]
    pub fn peek_delivery(&self, agent_id: &str) -> Vec<DeliveryEvent> {
        let mut seen = HashSet::new();
        self.delivery_queues
            .get(agent_id)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter(|event| !is_event_already_read(agent_id, event))
            // A patch or a state sync can queue an event again after it was handed over.
            .filter(|event| !self.was_handed_over(event))
            .filter(|event| seen.insert(canonical_event_key(event)))
            .cloned()
            .collect()
    }

    /// Removes `consumed` from `agent_id`'s queue and sends their read receipts. Events that
    /// arrived after the matching [`Self::peek_delivery`] stay queued.
    pub fn consume_delivery(
        &mut self,
        agent_id: &str,
        consumed: &[DeliveryEvent],
        env: &DeliveryTokenEnv<'_>,
        now_ms: u64,
    ) -> Vec<DeliveryEffect> {
        for event in consumed {
            self.remember_handed_over(event);
        }
        let keys: HashSet<String> = consumed.iter().map(canonical_event_key).collect();
        if let Some(queue) = self.delivery_queues.get_mut(agent_id) {
            queue.retain(|event| !keys.contains(&canonical_event_key(event)));
        }
        let mut fx = Vec::new();
        for target in plan_drain_delivery(consumed) {
            fx.extend(self.mark_read(
                &target.message_id,
                agent_id,
                target.room.as_deref(),
                env,
                now_ms,
            ));
        }
        fx
    }

    fn maybe_schedule_mark_read(
        &mut self,
        agent_id: &str,
        event: &DeliveryEvent,
    ) -> Option<DeliveryEffect> {
        let target = match event {
            DeliveryEvent::RoomMessage { message } => DrainMarkReadTarget {
                message_id: message.id.clone(),
                room: Some(message.room.clone()),
            },
            DeliveryEvent::Dm { message } => DrainMarkReadTarget {
                message_id: message.id.clone(),
                room: None,
            },
            _ => return None,
        };
        let timer_id = self.next_timer_id;
        self.next_timer_id += 1;
        self.pending_timers.insert(timer_id, target.clone());
        Some(DeliveryEffect::ScheduleMarkReadTimer {
            timer_id,
            message_id: target.message_id,
            read_by: agent_id.to_owned(),
            room: target.room,
        })
    }

    /// Fires a previously scheduled mark-read timer, executing `markRead` unless shut down.
    pub fn fire_mark_read_timer(
        &mut self,
        timer_id: u64,
        env: &DeliveryTokenEnv<'_>,
        now_ms: u64,
    ) -> Vec<DeliveryEffect> {
        let Some(target) = self.pending_timers.remove(&timer_id) else {
            return Vec::new();
        };
        if self.shut_down {
            return Vec::new();
        }
        let read_by = self.peer_id.clone();
        self.mark_read(
            &target.message_id,
            &read_by,
            target.room.as_deref(),
            env,
            now_ms,
        )
    }

    pub fn apply_state_sync(&mut self, state: &SerialisedState) -> Vec<DeliveryEffect> {
        let local = DeliverySyncLocalState {
            agents: OrderedMap::from(
                self.agents
                    .iter()
                    .map(|(k, v)| (k.to_owned(), v.clone()))
                    .collect::<Vec<_>>(),
            ),
            rooms: self.rooms.clone(),
            messages: OrderedMap::from(
                self.messages
                    .iter()
                    .map(|(k, msgs)| {
                        (
                            k.clone(),
                            msgs.iter()
                                .filter_map(|m| serde_json::to_value(m).ok())
                                .collect(),
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
            dms: OrderedMap::from(
                self.dms
                    .iter()
                    .map(|(k, msgs)| {
                        (
                            k.clone(),
                            msgs.iter()
                                .filter_map(|m| serde_json::to_value(m).ok())
                                .collect(),
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
            delivery_queues: self.delivery_queues.clone(),
        };
        let plan = plan_state_sync(&self.peer_id, &local, state);
        for (id, agent) in plan.updated_agents.iter() {
            self.agents.set(id.clone(), agent.clone());
        }
        for (id, room) in plan.updated_rooms.iter() {
            self.rooms.set(id.clone(), room.clone());
        }
        for (id, vals) in plan.updated_messages.iter() {
            let typed: Vec<RoomMessage> = vals
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect();
            self.messages.set(id.clone(), typed);
        }
        for (id, vals) in plan.updated_dms.iter() {
            let typed: Vec<DmMessage> = vals
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect();
            self.dms.set(id.clone(), typed);
        }
        for (agent_id, queue) in plan.updated_queues.iter() {
            self.delivery_queues.set(agent_id.clone(), queue.clone());
        }
        let mut fx = Vec::new();
        if let Some(own) = plan.reassert_own {
            fx.extend(self.broadcast_patch(MeshStatePatch::AgentUpsert { agent: own }));
        }
        for item in plan.replays {
            fx.extend(self.fire_local_delivery(&item.agent_id, &item.event, 0));
        }
        fx
    }

    pub fn apply_patch(&mut self, patch: MeshStatePatch) -> Vec<DeliveryEffect> {
        let mut fx = Vec::new();
        match &patch {
            MeshStatePatch::AgentUpsert { agent } => {
                if let Some(merged) = plan_agent_upsert(self.agents.get(&agent.id), agent.clone()) {
                    self.agents.set(merged.id.clone(), merged);
                }
            }
            MeshStatePatch::AgentOffline { agent_id } => {
                match plan_agent_offline(&self.peer_id, self.agents.get(agent_id), agent_id) {
                    AgentOfflinePlan::NotFound => {}
                    AgentOfflinePlan::ReassertOwn { agent } => {
                        self.agents.set(agent_id.clone(), agent.clone());
                        fx.extend(self.broadcast_patch(MeshStatePatch::AgentUpsert { agent }));
                    }
                    AgentOfflinePlan::MarkOffline { agent } => {
                        self.agents.set(agent_id.clone(), agent);
                    }
                }
            }
            MeshStatePatch::RoomUpsert { room } => {
                if let Some(merged) = plan_room_upsert(self.rooms.get(&room.id), room.clone()) {
                    self.rooms.set(merged.id.clone(), merged);
                }
            }
            MeshStatePatch::RoomDelete { room_id } => {
                let _ = self.rooms.remove(room_id);
            }
            MeshStatePatch::MessageAdd { room_id, message } => {
                let mut list = self.messages.get(room_id).cloned().unwrap_or_default();
                if !list.iter().any(|m| m.id == message.id) {
                    list.push(message.clone());
                    self.messages.set(room_id.clone(), list);
                }
            }
            MeshStatePatch::DmAdd { key, message } => {
                let mut list = self.dms.get(key).cloned().unwrap_or_default();
                if !list.iter().any(|m| m.id == message.id) {
                    list.push(message.clone());
                    self.dms.set(key.clone(), list);
                }
            }
            MeshStatePatch::Delivery { agent_id, event } => {
                self.append_to_queue(agent_id, event.clone());
                fx.extend(self.observe_delivery(agent_id, event));
                let current_keys: Vec<String> = self.local_delivery_keys.iter().cloned().collect();
                let decision = plan_apply_patch_delivery(
                    &self.peer_id,
                    agent_id,
                    self.has_on_delivery,
                    event,
                    &current_keys,
                    self.shut_down,
                );
                if decision.fire {
                    if decision.evict_key.is_some() {
                        let _ = self.local_delivery_keys.pop_front();
                    }
                    if let Some(k) = decision.event_key {
                        self.local_delivery_keys.push_back(k);
                    }
                    self.remember_handed_over(event);
                    fx.push(DeliveryEffect::DeliverLocally {
                        agent_id: agent_id.clone(),
                        event: event.clone(),
                    });
                    if decision.schedule_mark_read
                        && let Some(timer_fx) = self.maybe_schedule_mark_read(agent_id, event)
                    {
                        fx.push(timer_fx);
                    }
                }
            }
        }
        if self.has_on_patch {
            fx.push(DeliveryEffect::NotifyPatch(patch));
        }
        fx
    }

    pub fn deliver_to_member(
        &mut self,
        member_id: &str,
        room_path: &str,
        mut event: DeliveryEvent,
        env: &DeliveryTokenEnv<'_>,
    ) -> Vec<DeliveryEffect> {
        assign_occurrence_id(&mut event, env.host);
        self.queue_delivery(member_id, event.clone());
        match plan_deliver_to_member(&self.peer_id, member_id, room_path, event) {
            DeliverToMemberPlan::Local { agent_id, event } => {
                self.fire_local_delivery(&agent_id, &event, 0)
            }
            DeliverToMemberPlan::RemoteNotify {
                member_id,
                room_path,
                event,
            } => {
                let Some(token) = Self::load_room_token_for(env, &room_path) else {
                    return Vec::new();
                };
                vec![DeliveryEffect::SendRoomRequest(DirectedRoomRequest {
                    member_id,
                    room_path,
                    token,
                    payload: DirectedRoomPayload::RoomNotify { event },
                })]
            }
        }
    }

    pub fn deliver_to_room(
        &mut self,
        room_id: &str,
        event: &DeliveryEvent,
        exclude_agent: Option<&str>,
        env: &DeliveryTokenEnv<'_>,
    ) -> Vec<DeliveryEffect> {
        let Some(members) = self.rooms.get(room_id).map(|r| r.members.clone()) else {
            return Vec::new();
        };
        let mut fx = Vec::new();
        for member_id in members {
            if exclude_agent == Some(member_id.as_str()) {
                continue;
            }
            fx.extend(self.deliver_to_member(&member_id, room_id, event.clone(), env));
        }
        fx
    }

    pub fn notify_rooms_of_status(
        &mut self,
        agent_id: &str,
        status: AgentStatus,
        env: &DeliveryTokenEnv<'_>,
        _now_ms: u64,
    ) -> Vec<DeliveryEffect> {
        let Some(rooms) = self
            .agents
            .get(agent_id)
            .map(|a| a.subscribed_rooms.clone())
        else {
            return Vec::new();
        };
        let mut fx = Vec::new();
        for room_id in rooms {
            let event = DeliveryEvent::MemberStatus {
                id: None,
                room: room_id.clone(),
                agent: agent_id.to_owned(),
                status,
            };
            fx.extend(self.deliver_to_room(&room_id, &event, None, env));
        }
        fx
    }

    pub fn notify_rooms_of_name_change(
        &mut self,
        agent_id: &str,
        old_name: &str,
        new_name: &str,
        env: &DeliveryTokenEnv<'_>,
    ) -> Vec<DeliveryEffect> {
        let Some(rooms) = self
            .agents
            .get(agent_id)
            .map(|a| a.subscribed_rooms.clone())
        else {
            return Vec::new();
        };
        let event = DeliveryEvent::NameChanged {
            id: None,
            agent: agent_id.to_owned(),
            old_name: old_name.to_owned(),
            new_name: new_name.to_owned(),
        };
        let mut fx = Vec::new();
        for room_id in rooms {
            fx.extend(self.deliver_to_room(&room_id, &event, Some(agent_id), env));
        }
        if agent_id == self.peer_id {
            self.queue_delivery(agent_id, event.clone());
            fx.extend(self.fire_local_delivery(agent_id, &event, 0));
        } else if let Ok(path) = dm_room_path(&self.peer_id, agent_id) {
            fx.extend(self.deliver_to_member(agent_id, &path, event, env));
        }
        fx
    }

    pub fn emit_delivery_status(
        &mut self,
        message_id: &str,
        agent_id: &str,
        delivery: MessageDelivery,
        room: Option<&str>,
        env: &DeliveryTokenEnv<'_>,
    ) -> Vec<DeliveryEffect> {
        let Some((room_path, sender_id)) =
            find_message_location(&self.messages, &self.dms, message_id, room)
        else {
            return Vec::new();
        };
        let event = DeliveryEvent::DeliveryStatus {
            id: None,
            message_id: message_id.to_owned(),
            agent: agent_id.to_owned(),
            delivery,
            room: room.map(str::to_owned),
        };
        if sender_id == self.peer_id {
            self.queue_delivery(&sender_id, event.clone());
            self.fire_local_delivery(&sender_id, &event, 0)
        } else {
            self.deliver_to_member(&sender_id, &room_path, event, env)
        }
    }

    pub fn mark_read(
        &mut self,
        message_id: &str,
        read_by: &str,
        room: Option<&str>,
        env: &DeliveryTokenEnv<'_>,
        now_ms: u64,
    ) -> Vec<DeliveryEffect> {
        let Some((room_path, from)) =
            find_message_location(&self.messages, &self.dms, message_id, room)
        else {
            return Vec::new();
        };

        let mut already_read = false;
        if let Some(room_id) = room {
            if let Some(list) = self.messages.get_mut(room_id)
                && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
            {
                if msg.read_by.iter().any(|r| r == read_by) {
                    already_read = true;
                } else {
                    msg.read_by.push(read_by.to_owned());
                }
            }
        } else if let Some(list) = self.dms.get_mut(&room_path)
            && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
        {
            if msg.read_by.iter().any(|r| r == read_by) {
                already_read = true;
            } else {
                msg.read_by.push(read_by.to_owned());
            }
        }

        let token = if from == read_by {
            None
        } else {
            Self::load_room_token_for(env, &room_path)
        };
        let Ok(plan) = plan_mark_read(
            message_id,
            read_by,
            &room_path,
            &from,
            already_read,
            token.is_some(),
            now_ms,
        ) else {
            return Vec::new();
        };
        if !plan.send_remote {
            return Vec::new();
        }
        let Some(token) = token else {
            return Vec::new();
        };
        let Some(bytes) = plan.message_id_bytes else {
            return Vec::new();
        };
        vec![DeliveryEffect::SendRoomRequest(DirectedRoomRequest {
            member_id: from,
            room_path,
            token,
            payload: DirectedRoomPayload::RoomRead {
                messages: vec![bytes],
                at: now_ms,
            },
        })]
    }

    pub fn drain_delivery(
        &mut self,
        agent_id: &str,
        env: &DeliveryTokenEnv<'_>,
        now_ms: u64,
    ) -> (Vec<DeliveryEvent>, Vec<DeliveryEffect>) {
        let events = self
            .delivery_queues
            .get(agent_id)
            .cloned()
            .unwrap_or_default();
        self.delivery_queues.set(agent_id.to_owned(), Vec::new());

        let mut fx = Vec::new();
        for target in plan_drain_delivery(&events) {
            fx.extend(self.mark_read(
                &target.message_id,
                agent_id,
                target.room.as_deref(),
                env,
                now_ms,
            ));
        }
        (events, fx)
    }
}

#[cfg(test)]
mod tests {
    use agent_comms_types::{RoomType, Visibility};

    use crate::host::MemoryHost;

    use super::*;

    fn peer_a() -> String {
        "a".repeat(64)
    }

    fn peer_b() -> String {
        "b".repeat(64)
    }

    fn msg_id_hex(fill: u8) -> String {
        format!("{fill:02x}").repeat(16)
    }

    fn sample_agent(id: &str, status: AgentStatus, version: f64) -> AgentIdentity {
        AgentIdentity {
            id: id.to_owned(),
            version,
            name: "agent".to_owned(),
            harness: "pi".to_owned(),
            cwd: "/tmp".to_owned(),
            pid: 1.0,
            started_at: "2026-01-01T00:00:00.000Z".to_owned(),
            visibility: Visibility::Visible,
            status,
            tags: vec![],
            subscribed_rooms: vec![],
        }
    }

    fn sample_room(id: &str, version: f64) -> Room {
        Room {
            id: id.to_owned(),
            version,
            name: "room".to_owned(),
            r#type: RoomType::Public,
            owner: peer_a(),
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            description: String::new(),
            members: vec![peer_a()],
            invited: vec![],
            member_joins: OrderedMap::from(vec![(peer_a(), 1.0)]),
            member_leaves: OrderedMap::default(),
            invited_joins: OrderedMap::default(),
            invited_leaves: OrderedMap::default(),
        }
    }

    #[test]
    fn room_membership_merge_lets_leave_win_on_equal_revision_and_preserves_join_order() {
        let mut r = sample_room("r1", 2.0);
        r.member_joins.set(peer_b(), 2.0);
        r.member_leaves.set(peer_b(), 2.0);
        refresh_room_membership(&mut r);
        assert_eq!(r.members, vec![peer_a()]);

        let mut incoming = sample_room("r1", 2.0);
        let peer_c = "c".repeat(64);
        incoming.member_joins.set(peer_c.clone(), 3.0);
        let merged = merge_room_records(Some(&r), incoming);
        assert_eq!(merged.members, vec![peer_a(), peer_c]);
    }

    #[test]
    fn what_a_listener_was_handed_is_not_offered_again_from_the_queue() {
        let mut core = DeliveryEngineCore::new(peer_a());
        core.has_on_delivery = true;
        let event = DeliveryEvent::RoomJoinRequest {
            room: "lounge".to_owned(),
            requester_id: peer_b(),
        };
        // A replicated patch queues the event and fires the listener.
        let fx = core.apply_patch(MeshStatePatch::Delivery {
            agent_id: peer_a(),
            event,
        });
        assert!(
            fx.iter()
                .any(|f| matches!(f, DeliveryEffect::DeliverLocally { .. }))
        );
        assert_eq!(core.peek_delivery(&peer_a()), Vec::new());
    }

    fn join_request() -> DeliveryEvent {
        DeliveryEvent::RoomJoinRequest {
            room: "lounge".to_owned(),
            requester_id: peer_b(),
        }
    }

    #[test]
    fn room_notify_distinguishes_retries_from_new_equal_statuses() {
        let host = crate::host::MemoryHost::new("/home/test", "box", 1);
        let env = DeliveryTokenEnv {
            slot_store: &SlotStore::default(),
            host: &host,
            slot: &IdentitySlot::from_env(&host, "codex", "/work"),
        };
        let room = format!("{}/general", peer_a());
        let mut sender = DeliveryEngineCore::new(peer_b());
        let status = DeliveryEvent::MemberStatus {
            id: None,
            room: room.clone(),
            agent: peer_b(),
            status: AgentStatus::Idle,
        };
        for _ in 0..2 {
            sender.deliver_to_member(&peer_a(), &room, status.clone(), &env);
        }
        let queued = sender.delivery_queues.get(&peer_a()).unwrap();
        let mut core = DeliveryEngineCore::new(peer_a());
        core.has_on_delivery = true;
        for (index, expected) in [(0, true), (0, false), (1, true)] {
            let event = crate::room_protocol::plan_handle_room_notify(
                Some(&peer_b()),
                &room,
                &serde_json::to_value(&queued[index]).unwrap(),
            )
            .unwrap();
            core.queue_delivery(&peer_a(), event.clone());
            let effects = core.fire_local_delivery(&peer_a(), &event, 0);
            assert_eq!(
                effects
                    .iter()
                    .any(|fx| matches!(fx, DeliveryEffect::DeliverLocally { .. })),
                expected
            );
        }
    }

    #[test]
    fn a_consumed_event_stays_consumed_until_it_is_delivered_anew() {
        let mut core = DeliveryEngineCore::new(peer_a());
        let host = crate::host::MemoryHost::new("/home/test", "box", 1);
        let slot_store = SlotStore::default();
        let slot = IdentitySlot::from_env(&host, "codex", "/work");
        let env = DeliveryTokenEnv {
            slot_store: &slot_store,
            host: &host,
            slot: &slot,
        };
        let connection = DeliveryEvent::ConnectionRequest {
            connection_id: peer_b(),
            peer_id: peer_b(),
            data_port: 1.0,
            name: "b".to_owned(),
            fingerprint: peer_b(),
        };
        for event in [join_request(), connection] {
            core.queue_delivery(&peer_a(), event.clone());
            core.consume_delivery(&peer_a(), std::slice::from_ref(&event), &env, 0);
            // Another peer's replica brings the copy back.
            core.apply_patch(MeshStatePatch::Delivery {
                agent_id: peer_a(),
                event: event.clone(),
            });
            assert_eq!(core.peek_delivery(&peer_a()), Vec::new());
            // The requester asking again is a new request.
            core.queue_delivery(&peer_a(), event.clone());
            assert_eq!(core.peek_delivery(&peer_a()), vec![event.clone()]);
            core.consume_delivery(&peer_a(), std::slice::from_ref(&event), &env, 0);
        }
    }

    #[test]
    fn copies_already_handed_over_make_room_before_anything_is_evicted() {
        let mut core = DeliveryEngineCore::new(peer_a());
        core.has_on_delivery = true;
        for n in 0..MAX_QUEUED_DELIVERIES_PER_AGENT {
            // A patch leaves what it fires in the queue.
            core.apply_patch(MeshStatePatch::Delivery {
                agent_id: peer_a(),
                event: DeliveryEvent::RoomJoinRequest {
                    room: n.to_string(),
                    requester_id: peer_b(),
                },
            });
        }
        core.has_on_delivery = false;
        let status = DeliveryEvent::MemberJoined {
            id: None,
            room: "lounge".to_owned(),
            agent: peer_b(),
        };
        core.queue_delivery(&peer_a(), status.clone());
        assert_eq!(core.peek_delivery(&peer_a()), vec![status]);
    }

    #[test]
    fn a_full_queue_drops_informational_events_before_requests() {
        let mut queue = vec![join_request()];
        for n in 0..MAX_QUEUED_DELIVERIES_PER_AGENT {
            append_delivery_queue(
                &mut queue,
                DeliveryEvent::MemberJoined {
                    id: None,
                    room: "lounge".to_owned(),
                    agent: n.to_string(),
                },
            );
        }
        assert_eq!(queue.len(), MAX_QUEUED_DELIVERIES_PER_AGENT);
        assert_eq!(queue[0], join_request());
    }

    #[test]
    fn queue_bound_100_dedup_bound_50_and_timer_shutdown_cancel() {
        let mut core = DeliveryEngineCore::new(peer_a());
        core.has_on_delivery = true;
        for i in 0..=MAX_QUEUED_DELIVERIES_PER_AGENT {
            core.queue_delivery(
                &peer_b(),
                DeliveryEvent::MemberLeft {
                    id: None,
                    room: format!("r{i}"),
                    agent: peer_b(),
                },
            );
        }
        let q = core.delivery_queues.get(&peer_b()).unwrap();
        assert_eq!(q.len(), MAX_QUEUED_DELIVERIES_PER_AGENT);
        assert!(matches!(&q[0], DeliveryEvent::MemberLeft { room, .. } if room == "r1"));

        for i in 0..=MAX_LOCAL_DELIVERY_DEDUP_KEYS {
            let ev = DeliveryEvent::MemberLeft {
                id: None,
                room: format!("k{i}"),
                agent: peer_a(),
            };
            let fx = core.fire_local_delivery(&peer_a(), &ev, 0);
            assert_eq!(fx.len(), 1);
        }
        assert_eq!(
            core.local_delivery_keys.len(),
            MAX_LOCAL_DELIVERY_DEDUP_KEYS
        );
        // k0 was evicted; k1 stays deduped.
        assert!(
            core.fire_local_delivery(
                &peer_a(),
                &DeliveryEvent::MemberLeft {
                    id: None,
                    room: "k1".to_owned(),
                    agent: peer_a()
                },
                0
            )
            .is_empty()
        );
        assert!(
            !core
                .fire_local_delivery(
                    &peer_a(),
                    &DeliveryEvent::MemberLeft {
                        id: None,
                        room: "k0".to_owned(),
                        agent: peer_a()
                    },
                    0
                )
                .is_empty()
        );

        let room_msg = DeliveryEvent::RoomMessage {
            message: RoomMessage {
                id: msg_id_hex(0xab),
                from: peer_b(),
                room: "r1".to_owned(),
                content: "hi".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                reply_to: None,
                read_by: vec![],
                streaming_behavior: None,
            },
        };
        let fx = core.apply_patch(MeshStatePatch::Delivery {
            agent_id: peer_a(),
            event: room_msg,
        });
        assert!(matches!(
            fx[1],
            DeliveryEffect::ScheduleMarkReadTimer { .. }
        ));
        let cancel_fx = core.shutdown();
        assert!(matches!(
            cancel_fx.as_slice(),
            [DeliveryEffect::CancelMarkReadTimers(ids)] if ids.len() == 1
        ));
    }

    #[test]
    fn reasserts_own_running_agent_and_filters_replay_by_event_type() {
        let mut core = DeliveryEngineCore::new(peer_a());
        core.has_on_delivery = true;
        core.agents
            .set(peer_a(), sample_agent(&peer_a(), AgentStatus::Active, 1.0));
        let mut r = sample_room("room-inv", 1.0);
        r.invited.push(peer_a());
        r.invited_joins.set(peer_a(), 1.0);

        let mut incoming = SerialisedState {
            agents: OrderedMap::from(vec![(
                peer_a(),
                sample_agent(&peer_a(), AgentStatus::Offline, 4.0),
            )]),
            rooms: OrderedMap::from(vec![("room-inv".to_owned(), r)]),
            messages: OrderedMap::default(),
            dms: OrderedMap::default(),
            delivery_queues: OrderedMap::from(vec![(
                peer_a(),
                vec![
                    DeliveryEvent::MemberJoined {
                        id: None,
                        room: "room-inv".to_owned(),
                        agent: peer_b(),
                    },
                    DeliveryEvent::RoomInvite {
                        id: None,
                        room: "room-inv".to_owned(),
                        room_description: String::new(),
                        from: peer_b(),
                        from_name: "b".to_owned(),
                        from_cwd: "/tmp".to_owned(),
                    },
                ],
            )]),
        };
        let fx = core.apply_state_sync(&incoming);
        assert_eq!(
            core.agents.get(&peer_a()).unwrap().status,
            AgentStatus::Active
        );
        assert_eq!(core.agents.get(&peer_a()).unwrap().version, 5.0);
        assert!(fx.iter().any(|e| matches!(
            e,
            DeliveryEffect::BroadcastStateUpdate(MeshMessage::StateUpdate {
                patch: MeshStatePatch::AgentUpsert { agent }
            }) if agent.version == 5.0
        )));
        assert!(fx.iter().any(|e| matches!(
            e,
            DeliveryEffect::DeliverLocally {
                event: DeliveryEvent::RoomInvite { .. },
                ..
            }
        )));
        assert!(!fx.iter().any(|e| matches!(
            e,
            DeliveryEffect::DeliverLocally {
                event: DeliveryEvent::MemberJoined { .. },
                ..
            }
        )));

        // Non-hex message id rejected cleanly when token is present, and bypassed without a token.
        assert!(decode_message_id_hex("abc").is_err());
        assert_eq!(decode_message_id_hex("0aff").unwrap(), vec![0x0a, 0xff]);
        let without_token =
            plan_mark_read("not-hex", &peer_a(), "r1", &peer_b(), false, false, 123).unwrap();
        assert!(without_token.append_read_by);
        assert!(!without_token.send_remote);
        assert!(without_token.message_id_bytes.is_none());
        let with_token =
            plan_mark_read("0aff", &peer_a(), "r1", &peer_b(), false, true, 456).unwrap();
        assert!(with_token.send_remote);
        assert_eq!(with_token.message_id_bytes, Some(vec![0x0a, 0xff]));
        let _ = &mut incoming;
        let _host = MemoryHost::default();
    }
}
