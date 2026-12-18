//! Gossip extension keys, cadence constants, and advert summarisation helpers.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::room_discovery::{HostedRoomAdvert, HostedRoomType};

/// How often an agent re-advertises its presence state via wire-mesh gossip (20s).
pub const PRESENCE_READVERTISE_INTERVAL_MS: u64 = 20_000;
/// Age after which an unrefreshed presence advert is treated as stale (60s).
pub const DEFAULT_PRESENCE_STALE_AFTER_MS: u64 = 60_000;
/// Gossip extension key carrying agent presence status.
pub const PRESENCE_GOSSIP_KEY: &str = "presence/status";
/// Gossip extension key carrying hosted public and private rooms.
pub const HOSTED_ROOMS_GOSSIP_KEY: &str = "room/hosted";
/// Gossip extension key carrying agent self metadata (`name`, `harness`, proofs).
pub const AGENT_SELF_GOSSIP_KEY: &str = "agent/self";

/// Input room descriptor passed to [`hosted_room_adverts`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RoomForHostedAdvert {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub owner: String,
    pub description: String,
}

/// Stripped public room summary emitted by [`summarise_hosted_rooms`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SummarisedHostedRoom {
    pub path: String,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: HostedRoomType,
}

/// Builds the list of public and private rooms owned by `owner` for the `room/hosted` extension.
#[must_use]
pub fn hosted_room_adverts(rooms: &[RoomForHostedAdvert], owner: &str) -> Vec<HostedRoomAdvert> {
    rooms
        .iter()
        .filter(|room| room.owner == owner)
        .filter_map(|room| {
            let room_type = match room.r#type.as_str() {
                "public" => HostedRoomType::Public,
                "private" => HostedRoomType::Private,
                _ => return None,
            };
            Some(HostedRoomAdvert {
                path: room.id.clone(),
                name: room.name.clone(),
                r#type: room_type,
                description: Some(room.description.clone()),
            })
        })
        .collect()
}

/// Filters `room/hosted` adverts to public rooms only and strips their descriptions.
#[must_use]
pub fn summarise_hosted_rooms(adverts: &[HostedRoomAdvert]) -> Vec<SummarisedHostedRoom> {
    adverts
        .iter()
        .filter(|advert| advert.r#type == HostedRoomType::Public)
        .map(|advert| SummarisedHostedRoom {
            path: advert.path.clone(),
            name: advert.name.clone(),
            r#type: advert.r#type,
        })
        .collect()
}

/// Keeps only public-directory fields from an `agent/self` advert (`name`, `harness`, and optional proofs).
#[must_use]
pub fn summarise_agent_self_advert(advert: &Map<String, Value>) -> Option<Map<String, Value>> {
    let name = advert.get("name")?.as_str()?;
    let harness = advert.get("harness")?.as_str()?;
    let mut summary = Map::new();
    summary.insert("name".to_owned(), Value::String(name.to_owned()));
    summary.insert("harness".to_owned(), Value::String(harness.to_owned()));
    for key in ["machine", "machineName", "principalName", "membership"] {
        if let Some(val) = advert.get(key)
            && !val.is_null()
        {
            summary.insert(key.to_owned(), val.clone());
        }
    }
    Some(summary)
}
