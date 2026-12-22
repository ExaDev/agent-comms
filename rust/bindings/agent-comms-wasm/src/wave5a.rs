//! Wasm bindings for Wave 5A (`#512`): sans-IO MCP JSON-RPC handler (`agent-comms-mcp`).

use std::collections::BTreeMap;

use agent_comms_mcp::{
    ERR_INTERNAL_ERROR, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND,
    ERR_PARSE_ERROR, FramingError, JSONRPC_VERSION, JsonRpcError, LATEST_PROTOCOL_VERSION,
    LineBuffer, McpServer, RequestId, STDIO_DEFAULT_MAX_BUFFER_BYTES, SUPPORTED_PROTOCOL_VERSIONS,
    ServerCapabilities, ServerConfig, ServerEffect, ServerInfo, ToolCallResult, ToolDefinition,
    encode_error_response,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;

use crate::serde_to_js;
use crate::wave3a::to_js_err;

#[derive(Serialize)]
#[allow(non_snake_case)]
struct McpConstants {
    JSONRPC_VERSION: &'static str,
    LATEST_PROTOCOL_VERSION: &'static str,
    SUPPORTED_PROTOCOL_VERSIONS: &'static [&'static str],
    STDIO_DEFAULT_MAX_BUFFER_BYTES: usize,
    ERR_PARSE_ERROR: i32,
    ERR_INVALID_REQUEST: i32,
    ERR_METHOD_NOT_FOUND: i32,
    ERR_INVALID_PARAMS: i32,
    ERR_INTERNAL_ERROR: i32,
}

/// Returns MCP JSON-RPC protocol constants matching `agent-comms-mcp`.
///
/// # Errors
///
/// Returns a JS error if conversion fails (infallible in practice).
#[wasm_bindgen(js_name = mcpConstants)]
pub fn wasm_mcp_constants() -> Result<JsValue, JsValue> {
    serde_to_js(&McpConstants {
        JSONRPC_VERSION,
        LATEST_PROTOCOL_VERSION,
        SUPPORTED_PROTOCOL_VERSIONS,
        STDIO_DEFAULT_MAX_BUFFER_BYTES,
        ERR_PARSE_ERROR,
        ERR_INVALID_REQUEST,
        ERR_METHOD_NOT_FOUND,
        ERR_INVALID_PARAMS,
        ERR_INTERNAL_ERROR,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmMcpConfig {
    name: String,
    version: String,
    #[serde(default)]
    instructions: Option<String>,
    #[serde(default)]
    capabilities: Option<ServerCapabilities>,
    #[serde(default)]
    tools: Vec<ToolDefinition>,
    #[serde(default)]
    max_buffer_bytes: Option<usize>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WasmServerEffect {
    SendLine {
        line: String,
    },
    #[serde(rename_all = "camelCase")]
    CallTool {
        request_id: RequestId,
        name: String,
        arguments: Map<String, Value>,
    },
    #[serde(rename_all = "camelCase")]
    CancelRequest {
        request_id: RequestId,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

fn convert_effects(effects: Vec<ServerEffect>) -> Vec<WasmServerEffect> {
    effects
        .into_iter()
        .map(|effect| match effect {
            ServerEffect::SendLine(line) => WasmServerEffect::SendLine { line },
            ServerEffect::CallTool {
                request_id,
                name,
                arguments,
                meta: _,
            } => WasmServerEffect::CallTool {
                request_id,
                name,
                arguments,
            },
            ServerEffect::CancelRequest { request_id, reason } => {
                WasmServerEffect::CancelRequest { request_id, reason }
            }
        })
        .collect()
}

fn framing_error_effects(err: FramingError) -> Vec<WasmServerEffect> {
    let line = match err {
        FramingError::BufferOverflow { max_bytes } => encode_error_response(
            None,
            JsonRpcError::invalid_request(format!(
                "ReadBuffer exceeded maximum size of {max_bytes} bytes"
            )),
        ),
        FramingError::InvalidUtf8 => encode_error_response(
            None,
            JsonRpcError::parse_error("invalid UTF-8 sequence in stdio line"),
        ),
    };
    vec![WasmServerEffect::SendLine { line }]
}

fn serialize_effects(effects: &[WasmServerEffect]) -> String {
    serde_json::to_string(effects).unwrap_or_else(|_| "[]".to_owned())
}

/// Wasm-backed sans-IO MCP stdio JSON-RPC server + newline line buffer.
#[wasm_bindgen]
pub struct WasmMcpServer {
    inner: McpServer,
    buffer: LineBuffer,
}

#[wasm_bindgen]
impl WasmMcpServer {
    /// Parses configuration JSON and creates a new [`WasmMcpServer`].
    ///
    /// # Errors
    ///
    /// Returns a JS error if `config_json` is invalid JSON or lacks required fields.
    #[wasm_bindgen(constructor)]
    pub fn new(config_json: &str) -> Result<WasmMcpServer, JsValue> {
        let cfg: WasmMcpConfig = serde_json::from_str(config_json)
            .map_err(|err| to_js_err(&format!("invalid MCP server config: {err}")))?;
        let buffer = match cfg.max_buffer_bytes {
            Some(limit) => LineBuffer::with_max_bytes(limit),
            None => LineBuffer::new(),
        };
        let inner = McpServer::new(ServerConfig {
            server_info: ServerInfo {
                name: cfg.name,
                version: cfg.version,
            },
            capabilities: cfg.capabilities.unwrap_or_default(),
            instructions: cfg.instructions,
            tools: cfg.tools,
        });
        Ok(Self { inner, buffer })
    }

    /// Feeds raw bytes from stdio into the newline framing buffer and handles every complete line.
    #[wasm_bindgen(js_name = feedChunk)]
    pub fn feed_chunk(&mut self, chunk: &[u8]) -> String {
        let effects = match self.buffer.push_bytes(chunk) {
            Ok(lines) => {
                let mut all = Vec::new();
                for line in lines {
                    all.extend(convert_effects(self.inner.handle_line(&line)));
                }
                all
            }
            Err(err) => framing_error_effects(err),
        };
        serialize_effects(&effects)
    }

    /// Handles a single JSON-RPC line directly without buffering.
    #[wasm_bindgen(js_name = handleLine)]
    pub fn handle_line(&mut self, line: &str) -> String {
        let effects = convert_effects(self.inner.handle_line(line));
        serialize_effects(&effects)
    }

    /// Flushes any trailing unterminated line at EOF.
    #[wasm_bindgen(js_name = finishStream)]
    pub fn finish_stream(&mut self) -> String {
        let effects = match self.buffer.finish() {
            Ok(Some(line)) => convert_effects(self.inner.handle_line(&line)),
            Ok(None) => Vec::new(),
            Err(err) => framing_error_effects(err),
        };
        serialize_effects(&effects)
    }

    /// Resolves an active `tools/call` invocation with a serialized [`ToolCallResult`].
    ///
    /// # Errors
    ///
    /// Returns a JS error if `request_id_json` or `result_json` fails JSON decoding.
    #[wasm_bindgen(js_name = completeToolCall)]
    pub fn complete_tool_call(
        &mut self,
        request_id_json: &str,
        result_json: &str,
    ) -> Result<Option<String>, JsValue> {
        let request_id: RequestId = serde_json::from_str(request_id_json)
            .map_err(|err| to_js_err(&format!("invalid requestId: {err}")))?;
        let result: ToolCallResult = serde_json::from_str(result_json)
            .map_err(|err| to_js_err(&format!("invalid ToolCallResult: {err}")))?;
        Ok(self.inner.complete_tool_call(&request_id, result))
    }

    /// Fails an active `tools/call` invocation with an `isError: true` result.
    ///
    /// # Errors
    ///
    /// Returns a JS error if `request_id_json` fails JSON decoding.
    #[wasm_bindgen(js_name = failToolCall)]
    pub fn fail_tool_call(
        &mut self,
        request_id_json: &str,
        message: &str,
    ) -> Result<Option<String>, JsValue> {
        let request_id: RequestId = serde_json::from_str(request_id_json)
            .map_err(|err| to_js_err(&format!("invalid requestId: {err}")))?;
        Ok(self.inner.fail_tool_call(&request_id, message))
    }

    /// Encodes a JSON-RPC 2.0 notification line without trailing `\n`.
    ///
    /// # Errors
    ///
    /// Returns a JS error if `params_json` is not valid JSON.
    #[wasm_bindgen(js_name = encodeNotification)]
    pub fn encode_notification(
        &self,
        method: &str,
        params_json: Option<String>,
    ) -> Result<String, JsValue> {
        let params = match params_json {
            Some(raw) => Some(
                serde_json::from_str(&raw)
                    .map_err(|err| to_js_err(&format!("invalid notification params: {err}")))?,
            ),
            None => None,
        };
        Ok(self.inner.notification_line(method, params))
    }

    /// Encodes a `notifications/claude/channel` notification line without trailing `\n`.
    ///
    /// # Errors
    ///
    /// Returns a JS error if `meta_json` is not a valid JSON object.
    #[wasm_bindgen(js_name = encodeClaudeChannelNotification)]
    pub fn encode_claude_channel_notification(
        &self,
        content: &str,
        meta_json: &str,
    ) -> Result<String, JsValue> {
        let meta: BTreeMap<String, Value> = serde_json::from_str(meta_json)
            .map_err(|err| to_js_err(&format!("invalid channel meta object: {err}")))?;
        Ok(self.inner.claude_channel_notification_line(content, meta))
    }

    /// Whether `notifications/initialized` has been observed.
    #[wasm_bindgen(js_name = isInitialized)]
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.inner.is_initialized()
    }

    /// Number of currently in-flight `tools/call` invocations.
    #[wasm_bindgen(js_name = inFlightCount)]
    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        self.inner.in_flight_count()
    }
}
