//! Bridge between `agent-comms` mesh records (`agent-comms-types` / `agent-comms-protocol`)
//! and canonical `ExaDev/agent-session` archival, validation, and secret redaction.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::collections::BTreeMap;

use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_protocol::{
    DELIVERY_EVENT_CUSTOM_TYPE, DeliveryEventEnvelope, DmMessageEnvelope,
    HANDOFF_POINTER_CUSTOM_TYPE, HARNESS_EXTENSION_ID, InterAgentMessageProjection,
    MessageDelivery as ProtocolMessageDelivery, RoomMessageEnvelope, SessionHandoffPointer,
    StreamingBehavior as ProtocolStreamingBehavior,
    TransientSendFailure as ProtocolTransientSendFailure, redaction_rule_bundle,
};
use agent_comms_types::{
    DmMessage, MessageDelivery as TypesMessageDelivery, RoomMessage,
    StreamingBehavior as TypesStreamingBehavior, TransientSendFailure as TypesTransientSendFailure,
};
use agent_session::{
    ActiveState, AgentSession, CANONICAL_SESSION_SCHEMA_ID, CustomData, CustomEntry, EntryBase,
    EntryOrigin, Error as SessionError, ExecutionStream, ExtensionDeclaration,
    ExtensionDeclarationMap, ExtensionHarnessName, HarnessExtensionManifest, HarnessName,
    HarnessStateMap, InterAgentMessageEntry, PortableEngine, RedactionPatternBundle, RedactionRule,
    SPEC_VERSION, SessionEntry, SessionMetadata, SessionOrigin, StreamKind, WorkspaceInfo,
};
use serde_json::{Map, Value};

/// Embedded `ExaDev/agent-session` extension manifest for `x-agent-comms`.
pub const X_AGENT_COMMS_MANIFEST_JSON: &str =
    include_str!("../../../../schemas/x-agent-comms.agent-session-ext.json");

/// Default archive stream identifier when a slot does not specify a `stream_id`.
pub const DEFAULT_ARCHIVE_STREAM_ID: &str = "main";

fn x_agent_comms_harness() -> Result<HarnessName, SessionError> {
    ExtensionHarnessName::parse(HARNESS_EXTENSION_ID).map(HarnessName::Extension)
}

fn serialize_map_value<T: serde::Serialize>(value: &T, label: &str) -> Result<Value, SessionError> {
    serde_json::to_value(value).map_err(|err| {
        SessionError::codec(
            "AGENT_COMMS_ARCHIVE_SERIALIZE",
            format!("failed serializing {label}: {err}"),
        )
    })
}

/// Converts [`agent_comms_protocol::redaction_rule_bundle`] into an `agent-session` [`RedactionPatternBundle`].
#[must_use]
pub fn comms_redaction_bundle() -> RedactionPatternBundle {
    let rules = redaction_rule_bundle()
        .into_iter()
        .map(|spec| RedactionRule {
            id: spec.id,
            description: spec.description,
            pattern: spec.pattern,
            replacement: spec.replacement,
            target_fields: Some(spec.target_fields),
        })
        .collect();
    RedactionPatternBundle {
        version: Some(SPEC_VERSION.to_owned()),
        rules,
    }
}

/// Builds an offline [`PortableEngine`] preloaded with `x-agent-comms` manifest schemas and redaction rules.
///
/// # Errors
///
/// Propagates manifest parse/validation errors or regex compilation errors from `agent-session`.
pub fn build_comms_portable_engine() -> Result<PortableEngine, SessionError> {
    let manifest: HarnessExtensionManifest = serde_json::from_str(X_AGENT_COMMS_MANIFEST_JSON)
        .map_err(|err| {
            SessionError::validation(
                "X_AGENT_COMMS_MANIFEST_INVALID",
                format!("failed parsing embedded x-agent-comms manifest: {err}"),
            )
        })?;
    PortableEngine::builder()
        .register_manifest(None, manifest)?
        .register_redaction_bundle(&comms_redaction_bundle())?
        .build()
        .pipe_ok()
}

trait PipeOk: Sized {
    fn pipe_ok(self) -> Result<Self, SessionError> {
        Ok(self)
    }
}

impl PipeOk for PortableEngine {}

/// Maps wire [`TypesStreamingBehavior`] to protocol [`ProtocolStreamingBehavior`].
///
/// Informational delivery hints (`Info`) are omitted because protocol envelopes reserve
/// `streaming_behavior` for `steer` and `followUp` turn-triggering semantics.
#[must_use]
pub const fn to_protocol_streaming_behavior(
    behavior: Option<TypesStreamingBehavior>,
) -> Option<ProtocolStreamingBehavior> {
    match behavior {
        Some(TypesStreamingBehavior::Steer) => Some(ProtocolStreamingBehavior::Steer),
        Some(TypesStreamingBehavior::FollowUp) => Some(ProtocolStreamingBehavior::FollowUp),
        Some(TypesStreamingBehavior::Info) | None => None,
    }
}

/// Maps protocol [`ProtocolStreamingBehavior`] back onto [`TypesStreamingBehavior`].
#[must_use]
pub const fn from_protocol_streaming_behavior(
    behavior: Option<ProtocolStreamingBehavior>,
) -> Option<TypesStreamingBehavior> {
    match behavior {
        Some(ProtocolStreamingBehavior::Steer) => Some(TypesStreamingBehavior::Steer),
        Some(ProtocolStreamingBehavior::FollowUp) => Some(TypesStreamingBehavior::FollowUp),
        None => None,
    }
}

/// Maps core [`TypesMessageDelivery`] onto protocol [`ProtocolMessageDelivery`].
#[must_use]
pub fn to_protocol_delivery(delivery: &TypesMessageDelivery) -> ProtocolMessageDelivery {
    match delivery {
        TypesMessageDelivery::Delivered => ProtocolMessageDelivery::Delivered,
        TypesMessageDelivery::Read => ProtocolMessageDelivery::Read,
        TypesMessageDelivery::Queued { reason } => ProtocolMessageDelivery::Queued {
            reason: match reason {
                TypesTransientSendFailure::Timeout => ProtocolTransientSendFailure::Timeout,
                TypesTransientSendFailure::NotConnected => {
                    ProtocolTransientSendFailure::NotConnected
                }
                TypesTransientSendFailure::ConnectionLost => {
                    ProtocolTransientSendFailure::ConnectionLost
                }
            },
        },
        TypesMessageDelivery::Refused { code } => {
            ProtocolMessageDelivery::Refused { code: code.clone() }
        }
        TypesMessageDelivery::Dropped => ProtocolMessageDelivery::Dropped,
        TypesMessageDelivery::Expired => ProtocolMessageDelivery::Expired,
    }
}

/// Maps protocol [`ProtocolMessageDelivery`] back onto core [`TypesMessageDelivery`].
#[must_use]
pub fn from_protocol_delivery(delivery: &ProtocolMessageDelivery) -> TypesMessageDelivery {
    match delivery {
        ProtocolMessageDelivery::Delivered => TypesMessageDelivery::Delivered,
        ProtocolMessageDelivery::Read => TypesMessageDelivery::Read,
        ProtocolMessageDelivery::Queued { reason } => TypesMessageDelivery::Queued {
            reason: match reason {
                ProtocolTransientSendFailure::Timeout => TypesTransientSendFailure::Timeout,
                ProtocolTransientSendFailure::NotConnected => {
                    TypesTransientSendFailure::NotConnected
                }
                ProtocolTransientSendFailure::ConnectionLost => {
                    TypesTransientSendFailure::ConnectionLost
                }
            },
        },
        ProtocolMessageDelivery::Refused { code } => {
            TypesMessageDelivery::Refused { code: code.clone() }
        }
        ProtocolMessageDelivery::Dropped => TypesMessageDelivery::Dropped,
        ProtocolMessageDelivery::Expired => TypesMessageDelivery::Expired,
    }
}

/// Wraps a [`RoomMessage`] in a [`RoomMessageEnvelope`] with optional session/stream handoff pointers.
#[must_use]
pub fn room_message_to_envelope(
    message: &RoomMessage,
    agent_session_id: Option<String>,
    stream_id: Option<String>,
) -> RoomMessageEnvelope {
    RoomMessageEnvelope {
        id: message.id.clone(),
        from: message.from.clone(),
        room: message.room.clone(),
        content: message.content.clone(),
        timestamp: message.timestamp.clone(),
        reply_to: message.reply_to.clone(),
        read_by: message.read_by.clone(),
        streaming_behavior: to_protocol_streaming_behavior(message.streaming_behavior),
        agent_session_id,
        stream_id,
    }
}

/// Unwraps a [`RoomMessageEnvelope`] back into a core [`RoomMessage`].
#[must_use]
pub fn envelope_to_room_message(envelope: &RoomMessageEnvelope) -> RoomMessage {
    RoomMessage {
        id: envelope.id.clone(),
        from: envelope.from.clone(),
        room: envelope.room.clone(),
        content: envelope.content.clone(),
        timestamp: envelope.timestamp.clone(),
        reply_to: envelope.reply_to.clone(),
        read_by: envelope.read_by.clone(),
        streaming_behavior: from_protocol_streaming_behavior(envelope.streaming_behavior),
    }
}

/// Wraps a [`DmMessage`] in a [`DmMessageEnvelope`] with optional session/stream handoff pointers.
#[must_use]
pub fn dm_message_to_envelope(
    message: &DmMessage,
    agent_session_id: Option<String>,
    stream_id: Option<String>,
) -> DmMessageEnvelope {
    DmMessageEnvelope {
        id: message.id.clone(),
        from: message.from.clone(),
        to: message.to.clone(),
        content: message.content.clone(),
        timestamp: message.timestamp.clone(),
        read_by: message.read_by.clone(),
        streaming_behavior: to_protocol_streaming_behavior(message.streaming_behavior),
        agent_session_id,
        stream_id,
    }
}

/// Unwraps a [`DmMessageEnvelope`] back into a core [`DmMessage`].
#[must_use]
pub fn envelope_to_dm_message(envelope: &DmMessageEnvelope) -> DmMessage {
    DmMessage {
        id: envelope.id.clone(),
        from: envelope.from.clone(),
        to: envelope.to.clone(),
        content: envelope.content.clone(),
        timestamp: envelope.timestamp.clone(),
        read_by: envelope.read_by.clone(),
        streaming_behavior: from_protocol_streaming_behavior(envelope.streaming_behavior),
    }
}

/// Builds a [`DeliveryEventEnvelope`] for a delivery status transition.
#[must_use]
pub fn delivery_status_to_envelope(
    message_id: &str,
    agent: &str,
    room: Option<&str>,
    delivery: &TypesMessageDelivery,
    agent_session_id: Option<String>,
    stream_id: Option<String>,
) -> DeliveryEventEnvelope {
    DeliveryEventEnvelope {
        event_type: "delivery_status".to_owned(),
        message_id: message_id.to_owned(),
        agent: agent.to_owned(),
        room: room.map(str::to_owned),
        delivery: to_protocol_delivery(delivery),
        agent_session_id,
        stream_id,
    }
}

/// Converts an [`InterAgentMessageProjection`] into a canonical [`SessionEntry::InterAgentMessage`],
/// preserving all `x-agent-comms.*` annotations inside `origin.extra_fields` for lossless round-trip.
///
/// # Errors
///
/// Returns [`SessionError`] if extension harness parsing fails.
pub fn projection_to_inter_agent_entry(
    entry_id: impl Into<String>,
    stream_id: impl Into<String>,
    seq: u64,
    timestamp: impl Into<String>,
    parent_id: Option<String>,
    projection: &InterAgentMessageProjection,
) -> Result<SessionEntry, SessionError> {
    let mut extra_fields = Map::new();
    for (k, v) in &projection.annotations {
        extra_fields.insert(k.clone(), Value::String(v.clone()));
    }
    let native_id = projection
        .annotations
        .get("x-agent-comms.message_id")
        .cloned();
    let native_type = projection
        .annotations
        .get("x-agent-comms.envelope")
        .cloned();

    Ok(SessionEntry::InterAgentMessage(InterAgentMessageEntry {
        base: EntryBase {
            id: entry_id.into(),
            stream_id: stream_id.into(),
            seq,
            parent_id,
            logical_parent_id: None,
            timestamp: timestamp.into(),
            completed_at: None,
            origin: EntryOrigin {
                harness: x_agent_comms_harness()?,
                native_id,
                native_type,
                native_stream_id: projection.from_stream_id.clone(),
                native_seq: None,
                raw: None,
                raw_protobuf_b64: None,
                extra_fields: Some(extra_fields),
            },
            annotations: None,
        },
        from_stream_id: projection.from_stream_id.clone(),
        to_stream_id: projection.to_stream_id.clone(),
        priority: projection.priority.clone(),
        trigger_turn: Some(projection.trigger_turn),
        content: projection.content.clone(),
        read: Some(projection.read),
    }))
}

/// Reconstructs an [`InterAgentMessageProjection`] from a canonical [`InterAgentMessageEntry`].
///
/// # Errors
///
/// Returns an error if `origin.extra_fields` does not hold `x-agent-comms.*` annotations.
pub fn inter_agent_entry_to_projection(
    entry: &InterAgentMessageEntry,
) -> Result<InterAgentMessageProjection, String> {
    let mut annotations = BTreeMap::new();
    if let Some(extra) = &entry.base.origin.extra_fields {
        for (k, v) in extra {
            if let Some(text) = v.as_str() {
                annotations.insert(k.clone(), text.to_owned());
            }
        }
    }
    if annotations.is_empty() {
        return Err("InterAgentMessageEntry is missing x-agent-comms annotations".to_owned());
    }
    Ok(InterAgentMessageProjection {
        kind: "inter_agent_message".to_owned(),
        from_stream_id: entry.from_stream_id.clone(),
        to_stream_id: entry.to_stream_id.clone(),
        priority: entry.priority.clone(),
        trigger_turn: entry.trigger_turn.unwrap_or(false),
        content: entry.content.clone(),
        read: entry.read.unwrap_or(false),
        annotations,
    })
}

/// Projects a [`RoomMessageEnvelope`] into a canonical [`SessionEntry::InterAgentMessage`].
///
/// # Errors
///
/// Propagates [`SessionError`].
pub fn room_message_to_entry(
    entry_id: impl Into<String>,
    stream_id: impl Into<String>,
    seq: u64,
    parent_id: Option<String>,
    envelope: &RoomMessageEnvelope,
    read: bool,
) -> Result<SessionEntry, SessionError> {
    let proj = InterAgentMessageProjection::from_room_message(envelope, read);
    projection_to_inter_agent_entry(
        entry_id,
        stream_id,
        seq,
        envelope.timestamp.clone(),
        parent_id,
        &proj,
    )
}

/// Recovers a [`RoomMessageEnvelope`] from a [`SessionEntry::InterAgentMessage`].
///
/// # Errors
///
/// Returns an error if `entry` is not a room `InterAgentMessage` projection.
pub fn entry_to_room_message(entry: &SessionEntry) -> Result<RoomMessageEnvelope, String> {
    let SessionEntry::InterAgentMessage(msg) = entry else {
        return Err("SessionEntry is not InterAgentMessage".to_owned());
    };
    inter_agent_entry_to_projection(msg)?.to_room_message()
}

/// Projects a [`DmMessageEnvelope`] into a canonical [`SessionEntry::InterAgentMessage`].
///
/// # Errors
///
/// Propagates [`SessionError`].
pub fn dm_message_to_entry(
    entry_id: impl Into<String>,
    stream_id: impl Into<String>,
    seq: u64,
    parent_id: Option<String>,
    envelope: &DmMessageEnvelope,
    read: bool,
) -> Result<SessionEntry, SessionError> {
    let proj = InterAgentMessageProjection::from_dm_message(envelope, read);
    projection_to_inter_agent_entry(
        entry_id,
        stream_id,
        seq,
        envelope.timestamp.clone(),
        parent_id,
        &proj,
    )
}

/// Recovers a [`DmMessageEnvelope`] from a [`SessionEntry::InterAgentMessage`].
///
/// # Errors
///
/// Returns an error if `entry` is not a DM `InterAgentMessage` projection.
pub fn entry_to_dm_message(entry: &SessionEntry) -> Result<DmMessageEnvelope, String> {
    let SessionEntry::InterAgentMessage(msg) = entry else {
        return Err("SessionEntry is not InterAgentMessage".to_owned());
    };
    inter_agent_entry_to_projection(msg)?.to_dm_message()
}

/// Archives a [`DeliveryEventEnvelope`] as a canonical [`SessionEntry::Custom`] entry matching
/// `x-agent-comms.delivery_event.v1`.
///
/// # Errors
///
/// Propagates serialization or extension-harness errors.
pub fn delivery_event_to_custom_entry(
    entry_id: impl Into<String>,
    stream_id: impl Into<String>,
    seq: u64,
    timestamp: impl Into<String>,
    parent_id: Option<String>,
    envelope: &DeliveryEventEnvelope,
) -> Result<SessionEntry, SessionError> {
    let data = serialize_map_value(envelope, DELIVERY_EVENT_CUSTOM_TYPE)?;
    Ok(SessionEntry::Custom(CustomEntry {
        base: EntryBase {
            id: entry_id.into(),
            stream_id: stream_id.into(),
            seq,
            parent_id,
            logical_parent_id: None,
            timestamp: timestamp.into(),
            completed_at: None,
            origin: EntryOrigin {
                harness: x_agent_comms_harness()?,
                native_id: Some(envelope.message_id.clone()),
                native_type: Some(envelope.event_type.clone()),
                native_stream_id: Some(envelope.agent.clone()),
                native_seq: None,
                raw: None,
                raw_protobuf_b64: None,
                extra_fields: None,
            },
            annotations: None,
        },
        custom_type: DELIVERY_EVENT_CUSTOM_TYPE.to_owned(),
        participates_in_context: false,
        display: Some(false),
        content: None,
        data: Some(CustomData::Json(data)),
    }))
}

/// Archives a [`SessionHandoffPointer`] as a canonical [`SessionEntry::Custom`] entry matching
/// `x-agent-comms.handoff_pointer.v1`.
///
/// # Errors
///
/// Propagates serialization or extension-harness errors.
pub fn handoff_pointer_to_custom_entry(
    entry_id: impl Into<String>,
    stream_id: impl Into<String>,
    seq: u64,
    parent_id: Option<String>,
    pointer: &SessionHandoffPointer,
) -> Result<SessionEntry, SessionError> {
    let data = serialize_map_value(pointer, HANDOFF_POINTER_CUSTOM_TYPE)?;
    Ok(SessionEntry::Custom(CustomEntry {
        base: EntryBase {
            id: entry_id.into(),
            stream_id: stream_id.into(),
            seq,
            parent_id,
            logical_parent_id: None,
            timestamp: pointer.created_at.clone(),
            completed_at: None,
            origin: EntryOrigin {
                harness: x_agent_comms_harness()?,
                native_id: Some(pointer.agent_session_id.clone()),
                native_type: Some(HANDOFF_POINTER_CUSTOM_TYPE.to_owned()),
                native_stream_id: pointer.stream_id.clone(),
                native_seq: None,
                raw: None,
                raw_protobuf_b64: None,
                extra_fields: None,
            },
            annotations: None,
        },
        custom_type: HANDOFF_POINTER_CUSTOM_TYPE.to_owned(),
        participates_in_context: false,
        display: Some(false),
        content: None,
        data: Some(CustomData::Json(data)),
    }))
}

/// Metadata required to build a complete [`AgentSession`] archive for an `agent-comms` node/slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveSessionMetadata {
    pub session_id: String,
    pub stream_id: String,
    pub title: Option<String>,
    pub created_at: String,
    pub updated_at: Option<String>,
    pub cwd: String,
    pub device_id: String,
    pub certificate_fingerprint: String,
    pub rooms: Vec<String>,
    pub petnames: BTreeMap<String, String>,
    pub peer_fingerprints: BTreeMap<String, String>,
}

/// Assembles a schema-valid canonical [`AgentSession`] declaring `x-agent-comms` extension
/// state and archived mesh entries.
///
/// # Errors
///
/// Returns [`SessionError`] if serialization or extension identifier parsing fails.
pub fn build_archive_session(
    meta: &ArchiveSessionMetadata,
    slot: Option<&IdentitySlot>,
    entries: Vec<SessionEntry>,
) -> Result<AgentSession, SessionError> {
    let harness_name = x_agent_comms_harness()?;
    let ext_id = ExtensionHarnessName::parse(HARNESS_EXTENSION_ID)?;

    let mut extensions: ExtensionDeclarationMap = BTreeMap::new();
    extensions.insert(
        ext_id,
        ExtensionDeclaration {
            version: "1.0.0".to_owned(),
            schema: None,
            manifest: None,
            required: Some(false),
            description: Some(
                "Agent Comms TCP mesh room/DM messages, delivery receipts, and handoff pointers."
                    .to_owned(),
            ),
            config: None,
        },
    );

    let mut ext_state = Map::new();
    ext_state.insert(
        "device_id".to_owned(),
        Value::String(meta.device_id.clone()),
    );
    ext_state.insert(
        "certificate_fingerprint".to_owned(),
        Value::String(meta.certificate_fingerprint.clone()),
    );
    if let Some(s) = slot {
        ext_state.insert(
            "identity_slot".to_owned(),
            serialize_map_value(&s.to_protocol_ref(), "identity_slot")?,
        );
    }
    if !meta.rooms.is_empty() {
        ext_state.insert(
            "rooms".to_owned(),
            Value::Array(meta.rooms.iter().cloned().map(Value::String).collect()),
        );
    }
    if !meta.petnames.is_empty() {
        let map = meta
            .petnames
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        ext_state.insert("petnames".to_owned(), Value::Object(map));
    }
    if !meta.peer_fingerprints.is_empty() {
        let map = meta
            .peer_fingerprints
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        ext_state.insert("peer_fingerprints".to_owned(), Value::Object(map));
    }

    let mut hstate = HarnessStateMap::default();
    hstate
        .extensions
        .insert(HARNESS_EXTENSION_ID.to_owned(), Value::Object(ext_state));

    let active_leaf_id = entries.last().map(|e| e.base().id.clone());
    Ok(AgentSession {
        schema_uri: Some(CANONICAL_SESSION_SCHEMA_ID.to_owned()),
        spec_version: SPEC_VERSION.to_owned(),
        extensions: Some(extensions),
        session: SessionMetadata {
            id: meta.session_id.clone(),
            title: meta.title.clone(),
            slug: None,
            created_at: meta.created_at.clone(),
            updated_at: meta.updated_at.clone(),
            archived_at: None,
            workspace: WorkspaceInfo {
                cwd: meta.cwd.clone(),
                roots: None,
                project_id: None,
                git: None,
                sandboxes: None,
            },
            origin: SessionOrigin {
                harness: harness_name,
                harness_version: Some(crate::OWN_PACKAGE_VERSION.to_owned()),
                schema_version: Some("1.0.0".to_owned()),
                surface: Some("mesh".to_owned()),
                native_session_id: Some(meta.device_id.clone()),
                native_path: None,
                parent_session_ref: None,
                raw_metadata: None,
            },
            active_state: Some(ActiveState {
                active_stream_id: Some(meta.stream_id.clone()),
                active_leaf_id,
                ..ActiveState::default()
            }),
            usage_totals: None,
            provider_bindings: None,
            sync_cursors: None,
        },
        streams: vec![ExecutionStream {
            id: meta.stream_id.clone(),
            kind: StreamKind::Main,
            parent_stream_id: None,
            spawned_by_entry_id: None,
            spawned_by_tool_call_id: None,
            depth: Some(0),
            name: Some("agent-comms mesh".to_owned()),
            role: None,
            nickname: None,
            agent_path: None,
            status: None,
            wait_kind: None,
            active_leaf_id: entries.last().map(|e| e.base().id.clone()),
            model: None,
            fork_lineage: None,
            raw_metadata: None,
        }],
        entries,
        artifacts: None,
        harness_state: Some(hstate),
        fidelity_report: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_session::{RedactOptions, SchemaValidateOptions};

    #[test]
    fn room_and_dm_messages_round_trip_and_pass_strict_manifest_validation() {
        let engine = build_comms_portable_engine().expect("build comms portable engine");
        let slot = IdentitySlot {
            harness: "claude-code".to_owned(),
            cwd: "/workspace/demo".to_owned(),
            dir: None,
            data_dir: None,
            agent_session_id: Some("as-1234".to_owned()),
            stream_id: Some("main".to_owned()),
        };
        let room_msg = RoomMessage {
            id: "msg-room-1".to_owned(),
            from: "peer-a".to_owned(),
            room: "mesh/general".to_owned(),
            content: "Please inspect handoff session as-1234.".to_owned(),
            timestamp: "2026-12-16T16:00:00Z".to_owned(),
            reply_to: Some("msg-room-0".to_owned()),
            read_by: vec!["peer-a".to_owned(), "peer-b".to_owned()],
            streaming_behavior: Some(TypesStreamingBehavior::Steer),
        };
        let room_env = room_message_to_envelope(
            &room_msg,
            slot.agent_session_id.clone(),
            slot.stream_id.clone(),
        );
        let room_entry =
            room_message_to_entry("ent-1", "main", 0, None, &room_env, true).expect("room entry");
        let recovered_room_env = entry_to_room_message(&room_entry).expect("recover room");
        assert_eq!(recovered_room_env, room_env);
        assert_eq!(envelope_to_room_message(&recovered_room_env), room_msg);

        let dm_msg = DmMessage {
            id: "msg-dm-1".to_owned(),
            from: "peer-b".to_owned(),
            to: "peer-a".to_owned(),
            content: "Confirmed receipt.".to_owned(),
            timestamp: "2026-12-16T16:01:00Z".to_owned(),
            read_by: vec![],
            streaming_behavior: Some(TypesStreamingBehavior::FollowUp),
        };
        let dm_env = dm_message_to_envelope(&dm_msg, Some("as-1234".to_owned()), None);
        let dm_entry =
            dm_message_to_entry("ent-2", "main", 1, Some("ent-1".to_owned()), &dm_env, false)
                .expect("dm entry");
        let recovered_dm_env = entry_to_dm_message(&dm_entry).expect("recover dm");
        assert_eq!(recovered_dm_env, dm_env);
        assert_eq!(envelope_to_dm_message(&recovered_dm_env), dm_msg);

        let delivery_env = delivery_status_to_envelope(
            "msg-dm-1",
            "peer-b",
            Some("mesh/general"),
            &TypesMessageDelivery::Queued {
                reason: TypesTransientSendFailure::NotConnected,
            },
            Some("as-1234".to_owned()),
            Some("main".to_owned()),
        );
        let delivery_entry = delivery_event_to_custom_entry(
            "ent-3",
            "main",
            2,
            "2026-12-16T16:01:01Z",
            Some("ent-2".to_owned()),
            &delivery_env,
        )
        .expect("delivery entry");

        let handoff = SessionHandoffPointer {
            agent_session_id: "as-1234".to_owned(),
            stream_id: Some("main".to_owned()),
            harness: Some("claude-code".to_owned()),
            target_peer_id: Some("peer-b".to_owned()),
            room: Some("mesh/general".to_owned()),
            created_at: "2026-12-16T16:02:00Z".to_owned(),
        };
        let handoff_entry =
            handoff_pointer_to_custom_entry("ent-4", "main", 3, Some("ent-3".to_owned()), &handoff)
                .expect("handoff entry");

        let meta = ArchiveSessionMetadata {
            session_id: "as-comms-archive-1".to_owned(),
            stream_id: "main".to_owned(),
            title: Some("Mesh Archive".to_owned()),
            created_at: "2026-12-16T16:00:00Z".to_owned(),
            updated_at: Some("2026-12-16T16:02:00Z".to_owned()),
            cwd: "/workspace/demo".to_owned(),
            device_id: "aabbccdd11223344".to_owned(),
            certificate_fingerprint: "sha256:0011223344556677".to_owned(),
            rooms: vec!["mesh/general".to_owned()],
            petnames: BTreeMap::from([("peer-b".to_owned(), "reviewer".to_owned())]),
            peer_fingerprints: BTreeMap::from([("peer-b".to_owned(), "sha256:9988".to_owned())]),
        };
        let archive = build_archive_session(
            &meta,
            Some(&slot),
            vec![room_entry, dm_entry, delivery_entry, handoff_entry],
        )
        .expect("build archive session");

        engine
            .validate_session(&archive, &SchemaValidateOptions::strict())
            .expect("strict two-pass archive validation");
    }

    #[test]
    fn comms_redaction_bundle_scrubs_secrets_across_archived_sessions() {
        let engine = build_comms_portable_engine().expect("build comms portable engine");
        let slot = IdentitySlot::new("codex", "/Users/alice/repo");
        let sensitive_text = concat!(
            "Code AbCdEfGhIjKlMnOpQrStUvWxYz012345:2026-12-16T16:00:00Z:aabbccddeeff00112233445566778899 ",
            "#pairingSecret=s3cr3tPairingTokenVal ",
            "-----BEGIN PGP PRIVATE KEY BLOCK-----\nabc\n-----END PGP PRIVATE KEY BLOCK----- ",
            "{\"connectionCode\":\"AbCdEfGhIjKlMnOpQrStUvWx\",\"passphrase\":\"hunter2secret\"}"
        );
        let msg = DmMessage {
            id: "dm-sec".to_owned(),
            from: "peer-a".to_owned(),
            to: "peer-b".to_owned(),
            content: sensitive_text.to_owned(),
            timestamp: "2026-12-16T16:05:00Z".to_owned(),
            read_by: vec![],
            streaming_behavior: None,
        };
        let env = dm_message_to_envelope(&msg, None, None);
        let entry = dm_message_to_entry("ent-sec", "main", 0, None, &env, false).expect("entry");
        let meta = ArchiveSessionMetadata {
            session_id: "as-redact-1".to_owned(),
            stream_id: "main".to_owned(),
            title: None,
            created_at: "2026-12-16T16:05:00Z".to_owned(),
            updated_at: None,
            cwd: "/Users/alice/repo".to_owned(),
            device_id: "aabbccdd11223344".to_owned(),
            certificate_fingerprint: "sha256:0011".to_owned(),
            rooms: vec![],
            petnames: BTreeMap::new(),
            peer_fingerprints: BTreeMap::new(),
        };
        let archive = build_archive_session(&meta, Some(&slot), vec![entry]).expect("archive");

        let (redacted, summary) = engine
            .redact_session(&archive, &RedactOptions::default())
            .expect("redact archive");
        let serialized = serde_json::to_string(&redacted).expect("serialize redacted");
        assert!(!serialized.contains("AbCdEfGhIjKlMnOpQrStUvWxYz012345"));
        assert!(!serialized.contains("s3cr3tPairingTokenVal"));
        assert!(!serialized.contains("BEGIN PGP PRIVATE KEY BLOCK"));
        assert!(!serialized.contains("hunter2secret"));
        assert!(!serialized.contains("/Users/alice"));
        assert!(summary.pattern_replacements >= 4);
    }
}
