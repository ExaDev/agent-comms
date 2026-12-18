//! Room ID resolution from full IDs or unambiguous human room names.

use serde::Deserialize;

use agent_comms_types::CommsError;
use agent_comms_types::errors::CODE_AMBIGUOUS_ROOM_NAME;

/// Minimal room descriptor used by [`resolve_room_id`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RoomLookupEntry {
    pub id: String,
    pub name: String,
}

/// Resolves `name_or_id` against known rooms: exact `id` wins, otherwise a unique `name` match resolves to its ID.
///
/// # Errors
///
/// Returns `CommsError` (`AMBIGUOUS_ROOM_NAME`) if multiple distinct rooms share the given `name`.
pub fn resolve_room_id(rooms: &[RoomLookupEntry], name_or_id: &str) -> Result<String, CommsError> {
    if let Some(exact) = rooms.iter().find(|room| room.id == name_or_id) {
        return Ok(exact.id.clone());
    }
    let mut matched_ids: Vec<String> = Vec::new();
    for room in rooms {
        if room.name == name_or_id && !matched_ids.iter().any(|existing| existing == &room.id) {
            matched_ids.push(room.id.clone());
        }
    }
    match matched_ids.len() {
        0 => Ok(name_or_id.to_owned()),
        1 => Ok(matched_ids[0].clone()),
        _ => Err(CommsError::new(
            format!(
                "Room name \"{name_or_id}\" matches more than one room ({}); specify the room ID instead",
                matched_ids.join(", ")
            ),
            CODE_AMBIGUOUS_ROOM_NAME,
        )),
    }
}
