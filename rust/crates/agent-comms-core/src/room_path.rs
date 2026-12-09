//! Room path parsing, construction, validation, and human-name slugging.

use serde::Serialize;

use agent_comms_types::CommsError;
use agent_comms_types::errors::CODE_INVALID_NAME;

/// Length of a lower-hex SHA-256 device identifier.
pub const DEVICE_ID_HEX_LENGTH: usize = 64;

/// Parsed wire representation of a room path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind")]
pub enum ParsedRoomPath {
    #[serde(rename = "owner-named", rename_all = "camelCase")]
    OwnerNamed { owner: String, local_name: String },
    #[serde(rename = "dm")]
    Dm { participants: [String; 2] },
}

/// Returns whether `text` is a valid 64-character lowercase hexadecimal device ID.
#[must_use]
pub fn is_device_id(text: &str) -> bool {
    text.len() == DEVICE_ID_HEX_LENGTH
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns whether `name` is non-empty and matches `^[A-Za-z0-9_-]+$`.
#[must_use]
pub fn is_local_room_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Builds an `<owner>/<local_name>` room path after checking both parts.
///
/// # Errors
///
/// Returns `CommsError` (`INVALID_NAME`) if `owner` is not a 64-char lower-hex device ID or `local_name` has disallowed characters.
pub fn owner_named_room_path(owner: &str, local_name: &str) -> Result<String, CommsError> {
    if !is_device_id(owner) {
        return Err(CommsError::new(
            format!("Invalid room owner device ID: {owner:?}"),
            CODE_INVALID_NAME,
        ));
    }
    if !is_local_room_name(local_name) {
        return Err(CommsError::new(
            format!("Invalid local room name: {local_name:?}"),
            CODE_INVALID_NAME,
        ));
    }
    Ok(format!("{owner}/{local_name}"))
}

/// Builds a canonical `<low>+<high>` DM room path from two distinct device IDs.
///
/// # Errors
///
/// Returns `CommsError` (`INVALID_NAME`) if either ID is invalid or both are identical.
pub fn dm_room_path(a: &str, b: &str) -> Result<String, CommsError> {
    if !is_device_id(a) || !is_device_id(b) {
        return Err(CommsError::new(
            "DM participants must both be valid 64-character hex device IDs",
            CODE_INVALID_NAME,
        ));
    }
    if a == b {
        return Err(CommsError::new(
            "DM participants must be distinct devices",
            CODE_INVALID_NAME,
        ));
    }
    if a < b {
        Ok(format!("{a}+{b}"))
    } else {
        Ok(format!("{b}+{a}"))
    }
}

/// Parses either an owner-named room path (`owner/local`) or a DM path (`a+b`).
///
/// # Errors
///
/// Returns `CommsError` (`INVALID_NAME`) if `path` does not match either shape.
pub fn parse_room_path(path: &str) -> Result<ParsedRoomPath, CommsError> {
    if let Some((owner, local_name)) = path.split_once('/') {
        if is_device_id(owner) && is_local_room_name(local_name) {
            return Ok(ParsedRoomPath::OwnerNamed {
                owner: owner.to_owned(),
                local_name: local_name.to_owned(),
            });
        }
        return Err(CommsError::new(
            format!("Invalid owner-named room path: {path:?}"),
            CODE_INVALID_NAME,
        ));
    }
    if let Some((first, second)) = path.split_once('+') {
        if is_device_id(first) && is_device_id(second) && first != second {
            return Ok(ParsedRoomPath::Dm {
                participants: [first.to_owned(), second.to_owned()],
            });
        }
        return Err(CommsError::new(
            format!("Invalid DM room path: {path:?}"),
            CODE_INVALID_NAME,
        ));
    }
    Err(CommsError::new(
        format!("Invalid room path: {path:?}"),
        CODE_INVALID_NAME,
    ))
}

/// Converts a human-readable room title into a safe local room name slug (`[A-Za-z0-9_-]+`).
///
/// # Errors
///
/// Returns `CommsError` (`INVALID_NAME`) if no allowed characters remain after slugging.
pub fn slug_room_name(name: &str) -> Result<String, CommsError> {
    let mut slug = String::new();
    let mut in_gap = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            if in_gap && !slug.is_empty() {
                slug.push('-');
            }
            in_gap = false;
            slug.push(ch);
        } else {
            in_gap = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        return Err(CommsError::new(
            format!("Room name {name:?} has no valid room-name characters"),
            CODE_INVALID_NAME,
        ));
    }
    Ok(trimmed)
}
