//! Protocol entities, action unions, wire messages, errors, and Standard Schema definitions for `agent-comms`.

pub mod actions;
pub mod entities;
pub mod errors;
pub mod iso_timestamp;
pub mod map;
pub mod schemas;
pub mod tool_params;
pub mod wire;

pub use actions::CommsAction;
pub use entities::{
    AgentIdentity, AgentStatus, ConnectionCode, DeliveryEvent, DmMessage, MeshVisibility,
    MessageDelivery, NetworkInterface, NetworkInterfaceFamily, Room, RoomMember, RoomMessage,
    RoomType, StreamingBehavior, TransientSendFailure, Visibility,
};
pub use errors::{
    CODE_AGENT_NOT_FOUND, CODE_AMBIGUOUS_ROOM_NAME, CODE_INVALID_BUNDLE, CODE_INVALID_NAME,
    CODE_INVALID_POLICY, CODE_INVALID_TOKEN, CODE_INVITE_REFUSED, CODE_INVITE_TTL_TOO_LONG,
    CODE_MESSAGE_TOO_LARGE, CODE_MINT_FAILED, CODE_NOT_INVITED, CODE_NOT_MEMBER, CODE_NOT_OWNER,
    CODE_NOT_PENDING, CODE_NOT_SUPPORTED, CODE_ROOM_EXISTS, CODE_ROOM_NOT_FOUND,
    CODE_WEAK_PASSPHRASE, CODE_WRONG_PASSPHRASE, CommsError, InvalidToolParamsError,
    MAX_DISPLAY_NAME_LENGTH, SchemaIssue, parse_display_name, parse_display_name_utf16,
    require_agent_name, require_display_name,
};
pub use iso_timestamp::{format_iso_timestamp_ms, is_iso_timestamp, parse_iso_timestamp_ms};
pub use map::OrderedMap;
pub use schemas::{
    SCHEMAS, Schema, definitions_schema, enumerations, json_schema_of, parse_typed, read,
    typescript,
};
pub use tool_params::{ToolAction, ToolParams, ToolStatus};
pub use wire::{MeshMessage, MeshStatePatch, PeerInfo, SerialisedState};
