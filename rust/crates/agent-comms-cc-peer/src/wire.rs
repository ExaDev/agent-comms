//! Wire-format authentication lines, user message frames, and all 6 control frames.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::envelope::{FromMode, is_valid_envelope_address};
use crate::error::{CcPeerError, MAX_FRAME_CHARS, is_valid_safe_int, is_valid_safe_u64};
use crate::keyfile::is_valid_peer_token;

const WIRE_TYPE_AUTH: &str = "auth";
const WIRE_TYPE_USER: &str = "user";
const WIRE_TYPE_CONTROL: &str = "control";

/// Line 1 of every `cc-peer` connection (`{"type":"auth","token":"..."}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthLine {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub token: String,
}

/// Message scheduling priority accepted by Claude Code inboxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Next,
    Later,
}

/// File attachment descriptor embedded inside `UserFrame`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAttachment {
    pub path: String,
    pub file_name: String,
    pub file_size: u64,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}

/// Inner `message` object on a `user` wire frame (`{"role":"user","content":"..."}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMessage {
    pub role: String,
    pub content: String,
}

/// Line 2 payload for user turn delivery (`"type":"user"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserFrame {
    #[serde(rename = "msgV")]
    pub msg_v: i64,
    pub msg_id: String,
    #[serde(rename = "type")]
    pub msg_type: String,
    pub message: UserMessage,
    pub priority: Priority,
    pub from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_attachments: Option<Vec<FileAttachment>>,
}

/// Delivery verdict status reported back via `peer_message_status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerMessageStatusKind {
    Held,
    Delivered,
    Denied,
    Expired,
    Dropped,
}

/// Drop taxonomy reported on `status: "dropped"` receipts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DropReason {
    RateLimited,
    Duplicate,
    HopLoop,
    HopRunaway,
    QueueFull,
}

/// Control frame reporting delivery status / hold outcome (`peer_message_status`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerMessageStatus {
    pub status: PeerMessageStatusKind,
    pub reason: String,
    pub from: String,
    pub orig_msg_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_reason: Option<DropReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped_msg_ids: Option<Vec<String>>,
    #[serde(rename = "msgV")]
    pub msg_v: i64,
    pub msg_id: String,
}

/// Control frame subscribing to target turn-idle notifications (`notify_when_idle`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyWhenIdle {
    pub from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_mode: Option<FromMode>,
    #[serde(rename = "msgV")]
    pub msg_v: i64,
    pub msg_id: String,
}

/// Target state emitted inside `peer_idle_notice`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerIdleState {
    Idle,
    Exited,
}

/// Control frame pushed when a subscribed peer finishes a turn or exits (`peer_idle_notice`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeerIdleNotice {
    pub orig_msg_id: String,
    pub state: PeerIdleState,
    pub finished_at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_mode: Option<FromMode>,
    #[serde(rename = "msgV")]
    pub msg_v: i64,
    pub msg_id: String,
}

/// Handover reason for `yield_artifact_replies` (unrecognized values default to `Claim`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum YieldReason {
    Resume,
    #[default]
    Claim,
}

fn deserialize_yield_reason_lossy<'de, D>(deserializer: D) -> Result<YieldReason, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    match val.as_ref().and_then(Value::as_str) {
        Some("resume") => Ok(YieldReason::Resume),
        _ => Ok(YieldReason::Claim),
    }
}

/// Optional requester metadata attached to `yield_artifact_replies`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct YieldRequester {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmux: Option<String>,
}

/// Same-conversation control frame requesting handover of artifact-reply generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct YieldArtifactReplies {
    pub from: String,
    pub msg_id: String,
    pub session_id: String,
    pub slugs: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_yield_reason_lossy")]
    pub reason: YieldReason,
    pub sent_at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requester: Option<YieldRequester>,
    #[serde(rename = "msgV")]
    pub msg_v: i64,
}

/// Response to `yield_artifact_replies` (`artifact_replies_yielded`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRepliesYielded {
    pub orig_msg_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yielded: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_held: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    #[serde(rename = "msgV")]
    pub msg_v: i64,
    pub msg_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Hand-back control frame restoring artifact ownership (`unyield_artifact_replies`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnyieldArtifactReplies {
    pub orig_msg_id: String,
    pub slugs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<bool>,
    #[serde(rename = "msgV")]
    pub msg_v: i64,
    pub msg_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Union of all 6 control frames carried with `"type":"control"`.
#[derive(Clone, Debug, PartialEq)]
pub enum ControlFrame {
    PeerMessageStatus(PeerMessageStatus),
    NotifyWhenIdle(NotifyWhenIdle),
    PeerIdleNotice(PeerIdleNotice),
    YieldArtifactReplies(YieldArtifactReplies),
    ArtifactRepliesYielded(ArtifactRepliesYielded),
    UnyieldArtifactReplies(UnyieldArtifactReplies),
}

/// Top-level line 2 wire frame union (`WireFrameSchema`).
#[derive(Clone, Debug, PartialEq)]
pub enum WireFrame {
    User(UserFrame),
    Control(ControlFrame),
}

/// Validates and serializes a line-1 auth frame.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidFrame`] if `token` is not 32 lowercase hex digits.
pub fn encode_auth_line(token: &str) -> Result<String, CcPeerError> {
    if !is_valid_peer_token(token) {
        return Err(CcPeerError::InvalidFrame(
            "auth token must be 32 lowercase hex characters".to_owned(),
        ));
    }
    let auth = AuthLine {
        msg_type: WIRE_TYPE_AUTH.to_owned(),
        token: token.to_owned(),
    };
    serde_json::to_string(&auth)
        .map_err(|e| CcPeerError::InvalidFrame(format!("serialize auth line: {e}")))
}

/// Parses and validates a line-1 auth frame against `auth-line.schema.json`.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidFrame`] on malformed JSON or field violations.
pub fn decode_auth_line(line: &str) -> Result<AuthLine, CcPeerError> {
    let val: Value = serde_json::from_str(line)
        .map_err(|e| CcPeerError::InvalidFrame(format!("invalid auth line JSON: {e}")))?;
    let obj = val
        .as_object()
        .ok_or_else(|| CcPeerError::InvalidFrame("auth line must be a JSON object".to_owned()))?;
    for key in obj.keys() {
        if key != "type" && key != "token" {
            return Err(CcPeerError::InvalidFrame(format!(
                "unexpected auth line field '{key}'"
            )));
        }
    }
    let auth: AuthLine = serde_json::from_value(val)
        .map_err(|e| CcPeerError::InvalidFrame(format!("invalid auth line: {e}")))?;
    if auth.msg_type != WIRE_TYPE_AUTH || !is_valid_peer_token(&auth.token) {
        return Err(CcPeerError::InvalidFrame(
            "invalid auth type or token format".to_owned(),
        ));
    }
    Ok(auth)
}

/// Validates a [`WireFrame`] against all schema constraints before serializing.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidFrame`] on schema validation violations or
/// [`CcPeerError::MessageTooLarge`] when a user frame exceeds `MAX_FRAME_CHARS`.
pub fn encode_wire_frame(frame: &WireFrame) -> Result<String, CcPeerError> {
    validate_wire_frame(frame)?;
    let line = match frame {
        WireFrame::User(user) => serde_json::to_string(user),
        WireFrame::Control(ctrl) => serialize_control_frame(ctrl),
    }
    .map_err(|e| CcPeerError::InvalidFrame(format!("serialize wire frame: {e}")))?;

    if matches!(frame, WireFrame::User(_)) {
        let utf16_len = line.encode_utf16().count();
        if utf16_len > MAX_FRAME_CHARS {
            return Err(CcPeerError::MessageTooLarge {
                chars: utf16_len,
                cap: MAX_FRAME_CHARS,
            });
        }
    }
    Ok(line)
}

/// Parses and validates a single JSON wire frame line (`WireFrameSchema`).
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidFrame`] if the JSON or frame schema is invalid.
pub fn decode_wire_frame(line: &str) -> Result<WireFrame, CcPeerError> {
    let val: Value = serde_json::from_str(line)
        .map_err(|e| CcPeerError::InvalidFrame(format!("invalid frame JSON: {e}")))?;
    let obj = val
        .as_object()
        .ok_or_else(|| CcPeerError::InvalidFrame("wire frame must be a JSON object".to_owned()))?;
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| CcPeerError::InvalidFrame("wire frame missing string 'type'".to_owned()))?;

    let frame = match kind {
        WIRE_TYPE_USER => {
            let user: UserFrame = serde_json::from_value(val)
                .map_err(|e| CcPeerError::InvalidFrame(format!("invalid user frame: {e}")))?;
            WireFrame::User(user)
        }
        WIRE_TYPE_CONTROL => {
            let action = obj.get("action").and_then(Value::as_str).ok_or_else(|| {
                CcPeerError::InvalidFrame("control frame missing 'action'".into())
            })?;
            let ctrl = match action {
                "peer_message_status" => ControlFrame::PeerMessageStatus(
                    serde_json::from_value(val)
                        .map_err(|e| CcPeerError::InvalidFrame(format!("invalid receipt: {e}")))?,
                ),
                "notify_when_idle" => {
                    ControlFrame::NotifyWhenIdle(serde_json::from_value(val).map_err(|e| {
                        CcPeerError::InvalidFrame(format!("invalid notify_when_idle: {e}"))
                    })?)
                }
                "peer_idle_notice" => {
                    ControlFrame::PeerIdleNotice(serde_json::from_value(val).map_err(|e| {
                        CcPeerError::InvalidFrame(format!("invalid peer_idle_notice: {e}"))
                    })?)
                }
                "yield_artifact_replies" => ControlFrame::YieldArtifactReplies(
                    serde_json::from_value(val).map_err(|e| {
                        CcPeerError::InvalidFrame(format!("invalid yield_artifact_replies: {e}"))
                    })?,
                ),
                "artifact_replies_yielded" => ControlFrame::ArtifactRepliesYielded(
                    serde_json::from_value(val).map_err(|e| {
                        CcPeerError::InvalidFrame(format!("invalid artifact_replies_yielded: {e}"))
                    })?,
                ),
                "unyield_artifact_replies" => ControlFrame::UnyieldArtifactReplies(
                    serde_json::from_value(val).map_err(|e| {
                        CcPeerError::InvalidFrame(format!("invalid unyield_artifact_replies: {e}"))
                    })?,
                ),
                other => {
                    return Err(CcPeerError::InvalidFrame(format!(
                        "unknown control action '{other}'"
                    )));
                }
            };
            WireFrame::Control(ctrl)
        }
        other => {
            return Err(CcPeerError::InvalidFrame(format!(
                "unknown frame type '{other}'"
            )));
        }
    };

    validate_wire_frame(&frame)?;
    Ok(frame)
}

/// Encodes a complete two-line (`[auth_line, frame_line]`) exchange.
///
/// # Errors
///
/// Returns [`CcPeerError`] if either `token` or `frame` fails validation/size caps.
pub fn encode_exchange_lines(token: &str, frame: &WireFrame) -> Result<[String; 2], CcPeerError> {
    let auth = encode_auth_line(token)?;
    let wire = encode_wire_frame(frame)?;
    Ok([auth, wire])
}

/// Formats newline-terminated payload bytes (`lines.join("\n") + "\n"`) ready for a UDS/pipe write.
#[must_use]
pub fn format_wire_payload(lines: &[String]) -> Vec<u8> {
    let mut out = lines.join("\n");
    out.push('\n');
    out.into_bytes()
}

fn serialize_control_frame(ctrl: &ControlFrame) -> Result<String, serde_json::Error> {
    let mut value = match ctrl {
        ControlFrame::PeerMessageStatus(inner) => {
            let mut v = serde_json::to_value(inner)?;
            insert_control_tag(&mut v, "peer_message_status");
            v
        }
        ControlFrame::NotifyWhenIdle(inner) => {
            let mut v = serde_json::to_value(inner)?;
            insert_control_tag(&mut v, "notify_when_idle");
            v
        }
        ControlFrame::PeerIdleNotice(inner) => {
            let mut v = serde_json::to_value(inner)?;
            insert_control_tag(&mut v, "peer_idle_notice");
            v
        }
        ControlFrame::YieldArtifactReplies(inner) => {
            let mut v = serde_json::to_value(inner)?;
            insert_control_tag(&mut v, "yield_artifact_replies");
            v
        }
        ControlFrame::ArtifactRepliesYielded(inner) => {
            let mut v = serde_json::to_value(inner)?;
            insert_control_tag(&mut v, "artifact_replies_yielded");
            v
        }
        ControlFrame::UnyieldArtifactReplies(inner) => {
            let mut v = serde_json::to_value(inner)?;
            insert_control_tag(&mut v, "unyield_artifact_replies");
            v
        }
    };
    if let Some(obj) = value.as_object_mut() {
        obj.entry("type".to_owned())
            .or_insert_with(|| Value::String(WIRE_TYPE_CONTROL.to_owned()));
    }
    serde_json::to_string(&value)
}

fn insert_control_tag(value: &mut Value, action: &str) {
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "type".to_owned(),
            Value::String(WIRE_TYPE_CONTROL.to_owned()),
        );
        obj.insert("action".to_owned(), Value::String(action.to_owned()));
    }
}

/// Validates schema invariants on a decoded or caller-constructed [`WireFrame`].
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidFrame`] when any field constraint is violated.
pub fn validate_wire_frame(frame: &WireFrame) -> Result<(), CcPeerError> {
    match frame {
        WireFrame::User(u) => validate_user_frame(u),
        WireFrame::Control(c) => validate_control_frame(c),
    }
}

fn validate_user_frame(u: &UserFrame) -> Result<(), CcPeerError> {
    if u.msg_type != WIRE_TYPE_USER {
        return Err(CcPeerError::InvalidFrame(
            "UserFrame type must be 'user'".to_owned(),
        ));
    }
    if u.message.role != "user" {
        return Err(CcPeerError::InvalidFrame(
            "UserFrame message.role must be 'user'".to_owned(),
        ));
    }
    if !is_valid_safe_int(u.msg_v) {
        return Err(CcPeerError::InvalidFrame(
            "msgV out of safe integer range".into(),
        ));
    }
    if u.msg_id.is_empty() {
        return Err(CcPeerError::InvalidFrame("msg_id must not be empty".into()));
    }
    if !is_valid_envelope_address(&u.from) {
        return Err(CcPeerError::InvalidFrame(format!(
            "invalid UserFrame from address: '{}'",
            u.from
        )));
    }
    if let Some(attachments) = u.file_attachments.as_deref() {
        if attachments.len() > 16 {
            return Err(CcPeerError::InvalidFrame(
                "file_attachments exceeds maximum of 16 entries".to_owned(),
            ));
        }
        for att in attachments {
            if att.path.is_empty() || att.file_name.is_empty() {
                return Err(CcPeerError::InvalidFrame(
                    "attachment path and file_name must be non-empty".to_owned(),
                ));
            }
            if !is_valid_safe_u64(att.file_size) {
                return Err(CcPeerError::InvalidFrame(
                    "attachment file_size exceeds MAX_SAFE_INTEGER".to_owned(),
                ));
            }
            if !is_valid_sha256_hex(&att.sha256) {
                return Err(CcPeerError::InvalidFrame(format!(
                    "attachment sha256 invalid: '{}'",
                    att.sha256
                )));
            }
        }
    }
    Ok(())
}

fn validate_control_frame(ctrl: &ControlFrame) -> Result<(), CcPeerError> {
    match ctrl {
        ControlFrame::PeerMessageStatus(s) => {
            require_safe_int(s.msg_v, "msgV")?;
            require_non_empty(&s.msg_id, "msg_id")?;
            require_non_empty(&s.orig_msg_id, "orig_msg_id")?;
            require_from_addr(&s.from)?;
        }
        ControlFrame::NotifyWhenIdle(n) => {
            require_safe_int(n.msg_v, "msgV")?;
            require_non_empty(&n.msg_id, "msg_id")?;
            require_from_addr(&n.from)?;
        }
        ControlFrame::PeerIdleNotice(n) => {
            require_safe_int(n.msg_v, "msgV")?;
            require_non_empty(&n.msg_id, "msg_id")?;
            require_non_empty(&n.orig_msg_id, "orig_msg_id")?;
            require_from_addr(&n.from)?;
            if !n.finished_at.is_finite() {
                return Err(CcPeerError::InvalidFrame(
                    "finished_at must be a finite number".to_owned(),
                ));
            }
        }
        ControlFrame::YieldArtifactReplies(y) => {
            require_safe_int(y.msg_v, "msgV")?;
            if y.from.len() > 512 || y.session_id.len() > 512 {
                return Err(CcPeerError::InvalidFrame(
                    "yield_artifact_replies from/session_id exceeds 512".to_owned(),
                ));
            }
            if y.msg_id.is_empty() || y.msg_id.len() > 128 {
                return Err(CcPeerError::InvalidFrame(
                    "yield_artifact_replies msg_id length must be 1..=128".to_owned(),
                ));
            }
            if !y.sent_at.is_finite() || y.claimed_at.is_some_and(|t| !t.is_finite()) {
                return Err(CcPeerError::InvalidFrame(
                    "yield_artifact_replies timestamps must be finite".to_owned(),
                ));
            }
            validate_slugs(&y.slugs)?;
        }
        ControlFrame::ArtifactRepliesYielded(y) => {
            require_safe_int(y.msg_v, "msgV")?;
            require_non_empty(&y.msg_id, "msg_id")?;
            if y.orig_msg_id.len() > 128 {
                return Err(CcPeerError::InvalidFrame(
                    "orig_msg_id exceeds 128 characters".to_owned(),
                ));
            }
        }
        ControlFrame::UnyieldArtifactReplies(u) => {
            require_safe_int(u.msg_v, "msgV")?;
            require_non_empty(&u.msg_id, "msg_id")?;
            if u.orig_msg_id.len() > 128 {
                return Err(CcPeerError::InvalidFrame(
                    "orig_msg_id exceeds 128 characters".to_owned(),
                ));
            }
            validate_slugs(&u.slugs)?;
        }
    }
    Ok(())
}

fn require_safe_int(val: i64, field: &str) -> Result<(), CcPeerError> {
    if !is_valid_safe_int(val) {
        return Err(CcPeerError::InvalidFrame(format!(
            "{field} out of safe integer range"
        )));
    }
    Ok(())
}

fn require_non_empty(val: &str, field: &str) -> Result<(), CcPeerError> {
    if val.is_empty() {
        return Err(CcPeerError::InvalidFrame(format!(
            "{field} must not be empty"
        )));
    }
    Ok(())
}

fn require_from_addr(from: &str) -> Result<(), CcPeerError> {
    if !is_valid_envelope_address(from) {
        return Err(CcPeerError::InvalidFrame(format!(
            "invalid control frame 'from' address: '{from}'"
        )));
    }
    Ok(())
}

fn validate_slugs(slugs: &[String]) -> Result<(), CcPeerError> {
    if slugs.len() > 16 {
        return Err(CcPeerError::InvalidFrame(
            "slugs exceeds maximum of 16 entries".to_owned(),
        ));
    }
    for slug in slugs {
        if slug.len() > 128 {
            return Err(CcPeerError::InvalidFrame(
                "slug exceeds 128 characters".to_owned(),
            ));
        }
    }
    Ok(())
}

fn is_valid_sha256_hex(val: &str) -> bool {
    val.len() == 64
        && val
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
