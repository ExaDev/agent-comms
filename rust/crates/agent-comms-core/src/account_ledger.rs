//! Replicated account issued-grant ledger (`#344`, `#509`).
//!
//! Each machine appends grants and revocations to its own self-authenticating `core/data` writer
//! log, encrypted with AES-256-GCM under the account's derived key and bound by AAD to the writer
//! log ID and 1-based sequence number. Unreadable entries never block listing, revoking, or
//! learning revocations from readable entries: they are skipped, counted, and reported once per
//! ledger instance and can be diagnosed and repaired from connected account machines via `check`
//! and `repair`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use wire_mesh_kernel::domain::data_sync::{
    handle_data_entries, handle_data_have, handle_data_request, head_seq_for,
};
use wire_mesh_kernel::domain::mint::MAX_EXACT_INTEGER;
use wire_mesh_kernel::domain::room_path::{bytes_to_hex, device_id_from_hex, device_id_to_hex};
use wire_mesh_kernel::ports::{Clock, CoreError, KeyValueStorage};
use wire_mesh_kernel::wire::data::{DataEntriesFrame, DataHaveFrame, DataRequestFrame};
use wire_mesh_kernel::wire::frame::Frame;
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::management::RevocationEntry;
use wire_mesh_kernel::wire::minicbor::{Decode, Decoder, Encode, Encoder, data::Type};
use wire_mesh_kernel::wire::tokens::CoseSign1;

use crate::account_ledger_crypto::{
    AccountLedgerKeys, LEDGER_IV_BYTES, WRITER_LOG_ID_BYTES, derive_account_ledger_keys,
    is_writer_log_id, open_ledger_entry, seal_ledger_entry, seal_ledger_entry_with_iv,
    writer_log_id,
};
use crate::data_frame_routing::DATA_ENTRIES_RESPONSE_LIMIT;
use crate::grant_ledger::{
    CheckedOutstandingGrants, GrantKind, GrantLedger, GrantLedgerError, OutstandingGrant,
};
use crate::host::Host;
use crate::identity::IdentityError;
use crate::room_notice_log::data_sync_entry_key;

/// Current account ledger plaintext CBOR record version.
pub const LEDGER_RECORD_VERSION: u64 = 1;

/// Fixed report reason when an entry opens under AES-GCM but its plaintext fails v1 record decode.
pub const UNDECODABLE_REASON: &str = "its content is not a record this build can decode";

/// Fixed report reason when an entry fails AES-GCM authentication or framing checks.
pub const UNOPENABLE_REASON: &str = "it does not open under this account's key";

/// Fixed report reason when an entry below `head` is missing from storage.
pub const MISSING_ENTRY_REASON: &str = "its entry is missing from storage";

const LEDGER_LOCK_TIMEOUT_FALLBACK: &str = "ledger lock poisoned";

/// Formats the standard `LedgerEntryDamagedError` message.
#[must_use]
pub fn format_damaged_entry_message(log: &str, seq: u64, reason: &str) -> String {
    format!(
        "account ledger entry {seq} of writer log {log} cannot be read ({reason}); it was skipped, so a grant or a revocation recorded only in it is not read: such a grant is not listed or revoked, and such a revocation is not applied here, until the entry is repaired or replaced from another machine's replica of this account"
    )
}

/// Formats the warning reported on startup when existing ledger entries could not be read.
#[must_use]
pub fn format_unreadable_revocations_message(unreadable: usize) -> String {
    format!(
        "{unreadable} account ledger entries cannot be read, so a revocation recorded only in them is not applied on this machine until they are repaired or replaced from another machine's replica"
    )
}

/// Formats the error reported when a revocation entry in the ledger fails signature verification.
#[must_use]
pub fn format_unverified_revocation_message(reason: &str) -> String {
    format!("account ledger revocation did not verify: {reason}")
}

/// One damaged or unreadable ledger entry recorded during a read or `check`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DamagedLedgerEntry {
    pub log: String,
    pub seq: u64,
    pub reason: String,
}

impl DamagedLedgerEntry {
    #[must_use]
    pub fn message(&self) -> String {
        format_damaged_entry_message(&self.log, self.seq, &self.reason)
    }
}

/// Plaintext record stored inside an encrypted ledger entry (`v = 1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedgerRecord {
    Grant {
        kind: GrantKind,
        subject: String,
        token_id: Vec<u8>,
        at: i64,
    },
    Revoke {
        kind: GrantKind,
        subject: String,
        token_id: Vec<u8>,
        at: i64,
        revocation: RevocationEntry,
    },
}

impl LedgerRecord {
    #[must_use]
    pub const fn kind(&self) -> GrantKind {
        match self {
            Self::Grant { kind, .. } | Self::Revoke { kind, .. } => *kind,
        }
    }

    #[must_use]
    pub fn subject(&self) -> &str {
        match self {
            Self::Grant { subject, .. } | Self::Revoke { subject, .. } => subject,
        }
    }

    #[must_use]
    pub fn token_id(&self) -> &[u8] {
        match self {
            Self::Grant { token_id, .. } | Self::Revoke { token_id, .. } => token_id,
        }
    }

    #[must_use]
    pub const fn at(&self) -> i64 {
        match self {
            Self::Grant { at, .. } | Self::Revoke { at, .. } => *at,
        }
    }

    #[must_use]
    pub const fn revocation(&self) -> Option<&RevocationEntry> {
        match self {
            Self::Grant { .. } => None,
            Self::Revoke { revocation, .. } => Some(revocation),
        }
    }
}

/// Encodes `record` as RFC 8949 CDE CBOR byte-identical to `cbor2` `cdeEncodeOptions`:
/// Grant key order: `"v"` (2B), `"at"` (3B), `"op"` (3B), `"kind"` (5B), `"subject"` (8B), `"tokenId"` (8B).
/// Revoke adds `"revocation"` (11B) last.
#[must_use]
pub fn encode_ledger_record(record: &LedgerRecord) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    let mut e = Encoder::new(&mut out);
    let write_common = |enc: &mut Encoder<&mut Vec<u8>>,
                        op: &str,
                        kind: GrantKind,
                        subject: &str,
                        token_id: &[u8],
                        at: i64| {
        let _ = enc.str("v").and_then(|en| en.u64(LEDGER_RECORD_VERSION));
        let _ = enc.str("at").and_then(|en| en.i64(at));
        let _ = enc.str("op").and_then(|en| en.str(op));
        let _ = enc.str("kind").and_then(|en| en.str(kind.as_str()));
        let _ = enc.str("subject").and_then(|en| en.str(subject));
        let _ = enc.str("tokenId").and_then(|en| en.bytes(token_id));
    };
    match record {
        LedgerRecord::Grant {
            kind,
            subject,
            token_id,
            at,
        } => {
            let _ = e.map(6);
            write_common(&mut e, "grant", *kind, subject, token_id, *at);
        }
        LedgerRecord::Revoke {
            kind,
            subject,
            token_id,
            at,
            revocation,
        } => {
            let _ = e.map(7);
            write_common(&mut e, "revoke", *kind, subject, token_id, *at);
            let _ = e
                .str("revocation")
                .and_then(|en| revocation.0.encode(en, &mut ()));
        }
    }
    out
}

/// Error returned by [`decode_ledger_record`] for corrupt CBOR or invalid `v = 1` record fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeRecordError;

impl std::fmt::Display for DecodeRecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(UNDECODABLE_REASON)
    }
}

impl std::error::Error for DecodeRecordError {}

enum DecodedVersion {
    Current,
    Other,
}

fn decode_cbor_finite_number(d: &mut Decoder<'_>) -> Result<f64, DecodeRecordError> {
    match d.datatype().map_err(|_| DecodeRecordError)? {
        Type::U8 | Type::U16 | Type::U32 | Type::U64 => {
            let v = d.u64().map_err(|_| DecodeRecordError)?;
            Ok(v as f64)
        }
        Type::I8 | Type::I16 | Type::I32 | Type::I64 | Type::Int => {
            let v = d.i64().map_err(|_| DecodeRecordError)?;
            Ok(v as f64)
        }
        Type::F16 | Type::F32 | Type::F64 => {
            let v = d.f64().map_err(|_| DecodeRecordError)?;
            if v.is_finite() {
                Ok(v)
            } else {
                Err(DecodeRecordError)
            }
        }
        _ => Err(DecodeRecordError),
    }
}

fn decode_cbor_i64_number(d: &mut Decoder<'_>) -> Result<i64, DecodeRecordError> {
    match d.datatype().map_err(|_| DecodeRecordError)? {
        Type::U8 | Type::U16 | Type::U32 | Type::U64 => {
            let v = d.u64().map_err(|_| DecodeRecordError)?;
            i64::try_from(v).map_err(|_| DecodeRecordError)
        }
        Type::I8 | Type::I16 | Type::I32 | Type::I64 | Type::Int => {
            d.i64().map_err(|_| DecodeRecordError)
        }
        Type::F16 | Type::F32 | Type::F64 => {
            let v = d.f64().map_err(|_| DecodeRecordError)?;
            if !v.is_finite() || v < (i64::MIN as f64) || v > (MAX_EXACT_INTEGER as f64) {
                return Err(DecodeRecordError);
            }
            Ok(v.trunc() as i64)
        }
        _ => Err(DecodeRecordError),
    }
}

fn probe_record_version(bytes: &[u8]) -> Result<DecodedVersion, DecodeRecordError> {
    let mut d = Decoder::new(bytes);
    let len = d
        .map()
        .map_err(|_| DecodeRecordError)?
        .ok_or(DecodeRecordError)?;
    let mut version: Option<f64> = None;
    for _ in 0..len {
        let key = d.str().map_err(|_| DecodeRecordError)?;
        if key == "v" {
            let val = decode_cbor_finite_number(&mut d)?;
            version = Some(val);
        } else {
            d.skip().map_err(|_| DecodeRecordError)?;
        }
    }
    if d.position() != bytes.len() {
        return Err(DecodeRecordError);
    }
    let Some(v) = version else {
        return Err(DecodeRecordError);
    };
    if v == (LEDGER_RECORD_VERSION as f64) {
        Ok(DecodedVersion::Current)
    } else {
        Ok(DecodedVersion::Other)
    }
}

fn set_once_err<T>(slot: &mut Option<T>, val: T) -> Result<(), DecodeRecordError> {
    if slot.is_some() {
        return Err(DecodeRecordError);
    }
    *slot = Some(val);
    Ok(())
}

/// Decodes a plaintext ledger record payload:
/// - `Ok(Some(record))` for a valid `v = 1` record,
/// - `Ok(None)` when valid CBOR map carries a finite numeric `v != 1` (silently ignored future format),
/// - `Err(DecodeRecordError)` when CBOR or v1 schema validation fails.
///
/// # Errors
///
/// Returns [`DecodeRecordError`] whenever the payload is not valid CBOR or violates the `v = 1` schema.
pub fn decode_ledger_record(bytes: &[u8]) -> Result<Option<LedgerRecord>, DecodeRecordError> {
    match probe_record_version(bytes)? {
        DecodedVersion::Other => return Ok(None),
        DecodedVersion::Current => {}
    }
    let mut d = Decoder::new(bytes);
    let len = d
        .map()
        .map_err(|_| DecodeRecordError)?
        .ok_or(DecodeRecordError)?;
    let mut v_seen = false;
    let mut op: Option<String> = None;
    let mut kind: Option<GrantKind> = None;
    let mut subject: Option<String> = None;
    let mut token_id: Option<Vec<u8>> = None;
    let mut at: Option<i64> = None;
    let mut revocation: Option<RevocationEntry> = None;

    for _ in 0..len {
        let key = d.str().map_err(|_| DecodeRecordError)?;
        match key {
            "v" => {
                if v_seen {
                    return Err(DecodeRecordError);
                }
                let ver = decode_cbor_finite_number(&mut d)?;
                if ver != (LEDGER_RECORD_VERSION as f64) {
                    return Err(DecodeRecordError);
                }
                v_seen = true;
            }
            "op" => {
                let s = d.str().map_err(|_| DecodeRecordError)?.to_owned();
                if s != "grant" && s != "revoke" {
                    return Err(DecodeRecordError);
                }
                set_once_err(&mut op, s)?;
            }
            "kind" => {
                let s = d.str().map_err(|_| DecodeRecordError)?;
                let parsed = match s {
                    "device" => GrantKind::Device,
                    "dm" => GrantKind::Dm,
                    _ => return Err(DecodeRecordError),
                };
                set_once_err(&mut kind, parsed)?;
            }
            "subject" => set_once_err(
                &mut subject,
                d.str().map_err(|_| DecodeRecordError)?.to_owned(),
            )?,
            "tokenId" => set_once_err(
                &mut token_id,
                d.bytes().map_err(|_| DecodeRecordError)?.to_vec(),
            )?,
            "at" => set_once_err(&mut at, decode_cbor_i64_number(&mut d)?)?,
            "revocation" => {
                let cose = CoseSign1::decode(&mut d, &mut ()).map_err(|_| DecodeRecordError)?;
                set_once_err(&mut revocation, RevocationEntry(cose))?;
            }
            _ => return Err(DecodeRecordError),
        }
    }
    if d.position() != bytes.len() || !v_seen {
        return Err(DecodeRecordError);
    }
    let op = op.ok_or(DecodeRecordError)?;
    let kind = kind.ok_or(DecodeRecordError)?;
    let subject = subject.ok_or(DecodeRecordError)?;
    let token_id = token_id.ok_or(DecodeRecordError)?;
    let at = at.ok_or(DecodeRecordError)?;

    match op.as_str() {
        "grant" => {
            if revocation.is_some() {
                return Err(DecodeRecordError);
            }
            Ok(Some(LedgerRecord::Grant {
                kind,
                subject,
                token_id,
                at,
            }))
        }
        "revoke" => {
            let revocation = revocation.ok_or(DecodeRecordError)?;
            Ok(Some(LedgerRecord::Revoke {
                kind,
                subject,
                token_id,
                at,
                revocation,
            }))
        }
        _ => Err(DecodeRecordError),
    }
}

/// Folds `records` into outstanding grants of `(kind, subject)`, oldest first, omitting any
/// token ID that also has a revocation record in `records`.
#[must_use]
pub fn fold_outstanding_grants(
    records: &[LedgerRecord],
    kind: GrantKind,
    subject: &str,
) -> Vec<(Vec<u8>, i64)> {
    use std::collections::hash_map::Entry;
    let mut granted_order: Vec<String> = Vec::new();
    let mut granted_map: HashMap<String, (Vec<u8>, i64)> = HashMap::new();
    let mut revoked: HashSet<String> = HashSet::new();

    for record in records {
        if record.kind() != kind || record.subject() != subject {
            continue;
        }
        let hex = bytes_to_hex(record.token_id());
        match record {
            LedgerRecord::Revoke { .. } => {
                revoked.insert(hex);
            }
            LedgerRecord::Grant { token_id, at, .. } => {
                if let Entry::Vacant(slot) = granted_map.entry(hex) {
                    granted_order.push(slot.key().clone());
                    slot.insert((token_id.clone(), *at));
                }
            }
        }
    }

    let mut out: Vec<(Vec<u8>, i64)> = granted_order
        .into_iter()
        .filter(|hex| !revoked.contains(hex))
        .filter_map(|hex| granted_map.remove(&hex))
        .collect();
    out.sort_by_key(|(_, at)| *at);
    out
}

/// Extracts every `RevocationEntry` in `records`, preserving log iteration order.
#[must_use]
pub fn extract_revocations(records: &[LedgerRecord]) -> Vec<RevocationEntry> {
    records
        .iter()
        .filter_map(|record| match record {
            LedgerRecord::Revoke { revocation, .. } => Some(revocation.clone()),
            LedgerRecord::Grant { .. } => None,
        })
        .collect()
}

/// Stored entry sequence slots (`Some(bytes)` per 1-indexed sequence, `None` for missing slots) paired with a writer log ID.
pub type HeldLogSlots = (Vec<u8>, Vec<Option<Vec<u8>>>);

/// Result of scanning held writer logs with [`AccountLedgerCore::scan_held_logs`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanOutcome {
    pub records: Vec<LedgerRecord>,
    pub unreadable: usize,
    pub newly_damaged: Vec<DamagedLedgerEntry>,
}

/// Outcome of processing replicated plaintexts with [`AccountLedgerCore::decode_replicated_plaintexts`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplicatedPlaintextsOutcome {
    pub revocations: Vec<RevocationEntry>,
    pub newly_damaged: Vec<DamagedLedgerEntry>,
}

/// Parses a `data/<64-lowercase-hex>/head` storage key, returning the 32-byte `DeviceId` if well-formed.
#[must_use]
pub fn parse_data_head_key(key: &str) -> Option<DeviceId> {
    let rest = key.strip_prefix("data/")?;
    let hex = rest.strip_suffix("/head")?;
    if hex.len() != WRITER_LOG_ID_BYTES * 2
        || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    device_id_from_hex(hex)
}

/// Core sans-IO state shared by the Wasm wrapper and native [`AccountLedger`].
#[derive(Clone, Debug)]
pub struct AccountLedgerCore {
    keys: AccountLedgerKeys,
    writer_log: DeviceId,
    damaged: Vec<DamagedLedgerEntry>,
    damaged_keys: HashSet<String>,
}

impl AccountLedgerCore {
    /// Creates ledger state from derived keys and this machine's writer nonce.
    ///
    /// # Errors
    ///
    /// Returns a message if `writer_nonce` is not [`crate::account_ledger_crypto::WRITER_NONCE_BYTES`].
    pub fn new(keys: AccountLedgerKeys, writer_nonce: &[u8]) -> Result<Self, String> {
        let writer_log = writer_log_id(&keys, writer_nonce)?;
        Ok(Self {
            keys,
            writer_log,
            damaged: Vec::new(),
            damaged_keys: HashSet::new(),
        })
    }

    /// Creates ledger state directly from an account PEM private key and writer nonce.
    ///
    /// # Errors
    ///
    /// Returns a message if the private key or writer nonce is invalid.
    pub fn from_pem(account_private_key_pem: &str, writer_nonce: &[u8]) -> Result<Self, String> {
        let keys = derive_account_ledger_keys(account_private_key_pem).map_err(|e| e.message)?;
        Self::new(keys, writer_nonce)
    }

    #[must_use]
    pub const fn writer_log(&self) -> &DeviceId {
        &self.writer_log
    }

    #[must_use]
    pub const fn keys(&self) -> &AccountLedgerKeys {
        &self.keys
    }

    #[must_use]
    pub fn owns_log(&self, peer: &[u8]) -> bool {
        is_writer_log_id(&self.keys, peer)
    }

    /// Returns `Some(DeviceId)` when `key` matches `data/<hex>/head` and belongs to this account.
    #[must_use]
    pub fn parse_held_log_key(&self, key: &str) -> Option<DeviceId> {
        let log = parse_data_head_key(key)?;
        self.owns_log(&log.0).then_some(log)
    }

    /// Encodes and seals `records` sequentially onto this machine's writer log using caller IVs or RNG.
    ///
    /// # Errors
    ///
    /// Returns a message if RNG or encryption fails, or `head_seq` overflows [`MAX_EXACT_INTEGER`].
    pub fn seal_append_records_with_rng<F>(
        &self,
        head_seq: u64,
        records: &[LedgerRecord],
        mut fill_iv: F,
    ) -> Result<Vec<Vec<u8>>, String>
    where
        F: FnMut(&mut [u8; LEDGER_IV_BYTES]) -> Result<(), String>,
    {
        let mut out = Vec::with_capacity(records.len());
        for (index, record) in records.iter().enumerate() {
            let seq = head_seq
                .checked_add(1 + index as u64)
                .filter(|&s| s <= MAX_EXACT_INTEGER)
                .ok_or_else(|| "the log is full: its next sequence is above 2^53 - 1".to_owned())?;
            let encoded = encode_ledger_record(record);
            let mut iv = [0u8; LEDGER_IV_BYTES];
            fill_iv(&mut iv)?;
            let sealed =
                seal_ledger_entry_with_iv(&self.keys, &self.writer_log.0, seq, &iv, &encoded)?;
            out.push(sealed);
        }
        Ok(out)
    }

    /// Encodes and seals `records` sequentially using a [`Host`] RNG.
    ///
    /// # Errors
    ///
    /// Returns a message if RNG or encryption fails, or `head_seq` overflows [`MAX_EXACT_INTEGER`].
    pub fn seal_append_records(
        &self,
        host: &dyn Host,
        head_seq: u64,
        records: &[LedgerRecord],
    ) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::with_capacity(records.len());
        for (index, record) in records.iter().enumerate() {
            let seq = head_seq
                .checked_add(1 + index as u64)
                .filter(|&s| s <= MAX_EXACT_INTEGER)
                .ok_or_else(|| "the log is full: its next sequence is above 2^53 - 1".to_owned())?;
            let encoded = encode_ledger_record(record);
            let sealed = seal_ledger_entry(host, &self.keys, &self.writer_log.0, seq, &encoded)?;
            out.push(sealed);
        }
        Ok(out)
    }

    /// Opens every incoming sealed entry for `peer` starting at `from_seq + 1`. Returns `None` if
    /// ANY entry fails authentication or `from_seq + entries.len()` overflows `MAX_EXACT_INTEGER`.
    #[must_use]
    pub fn verify_incoming_entries(
        &self,
        peer: &[u8],
        from_seq: u64,
        entries: &[Vec<u8>],
    ) -> Option<Vec<Vec<u8>>> {
        let end = u64::try_from(entries.len())
            .ok()
            .and_then(|len| from_seq.checked_add(len))?;
        if end > MAX_EXACT_INTEGER {
            return None;
        }
        let mut plaintexts = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            let seq = from_seq + 1 + index as u64;
            let pt = open_ledger_entry(&self.keys, peer, seq, entry)?;
            plaintexts.push(pt);
        }
        Some(plaintexts)
    }

    fn note_damaged(
        &mut self,
        log: &[u8],
        seq: u64,
        reason: &str,
        newly: &mut Vec<DamagedLedgerEntry>,
    ) {
        let hex = bytes_to_hex(log);
        let key = format!("{hex}:{seq}");
        if self.damaged_keys.contains(&key) {
            return;
        }
        self.damaged_keys.insert(key);
        let entry = DamagedLedgerEntry {
            log: hex,
            seq,
            reason: reason.to_owned(),
        };
        self.damaged.push(entry.clone());
        newly.push(entry);
    }

    /// Removes `(log_hex, seq)` from remembered damaged entries once repaired.
    pub fn clear_damaged(&mut self, log_hex: &str, seq: u64) {
        let key = format!("{log_hex}:{seq}");
        if self.damaged_keys.remove(&key) {
            self.damaged.retain(|e| !(e.log == log_hex && e.seq == seq));
        }
    }

    /// Decodes already-opened plaintexts received from a replicated `data-entries` frame, noting
    /// undecodable v1 entries once and returning any decoded `RevocationEntry` values.
    pub fn decode_replicated_plaintexts(
        &mut self,
        peer: &[u8],
        from_seq: u64,
        plaintexts: &[Vec<u8>],
    ) -> ReplicatedPlaintextsOutcome {
        let mut out = ReplicatedPlaintextsOutcome::default();
        for (index, pt) in plaintexts.iter().enumerate() {
            let seq = from_seq + 1 + index as u64;
            match decode_ledger_record(pt) {
                Ok(Some(LedgerRecord::Revoke { revocation, .. })) => {
                    out.revocations.push(revocation);
                }
                Ok(Some(LedgerRecord::Grant { .. }) | None) => {}
                Err(DecodeRecordError) => {
                    self.note_damaged(peer, seq, UNDECODABLE_REASON, &mut out.newly_damaged);
                }
            }
        }
        out
    }

    /// Scans held writer log entries (`Some(bytes)` per sequence starting from 1, `None` when
    /// missing), collecting readable records and noting any unreadable entries once.
    pub fn scan_held_logs(&mut self, held: &[HeldLogSlots]) -> ScanOutcome {
        let mut out = ScanOutcome::default();
        for (log, entries) in held {
            for (index, slot) in entries.iter().enumerate() {
                let seq = 1 + index as u64;
                let Some(sealed) = slot.as_deref() else {
                    self.note_damaged(log, seq, MISSING_ENTRY_REASON, &mut out.newly_damaged);
                    out.unreadable += 1;
                    continue;
                };
                let Some(plaintext) = open_ledger_entry(&self.keys, log, seq, sealed) else {
                    self.note_damaged(log, seq, UNOPENABLE_REASON, &mut out.newly_damaged);
                    out.unreadable += 1;
                    continue;
                };
                match decode_ledger_record(&plaintext) {
                    Ok(Some(record)) => out.records.push(record),
                    Ok(None) => {}
                    Err(DecodeRecordError) => {
                        self.note_damaged(log, seq, UNDECODABLE_REASON, &mut out.newly_damaged);
                        out.unreadable += 1;
                    }
                }
            }
        }
        out
    }

    /// Validates a fetched replacement candidate for `(log, seq)`: returns `Some(maybe_revocation)`
    /// iff `log` belongs to this account, `seq >= 1`, AES-GCM opens under `(log, seq)`, and the
    /// plaintext decodes cleanly (rejecting damaged `v = 1` schema payloads).
    #[must_use]
    pub fn verify_repair_candidate(
        &self,
        log: &[u8],
        seq: u64,
        candidate: &[u8],
    ) -> Option<Option<RevocationEntry>> {
        if seq == 0 || !self.owns_log(log) {
            return None;
        }
        let plaintext = open_ledger_entry(&self.keys, log, seq, candidate)?;
        let record = decode_ledger_record(&plaintext).ok()?;
        Some(record.and_then(|rec| rec.revocation().cloned()))
    }

    #[must_use]
    pub fn unreadable_entries(&self) -> &[DamagedLedgerEntry] {
        &self.damaged
    }
}

/// Sans-IO async mutex serialising reads and writes of ledger storage (`AsyncLedgerLock` contract).
#[async_trait]
pub trait AsyncLedgerLock: Send + Sync {
    async fn lock(&self) -> Result<Box<dyn Send + Sync>, String>;
}

/// Thread-safe entropy and stderr port required by [`AccountLedger`] so it satisfies `GrantLedger: Send + Sync`.
pub trait LedgerHost: Send + Sync {
    /// Fills `dest` with cryptographically strong random bytes.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error message on RNG failure.
    fn fill_random(&self, dest: &mut [u8]) -> Result<(), String>;

    fn log_stderr(&self, message: &str);
}

/// Wraps any `Host + Send` inside a mutex so it implements [`LedgerHost`].
#[derive(Debug)]
pub struct MutexLedgerHost<H>(pub Mutex<H>);

impl<H: Host + Send> LedgerHost for MutexLedgerHost<H> {
    fn fill_random(&self, dest: &mut [u8]) -> Result<(), String> {
        let guard = self
            .0
            .lock()
            .map_err(|_| LEDGER_LOCK_TIMEOUT_FALLBACK.to_owned())?;
        guard.fill_random(dest).map_err(|e| e.message)
    }

    fn log_stderr(&self, message: &str) {
        if let Ok(guard) = self.0.lock() {
            guard.log_stderr(message);
        }
    }
}

/// Pure sans-IO in-process FIFO async mutex (requires no async runtime).
#[derive(Debug, Default)]
pub struct InProcessLedgerLock {
    state: Arc<Mutex<InProcessLockState>>,
}

#[derive(Debug, Default)]
struct InProcessLockState {
    held: bool,
    waiters: VecDeque<Waker>,
}

struct InProcessLockGuard {
    state: Arc<Mutex<InProcessLockState>>,
}

impl Drop for InProcessLockGuard {
    fn drop(&mut self) {
        let next = if let Ok(mut guard) = self.state.lock() {
            guard.held = false;
            guard.waiters.pop_front()
        } else {
            None
        };
        if let Some(waker) = next {
            waker.wake();
        }
    }
}

struct InProcessLockFuture {
    state: Arc<Mutex<InProcessLockState>>,
}

impl Future for InProcessLockFuture {
    type Output = Result<Box<dyn Send + Sync>, String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut guard) = self.state.lock() else {
            return Poll::Ready(Err(LEDGER_LOCK_TIMEOUT_FALLBACK.to_owned()));
        };
        if !guard.held {
            guard.held = true;
            return Poll::Ready(Ok(Box::new(InProcessLockGuard {
                state: Arc::clone(&self.state),
            })));
        }
        guard.waiters.push_back(cx.waker().clone());
        Poll::Pending
    }
}

impl InProcessLedgerLock {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl AsyncLedgerLock for InProcessLedgerLock {
    async fn lock(&self) -> Result<Box<dyn Send + Sync>, String> {
        InProcessLockFuture {
            state: Arc::clone(&self.state),
        }
        .await
    }
}

/// Error returned by [`AccountLedger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountLedgerError(pub String);

impl std::fmt::Display for AccountLedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AccountLedgerError {}

impl From<CoreError> for AccountLedgerError {
    fn from(err: CoreError) -> Self {
        Self(err.to_string())
    }
}

impl From<IdentityError> for AccountLedgerError {
    fn from(err: IdentityError) -> Self {
        Self(err.message)
    }
}

/// Checked outstanding grants result including gap count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerOutstandingResult {
    pub grants: Vec<(Vec<u8>, i64)>,
    pub unreadable: usize,
}

/// Revocations stored in the readable portion of the ledger together with the unreadable count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerRevocationsResult {
    pub entries: Vec<RevocationEntry>,
    pub unreadable: usize,
}

/// Diagnostic summary returned by [`AccountLedger::check`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerCheckReport {
    pub logs_checked: usize,
    pub entries_checked: usize,
    pub damaged: Vec<DamagedLedgerEntry>,
}

/// Peer request transport abstraction used by [`AccountLedger::repair`].
#[async_trait]
pub trait LedgerRepairPeer: Send + Sync {
    async fn request_data(
        &self,
        peer_hex: &str,
        frame: &DataRequestFrame,
    ) -> Result<Option<DataEntriesFrame>, String>;
}

/// Summary returned by [`AccountLedger::repair`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerRepairReport {
    pub repaired: Vec<DamagedLedgerEntry>,
    pub unrepairable: Vec<DamagedLedgerEntry>,
    pub peer_errors: Vec<(String, String)>,
}

/// Callback notified when an unreadable entry is discovered.
pub type DamagedEntryCallback = Arc<dyn Fn(&DamagedLedgerEntry) + Send + Sync>;
/// Listener notified when a revocation arrives through replication or repair.
pub type ReplicatedRevocationListener = Arc<dyn Fn(&RevocationEntry) + Send + Sync>;

/// Native async account grant ledger implementing [`GrantLedger`], replication handlers, and
/// library-level [`AccountLedger::check`] + [`AccountLedger::repair`].
pub struct AccountLedger {
    core: Mutex<AccountLedgerCore>,
    storage: Arc<dyn KeyValueStorage>,
    lock: Arc<dyn AsyncLedgerLock>,
    clock: Arc<dyn Clock>,
    host: Arc<dyn LedgerHost>,
    on_damaged_entry: DamagedEntryCallback,
    listeners: Mutex<Vec<(u64, ReplicatedRevocationListener)>>,
    next_listener_id: Mutex<u64>,
}

impl AccountLedger {
    /// Constructs a new [`AccountLedger`] from the account key, writer nonce, storage, lock, clock, and RNG host.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] if `account_private_key_pem` or `writer_nonce` is invalid.
    pub fn new(
        account_private_key_pem: &str,
        writer_nonce: &[u8],
        storage: Arc<dyn KeyValueStorage>,
        lock: Arc<dyn AsyncLedgerLock>,
        clock: Arc<dyn Clock>,
        host: Arc<dyn LedgerHost>,
        on_damaged_entry: Option<DamagedEntryCallback>,
    ) -> Result<Self, AccountLedgerError> {
        let core = AccountLedgerCore::from_pem(account_private_key_pem, writer_nonce)
            .map_err(AccountLedgerError)?;
        let host_for_default = Arc::clone(&host);
        let default_callback: DamagedEntryCallback = Arc::new(move |entry: &DamagedLedgerEntry| {
            host_for_default.log_stderr(&format!("agent-comms: {}", entry.message()));
        });
        Ok(Self {
            core: Mutex::new(core),
            storage,
            lock,
            clock,
            host,
            on_damaged_entry: on_damaged_entry.unwrap_or(default_callback),
            listeners: Mutex::new(Vec::new()),
            next_listener_id: Mutex::new(1),
        })
    }

    /// This machine's own writer log ID.
    #[must_use]
    pub fn writer_log(&self) -> DeviceId {
        let guard = self
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard.writer_log()
    }

    /// Returns whether `peer` names one of this account's writer logs.
    #[must_use]
    pub fn owns_log(&self, peer: &DeviceId) -> bool {
        let guard = self
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.owns_log(&peer.0)
    }

    /// Registers a listener for revocation entries brought in by replicated or repaired logs.
    /// Returns an ID that can be passed to [`Self::remove_revocation_listener`].
    pub fn on_replicated_revocation(&self, listener: ReplicatedRevocationListener) -> u64 {
        let id = {
            let mut next = self
                .next_listener_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = *next;
            *next += 1;
            id
        };
        if let Ok(mut listeners) = self.listeners.lock() {
            listeners.push((id, listener));
        }
        id
    }

    pub fn remove_revocation_listener(&self, id: u64) {
        if let Ok(mut listeners) = self.listeners.lock() {
            listeners.retain(|(entry_id, _)| *entry_id != id);
        }
    }

    fn emit_revocation(&self, entry: &RevocationEntry) {
        let snapshot: Vec<ReplicatedRevocationListener> = self
            .listeners
            .lock()
            .map(|guard| guard.iter().map(|(_, cb)| Arc::clone(cb)).collect())
            .unwrap_or_default();
        for cb in snapshot {
            cb(entry);
        }
    }

    fn emit_damaged(&self, entries: &[DamagedLedgerEntry]) {
        for entry in entries {
            (self.on_damaged_entry)(entry);
        }
    }

    async fn held_logs(&self) -> Result<Vec<DeviceId>, AccountLedgerError> {
        let keys = self.storage.keys("data/").await?;
        let guard = self
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut logs: Vec<DeviceId> = keys
            .iter()
            .filter_map(|k| guard.parse_held_log_key(k))
            .collect();
        logs.sort_by_key(|a| a.0);
        Ok(logs)
    }

    async fn read_log_slots(
        &self,
        log: &DeviceId,
    ) -> Result<Vec<Option<Vec<u8>>>, AccountLedgerError> {
        let head = head_seq_for(self.storage.as_ref(), log).await?;
        let mut slots = Vec::with_capacity(usize::try_from(head).unwrap_or(0));
        for seq in 1..=head {
            slots.push(self.storage.get(&data_sync_entry_key(log, seq)).await?);
        }
        Ok(slots)
    }

    async fn append_records(&self, records: &[LedgerRecord]) -> Result<(), AccountLedgerError> {
        let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
        let writer_log = self.writer_log();
        let head = head_seq_for(self.storage.as_ref(), &writer_log).await?;
        let sealed = {
            let core = self
                .core
                .lock()
                .map_err(|_| AccountLedgerError("ledger state poisoned".to_owned()))?;
            core.seal_append_records_with_rng(head, records, |iv| self.host.fill_random(iv))
                .map_err(AccountLedgerError)?
        };
        let frame = DataEntriesFrame {
            peer: writer_log,
            from_seq: head,
            entries: sealed,
        };
        let _ = handle_data_entries(self.storage.as_ref(), &frame).await?;
        Ok(())
    }

    /// Records a batch of pre-ledger migrated grants in a single append.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] if storage, lock, or sealing fails.
    pub async fn record_grants(
        &self,
        grants: &[(GrantKind, String, Vec<u8>)],
    ) -> Result<(), AccountLedgerError> {
        let at = self.clock.now_unix_ms() as i64;
        let records: Vec<LedgerRecord> = grants
            .iter()
            .map(|(kind, subject, token_id)| LedgerRecord::Grant {
                kind: *kind,
                subject: subject.clone(),
                token_id: token_id.clone(),
                at,
            })
            .collect();
        self.append_records(&records).await
    }

    /// Reads all held logs and decodes readable records, noting any damaged entries.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on storage or lock failure.
    pub async fn read_all_records(&self) -> Result<(Vec<LedgerRecord>, usize), AccountLedgerError> {
        let held = {
            let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
            let logs = self.held_logs().await?;
            let mut out = Vec::with_capacity(logs.len());
            for log in logs {
                let slots = self.read_log_slots(&log).await?;
                out.push((log.0.to_vec(), slots));
            }
            out
        };
        let scan = {
            let mut core = self
                .core
                .lock()
                .map_err(|_| AccountLedgerError("ledger state poisoned".to_owned()))?;
            core.scan_held_logs(&held)
        };
        self.emit_damaged(&scan.newly_damaged);
        Ok((scan.records, scan.unreadable))
    }

    /// Returns outstanding grants of `(kind, subject)` together with their creation timestamps.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on storage or lock failure.
    pub async fn outstanding_grants_with_timestamps(
        &self,
        kind: GrantKind,
        subject: &str,
    ) -> Result<LedgerOutstandingResult, AccountLedgerError> {
        let (records, unreadable) = self.read_all_records().await?;
        Ok(LedgerOutstandingResult {
            grants: fold_outstanding_grants(&records, kind, subject),
            unreadable,
        })
    }

    /// Returns every readable revocation entry stored in the ledger together with the unreadable count.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on storage or lock failure.
    pub async fn revocations(&self) -> Result<LedgerRevocationsResult, AccountLedgerError> {
        let (records, unreadable) = self.read_all_records().await?;
        Ok(LedgerRevocationsResult {
            entries: extract_revocations(&records),
            unreadable,
        })
    }

    /// Every entry a read or check has found unreadable so far.
    #[must_use]
    pub fn unreadable_entries(&self) -> Vec<DamagedLedgerEntry> {
        self.core
            .lock()
            .map(|guard| guard.unreadable_entries().to_vec())
            .unwrap_or_default()
    }

    /// Emits `data-have` frames for every account writer log held in storage.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on storage or lock failure.
    pub async fn announcements(&self) -> Result<Vec<DataHaveFrame>, AccountLedgerError> {
        let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
        let logs = self.held_logs().await?;
        let mut frames = Vec::with_capacity(logs.len());
        for log in logs {
            let head_seq = head_seq_for(self.storage.as_ref(), &log).await?;
            frames.push(DataHaveFrame {
                peer: log,
                head_seq,
            });
        }
        Ok(frames)
    }

    /// Handles an incoming `data-have`, `data-request`, or `data-entries` frame for an account log.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on storage or lock failure.
    pub async fn handle_data_frame(
        &self,
        frame: &Frame,
    ) -> Result<Option<Frame>, AccountLedgerError> {
        match frame {
            Frame::DataHave(have) => {
                let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
                let req = handle_data_have(self.storage.as_ref(), have).await?;
                Ok(req.map(Frame::DataRequest))
            }
            Frame::DataRequest(req) => {
                let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
                let entries =
                    handle_data_request(self.storage.as_ref(), req, DATA_ENTRIES_RESPONSE_LIMIT)
                        .await?;
                Ok(entries.map(Frame::DataEntries))
            }
            Frame::DataEntries(entries) => {
                let plaintexts = {
                    let core = self
                        .core
                        .lock()
                        .map_err(|_| AccountLedgerError("ledger state poisoned".to_owned()))?;
                    core.verify_incoming_entries(
                        &entries.peer.0,
                        entries.from_seq,
                        &entries.entries,
                    )
                };
                let Some(plaintexts) = plaintexts else {
                    return Ok(None);
                };
                let outcome = {
                    let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
                    handle_data_entries(self.storage.as_ref(), entries).await?
                };
                if outcome != wire_mesh_kernel::domain::data_sync::DataEntriesOutcome::Applied {
                    return Ok(None);
                }
                let decoded = {
                    let mut core = self
                        .core
                        .lock()
                        .map_err(|_| AccountLedgerError("ledger state poisoned".to_owned()))?;
                    core.decode_replicated_plaintexts(
                        &entries.peer.0,
                        entries.from_seq,
                        &plaintexts,
                    )
                };
                self.emit_damaged(&decoded.newly_damaged);
                for revocation in &decoded.revocations {
                    self.emit_revocation(revocation);
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Scans every held account writer log (`1..=head`) and lists every missing or unreadable entry.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on storage or lock failure.
    pub async fn check(&self) -> Result<LedgerCheckReport, AccountLedgerError> {
        let held = {
            let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
            let logs = self.held_logs().await?;
            let mut out = Vec::with_capacity(logs.len());
            for log in logs {
                let slots = self.read_log_slots(&log).await?;
                out.push((log.0.to_vec(), slots));
            }
            out
        };
        let entries_checked: usize = held.iter().map(|(_, slots)| slots.len()).sum();
        let logs_checked = held.len();
        let mut damaged_in_scan = Vec::new();
        let newly_damaged = {
            let mut core = self
                .core
                .lock()
                .map_err(|_| AccountLedgerError("ledger state poisoned".to_owned()))?;
            let mut newly = Vec::new();
            for (log_bytes, slots) in &held {
                let hex = bytes_to_hex(log_bytes);
                for (idx, slot) in slots.iter().enumerate() {
                    let seq = 1 + idx as u64;
                    let reason = match slot.as_deref() {
                        None => Some(MISSING_ENTRY_REASON),
                        Some(sealed) => {
                            if let Some(pt) = open_ledger_entry(core.keys(), log_bytes, seq, sealed)
                            {
                                match decode_ledger_record(&pt) {
                                    Ok(_) => None,
                                    Err(DecodeRecordError) => Some(UNDECODABLE_REASON),
                                }
                            } else {
                                Some(UNOPENABLE_REASON)
                            }
                        }
                    };
                    if let Some(reason) = reason {
                        core.note_damaged(log_bytes, seq, reason, &mut newly);
                        damaged_in_scan.push(DamagedLedgerEntry {
                            log: hex.clone(),
                            seq,
                            reason: reason.to_owned(),
                        });
                    }
                }
            }
            newly
        };
        self.emit_damaged(&newly_damaged);
        damaged_in_scan.sort_by(|a, b| a.log.cmp(&b.log).then(a.seq.cmp(&b.seq)));
        Ok(LedgerCheckReport {
            logs_checked,
            entries_checked,
            damaged: damaged_in_scan,
        })
    }

    /// Replaces local entry `seq` of `log` iff `candidate` opens under this account key and decodes
    /// cleanly for that exact `(log, seq)`. Returns `true` if replaced.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on storage or lock failure.
    pub async fn repair_entry(
        &self,
        log: &DeviceId,
        seq: u64,
        candidate: &[u8],
    ) -> Result<bool, AccountLedgerError> {
        let maybe_rev = {
            let core = self
                .core
                .lock()
                .map_err(|_| AccountLedgerError("ledger state poisoned".to_owned()))?;
            core.verify_repair_candidate(&log.0, seq, candidate)
        };
        let Some(maybe_rev) = maybe_rev else {
            return Ok(false);
        };
        {
            let _guard = self.lock.lock().await.map_err(AccountLedgerError)?;
            let head = head_seq_for(self.storage.as_ref(), log).await?;
            if seq == 0 || seq > head {
                return Ok(false);
            }
            self.storage
                .set(&data_sync_entry_key(log, seq), candidate.to_vec())
                .await?;
        }
        {
            let mut core = self
                .core
                .lock()
                .map_err(|_| AccountLedgerError("ledger state poisoned".to_owned()))?;
            core.clear_damaged(&device_id_to_hex(log), seq);
        }
        if let Some(ref rev) = maybe_rev {
            self.emit_revocation(rev);
        }
        Ok(true)
    }

    /// Checks the ledger for damaged entries and requests each damaged entry from every connected
    /// account peer over `data-request`. Replaces local entries only when a fetched entry opens and
    /// decodes for that exact `(log, seq)`; reports entries no peer holds as `unrepairable`.
    ///
    /// # Errors
    ///
    /// Returns [`AccountLedgerError`] on local storage or lock failure.
    pub async fn repair<P: LedgerRepairPeer>(
        &self,
        connected_account_peers: &[String],
        peer_client: &P,
    ) -> Result<LedgerRepairReport, AccountLedgerError> {
        let check_report = self.check().await?;
        let mut report = LedgerRepairReport::default();

        for item in check_report.damaged {
            let Some(log_id) = device_id_from_hex(&item.log) else {
                report.unrepairable.push(item);
                continue;
            };
            let req = DataRequestFrame {
                peer: log_id,
                from_seq: item.seq.saturating_sub(1),
            };
            let mut fixed = false;
            for peer_hex in connected_account_peers {
                match peer_client.request_data(peer_hex, &req).await {
                    Ok(Some(entries_frame)) if entries_frame.peer == log_id => {
                        if let Some(candidate) = find_candidate_for_seq(&entries_frame, item.seq)
                            && self.repair_entry(&log_id, item.seq, candidate).await?
                        {
                            report.repaired.push(item.clone());
                            fixed = true;
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        report.peer_errors.push((peer_hex.clone(), err));
                    }
                }
            }
            if !fixed {
                report.unrepairable.push(item);
            }
        }
        Ok(report)
    }
}

fn find_candidate_for_seq(frame: &DataEntriesFrame, target_seq: u64) -> Option<&[u8]> {
    if target_seq <= frame.from_seq {
        return None;
    }
    let offset = usize::try_from(target_seq - frame.from_seq - 1).ok()?;
    frame.entries.get(offset).map(Vec::as_slice)
}

#[async_trait]
impl GrantLedger for AccountLedger {
    async fn record_grant(
        &self,
        kind: GrantKind,
        subject: &str,
        token_id: &[u8],
    ) -> Result<(), GrantLedgerError> {
        let at = self.clock.now_unix_ms() as i64;
        self.append_records(&[LedgerRecord::Grant {
            kind,
            subject: subject.to_owned(),
            token_id: token_id.to_vec(),
            at,
        }])
        .await
        .map_err(|e| GrantLedgerError(e.0))
    }

    async fn outstanding_grants_checked(
        &self,
        kind: GrantKind,
        subject: &str,
    ) -> Result<CheckedOutstandingGrants, GrantLedgerError> {
        let res = self
            .outstanding_grants_with_timestamps(kind, subject)
            .await
            .map_err(|e| GrantLedgerError(e.0))?;
        Ok(CheckedOutstandingGrants {
            grants: res
                .grants
                .into_iter()
                .map(|(token_id, _)| OutstandingGrant { token_id })
                .collect(),
            unreadable: res.unreadable,
        })
    }

    async fn record_revocation(
        &self,
        kind: GrantKind,
        subject: &str,
        token_id: &[u8],
        entry: &RevocationEntry,
    ) -> Result<(), GrantLedgerError> {
        let at = self.clock.now_unix_ms() as i64;
        self.append_records(&[LedgerRecord::Revoke {
            kind,
            subject: subject.to_owned(),
            token_id: token_id.to_vec(),
            at,
            revocation: entry.clone(),
        }])
        .await
        .map_err(|e| GrantLedgerError(e.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_ledger_crypto::generate_writer_nonce;
    use crate::host::MemoryHost;
    use crate::identity::generate_identity;
    use crate::wire_mesh_bridge::{FixedClock, block_on_ready};
    use wire_mesh_kernel::adapters::MemoryStorage;
    use wire_mesh_kernel::domain::mint::mint_revocation_entry;
    use wire_mesh_kernel::wire::tokens::{CoseSign1, CoseTokenHeaders};

    fn make_ledger(
        pem: &str,
        nonce: &[u8],
        host: Arc<dyn LedgerHost>,
        storage: Arc<MemoryStorage>,
    ) -> AccountLedger {
        AccountLedger::new(
            pem,
            nonce,
            storage,
            Arc::new(InProcessLedgerLock::new()),
            Arc::new(FixedClock(1000)),
            host,
            None,
        )
        .unwrap()
    }

    fn replicate(from: &AccountLedger, to: &AccountLedger) {
        block_on_ready(async {
            for have in from.announcements().await.unwrap() {
                let mut next = to
                    .handle_data_frame(&Frame::DataHave(have.clone()))
                    .await
                    .unwrap();
                while let Some(Frame::DataRequest(req)) = next {
                    let Some(entries) = from
                        .handle_data_frame(&Frame::DataRequest(req))
                        .await
                        .unwrap()
                    else {
                        break;
                    };
                    let _ = to.handle_data_frame(&entries).await.unwrap();
                    next = to
                        .handle_data_frame(&Frame::DataHave(have.clone()))
                        .await
                        .unwrap();
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn encodes_revocation_record_byte_identical_to_cbor2_cde() {
        let record = LedgerRecord::Revoke {
            kind: GrantKind::Device,
            subject: "aa".to_owned(),
            token_id: vec![1, 2],
            at: 1000,
            revocation: RevocationEntry(CoseSign1 {
                protected: vec![0xa0],
                unprotected: CoseTokenHeaders::new(),
                payload: Some(vec![3]),
                signature: vec![4],
            }),
        };
        let encoded = encode_ledger_record(&record);
        assert_eq!(
            bytes_to_hex(&encoded),
            "a76176016261741903e8626f70667265766f6b65646b696e6466646576696365677375626a65637462616167746f6b656e49644201026a7265766f636174696f6e8441a0a041034104"
        );
        assert_eq!(decode_ledger_record(&encoded), Ok(Some(record)));
    }

    #[test]
    fn silently_ignores_future_version_and_rejects_broken_v1_schema() {
        // { "v": 2, "extra": "future" }
        let mut future_bytes = Vec::new();
        {
            let mut enc = Encoder::new(&mut future_bytes);
            let _ = enc.map(2);
            let _ = enc.str("v").and_then(|e| e.u64(2));
            let _ = enc.str("extra").and_then(|e| e.str("future"));
        }
        assert_eq!(decode_ledger_record(&future_bytes), Ok(None));

        // { "v": 1, "op": "grant" } (missing fields)
        let mut bad_v1 = Vec::new();
        {
            let mut enc = Encoder::new(&mut bad_v1);
            let _ = enc.map(2);
            let _ = enc.str("v").and_then(|e| e.u64(1));
            let _ = enc.str("op").and_then(|e| e.str("grant"));
        }
        assert_eq!(decode_ledger_record(&bad_v1), Err(DecodeRecordError));
    }

    use std::sync::atomic::{AtomicU64, Ordering};

    struct CounterHost(AtomicU64);
    impl LedgerHost for CounterHost {
        fn fill_random(&self, dest: &mut [u8]) -> Result<(), String> {
            for b in dest {
                *b = (self.0.fetch_add(1, Ordering::Relaxed) & 0xff) as u8;
            }
            Ok(())
        }
        fn log_stderr(&self, _message: &str) {}
    }

    #[test]
    fn grant_ledger_replicates_revokes_and_skips_forged_frames() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let account = generate_identity(&host).unwrap();
        let wm_account = account.to_wire_mesh_identity().unwrap();
        let nonce_a = generate_writer_nonce(&host).unwrap();
        let nonce_b = generate_writer_nonce(&host).unwrap();
        let other = generate_identity(&host).unwrap();
        let ledger_host: Arc<dyn LedgerHost> = Arc::new(CounterHost(AtomicU64::new(1)));
        let first = make_ledger(
            &account.private_key,
            &nonce_a,
            Arc::clone(&ledger_host),
            Arc::new(MemoryStorage::new()),
        );
        let second = make_ledger(
            &account.private_key,
            &nonce_b,
            Arc::clone(&ledger_host),
            Arc::new(MemoryStorage::new()),
        );
        let token_id = vec![0x42; 16];

        block_on_ready(first.record_grant(GrantKind::Device, "device-a", &token_id))
            .unwrap()
            .unwrap();
        replicate(&first, &second);
        let checked =
            block_on_ready(second.outstanding_grants_checked(GrantKind::Device, "device-a"))
                .unwrap()
                .unwrap();
        assert_eq!(checked.grants.len(), 1);
        assert_eq!(checked.grants[0].token_id, token_id);

        let rev = block_on_ready(mint_revocation_entry(&wm_account, token_id.clone(), 1000))
            .unwrap()
            .unwrap();
        let learned = Arc::new(Mutex::new(Vec::<RevocationEntry>::new()));
        let learned_cb = Arc::clone(&learned);
        first.on_replicated_revocation(Arc::new(move |entry| {
            learned_cb.lock().unwrap().push(entry.clone());
        }));
        block_on_ready(second.record_revocation(GrantKind::Device, "device-a", &token_id, &rev))
            .unwrap()
            .unwrap();
        replicate(&second, &first);

        let after = block_on_ready(first.outstanding_grants_checked(GrantKind::Device, "device-a"))
            .unwrap()
            .unwrap();
        assert!(after.grants.is_empty());
        assert_eq!(learned.lock().unwrap().as_slice(), &[rev]);

        // Forged entry sealed under another key is dropped cleanly.
        let other_keys = derive_account_ledger_keys(&other.private_key).unwrap();
        let own_keys = derive_account_ledger_keys(&account.private_key).unwrap();
        let forged_log = writer_log_id(&own_keys, &[9; 16]).unwrap();
        let forged = seal_ledger_entry(&host, &other_keys, &forged_log.0, 1, b"x").unwrap();
        let before_count = block_on_ready(first.announcements())
            .unwrap()
            .unwrap()
            .len();
        block_on_ready(
            first.handle_data_frame(&Frame::DataEntries(DataEntriesFrame {
                peer: forged_log,
                from_seq: 0,
                entries: vec![forged],
            })),
        )
        .unwrap()
        .unwrap();
        assert!(first.owns_log(&forged_log));
        assert_eq!(
            block_on_ready(first.announcements())
                .unwrap()
                .unwrap()
                .len(),
            before_count
        );
    }

    #[test]
    fn check_and_repair_replaces_damaged_entries_from_healthy_peer_only_when_valid() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let account = generate_identity(&host).unwrap();
        let nonce_a = generate_writer_nonce(&host).unwrap();
        let nonce_b = generate_writer_nonce(&host).unwrap();
        let ledger_host: Arc<dyn LedgerHost> = Arc::new(CounterHost(AtomicU64::new(100)));
        let storage_a = Arc::new(MemoryStorage::new());
        let storage_b = Arc::new(MemoryStorage::new());
        let ledger_a = make_ledger(
            &account.private_key,
            &nonce_a,
            Arc::clone(&ledger_host),
            Arc::clone(&storage_a),
        );
        let ledger_b = make_ledger(
            &account.private_key,
            &nonce_b,
            ledger_host,
            Arc::clone(&storage_b),
        );

        block_on_ready(ledger_a.record_grant(GrantKind::Device, "dev-1", b"t1"))
            .unwrap()
            .unwrap();
        block_on_ready(ledger_a.record_grant(GrantKind::Device, "dev-2", b"t2"))
            .unwrap()
            .unwrap();
        replicate(&ledger_a, &ledger_b);

        let log_a = ledger_a.writer_log();
        let good_entry_2 = block_on_ready(storage_a.get(&data_sync_entry_key(&log_a, 2)))
            .unwrap()
            .unwrap()
            .unwrap();
        // Corrupt entry 1 and entry 2 on B.
        block_on_ready(storage_b.set(&data_sync_entry_key(&log_a, 1), b"corrupt-1".to_vec()))
            .unwrap()
            .unwrap();
        block_on_ready(storage_b.set(&data_sync_entry_key(&log_a, 2), b"corrupt-2".to_vec()))
            .unwrap()
            .unwrap();

        let checked = block_on_ready(ledger_b.check()).unwrap().unwrap();
        assert_eq!(checked.entries_checked, 2);
        assert_eq!(checked.damaged.len(), 2);

        // Peer "forger" supplies bogus bytes; peer "peer-a" supplies valid entry 2 only when seq=2.
        struct SelectivePeer {
            log: DeviceId,
            good_seq2: Vec<u8>,
        }
        #[async_trait]
        impl LedgerRepairPeer for SelectivePeer {
            async fn request_data(
                &self,
                peer_hex: &str,
                frame: &DataRequestFrame,
            ) -> Result<Option<DataEntriesFrame>, String> {
                if peer_hex == "forger" {
                    return Ok(Some(DataEntriesFrame {
                        peer: self.log,
                        from_seq: frame.from_seq,
                        entries: vec![b"not-valid".to_vec()],
                    }));
                }
                if peer_hex == "peer-a" && frame.from_seq == 1 {
                    return Ok(Some(DataEntriesFrame {
                        peer: self.log,
                        from_seq: 1,
                        entries: vec![self.good_seq2.clone()],
                    }));
                }
                Ok(None)
            }
        }

        let peer = SelectivePeer {
            log: log_a,
            good_seq2: good_entry_2,
        };
        let peers = vec!["forger".to_owned(), "peer-a".to_owned()];
        let repaired = block_on_ready(ledger_b.repair(&peers, &peer))
            .unwrap()
            .unwrap();
        assert_eq!(repaired.repaired.len(), 1);
        assert_eq!(repaired.repaired[0].seq, 2);
        assert_eq!(repaired.unrepairable.len(), 1);
        assert_eq!(repaired.unrepairable[0].seq, 1);

        let dev2 = block_on_ready(ledger_b.outstanding_grants_checked(GrantKind::Device, "dev-2"))
            .unwrap()
            .unwrap();
        assert_eq!(dev2.grants.len(), 1);
        assert_eq!(dev2.unreadable, 1);
    }
}
