//! Per-slot bridge identity, ephemeral slot fallback, capability token persistence,
//! gateway trust allowlist, and connection-code ledger persistence.

use std::collections::HashMap;
use std::fmt;

use agent_comms_types::is_iso_timestamp;

use crate::atomic_file::write_file_atomic;
use crate::data_directory::resolve_data_dir;
use crate::host::{Host, HostError, join_path};
use crate::identity::{PeerIdentity, generate_identity};
use crate::issuer_identity_file::{
    IDENTITY_DIR_MODE, IssuerIdentityError, UnusableIdentityRecordError, is_stored_issuer_key,
    load_or_create_issuer_identity, read_issuer_record, write_issuer_record,
};
use crate::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, base64_decode_lenient, base64_encode, parse_json_ordered,
    to_pretty_json_line,
};
use crate::pid_lock_file::{
    AcquireLockResult, WithWriteLockError, live_lock_holder, release_lock_file, try_acquire_lock,
    with_write_lock,
};

const OWNER_ONLY_RW_PERMISSIONS: u32 = 0o600;
const GATEWAY_TRUST_ABSENT_STAMP: &str = "absent";

/// Wait budget for a concurrent slot creator to finish writing the identity file (2000 ms).
pub const CONCURRENT_CREATE_WAIT_MS: u64 = 2000;
/// Poll interval while waiting for a concurrent slot creator (10 ms).
pub const CONCURRENT_CREATE_POLL_MS: u64 = 10;

/// One persisted identity slot scoped to `(harness, cwd)` inside the resolved data directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentitySlot {
    pub harness: String,
    pub cwd: String,
    pub dir: Option<String>,
    pub data_dir: Option<String>,
    pub agent_session_id: Option<String>,
    pub stream_id: Option<String>,
}

impl IdentitySlot {
    /// Creates an [`IdentitySlot`] scoped to `(harness, cwd)` with optional fields unset.
    #[must_use]
    pub fn new(harness: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self {
            harness: harness.into(),
            cwd: cwd.into(),
            dir: None,
            data_dir: None,
            agent_session_id: None,
            stream_id: None,
        }
    }

    /// Creates an [`IdentitySlot`] populated with optional `AGENT_SESSION_ID` and
    /// `AGENT_SESSION_STREAM_ID` environment correlation values from `host`.
    #[must_use]
    pub fn from_env(host: &dyn Host, harness: impl Into<String>, cwd: impl Into<String>) -> Self {
        let read_opt = |name: &str| {
            host.env_var(name)
                .map(|val| val.trim().to_owned())
                .filter(|val| !val.is_empty())
        };
        Self {
            agent_session_id: read_opt("AGENT_SESSION_ID"),
            stream_id: read_opt("AGENT_SESSION_STREAM_ID"),
            ..Self::new(harness, cwd)
        }
    }

    /// Projects this slot onto the protocol-level [`agent_comms_protocol::IdentitySlotRef`].
    #[must_use]
    pub fn to_protocol_ref(&self) -> agent_comms_protocol::IdentitySlotRef {
        agent_comms_protocol::IdentitySlotRef {
            harness: self.harness.clone(),
            cwd: self.cwd.clone(),
            agent_session_id: self.agent_session_id.clone(),
            stream_id: self.stream_id.clone(),
        }
    }
}

/// Binary-byte-preserving representation of a `wire-mesh` `CapabilityToken` (COSE_Sign1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityTokenData {
    pub protected_header: Vec<u8>,
    pub alg: Option<i64>,
    pub kid: Option<Vec<u8>>,
    pub payload: Option<Vec<u8>>,
    pub signature: Vec<u8>,
}

/// JSON-serialized `CapabilityToken` (`[protectedB64, { "1"?: alg, "4"?: kidB64 }, payloadB64 | null, sigB64]`).
#[derive(Clone, Debug, PartialEq)]
pub struct SerializedCapabilityToken {
    pub protected_header: String,
    pub unprotected_header: OrderedJsonObject,
    pub payload: Option<String>,
    pub signature: String,
}

impl SerializedCapabilityToken {
    #[must_use]
    pub fn to_json_value(&self) -> OrderedJsonValue {
        OrderedJsonValue::Array(vec![
            OrderedJsonValue::String(self.protected_header.clone()),
            OrderedJsonValue::Object(self.unprotected_header.clone()),
            match &self.payload {
                Some(p) => OrderedJsonValue::String(p.clone()),
                None => OrderedJsonValue::Null,
            },
            OrderedJsonValue::String(self.signature.clone()),
        ])
    }

    #[must_use]
    pub fn from_json_value(value: &OrderedJsonValue) -> Option<Self> {
        let items = value.as_array()?;
        if items.len() != 4 {
            return None;
        }
        let protected_header = items[0].as_str()?.to_owned();
        let unprotected_header = items[1].as_object()?.clone();
        let payload = match &items[2] {
            OrderedJsonValue::Null => None,
            OrderedJsonValue::String(s) => Some(s.clone()),
            _ => return None,
        };
        let signature = items[3].as_str()?.to_owned();
        Some(Self {
            protected_header,
            unprotected_header,
            payload,
            signature,
        })
    }
}

/// Structural check matching TS `isSerializedCapabilityToken`.
#[must_use]
pub fn is_serialized_capability_token(value: &OrderedJsonValue) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    if items.len() != 4 {
        return false;
    }
    items[0].as_str().is_some()
        && items[1].as_object().is_some()
        && (matches!(items[2], OrderedJsonValue::Null) || items[2].as_str().is_some())
        && items[3].as_str().is_some()
}

/// Converts a binary [`CapabilityTokenData`] into a JSON-ready [`SerializedCapabilityToken`].
#[must_use]
pub fn serialize_token(token: &CapabilityTokenData) -> SerializedCapabilityToken {
    let mut hdr = OrderedJsonObject::new();
    if let Some(alg) = token.alg {
        hdr.set("1", OrderedJsonValue::Number(serde_json::Number::from(alg)));
    }
    if let Some(ref kid) = token.kid {
        hdr.set("4", OrderedJsonValue::String(base64_encode(kid)));
    }
    SerializedCapabilityToken {
        protected_header: base64_encode(&token.protected_header),
        unprotected_header: hdr,
        payload: token.payload.as_deref().map(base64_encode),
        signature: base64_encode(&token.signature),
    }
}

/// Converts a JSON [`SerializedCapabilityToken`] back into raw byte vectors.
#[must_use]
pub fn deserialize_token(serialized: &SerializedCapabilityToken) -> CapabilityTokenData {
    let alg = serialized
        .unprotected_header
        .get("1")
        .and_then(OrderedJsonValue::as_i64);
    let kid = serialized
        .unprotected_header
        .get_str("4")
        .map(base64_decode_lenient);
    CapabilityTokenData {
        protected_header: base64_decode_lenient(&serialized.protected_header),
        alg,
        kid,
        payload: serialized.payload.as_deref().map(base64_decode_lenient),
        signature: base64_decode_lenient(&serialized.signature),
    }
}

fn is_token_map(value: &OrderedJsonValue) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.entries()
        .iter()
        .all(|(_, v)| is_serialized_capability_token(v))
}

fn is_string_map(value: &OrderedJsonValue) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.entries().iter().all(|(_, v)| v.as_str().is_some())
}

/// Checks whether a parsed JSON value conforms to `StoredIdentity`.
#[must_use]
pub fn is_stored_identity(value: &OrderedJsonValue) -> bool {
    if !is_stored_issuer_key(value) {
        return false;
    }
    let Some(obj) = value.as_object() else {
        return false;
    };
    if let Some(room_tokens) = obj.get("roomTokens")
        && !is_token_map(room_tokens)
    {
        return false;
    }
    if let Some(issued_grants) = obj.get("issuedGrants")
        && !is_string_map(issued_grants)
    {
        return false;
    }
    if let Some(group_tokens) = obj.get("groupTokens")
        && !is_token_map(group_tokens)
    {
        return false;
    }
    if let Some(unanswered) = obj.get(UNANSWERED_INVITES)
        && !is_string_map(unanswered)
    {
        return false;
    }
    true
}

fn slugify_cwd(cwd: &str) -> String {
    cwd.chars()
        .map(|ch| match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            other => other,
        })
        .collect()
}

fn resolve_slot_dir(
    host: &dyn Host,
    dir: Option<&str>,
    data_dir: Option<&str>,
) -> Result<String, String> {
    resolve_data_dir(host, data_dir.or(dir), None)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlotPaths {
    dir: String,
    identity_file: String,
    lock_file: String,
}

fn slot_paths(host: &dyn Host, slot: &IdentitySlot) -> Result<SlotPaths, String> {
    let style = host.path_style();
    let dir = resolve_slot_dir(host, slot.dir.as_deref(), slot.data_dir.as_deref())?;
    let base = format!("identity-{}--{}", slot.harness, slugify_cwd(&slot.cwd));
    Ok(SlotPaths {
        identity_file: join_path(style, &dir, &format!("{base}.json")),
        lock_file: join_path(style, &dir, &format!("{base}.lock")),
        dir,
    })
}

/// Directory holding this slot's own room-notice oplog.
///
/// # Errors
///
/// Returns an error if the slot's data directory is not absolute.
pub fn oplog_dir_for(host: &dyn Host, slot: &IdentitySlot) -> Result<String, String> {
    let paths = slot_paths(host, slot)?;
    let base = format!("oplog-{}--{}", slot.harness, slugify_cwd(&slot.cwd));
    Ok(join_path(host.path_style(), &paths.dir, &base))
}

/// The field of a slot file that names the rooms whose token came with an invitation nobody has answered, each with the signature of that token.
const UNANSWERED_INVITES: &str = "unansweredInvites";

#[derive(Clone, Debug, Default)]
struct SlotTokenRecords {
    room_tokens: Option<OrderedJsonObject>,
    /// The rooms this slot was invited to and has not joined, each with the signature of the token the invitation brought. Any other token of the room is a member's. A version without this field leaves it as it is and stores a new token when the owner lets it in, which the signature tells apart.
    unanswered_invites: OrderedJsonObject,
    issued_grants: Option<OrderedJsonObject>,
    group_tokens: Option<OrderedJsonObject>,
}

impl SlotTokenRecords {
    fn set_room_token(
        &mut self,
        room_path: &str,
        token: &SerializedCapabilityToken,
        holder: TokenHolder,
    ) {
        self.room_tokens
            .get_or_insert_with(OrderedJsonObject::new)
            .set(room_path.to_owned(), token.to_json_value());
        match holder {
            TokenHolder::Member => {
                let _ = self.unanswered_invites.remove(room_path);
            }
            TokenHolder::Invited => {
                let signature = OrderedJsonValue::String(token.signature.clone());
                self.unanswered_invites.set(room_path.to_owned(), signature);
            }
        }
    }

    fn room_token_holder(&self, room_path: &str) -> Option<TokenHolder> {
        let token = self
            .room_tokens
            .as_ref()
            .and_then(|tokens| tokens.get(room_path))
            .and_then(SerializedCapabilityToken::from_json_value)?;
        let of_invitation = self.unanswered_invites.get_str(room_path);
        Some(if of_invitation == Some(token.signature.as_str()) {
            TokenHolder::Invited
        } else {
            TokenHolder::Member
        })
    }

    /// Returns whether there was anything to remove.
    fn remove_room_token(&mut self, room_path: &str) -> bool {
        let _ = self.unanswered_invites.remove(room_path);
        self.room_tokens
            .as_mut()
            .is_some_and(|tokens| tokens.remove(room_path).is_some())
    }

    fn from_stored_object(obj: &OrderedJsonObject) -> Self {
        Self {
            unanswered_invites: obj
                .get(UNANSWERED_INVITES)
                .and_then(OrderedJsonValue::as_object)
                .cloned()
                .unwrap_or_default(),
            room_tokens: obj
                .get("roomTokens")
                .and_then(OrderedJsonValue::as_object)
                .cloned(),
            issued_grants: obj
                .get("issuedGrants")
                .and_then(OrderedJsonValue::as_object)
                .cloned(),
            group_tokens: obj
                .get("groupTokens")
                .and_then(OrderedJsonValue::as_object)
                .cloned(),
        }
    }

    fn apply_to_stored_object(&self, obj: &mut OrderedJsonObject) {
        if let Some(ref rt) = self.room_tokens {
            obj.set("roomTokens", OrderedJsonValue::Object(rt.clone()));
        }
        if let Some(ref ig) = self.issued_grants {
            obj.set("issuedGrants", OrderedJsonValue::Object(ig.clone()));
        }
        if let Some(ref gt) = self.group_tokens {
            obj.set("groupTokens", OrderedJsonValue::Object(gt.clone()));
        }
        if self.unanswered_invites.is_empty() {
            let _ = obj.remove(UNANSWERED_INVITES);
        } else {
            obj.set(
                UNANSWERED_INVITES,
                OrderedJsonValue::Object(self.unanswered_invites.clone()),
            );
        }
    }
}

/// In-memory store for slots running under ephemeral fallback identities in this process.
#[derive(Clone, Debug, Default)]
pub struct SlotStore {
    ephemeral_token_records: HashMap<String, SlotTokenRecords>,
}

impl SlotStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `slot` as backed by ephemeral in-memory token records so headless or
    /// unpersisted nodes never read or write slot files on disk.
    ///
    /// # Errors
    ///
    /// Returns an error if resolving `slot`'s path fails.
    pub fn mark_ephemeral(&mut self, host: &dyn Host, slot: &IdentitySlot) -> Result<(), String> {
        let paths = slot_paths(host, slot)?;
        self.ephemeral_token_records
            .entry(paths.identity_file)
            .or_default();
        Ok(())
    }

    /// Returns `true` when `slot` has been marked ephemeral in this `SlotStore`.
    #[must_use]
    pub fn is_ephemeral(&self, host: &dyn Host, slot: &IdentitySlot) -> bool {
        slot_paths(host, slot).is_ok_and(|paths| {
            self.ephemeral_token_records
                .contains_key(&paths.identity_file)
        })
    }
}

/// Failure during slot identity loading or token updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityStoreError {
    Issuer(IssuerIdentityError),
    Other(String),
}

impl fmt::Display for IdentityStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Issuer(e) => fmt::Display::fmt(e, f),
            Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for IdentityStoreError {}

impl From<IssuerIdentityError> for IdentityStoreError {
    fn from(err: IssuerIdentityError) -> Self {
        Self::Issuer(err)
    }
}

impl From<HostError> for IdentityStoreError {
    fn from(err: HostError) -> Self {
        Self::Other(err.message)
    }
}

/// Loads or creates the persisted slot identity and acquires the slot PID lock,
/// falling back to an ephemeral identity if another live process holds the slot lock.
///
/// # Errors
///
/// Refuses existing unusable slot files while releasing the slot lock before returning.
pub fn load_or_create_identity(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
) -> Result<PeerIdentity, IdentityStoreError> {
    let paths = slot_paths(host, slot).map_err(IdentityStoreError::Other)?;
    host.mkdir_p(&paths.dir, Some(IDENTITY_DIR_MODE))?;

    match try_acquire_lock(host, &paths.lock_file)? {
        AcquireLockResult::Busy { held_by } => {
            let pid_str = held_by.map_or_else(|| "undefined".to_owned(), |p| p.to_string());
            host.log_stderr(&format!(
                "agent-comms: identity slot {} ({}) is held by live pid {pid_str}; running with an ephemeral identity",
                slot.harness, slot.cwd
            ));
            store
                .ephemeral_token_records
                .insert(paths.identity_file, SlotTokenRecords::default());
            generate_identity(host).map_err(|e| IdentityStoreError::Other(e.message))
        }
        AcquireLockResult::Acquired => {
            store.ephemeral_token_records.remove(&paths.identity_file);
            match load_or_create_issuer_identity(
                host,
                &paths.identity_file,
                &mut is_stored_identity,
            ) {
                Ok(id) => Ok(id),
                Err(err) => {
                    let _ = release_lock_file(host, &paths.lock_file);
                    Err(IdentityStoreError::Issuer(err))
                }
            }
        }
    }
}

/// Probes whether a live process currently owns the slot's lock without acquiring it.
///
/// # Errors
///
/// Returns an error if the data directory is invalid or reading the lock fails unexpectedly.
pub fn probe_slot_owner(host: &dyn Host, slot: &IdentitySlot) -> Result<Option<u32>, String> {
    let paths = slot_paths(host, slot)?;
    live_lock_holder(host, &paths.lock_file).map_err(|e| e.message)
}

/// Loads or creates the slot's identity for the cc-peer front without acquiring the slot lock.
///
/// # Errors
///
/// Refuses existing unusable files via [`UnusableIdentityRecordError`].
pub fn load_identity_for_front(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
) -> Result<PeerIdentity, IdentityStoreError> {
    let paths = slot_paths(host, slot).map_err(IdentityStoreError::Other)?;
    host.mkdir_p(&paths.dir, Some(IDENTITY_DIR_MODE))?;
    store.ephemeral_token_records.remove(&paths.identity_file);
    load_or_create_issuer_identity(host, &paths.identity_file, &mut is_stored_identity)
        .map_err(IdentityStoreError::Issuer)
}

/// Releases the slot lock if this process on this host holds it.
///
/// # Errors
///
/// Returns an error if the data directory is invalid or host removal fails.
pub fn release_identity_lock(host: &dyn Host, slot: &IdentitySlot) -> Result<(), String> {
    let paths = slot_paths(host, slot)?;
    release_lock_file(host, &paths.lock_file).map_err(|e| e.message)
}

fn read_stored_identity(host: &dyn Host, identity_file: &str) -> Option<OrderedJsonObject> {
    let raw = host.read_text(identity_file).ok()?;
    let parsed = parse_json_ordered(&raw).ok()?;
    if !is_stored_identity(&parsed) {
        return None;
    }
    parsed.as_object().cloned()
}

fn write_stored_identity(
    host: &dyn Host,
    identity_file: &str,
    stored: &OrderedJsonObject,
) -> Result<(), HostError> {
    write_issuer_record(host, identity_file, stored)
}

fn read_token_records(store: &SlotStore, host: &dyn Host, identity_file: &str) -> SlotTokenRecords {
    if let Some(ephemeral) = store.ephemeral_token_records.get(identity_file) {
        return ephemeral.clone();
    }
    read_stored_identity(host, identity_file)
        .map(|obj| SlotTokenRecords::from_stored_object(&obj))
        .unwrap_or_default()
}

/// Step returned by [`ConcurrentCreateWaiter::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConcurrentCreateStep {
    Done,
    Wait { delay_ms: u64 },
}

/// Sans-IO state machine waiting for a concurrent slot lock holder to finish creating `identityFile`.
#[derive(Clone, Debug)]
pub struct ConcurrentCreateWaiter {
    identity_file: String,
    lock_file: String,
    deadline_ms: u64,
}

impl ConcurrentCreateWaiter {
    /// Creates a waiter for `slot`, or returns `Err` if the slot's data directory is invalid.
    ///
    /// # Errors
    ///
    /// Propagates invalid data-directory errors.
    pub fn for_slot(host: &dyn Host, slot: &IdentitySlot, now_ms: u64) -> Result<Self, String> {
        Self::for_slot_with_deadline(host, slot, now_ms.saturating_add(CONCURRENT_CREATE_WAIT_MS))
    }

    /// Creates a waiter for `slot` with an explicit deadline timestamp.
    ///
    /// # Errors
    ///
    /// Propagates invalid data-directory errors.
    pub fn for_slot_with_deadline(
        host: &dyn Host,
        slot: &IdentitySlot,
        deadline_ms: u64,
    ) -> Result<Self, String> {
        let paths = slot_paths(host, slot)?;
        Ok(Self {
            identity_file: paths.identity_file,
            lock_file: paths.lock_file,
            deadline_ms,
        })
    }

    #[must_use]
    pub fn identity_file(&self) -> &str {
        &self.identity_file
    }

    /// Evaluates one poll step for [`ConcurrentCreateWaiter`].
    ///
    /// # Errors
    ///
    /// Propagates non-`NotFound` errors reading the lock file.
    pub fn step(&self, host: &dyn Host) -> Result<ConcurrentCreateStep, HostError> {
        if host.exists(&self.identity_file) {
            return Ok(ConcurrentCreateStep::Done);
        }
        let held_by = live_lock_holder(host, &self.lock_file)?;
        let held_by_different_live = held_by.is_some_and(|p| p != host.pid());
        if !held_by_different_live || host.now_ms() >= self.deadline_ms {
            return Ok(ConcurrentCreateStep::Done);
        }
        Ok(ConcurrentCreateStep::Wait {
            delay_ms: CONCURRENT_CREATE_POLL_MS,
        })
    }
}

/// Identity file path for a slot (after resolving `dataDir`/`dir`).
///
/// # Errors
///
/// Propagates invalid data-directory errors.
pub fn slot_identity_file(host: &dyn Host, slot: &IdentitySlot) -> Result<String, String> {
    Ok(slot_paths(host, slot)?.identity_file)
}

/// Returns true if `slot` currently holds an in-memory ephemeral token table in `store`.
///
/// # Errors
///
/// Propagates invalid data-directory errors.
pub fn is_slot_ephemeral(
    store: &SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
) -> Result<bool, String> {
    let paths = slot_paths(host, slot)?;
    Ok(store
        .ephemeral_token_records
        .contains_key(&paths.identity_file))
}

fn mutate_token_records(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    require_identity: bool,
    mut change: impl FnMut(&mut SlotTokenRecords) -> bool,
) -> Result<(), IdentityStoreError> {
    let paths = slot_paths(host, slot).map_err(IdentityStoreError::Other)?;
    if let Some(ephemeral) = store.ephemeral_token_records.get_mut(&paths.identity_file) {
        let _ = change(ephemeral);
        return Ok(());
    }
    let Some(mut stored) = read_issuer_record(host, &paths.identity_file, &mut is_stored_identity)?
    else {
        if require_identity {
            return Err(IdentityStoreError::Other(format!(
                "no identity persisted for this slot yet, call loadOrCreateIdentity first ({})",
                paths.identity_file
            )));
        }
        return Ok(());
    };
    let mut records = SlotTokenRecords::from_stored_object(&stored);
    if change(&mut records) {
        records.apply_to_stored_object(&mut stored);
        write_stored_identity(host, &paths.identity_file, &stored)?;
    }
    Ok(())
}

fn update_token_records_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    require_identity: bool,
    mut change: impl FnMut(&mut SlotTokenRecords) -> bool,
) -> Result<(), IdentityStoreError> {
    let paths = slot_paths(host, slot).map_err(IdentityStoreError::Other)?;
    if let Some(ephemeral) = store.ephemeral_token_records.get_mut(&paths.identity_file) {
        let _ = change(ephemeral);
        return Ok(());
    }
    if require_identity {
        let waiter = ConcurrentCreateWaiter::for_slot(host, slot, host.now_ms())
            .map_err(IdentityStoreError::Other)?;
        loop {
            match waiter.step(host)? {
                ConcurrentCreateStep::Done => break,
                ConcurrentCreateStep::Wait { delay_ms } => host.sleep_ms(delay_ms),
            }
        }
    }
    match with_write_lock(host, &paths.identity_file, || {
        mutate_token_records(store, host, slot, require_identity, &mut change)
    }) {
        Ok(()) => Ok(()),
        Err(WithWriteLockError::Timeout(err)) => Err(IdentityStoreError::Issuer(
            IssuerIdentityError::WriteLockTimeout(err),
        )),
        Err(WithWriteLockError::Host(err)) => Err(IdentityStoreError::Other(err.message)),
        Err(WithWriteLockError::Action(err)) => Err(err),
    }
}

/// Loads all persisted (or ephemeral) room capability tokens for `slot`, keyed by room path.
///
/// # Errors
///
/// Returns an error if the slot's data directory is invalid.
pub fn load_room_tokens(
    store: &SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
) -> Result<Vec<(String, SerializedCapabilityToken)>, String> {
    let paths = slot_paths(host, slot)?;
    let records = read_token_records(store, host, &paths.identity_file);
    let mut out = Vec::new();
    if let Some(rt) = records.room_tokens {
        for (k, v) in rt.entries() {
            if let Some(tok) = SerializedCapabilityToken::from_json_value(v) {
                out.push((k.clone(), tok));
            }
        }
    }
    Ok(out)
}

/// Saves or overwrites a room capability token inside an already-acquired slot write lock (or ephemeral store).
///
/// # Errors
///
/// Returns an error if the file is missing (`require_identity`), unusable, or fails to write.
pub fn apply_save_room_token(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
    token: &SerializedCapabilityToken,
) -> Result<(), IdentityStoreError> {
    mutate_token_records(store, host, slot, true, |rec| {
        rec.set_room_token(room_path, token, TokenHolder::Member);
        true
    })
}

/// Deletes a room capability token inside an already-acquired slot write lock (or ephemeral store).
///
/// # Errors
///
/// Refuses existing unusable slot files via [`UnusableIdentityRecordError`].
pub fn apply_delete_room_token(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
) -> Result<(), IdentityStoreError> {
    mutate_token_records(store, host, slot, false, |rec| {
        rec.remove_room_token(room_path)
    })
}

/// What the holder of a room token is to the room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenHolder {
    /// It is in the room: it made it, joined it or was let into it.
    Member,
    /// It was invited, and has not joined. This ends when a token is saved for it as a [`TokenHolder::Member`], and with [`answer_room_invite_sync`].
    Invited,
}

/// Saves or overwrites a room capability token and, with it in one write, what its holder is to the room.
///
/// # Errors
///
/// Propagates lock timeout, unusable file, missing identity, or host I/O errors.
pub fn save_room_token_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
    token: &SerializedCapabilityToken,
    holder: TokenHolder,
) -> Result<(), IdentityStoreError> {
    update_token_records_sync(store, host, slot, true, |rec| {
        rec.set_room_token(room_path, token, holder);
        true
    })
}

/// What `slot` is to the room at `room_path`, or `None` when it holds no token of it.
///
/// # Errors
///
/// Returns an error if the slot's data directory is invalid.
pub fn room_token_holder(
    store: &SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
) -> Result<Option<TokenHolder>, String> {
    let paths = slot_paths(host, slot)?;
    let records = read_token_records(store, host, &paths.identity_file);
    Ok(records.room_token_holder(room_path))
}

/// Notes that `slot` has joined the room at `room_path`, so that the token its invitation brought is a member's.
///
/// # Errors
///
/// Returns an error if locking or writing the slot file fails.
pub fn answer_room_invite_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
) -> Result<(), IdentityStoreError> {
    update_token_records_sync(store, host, slot, false, |rec| {
        rec.unanswered_invites.remove(room_path).is_some()
    })
}

/// Synchronous wrapper for [`apply_delete_room_token`].
///
/// # Errors
///
/// Propagates lock timeout, unusable file, or host I/O errors.
pub fn delete_room_token_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
) -> Result<(), IdentityStoreError> {
    update_token_records_sync(store, host, slot, false, |rec| {
        rec.remove_room_token(room_path)
    })
}

/// Loads all persisted (or ephemeral) `group:member` capability tokens for `slot`.
///
/// # Errors
///
/// Returns an error if the slot's data directory is invalid.
pub fn load_group_tokens(
    store: &SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
) -> Result<Vec<(String, SerializedCapabilityToken)>, String> {
    let paths = slot_paths(host, slot)?;
    let records = read_token_records(store, host, &paths.identity_file);
    let mut out = Vec::new();
    if let Some(gt) = records.group_tokens {
        for (k, v) in gt.entries() {
            if let Some(tok) = SerializedCapabilityToken::from_json_value(v) {
                out.push((k.clone(), tok));
            }
        }
    }
    Ok(out)
}

/// Saves a `group:member` token inside an already-acquired slot write lock (or ephemeral store).
///
/// # Errors
///
/// Refuses missing/unusable files or host write errors.
pub fn apply_save_group_token(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    group_path: &str,
    token: &SerializedCapabilityToken,
) -> Result<(), IdentityStoreError> {
    let json_val = token.to_json_value();
    mutate_token_records(store, host, slot, true, |rec| {
        let map = rec.group_tokens.get_or_insert_with(OrderedJsonObject::new);
        map.set(group_path.to_owned(), json_val.clone());
        true
    })
}

/// Deletes a `group:member` token inside an already-acquired slot write lock (or ephemeral store).
///
/// # Errors
///
/// Refuses unusable files or host write errors.
pub fn apply_delete_group_token(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    group_path: &str,
) -> Result<(), IdentityStoreError> {
    mutate_token_records(store, host, slot, false, |rec| {
        let Some(ref mut map) = rec.group_tokens else {
            return false;
        };
        let _ = map.remove(group_path);
        true
    })
}

/// Synchronous wrapper for [`apply_save_group_token`].
///
/// # Errors
///
/// Propagates lock timeout, unusable file, missing identity, or host I/O errors.
pub fn save_group_token_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    group_path: &str,
    token: &SerializedCapabilityToken,
) -> Result<(), IdentityStoreError> {
    let json_val = token.to_json_value();
    update_token_records_sync(store, host, slot, true, |rec| {
        let map = rec.group_tokens.get_or_insert_with(OrderedJsonObject::new);
        map.set(group_path.to_owned(), json_val.clone());
        true
    })
}

/// Synchronous wrapper for [`apply_delete_group_token`].
///
/// # Errors
///
/// Propagates lock timeout, unusable file, or host I/O errors.
pub fn delete_group_token_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    group_path: &str,
) -> Result<(), IdentityStoreError> {
    update_token_records_sync(store, host, slot, false, |rec| {
        let Some(ref mut map) = rec.group_tokens else {
            return false;
        };
        let _ = map.remove(group_path);
        true
    })
}

fn issued_grant_key(room_path: &str, member_device_hex: &str) -> String {
    format!("{room_path}::{member_device_hex}")
}

/// Loads the recorded token-id for an issued `room:member` grant, if any.
///
/// # Errors
///
/// Returns an error if the slot's data directory is invalid.
pub fn load_issued_room_grant(
    store: &SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
    member_device_hex: &str,
) -> Result<Option<Vec<u8>>, String> {
    let paths = slot_paths(host, slot)?;
    let key = issued_grant_key(room_path, member_device_hex);
    let encoded = read_token_records(store, host, &paths.identity_file)
        .issued_grants
        .and_then(|ig| ig.get_str(&key).map(str::to_owned));
    Ok(encoded.map(|s| base64_decode_lenient(&s)))
}

/// Records an issued room-member grant token-id inside an already-acquired lock (or ephemeral store).
///
/// # Errors
///
/// Refuses missing/unusable files or host write errors.
pub fn apply_save_issued_room_grant(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
    member_device_hex: &str,
    token_id: &[u8],
) -> Result<(), IdentityStoreError> {
    let key = issued_grant_key(room_path, member_device_hex);
    let val = base64_encode(token_id);
    mutate_token_records(store, host, slot, true, |rec| {
        let map = rec.issued_grants.get_or_insert_with(OrderedJsonObject::new);
        map.set(key.clone(), OrderedJsonValue::String(val.clone()));
        true
    })
}

/// Removes an issued room-member grant token-id inside an already-acquired lock (or ephemeral store).
///
/// # Errors
///
/// Refuses unusable files or host write errors.
pub fn apply_delete_issued_room_grant(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
    member_device_hex: &str,
) -> Result<(), IdentityStoreError> {
    let key = issued_grant_key(room_path, member_device_hex);
    mutate_token_records(store, host, slot, false, |rec| {
        let Some(ref mut map) = rec.issued_grants else {
            return false;
        };
        let _ = map.remove(&key);
        true
    })
}

/// Synchronous wrapper for [`apply_save_issued_room_grant`].
///
/// # Errors
///
/// Propagates lock timeout, unusable file, missing identity, or host I/O errors.
pub fn save_issued_room_grant_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
    member_device_hex: &str,
    token_id: &[u8],
) -> Result<(), IdentityStoreError> {
    let key = issued_grant_key(room_path, member_device_hex);
    let val = base64_encode(token_id);
    update_token_records_sync(store, host, slot, true, |rec| {
        let map = rec.issued_grants.get_or_insert_with(OrderedJsonObject::new);
        map.set(key.clone(), OrderedJsonValue::String(val.clone()));
        true
    })
}

/// Synchronous wrapper for [`apply_delete_issued_room_grant`].
///
/// # Errors
///
/// Propagates lock timeout, unusable file, or host I/O errors.
pub fn delete_issued_room_grant_sync(
    store: &mut SlotStore,
    host: &dyn Host,
    slot: &IdentitySlot,
    room_path: &str,
    member_device_hex: &str,
) -> Result<(), IdentityStoreError> {
    let key = issued_grant_key(room_path, member_device_hex);
    update_token_records_sync(store, host, slot, false, |rec| {
        let Some(ref mut map) = rec.issued_grants else {
            return false;
        };
        let _ = map.remove(&key);
        true
    })
}

/// Persisted gateway trust sets for a data directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadedGatewayTrust {
    pub devices: Vec<String>,
    pub principals: Vec<String>,
    pub machines: Vec<String>,
}

fn gateway_trust_file_path(
    host: &dyn Host,
    dir: Option<&str>,
    data_dir: Option<&str>,
) -> Result<String, String> {
    let base = resolve_slot_dir(host, dir, data_dir)?;
    Ok(join_path(host.path_style(), &base, "gateway-trust.json"))
}

fn extract_string_array(obj: &OrderedJsonObject, key: &str) -> Vec<String> {
    let Some(items) = obj.get(key).and_then(OrderedJsonValue::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(s) = item.as_str() else {
            return Vec::new();
        };
        out.push(s.to_owned());
    }
    out
}

/// Loads `gateway-trust.json`, returning empty lists when missing or unparseable.
///
/// # Errors
///
/// Returns an error if the configured data directory is invalid.
pub fn load_gateway_trust(
    host: &dyn Host,
    dir: Option<&str>,
    data_dir: Option<&str>,
) -> Result<LoadedGatewayTrust, String> {
    let path = gateway_trust_file_path(host, dir, data_dir)?;
    let Ok(raw) = host.read_text(&path) else {
        return Ok(LoadedGatewayTrust::default());
    };
    let Ok(parsed) = parse_json_ordered(&raw) else {
        return Ok(LoadedGatewayTrust::default());
    };
    let Some(obj) = parsed.as_object() else {
        return Ok(LoadedGatewayTrust::default());
    };
    Ok(LoadedGatewayTrust {
        devices: extract_string_array(obj, "devices"),
        principals: extract_string_array(obj, "principals"),
        machines: extract_string_array(obj, "machines"),
    })
}

/// Persists `gateway-trust.json` atomically (`0o600` in a `0o700` directory).
///
/// # Errors
///
/// Returns an error if the data directory is invalid or host I/O fails.
pub fn save_gateway_trust(
    host: &dyn Host,
    dir: Option<&str>,
    data_dir: Option<&str>,
    trust: &LoadedGatewayTrust,
) -> Result<(), String> {
    let resolved_dir = resolve_slot_dir(host, dir, data_dir)?;
    host.mkdir_p(&resolved_dir, Some(IDENTITY_DIR_MODE))
        .map_err(|e| e.message)?;
    let mut obj = OrderedJsonObject::new();
    obj.set(
        "devices",
        OrderedJsonValue::Array(
            trust
                .devices
                .iter()
                .cloned()
                .map(OrderedJsonValue::String)
                .collect(),
        ),
    );
    obj.set(
        "principals",
        OrderedJsonValue::Array(
            trust
                .principals
                .iter()
                .cloned()
                .map(OrderedJsonValue::String)
                .collect(),
        ),
    );
    obj.set(
        "machines",
        OrderedJsonValue::Array(
            trust
                .machines
                .iter()
                .cloned()
                .map(OrderedJsonValue::String)
                .collect(),
        ),
    );
    let path = join_path(host.path_style(), &resolved_dir, "gateway-trust.json");
    write_file_atomic(
        host,
        &path,
        &to_pretty_json_line(&obj),
        OWNER_ONLY_RW_PERMISSIONS,
    )
    .map_err(|e| e.message)
}

/// Returns `"<ino>:<mtimeMs>:<size>"` for `gateway-trust.json`, or `"absent"` if stat fails.
///
/// # Errors
///
/// Returns an error if the data directory is invalid.
pub fn gateway_trust_stamp(
    host: &dyn Host,
    dir: Option<&str>,
    data_dir: Option<&str>,
) -> Result<String, String> {
    let path = gateway_trust_file_path(host, dir, data_dir)?;
    let Ok(st) = host.stat(&path) else {
        return Ok(GATEWAY_TRUST_ABSENT_STAMP.to_owned());
    };
    let mtime_str = trilean_json_shape::Value::Number(st.mtime_ms).to_string();
    Ok(format!("{}:{mtime_str}:{}", st.ino, st.size))
}

/// Persisted issued connection code record without its nonce key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredConnectionCode {
    pub expires_at: String,
    pub device_id: String,
    pub signature: Option<String>,
}

/// Per-slot connection-code ledger (`issued` and `redeemed` maps).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectionCodeLedgerData {
    pub issued: Vec<(String, StoredConnectionCode)>,
    pub redeemed: Vec<(String, String)>,
}

fn connection_codes_file_path(host: &dyn Host, slot: &IdentitySlot) -> Result<String, String> {
    let paths = slot_paths(host, slot)?;
    let base = format!(
        "connection-codes-{}--{}",
        slot.harness,
        slugify_cwd(&slot.cwd)
    );
    Ok(join_path(
        host.path_style(),
        &paths.dir,
        &format!("{base}.json"),
    ))
}

fn parse_stored_connection_code(value: &OrderedJsonValue) -> Option<StoredConnectionCode> {
    let obj = value.as_object()?;
    let expires_at = obj.get_str("expiresAt")?.to_owned();
    if !is_iso_timestamp(&expires_at) {
        return None;
    }
    let device_id = obj.get_str("deviceId")?.to_owned();
    let signature = if let Some(sig_val) = obj.get("signature") {
        Some(sig_val.as_str()?.to_owned())
    } else {
        None
    };
    Some(StoredConnectionCode {
        expires_at,
        device_id,
        signature,
    })
}

/// Loads `connection-codes-<harness>--<cwd>.json`, skipping malformed entries.
///
/// # Errors
///
/// Returns an error if the slot's data directory is invalid.
pub fn load_connection_code_ledger(
    host: &dyn Host,
    slot: &IdentitySlot,
) -> Result<ConnectionCodeLedgerData, String> {
    let path = connection_codes_file_path(host, slot)?;
    let Ok(raw) = host.read_text(&path) else {
        return Ok(ConnectionCodeLedgerData::default());
    };
    let Ok(parsed) = parse_json_ordered(&raw) else {
        return Ok(ConnectionCodeLedgerData::default());
    };
    let Some(obj) = parsed.as_object() else {
        return Ok(ConnectionCodeLedgerData::default());
    };

    let mut issued = Vec::new();
    if let Some(issued_obj) = obj.get("issued").and_then(OrderedJsonValue::as_object) {
        for (nonce, val) in issued_obj.entries() {
            if let Some(code) = parse_stored_connection_code(val) {
                issued.push((nonce.clone(), code));
            }
        }
    }

    let mut redeemed = Vec::new();
    if let Some(redeemed_obj) = obj.get("redeemed").and_then(OrderedJsonValue::as_object) {
        for (nonce, val) in redeemed_obj.entries() {
            if let Some(expires_at) = val.as_str()
                && is_iso_timestamp(expires_at)
            {
                redeemed.push((nonce.clone(), expires_at.to_owned()));
            }
        }
    }

    Ok(ConnectionCodeLedgerData { issued, redeemed })
}

/// Persists `connection-codes-<harness>--<cwd>.json` atomically (`0o600`).
///
/// # Errors
///
/// Returns an error if the data directory is invalid or host I/O fails.
pub fn save_connection_code_ledger(
    host: &dyn Host,
    slot: &IdentitySlot,
    ledger: &ConnectionCodeLedgerData,
) -> Result<(), String> {
    let paths = slot_paths(host, slot)?;
    host.mkdir_p(&paths.dir, Some(IDENTITY_DIR_MODE))
        .map_err(|e| e.message)?;

    let mut issued_obj = OrderedJsonObject::new();
    for (nonce, code) in &ledger.issued {
        let mut entry = OrderedJsonObject::new();
        entry.set(
            "expiresAt",
            OrderedJsonValue::String(code.expires_at.clone()),
        );
        entry.set("deviceId", OrderedJsonValue::String(code.device_id.clone()));
        if let Some(ref sig) = code.signature {
            entry.set("signature", OrderedJsonValue::String(sig.clone()));
        }
        issued_obj.set(nonce.clone(), OrderedJsonValue::Object(entry));
    }

    let mut redeemed_obj = OrderedJsonObject::new();
    for (nonce, expires_at) in &ledger.redeemed {
        redeemed_obj.set(nonce.clone(), OrderedJsonValue::String(expires_at.clone()));
    }

    let mut root = OrderedJsonObject::new();
    root.set("issued", OrderedJsonValue::Object(issued_obj));
    root.set("redeemed", OrderedJsonValue::Object(redeemed_obj));

    let path = connection_codes_file_path(host, slot)?;
    write_file_atomic(
        host,
        &path,
        &to_pretty_json_line(&root),
        OWNER_ONLY_RW_PERMISSIONS,
    )
    .map_err(|e| e.message)
}

/// Converts [`IdentityStoreError`] when surfacing through Wasm JSON error envelopes.
#[must_use]
pub fn extract_unusable(err: &IdentityStoreError) -> Option<&UnusableIdentityRecordError> {
    match err {
        IdentityStoreError::Issuer(IssuerIdentityError::Unusable(u)) => Some(u),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    fn sample_slot() -> IdentitySlot {
        IdentitySlot {
            harness: "wait".to_owned(),
            cwd: "/tmp/project".to_owned(),
            dir: Some("/data/slot".to_owned()),
            data_dir: None,
            agent_session_id: None,
            stream_id: None,
        }
    }

    #[test]
    fn ephemeral_slot_isolates_tokens_and_logs_stderr() {
        let host = MemoryHost::new("/home/u", "host-a", 10);
        let slot = sample_slot();
        let mut store1 = SlotStore::new();
        let real = load_or_create_identity(&mut store1, &host, &slot).unwrap();

        // Simulate second live process on the same host.
        host.set_pid(20, Some("start-20"));
        let mut store2 = SlotStore::new();
        let eph = load_or_create_identity(&mut store2, &host, &slot).unwrap();
        assert_ne!(eph.device_id, real.device_id);
        let stderr = host.stderr_lines();
        assert_eq!(stderr.len(), 1);
        assert!(stderr[0].contains("held by live pid 10; running with an ephemeral identity"));

        let tok = serialize_token(&CapabilityTokenData {
            protected_header: vec![1, 2, 3],
            alg: Some(-7),
            kid: Some(vec![4, 5]),
            payload: Some(vec![6, 7]),
            signature: vec![8, 9],
        });
        save_room_token_sync(&mut store2, &host, &slot, "r1", &tok, TokenHolder::Member).unwrap();
        // Ephemeral writes never touch store1 on disk.
        assert_eq!(load_room_tokens(&store2, &host, &slot).unwrap().len(), 1);
        assert!(load_room_tokens(&store1, &host, &slot).unwrap().is_empty());
    }

    #[test]
    fn an_invitation_is_no_membership_until_a_members_token_replaces_it() {
        let host = MemoryHost::new("/home/u", "host-a", 10);
        let slot = sample_slot();
        let mut store = SlotStore::new();
        load_or_create_identity(&mut store, &host, &slot).unwrap();
        let token = |signature: u8| {
            serialize_token(&CapabilityTokenData {
                protected_header: vec![1],
                alg: None,
                kid: None,
                payload: None,
                signature: vec![signature],
            })
        };
        let mut save = |room: &str, holder| {
            save_room_token_sync(&mut store, &host, &slot, room, &token(2), holder).unwrap();
        };
        save("joined", TokenHolder::Member);
        save("invited", TokenHolder::Invited);
        save("invited", TokenHolder::Invited);
        save("answered", TokenHolder::Invited);
        save("answered", TokenHolder::Member);
        save("joined on record", TokenHolder::Invited);
        answer_room_invite_sync(&mut store, &host, &slot, "joined on record").unwrap();

        // A store of its own reads what a restarted process does.
        let holder = |room: &str| room_token_holder(&SlotStore::new(), &host, &slot, room).unwrap();
        assert_eq!(holder("joined"), Some(TokenHolder::Member));
        assert_eq!(holder("invited"), Some(TokenHolder::Invited));
        assert_eq!(holder("answered"), Some(TokenHolder::Member));
        assert_eq!(holder("joined on record"), Some(TokenHolder::Member));
        assert_eq!(holder("unheard of"), None);
        assert_eq!(load_room_tokens(&store, &host, &slot).unwrap().len(), 4);

        // An earlier version joins the room, and leaves in the file what it does not know.
        let path = slot_identity_file(&host, &slot).unwrap();
        let mut stored = parse_json_ordered(&host.read_text(&path).unwrap()).unwrap();
        let OrderedJsonValue::Object(fields) = &mut stored else {
            panic!("a slot file is an object");
        };
        let mut tokens = fields
            .get("roomTokens")
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        tokens.set("invited", token(3).to_json_value());
        fields.set("roomTokens", OrderedJsonValue::Object(tokens));
        write_stored_identity(&host, &path, fields).unwrap();
        assert_eq!(holder("invited"), Some(TokenHolder::Member));

        delete_room_token_sync(&mut store, &host, &slot, "invited").unwrap();
        let file = host
            .read_text(&slot_identity_file(&host, &slot).unwrap())
            .unwrap();
        assert!(!file.contains(UNANSWERED_INVITES), "{file}");
    }

    #[test]
    fn concurrent_create_waiter_rechecks_after_stale_lock() {
        let host = MemoryHost::new("/home/u", "host-a", 100);
        let src_slot = IdentitySlot {
            harness: "wait".to_owned(),
            cwd: "/tmp/src".to_owned(),
            dir: Some("/src".to_owned()),
            data_dir: None,
            agent_session_id: None,
            stream_id: None,
        };
        let mut store = SlotStore::new();
        load_or_create_identity(&mut store, &host, &src_slot).unwrap();
        let src_text = host.read_text("/src/identity-wait--_tmp_src.json").unwrap();

        let target = IdentitySlot {
            harness: "wait".to_owned(),
            cwd: "/tmp/target".to_owned(),
            dir: Some("/target".to_owned()),
            data_dir: None,
            agent_session_id: None,
            stream_id: None,
        };
        host.mkdir_p("/target", Some(0o700)).unwrap();
        // Dead pid 999 wrote lock; on reading lock, simulate creator finishing identity file.
        host.write_text("/target/identity-wait--_tmp_target.lock", "999\n", None)
            .unwrap();
        let src_text_clone = src_text.clone();
        host.set_on_read(Some(Box::new(move |h, path| {
            if path.ends_with(".lock") {
                h.set_on_read(None);
                let _ = h.write_text(
                    "/target/identity-wait--_tmp_target.json",
                    &src_text_clone,
                    Some(0o600),
                );
            }
        })));

        let tok = serialize_token(&CapabilityTokenData {
            protected_header: vec![1],
            alg: None,
            kid: None,
            payload: None,
            signature: vec![2],
        });
        save_room_token_sync(
            &mut store,
            &host,
            &target,
            "race-room",
            &tok,
            TokenHolder::Member,
        )
        .unwrap();
        let loaded = load_room_tokens(&store, &host, &target).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0, "race-room");
    }

    #[test]
    fn gateway_trust_stamp_and_connection_codes_roundtrip() {
        let host = MemoryHost::default();
        assert_eq!(
            gateway_trust_stamp(&host, Some("/trust"), None).unwrap(),
            "absent"
        );
        save_gateway_trust(
            &host,
            Some("/trust"),
            None,
            &LoadedGatewayTrust {
                devices: vec!["aa".repeat(32)],
                principals: vec![],
                machines: vec!["bb".repeat(32)],
            },
        )
        .unwrap();
        let stamp1 = gateway_trust_stamp(&host, Some("/trust"), None).unwrap();
        assert_ne!(stamp1, "absent");
        let loaded = load_gateway_trust(&host, Some("/trust"), None).unwrap();
        assert_eq!(loaded.machines, vec!["bb".repeat(32)]);

        let slot = sample_slot();
        save_connection_code_ledger(
            &host,
            &slot,
            &ConnectionCodeLedgerData {
                issued: vec![(
                    "n1".to_owned(),
                    StoredConnectionCode {
                        expires_at: "2030-01-01T00:00:00.000Z".to_owned(),
                        device_id: "aa".repeat(32),
                        signature: Some("sig".to_owned()),
                    },
                )],
                redeemed: vec![("n2".to_owned(), "2030-01-02T00:00:00.000Z".to_owned())],
            },
        )
        .unwrap();
        let ledger = load_connection_code_ledger(&host, &slot).unwrap();
        assert_eq!(ledger.issued.len(), 1);
        assert_eq!(ledger.redeemed.len(), 1);
    }
}
