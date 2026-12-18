//! Transport-agnostic newline-delimited JSON-RPC server for MCP stdio endpoints.

pub mod framing;
pub mod protocol;
pub mod server;

pub use framing::{FramingError, LineBuffer};
pub use protocol::{
    ERR_INTERNAL_ERROR, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND,
    ERR_PARSE_ERROR, JSONRPC_VERSION, JsonRpcError, LATEST_PROTOCOL_VERSION, RequestId,
    STDIO_DEFAULT_MAX_BUFFER_BYTES, SUPPORTED_PROTOCOL_VERSIONS, ServerCapabilities, ServerConfig,
    ServerInfo, ToolCallResult, ToolContent, ToolDefinition, ToolsCapability,
    encode_claude_channel_notification, encode_error_response, encode_notification,
    encode_result_response, frame_line, negotiate_protocol_version,
};
pub use server::{McpServer, ServerEffect};
