//! Delivery outcome classification (`delivered`, `undelivered`, `refused`) and refusal formatting.

use serde::Serialize;

use agent_comms_types::{MessageDelivery, TransientSendFailure};

/// Outcome of delivering a wire-mesh `manage` command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SendOutcome {
    Delivered,
    Undelivered {
        reason: TransientSendFailure,
    },
    Refused {
        code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

/// Maps a wire-mesh `manage` error code to a transient delivery failure, or `None` for permanent refusals.
#[must_use]
pub fn transient_outcome_code(code: &str) -> Option<TransientSendFailure> {
    match code {
        "timeout" => Some(TransientSendFailure::Timeout),
        "not_connected" | "no_route" => Some(TransientSendFailure::NotConnected),
        _ => None,
    }
}

/// Classifies a wire-mesh `manage` result (`ok` or `error` with `code` and optional `message`).
#[must_use]
pub fn classify_manage_outcome(
    result: &str,
    code: Option<&str>,
    message: Option<&str>,
) -> SendOutcome {
    if result == "ok" {
        return SendOutcome::Delivered;
    }
    let raw_code = code.unwrap_or("unknown");
    if let Some(reason) = transient_outcome_code(raw_code) {
        return SendOutcome::Undelivered { reason };
    }
    let clean_message = message.filter(|text| !text.is_empty()).map(str::to_owned);
    SendOutcome::Refused {
        code: raw_code.to_owned(),
        message: clean_message,
    }
}

/// Formats a permanent refusal code and optional peer message for human display.
#[must_use]
pub fn describe_refusal(code: &str, message: Option<&str>) -> String {
    match message.filter(|text| !text.is_empty()) {
        Some(text) => format!("{code}: {text}"),
        None => code.to_owned(),
    }
}

/// Formats a human-readable summary of a [`SendOutcome`] addressed to `target`.
#[must_use]
pub fn describe_delivery_for(target: &str, outcome: &SendOutcome) -> String {
    match outcome {
        SendOutcome::Delivered => format!("Delivered to {target}"),
        SendOutcome::Undelivered { reason } => {
            let label = match reason {
                TransientSendFailure::Timeout => "timeout",
                TransientSendFailure::NotConnected => "not_connected",
                TransientSendFailure::ConnectionLost => "connection_lost",
            };
            format!("Queued for {target} ({label})")
        }
        SendOutcome::Refused { code, message } => {
            format!(
                "Refused by {target}: {}",
                describe_refusal(code, message.as_deref())
            )
        }
    }
}

/// Formats a one-line, human-readable rendering of a [`MessageDelivery`] for one recipient.
#[must_use]
pub fn describe_message_delivery_for(delivery: &MessageDelivery, agent: &str) -> String {
    match delivery {
        MessageDelivery::Delivered => format!("delivered to {agent}"),
        MessageDelivery::Read => format!("read by {agent}"),
        MessageDelivery::Queued { reason } => {
            let label = match reason {
                TransientSendFailure::Timeout => "timeout",
                TransientSendFailure::NotConnected => "not_connected",
                TransientSendFailure::ConnectionLost => "connection_lost",
            };
            format!("queued for {agent} ({label}), not yet delivered")
        }
        MessageDelivery::Refused { code } => format!("refused by {agent} ({code})"),
        MessageDelivery::Dropped => format!("dropped for {agent}, never delivered"),
        MessageDelivery::Expired => format!("expired for {agent}, never delivered"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_all_six_message_delivery_variants() {
        assert_eq!(
            describe_message_delivery_for(&MessageDelivery::Delivered, "alice"),
            "delivered to alice"
        );
        assert_eq!(
            describe_message_delivery_for(&MessageDelivery::Read, "alice"),
            "read by alice"
        );
        assert_eq!(
            describe_message_delivery_for(
                &MessageDelivery::Queued {
                    reason: TransientSendFailure::Timeout
                },
                "alice"
            ),
            "queued for alice (timeout), not yet delivered"
        );
        assert_eq!(
            describe_message_delivery_for(
                &MessageDelivery::Queued {
                    reason: TransientSendFailure::NotConnected
                },
                "bob"
            ),
            "queued for bob (not_connected), not yet delivered"
        );
        assert_eq!(
            describe_message_delivery_for(
                &MessageDelivery::Queued {
                    reason: TransientSendFailure::ConnectionLost
                },
                "bob"
            ),
            "queued for bob (connection_lost), not yet delivered"
        );
        assert_eq!(
            describe_message_delivery_for(
                &MessageDelivery::Refused {
                    code: "NO_GRANT".to_owned()
                },
                "alice"
            ),
            "refused by alice (NO_GRANT)"
        );
        assert_eq!(
            describe_message_delivery_for(&MessageDelivery::Dropped, "alice"),
            "dropped for alice, never delivered"
        );
        assert_eq!(
            describe_message_delivery_for(&MessageDelivery::Expired, "alice"),
            "expired for alice, never delivered"
        );
    }
}
