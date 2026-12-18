//! Shared mesh-store constants, hub URL validation, and message history merging.

use agent_comms_types::CommsError;
use agent_comms_types::errors::CODE_INVALID_POLICY;
use serde_json::Value;

/// Lifetime for minted room membership tokens (30 days in milliseconds).
pub const ROOM_TOKEN_LIFETIME_MS: u64 = 2_592_000_000;
/// Lifetime for minted DM send capability grants (30 days in milliseconds).
pub const DM_SEND_GRANT_LIFETIME_MS: u64 = 2_592_000_000;
/// Maximum offline queued delivery events retained per target agent.
pub const MAX_QUEUED_DELIVERIES_PER_AGENT: usize = 100;
/// Maximum pending room requests held per approving member.
pub const MAX_PENDING_ROOM_REQUESTS_PER_MEMBER: usize = 100;
/// Time-to-live for pending room requests (24 hours in milliseconds).
pub const PENDING_ROOM_REQUEST_TTL_MS: u64 = 86_400_000;
/// Loopback bind host used by the first-contact listener.
pub const COORDINATOR_HOST: &str = "127.0.0.1";
/// Default public relay hub URL.
pub const DEFAULT_HUB_URL: &str = "wss://mesh.exadev.io/";
/// Environment variable overriding the relay hub URL.
pub const HUB_URL_ENV_VAR: &str = "AGENT_COMMS_HUB_URL";

/// Validates and resolves the relay hub URL from an explicit override or `AGENT_COMMS_HUB_URL`.
///
/// # Errors
///
/// Returns an error if a non-blank override is not a `ws://` or `wss://` URL with a host.
pub fn resolve_hub_url(raw: Option<&str>) -> Result<String, CommsError> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return Ok(DEFAULT_HUB_URL.to_owned());
    }
    let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
        CommsError::new(
            format!("{HUB_URL_ENV_VAR} must be a ws:// or wss:// URL, got \"{trimmed}\""),
            CODE_INVALID_POLICY,
        )
    })?;
    if !scheme.eq_ignore_ascii_case("ws") && !scheme.eq_ignore_ascii_case("wss") {
        return Err(CommsError::new(
            format!("{HUB_URL_ENV_VAR} must be a ws:// or wss:// URL, got \"{trimmed}\""),
            CODE_INVALID_POLICY,
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(CommsError::new(
            format!("{HUB_URL_ENV_VAR} must be a ws:// or wss:// URL, got \"{trimmed}\""),
            CODE_INVALID_POLICY,
        ));
    }
    Ok(trimmed.to_owned())
}

/// Merges two room/DM message arrays by `id`, preserving local order, appending unseen IDs,
/// and taking the deduplicated union of `readBy` on matching IDs.
#[must_use]
pub fn merge_message_histories(local: &[Value], remote: &[Value]) -> Vec<Value> {
    let mut result: Vec<Value> = local.to_vec();
    for remote_msg in remote {
        let Some(remote_id) = remote_msg.get("id").and_then(Value::as_str) else {
            continue;
        };
        if let Some(existing) = result
            .iter_mut()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(remote_id))
        {
            let mut merged_reads: Vec<String> = existing
                .get("readBy")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(remote_reads) = remote_msg.get("readBy").and_then(Value::as_array) {
                for reader in remote_reads.iter().filter_map(Value::as_str) {
                    if !merged_reads.iter().any(|r| r == reader) {
                        merged_reads.push(reader.to_owned());
                    }
                }
            }
            if let Some(obj) = existing.as_object_mut() {
                obj.insert(
                    "readBy".to_owned(),
                    Value::Array(merged_reads.into_iter().map(Value::String).collect()),
                );
            }
        } else {
            result.push(remote_msg.clone());
        }
    }
    result
}
