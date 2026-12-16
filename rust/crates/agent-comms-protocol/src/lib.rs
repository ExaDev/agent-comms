//! Sans-I/O protocol envelopes, `InterAgentMessageEntry` projections, session handoff pointers,
//! and pluggable secret redaction rules for `ExaDev/agent-comms`.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![deny(missing_docs)]

use std::collections::BTreeMap;

use serde_derive::{Deserialize, Serialize};

/// Expected `$schema` URI pointing to `ExaDev/agent-session`'s extension meta-schema.
pub const EXTENSION_SCHEMA_URL: &str = "https://raw.githubusercontent.com/ExaDev/agent-session/main/schema/agent-session-extension.schema.json";

/// Harness extension identifier for `agent-comms`.
pub const HARNESS_EXTENSION_ID: &str = "x-agent-comms";

/// Custom entry discriminator for archived mesh delivery events.
pub const DELIVERY_EVENT_CUSTOM_TYPE: &str = "x-agent-comms.delivery_event.v1";

/// Custom entry discriminator for recorded cross-harness handoff pointers.
pub const HANDOFF_POINTER_CUSTOM_TYPE: &str = "x-agent-comms.handoff_pointer.v1";

/// Streaming delivery hint preserved from `agent-comms` messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StreamingBehavior {
    /// Deliver as a steering interruption.
    Steer,
    /// Queue as a follow-up turn.
    FollowUp,
}

/// Session handoff pointer embedded in peer/DM envelopes and `IdentitySlot` records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHandoffPointer {
    /// Canonical `agent-session` UUID/identifier.
    pub agent_session_id: String,
    /// Optional subagent/worktree stream identifier within the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
    /// Optional source harness label (`claude-code`, `codex`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// Optional target peer device identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_peer_id: Option<String>,
    /// Optional room scope associated with the handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// ISO 8601 UTC timestamp when the handoff pointer was emitted.
    pub created_at: String,
}

/// Identity slot reference correlating a harness workspace with an active canonical session pointer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentitySlotRef {
    /// Harness identifier.
    pub harness: String,
    /// Workspace working directory.
    pub cwd: String,
    /// Optional canonical `agent-session` session ID bound to this slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// Optional canonical stream ID bound to this slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
}

/// Transient send failure reasons matching `TransientSendFailureSchema`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransientSendFailure {
    /// Deadline passed without reply.
    Timeout,
    /// No route to recipient at send time.
    NotConnected,
    /// Underlying connection dropped mid-request.
    ConnectionLost,
}

/// Terminal or held delivery status matching `MessageDeliverySchema`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MessageDelivery {
    /// Recipient side acknowledged receipt.
    Delivered,
    /// Recipient bridge consumed message.
    Read,
    /// Held locally for retry after transient failure.
    Queued {
        /// Transient failure category.
        reason: TransientSendFailure,
    },
    /// Permanently rejected by recipient.
    Refused {
        /// Wire refusal code.
        code: String,
    },
    /// Evicted from retry queue.
    Dropped,
    /// Retry window elapsed.
    Expired,
}

/// Mesh room message envelope with optional session handoff pointer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomMessageEnvelope {
    /// Unique message identifier.
    pub id: String,
    /// Sender peer/agent identifier.
    pub from: String,
    /// Target room path/identifier.
    pub room: String,
    /// Plaintext message body.
    pub content: String,
    /// ISO 8601 message timestamp.
    pub timestamp: String,
    /// Optional parent message identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Peers that acknowledged read receipt.
    #[serde(default)]
    pub read_by: Vec<String>,
    /// Optional delivery hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming_behavior: Option<StreamingBehavior>,
    /// Optional canonical `agent-session` handoff pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// Optional canonical `agent-session` stream identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
}

/// Mesh direct-message envelope with optional session handoff pointer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DmMessageEnvelope {
    /// Unique message identifier.
    pub id: String,
    /// Sender peer/agent identifier.
    pub from: String,
    /// Recipient peer/agent identifier.
    pub to: String,
    /// Plaintext message body.
    pub content: String,
    /// ISO 8601 message timestamp.
    pub timestamp: String,
    /// Peers that acknowledged read receipt.
    #[serde(default)]
    pub read_by: Vec<String>,
    /// Optional delivery hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming_behavior: Option<StreamingBehavior>,
    /// Optional canonical `agent-session` handoff pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// Optional canonical `agent-session` stream identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
}

/// Recorded delivery receipt custom entry payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryEventEnvelope {
    /// Delivery event kind (e.g., `"delivery_status"`, `"room_message"`, `"dm"`).
    #[serde(rename = "type")]
    pub event_type: String,
    /// Message identifier.
    pub message_id: String,
    /// Target agent/peer identifier.
    pub agent: String,
    /// Optional room path for room deliveries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// Delivery state.
    pub delivery: MessageDelivery,
    /// Optional correlated canonical session ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// Optional correlated canonical stream ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
}

/// Canonical `agent-session` `InterAgentMessageEntry` projection preserving mesh envelopes losslessly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterAgentMessageProjection {
    /// Entry discriminator (`"inter_agent_message"`).
    pub kind: String,
    /// Sender stream/agent ID.
    pub from_stream_id: Option<String>,
    /// Recipient stream/agent/room ID.
    pub to_stream_id: Option<String>,
    /// Delivery priority (`"steer"` or `"followUp"` when present).
    pub priority: Option<String>,
    /// Whether receipt triggers a turn.
    pub trigger_turn: bool,
    /// Message payload text.
    pub content: String,
    /// Read acknowledgment flag.
    pub read: bool,
    /// Preserved `x-agent-comms.*` annotations enabling lossless reconstruction.
    pub annotations: BTreeMap<String, String>,
}

impl InterAgentMessageProjection {
    /// Projects a [`RoomMessageEnvelope`] onto `InterAgentMessageProjection`.
    #[must_use]
    pub fn from_room_message(msg: &RoomMessageEnvelope, read: bool) -> Self {
        let mut annotations = BTreeMap::new();
        annotations.insert("x-agent-comms.envelope".to_owned(), "room".to_owned());
        annotations.insert("x-agent-comms.message_id".to_owned(), msg.id.clone());
        annotations.insert("x-agent-comms.room".to_owned(), msg.room.clone());
        annotations.insert("x-agent-comms.timestamp".to_owned(), msg.timestamp.clone());
        if let Some(reply_to) = &msg.reply_to {
            annotations.insert("x-agent-comms.reply_to".to_owned(), reply_to.clone());
        }
        if !msg.read_by.is_empty() {
            annotations.insert("x-agent-comms.read_by".to_owned(), msg.read_by.join(","));
        }
        if let Some(session_id) = &msg.agent_session_id {
            annotations.insert(
                "x-agent-comms.agent_session_id".to_owned(),
                session_id.clone(),
            );
        }
        if let Some(stream_id) = &msg.stream_id {
            annotations.insert("x-agent-comms.stream_id".to_owned(), stream_id.clone());
        }
        let priority = streaming_label(msg.streaming_behavior).map(str::to_owned);
        Self {
            kind: "inter_agent_message".to_owned(),
            from_stream_id: Some(msg.from.clone()),
            to_stream_id: Some(msg.room.clone()),
            trigger_turn: msg.streaming_behavior == Some(StreamingBehavior::Steer),
            priority,
            content: msg.content.clone(),
            read,
            annotations,
        }
    }

    /// Reconstructs a [`RoomMessageEnvelope`] from this projection.
    ///
    /// # Errors
    ///
    /// Returns an error string when required `x-agent-comms` annotations are absent or mismatched.
    pub fn to_room_message(&self) -> Result<RoomMessageEnvelope, String> {
        if self
            .annotations
            .get("x-agent-comms.envelope")
            .map(String::as_str)
            != Some("room")
        {
            return Err("projection is not a room message envelope".to_owned());
        }
        let id = self
            .annotations
            .get("x-agent-comms.message_id")
            .cloned()
            .ok_or_else(|| "missing x-agent-comms.message_id".to_owned())?;
        let from = self
            .from_stream_id
            .clone()
            .ok_or_else(|| "missing from_stream_id".to_owned())?;
        let room = self
            .annotations
            .get("x-agent-comms.room")
            .cloned()
            .or_else(|| self.to_stream_id.clone())
            .ok_or_else(|| "missing x-agent-comms.room".to_owned())?;
        let timestamp = self
            .annotations
            .get("x-agent-comms.timestamp")
            .cloned()
            .ok_or_else(|| "missing x-agent-comms.timestamp".to_owned())?;
        Ok(RoomMessageEnvelope {
            id,
            from,
            room,
            content: self.content.clone(),
            timestamp,
            reply_to: self.annotations.get("x-agent-comms.reply_to").cloned(),
            read_by: split_csv(self.annotations.get("x-agent-comms.read_by")),
            streaming_behavior: parse_streaming_label(self.priority.as_deref()),
            agent_session_id: self
                .annotations
                .get("x-agent-comms.agent_session_id")
                .cloned(),
            stream_id: self.annotations.get("x-agent-comms.stream_id").cloned(),
        })
    }

    /// Projects a [`DmMessageEnvelope`] onto `InterAgentMessageProjection`.
    #[must_use]
    pub fn from_dm_message(msg: &DmMessageEnvelope, read: bool) -> Self {
        let mut annotations = BTreeMap::new();
        annotations.insert("x-agent-comms.envelope".to_owned(), "dm".to_owned());
        annotations.insert("x-agent-comms.message_id".to_owned(), msg.id.clone());
        annotations.insert("x-agent-comms.timestamp".to_owned(), msg.timestamp.clone());
        if !msg.read_by.is_empty() {
            annotations.insert("x-agent-comms.read_by".to_owned(), msg.read_by.join(","));
        }
        if let Some(session_id) = &msg.agent_session_id {
            annotations.insert(
                "x-agent-comms.agent_session_id".to_owned(),
                session_id.clone(),
            );
        }
        if let Some(stream_id) = &msg.stream_id {
            annotations.insert("x-agent-comms.stream_id".to_owned(), stream_id.clone());
        }
        let priority = streaming_label(msg.streaming_behavior).map(str::to_owned);
        Self {
            kind: "inter_agent_message".to_owned(),
            from_stream_id: Some(msg.from.clone()),
            to_stream_id: Some(msg.to.clone()),
            trigger_turn: msg.streaming_behavior == Some(StreamingBehavior::Steer),
            priority,
            content: msg.content.clone(),
            read,
            annotations,
        }
    }

    /// Reconstructs a [`DmMessageEnvelope`] from this projection.
    ///
    /// # Errors
    ///
    /// Returns an error string when required `x-agent-comms` annotations are absent or mismatched.
    pub fn to_dm_message(&self) -> Result<DmMessageEnvelope, String> {
        if self
            .annotations
            .get("x-agent-comms.envelope")
            .map(String::as_str)
            != Some("dm")
        {
            return Err("projection is not a dm message envelope".to_owned());
        }
        let id = self
            .annotations
            .get("x-agent-comms.message_id")
            .cloned()
            .ok_or_else(|| "missing x-agent-comms.message_id".to_owned())?;
        let from = self
            .from_stream_id
            .clone()
            .ok_or_else(|| "missing from_stream_id".to_owned())?;
        let to = self
            .to_stream_id
            .clone()
            .ok_or_else(|| "missing to_stream_id".to_owned())?;
        let timestamp = self
            .annotations
            .get("x-agent-comms.timestamp")
            .cloned()
            .ok_or_else(|| "missing x-agent-comms.timestamp".to_owned())?;
        Ok(DmMessageEnvelope {
            id,
            from,
            to,
            content: self.content.clone(),
            timestamp,
            read_by: split_csv(self.annotations.get("x-agent-comms.read_by")),
            streaming_behavior: parse_streaming_label(self.priority.as_deref()),
            agent_session_id: self
                .annotations
                .get("x-agent-comms.agent_session_id")
                .cloned(),
            stream_id: self.annotations.get("x-agent-comms.stream_id").cloned(),
        })
    }
}

fn streaming_label(behavior: Option<StreamingBehavior>) -> Option<&'static str> {
    match behavior {
        Some(StreamingBehavior::Steer) => Some("steer"),
        Some(StreamingBehavior::FollowUp) => Some("followUp"),
        None => None,
    }
}

fn parse_streaming_label(label: Option<&str>) -> Option<StreamingBehavior> {
    match label {
        Some("steer") => Some(StreamingBehavior::Steer),
        Some("followUp") => Some(StreamingBehavior::FollowUp),
        _ => None,
    }
}

fn split_csv(raw: Option<&String>) -> Vec<String> {
    match raw {
        Some(text) if !text.is_empty() => text.split(',').map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// Pluggable secret redaction rule descriptor published by `agent-comms` for `agent-session`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionRuleSpec {
    /// Stable rule identifier.
    pub id: String,
    /// Human-readable description of the secret class matched.
    pub description: String,
    /// Regular expression matching sensitive material.
    pub pattern: String,
    /// Deterministic replacement mask string.
    pub replacement: String,
    /// Entry/payload field scopes targeted during redaction.
    pub target_fields: Vec<String>,
}

/// Returns the canonical pluggable `RedactionRule` pattern bundle for `agent-comms` secrets.
#[must_use]
pub fn redaction_rule_bundle() -> Vec<RedactionRuleSpec> {
    vec![
        RedactionRuleSpec {
            id: "agent_comms_connection_code_message".to_owned(),
            description: "Redact single-use ConnectionCode signing payload `<32-char nanoid>:<ISO-8601>:<hex deviceId>`.".to_owned(),
            pattern: "[A-Za-z0-9_-]{32}:\\d{4}-\\d{2}-\\d{2}T[0-9:.]+(?:Z|[+-]\\d{2}:\\d{2}):[0-9a-fA-F]{16,130}".to_owned(),
            replacement: "[REDACTED:AGENT_COMMS_CONNECTION_CODE]".to_owned(),
            target_fields: vec![
                "content".to_owned(),
                "code".to_owned(),
                "message".to_owned(),
                "annotations".to_owned(),
            ],
        },
        RedactionRuleSpec {
            id: "agent_comms_connection_code_field".to_owned(),
            description: "Redact ConnectionCode JSON `code` tokens inside peer pairing payloads.".to_owned(),
            pattern: "(?i)(\"(?:connection_?code|code)\"\\s*:\\s*\")([A-Za-z0-9_-]{21,64})(\")".to_owned(),
            replacement: "$1[REDACTED:CONNECTION_CODE]$3".to_owned(),
            target_fields: vec![
                "content".to_owned(),
                "raw_json".to_owned(),
                "extra_fields".to_owned(),
            ],
        },
        RedactionRuleSpec {
            id: "agent_comms_web_pairing_secret".to_owned(),
            description: "Redact loopback web-pairing secrets passed via URL fragments or pairing files.".to_owned(),
            pattern: "(?i)(?:web[-_]?pairing[-_]?secret[#:= ]+|#pairingSecret=|#secret=)([A-Za-z0-9_+/=-]{16,})".to_owned(),
            replacement: "[REDACTED:AGENT_COMMS_PAIRING_SECRET]".to_owned(),
            target_fields: vec![
                "content".to_owned(),
                "url".to_owned(),
                "annotations".to_owned(),
            ],
        },
        RedactionRuleSpec {
            id: "agent_comms_pgp_private_key".to_owned(),
            description: "Redact ASCII-armored PGP private key blocks referenced during ConnectionCode signing.".to_owned(),
            pattern: "-----BEGIN PGP PRIVATE KEY BLOCK-----[\\s\\S]*?-----END PGP PRIVATE KEY BLOCK-----".to_owned(),
            replacement: "[REDACTED:PGP_PRIVATE_KEY]".to_owned(),
            target_fields: vec![
                "content".to_owned(),
                "raw_json".to_owned(),
                "extra_fields".to_owned(),
            ],
        },
        RedactionRuleSpec {
            id: "agent_comms_passphrase_field".to_owned(),
            description: "Redact PGP private key passphrase fields or arguments.".to_owned(),
            pattern: "(?i)(\"(?:passphrase|keyPassphrase)\"\\s*:\\s*\")([^\"]+)(\")".to_owned(),
            replacement: "$1[REDACTED:PASSPHRASE]$3".to_owned(),
            target_fields: vec![
                "content".to_owned(),
                "arguments".to_owned(),
                "extra_fields".to_owned(),
            ],
        },
        RedactionRuleSpec {
            id: "agent_comms_cose_capability_token".to_owned(),
            description: "Redact serialized COSE_Sign1 capability tokens (`roomTokens`/`groupTokens`).".to_owned(),
            pattern: "(?i)(\"(?:roomTokens|groupTokens)\"\\s*:\\s*\\{[^}]*?\\[\\s*\")([A-Za-z0-9+/=_-]{24,})(\")".to_owned(),
            replacement: "$1[REDACTED:COSE_CAPABILITY_TOKEN]$3".to_owned(),
            target_fields: vec!["extra_fields".to_owned(), "harness_state".to_owned()],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMITTED_MANIFEST: &str =
        include_str!("../../../../schemas/x-agent-comms.agent-session-ext.json");
    const COMMITTED_REDACTION_RULES: &str =
        include_str!("../../../../schemas/x-agent-comms-redaction-rules.json");

    #[test]
    fn redaction_bundle_matches_committed_json() {
        let parsed: Vec<RedactionRuleSpec> = match serde_json::from_str(COMMITTED_REDACTION_RULES) {
            Ok(rules) => rules,
            Err(error) => unreachable!("committed redaction rules must parse: {error}"),
        };
        assert_eq!(parsed, redaction_rule_bundle());
    }

    #[test]
    fn committed_extension_manifest_declares_expected_identifiers() {
        let parsed: serde_json::Value = match serde_json::from_str(COMMITTED_MANIFEST) {
            Ok(val) => val,
            Err(error) => unreachable!("manifest JSON must parse: {error}"),
        };
        assert_eq!(
            parsed.get("$schema").and_then(serde_json::Value::as_str),
            Some(EXTENSION_SCHEMA_URL)
        );
        assert_eq!(
            parsed.get("harness_id").and_then(serde_json::Value::as_str),
            Some(HARNESS_EXTENSION_ID)
        );
        assert!(
            parsed
                .pointer("/schemas/custom_entries")
                .and_then(|map| map.get(DELIVERY_EVENT_CUSTOM_TYPE))
                .is_some()
        );
        assert!(
            parsed
                .pointer("/schemas/custom_entries")
                .and_then(|map| map.get(HANDOFF_POINTER_CUSTOM_TYPE))
                .is_some()
        );
    }

    #[test]
    fn room_and_dm_envelopes_round_trip_through_inter_agent_projection() {
        let room_msg = RoomMessageEnvelope {
            id: "msg-1".to_owned(),
            from: "peer-a".to_owned(),
            room: "mesh/general".to_owned(),
            content: "handoff ready".to_owned(),
            timestamp: "2026-12-16T16:00:00Z".to_owned(),
            reply_to: Some("msg-0".to_owned()),
            read_by: vec!["peer-a".to_owned(), "peer-b".to_owned()],
            streaming_behavior: Some(StreamingBehavior::Steer),
            agent_session_id: Some("sess-123".to_owned()),
            stream_id: Some("stream-main".to_owned()),
        };
        let room_proj = InterAgentMessageProjection::from_room_message(&room_msg, true);
        assert_eq!(room_proj.kind, "inter_agent_message");
        assert!(room_proj.trigger_turn);
        assert_eq!(room_proj.to_room_message(), Ok(room_msg));

        let dm_msg = DmMessageEnvelope {
            id: "dm-1".to_owned(),
            from: "peer-a".to_owned(),
            to: "peer-b".to_owned(),
            content: "sync complete".to_owned(),
            timestamp: "2026-12-16T16:01:00Z".to_owned(),
            read_by: vec![],
            streaming_behavior: Some(StreamingBehavior::FollowUp),
            agent_session_id: Some("sess-123".to_owned()),
            stream_id: None,
        };
        let dm_proj = InterAgentMessageProjection::from_dm_message(&dm_msg, false);
        assert!(!dm_proj.trigger_turn);
        assert_eq!(dm_proj.priority.as_deref(), Some("followUp"));
        assert_eq!(dm_proj.to_dm_message(), Ok(dm_msg));
    }
}
