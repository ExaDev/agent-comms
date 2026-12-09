//! Delivery outcome classification (`delivered`, `undelivered`, `refused`) and refusal formatting.

use serde::Serialize;

use agent_comms_types::TransientSendFailure;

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
