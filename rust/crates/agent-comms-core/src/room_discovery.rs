//! Validation and gossip extraction for hosted-room discovery advertisements.

use agent_comms_types::{OrderedMap, Room, RoomType};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use trilean_json_shape::{Shape, Value};

use crate::gossip_extensions::HOSTED_ROOMS_GOSSIP_KEY;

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

impl From<HostedRoomType> for RoomType {
    fn from(value: HostedRoomType) -> Self {
        match value {
            HostedRoomType::Public => Self::Public,
            HostedRoomType::Private => Self::Private,
        }
    }
}

/// Hosted room advert paired with the advertising peer's device ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredRoom {
    pub path: String,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: HostedRoomType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub owner_device_id: String,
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

/// Parses a `serde_json::Value` as a validated [`HostedRoomAdvert`].
#[must_use]
pub fn parse_hosted_room_advert(value: &JsonValue) -> Option<HostedRoomAdvert> {
    let obj = value.as_object()?;
    let path = obj.get("path")?.as_str()?.to_owned();
    let name = obj.get("name")?.as_str()?.to_owned();
    let room_type = match obj.get("type")?.as_str()? {
        "public" => HostedRoomType::Public,
        "private" => HostedRoomType::Private,
        _ => return None,
    };
    let description = match obj.get("description") {
        None => None,
        Some(raw) => Some(raw.as_str()?.to_owned()),
    };
    Some(HostedRoomAdvert {
        path,
        name,
        r#type: room_type,
        description,
    })
}

/// Extracts every valid [`DiscoveredRoom`] advertised in `(device_id, advert)` pairs.
#[must_use]
pub fn extract_discovered_rooms(known_devices: &[(&str, &JsonValue)]) -> Vec<DiscoveredRoom> {
    let mut result = Vec::new();
    for (device_id, advert) in known_devices {
        let Some(hosted) = advert
            .as_object()
            .and_then(|obj| obj.get(HOSTED_ROOMS_GOSSIP_KEY))
            .and_then(JsonValue::as_array)
        else {
            continue;
        };
        for candidate in hosted {
            let Some(parsed) = parse_hosted_room_advert(candidate) else {
                continue;
            };
            result.push(DiscoveredRoom {
                path: parsed.path,
                name: parsed.name,
                r#type: parsed.r#type,
                description: parsed.description,
                owner_device_id: (*device_id).to_owned(),
            });
        }
    }
    result
}

/// Builds a placeholder [`Room`] representation for a gossip-discovered room (`version: 0`).
#[must_use]
pub fn discovered_room_placeholder(discovered: &DiscoveredRoom) -> Room {
    Room {
        id: discovered.path.clone(),
        version: 0.0,
        name: discovered.name.clone(),
        r#type: discovered.r#type.into(),
        owner: discovered.owner_device_id.clone(),
        created_at: String::new(),
        description: discovered.description.clone().unwrap_or_default(),
        members: Vec::new(),
        invited: Vec::new(),
        member_joins: OrderedMap::default(),
        member_leaves: OrderedMap::default(),
        invited_joins: OrderedMap::default(),
        invited_leaves: OrderedMap::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_valid_public_and_private_rooms_and_skips_invalid_entries() {
        let dev_a = json!({
            "room/hosted": [
                { "path": "aaa/general", "name": "general", "type": "public", "description": "main" },
                { "path": "aaa/team", "name": "team", "type": "private" },
                { "path": "aaa/sec", "name": "sec", "type": "secret" },
                { "path": "aaa/bad", "name": "bad", "type": "public", "description": 42 },
            ]
        });
        let dev_b = json!({ "room/hosted": "not-an-array" });

        let found = extract_discovered_rooms(&[("dev-a", &dev_a), ("dev-b", &dev_b)]);
        assert_eq!(
            found,
            vec![
                DiscoveredRoom {
                    path: "aaa/general".to_owned(),
                    name: "general".to_owned(),
                    r#type: HostedRoomType::Public,
                    description: Some("main".to_owned()),
                    owner_device_id: "dev-a".to_owned(),
                },
                DiscoveredRoom {
                    path: "aaa/team".to_owned(),
                    name: "team".to_owned(),
                    r#type: HostedRoomType::Private,
                    description: None,
                    owner_device_id: "dev-a".to_owned(),
                },
            ]
        );

        let placeholder = discovered_room_placeholder(&found[1]);
        assert_eq!(placeholder.version, 0.0);
        assert_eq!(placeholder.r#type, RoomType::Private);
        assert_eq!(placeholder.owner, "dev-a");
        assert!(placeholder.description.is_empty());
    }
}
