//! Validation for gossipped hosted-room discovery advertisements.

use serde::Serialize;
use trilean_json_shape::{Shape, Value};

/// Public or private room advertised in a peer's `room/hosted` gossip extension.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Shape)]
pub struct HostedRoomAdvert {
    pub path: String,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: HostedRoomType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Allowed room visibility types in public/private discovery adverts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum HostedRoomType {
    Public,
    Private,
}

/// Validates whether a JSON value matches a [`HostedRoomAdvert`] (strict field types; `secret` excluded).
#[must_use]
pub fn is_hosted_room_advert(value: &Value) -> bool {
    if value.as_object().is_none() {
        return false;
    }
    let Some(path) = value.get("path").and_then(Value::as_str) else {
        return false;
    };
    let Some(name) = value.get("name").and_then(Value::as_str) else {
        return false;
    };
    let _ = (path, name);
    let Some(room_type) = value.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !matches!(room_type, "public" | "private") {
        return false;
    }
    if let Some(desc) = value.get("description")
        && desc.as_str().is_none()
    {
        return false;
    }
    true
}
