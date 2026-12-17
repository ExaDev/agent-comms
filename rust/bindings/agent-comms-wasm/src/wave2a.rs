//! Wasm bindings for Wave 2A (`#496` + `#497`) host, locking, identity, and slot persistence.

use std::cell::RefCell;

use agent_comms_core::atomic_file::{create_file_exclusive, write_file_atomic};
use agent_comms_core::data_directory::{DATA_DIR_ENV_VAR, resolve_data_dir};
use agent_comms_core::host::{FileStat, Host, HostError, PathStyle};
use agent_comms_core::identity::{
    PeerIdentity, certify_key_pair, derive_device_id, fingerprint_der, generate_identity,
    get_certificate_fingerprint, pkcs8_der_from_private_key, raw_public_key_from_private_key,
};
use agent_comms_core::identity_store::{
    CONCURRENT_CREATE_WAIT_MS, CapabilityTokenData, ConcurrentCreateStep, ConcurrentCreateWaiter,
    ConnectionCodeLedgerData, IdentitySlot, IdentityStoreError, LoadedGatewayTrust,
    SerializedCapabilityToken, SlotStore, StoredConnectionCode, apply_delete_group_token,
    apply_delete_issued_room_grant, apply_delete_room_token, apply_save_group_token,
    apply_save_issued_room_grant, apply_save_room_token, deserialize_token, gateway_trust_stamp,
    is_serialized_capability_token, is_slot_ephemeral, load_connection_code_ledger,
    load_gateway_trust, load_group_tokens, load_identity_for_front, load_issued_room_grant,
    load_or_create_identity, load_room_tokens, oplog_dir_for, probe_slot_owner,
    release_identity_lock, save_connection_code_ledger, save_gateway_trust, serialize_token,
    slot_identity_file,
};
use agent_comms_core::issuer_identity_file::{
    IssuerIdentityError, UnusableIdentityRecordError, is_stored_issuer_key, issuer_key_record,
    issuer_peer_identity, load_or_create_issuer_identity, read_issuer_record, write_issuer_record,
};
use agent_comms_core::ledger_lock::{LEDGER_LOCK_WAIT_MS, LedgerLockClaimer, LedgerLockStep};
use agent_comms_core::machine_identity::{
    MachineIdentityOptions, apply_save_machine_display_name, load_machine_display_name,
    load_or_create_machine_identity, machine_identity_file,
};
use agent_comms_core::ordered_json::{OrderedJsonObject, OrderedJsonValue, parse_json_ordered};
use agent_comms_core::petnames::{
    PetnamesError, PetnamesLocation, petnames_clear_file, petnames_file_path, petnames_list_file,
    petnames_set_file, validate_petname_set,
};
use agent_comms_core::pid_lock_file::{
    AcquireLockResult, WRITE_LOCK_WAIT_MS, WriteLockStep, WriteLockTimeoutError, WriteLockWaiter,
    live_lock_holder, release_lock_file, try_acquire_lock, write_lock_for,
};
use agent_comms_core::user_identity::{
    AccountContents, LegacyGrantKind, LegacyIssuedGrant, UserIdentityError, UserIdentityOptions,
    apply_clear_legacy_issued_grants, apply_import_account_key, apply_ledger_writer_nonce,
    apply_save_user_display_name, load_or_create_user_identity, load_user_display_name,
    prepare_import_account_key, read_account_contents, read_existing_ledger_writer_nonce,
    read_legacy_issued_grants, replaced_user_identity_file, user_identity_dir, user_identity_file,
};
use agent_comms_types::CommsError;
use js_sys::{Array, Function, JSON, Object, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;

thread_local! {
    static SLOT_STORE: RefCell<SlotStore> = RefCell::new(SlotStore::new());
}

pub(crate) fn prop_get(obj: &JsValue, key: &str) -> Result<JsValue, JsValue> {
    Reflect::get(obj, &JsValue::from_str(key))
}

pub(crate) fn prop_set(obj: &Object, key: &str, value: &JsValue) {
    let _ = Reflect::set(obj, &JsValue::from_str(key), value);
}

fn js_val_to_host_err(err: JsValue) -> HostError {
    let code = Reflect::get(&err, &JsValue::from_str("code"))
        .ok()
        .and_then(|v| v.as_string());
    let message = Reflect::get(&err, &JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
        .or_else(|| err.as_string())
        .unwrap_or_else(|| "host adapter error".to_owned());
    let kind = code.as_deref().map_or(
        agent_comms_core::host::HostErrorKind::Other,
        HostError::kind_from_code,
    );
    HostError::new(kind, code, message)
}

pub(crate) struct JsHost<'a>(pub(crate) &'a Object);

impl<'a> JsHost<'a> {
    pub(crate) fn invoke(&self, method: &str, args: &[&JsValue]) -> Result<JsValue, HostError> {
        let fn_val =
            Reflect::get(self.0, &JsValue::from_str(method)).map_err(js_val_to_host_err)?;
        let func = fn_val
            .dyn_into::<Function>()
            .map_err(|_| HostError::other(format!("host adapter missing method {method}")))?;
        let arr = Array::new();
        for arg in args {
            arr.push(arg);
        }
        func.apply(self.0, &arr).map_err(js_val_to_host_err)
    }
}

impl Host for JsHost<'_> {
    fn path_style(&self) -> PathStyle {
        match self
            .invoke("pathStyle", &[])
            .ok()
            .and_then(|v| v.as_string())
            .as_deref()
        {
            Some("windows") => PathStyle::Windows,
            _ => PathStyle::Posix,
        }
    }

    fn home_dir(&self) -> Result<String, HostError> {
        self.invoke("homeDir", &[])?
            .as_string()
            .ok_or_else(|| HostError::other("host.homeDir did not return a string"))
    }

    fn env_var(&self, name: &str) -> Option<String> {
        self.invoke("envVar", &[&JsValue::from_str(name)])
            .ok()
            .and_then(|v| v.as_string())
    }

    fn hostname(&self) -> String {
        self.invoke("hostname", &[])
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    }

    fn pid(&self) -> u32 {
        self.invoke("pid", &[])
            .ok()
            .and_then(|v| v.as_f64())
            .map_or(0, |n| n as u32)
    }

    fn is_pid_alive(&self, pid: u32) -> bool {
        self.invoke("isPidAlive", &[&JsValue::from_f64(f64::from(pid))])
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    fn process_start_marker(&self, pid: u32) -> Option<String> {
        self.invoke("processStartMarker", &[&JsValue::from_f64(f64::from(pid))])
            .ok()
            .and_then(|v| v.as_string())
    }

    fn now_ms(&self) -> u64 {
        self.invoke("nowMs", &[])
            .ok()
            .and_then(|v| v.as_f64())
            .map_or(0, |n| n as u64)
    }

    fn fill_random(&self, dest: &mut [u8]) -> Result<(), HostError> {
        let buf = Uint8Array::new_with_length(dest.len() as u32);
        let buf_val: JsValue = buf.clone().into();
        self.invoke("fillRandom", &[&buf_val])?;
        buf.copy_to(dest);
        Ok(())
    }

    fn sleep_ms(&self, ms: u64) {
        let _ = self.invoke("sleepMs", &[&JsValue::from_f64(ms as f64)]);
    }

    fn log_stderr(&self, message: &str) {
        let _ = self.invoke("logStderr", &[&JsValue::from_str(message)]);
    }

    fn write_stderr(&self, chunk: &str) {
        if let Ok(fn_val) = Reflect::get(self.0, &JsValue::from_str("writeStderr"))
            && fn_val.is_function()
        {
            let _ = self.invoke("writeStderr", &[&JsValue::from_str(chunk)]);
        } else {
            self.log_stderr(chunk.trim_end_matches('\n'));
        }
    }

    fn exists(&self, path: &str) -> bool {
        self.invoke("exists", &[&JsValue::from_str(path)])
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    fn read_text(&self, path: &str) -> Result<String, HostError> {
        self.invoke("readText", &[&JsValue::from_str(path)])?
            .as_string()
            .ok_or_else(|| HostError::other("host.readText did not return a string"))
    }

    fn read_dir(&self, dir: &str) -> Result<Vec<String>, HostError> {
        let res = self.invoke("readDir", &[&JsValue::from_str(dir)])?;
        if !Array::is_array(&res) {
            return Err(HostError::other("host.readDir did not return an array"));
        }
        let arr = Array::from(&res);
        let mut entries = Vec::with_capacity(arr.length() as usize);
        for item in arr.iter() {
            let name = item
                .as_string()
                .ok_or_else(|| HostError::other("host.readDir entry is not a string"))?;
            entries.push(name);
        }
        Ok(entries)
    }

    fn write_text(&self, path: &str, content: &str, mode: Option<u32>) -> Result<(), HostError> {
        let mode_js = mode.map_or(JsValue::UNDEFINED, |m| JsValue::from_f64(f64::from(m)));
        self.invoke(
            "writeText",
            &[
                &JsValue::from_str(path),
                &JsValue::from_str(content),
                &mode_js,
            ],
        )?;
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), HostError> {
        self.invoke(
            "rename",
            &[&JsValue::from_str(from), &JsValue::from_str(to)],
        )?;
        Ok(())
    }

    fn link(&self, src: &str, dst: &str) -> Result<(), HostError> {
        self.invoke("link", &[&JsValue::from_str(src), &JsValue::from_str(dst)])?;
        Ok(())
    }

    fn unlink(&self, path: &str) -> Result<(), HostError> {
        self.invoke("unlink", &[&JsValue::from_str(path)])?;
        Ok(())
    }

    fn rm_force(&self, path: &str) -> Result<(), HostError> {
        self.invoke("rmForce", &[&JsValue::from_str(path)])?;
        Ok(())
    }

    fn rm_recursive(&self, path: &str) -> Result<(), HostError> {
        self.invoke("rmRecursive", &[&JsValue::from_str(path)])?;
        Ok(())
    }

    fn mkdir_p(&self, dir: &str, mode: Option<u32>) -> Result<(), HostError> {
        let mode_js = mode.map_or(JsValue::UNDEFINED, |m| JsValue::from_f64(f64::from(m)));
        self.invoke("mkdirP", &[&JsValue::from_str(dir), &mode_js])?;
        Ok(())
    }

    fn stat(&self, path: &str) -> Result<FileStat, HostError> {
        let res = self.invoke("stat", &[&JsValue::from_str(path)])?;
        let ino = prop_get(&res, "ino")
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as u64;
        let mtime_ms = prop_get(&res, "mtimeMs")
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let size = prop_get(&res, "size")
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as u64;
        let is_dir = prop_get(&res, "isDir")
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Ok(FileStat {
            ino,
            mtime_ms,
            size,
            is_dir,
        })
    }
}

// ─── Result Envelopes ────────────────────────────────────────────────────────

pub(crate) fn ok_js(value: &JsValue) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::TRUE);
    prop_set(&obj, "value", value);
    obj.into()
}

pub(crate) fn err_msg(message: &str) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::FALSE);
    prop_set(&obj, "kind", &JsValue::from_str("error"));
    prop_set(&obj, "message", &JsValue::from_str(message));
    obj.into()
}

pub(crate) fn err_host(err: &HostError) -> JsValue {
    if let Some(ref code) = err.code {
        let obj = Object::new();
        prop_set(&obj, "ok", &JsValue::FALSE);
        prop_set(&obj, "kind", &JsValue::from_str("host"));
        prop_set(&obj, "code", &JsValue::from_str(code));
        prop_set(&obj, "message", &JsValue::from_str(&err.message));
        obj.into()
    } else {
        err_msg(&err.message)
    }
}

pub(crate) fn err_comms(err: &CommsError) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::FALSE);
    prop_set(&obj, "kind", &JsValue::from_str("comms"));
    prop_set(&obj, "code", &JsValue::from_str(&err.code));
    prop_set(&obj, "message", &JsValue::from_str(&err.message));
    obj.into()
}

fn err_write_lock_timeout(err: &WriteLockTimeoutError) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::FALSE);
    prop_set(&obj, "kind", &JsValue::from_str("write_lock_timeout"));
    prop_set(&obj, "file", &JsValue::from_str(&err.file));
    obj.into()
}

fn err_unusable(err: &UnusableIdentityRecordError) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::FALSE);
    prop_set(&obj, "kind", &JsValue::from_str("unusable"));
    prop_set(&obj, "file", &JsValue::from_str(&err.file));
    prop_set(&obj, "reason", &JsValue::from_str(&err.reason));
    obj.into()
}

fn err_issuer(err: &IssuerIdentityError) -> JsValue {
    match err {
        IssuerIdentityError::Unusable(u) => err_unusable(u),
        IssuerIdentityError::WriteLockTimeout(t) => err_write_lock_timeout(t),
        IssuerIdentityError::Other(m) => err_msg(m),
    }
}

fn err_store(err: &IdentityStoreError) -> JsValue {
    match err {
        IdentityStoreError::Issuer(e) => err_issuer(e),
        IdentityStoreError::Other(m) => err_msg(m),
    }
}

fn err_user(err: &UserIdentityError) -> JsValue {
    match err {
        UserIdentityError::Issuer(e) => err_issuer(e),
        UserIdentityError::Comms(e) => err_comms(e),
        UserIdentityError::Other(m) => err_msg(m),
    }
}

fn err_petnames(err: &PetnamesError) -> JsValue {
    match err {
        PetnamesError::Comms(e) => err_comms(e),
        PetnamesError::Host(e) => err_host(e),
        PetnamesError::Other(m) => err_msg(m),
    }
}

// ─── Marshalling Helpers ─────────────────────────────────────────────────────

pub(crate) fn require_host(host: &JsValue) -> Result<Object, JsValue> {
    host.clone()
        .dyn_into::<Object>()
        .map_err(|_| js_sys::Error::new("expected HostAdapter object").into())
}

fn peer_identity_to_js(id: &PeerIdentity) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "privateKey", &JsValue::from_str(&id.private_key));
    prop_set(&obj, "certificate", &JsValue::from_str(&id.certificate));
    prop_set(&obj, "fingerprint", &JsValue::from_str(&id.fingerprint));
    let dev = Uint8Array::from(id.device_id.as_slice());
    prop_set(&obj, "deviceId", &dev.into());
    obj.into()
}

pub(crate) fn ordered_value_to_js(val: &OrderedJsonValue) -> Result<JsValue, String> {
    let json = serde_json::to_string(val).map_err(|e| e.to_string())?;
    JSON::parse(&json).map_err(|_| "failed to parse JSON into JS".to_owned())
}

pub(crate) fn js_to_ordered_value(val: &JsValue) -> Result<OrderedJsonValue, String> {
    let json_js = JSON::stringify(val).map_err(|_| "value is not JSON-serializable".to_owned())?;
    let json = json_js
        .as_string()
        .ok_or_else(|| "value serialized to undefined".to_owned())?;
    parse_json_ordered(&json).map_err(|e| e.to_string())
}

pub(crate) fn js_to_ordered_object(val: &JsValue) -> Result<OrderedJsonObject, String> {
    let parsed = js_to_ordered_value(val)?;
    parsed
        .as_object()
        .cloned()
        .ok_or_else(|| "expected a JSON object".to_owned())
}

pub(crate) fn optional_str_prop(obj: &JsValue, key: &str) -> Result<Option<String>, String> {
    let val = prop_get(obj, key).map_err(|_| format!("failed to read {key}"))?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    val.as_string()
        .map(Some)
        .ok_or_else(|| format!("expected string for {key}"))
}

pub(crate) fn required_str_prop(obj: &JsValue, key: &str) -> Result<String, String> {
    optional_str_prop(obj, key)?.ok_or_else(|| format!("missing string property {key}"))
}

pub(crate) fn parse_identity_slot(val: &JsValue) -> Result<IdentitySlot, String> {
    Ok(IdentitySlot {
        harness: required_str_prop(val, "harness")?,
        cwd: required_str_prop(val, "cwd")?,
        dir: optional_str_prop(val, "dir")?,
        data_dir: optional_str_prop(val, "dataDir")?,
        agent_session_id: optional_str_prop(val, "agentSessionId")?,
        stream_id: optional_str_prop(val, "streamId")?,
    })
}

fn parse_user_options(val: &JsValue) -> Result<Option<UserIdentityOptions>, String> {
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    Ok(Some(UserIdentityOptions {
        dir: optional_str_prop(val, "dir")?,
    }))
}

fn parse_machine_options(val: &JsValue) -> Result<Option<MachineIdentityOptions>, String> {
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    Ok(Some(MachineIdentityOptions {
        dir: optional_str_prop(val, "dir")?,
    }))
}

pub(crate) fn parse_capability_token_js(val: &JsValue) -> Result<CapabilityTokenData, String> {
    if !Array::is_array(val) {
        return Err("expected CapabilityToken tuple array".to_owned());
    }
    let arr = Array::from(val);
    if arr.length() != 4 {
        return Err("CapabilityToken must have 4 elements".to_owned());
    }
    let protected_header = Uint8Array::new(&arr.get(0)).to_vec();
    let hdr = arr.get(1);
    let alg = prop_get(&hdr, "1")
        .ok()
        .and_then(|v| {
            if v.is_undefined() || v.is_null() {
                None
            } else {
                v.as_f64()
            }
        })
        .map(|n| n as i64);
    let kid = prop_get(&hdr, "4").ok().and_then(|v| {
        if v.is_undefined() || v.is_null() {
            None
        } else {
            Some(Uint8Array::new(&v).to_vec())
        }
    });
    let p_js = arr.get(2);
    let payload = if p_js.is_null() || p_js.is_undefined() {
        None
    } else {
        Some(Uint8Array::new(&p_js).to_vec())
    };
    let signature = Uint8Array::new(&arr.get(3)).to_vec();
    Ok(CapabilityTokenData {
        protected_header,
        alg,
        kid,
        payload,
        signature,
    })
}

pub(crate) fn capability_token_to_js(tok: &CapabilityTokenData) -> JsValue {
    let arr = Array::new_with_length(4);
    arr.set(0, Uint8Array::from(tok.protected_header.as_slice()).into());
    let hdr = Object::new();
    if let Some(alg) = tok.alg {
        prop_set(&hdr, "1", &JsValue::from_f64(alg as f64));
    }
    if let Some(ref kid) = tok.kid {
        prop_set(&hdr, "4", &Uint8Array::from(kid.as_slice()).into());
    }
    arr.set(1, hdr.into());
    match tok.payload {
        Some(ref p) => arr.set(2, Uint8Array::from(p.as_slice()).into()),
        None => arr.set(2, JsValue::NULL),
    }
    arr.set(3, Uint8Array::from(tok.signature.as_slice()).into());
    arr.into()
}

fn parse_serialized_token_js(val: &JsValue) -> Result<SerializedCapabilityToken, String> {
    let ov = js_to_ordered_value(val)?;
    SerializedCapabilityToken::from_json_value(&ov)
        .ok_or_else(|| "invalid SerializedCapabilityToken".to_owned())
}

fn token_map_to_js(pairs: &[(String, SerializedCapabilityToken)]) -> JsValue {
    let obj = Object::new();
    for (k, serialized) in pairs {
        let cap = deserialize_token(serialized);
        prop_set(&obj, k, &capability_token_to_js(&cap));
    }
    obj.into()
}

fn guard_closure<'a>(guard: &'a Function) -> impl FnMut(&OrderedJsonValue) -> bool + 'a {
    move |val: &OrderedJsonValue| {
        let Ok(js_val) = ordered_value_to_js(val) else {
            return false;
        };
        guard
            .call1(&JsValue::UNDEFINED, &js_val)
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
}

// ─── data_directory.ts ───────────────────────────────────────────────────────

#[wasm_bindgen(js_name = resolveDataDir)]
pub fn wasm_resolve_data_dir(host_js: &JsValue, options: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let mut explicit_dir: Option<String> = None;
    let mut env_override: Option<Option<String>> = None;

    if !options.is_undefined() && !options.is_null() {
        let dir_val = prop_get(options, "dir").unwrap_or(JsValue::UNDEFINED);
        if !dir_val.is_undefined() && !dir_val.is_null() {
            explicit_dir = dir_val.as_string();
        }
        let env_val = prop_get(options, "env").unwrap_or(JsValue::UNDEFINED);
        if !env_val.is_undefined() && !env_val.is_null() {
            let v = prop_get(&env_val, DATA_DIR_ENV_VAR).unwrap_or(JsValue::UNDEFINED);
            env_override = Some(v.as_string());
        }
    }

    let env_ref = env_override.as_ref().map(|opt| opt.as_deref());
    match resolve_data_dir(&host, explicit_dir.as_deref(), env_ref) {
        Ok(dir) => Ok(ok_js(&JsValue::from_str(&dir))),
        Err(msg) => Ok(err_msg(&msg)),
    }
}

// ─── atomic_file.ts ──────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = writeFileAtomic)]
pub fn wasm_write_file_atomic(
    host_js: &JsValue,
    file_path: &str,
    content: &str,
    mode: u32,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match write_file_atomic(&host, file_path, content, mode) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = createFileExclusive)]
pub fn wasm_create_file_exclusive(
    host_js: &JsValue,
    file_path: &str,
    content: &str,
    mode: u32,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match create_file_exclusive(&host, file_path, content, mode) {
        Ok(created) => Ok(ok_js(&JsValue::from_bool(created))),
        Err(e) => Ok(err_host(&e)),
    }
}

// ─── pid_lock_file.ts & ledger_lock.ts ───────────────────────────────────────

#[wasm_bindgen(js_name = isPidAlive)]
pub fn wasm_is_pid_alive(host_js: &JsValue, pid: f64) -> Result<bool, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    if !pid.is_finite() || pid < 0.0 || pid > f64::from(u32::MAX) {
        return Ok(false);
    }
    Ok(host.is_pid_alive(pid as u32))
}

#[wasm_bindgen(js_name = liveLockHolder)]
pub fn wasm_live_lock_holder(host_js: &JsValue, lock_file: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match live_lock_holder(&host, lock_file) {
        Ok(Some(pid)) => Ok(ok_js(&JsValue::from_f64(f64::from(pid)))),
        Ok(None) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = tryAcquireLock)]
pub fn wasm_try_acquire_lock(host_js: &JsValue, lock_file: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match try_acquire_lock(&host, lock_file) {
        Ok(AcquireLockResult::Acquired) => {
            let obj = Object::new();
            prop_set(&obj, "acquired", &JsValue::TRUE);
            Ok(ok_js(&obj.into()))
        }
        Ok(AcquireLockResult::Busy { held_by }) => {
            let obj = Object::new();
            prop_set(&obj, "acquired", &JsValue::FALSE);
            prop_set(
                &obj,
                "heldBy",
                &held_by.map_or(JsValue::UNDEFINED, |p| JsValue::from_f64(f64::from(p))),
            );
            Ok(ok_js(&obj.into()))
        }
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = releaseLockFile)]
pub fn wasm_release_lock_file(host_js: &JsValue, lock_file: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match release_lock_file(&host, lock_file) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = writeLockFor)]
pub fn wasm_write_lock_for(file: &str) -> String {
    write_lock_for(file)
}

#[wasm_bindgen(js_name = writeLockDeadline)]
pub fn wasm_write_lock_deadline(host_js: &JsValue) -> Result<f64, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    Ok(host.now_ms().saturating_add(WRITE_LOCK_WAIT_MS) as f64)
}

#[wasm_bindgen(js_name = writeLockStep)]
pub fn wasm_write_lock_step(
    host_js: &JsValue,
    file: &str,
    deadline_ms: f64,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let deadline = deadline_ms.max(0.0) as u64;
    let waiter = WriteLockWaiter::with_deadline(file, deadline);
    match waiter.step(&host) {
        Ok(WriteLockStep::Acquired) => {
            let obj = Object::new();
            prop_set(&obj, "status", &JsValue::from_str("acquired"));
            Ok(ok_js(&obj.into()))
        }
        Ok(WriteLockStep::Wait { delay_ms }) => {
            let obj = Object::new();
            prop_set(&obj, "status", &JsValue::from_str("wait"));
            prop_set(&obj, "delayMs", &JsValue::from_f64(delay_ms as f64));
            Ok(ok_js(&obj.into()))
        }
        Ok(WriteLockStep::TimedOut(err)) => Ok(err_write_lock_timeout(&err)),
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = ledgerLockDeadline)]
pub fn wasm_ledger_lock_deadline(host_js: &JsValue) -> Result<f64, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    Ok(host.now_ms().saturating_add(LEDGER_LOCK_WAIT_MS) as f64)
}

#[wasm_bindgen(js_name = ledgerLockStep)]
pub fn wasm_ledger_lock_step(
    host_js: &JsValue,
    lock_file: &str,
    deadline_ms: f64,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let deadline = deadline_ms.max(0.0) as u64;
    let claimer = LedgerLockClaimer::with_deadline(lock_file, deadline);
    match claimer.step(&host) {
        Ok(LedgerLockStep::Acquired) => {
            let obj = Object::new();
            prop_set(&obj, "status", &JsValue::from_str("acquired"));
            Ok(ok_js(&obj.into()))
        }
        Ok(LedgerLockStep::Wait { delay_ms }) => {
            let obj = Object::new();
            prop_set(&obj, "status", &JsValue::from_str("wait"));
            prop_set(&obj, "delayMs", &JsValue::from_f64(delay_ms as f64));
            Ok(ok_js(&obj.into()))
        }
        Ok(LedgerLockStep::TimedOut { message }) => Ok(err_msg(&message)),
        Err(e) => Ok(err_host(&e)),
    }
}

// ─── identity.ts ─────────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = generateIdentity)]
pub fn wasm_generate_identity(host_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match generate_identity(&host) {
        Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
        Err(e) => Ok(err_msg(&e.message)),
    }
}

#[wasm_bindgen(js_name = certifyKeyPair)]
pub fn wasm_certify_key_pair(host_js: &JsValue, private_key_pem: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match certify_key_pair(&host, private_key_pem) {
        Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
        Err(e) => Ok(err_msg(&e.message)),
    }
}

#[wasm_bindgen(js_name = getCertificateFingerprint)]
pub fn wasm_get_certificate_fingerprint(certificate: &str) -> String {
    get_certificate_fingerprint(certificate)
}

#[wasm_bindgen(js_name = fingerprintDer)]
pub fn wasm_fingerprint_der(der: &[u8]) -> String {
    fingerprint_der(der)
}

#[wasm_bindgen(js_name = rawPublicKeyFromPrivateKey)]
pub fn wasm_raw_public_key_from_private_key(private_key_pem: &str) -> JsValue {
    match raw_public_key_from_private_key(private_key_pem) {
        Ok(bytes) => ok_js(&Uint8Array::from(bytes.as_slice()).into()),
        Err(e) => err_msg(&e.message),
    }
}

#[wasm_bindgen(js_name = pkcs8DerFromPrivateKey)]
pub fn wasm_pkcs8_der_from_private_key(private_key_pem: &str) -> JsValue {
    match pkcs8_der_from_private_key(private_key_pem) {
        Ok(bytes) => ok_js(&Uint8Array::from(bytes.as_slice()).into()),
        Err(e) => err_msg(&e.message),
    }
}

#[wasm_bindgen(js_name = deriveDeviceId)]
pub fn wasm_derive_device_id(private_key_pem: &str) -> JsValue {
    match derive_device_id(private_key_pem) {
        Ok(id) => ok_js(&Uint8Array::from(id.as_slice()).into()),
        Err(e) => err_msg(&e.message),
    }
}

// ─── issuer_identity_file.ts ─────────────────────────────────────────────────

#[wasm_bindgen(js_name = isStoredIssuerKey)]
pub fn wasm_is_stored_issuer_key(value: &JsValue) -> bool {
    let Ok(ov) = js_to_ordered_value(value) else {
        return false;
    };
    is_stored_issuer_key(&ov)
}

#[wasm_bindgen(js_name = readIssuerRecord)]
pub fn wasm_read_issuer_record(
    host_js: &JsValue,
    file: &str,
    guard: &Function,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let mut cb = guard_closure(guard);
    match read_issuer_record(&host, file, &mut cb) {
        Ok(None) => Ok(ok_js(&JsValue::UNDEFINED)),
        Ok(Some(obj)) => match ordered_value_to_js(&OrderedJsonValue::Object(obj)) {
            Ok(v) => Ok(ok_js(&v)),
            Err(m) => Ok(err_msg(&m)),
        },
        Err(e) => Ok(err_issuer(&e)),
    }
}

#[wasm_bindgen(js_name = writeIssuerRecord)]
pub fn wasm_write_issuer_record(
    host_js: &JsValue,
    file: &str,
    record: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let obj = match js_to_ordered_object(record) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match write_issuer_record(&host, file, &obj) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = issuerPeerIdentity)]
pub fn wasm_issuer_peer_identity(stored: &JsValue) -> JsValue {
    let obj = match js_to_ordered_object(stored) {
        Ok(o) => o,
        Err(m) => return err_msg(&m),
    };
    match issuer_peer_identity(&obj) {
        Ok(id) => ok_js(&peer_identity_to_js(&id)),
        Err(m) => err_msg(&m),
    }
}

#[wasm_bindgen(js_name = issuerKeyRecord)]
pub fn wasm_issuer_key_record(host_js: &JsValue, identity: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let private_key = match required_str_prop(identity, "privateKey") {
        Ok(v) => v,
        Err(m) => return Ok(err_msg(&m)),
    };
    let certificate = match required_str_prop(identity, "certificate") {
        Ok(v) => v,
        Err(m) => return Ok(err_msg(&m)),
    };
    let fingerprint = optional_str_prop(identity, "fingerprint")
        .ok()
        .flatten()
        .unwrap_or_default();
    let rec = issuer_key_record(
        &host,
        &PeerIdentity {
            private_key,
            certificate,
            fingerprint,
            device_id: [0u8; 32],
        },
    );
    match ordered_value_to_js(&OrderedJsonValue::Object(rec)) {
        Ok(js_rec) => Ok(ok_js(&js_rec)),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = loadOrCreateIssuerIdentity)]
pub fn wasm_load_or_create_issuer_identity(
    host_js: &JsValue,
    file: &str,
    guard: &Function,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let mut cb = guard_closure(guard);
    match load_or_create_issuer_identity(&host, file, &mut cb) {
        Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
        Err(e) => Ok(err_issuer(&e)),
    }
}

// ─── identity_store.ts ───────────────────────────────────────────────────────

#[wasm_bindgen(js_name = isSerializedCapabilityToken)]
pub fn wasm_is_serialized_capability_token(value: &JsValue) -> bool {
    let Ok(ov) = js_to_ordered_value(value) else {
        return false;
    };
    is_serialized_capability_token(&ov)
}

#[wasm_bindgen(js_name = serializeToken)]
pub fn wasm_serialize_token(token: &JsValue) -> JsValue {
    let cap = match parse_capability_token_js(token) {
        Ok(c) => c,
        Err(m) => return err_msg(&m),
    };
    let serialized = serialize_token(&cap);
    match ordered_value_to_js(&serialized.to_json_value()) {
        Ok(js_val) => ok_js(&js_val),
        Err(m) => err_msg(&m),
    }
}

#[wasm_bindgen(js_name = deserializeToken)]
pub fn wasm_deserialize_token(serialized: &JsValue) -> JsValue {
    let parsed = match parse_serialized_token_js(serialized) {
        Ok(s) => s,
        Err(m) => return err_msg(&m),
    };
    ok_js(&capability_token_to_js(&deserialize_token(&parsed)))
}

#[wasm_bindgen(js_name = oplogDirFor)]
pub fn wasm_oplog_dir_for(host_js: &JsValue, slot_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    match oplog_dir_for(&host, &slot) {
        Ok(dir) => Ok(ok_js(&JsValue::from_str(&dir))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = slotIdentityFile)]
pub fn wasm_slot_identity_file(host_js: &JsValue, slot_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    match slot_identity_file(&host, &slot) {
        Ok(path) => Ok(ok_js(&JsValue::from_str(&path))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = loadOrCreateIdentity)]
pub fn wasm_load_or_create_identity(
    host_js: &JsValue,
    slot_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(
        |store| match load_or_create_identity(&mut store.borrow_mut(), &host, &slot) {
            Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
            Err(e) => Ok(err_store(&e)),
        },
    )
}

#[wasm_bindgen(js_name = probeSlotOwner)]
pub fn wasm_probe_slot_owner(host_js: &JsValue, slot_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    match probe_slot_owner(&host, &slot) {
        Ok(Some(pid)) => Ok(ok_js(&JsValue::from_f64(f64::from(pid)))),
        Ok(None) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = loadIdentityForFront)]
pub fn wasm_load_identity_for_front(
    host_js: &JsValue,
    slot_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(
        |store| match load_identity_for_front(&mut store.borrow_mut(), &host, &slot) {
            Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
            Err(e) => Ok(err_store(&e)),
        },
    )
}

#[wasm_bindgen(js_name = releaseIdentityLock)]
pub fn wasm_release_identity_lock(
    host_js: &JsValue,
    slot_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    match release_identity_lock(&host, &slot) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = concurrentCreateDeadline)]
pub fn wasm_concurrent_create_deadline(host_js: &JsValue) -> Result<f64, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    Ok(host.now_ms().saturating_add(CONCURRENT_CREATE_WAIT_MS) as f64)
}

#[wasm_bindgen(js_name = concurrentCreateStep)]
pub fn wasm_concurrent_create_step(
    host_js: &JsValue,
    slot_js: &JsValue,
    deadline_ms: f64,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    let deadline = deadline_ms.max(0.0) as u64;
    let waiter = match ConcurrentCreateWaiter::for_slot_with_deadline(&host, &slot, deadline) {
        Ok(w) => w,
        Err(m) => return Ok(err_msg(&m)),
    };
    match waiter.step(&host) {
        Ok(ConcurrentCreateStep::Done) => {
            let obj = Object::new();
            prop_set(&obj, "status", &JsValue::from_str("done"));
            Ok(ok_js(&obj.into()))
        }
        Ok(ConcurrentCreateStep::Wait { delay_ms }) => {
            let obj = Object::new();
            prop_set(&obj, "status", &JsValue::from_str("wait"));
            prop_set(&obj, "delayMs", &JsValue::from_f64(delay_ms as f64));
            Ok(ok_js(&obj.into()))
        }
        Err(e) => Ok(err_host(&e)),
    }
}

#[wasm_bindgen(js_name = isSlotEphemeral)]
pub fn wasm_is_slot_ephemeral(host_js: &JsValue, slot_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(
        |store| match is_slot_ephemeral(&store.borrow(), &host, &slot) {
            Ok(b) => Ok(ok_js(&JsValue::from_bool(b))),
            Err(m) => Ok(err_msg(&m)),
        },
    )
}

#[wasm_bindgen(js_name = loadRoomTokens)]
pub fn wasm_load_room_tokens(host_js: &JsValue, slot_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(
        |store| match load_room_tokens(&store.borrow(), &host, &slot) {
            Ok(pairs) => Ok(ok_js(&token_map_to_js(&pairs))),
            Err(m) => Ok(err_msg(&m)),
        },
    )
}

#[wasm_bindgen(js_name = applySaveRoomToken)]
pub fn wasm_apply_save_room_token(
    host_js: &JsValue,
    slot_js: &JsValue,
    room_path: &str,
    token_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    let cap = match parse_capability_token_js(token_js) {
        Ok(c) => c,
        Err(m) => return Ok(err_msg(&m)),
    };
    let serialized = serialize_token(&cap);
    SLOT_STORE.with(|store| {
        match apply_save_room_token(
            &mut store.borrow_mut(),
            &host,
            &slot,
            room_path,
            &serialized,
        ) {
            Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
            Err(e) => Ok(err_store(&e)),
        }
    })
}

#[wasm_bindgen(js_name = applyDeleteRoomToken)]
pub fn wasm_apply_delete_room_token(
    host_js: &JsValue,
    slot_js: &JsValue,
    room_path: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(|store| {
        match apply_delete_room_token(&mut store.borrow_mut(), &host, &slot, room_path) {
            Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
            Err(e) => Ok(err_store(&e)),
        }
    })
}

#[wasm_bindgen(js_name = loadGroupTokens)]
pub fn wasm_load_group_tokens(host_js: &JsValue, slot_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(
        |store| match load_group_tokens(&store.borrow(), &host, &slot) {
            Ok(pairs) => Ok(ok_js(&token_map_to_js(&pairs))),
            Err(m) => Ok(err_msg(&m)),
        },
    )
}

#[wasm_bindgen(js_name = applySaveGroupToken)]
pub fn wasm_apply_save_group_token(
    host_js: &JsValue,
    slot_js: &JsValue,
    group_path: &str,
    token_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    let cap = match parse_capability_token_js(token_js) {
        Ok(c) => c,
        Err(m) => return Ok(err_msg(&m)),
    };
    let serialized = serialize_token(&cap);
    SLOT_STORE.with(|store| {
        match apply_save_group_token(
            &mut store.borrow_mut(),
            &host,
            &slot,
            group_path,
            &serialized,
        ) {
            Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
            Err(e) => Ok(err_store(&e)),
        }
    })
}

#[wasm_bindgen(js_name = applyDeleteGroupToken)]
pub fn wasm_apply_delete_group_token(
    host_js: &JsValue,
    slot_js: &JsValue,
    group_path: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(|store| {
        match apply_delete_group_token(&mut store.borrow_mut(), &host, &slot, group_path) {
            Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
            Err(e) => Ok(err_store(&e)),
        }
    })
}

#[wasm_bindgen(js_name = loadIssuedRoomGrant)]
pub fn wasm_load_issued_room_grant(
    host_js: &JsValue,
    slot_js: &JsValue,
    room_path: &str,
    member_device_hex: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(|store| {
        match load_issued_room_grant(&store.borrow(), &host, &slot, room_path, member_device_hex) {
            Ok(Some(bytes)) => Ok(ok_js(&Uint8Array::from(bytes.as_slice()).into())),
            Ok(None) => Ok(ok_js(&JsValue::UNDEFINED)),
            Err(m) => Ok(err_msg(&m)),
        }
    })
}

#[wasm_bindgen(js_name = applySaveIssuedRoomGrant)]
pub fn wasm_apply_save_issued_room_grant(
    host_js: &JsValue,
    slot_js: &JsValue,
    room_path: &str,
    member_device_hex: &str,
    token_id: &[u8],
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(|store| {
        match apply_save_issued_room_grant(
            &mut store.borrow_mut(),
            &host,
            &slot,
            room_path,
            member_device_hex,
            token_id,
        ) {
            Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
            Err(e) => Ok(err_store(&e)),
        }
    })
}

#[wasm_bindgen(js_name = applyDeleteIssuedRoomGrant)]
pub fn wasm_apply_delete_issued_room_grant(
    host_js: &JsValue,
    slot_js: &JsValue,
    room_path: &str,
    member_device_hex: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    SLOT_STORE.with(|store| {
        match apply_delete_issued_room_grant(
            &mut store.borrow_mut(),
            &host,
            &slot,
            room_path,
            member_device_hex,
        ) {
            Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
            Err(e) => Ok(err_store(&e)),
        }
    })
}

fn str_list_to_js_array(items: &[String]) -> Array {
    let arr = Array::new();
    for item in items {
        arr.push(&JsValue::from_str(item));
    }
    arr
}

fn parse_str_array(val: &JsValue, key: &str) -> Vec<String> {
    let Ok(arr_val) = prop_get(val, key) else {
        return Vec::new();
    };
    if !Array::is_array(&arr_val) {
        return Vec::new();
    }
    let arr = Array::from(&arr_val);
    let mut out = Vec::with_capacity(arr.length() as usize);
    for idx in 0..arr.length() {
        if let Some(s) = arr.get(idx).as_string() {
            out.push(s);
        }
    }
    out
}

#[wasm_bindgen(js_name = loadGatewayTrust)]
pub fn wasm_load_gateway_trust(
    host_js: &JsValue,
    location_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let dir = optional_str_prop(location_js, "dir").unwrap_or(None);
    let data_dir = optional_str_prop(location_js, "dataDir").unwrap_or(None);
    match load_gateway_trust(&host, dir.as_deref(), data_dir.as_deref()) {
        Ok(trust) => {
            let obj = Object::new();
            prop_set(
                &obj,
                "devices",
                &str_list_to_js_array(&trust.devices).into(),
            );
            prop_set(
                &obj,
                "principals",
                &str_list_to_js_array(&trust.principals).into(),
            );
            prop_set(
                &obj,
                "machines",
                &str_list_to_js_array(&trust.machines).into(),
            );
            Ok(ok_js(&obj.into()))
        }
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = saveGatewayTrust)]
pub fn wasm_save_gateway_trust(
    host_js: &JsValue,
    location_js: &JsValue,
    trust_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let dir = optional_str_prop(location_js, "dir").unwrap_or(None);
    let data_dir = optional_str_prop(location_js, "dataDir").unwrap_or(None);
    let trust = LoadedGatewayTrust {
        devices: parse_str_array(trust_js, "devices"),
        principals: parse_str_array(trust_js, "principals"),
        machines: parse_str_array(trust_js, "machines"),
    };
    match save_gateway_trust(&host, dir.as_deref(), data_dir.as_deref(), &trust) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = gatewayTrustStamp)]
pub fn wasm_gateway_trust_stamp(
    host_js: &JsValue,
    location_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let dir = optional_str_prop(location_js, "dir").unwrap_or(None);
    let data_dir = optional_str_prop(location_js, "dataDir").unwrap_or(None);
    match gateway_trust_stamp(&host, dir.as_deref(), data_dir.as_deref()) {
        Ok(stamp) => Ok(ok_js(&JsValue::from_str(&stamp))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = loadConnectionCodeLedger)]
pub fn wasm_load_connection_code_ledger(
    host_js: &JsValue,
    slot_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    match load_connection_code_ledger(&host, &slot) {
        Ok(ledger) => {
            let issued_obj = Object::new();
            for (nonce, rec) in ledger.issued {
                let entry = Object::new();
                prop_set(&entry, "expiresAt", &JsValue::from_str(&rec.expires_at));
                prop_set(&entry, "deviceId", &JsValue::from_str(&rec.device_id));
                if let Some(sig) = rec.signature {
                    prop_set(&entry, "signature", &JsValue::from_str(&sig));
                }
                prop_set(&issued_obj, &nonce, &entry.into());
            }
            let redeemed_obj = Object::new();
            for (nonce, exp) in ledger.redeemed {
                prop_set(&redeemed_obj, &nonce, &JsValue::from_str(&exp));
            }
            let root = Object::new();
            prop_set(&root, "issued", &issued_obj.into());
            prop_set(&root, "redeemed", &redeemed_obj.into());
            Ok(ok_js(&root.into()))
        }
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = saveConnectionCodeLedger)]
pub fn wasm_save_connection_code_ledger(
    host_js: &JsValue,
    slot_js: &JsValue,
    ledger_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let slot = match parse_identity_slot(slot_js) {
        Ok(s) => s,
        Err(m) => return Ok(err_msg(&m)),
    };
    let ov = match js_to_ordered_object(ledger_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    let mut issued = Vec::new();
    if let Some(iss_obj) = ov.get("issued").and_then(OrderedJsonValue::as_object) {
        for (nonce, val) in iss_obj.entries() {
            if let Some(rec_obj) = val.as_object()
                && let (Some(expires_at), Some(device_id)) =
                    (rec_obj.get_str("expiresAt"), rec_obj.get_str("deviceId"))
            {
                issued.push((
                    nonce.clone(),
                    StoredConnectionCode {
                        expires_at: expires_at.to_owned(),
                        device_id: device_id.to_owned(),
                        signature: rec_obj.get_str("signature").map(str::to_owned),
                    },
                ));
            }
        }
    }
    let mut redeemed = Vec::new();
    if let Some(red_obj) = ov.get("redeemed").and_then(OrderedJsonValue::as_object) {
        for (nonce, val) in red_obj.entries() {
            if let Some(exp) = val.as_str() {
                redeemed.push((nonce.clone(), exp.to_owned()));
            }
        }
    }
    match save_connection_code_ledger(&host, &slot, &ConnectionCodeLedgerData { issued, redeemed })
    {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(m) => Ok(err_msg(&m)),
    }
}

// ─── user_identity.ts ────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = userIdentityDir)]
pub fn wasm_user_identity_dir(host_js: &JsValue, options_js: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match user_identity_dir(&host, opts.as_ref()) {
        Ok(d) => Ok(ok_js(&JsValue::from_str(&d))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = userIdentityFile)]
pub fn wasm_user_identity_file(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match user_identity_file(&host, opts.as_ref()) {
        Ok(f) => Ok(ok_js(&JsValue::from_str(&f))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = loadOrCreateUserIdentity)]
pub fn wasm_load_or_create_user_identity(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match load_or_create_user_identity(&host, opts.as_ref()) {
        Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = readExistingLedgerWriterNonce)]
pub fn wasm_read_existing_ledger_writer_nonce(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match read_existing_ledger_writer_nonce(&host, opts.as_ref()) {
        Ok(Some(bytes)) => Ok(ok_js(&Uint8Array::from(bytes.as_slice()).into())),
        Ok(None) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = applyLedgerWriterNonce)]
pub fn wasm_apply_ledger_writer_nonce(
    host_js: &JsValue,
    options_js: &JsValue,
    nonce: &[u8],
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match apply_ledger_writer_nonce(&host, opts.as_ref(), nonce) {
        Ok(bytes) => Ok(ok_js(&Uint8Array::from(bytes.as_slice()).into())),
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = readLegacyIssuedGrants)]
pub fn wasm_read_legacy_issued_grants(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match read_legacy_issued_grants(&host, opts.as_ref()) {
        Ok(grants) => {
            let arr = Array::new();
            for g in grants {
                let item = Object::new();
                prop_set(&item, "kind", &JsValue::from_str(g.kind.as_str()));
                prop_set(&item, "subject", &JsValue::from_str(&g.subject));
                prop_set(
                    &item,
                    "tokenId",
                    &Uint8Array::from(g.token_id.as_slice()).into(),
                );
                arr.push(&item);
            }
            Ok(ok_js(&arr.into()))
        }
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = applyClearLegacyIssuedGrants)]
pub fn wasm_apply_clear_legacy_issued_grants(
    host_js: &JsValue,
    options_js: &JsValue,
    migrated_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    let arr = Array::from(migrated_js);
    let mut migrated = Vec::with_capacity(arr.length() as usize);
    for idx in 0..arr.length() {
        let entry = arr.get(idx);
        let kind_str = match required_str_prop(&entry, "kind") {
            Ok(s) => s,
            Err(m) => return Ok(err_msg(&m)),
        };
        let kind = match kind_str.as_str() {
            "device" => LegacyGrantKind::Device,
            "dm" => LegacyGrantKind::Dm,
            _ => return Ok(err_msg("invalid legacy grant kind")),
        };
        let subject = match required_str_prop(&entry, "subject") {
            Ok(s) => s,
            Err(m) => return Ok(err_msg(&m)),
        };
        let token_id_js = prop_get(&entry, "tokenId").unwrap_or(JsValue::UNDEFINED);
        let token_id = Uint8Array::new(&token_id_js).to_vec();
        migrated.push(LegacyIssuedGrant {
            kind,
            subject,
            token_id,
        });
    }
    match apply_clear_legacy_issued_grants(&host, opts.as_ref(), &migrated) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = loadUserDisplayName)]
pub fn wasm_load_user_display_name(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match load_user_display_name(&host, opts.as_ref()) {
        Ok(Some(n)) => Ok(ok_js(&JsValue::from_str(&n))),
        Ok(None) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = applySaveUserDisplayName)]
pub fn wasm_apply_save_user_display_name(
    host_js: &JsValue,
    options_js: &JsValue,
    display_name: Option<String>,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match apply_save_user_display_name(&host, opts.as_ref(), display_name.as_deref()) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = readAccountContents)]
pub fn wasm_read_account_contents(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match read_account_contents(&host, opts.as_ref()) {
        Ok(c) => {
            let obj = Object::new();
            prop_set(&obj, "privateKey", &JsValue::from_str(&c.private_key));
            if let Some(name) = c.display_name {
                prop_set(&obj, "displayName", &JsValue::from_str(&name));
            }
            Ok(ok_js(&obj.into()))
        }
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = replacedUserIdentityFile)]
pub fn wasm_replaced_user_identity_file(
    host_js: &JsValue,
    options_js: &JsValue,
    replaced_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    let dev_val = prop_get(replaced_js, "deviceId").unwrap_or(JsValue::UNDEFINED);
    let dev_vec = Uint8Array::new(&dev_val).to_vec();
    let Ok(device_id) = <[u8; 32]>::try_from(dev_vec.as_slice()) else {
        return Ok(err_msg("deviceId must be 32 bytes"));
    };
    let dummy = PeerIdentity {
        private_key: String::new(),
        certificate: String::new(),
        fingerprint: String::new(),
        device_id,
    };
    match replaced_user_identity_file(&host, opts.as_ref(), &dummy) {
        Ok(p) => Ok(ok_js(&JsValue::from_str(&p))),
        Err(m) => Ok(err_msg(&m)),
    }
}

fn parse_account_contents(val: &JsValue) -> Result<AccountContents, String> {
    Ok(AccountContents {
        private_key: required_str_prop(val, "privateKey")?,
        display_name: optional_str_prop(val, "displayName")?,
    })
}

#[wasm_bindgen(js_name = prepareImportAccountKey)]
pub fn wasm_prepare_import_account_key(
    host_js: &JsValue,
    options_js: &JsValue,
    contents_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    let contents = match parse_account_contents(contents_js) {
        Ok(c) => c,
        Err(m) => return Ok(err_msg(&m)),
    };
    match prepare_import_account_key(&host, opts.as_ref(), &contents) {
        Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
        Err(e) => Ok(err_user(&e)),
    }
}

#[wasm_bindgen(js_name = applyImportAccountKey)]
pub fn wasm_apply_import_account_key(
    host_js: &JsValue,
    options_js: &JsValue,
    contents_js: &JsValue,
    imported_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_user_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    let contents = match parse_account_contents(contents_js) {
        Ok(c) => c,
        Err(m) => return Ok(err_msg(&m)),
    };
    let dev_val = prop_get(imported_js, "deviceId").unwrap_or(JsValue::UNDEFINED);
    let dev_vec = Uint8Array::new(&dev_val).to_vec();
    let Ok(device_id) = <[u8; 32]>::try_from(dev_vec.as_slice()) else {
        return Ok(err_msg("imported.deviceId must be 32 bytes"));
    };
    let imported = PeerIdentity {
        private_key: required_str_prop(imported_js, "privateKey").unwrap_or_default(),
        certificate: required_str_prop(imported_js, "certificate").unwrap_or_default(),
        fingerprint: required_str_prop(imported_js, "fingerprint").unwrap_or_default(),
        device_id,
    };
    match apply_import_account_key(&host, opts.as_ref(), &contents, &imported) {
        Ok(res) => {
            let out = Object::new();
            prop_set(&out, "identity", &peer_identity_to_js(&res.identity));
            if let Some(rf) = res.replaced_file {
                prop_set(&out, "replacedFile", &JsValue::from_str(&rf));
            }
            Ok(ok_js(&out.into()))
        }
        Err(e) => Ok(err_user(&e)),
    }
}

// ─── machine_identity.ts ─────────────────────────────────────────────────────

#[wasm_bindgen(js_name = machineIdentityFile)]
pub fn wasm_machine_identity_file(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_machine_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match machine_identity_file(&host, opts.as_ref()) {
        Ok(f) => Ok(ok_js(&JsValue::from_str(&f))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = loadOrCreateMachineIdentity)]
pub fn wasm_load_or_create_machine_identity(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_machine_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match load_or_create_machine_identity(&host, opts.as_ref()) {
        Ok(id) => Ok(ok_js(&peer_identity_to_js(&id))),
        Err(e) => Ok(err_issuer(&e)),
    }
}

#[wasm_bindgen(js_name = loadMachineDisplayName)]
pub fn wasm_load_machine_display_name(
    host_js: &JsValue,
    options_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_machine_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match load_machine_display_name(&host, opts.as_ref()) {
        Ok(Some(n)) => Ok(ok_js(&JsValue::from_str(&n))),
        Ok(None) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_issuer(&e)),
    }
}

#[wasm_bindgen(js_name = applySaveMachineDisplayName)]
pub fn wasm_apply_save_machine_display_name(
    host_js: &JsValue,
    options_js: &JsValue,
    display_name: Option<String>,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let opts = match parse_machine_options(options_js) {
        Ok(o) => o,
        Err(m) => return Ok(err_msg(&m)),
    };
    match apply_save_machine_display_name(&host, opts.as_ref(), display_name.as_deref()) {
        Ok(()) => Ok(ok_js(&JsValue::UNDEFINED)),
        Err(e) => Ok(err_issuer(&e)),
    }
}

// ─── petnames.ts ─────────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = petnamesFilePath)]
pub fn wasm_petnames_file_path(
    host_js: &JsValue,
    location_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    let loc = PetnamesLocation {
        dir: optional_str_prop(location_js, "dir").unwrap_or(None),
        data_dir: optional_str_prop(location_js, "dataDir").unwrap_or(None),
    };
    match petnames_file_path(&host, &loc) {
        Ok(file) => Ok(ok_js(&JsValue::from_str(&file))),
        Err(m) => Ok(err_msg(&m)),
    }
}

#[wasm_bindgen(js_name = petnamesListFile)]
pub fn wasm_petnames_list_file(host_js: &JsValue, file: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match petnames_list_file(&host, file) {
        Ok(pairs) => {
            let outer = Array::new();
            for (k, v) in pairs {
                let pair = Array::new_with_length(2);
                pair.set(0, JsValue::from_str(&k));
                pair.set(1, JsValue::from_str(&v));
                outer.push(&pair);
            }
            Ok(ok_js(&outer.into()))
        }
        Err(e) => Ok(err_petnames(&e)),
    }
}

#[wasm_bindgen(js_name = petnamesSetFile)]
pub fn wasm_petnames_set_file(
    host_js: &JsValue,
    file: &str,
    device_hex: &str,
    name: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match petnames_set_file(&host, file, device_hex, name) {
        Ok(label) => Ok(ok_js(&JsValue::from_str(&label))),
        Err(e) => Ok(err_petnames(&e)),
    }
}

#[wasm_bindgen(js_name = petnamesClearFile)]
pub fn wasm_petnames_clear_file(
    host_js: &JsValue,
    file: &str,
    device_hex: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host_js)?;
    let host = JsHost(&host_obj);
    match petnames_clear_file(&host, file, device_hex) {
        Ok(removed) => Ok(ok_js(&JsValue::from_bool(removed))),
        Err(e) => Ok(err_petnames(&e)),
    }
}

#[wasm_bindgen(js_name = petnamesValidateSet)]
pub fn wasm_petnames_validate_set(device_hex: &str, name: &str) -> JsValue {
    match validate_petname_set(device_hex, name) {
        Ok((device, label)) => {
            let pair = Array::new_with_length(2);
            pair.set(0, JsValue::from_str(&device));
            pair.set(1, JsValue::from_str(&label));
            ok_js(&pair.into())
        }
        Err(e) => err_petnames(&e),
    }
}
