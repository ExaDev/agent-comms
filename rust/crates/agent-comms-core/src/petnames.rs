//! Viewer-local petname store (`petnames.json` or in-memory).

use std::fmt;

use agent_comms_types::{CommsError, parse_display_name, require_display_name};

use crate::atomic_file::write_file_atomic;
use crate::data_directory::resolve_data_dir;
use crate::host::{Host, HostError, HostErrorKind, dirname_path, join_path};
use crate::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, parse_json_ordered, to_pretty_json_line,
};
use crate::room_path::is_device_id;

const PETNAMES_FILE_MODE: u32 = 0o600;
const PETNAMES_DIR_MODE: u32 = 0o700;

/// Location selecting file-backed petnames (`petnames.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PetnamesLocation {
    pub dir: Option<String>,
    pub data_dir: Option<String>,
}

/// Failure loading, validating, or saving petname labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PetnamesError {
    Comms(CommsError),
    Host(HostError),
    Other(String),
}

impl fmt::Display for PetnamesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Comms(e) => fmt::Display::fmt(e, f),
            Self::Host(e) => fmt::Display::fmt(e, f),
            Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for PetnamesError {}

impl From<CommsError> for PetnamesError {
    fn from(err: CommsError) -> Self {
        Self::Comms(err)
    }
}

impl From<HostError> for PetnamesError {
    fn from(err: HostError) -> Self {
        Self::Host(err)
    }
}

/// Resolves the `petnames.json` file path for `location`.
///
/// # Errors
///
/// Returns an error if the configured data directory is not absolute.
pub fn petnames_file_path(host: &dyn Host, location: &PetnamesLocation) -> Result<String, String> {
    let dir = resolve_data_dir(
        host,
        location.data_dir.as_deref().or(location.dir.as_deref()),
        None,
    )?;
    Ok(join_path(host.path_style(), &dir, "petnames.json"))
}

fn labels_in(
    file: &str,
    parsed: &OrderedJsonValue,
) -> Result<Vec<(String, String)>, PetnamesError> {
    let Some(obj) = parsed.as_object() else {
        return Err(PetnamesError::Other(format!(
            "{file} does not hold a JSON object of petnames"
        )));
    };
    let mut labels = Vec::new();
    for (device, raw) in obj.entries() {
        let Some(raw_str) = raw.as_str() else {
            continue;
        };
        if !is_device_id(device) {
            continue;
        }
        if let Some(label) = parse_display_name(raw_str) {
            labels.push((device.clone(), label));
        }
    }
    Ok(labels)
}

/// Validates `(device_hex, name)` for `Petnames::set`, returning `(lowercase_device, normalized_label)`.
///
/// # Errors
///
/// Returns `INVALID_DEVICE` or `INVALID_NAME` [`CommsError`] wrapped in [`PetnamesError`].
pub fn validate_petname_set(
    device_hex: &str,
    name: &str,
) -> Result<(String, String), PetnamesError> {
    let device = device_hex.to_ascii_lowercase();
    if !is_device_id(&device) {
        let quoted =
            serde_json::to_string(device_hex).unwrap_or_else(|_| format!("{device_hex:?}"));
        return Err(PetnamesError::Comms(CommsError::new(
            format!("{quoted} is not a device-id: pass the full 64-character hex id."),
            "INVALID_DEVICE",
        )));
    }
    let label = require_display_name(name, "A petname")?;
    Ok((device, label))
}

/// Lists valid `(lowercase_device_hex, label)` entries from a persisted `petnames.json` file.
///
/// # Errors
///
/// Propagates non-`NotFound` read errors and rejects invalid JSON or non-object top-level values.
pub fn petnames_list_file(
    host: &dyn Host,
    file: &str,
) -> Result<Vec<(String, String)>, PetnamesError> {
    let raw = match host.read_text(file) {
        Ok(content) => content,
        Err(err) if err.kind == HostErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(PetnamesError::Host(err)),
    };
    let parsed = parse_json_ordered(&raw)
        .map_err(|_| PetnamesError::Other(format!("{file} is not valid JSON")))?;
    labels_in(file, &parsed)
}

fn petnames_save_file(
    host: &dyn Host,
    file: &str,
    map: &OrderedJsonObject,
) -> Result<(), PetnamesError> {
    let parent = dirname_path(host.path_style(), file);
    host.mkdir_p(&parent, Some(PETNAMES_DIR_MODE))?;
    write_file_atomic(host, file, &to_pretty_json_line(map), PETNAMES_FILE_MODE)?;
    Ok(())
}

/// Labels `device_hex` in a persisted `petnames.json` file, returning the normalized label.
///
/// # Errors
///
/// Throws `INVALID_DEVICE`, `INVALID_NAME`, or propagates read/write errors on damaged files.
pub fn petnames_set_file(
    host: &dyn Host,
    file: &str,
    device_hex: &str,
    name: &str,
) -> Result<String, PetnamesError> {
    let (device, label) = validate_petname_set(device_hex, name)?;
    let current = petnames_list_file(host, file)?;
    let mut map = OrderedJsonObject::new();
    for (k, v) in current {
        map.set(k, OrderedJsonValue::String(v));
    }
    map.set(device, OrderedJsonValue::String(label.clone()));
    petnames_save_file(host, file, &map)?;
    Ok(label)
}

/// Removes `device_hex` from a persisted `petnames.json` file, returning whether one existed.
///
/// # Errors
///
/// Refuses damaged existing files and propagates host write failures.
pub fn petnames_clear_file(
    host: &dyn Host,
    file: &str,
    device_hex: &str,
) -> Result<bool, PetnamesError> {
    let current = petnames_list_file(host, file)?;
    let mut map = OrderedJsonObject::new();
    for (k, v) in current {
        map.set(k, OrderedJsonValue::String(v));
    }
    let removed = map.remove(&device_hex.to_ascii_lowercase()).is_some();
    if removed {
        petnames_save_file(host, file, &map)?;
    }
    Ok(removed)
}

/// Sans-IO petnames store backed by either an atomic JSON file or process-local memory.
#[derive(Clone, Debug, Default)]
pub struct PetnamesStore {
    file: Option<String>,
    memory: OrderedJsonObject,
}

impl PetnamesStore {
    /// Creates either an in-memory store (`location = None`) or a file-backed store (`petnames.json`).
    ///
    /// # Errors
    ///
    /// Returns an error if the configured data directory is not absolute.
    pub fn new(host: &dyn Host, location: Option<&PetnamesLocation>) -> Result<Self, String> {
        let file = match location {
            Some(loc) => Some(petnames_file_path(host, loc)?),
            None => None,
        };
        Ok(Self {
            file,
            memory: OrderedJsonObject::new(),
        })
    }

    /// Lists all valid `(lowercase_device_hex, label)` pairs in file/memory insertion order.
    ///
    /// # Errors
    ///
    /// Propagates non-`NotFound` read errors and rejects invalid JSON or non-object top-level values.
    pub fn list(&self, host: &dyn Host) -> Result<Vec<(String, String)>, PetnamesError> {
        let Some(ref file) = self.file else {
            return Ok(self
                .memory
                .entries()
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect());
        };
        petnames_list_file(host, file)
    }

    /// Labels `device_hex` (case-insensitive 64-char hex device-id) as normalized `name`.
    ///
    /// # Errors
    ///
    /// Throws `INVALID_DEVICE` for non-device-ids, `INVALID_NAME` for disallowed names,
    /// or propagates read/write errors on damaged files without overwriting them.
    pub fn set(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
        name: &str,
    ) -> Result<String, PetnamesError> {
        let (device, label) = validate_petname_set(device_hex, name)?;
        let current = self.list(host)?;
        let mut map = OrderedJsonObject::new();
        for (k, v) in current {
            map.set(k, OrderedJsonValue::String(v));
        }
        map.set(device, OrderedJsonValue::String(label.clone()));
        self.save(host, &map)?;
        Ok(label)
    }

    /// Removes the label for `device_hex` (case-insensitive), returning whether one existed.
    ///
    /// # Errors
    ///
    /// Refuses damaged existing files and propagates host write failures.
    pub fn clear(&mut self, host: &dyn Host, device_hex: &str) -> Result<bool, PetnamesError> {
        let current = self.list(host)?;
        let mut map = OrderedJsonObject::new();
        for (k, v) in current {
            map.set(k, OrderedJsonValue::String(v));
        }
        let removed = map.remove(&device_hex.to_ascii_lowercase()).is_some();
        if removed {
            self.save(host, &map)?;
        }
        Ok(removed)
    }

    fn save(&mut self, host: &dyn Host, map: &OrderedJsonObject) -> Result<(), PetnamesError> {
        let Some(ref file) = self.file else {
            self.memory = map.clone();
            return Ok(());
        };
        let parent = dirname_path(host.path_style(), file);
        host.mkdir_p(&parent, Some(PETNAMES_DIR_MODE))?;
        write_file_atomic(host, file, &to_pretty_json_line(map), PETNAMES_FILE_MODE)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn petnames_validates_devices_filters_corrupt_entries_and_refuses_non_object() {
        let host = MemoryHost::default();
        let loc = PetnamesLocation {
            dir: Some("/pets".to_owned()),
            data_dir: None,
        };
        let mut pets = PetnamesStore::new(&host, Some(&loc)).unwrap();
        let dev_a = "a".repeat(64);
        let dev_d = "d".repeat(64);
        let dev_e = "e".repeat(64);

        let stored = pets
            .set(&host, &dev_a.to_ascii_uppercase(), "  work laptop ")
            .unwrap();
        assert_eq!(stored, "work laptop");
        assert_eq!(
            host.file_snapshot("/pets/petnames.json").unwrap().mode,
            0o600
        );
        assert_eq!(
            pets.list(&host).unwrap(),
            vec![(dev_a.clone(), "work laptop".to_owned())]
        );

        // Damaged individual entries are skipped, valid ones preserved.
        host.write_text(
            "/pets/petnames.json",
            &format!(
                "{{\"{dev_a}\":\"Alice\",\"{dev_d}\":7,\"{dev_e}\":\"evil\\u001b[2J\",\"short\":\"x\"}}"
            ),
            Some(0o600),
        )
        .unwrap();
        assert_eq!(
            pets.list(&host).unwrap(),
            vec![(dev_a.clone(), "Alice".to_owned())]
        );

        let err = pets.set(&host, "short", "typo").unwrap_err();
        assert!(matches!(err, PetnamesError::Comms(ref ce) if ce.code == "INVALID_DEVICE"));

        host.write_text("/pets/petnames.json", "[]", Some(0o600))
            .unwrap();
        assert!(
            pets.clear(&host, &dev_a)
                .unwrap_err()
                .to_string()
                .contains("JSON object")
        );
        assert_eq!(host.read_text("/pets/petnames.json").unwrap(), "[]");
    }
}
