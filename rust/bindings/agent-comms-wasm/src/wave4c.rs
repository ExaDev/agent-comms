//! Wasm bindings for Wave 4C (`#509`, `#510`): account ledger crypto & replication state,
//! account ledger path resolution, gap detection, data-frame connection routing, capability asks,
//! DM grant actions, and account join.

use std::cell::RefCell;
use std::collections::HashMap;

use agent_comms_core::account_bundle::{AccountContents, AccountInviteSecret};
use agent_comms_core::account_join::{
    ACCOUNT_JOIN_CAPABILITY_VERB, ACCOUNT_JOIN_VERB, AccountInviteTable, BeginRedeemStep,
    JOIN_ROUTE_RETRY_MS, JOIN_ROUTE_WAIT_MS, NO_ROUTE_CODES, ParamField,
    extract_sealed_invite_reply, should_retry_join_route, validate_invite_ttl, validate_join_label,
};
use agent_comms_core::account_ledger::{
    AccountLedgerCore, DamagedLedgerEntry, HeldLogSlots, LedgerRecord, UNDECODABLE_REASON,
    extract_revocations, fold_outstanding_grants, format_damaged_entry_message,
    format_unreadable_revocations_message, format_unverified_revocation_message,
};
use agent_comms_core::account_ledger_crypto::{
    AccountLedgerKeys, LEDGER_KEY_BYTES, WRITER_LOG_ID_BYTES, WRITER_NONCE_BYTES,
    derive_account_ledger_keys, generate_writer_nonce, is_writer_log_id, open_ledger_entry,
    seal_ledger_entry, writer_log_id,
};
use agent_comms_core::account_ledger_store::{account_ledger_dir, account_ledger_lock_file};
use agent_comms_core::capability_ask::{
    AcceptCapabilityOptions, CapabilityAskState, CapabilityDecisionPlan,
};
use agent_comms_core::data_frame_routing::{
    DATA_ENTRIES_RESPONSE_LIMIT, DataConnectionRegistry, DirectRouteDecision, RequestRoute,
    decide_direct_data_route, decide_relayed_data_route, ledger_offer_round_reached,
    no_live_connection_error, plan_request_from,
};
use agent_comms_core::dm_grant_actions::{
    DmActionResult, PRINCIPAL_DELEGATION_DEPTH, dm_admit_delegation_depth, format_dm_admit_result,
    format_dm_revoke_result, format_dm_use_grant_result, grants_unavailable, parse_dm_use_grant,
};
use agent_comms_core::grant_ledger::GrantKind;
use agent_comms_core::ledger_gaps::{
    LEDGER_REPORT_REPEAT_ROUNDS, LEDGER_STALL_ROUNDS, LedgerGapTrackerState,
    MAX_ANNOUNCED_HEAD_DISTANCE, MAX_TRACKED_LEDGER_LOGS,
};
use agent_comms_core::user_identity::UserIdentityOptions;
use agent_comms_core::wire_mesh_bridge::token_data_from_cose_sign1;
use agent_comms_types::DeliveryEvent;
use js_sys::{Array, Function, Object, Uint8Array};
use wasm_bindgen::prelude::*;
use wire_mesh_kernel::wire::management::RevocationEntry;

use crate::wave2a::{
    JsHost, capability_token_to_js, err_comms, err_host, err_msg, ok_js, parse_capability_token_js,
    prop_get, prop_set, require_host,
};
use crate::wave3a::{js_to_cose_token, to_js_err};
use crate::wave4b::{require_array, u64_from_js_int};

// ─── Shared Helpers ──────────────────────────────────────────────────────────

fn ledger_keys_from_slices(
    entry_key: &[u8],
    writer_key: &[u8],
) -> Result<AccountLedgerKeys, String> {
    let entry: [u8; LEDGER_KEY_BYTES] = entry_key
        .try_into()
        .map_err(|_| format!("entryKey must be {LEDGER_KEY_BYTES} bytes"))?;
    let writer: [u8; LEDGER_KEY_BYTES] = writer_key
        .try_into()
        .map_err(|_| format!("writerKey must be {LEDGER_KEY_BYTES} bytes"))?;
    Ok(AccountLedgerKeys::from_raw_keys(entry, writer))
}

fn parse_grant_kind(kind: &str) -> Result<GrantKind, String> {
    match kind {
        "device" => Ok(GrantKind::Device),
        "dm" => Ok(GrantKind::Dm),
        other => Err(format!("invalid grant kind {other:?}")),
    }
}

fn damaged_entry_to_js(entry: &DamagedLedgerEntry) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "log", &JsValue::from_str(&entry.log));
    prop_set(&obj, "seq", &JsValue::from_f64(entry.seq as f64));
    prop_set(&obj, "reason", &JsValue::from_str(&entry.reason));
    prop_set(&obj, "message", &JsValue::from_str(&entry.message()));
    obj.into()
}

fn revocation_entry_to_js(entry: &RevocationEntry) -> JsValue {
    let data = token_data_from_cose_sign1(&entry.0);
    capability_token_to_js(&data)
}

fn dm_result_to_js(res: &DmActionResult) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "content", &JsValue::from_str(&res.content));
    prop_set(&obj, "isError", &JsValue::from_bool(res.is_error));
    obj.into()
}

fn parse_user_identity_opts(val: &JsValue) -> Result<Option<UserIdentityOptions>, String> {
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    let dir_val = prop_get(val, "dir").map_err(|_| "failed to read options.dir".to_owned())?;
    let dir = if dir_val.is_undefined() || dir_val.is_null() {
        None
    } else if let Some(s) = dir_val.as_string() {
        Some(s)
    } else {
        return Err("userIdentityOptions.dir must be a string".to_owned());
    };
    Ok(Some(UserIdentityOptions { dir }))
}

fn delivery_event_to_js(ev: &DeliveryEvent) -> JsValue {
    let obj = Object::new();
    if let DeliveryEvent::CapabilityRequest {
        request_id,
        capability,
        scope_kind,
        scope_path,
        requester_device,
    } = ev
    {
        prop_set(&obj, "type", &JsValue::from_str("capability_request"));
        prop_set(&obj, "requestId", &JsValue::from_str(request_id));
        prop_set(&obj, "capability", &JsValue::from_str(capability));
        prop_set(&obj, "scopeKind", &JsValue::from_str(scope_kind));
        if let Some(path) = scope_path {
            prop_set(&obj, "scopePath", &JsValue::from_str(path));
        }
        prop_set(
            &obj,
            "requesterDevice",
            &JsValue::from_str(requester_device),
        );
    }
    obj.into()
}

fn read_param_field(obj: &JsValue, key: &str) -> Result<ParamField, JsValue> {
    let val = prop_get(obj, key)?;
    if val.is_undefined() {
        Ok(ParamField::Absent)
    } else if let Some(s) = val.as_string() {
        Ok(ParamField::Text(s))
    } else {
        Ok(ParamField::InvalidType)
    }
}

// ─── Constants Bundle ────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = wave4cConstants)]
pub fn wasm_wave4c_constants() -> JsValue {
    let obj = Object::new();
    prop_set(
        &obj,
        "WRITER_LOG_ID_BYTES",
        &JsValue::from_f64(WRITER_LOG_ID_BYTES as f64),
    );
    prop_set(
        &obj,
        "WRITER_NONCE_BYTES",
        &JsValue::from_f64(WRITER_NONCE_BYTES as f64),
    );
    prop_set(
        &obj,
        "UNDECODABLE_REASON",
        &JsValue::from_str(UNDECODABLE_REASON),
    );
    prop_set(
        &obj,
        "LEDGER_STALL_ROUNDS",
        &JsValue::from_f64(LEDGER_STALL_ROUNDS as f64),
    );
    prop_set(
        &obj,
        "LEDGER_REPORT_REPEAT_ROUNDS",
        &JsValue::from_f64(LEDGER_REPORT_REPEAT_ROUNDS as f64),
    );
    prop_set(
        &obj,
        "MAX_TRACKED_LEDGER_LOGS",
        &JsValue::from_f64(MAX_TRACKED_LEDGER_LOGS as f64),
    );
    prop_set(
        &obj,
        "MAX_ANNOUNCED_HEAD_DISTANCE",
        &JsValue::from_f64(MAX_ANNOUNCED_HEAD_DISTANCE as f64),
    );
    prop_set(
        &obj,
        "DATA_ENTRIES_RESPONSE_LIMIT",
        &JsValue::from_f64(DATA_ENTRIES_RESPONSE_LIMIT as f64),
    );
    prop_set(
        &obj,
        "PRINCIPAL_DELEGATION_DEPTH",
        &JsValue::from_f64(PRINCIPAL_DELEGATION_DEPTH as f64),
    );
    prop_set(
        &obj,
        "ACCOUNT_JOIN_VERB",
        &JsValue::from_str(ACCOUNT_JOIN_VERB),
    );
    prop_set(
        &obj,
        "ACCOUNT_JOIN_CAPABILITY_VERB",
        &JsValue::from_str(ACCOUNT_JOIN_CAPABILITY_VERB),
    );
    let codes = Array::new();
    for code in NO_ROUTE_CODES {
        codes.push(&JsValue::from_str(code));
    }
    prop_set(&obj, "NO_ROUTE_CODES", &codes.into());
    prop_set(
        &obj,
        "JOIN_ROUTE_WAIT_MS",
        &JsValue::from_f64(JOIN_ROUTE_WAIT_MS as f64),
    );
    prop_set(
        &obj,
        "JOIN_ROUTE_RETRY_MS",
        &JsValue::from_f64(JOIN_ROUTE_RETRY_MS as f64),
    );
    obj.into()
}

// ─── account_ledger_crypto (#509) ────────────────────────────────────────────

#[wasm_bindgen(js_name = deriveAccountLedgerKeys)]
pub fn wasm_derive_account_ledger_keys(account_private_key_pem: &str) -> JsValue {
    match derive_account_ledger_keys(account_private_key_pem) {
        Ok(keys) => {
            let obj = Object::new();
            prop_set(
                &obj,
                "entryKey",
                &Uint8Array::from(keys.entry_key().as_slice()).into(),
            );
            prop_set(
                &obj,
                "writerKey",
                &Uint8Array::from(keys.writer_key().as_slice()).into(),
            );
            ok_js(&obj.into())
        }
        Err(e) => err_msg(&e.message),
    }
}

#[wasm_bindgen(js_name = generateLedgerWriterNonce)]
pub fn wasm_generate_ledger_writer_nonce(host_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match generate_writer_nonce(&host) {
        Ok(nonce) => Ok(ok_js(&Uint8Array::from(nonce.as_slice()).into())),
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = writerLogId)]
pub fn wasm_writer_log_id(entry_key: &[u8], writer_key: &[u8], nonce: &[u8]) -> JsValue {
    let keys = match ledger_keys_from_slices(entry_key, writer_key) {
        Ok(k) => k,
        Err(m) => return err_msg(&m),
    };
    match writer_log_id(&keys, nonce) {
        Ok(id) => ok_js(&Uint8Array::from(id.0.as_slice()).into()),
        Err(m) => err_msg(&m),
    }
}

#[wasm_bindgen(js_name = isWriterLogId)]
#[must_use]
pub fn wasm_is_writer_log_id(entry_key: &[u8], writer_key: &[u8], log_id: &[u8]) -> bool {
    let Ok(keys) = ledger_keys_from_slices(entry_key, writer_key) else {
        return false;
    };
    is_writer_log_id(&keys, log_id)
}

#[wasm_bindgen(js_name = sealLedgerEntry)]
pub fn wasm_seal_ledger_entry(
    host_js: &JsValue,
    entry_key: &[u8],
    writer_key: &[u8],
    log_id: &[u8],
    seq: f64,
    plaintext: &[u8],
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let keys = match ledger_keys_from_slices(entry_key, writer_key) {
        Ok(k) => k,
        Err(m) => return Ok(err_msg(&m)),
    };
    let seq_u64 = u64_from_js_int(&JsValue::from_f64(seq), "seq")?;
    match seal_ledger_entry(&host, &keys, log_id, seq_u64, plaintext) {
        Ok(sealed) => Ok(ok_js(&Uint8Array::from(sealed.as_slice()).into())),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = openLedgerEntry)]
pub fn wasm_open_ledger_entry(
    entry_key: &[u8],
    writer_key: &[u8],
    log_id: &[u8],
    seq: f64,
    sealed: &[u8],
) -> Result<JsValue, JsValue> {
    let Ok(keys) = ledger_keys_from_slices(entry_key, writer_key) else {
        return Ok(JsValue::UNDEFINED);
    };
    let seq_u64 = u64_from_js_int(&JsValue::from_f64(seq), "seq")?;
    Ok(
        open_ledger_entry(&keys, log_id, seq_u64, sealed).map_or(JsValue::UNDEFINED, |pt| {
            Uint8Array::from(pt.as_slice()).into()
        }),
    )
}

// ─── account_ledger (#509) ───────────────────────────────────────────────────

#[wasm_bindgen(js_name = formatDamagedEntryMessage)]
#[must_use]
pub fn wasm_format_damaged_entry_message(log: &str, seq: f64, reason: &str) -> String {
    let seq_u64 = if seq.is_finite() && seq >= 0.0 {
        seq.trunc() as u64
    } else {
        0
    };
    format_damaged_entry_message(log, seq_u64, reason)
}

#[wasm_bindgen(js_name = formatUnreadableRevocationsMessage)]
#[must_use]
pub fn wasm_format_unreadable_revocations_message(unreadable: usize) -> String {
    format_unreadable_revocations_message(unreadable)
}

#[wasm_bindgen(js_name = formatUnverifiedRevocationMessage)]
#[must_use]
pub fn wasm_format_unverified_revocation_message(reason: &str) -> String {
    format_unverified_revocation_message(reason)
}

#[wasm_bindgen]
pub struct WasmAccountLedgerState {
    inner: RefCell<AccountLedgerCore>,
}

fn parse_held_log_slots(held_js: &JsValue) -> Result<Vec<HeldLogSlots>, JsValue> {
    let arr = require_array(held_js, "heldLogs")?;
    let mut held = Vec::with_capacity(arr.length() as usize);
    for item in arr.iter() {
        let log_val = prop_get(&item, "log")?;
        if !log_val.is_instance_of::<Uint8Array>() {
            return Err(to_js_err("heldLog.log must be a Uint8Array"));
        }
        let log_bytes = Uint8Array::new(&log_val).to_vec();
        let entries_val = prop_get(&item, "entries")?;
        let entries_arr = require_array(&entries_val, "heldLog.entries")?;
        let mut slots = Vec::with_capacity(entries_arr.length() as usize);
        for slot in entries_arr.iter() {
            if slot.is_undefined() || slot.is_null() {
                slots.push(None);
            } else {
                slots.push(Some(Uint8Array::new(&slot).to_vec()));
            }
        }
        held.push((log_bytes, slots));
    }
    Ok(held)
}

fn parse_records_array(records_js: &JsValue) -> Result<Vec<LedgerRecord>, JsValue> {
    let arr = require_array(records_js, "records")?;
    let mut records = Vec::with_capacity(arr.length() as usize);
    for item in arr.iter() {
        let op = prop_get(&item, "op")?
            .as_string()
            .ok_or_else(|| to_js_err("record.op must be a string"))?;
        let kind_str = prop_get(&item, "kind")?
            .as_string()
            .ok_or_else(|| to_js_err("record.kind must be a string"))?;
        let kind = parse_grant_kind(&kind_str).map_err(|m| to_js_err(&m))?;
        let subject = prop_get(&item, "subject")?
            .as_string()
            .ok_or_else(|| to_js_err("record.subject must be a string"))?;
        let token_id_val = prop_get(&item, "tokenId")?;
        let token_id = Uint8Array::new(&token_id_val).to_vec();
        let at_f64 = prop_get(&item, "at")?
            .as_f64()
            .ok_or_else(|| to_js_err("record.at must be a number"))?;
        let at = at_f64.trunc() as i64;
        match op.as_str() {
            "grant" => records.push(LedgerRecord::Grant {
                kind,
                subject,
                token_id,
                at,
            }),
            "revoke" => {
                let rev_val = prop_get(&item, "revocation")?;
                let cose = js_to_cose_token(&rev_val)?;
                records.push(LedgerRecord::Revoke {
                    kind,
                    subject,
                    token_id,
                    at,
                    revocation: RevocationEntry(cose),
                });
            }
            other => return Err(to_js_err(&format!("invalid record.op {other:?}"))),
        }
    }
    Ok(records)
}

#[wasm_bindgen]
impl WasmAccountLedgerState {
    #[wasm_bindgen(constructor)]
    pub fn new(account_private_key_pem: &str, writer_nonce: &[u8]) -> Result<Self, JsValue> {
        let core = AccountLedgerCore::from_pem(account_private_key_pem, writer_nonce)
            .map_err(|m| to_js_err(&m))?;
        Ok(Self {
            inner: RefCell::new(core),
        })
    }

    #[wasm_bindgen(js_name = writerLog)]
    #[must_use]
    pub fn writer_log(&self) -> Uint8Array {
        let guard = self.inner.borrow();
        Uint8Array::from(guard.writer_log().0.as_slice())
    }

    #[wasm_bindgen(js_name = ownsLog)]
    #[must_use]
    pub fn owns_log(&self, peer: &[u8]) -> bool {
        self.inner.borrow().owns_log(peer)
    }

    #[wasm_bindgen(js_name = filterHeldLogKeys)]
    pub fn filter_held_log_keys(&self, keys_js: &JsValue) -> Result<Array, JsValue> {
        let arr = require_array(keys_js, "keys")?;
        let guard = self.inner.borrow();
        let out = Array::new();
        for item in arr.iter() {
            if let Some(key) = item.as_string()
                && let Some(log) = guard.parse_held_log_key(&key)
            {
                out.push(&Uint8Array::from(log.0.as_slice()).into());
            }
        }
        Ok(out)
    }

    #[wasm_bindgen(js_name = sealAppendRecords)]
    pub fn seal_append_records(
        &self,
        host_js: &JsValue,
        head_seq: f64,
        records_js: &JsValue,
    ) -> Result<Array, JsValue> {
        let host_obj = require_host(host_js)?;
        let host = JsHost(&host_obj);
        let head = u64_from_js_int(&JsValue::from_f64(head_seq), "headSeq")?;
        let records = parse_records_array(records_js)?;
        let sealed = self
            .inner
            .borrow()
            .seal_append_records(&host, head, &records)
            .map_err(|m| to_js_err(&m))?;
        let out = Array::new();
        for entry in sealed {
            out.push(&Uint8Array::from(entry.as_slice()).into());
        }
        Ok(out)
    }

    #[wasm_bindgen(js_name = verifyDataEntries)]
    pub fn verify_data_entries(
        &self,
        peer: &[u8],
        from_seq: f64,
        entries_js: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let arr = require_array(entries_js, "entries")?;
        let from = u64_from_js_int(&JsValue::from_f64(from_seq), "fromSeq")?;
        let mut entries = Vec::with_capacity(arr.length() as usize);
        for item in arr.iter() {
            entries.push(Uint8Array::new(&item).to_vec());
        }
        let Some(plaintexts) = self
            .inner
            .borrow()
            .verify_incoming_entries(peer, from, &entries)
        else {
            return Ok(JsValue::UNDEFINED);
        };
        let out = Array::new();
        for pt in plaintexts {
            out.push(&Uint8Array::from(pt.as_slice()).into());
        }
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = decodeReplicatedPlaintexts)]
    pub fn decode_replicated_plaintexts(
        &self,
        peer: &[u8],
        from_seq: f64,
        plaintexts_js: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let arr = require_array(plaintexts_js, "plaintexts")?;
        let from = u64_from_js_int(&JsValue::from_f64(from_seq), "fromSeq")?;
        let mut plaintexts = Vec::with_capacity(arr.length() as usize);
        for item in arr.iter() {
            plaintexts.push(Uint8Array::new(&item).to_vec());
        }
        let outcome = self
            .inner
            .borrow_mut()
            .decode_replicated_plaintexts(peer, from, &plaintexts);
        let obj = Object::new();
        let revs = Array::new();
        for rev in &outcome.revocations {
            revs.push(&revocation_entry_to_js(rev));
        }
        let newly = Array::new();
        for dmg in &outcome.newly_damaged {
            newly.push(&damaged_entry_to_js(dmg));
        }
        prop_set(&obj, "revocations", &revs.into());
        prop_set(&obj, "newlyDamaged", &newly.into());
        Ok(obj.into())
    }

    #[wasm_bindgen(js_name = scanHeldLogsForOutstanding)]
    pub fn scan_held_logs_for_outstanding(
        &self,
        held_logs_js: &JsValue,
        kind_str: &str,
        subject: &str,
    ) -> Result<JsValue, JsValue> {
        let kind = parse_grant_kind(kind_str).map_err(|m| to_js_err(&m))?;
        let held = parse_held_log_slots(held_logs_js)?;
        let scan = self.inner.borrow_mut().scan_held_logs(&held);
        let grants = fold_outstanding_grants(&scan.records, kind, subject);
        let grants_arr = Array::new();
        for (token_id, at) in grants {
            let entry = Object::new();
            prop_set(
                &entry,
                "tokenId",
                &Uint8Array::from(token_id.as_slice()).into(),
            );
            prop_set(&entry, "at", &JsValue::from_f64(at as f64));
            grants_arr.push(&entry);
        }
        let newly_arr = Array::new();
        for dmg in &scan.newly_damaged {
            newly_arr.push(&damaged_entry_to_js(dmg));
        }
        let out = Object::new();
        prop_set(&out, "grants", &grants_arr.into());
        prop_set(
            &out,
            "unreadable",
            &JsValue::from_f64(scan.unreadable as f64),
        );
        prop_set(&out, "newlyDamaged", &newly_arr.into());
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = scanHeldLogsForRevocations)]
    pub fn scan_held_logs_for_revocations(
        &self,
        held_logs_js: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let held = parse_held_log_slots(held_logs_js)?;
        let scan = self.inner.borrow_mut().scan_held_logs(&held);
        let revs = extract_revocations(&scan.records);
        let rev_arr = Array::new();
        for rev in &revs {
            rev_arr.push(&revocation_entry_to_js(rev));
        }
        let newly_arr = Array::new();
        for dmg in &scan.newly_damaged {
            newly_arr.push(&damaged_entry_to_js(dmg));
        }
        let out = Object::new();
        prop_set(&out, "entries", &rev_arr.into());
        prop_set(
            &out,
            "unreadable",
            &JsValue::from_f64(scan.unreadable as f64),
        );
        prop_set(&out, "newlyDamaged", &newly_arr.into());
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = verifyRepairCandidate)]
    pub fn verify_repair_candidate(
        &self,
        log: &[u8],
        seq: f64,
        candidate: &[u8],
    ) -> Result<bool, JsValue> {
        let seq_u64 = u64_from_js_int(&JsValue::from_f64(seq), "seq")?;
        Ok(self
            .inner
            .borrow()
            .verify_repair_candidate(log, seq_u64, candidate)
            .is_some())
    }

    #[wasm_bindgen(js_name = clearDamaged)]
    pub fn clear_damaged(&self, log_hex: &str, seq: f64) -> Result<(), JsValue> {
        let seq_u64 = u64_from_js_int(&JsValue::from_f64(seq), "seq")?;
        self.inner.borrow_mut().clear_damaged(log_hex, seq_u64);
        Ok(())
    }

    #[wasm_bindgen(js_name = unreadableEntries)]
    #[must_use]
    pub fn unreadable_entries(&self) -> Array {
        let guard = self.inner.borrow();
        let arr = Array::new();
        for dmg in guard.unreadable_entries() {
            arr.push(&damaged_entry_to_js(dmg));
        }
        arr
    }
}

// ─── account_ledger_store (#509) ─────────────────────────────────────────────

#[wasm_bindgen(js_name = accountLedgerDir)]
pub fn wasm_account_ledger_dir(
    host_js: &JsValue,
    user_identity_options_js: &JsValue,
    principal_device_id: &[u8],
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_identity_opts(user_identity_options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match account_ledger_dir(&host, opts.as_ref(), principal_device_id) {
        Ok(dir) => Ok(ok_js(&JsValue::from_str(&dir))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = accountLedgerLockFile)]
#[must_use]
pub fn wasm_account_ledger_lock_file(ledger_dir: &str) -> String {
    account_ledger_lock_file(ledger_dir)
}

// ─── ledger_gaps (#509) ──────────────────────────────────────────────────────

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmLedgerGapTracker {
    inner: RefCell<LedgerGapTrackerState>,
}

#[wasm_bindgen]
impl WasmLedgerGapTracker {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = noteHave)]
    pub fn note_have(&self, source: &str, log: &[u8], head: f64) -> Result<Array, JsValue> {
        let head_u64 = u64_from_js_int(&JsValue::from_f64(head), "head")?;
        let errors = {
            let mut guard = self.inner.borrow_mut();
            guard.note_have(source, log, head_u64);
            guard.take_pending_errors()
        };
        let out = Array::new();
        for msg in errors {
            out.push(&JsValue::from_str(&msg));
        }
        Ok(out)
    }

    #[wasm_bindgen]
    pub fn round(
        &self,
        local_head_entries_js: &JsValue,
        offline: bool,
        is_live_fn: &Function,
    ) -> Result<JsValue, JsValue> {
        let entries_arr = require_array(local_head_entries_js, "localHeadEntries")?;
        let mut local_heads = HashMap::with_capacity(entries_arr.length() as usize);
        for pair in entries_arr.iter() {
            let pair_arr = require_array(&pair, "localHeadEntry")?;
            let key = pair_arr
                .get(0)
                .as_string()
                .ok_or_else(|| to_js_err("localHead key must be a string"))?;
            let val = u64_from_js_int(&pair_arr.get(1), "localHead value")?;
            local_heads.insert(key, val);
        }

        // Snapshot sources and probe JS isLive() BEFORE borrowing mutably.
        let sources = self.inner.borrow().candidate_sources();
        let mut live_map = HashMap::with_capacity(sources.len());
        for source in sources {
            let is_live = is_live_fn
                .call1(&JsValue::UNDEFINED, &JsValue::from_str(&source))?
                .as_bool()
                .unwrap_or(false);
            live_map.insert(source, is_live);
        }

        let plan = self.inner.borrow_mut().round(&local_heads, offline, |s| {
            live_map.get(s).copied().unwrap_or(false)
        });

        let out = Object::new();
        let err_arr = Array::new();
        for msg in plan.errors {
            err_arr.push(&JsValue::from_str(&msg));
        }
        let req_arr = Array::new();
        for req in plan.requests {
            let item = Object::new();
            prop_set(&item, "source", &JsValue::from_str(&req.source));
            prop_set(&item, "peer", &Uint8Array::from(req.peer.as_slice()).into());
            prop_set(&item, "fromSeq", &JsValue::from_f64(req.from_seq as f64));
            req_arr.push(&item);
        }
        prop_set(&out, "errors", &err_arr.into());
        prop_set(&out, "requests", &req_arr.into());
        Ok(out.into())
    }

    #[wasm_bindgen]
    #[must_use]
    pub fn stalled(&self) -> Array {
        let guard = self.inner.borrow();
        let out = Array::new();
        for item in guard.stalled() {
            let obj = Object::new();
            prop_set(&obj, "log", &JsValue::from_str(&item.log));
            prop_set(
                &obj,
                "localHead",
                &JsValue::from_f64(item.local_head as f64),
            );
            prop_set(
                &obj,
                "announcedHead",
                &JsValue::from_f64(item.announced_head as f64),
            );
            prop_set(&obj, "rounds", &JsValue::from_f64(item.rounds as f64));
            out.push(&obj);
        }
        out
    }
}

// ─── data_frame_routing (#509) ───────────────────────────────────────────────

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmDataConnectionRegistry {
    inner: RefCell<DataConnectionRegistry>,
}

#[wasm_bindgen]
impl WasmDataConnectionRegistry {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = admitConnection)]
    pub fn admit_connection(&self, conn_id: f64) -> Result<(), JsValue> {
        let cid = u64_from_js_int(&JsValue::from_f64(conn_id), "connId")?;
        self.inner.borrow_mut().admit_connection(cid);
        Ok(())
    }

    #[wasm_bindgen(js_name = forgetConnection)]
    pub fn forget_connection(&self, conn_id: f64) -> Result<bool, JsValue> {
        let cid = u64_from_js_int(&JsValue::from_f64(conn_id), "connId")?;
        Ok(self.inner.borrow_mut().forget_connection(cid))
    }

    #[wasm_bindgen]
    pub fn bind(
        &self,
        session_id: f64,
        conn_id: f64,
        peer_hex: Option<String>,
    ) -> Result<(), JsValue> {
        let sid = u64_from_js_int(&JsValue::from_f64(session_id), "sessionId")?;
        let cid = u64_from_js_int(&JsValue::from_f64(conn_id), "connId")?;
        self.inner.borrow_mut().bind(sid, cid, peer_hex.as_deref());
        Ok(())
    }

    #[wasm_bindgen]
    pub fn release(&self, session_id: f64, peer_hex: &str) -> Result<JsValue, JsValue> {
        let sid = u64_from_js_int(&JsValue::from_f64(session_id), "sessionId")?;
        Ok(self
            .inner
            .borrow_mut()
            .release(sid, peer_hex)
            .map_or(JsValue::UNDEFINED, |cid| JsValue::from_f64(cid as f64)))
    }

    #[wasm_bindgen(js_name = isAdmitted)]
    pub fn is_admitted(&self, conn_id: f64) -> Result<bool, JsValue> {
        let cid = u64_from_js_int(&JsValue::from_f64(conn_id), "connId")?;
        Ok(self.inner.borrow().is_admitted(cid))
    }

    #[wasm_bindgen(js_name = recordIncomingConnection)]
    pub fn record_incoming_connection(
        &self,
        conn_id: f64,
        peer_hex: &str,
    ) -> Result<bool, JsValue> {
        let cid = u64_from_js_int(&JsValue::from_f64(conn_id), "connId")?;
        Ok(self
            .inner
            .borrow_mut()
            .record_incoming_connection(cid, peer_hex))
    }

    #[wasm_bindgen(js_name = activeConnection)]
    #[must_use]
    pub fn active_connection(&self, peer_hex: &str) -> JsValue {
        self.inner
            .borrow()
            .active_connection(peer_hex)
            .map_or(JsValue::UNDEFINED, |cid| JsValue::from_f64(cid as f64))
    }

    #[wasm_bindgen(js_name = activePeers)]
    #[must_use]
    pub fn active_peers(&self) -> Array {
        let guard = self.inner.borrow();
        let out = Array::new();
        for (peer_hex, cid) in guard.active_peers() {
            let pair = Array::new();
            pair.push(&JsValue::from_str(&peer_hex));
            pair.push(&JsValue::from_f64(cid as f64));
            out.push(&pair);
        }
        out
    }

    #[wasm_bindgen(js_name = heldConnections)]
    #[must_use]
    pub fn held_connections(&self) -> usize {
        self.inner.borrow().held_connections()
    }
}

#[wasm_bindgen(js_name = decideDirectDataRoute)]
#[must_use]
pub fn wasm_decide_direct_data_route(
    has_peer_session: bool,
    is_data_frame: bool,
    ledger_owns_log: bool,
    has_data_storage: bool,
) -> String {
    match decide_direct_data_route(
        has_peer_session,
        is_data_frame,
        ledger_owns_log,
        has_data_storage,
    ) {
        DirectRouteDecision::Drop => "drop".to_owned(),
        DirectRouteDecision::AccountLedger => "accountLedger".to_owned(),
        DirectRouteDecision::DataStorage => "dataStorage".to_owned(),
    }
}

#[wasm_bindgen(js_name = decideRelayedDataRoute)]
#[must_use]
pub fn wasm_decide_relayed_data_route(
    has_account: bool,
    has_hub: bool,
    ledger_owns_log: bool,
) -> bool {
    decide_relayed_data_route(has_account, has_hub, ledger_owns_log)
}

#[wasm_bindgen(js_name = ledgerOfferRoundReached)]
#[must_use]
pub fn wasm_ledger_offer_round_reached(
    sent_count: usize,
    frame_count: usize,
    device_count: usize,
) -> bool {
    ledger_offer_round_reached(sent_count, frame_count, device_count)
}

#[wasm_bindgen(js_name = planRequestFrom)]
pub fn wasm_plan_request_from(
    has_direct_connection: bool,
    has_peer_session: bool,
    has_hub: bool,
    source: &str,
) -> Result<String, JsValue> {
    match plan_request_from(has_direct_connection, has_peer_session, has_hub, source) {
        Ok(RequestRoute::Direct) => Ok("direct".to_owned()),
        Ok(RequestRoute::Hub) => Ok("hub".to_owned()),
        Err(msg) => Err(to_js_err(&msg)),
    }
}

#[wasm_bindgen(js_name = noLiveConnectionError)]
#[must_use]
pub fn wasm_no_live_connection_error(peer_device_hex: &str) -> String {
    no_live_connection_error(peer_device_hex)
}

// ─── capability_ask (#510) ───────────────────────────────────────────────────

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmCapabilityAskState {
    inner: RefCell<CapabilityAskState>,
}

#[wasm_bindgen]
impl WasmCapabilityAskState {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen]
    pub fn register(
        &self,
        host_js: &JsValue,
        capability: &str,
        scope_kind: &str,
        scope_path: Option<String>,
        requester_device_hex: &str,
    ) -> Result<JsValue, JsValue> {
        let host_obj = require_host(host_js)?;
        let host = JsHost(&host_obj);
        let (request_id, event) = self
            .inner
            .borrow_mut()
            .register(
                &host,
                capability,
                scope_kind,
                scope_path,
                requester_device_hex,
            )
            .map_err(|e| to_js_err(&e.message))?;
        let out = Object::new();
        prop_set(&out, "requestId", &JsValue::from_str(&request_id));
        prop_set(&out, "deliveryEvent", &delivery_event_to_js(&event));
        Ok(out.into())
    }

    #[wasm_bindgen]
    #[must_use]
    pub fn expire(&self, request_id: &str) -> bool {
        self.inner.borrow_mut().expire(request_id)
    }

    #[wasm_bindgen(js_name = listPending)]
    #[must_use]
    pub fn list_pending(&self) -> Array {
        let guard = self.inner.borrow();
        let out = Array::new();
        for item in guard.list_pending() {
            let obj = Object::new();
            prop_set(&obj, "requestId", &JsValue::from_str(&item.request_id));
            prop_set(&obj, "capability", &JsValue::from_str(&item.capability));
            prop_set(&obj, "scopeKind", &JsValue::from_str(&item.scope_kind));
            if let Some(ref path) = item.scope_path {
                prop_set(&obj, "scopePath", &JsValue::from_str(path));
            }
            prop_set(
                &obj,
                "requesterDevice",
                &JsValue::from_str(&item.requester_device),
            );
            out.push(&obj);
        }
        out
    }

    #[wasm_bindgen(js_name = takeAccept)]
    pub fn take_accept(
        &self,
        request_id: &str,
        expires: f64,
        delegations_remaining: Option<f64>,
        capability: Option<String>,
    ) -> Result<JsValue, JsValue> {
        let exp = u64_from_js_int(&JsValue::from_f64(expires), "expires")?;
        let del = match delegations_remaining {
            Some(v) => Some(u64_from_js_int(
                &JsValue::from_f64(v),
                "delegationsRemaining",
            )?),
            None => None,
        };
        let res = self.inner.borrow_mut().take_accept(
            request_id,
            AcceptCapabilityOptions {
                expires: exp,
                delegations_remaining: del,
                capability,
            },
        );
        match res {
            Ok(CapabilityDecisionPlan::Accept {
                capability,
                expires,
                delegations_remaining,
            }) => {
                let obj = Object::new();
                prop_set(&obj, "kind", &JsValue::from_str("accept"));
                prop_set(&obj, "capability", &JsValue::from_str(&capability));
                prop_set(&obj, "expires", &JsValue::from_f64(expires as f64));
                if let Some(d) = delegations_remaining {
                    prop_set(&obj, "delegationsRemaining", &JsValue::from_f64(d as f64));
                }
                Ok(ok_js(&obj.into()))
            }
            Ok(CapabilityDecisionPlan::Reject { .. }) => {
                unreachable!("take_accept only produces Accept")
            }
            Err(e) => Ok(err_comms(&e)),
        }
    }

    #[wasm_bindgen(js_name = takeReject)]
    #[must_use]
    pub fn take_reject(&self, request_id: &str, reason: Option<String>) -> JsValue {
        match self.inner.borrow_mut().take_reject(request_id, reason) {
            Ok(CapabilityDecisionPlan::Reject { reason }) => {
                let obj = Object::new();
                prop_set(&obj, "kind", &JsValue::from_str("reject"));
                if let Some(ref msg) = reason {
                    prop_set(&obj, "reason", &JsValue::from_str(msg));
                }
                ok_js(&obj.into())
            }
            Ok(CapabilityDecisionPlan::Accept { .. }) => {
                unreachable!("take_reject only produces Reject")
            }
            Err(e) => err_comms(&e),
        }
    }
}

// ─── dm_grant_actions (#510) ─────────────────────────────────────────────────

#[wasm_bindgen(js_name = dmGrantsUnavailable)]
#[must_use]
pub fn wasm_dm_grants_unavailable() -> JsValue {
    dm_result_to_js(&grants_unavailable())
}

#[wasm_bindgen(js_name = dmAdmitDelegationDepth)]
#[must_use]
pub fn wasm_dm_admit_delegation_depth(principal: bool) -> u32 {
    u32::try_from(dm_admit_delegation_depth(principal)).unwrap_or(u32::MAX)
}

#[wasm_bindgen(js_name = formatDmAdmitResult)]
pub fn wasm_format_dm_admit_result(
    target: &str,
    principal: bool,
    receiver_id: &str,
    grant_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let grant = parse_capability_token_js(grant_js).map_err(|m| to_js_err(&m))?;
    Ok(dm_result_to_js(&format_dm_admit_result(
        target,
        principal,
        receiver_id,
        &grant,
    )))
}

#[wasm_bindgen(js_name = parseDmUseGrant)]
#[must_use]
pub fn wasm_parse_dm_use_grant(grant_text: &str) -> JsValue {
    match parse_dm_use_grant(grant_text) {
        Ok(token) => ok_js(&capability_token_to_js(&token)),
        Err(e) => err_comms(&e),
    }
}

#[wasm_bindgen(js_name = formatDmUseGrantResult)]
#[must_use]
pub fn wasm_format_dm_use_grant_result(target: &str) -> JsValue {
    dm_result_to_js(&format_dm_use_grant_result(target))
}

#[wasm_bindgen(js_name = formatDmRevokeResult)]
#[must_use]
pub fn wasm_format_dm_revoke_result(target: &str, unreadable: usize) -> JsValue {
    dm_result_to_js(&format_dm_revoke_result(target, unreadable))
}

// ─── account_join (#510) ─────────────────────────────────────────────────────

#[wasm_bindgen(js_name = validateInviteTtl)]
pub fn wasm_validate_invite_ttl(ttl_ms: Option<f64>) -> Result<JsValue, JsValue> {
    let parsed = match ttl_ms {
        Some(v) => Some(u64_from_js_int(&JsValue::from_f64(v), "ttlMs")?),
        None => None,
    };
    match validate_invite_ttl(parsed) {
        Ok(ttl) => Ok(ok_js(&JsValue::from_f64(ttl as f64))),
        Err(e) => Ok(err_comms(&e)),
    }
}

#[wasm_bindgen(js_name = validateJoinLabel)]
#[must_use]
pub fn wasm_validate_join_label(label: Option<String>) -> JsValue {
    match validate_join_label(label.as_deref()) {
        Ok(Some(trimmed)) => ok_js(&JsValue::from_str(&trimmed)),
        Ok(None) => ok_js(&JsValue::UNDEFINED),
        Err(e) => err_comms(&e),
    }
}

#[wasm_bindgen(js_name = shouldRetryJoinRoute)]
#[must_use]
pub fn wasm_should_retry_join_route(
    result: &str,
    code: Option<String>,
    now_ms: f64,
    deadline_ms: f64,
) -> bool {
    let now = if now_ms.is_finite() && now_ms >= 0.0 {
        now_ms.trunc() as u64
    } else {
        0
    };
    let deadline = if deadline_ms.is_finite() && deadline_ms >= 0.0 {
        deadline_ms.trunc() as u64
    } else {
        0
    };
    should_retry_join_route(result, code.as_deref(), now, deadline)
}

#[wasm_bindgen(js_name = extractSealedInviteReply)]
#[must_use]
pub fn wasm_extract_sealed_invite_reply(
    result: &str,
    sealed: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
) -> JsValue {
    match extract_sealed_invite_reply(
        result,
        sealed.as_deref(),
        error_code.as_deref(),
        error_message.as_deref(),
    ) {
        Ok(s) => ok_js(&JsValue::from_str(&s)),
        Err(e) => err_comms(&e),
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmAccountInviteTable {
    inner: RefCell<AccountInviteTable>,
}

#[wasm_bindgen]
impl WasmAccountInviteTable {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen]
    pub fn register(&self, code: &str, expires_at: &str, device_id: &str) {
        self.inner.borrow_mut().register(AccountInviteSecret {
            code: code.to_owned(),
            expires_at: expires_at.to_owned(),
            device_id: device_id.to_owned(),
        });
    }

    #[wasm_bindgen(js_name = pruneExpired)]
    pub fn prune_expired(&self, now_ms: f64) -> Result<Array, JsValue> {
        let now = u64_from_js_int(&JsValue::from_f64(now_ms), "nowMs")?;
        let expired = self.inner.borrow_mut().prune_expired(now);
        let out = Array::new();
        for code in expired {
            out.push(&JsValue::from_str(&code));
        }
        Ok(out)
    }

    #[wasm_bindgen(js_name = beginRedeem)]
    pub fn begin_redeem(&self, params_js: &JsValue) -> Result<JsValue, JsValue> {
        let code = read_param_field(params_js, "code")?;
        let label = read_param_field(params_js, "label")?;
        let machine = read_param_field(params_js, "machine")?;
        let out = Object::new();
        match self.inner.borrow().begin_redeem(&code, &label, &machine) {
            BeginRedeemStep::Error { code } => {
                prop_set(&out, "kind", &JsValue::from_str("error"));
                prop_set(&out, "code", &JsValue::from_str(code));
            }
            BeginRedeemStep::Ready { code, petname } => {
                prop_set(&out, "kind", &JsValue::from_str("ready"));
                prop_set(&out, "code", &JsValue::from_str(&code));
                if let Some((machine, label)) = petname {
                    let p = Object::new();
                    prop_set(&p, "machine", &JsValue::from_str(&machine));
                    prop_set(&p, "label", &JsValue::from_str(&label));
                    prop_set(&out, "petname", &p.into());
                }
            }
        }
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = commitRedeem)]
    pub fn commit_redeem(
        &self,
        host_js: &JsValue,
        code: &str,
        private_key: &str,
        display_name: Option<String>,
    ) -> Result<JsValue, JsValue> {
        let host_obj = require_host(host_js)?;
        let host = JsHost(&host_obj);
        let contents = AccountContents {
            private_key: private_key.to_owned(),
            display_name,
        };
        match self
            .inner
            .borrow_mut()
            .commit_redeem(&host, code, &contents)
        {
            Ok(sealed) => Ok(ok_js(&JsValue::from_str(&sealed))),
            Err(e) => Ok(err_comms(&e)),
        }
    }
}
