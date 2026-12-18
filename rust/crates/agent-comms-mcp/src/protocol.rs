//! Wire types, error codes, constants, and JSON-RPC encoding helpers for MCP.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// JSON-RPC protocol version required by MCP messages.
pub const JSONRPC_VERSION: &str = "2.0";

/// Latest MCP protocol revision advertised and chosen as default fallback.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// Supported MCP protocol revisions ordered from newest to oldest.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    LATEST_PROTOCOL_VERSION,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];

/// Default maximum buffered stdio input size before overflow refusal (10 MiB).
pub const STDIO_DEFAULT_MAX_BUFFER_BYTES: usize = 10 * 1024 * 1024;

/// JSON-RPC parse error code (`-32700`).
pub const ERR_PARSE_ERROR: i32 = -32700;

/// JSON-RPC invalid request code (`-32600`).
pub const ERR_INVALID_REQUEST: i32 = -32600;

/// JSON-RPC method not found code (`-32601`).
pub const ERR_METHOD_NOT_FOUND: i32 = -32601;

/// JSON-RPC invalid params code (`-32602`).
pub const ERR_INVALID_PARAMS: i32 = -32602;

/// JSON-RPC internal error code (`-32603`).
pub const ERR_INTERNAL_ERROR: i32 = -32603;

/// JSON-RPC request identifier (string or exact integer).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    String(String),
    Number(i64),
}

impl RequestId {
    /// Parses a valid JSON-RPC `id` (JSON string or integer fitting `i64`).
    #[must_use]
    pub fn from_json_value(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => Some(Self::String(text.clone())),
            Value::Number(num) => num.as_i64().map(Self::Number),
            Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
        }
    }
}

/// Identifying metadata reported in `initialize` responses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
}

/// `tools` capability entry advertised during `initialize`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsCapability {
    #[serde(rename = "listChanged", skip_serializing_if = "Option::is_none")]
    pub list_changed: Option<bool>,
}

/// Server capability set advertised during `initialize`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<ToolsCapability>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub experimental: BTreeMap<String, Value>,
}

/// Metadata and JSON Schema for one registered MCP tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// Static configuration for an [`crate::server::McpServer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    pub server_info: ServerInfo,
    pub capabilities: ServerCapabilities,
    pub instructions: Option<String>,
    pub tools: Vec<ToolDefinition>,
}

/// One content block returned from `tools/call`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ToolContent {
    Text { text: String },
}

/// Result payload returned from `tools/call`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub content: Vec<ToolContent>,
    #[serde(rename = "isError", default)]
    pub is_error: bool,
}

impl ToolCallResult {
    /// Creates a single-text-block [`ToolCallResult`].
    #[must_use]
    pub fn text(text: impl Into<String>, is_error: bool) -> Self {
        Self {
            content: vec![ToolContent::Text { text: text.into() }],
            is_error,
        }
    }

    /// Creates a single-text-block error [`ToolCallResult`] with `is_error: true`.
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self::text(message, true)
    }
}

/// JSON-RPC 2.0 error payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcError {
    #[must_use]
    pub fn parse_error(message: impl Into<String>) -> Self {
        Self {
            code: ERR_PARSE_ERROR,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self {
            code: ERR_INVALID_REQUEST,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn method_not_found(message: impl Into<String>) -> Self {
        Self {
            code: ERR_METHOD_NOT_FOUND,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: ERR_INVALID_PARAMS,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn internal_error(message: impl Into<String>) -> Self {
        Self {
            code: ERR_INTERNAL_ERROR,
            message: message.into(),
            data: None,
        }
    }
}

/// Picks `requested` when listed in [`SUPPORTED_PROTOCOL_VERSIONS`], otherwise [`LATEST_PROTOCOL_VERSION`].
#[must_use]
pub fn negotiate_protocol_version(requested: &str) -> &'static str {
    SUPPORTED_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|&supported| supported == requested)
        .unwrap_or(LATEST_PROTOCOL_VERSION)
}

/// Serializes a JSON-RPC 2.0 result response as a single line without a trailing newline.
#[must_use]
pub fn encode_result_response(id: &RequestId, result: Value) -> String {
    let payload = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    });
    serde_json::to_string(&payload).unwrap_or_default()
}

/// Serializes a JSON-RPC 2.0 error response as a single line without a trailing newline.
#[must_use]
pub fn encode_error_response(id: Option<&RequestId>, error: JsonRpcError) -> String {
    let id_value = match id {
        Some(request_id) => serde_json::to_value(request_id).unwrap_or(Value::Null),
        None => Value::Null,
    };
    let payload = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id_value,
        "error": error,
    });
    serde_json::to_string(&payload).unwrap_or_default()
}

/// Serializes a JSON-RPC 2.0 notification as a single line without a trailing newline.
#[must_use]
pub fn encode_notification(method: &str, params: Option<Value>) -> String {
    let mut map = Map::new();
    map.insert(
        "jsonrpc".to_owned(),
        Value::String(JSONRPC_VERSION.to_owned()),
    );
    map.insert("method".to_owned(), Value::String(method.to_owned()));
    if let Some(params_val) = params {
        map.insert("params".to_owned(), params_val);
    }
    serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// Serializes a `notifications/claude/channel` notification line with `content` and `meta`.
#[must_use]
pub fn encode_claude_channel_notification(content: &str, meta: BTreeMap<String, Value>) -> String {
    let params = json!({
        "content": content,
        "meta": meta,
    });
    encode_notification("notifications/claude/channel", Some(params))
}

/// Appends the stdio newline delimiter to an encoded JSON-RPC line.
#[must_use]
pub fn frame_line(line: &str) -> String {
    let mut framed = String::with_capacity(line.len() + 1);
    framed.push_str(line);
    framed.push('\n');
    framed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_request_ids_only() {
        assert_eq!(
            RequestId::from_json_value(&json!("abc")),
            Some(RequestId::String("abc".to_owned()))
        );
        assert_eq!(
            RequestId::from_json_value(&json!(42)),
            Some(RequestId::Number(42))
        );
        assert_eq!(RequestId::from_json_value(&json!(null)), None);
        assert_eq!(RequestId::from_json_value(&json!(true)), None);
        assert_eq!(RequestId::from_json_value(&json!(1.5)), None);
        assert_eq!(RequestId::from_json_value(&json!([])), None);
        assert_eq!(RequestId::from_json_value(&json!({})), None);
    }

    #[test]
    fn negotiates_supported_and_fallback_protocol_versions() {
        assert_eq!(negotiate_protocol_version("2025-06-18"), "2025-06-18");
        assert_eq!(negotiate_protocol_version("2024-11-05"), "2024-11-05");
        assert_eq!(
            negotiate_protocol_version("1999-01-01"),
            LATEST_PROTOCOL_VERSION
        );
    }

    #[test]
    fn encodes_claude_channel_notification() {
        let mut meta = BTreeMap::new();
        meta.insert(
            "streamingBehavior".to_owned(),
            Value::String("steer".to_owned()),
        );
        let encoded = encode_claude_channel_notification("hello", meta);
        let parsed: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            parsed,
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/claude/channel",
                "params": {
                    "content": "hello",
                    "meta": { "streamingBehavior": "steer" }
                }
            })
        );
        assert_eq!(frame_line(&encoded), format!("{encoded}\n"));
    }
}
