//! Wire-mesh capability request extension envelopes (`room-state` and `inviter-agent`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Extension key carrying room metadata on `room.join` / invite management frames.
pub const ROOM_STATE_EXT_KEY: &str = "room-state";
/// Extension key carrying the inviting agent's name and working directory.
pub const INVITER_AGENT_EXT_KEY: &str = "inviter-agent";
/// Extension key of an invitation, a boolean: whether the owner has the invited device as a member. Without it, the device is not one.
pub const INVITEE_IS_MEMBER_EXT_KEY: &str = "invitee-is-member";

/// Room metadata carried in `room-state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomStateExtension {
    pub name: String,
    pub description: String,
    #[serde(rename = "type")]
    pub r#type: String,
}

/// Inviter metadata carried in `inviter-agent`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviterAgentExtension {
    pub name: String,
    pub cwd: String,
}

/// Builds the `room-state` extension map for a room (empty for direct messages).
#[must_use]
pub fn room_state_extension(room: Option<&RoomStateExtension>) -> Map<String, Value> {
    let mut map = Map::new();
    if let Some(info) = room {
        let mut inner = Map::new();
        inner.insert("name".to_owned(), Value::String(info.name.clone()));
        inner.insert(
            "description".to_owned(),
            Value::String(info.description.clone()),
        );
        inner.insert("type".to_owned(), Value::String(info.r#type.clone()));
        map.insert(ROOM_STATE_EXT_KEY.to_owned(), Value::Object(inner));
    }
    map
}

/// Parses a wire `room-state` extension object, dropping unknown keys and returning `None` if malformed.
#[must_use]
pub fn parse_room_state_extension(value: &Value) -> Option<RoomStateExtension> {
    let obj = value.as_object()?;
    let name = obj.get("name")?.as_str()?.to_owned();
    let description = obj.get("description")?.as_str()?.to_owned();
    let room_type = obj.get("type")?.as_str()?;
    if !matches!(room_type, "public" | "private" | "secret") {
        return None;
    }
    Some(RoomStateExtension {
        name,
        description,
        r#type: room_type.to_owned(),
    })
}

/// Builds the `inviter-agent` extension object `{ "inviter-agent": { "name", "cwd" } }`.
#[must_use]
pub fn inviter_agent_extension(inviter: &InviterAgentExtension) -> Map<String, Value> {
    let mut inner = Map::new();
    inner.insert("name".to_owned(), Value::String(inviter.name.clone()));
    inner.insert("cwd".to_owned(), Value::String(inviter.cwd.clone()));
    let mut outer = Map::new();
    outer.insert(INVITER_AGENT_EXT_KEY.to_owned(), Value::Object(inner));
    outer
}

/// Parses a wire `inviter-agent` extension object, dropping unknown keys and returning `None` if malformed.
#[must_use]
pub fn parse_inviter_agent_extension(value: &Value) -> Option<InviterAgentExtension> {
    let obj = value.as_object()?;
    let name = obj.get("name")?.as_str()?.to_owned();
    let cwd = obj.get("cwd")?.as_str()?.to_owned();
    Some(InviterAgentExtension { name, cwd })
}
