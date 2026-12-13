//! `.claude/sessions/<pid>.json` registry entry schema, builder, and heartbeat helper.

use serde::{Deserialize, Serialize};

use crate::error::{
    CC_PEER_VERSION, CcPeerError, PEER_PROTOCOL_VERSION, is_valid_safe_int, is_valid_safe_u64,
};

/// Peer role declared inside `<pid>.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionKind {
    #[serde(rename = "interactive")]
    Interactive,
    #[serde(rename = "bg")]
    Bg,
    #[serde(rename = "daemon")]
    Daemon,
    #[serde(rename = "daemon-worker")]
    DaemonWorker,
}

/// Optional capability flags advertised by a Claude Code or `cc-peer` instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerFeature {
    NotifyIdle,
    ReplyAcrossDefaultDirs,
    ArtifactYield,
}

/// Source that assigned the session's `name` field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NameSource {
    User,
    Peer,
    Derived,
    Collision,
    Auto,
    Hook,
}

/// Live turn activity status published in `.claude/sessions/<pid>.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerStatus {
    Busy,
    Shell,
    Idle,
    Waiting,
}

/// Validated session entry stored at `~/.claude/sessions/<pid>.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryEntry {
    pub pid: u32,
    pub session_id: String,
    pub cwd: String,
    pub started_at: u64,
    pub proc_start: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cc_peer_version: Option<String>,
    pub peer_protocol: i64,
    pub peer_features: Vec<PeerFeature>,
    pub kind: SessionKind,
    pub entrypoint: String,
    pub pid_domain: String,
    pub messaging_socket_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_source: Option<NameSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_since: Option<u64>,
    pub updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<PeerStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_updated_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bridge_session_id: Option<String>,
}

/// Inputs supplied by a runtime host to construct its own [`RegistryEntry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRegistryEntryInput {
    pub pid: u32,
    pub session_id: String,
    pub cwd: String,
    pub proc_start: String,
    pub pid_domain: String,
    pub messaging_socket_path: String,
    pub kind: SessionKind,
    pub name: Option<String>,
    pub now_ms: u64,
}

/// Builds a [`RegistryEntry`] matching `CcPeer::buildRegistryEntry()`.
#[must_use]
pub fn build_registry_entry(input: NewRegistryEntryInput) -> RegistryEntry {
    let has_name = input.name.is_some();
    RegistryEntry {
        pid: input.pid,
        session_id: input.session_id,
        cwd: input.cwd,
        started_at: input.now_ms,
        proc_start: input.proc_start,
        version: "cc-peer".to_owned(),
        cc_peer_version: Some(CC_PEER_VERSION.to_owned()),
        peer_protocol: PEER_PROTOCOL_VERSION,
        peer_features: vec![PeerFeature::NotifyIdle, PeerFeature::ReplyAcrossDefaultDirs],
        kind: input.kind,
        entrypoint: "cli".to_owned(),
        pid_domain: input.pid_domain,
        messaging_socket_path: input.messaging_socket_path,
        name: input.name,
        name_source: has_name.then_some(NameSource::User),
        name_since: has_name.then_some(input.now_ms),
        updated_at: input.now_ms,
        status: Some(PeerStatus::Idle),
        status_updated_at: Some(input.now_ms),
        bridge_session_id: None,
    }
}

/// Heartbeat update mirroring `FsRegistryStore::touch()`: updates `updatedAt`, and updates
/// `statusUpdatedAt` only when `status` is present.
#[must_use]
pub fn touch_registry_entry(entry: &RegistryEntry, now_ms: u64) -> RegistryEntry {
    let mut updated = entry.clone();
    updated.updated_at = now_ms;
    if updated.status.is_some() {
        updated.status_updated_at = Some(now_ms);
    }
    updated
}

/// Validates schema invariants on a [`RegistryEntry`].
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidRegistryEntry`] on any invariant failure.
pub fn validate_registry_entry(entry: &RegistryEntry) -> Result<(), CcPeerError> {
    if entry.pid == 0 {
        return Err(CcPeerError::InvalidRegistryEntry(
            "pid must be positive".to_owned(),
        ));
    }
    for (field, val) in [
        ("sessionId", entry.session_id.as_str()),
        ("procStart", entry.proc_start.as_str()),
        ("version", entry.version.as_str()),
        ("pidDomain", entry.pid_domain.as_str()),
        ("messagingSocketPath", entry.messaging_socket_path.as_str()),
    ] {
        if val.is_empty() {
            return Err(CcPeerError::InvalidRegistryEntry(format!(
                "{field} must not be empty"
            )));
        }
    }
    if let Some(ref cc_ver) = entry.cc_peer_version
        && cc_ver.is_empty()
    {
        return Err(CcPeerError::InvalidRegistryEntry(
            "ccPeerVersion must not be empty when present".to_owned(),
        ));
    }
    if !is_valid_safe_int(entry.peer_protocol) {
        return Err(CcPeerError::InvalidRegistryEntry(
            "peerProtocol out of safe integer range".to_owned(),
        ));
    }
    for (field, val) in [
        ("startedAt", Some(entry.started_at)),
        ("updatedAt", Some(entry.updated_at)),
        ("nameSince", entry.name_since),
        ("statusUpdatedAt", entry.status_updated_at),
    ] {
        if let Some(ts) = val
            && !is_valid_safe_u64(ts)
        {
            return Err(CcPeerError::InvalidRegistryEntry(format!(
                "{field} exceeds MAX_SAFE_INTEGER"
            )));
        }
    }
    Ok(())
}

/// Parses and validates a `.claude/sessions/<pid>.json` entry. Unknown properties are ignored on
/// read (matching `z.object(...)` strip semantics).
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidRegistryEntry`] on invalid JSON or validation failures.
pub fn parse_registry_entry(raw: &str) -> Result<RegistryEntry, CcPeerError> {
    let parsed: RegistryEntry = serde_json::from_str(raw)
        .map_err(|e| CcPeerError::InvalidRegistryEntry(format!("invalid registry JSON: {e}")))?;
    validate_registry_entry(&parsed)?;
    Ok(parsed)
}

/// Validates and serializes a [`RegistryEntry`] as newline-terminated JSON matching `FsRegistryStore`.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidRegistryEntry`] on validation or serialization failures.
pub fn serialize_registry_entry(entry: &RegistryEntry) -> Result<String, CcPeerError> {
    validate_registry_entry(entry)?;
    let mut json = serde_json::to_string(entry)
        .map_err(|e| CcPeerError::InvalidRegistryEntry(format!("serialize registry entry: {e}")))?;
    json.push('\n');
    Ok(json)
}
