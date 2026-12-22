//! Sans-IO JSON-RPC state machine for MCP stdio servers.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value, json};

use crate::protocol::{
    JSONRPC_VERSION, JsonRpcError, RequestId, ServerCapabilities, ServerConfig, ToolCallResult,
    ToolsCapability, encode_claude_channel_notification, encode_error_response,
    encode_notification, encode_result_response, negotiate_protocol_version,
};

/// Effect emitted by [`McpServer`] for the runtime host to execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEffect {
    /// Send a single serialized JSON-RPC line followed by `\n`.
    SendLine(String),
    /// Dispatch a validated `tools/call` invocation; settle later with `complete_tool_call` or
    /// `fail_tool_call`.
    CallTool {
        request_id: RequestId,
        name: String,
        arguments: Map<String, Value>,
        /// The request's `params._meta`, where a client names the session calling.
        meta: Option<Map<String, Value>>,
    },
    /// Abort an in-flight tool invocation requested by `notifications/cancelled`.
    CancelRequest {
        request_id: RequestId,
        reason: Option<String>,
    },
}

/// Transport-agnostic MCP JSON-RPC 2.0 server state machine.
#[derive(Clone, Debug)]
pub struct McpServer {
    config: ServerConfig,
    initialized: bool,
    client_protocol_version: Option<String>,
    client_info: Option<Value>,
    client_capabilities: Option<Value>,
    in_flight: HashSet<RequestId>,
}

impl McpServer {
    /// Creates a new [`McpServer`]. Automatically advertises `capabilities.tools` when tools are
    /// registered and the caller did not set `capabilities.tools`.
    #[must_use]
    pub fn new(mut config: ServerConfig) -> Self {
        if !config.tools.is_empty() && config.capabilities.tools.is_none() {
            config.capabilities.tools = Some(ToolsCapability { list_changed: None });
        }
        Self {
            config,
            initialized: false,
            client_protocol_version: None,
            client_info: None,
            client_capabilities: None,
            in_flight: HashSet::new(),
        }
    }

    /// Whether `notifications/initialized` has been observed.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Protocol revision selected during `initialize`, if completed.
    #[must_use]
    pub fn negotiated_protocol_version(&self) -> Option<&str> {
        self.client_protocol_version.as_deref()
    }

    /// Number of currently active `tools/call` requests awaiting completion or cancellation.
    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    /// Immutable reference to the server's configuration.
    #[must_use]
    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Immutable reference to the client info sent in `initialize`, if any.
    #[must_use]
    pub fn client_info(&self) -> Option<&Value> {
        self.client_info.as_ref()
    }

    /// Immutable reference to the client capabilities sent in `initialize`, if any.
    #[must_use]
    pub fn client_capabilities(&self) -> Option<&Value> {
        self.client_capabilities.as_ref()
    }

    /// Processes a single line of input and returns the effects to perform.
    pub fn handle_line(&mut self, line: &str) -> Vec<ServerEffect> {
        if line.trim().is_empty() {
            return Vec::new();
        }
        let parsed: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(err) => {
                return vec![ServerEffect::SendLine(encode_error_response(
                    None,
                    JsonRpcError::parse_error(format!("Parse error: {err}")),
                ))];
            }
        };
        let Some(obj) = parsed.as_object() else {
            return vec![ServerEffect::SendLine(encode_error_response(
                None,
                JsonRpcError::invalid_request("Invalid Request: expected JSON object"),
            ))];
        };

        let has_id = obj.contains_key("id");
        let valid_id = obj.get("id").and_then(RequestId::from_json_value);

        if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
            return vec![ServerEffect::SendLine(encode_error_response(
                valid_id.as_ref(),
                JsonRpcError::invalid_request("Invalid Request: jsonrpc must be \"2.0\""),
            ))];
        }

        let method = match obj.get("method") {
            None => {
                if has_id && (obj.contains_key("result") || obj.contains_key("error")) {
                    return Vec::new();
                }
                return vec![ServerEffect::SendLine(encode_error_response(
                    valid_id.as_ref(),
                    JsonRpcError::invalid_request("Invalid Request: missing method"),
                ))];
            }
            Some(Value::String(method)) => method.as_str(),
            Some(_) => {
                return vec![ServerEffect::SendLine(encode_error_response(
                    valid_id.as_ref(),
                    JsonRpcError::invalid_request("Invalid Request: method must be a string"),
                ))];
            }
        };

        if !has_id {
            return self.handle_notification(method, obj.get("params"));
        }

        let Some(id) = valid_id else {
            return vec![ServerEffect::SendLine(encode_error_response(
                None,
                JsonRpcError::invalid_request("Invalid Request: id must be a string or integer"),
            ))];
        };

        self.handle_request(id, method, obj.get("params"))
    }

    fn handle_notification(&mut self, method: &str, params: Option<&Value>) -> Vec<ServerEffect> {
        match method {
            "notifications/initialized" => {
                self.initialized = true;
                Vec::new()
            }
            "notifications/cancelled" => {
                let Some(params_obj) = params.and_then(Value::as_object) else {
                    return Vec::new();
                };
                let Some(request_id) = params_obj
                    .get("requestId")
                    .and_then(RequestId::from_json_value)
                else {
                    return Vec::new();
                };
                if !self.in_flight.remove(&request_id) {
                    return Vec::new();
                }
                let reason = params_obj
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                vec![ServerEffect::CancelRequest { request_id, reason }]
            }
            _ => Vec::new(),
        }
    }

    fn handle_request(
        &mut self,
        id: RequestId,
        method: &str,
        params: Option<&Value>,
    ) -> Vec<ServerEffect> {
        match method {
            "initialize" => self.handle_initialize(id, params),
            "ping" => vec![ServerEffect::SendLine(encode_result_response(
                &id,
                json!({}),
            ))],
            "tools/list" => vec![ServerEffect::SendLine(encode_result_response(
                &id,
                json!({ "tools": self.config.tools }),
            ))],
            "tools/call" => self.handle_tools_call(id, params),
            _ => vec![ServerEffect::SendLine(encode_error_response(
                Some(&id),
                JsonRpcError::method_not_found(format!("Method not found: {method}")),
            ))],
        }
    }

    fn handle_initialize(&mut self, id: RequestId, params: Option<&Value>) -> Vec<ServerEffect> {
        let Some(params_obj) = params.and_then(Value::as_object) else {
            return vec![ServerEffect::SendLine(encode_error_response(
                Some(&id),
                JsonRpcError::invalid_params("Invalid initialize params: expected object"),
            ))];
        };
        let Some(requested_version) = params_obj.get("protocolVersion").and_then(Value::as_str)
        else {
            return vec![ServerEffect::SendLine(encode_error_response(
                Some(&id),
                JsonRpcError::invalid_params(
                    "Invalid initialize params: expected protocolVersion string",
                ),
            ))];
        };
        let protocol_version = negotiate_protocol_version(requested_version);
        self.client_protocol_version = Some(protocol_version.to_owned());
        self.client_info = params_obj.get("clientInfo").cloned();
        self.client_capabilities = params_obj.get("capabilities").cloned();

        let mut result = Map::new();
        result.insert(
            "protocolVersion".to_owned(),
            Value::String(protocol_version.to_owned()),
        );
        result.insert(
            "capabilities".to_owned(),
            serde_json::to_value(&self.config.capabilities)
                .unwrap_or_else(|_| serde_json::to_value(ServerCapabilities::default()).unwrap()),
        );
        result.insert(
            "serverInfo".to_owned(),
            serde_json::to_value(&self.config.server_info).unwrap_or(Value::Null),
        );
        if let Some(ref instructions) = self.config.instructions {
            result.insert(
                "instructions".to_owned(),
                Value::String(instructions.clone()),
            );
        }

        vec![ServerEffect::SendLine(encode_result_response(
            &id,
            Value::Object(result),
        ))]
    }

    fn handle_tools_call(&mut self, id: RequestId, params: Option<&Value>) -> Vec<ServerEffect> {
        let Some(params_obj) = params.and_then(Value::as_object) else {
            return vec![ServerEffect::SendLine(encode_error_response(
                Some(&id),
                JsonRpcError::invalid_params("Invalid tools/call params: expected object"),
            ))];
        };
        let Some(name) = params_obj.get("name").and_then(Value::as_str) else {
            return vec![ServerEffect::SendLine(encode_error_response(
                Some(&id),
                JsonRpcError::invalid_params("Invalid tools/call params: expected tool name"),
            ))];
        };
        let arguments = match params_obj.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => {
                return vec![ServerEffect::SendLine(encode_error_response(
                    Some(&id),
                    JsonRpcError::invalid_params(
                        "Invalid tools/call params: arguments must be an object",
                    ),
                ))];
            }
        };
        if !self.config.tools.iter().any(|tool| tool.name == name) {
            return vec![ServerEffect::SendLine(encode_error_response(
                Some(&id),
                JsonRpcError::invalid_params(format!("Unknown tool: {name}")),
            ))];
        }
        if !self.in_flight.insert(id.clone()) {
            return vec![ServerEffect::SendLine(encode_error_response(
                Some(&id),
                JsonRpcError::invalid_request("Invalid Request: duplicate in-flight request id"),
            ))];
        }

        vec![ServerEffect::CallTool {
            request_id: id,
            name: name.to_owned(),
            arguments,
            meta: params_obj.get("_meta").and_then(Value::as_object).cloned(),
        }]
    }

    /// Resolves an active `tools/call` with a [`ToolCallResult`], returning `None` if already
    /// cancelled or unknown.
    pub fn complete_tool_call(
        &mut self,
        request_id: &RequestId,
        result: ToolCallResult,
    ) -> Option<String> {
        if !self.in_flight.remove(request_id) {
            return None;
        }
        let payload = serde_json::to_value(&result).unwrap_or_else(|_| {
            serde_json::to_value(ToolCallResult::error("Failed to serialize tool result")).unwrap()
        });
        Some(encode_result_response(request_id, payload))
    }

    /// Resolves an active `tools/call` with an `isError: true` result, returning `None` if already
    /// cancelled or unknown.
    pub fn fail_tool_call(&mut self, request_id: &RequestId, message: &str) -> Option<String> {
        self.complete_tool_call(request_id, ToolCallResult::error(message))
    }

    /// Resolves an active `tools/call` with a JSON-RPC protocol error response, returning `None`
    /// if already cancelled or unknown.
    pub fn fail_tool_call_protocol(
        &mut self,
        request_id: &RequestId,
        error: JsonRpcError,
    ) -> Option<String> {
        if !self.in_flight.remove(request_id) {
            return None;
        }
        Some(encode_error_response(Some(request_id), error))
    }

    /// Builds a JSON-RPC notification line for an arbitrary method.
    #[must_use]
    pub fn notification_line(&self, method: &str, params: Option<Value>) -> String {
        encode_notification(method, params)
    }

    /// Builds a `notifications/claude/channel` JSON-RPC notification line.
    #[must_use]
    pub fn claude_channel_notification_line(
        &self,
        content: &str,
        meta: BTreeMap<String, Value>,
    ) -> String {
        encode_claude_channel_notification(content, meta)
    }

    /// Convenience helper running `handle_line` synchronously for callers with synchronous tool
    /// handlers.
    pub fn handle_line_sync<F>(&mut self, line: &str, mut call_tool: F) -> Vec<String>
    where
        F: FnMut(&str, &Map<String, Value>) -> Result<ToolCallResult, String>,
    {
        let mut out = Vec::new();
        for effect in self.handle_line(line) {
            match effect {
                ServerEffect::SendLine(reply) => out.push(reply),
                ServerEffect::CallTool {
                    request_id,
                    name,
                    arguments,
                    meta: _,
                } => {
                    let reply = match call_tool(&name, &arguments) {
                        Ok(result) => self.complete_tool_call(&request_id, result),
                        Err(err) => self.fail_tool_call(&request_id, &err),
                    };
                    if let Some(reply_line) = reply {
                        out.push(reply_line);
                    }
                }
                ServerEffect::CancelRequest { .. } => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE_ERROR,
        LATEST_PROTOCOL_VERSION, ServerInfo, ToolContent, ToolDefinition,
    };

    fn test_server(experimental: BTreeMap<String, Value>, instructions: Option<&str>) -> McpServer {
        McpServer::new(ServerConfig {
            server_info: ServerInfo {
                name: "test-server".to_owned(),
                version: "1.2.3".to_owned(),
            },
            capabilities: ServerCapabilities {
                tools: None,
                experimental,
            },
            instructions: instructions.map(str::to_owned),
            tools: vec![ToolDefinition {
                name: "echo".to_owned(),
                title: Some("Echo".to_owned()),
                description: Some("Echo text".to_owned()),
                input_schema: json!({
                    "type": "object",
                    "properties": { "msg": { "type": "string" } },
                    "required": ["msg"]
                }),
            }],
        })
    }

    fn parse_reply(effect: &ServerEffect) -> Value {
        match effect {
            ServerEffect::SendLine(line) => serde_json::from_str(line).unwrap(),
            other => panic!("expected SendLine, got {other:?}"),
        }
    }

    #[test]
    fn initialize_ping_tools_list_and_claude_channel() {
        let mut experimental = BTreeMap::new();
        experimental.insert("claude/channel".to_owned(), json!({}));
        let mut server = test_server(experimental, Some("Follow instructions"));

        let init_effects = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "cli", "version": "0" }
                }
            })
            .to_string(),
        );
        assert_eq!(init_effects.len(), 1);
        let init_reply = parse_reply(&init_effects[0]);
        assert_eq!(
            init_reply,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {
                        "tools": {},
                        "experimental": { "claude/channel": {} }
                    },
                    "serverInfo": { "name": "test-server", "version": "1.2.3" },
                    "instructions": "Follow instructions"
                }
            })
        );
        assert_eq!(server.negotiated_protocol_version(), Some("2025-06-18"));

        // Unknown protocolVersion falls back to LATEST_PROTOCOL_VERSION.
        let fallback_effects = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": "init-2",
                "method": "initialize",
                "params": { "protocolVersion": "1990-01-01" }
            })
            .to_string(),
        );
        assert_eq!(
            parse_reply(&fallback_effects[0])["result"]["protocolVersion"],
            LATEST_PROTOCOL_VERSION
        );

        assert!(!server.is_initialized());
        assert!(
            server
                .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_empty()
        );
        assert!(server.is_initialized());

        let ping_effects = server.handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#);
        assert_eq!(
            parse_reply(&ping_effects[0]),
            json!({ "jsonrpc": "2.0", "id": 2, "result": {} })
        );

        let list_effects = server.handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#);
        let list_reply = parse_reply(&list_effects[0]);
        assert_eq!(list_reply["result"]["tools"][0]["name"], "echo");
        assert_eq!(
            list_reply["result"]["tools"][0]["inputSchema"]["properties"]["msg"]["type"],
            "string"
        );

        let mut meta = BTreeMap::new();
        meta.insert("streamingBehavior".to_owned(), json!("steer"));
        let note_line = server.claude_channel_notification_line("hi", meta);
        let note: Value = serde_json::from_str(&note_line).unwrap();
        assert_eq!(note["method"], "notifications/claude/channel");
        assert_eq!(note["params"]["content"], "hi");
    }

    #[test]
    fn tools_call_lifecycle_cancellation_and_sync_errors() {
        let mut server = test_server(BTreeMap::new(), None);

        // Missing arguments defaults to empty map.
        let effects = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": "c1",
                "method": "tools/call",
                "params": { "name": "echo" }
            })
            .to_string(),
        );
        assert_eq!(
            effects,
            vec![ServerEffect::CallTool {
                request_id: RequestId::String("c1".to_owned()),
                name: "echo".to_owned(),
                arguments: Map::new(),
                meta: None,
            }]
        );
        assert_eq!(server.in_flight_count(), 1);

        // Duplicate in-flight id is rejected without touching the existing call.
        let dup = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": "c1",
                "method": "tools/call",
                "params": { "name": "echo", "arguments": {} }
            })
            .to_string(),
        );
        assert_eq!(parse_reply(&dup[0])["error"]["code"], ERR_INVALID_REQUEST);

        // Cancel emits CancelRequest and suppresses any later completion/failure.
        let cancel = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": { "requestId": "c1", "reason": "user aborted" }
            })
            .to_string(),
        );
        assert_eq!(
            cancel,
            vec![ServerEffect::CancelRequest {
                request_id: RequestId::String("c1".to_owned()),
                reason: Some("user aborted".to_owned()),
            }]
        );
        assert_eq!(server.in_flight_count(), 0);
        assert!(
            server
                .complete_tool_call(
                    &RequestId::String("c1".to_owned()),
                    ToolCallResult::text("late", false)
                )
                .is_none()
        );
        assert!(
            server
                .fail_tool_call(&RequestId::String("c1".to_owned()), "late fail")
                .is_none()
        );

        // Sync call error returns isError: true and server remains healthy for ping.
        let err_replies = server.handle_line_sync(
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "echo", "arguments": { "msg": "boom" } }
            })
            .to_string(),
            |_name, _args| Err("unreadable file".to_owned()),
        );
        let parsed_err: Value = serde_json::from_str(&err_replies[0]).unwrap();
        assert_eq!(parsed_err["result"]["isError"], true);
        assert_eq!(
            parsed_err["result"]["content"][0]["text"],
            "unreadable file"
        );

        let ping_after = server.handle_line(r#"{"jsonrpc":"2.0","id":10,"method":"ping"}"#);
        assert_eq!(parse_reply(&ping_after[0])["result"], json!({}));

        // Normal completion round-trip.
        let ok_replies = server.handle_line_sync(
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": { "name": "echo", "arguments": { "msg": "ok" } }
            })
            .to_string(),
            |_name, args| {
                Ok(ToolCallResult {
                    content: vec![ToolContent::Text {
                        text: args["msg"].as_str().unwrap_or("").to_owned(),
                    }],
                    is_error: false,
                })
            },
        );
        let parsed_ok: Value = serde_json::from_str(&ok_replies[0]).unwrap();
        assert_eq!(parsed_ok["result"]["isError"], false);
        assert_eq!(parsed_ok["result"]["content"][0]["text"], "ok");
    }

    #[test]
    fn validates_malformed_requests_methods_and_params() {
        let mut server = test_server(BTreeMap::new(), None);

        assert!(server.handle_line("   \t  ").is_empty());
        assert!(
            server
                .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/unknown","params":{}}"#)
                .is_empty()
        );
        assert!(
            server
                .handle_line(r#"{"jsonrpc":"2.0","id":99,"result":{}}"#)
                .is_empty()
        );

        let parse_err = server.handle_line("{not-json");
        assert_eq!(parse_reply(&parse_err[0])["error"]["code"], ERR_PARSE_ERROR);

        let batch = server.handle_line("[1, 2]");
        assert_eq!(parse_reply(&batch[0])["error"]["code"], ERR_INVALID_REQUEST);

        let wrong_ver = server.handle_line(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#);
        assert_eq!(
            parse_reply(&wrong_ver[0])["error"]["code"],
            ERR_INVALID_REQUEST
        );
        assert_eq!(parse_reply(&wrong_ver[0])["id"], 1);

        let bad_id = server.handle_line(r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#);
        assert_eq!(
            parse_reply(&bad_id[0])["error"]["code"],
            ERR_INVALID_REQUEST
        );
        assert_eq!(parse_reply(&bad_id[0])["id"], Value::Null);

        let unknown_method = server.handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"bogus"}"#);
        assert_eq!(
            parse_reply(&unknown_method[0])["error"]["code"],
            ERR_METHOD_NOT_FOUND
        );

        let bad_init = server.handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"initialize"}"#);
        assert_eq!(
            parse_reply(&bad_init[0])["error"]["code"],
            ERR_INVALID_PARAMS
        );

        let unknown_tool = server.handle_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"missing"}}"#,
        );
        assert_eq!(
            parse_reply(&unknown_tool[0])["error"]["code"],
            ERR_INVALID_PARAMS
        );

        let bad_args = server.handle_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"echo","arguments":123}}"#,
        );
        assert_eq!(
            parse_reply(&bad_args[0])["error"]["code"],
            ERR_INVALID_PARAMS
        );
    }
}
