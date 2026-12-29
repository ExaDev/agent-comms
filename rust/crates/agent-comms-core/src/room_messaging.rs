//! Sans-IO room and DM sending helpers, history filtering, and delivery-status mapping (`#506`).

use agent_comms_types::errors::{
    CODE_AGENT_NOT_FOUND, CODE_INVALID_NAME, CODE_NOT_MEMBER, CODE_ROOM_NOT_FOUND,
};
use agent_comms_types::{
    CommsError, DmMessage, MessageDelivery, RoomMessage, StreamingBehavior, Visibility,
};
use serde::Serialize;
use wire_mesh_kernel::domain::room_path::{bytes_from_hex, bytes_to_hex};

use crate::room_path::dm_room_path;
use crate::send_outcome::{SendOutcome, describe_refusal};

/// Custom `CommsError` code raised when the single DM recipient refuses delivery.
pub const CODE_SEND_REFUSED: &str = "SEND_REFUSED";

/// Resolved per-member delivery summary for `SentRoomMessage`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedMemberDelivery {
    pub member: String,
    pub delivery: MessageDelivery,
}

/// Pre-send validation, message record, and ordered remote recipients for `sendRoomMessage`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRoomMessagePlan {
    pub message: RoomMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_bytes: Option<Vec<u8>>,
    pub recipients: Vec<String>,
}

/// Resolved route returned by [`plan_send_dm_recipient`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SendDmRoute {
    SelfDm { key: String },
    RemoteDm { key: String },
}

/// Maps a non-refused [`SendOutcome`] (`Delivered` / `Undelivered`) into [`MessageDelivery`].
#[must_use]
pub fn delivery_from_outcome(outcome: &SendOutcome) -> Option<MessageDelivery> {
    match outcome {
        SendOutcome::Delivered => Some(MessageDelivery::Delivered),
        SendOutcome::Undelivered { reason } => Some(MessageDelivery::Queued { reason: *reason }),
        SendOutcome::Refused { .. } => None,
    }
}

/// Turns one recipient's [`SendOutcome`] into a fan-out [`PlannedMemberDelivery`], preserving
/// refusal codes and optional peer reasons in `Refused`.
#[must_use]
pub fn member_delivery_from_outcome(member: &str, outcome: &SendOutcome) -> PlannedMemberDelivery {
    let delivery = match outcome {
        SendOutcome::Refused { code, message } => MessageDelivery::Refused {
            code: describe_refusal(code, message.as_deref()),
        },
        other => delivery_from_outcome(other).unwrap_or(MessageDelivery::Delivered),
    };
    PlannedMemberDelivery {
        member: member.to_owned(),
        delivery,
    }
}

/// Validates membership, token availability, and `replyTo` hex for `sendRoomMessage`, returning
/// the message record, decoded `replyTo` bytes, and member recipients in order (excluding `from`).
///
/// # Errors
///
/// Returns `ROOM_NOT_FOUND`, `NOT_MEMBER`, or `INVALID_NAME` if `replyTo` is malformed hex.
#[allow(clippy::too_many_arguments)]
pub fn plan_send_room_message(
    room_id: &str,
    room_exists: bool,
    is_member: bool,
    has_token: bool,
    from: &str,
    content: &str,
    message_id_bytes: &[u8],
    timestamp: &str,
    reply_to: Option<&str>,
    streaming_behavior: Option<StreamingBehavior>,
    room_members: &[String],
) -> Result<SendRoomMessagePlan, CommsError> {
    if !room_exists {
        return Err(CommsError::new(
            format!("Room {room_id} not found"),
            CODE_ROOM_NOT_FOUND,
        ));
    }
    if !is_member {
        return Err(CommsError::new(
            format!("Not a member of {room_id}"),
            CODE_NOT_MEMBER,
        ));
    }
    if !has_token {
        return Err(CommsError::new(
            format!("No room:member token for {room_id}"),
            CODE_NOT_MEMBER,
        ));
    }

    let reply_to_bytes = match reply_to {
        Some(hex) => Some(bytes_from_hex(hex).ok_or_else(|| {
            CommsError::new(
                format!("Invalid lowercase hex replyTo: {hex:?}"),
                CODE_INVALID_NAME,
            )
        })?),
        None => None,
    };
    let id = bytes_to_hex(message_id_bytes);
    let message = RoomMessage {
        id,
        from: from.to_owned(),
        room: room_id.to_owned(),
        content: content.to_owned(),
        timestamp: timestamp.to_owned(),
        reply_to: reply_to.map(str::to_owned),
        read_by: vec![from.to_owned()],
        streaming_behavior,
    };
    let recipients = room_members
        .iter()
        .filter(|member| member.as_str() != from)
        .cloned()
        .collect();
    Ok(SendRoomMessagePlan {
        message,
        reply_to_bytes,
        recipients,
    })
}

/// Filters `messages` strictly greater than `since` when `since` is non-empty.
#[must_use]
pub fn filter_room_messages(messages: &[RoomMessage], since: Option<&str>) -> Vec<RoomMessage> {
    let Some(cutoff) = since.filter(|s| !s.is_empty()) else {
        return messages.to_vec();
    };
    messages
        .iter()
        .filter(|m| m.timestamp.as_str() > cutoff)
        .cloned()
        .collect()
}

/// Validates the target agent for `sendDm` and returns its storage key (`self:<from>` or `dm_room_path`).
///
/// # Errors
///
/// Returns `AGENT_NOT_FOUND` for unknown or ghost targets, or `INVALID_NAME` for malformed hex IDs.
pub fn plan_send_dm_recipient(
    from: &str,
    to: &str,
    recipient_exists: bool,
    recipient_visibility: Option<Visibility>,
) -> Result<SendDmRoute, CommsError> {
    if to == from {
        return Ok(SendDmRoute::SelfDm {
            key: format!("self:{from}"),
        });
    }
    if !recipient_exists {
        return Err(CommsError::new(
            format!("Agent {to} not found"),
            CODE_AGENT_NOT_FOUND,
        ));
    }
    if recipient_visibility == Some(Visibility::Ghost) {
        return Err(CommsError::new(
            format!("Cannot DM agent {to}"),
            CODE_AGENT_NOT_FOUND,
        ));
    }
    Ok(SendDmRoute::RemoteDm {
        key: dm_room_path(from, to)?,
    })
}

/// Constructs a [`DmMessage`] ready to record locally and dispatch over `room.send`.
#[must_use]
pub fn build_dm_message(
    from: &str,
    to: &str,
    content: &str,
    message_id_bytes: &[u8],
    timestamp: &str,
    streaming_behavior: Option<StreamingBehavior>,
) -> DmMessage {
    DmMessage {
        id: bytes_to_hex(message_id_bytes),
        from: from.to_owned(),
        to: to.to_owned(),
        content: content.to_owned(),
        timestamp: timestamp.to_owned(),
        read_by: vec![from.to_owned()],
        streaming_behavior,
    }
}

/// Maps a single-recipient DM send outcome to [`MessageDelivery`] or `SEND_REFUSED` error.
///
/// # Errors
///
/// Returns `SEND_REFUSED` when `outcome` is [`SendOutcome::Refused`].
pub fn finish_send_dm_outcome(
    to: &str,
    outcome: &SendOutcome,
) -> Result<MessageDelivery, CommsError> {
    match outcome {
        SendOutcome::Refused { code, message } => Err(CommsError::new(
            format!(
                "DM to {to} refused ({})",
                describe_refusal(code, message.as_deref())
            ),
            CODE_SEND_REFUSED,
        )),
        other => Ok(delivery_from_outcome(other).unwrap_or(MessageDelivery::Delivered)),
    }
}

/// Stateless placeholder handle grouping room-messaging operations for `#513`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RoomMessagingCore;

#[cfg(test)]
mod tests {
    use super::*;
    use agent_comms_types::TransientSendFailure;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn send_room_message_validates_preconditions_and_excludes_sender() {
        assert_eq!(
            plan_send_room_message("r", false, true, true, A, "hi", &[1], "t", None, None, &[])
                .unwrap_err()
                .code,
            CODE_ROOM_NOT_FOUND
        );
        assert_eq!(
            plan_send_room_message("r", true, false, true, A, "hi", &[1], "t", None, None, &[])
                .unwrap_err()
                .code,
            CODE_NOT_MEMBER
        );
        assert_eq!(
            plan_send_room_message("r", true, true, false, A, "hi", &[1], "t", None, None, &[])
                .unwrap_err()
                .code,
            CODE_NOT_MEMBER
        );

        let plan = plan_send_room_message(
            "r",
            true,
            true,
            true,
            A,
            "hello",
            &[0x0f, 0x10],
            "2026-01-01T00:00:00.000Z",
            Some("abcd"),
            Some(StreamingBehavior::Steer),
            &[A.to_owned(), B.to_owned()],
        )
        .expect("send plan");
        assert_eq!(plan.message.id, "0f10");
        assert_eq!(plan.reply_to_bytes, Some(vec![0xab, 0xcd]));
        assert_eq!(plan.recipients, vec![B.to_owned()]);
    }

    #[test]
    fn dm_routing_and_outcome_classification_cover_self_ghost_and_refused() {
        assert_eq!(
            plan_send_dm_recipient(A, A, false, None).unwrap(),
            SendDmRoute::SelfDm {
                key: format!("self:{A}")
            }
        );
        assert_eq!(
            plan_send_dm_recipient(A, B, false, None).unwrap_err().code,
            CODE_AGENT_NOT_FOUND
        );
        assert_eq!(
            plan_send_dm_recipient(A, B, true, Some(Visibility::Ghost))
                .unwrap_err()
                .message,
            format!("Cannot DM agent {B}")
        );

        let refused = SendOutcome::Refused {
            code: "denied".to_owned(),
            message: Some("no way".to_owned()),
        };
        let err = finish_send_dm_outcome(B, &refused).unwrap_err();
        assert_eq!(err.code, CODE_SEND_REFUSED);
        assert_eq!(err.message, format!("DM to {B} refused (denied: no way)"));

        let queued = SendOutcome::Undelivered {
            reason: TransientSendFailure::Timeout,
        };
        assert_eq!(
            finish_send_dm_outcome(B, &queued).unwrap(),
            MessageDelivery::Queued {
                reason: TransientSendFailure::Timeout
            }
        );
    }
}
