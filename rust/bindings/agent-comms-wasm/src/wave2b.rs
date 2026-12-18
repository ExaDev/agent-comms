//! Wasm bindings for Wave 2B (`#498` + `#499`): account bundles, PGP keyserver,
//! gateway trust, connection code ledger, and `FileStore`.

use std::cell::RefCell;
use std::collections::HashSet;

use agent_comms_core::account_bundle::{
    AccountContents, AccountInviteSecret, open_account_bundle, open_account_key_from_invite,
    seal_account_bundle, seal_account_key_for_invite,
};
use agent_comms_core::comms_store::{
    AgentPatch, CreateRoomOptions, RegisterAgentOptions, SendRoomMessageOptions, SentDm,
    SentRoomMessage, StoreError,
};
use agent_comms_core::connection_code::{
    ConnectionCodeInvalidReason, ConnectionCodeLedger, ConnectionCodeOpError, PgpVerifyResult,
    RedeemStep,
};
use agent_comms_core::file_store::FileStoreCore;
use agent_comms_core::gateway_trust::{
    FileGatewayTrustBackend, GatewayTrust, GatewayTrustBackend, GatewayTrustLocation, GroupKind,
    Voucher,
};
use agent_comms_core::identity_store::LoadedGatewayTrust;
use agent_comms_core::pgp_keyserver::{finish_keyserver_response, prepare_keyserver_request};
use agent_comms_types::{
    AgentStatus, CommsError, ConnectionCode, DeliveryEvent, RoomMessage, RoomType,
    StreamingBehavior, Visibility,
};
use js_sys::{Array, Function, Object};
use trilean_json_shape::Shape;
use wasm_bindgen::prelude::*;

use crate::wave2a::{
    JsHost, err_comms, err_host, err_msg, ok_js, optional_str_prop, parse_identity_slot, prop_get,
    prop_set, require_host, required_str_prop,
};
use crate::{js_to_shape, serde_to_js};

thread_local! {
    static REPORTED_DELIVERY_FILES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn to_js_err(message: &str) -> JsValue {
    js_sys::Error::new(message).into()
}

fn err_connection_code(reason: ConnectionCodeInvalidReason, message: &str) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::FALSE);
    prop_set(&obj, "kind", &JsValue::from_str("connection_code"));
    prop_set(&obj, "reason", &JsValue::from_str(reason.as_str()));
    prop_set(&obj, "message", &JsValue::from_str(message));
    obj.into()
}

fn err_store(err: &StoreError) -> JsValue {
    match err {
        StoreError::Comms(e) => err_comms(e),
        StoreError::Host(e) => err_host(e),
        StoreError::InvalidRecord(msg) => err_msg(msg),
    }
}

fn unwrap_comms<T, F>(res: Result<T, CommsError>, map_ok: F) -> JsValue
where
    F: FnOnce(T) -> JsValue,
{
    match res {
        Ok(val) => ok_js(&map_ok(val)),
        Err(err) => err_comms(&err),
    }
}

fn parse_account_contents_js(val: &JsValue) -> Result<AccountContents, String> {
    let private_key = required_str_prop(val, "privateKey")?;
    let display_name = optional_str_prop(val, "displayName")?;
    Ok(AccountContents {
        private_key,
        display_name,
    })
}

fn account_contents_to_js(contents: &AccountContents) -> JsValue {
    let obj = Object::new();
    prop_set(
        &obj,
        "privateKey",
        &JsValue::from_str(&contents.private_key),
    );
    if let Some(ref name) = contents.display_name {
        prop_set(&obj, "displayName", &JsValue::from_str(name));
    }
    obj.into()
}

fn parse_invite_secret_js(val: &JsValue) -> Result<AccountInviteSecret, String> {
    Ok(AccountInviteSecret {
        code: required_str_prop(val, "code")?,
        expires_at: required_str_prop(val, "expiresAt")?,
        device_id: required_str_prop(val, "deviceId")?,
    })
}

// ─── Account Bundles ─────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = sealAccountBundle)]
pub fn wasm_seal_account_bundle(
    host: &JsValue,
    contents: &JsValue,
    passphrase: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let parsed = match parse_account_contents_js(contents) {
        Ok(c) => c,
        Err(e) => return Ok(err_msg(&e)),
    };
    Ok(unwrap_comms(
        seal_account_bundle(&jh, &parsed, passphrase),
        |sealed| JsValue::from_str(&sealed),
    ))
}

#[wasm_bindgen(js_name = openAccountBundle)]
pub fn wasm_open_account_bundle(bundle: &str, passphrase: &str) -> JsValue {
    unwrap_comms(open_account_bundle(bundle, passphrase), |c| {
        account_contents_to_js(&c)
    })
}

#[wasm_bindgen(js_name = sealAccountKeyForInvite)]
pub fn wasm_seal_account_key_for_invite(
    host: &JsValue,
    contents: &JsValue,
    invite: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let parsed = match parse_account_contents_js(contents) {
        Ok(c) => c,
        Err(e) => return Ok(err_msg(&e)),
    };
    let inv = match parse_invite_secret_js(invite) {
        Ok(i) => i,
        Err(e) => return Ok(err_msg(&e)),
    };
    Ok(unwrap_comms(
        seal_account_key_for_invite(&jh, &parsed, &inv),
        |sealed| JsValue::from_str(&sealed),
    ))
}

#[wasm_bindgen(js_name = openAccountKeyFromInvite)]
pub fn wasm_open_account_key_from_invite(sealed: &str, invite: &JsValue) -> JsValue {
    let inv = match parse_invite_secret_js(invite) {
        Ok(i) => i,
        Err(e) => return err_msg(&e),
    };
    unwrap_comms(open_account_key_from_invite(sealed, &inv), |c| {
        account_contents_to_js(&c)
    })
}

// ─── PGP Keyserver ───────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = pgpKeyserverPrepare)]
pub fn wasm_pgp_keyserver_prepare(fingerprint: &str) -> JsValue {
    let req = prepare_keyserver_request(fingerprint);
    let obj = Object::new();
    prop_set(&obj, "segment", &JsValue::from_str(&req.segment));
    prop_set(&obj, "url", &JsValue::from_str(&req.url));
    obj.into()
}

#[wasm_bindgen(js_name = pgpKeyserverFinish)]
pub fn wasm_pgp_keyserver_finish(segment: &str, ok: bool, status: u16, body: String) -> JsValue {
    match finish_keyserver_response(segment, ok, status, body) {
        Ok(text) => ok_js(&JsValue::from_str(&text)),
        Err(msg) => err_msg(&msg),
    }
}

// ─── Gateway Trust ───────────────────────────────────────────────────────────

struct JsCallbackTrustBackend {
    obj: Object,
    stamp_fn: Function,
    load_fn: Function,
    save_fn: Function,
}

impl JsCallbackTrustBackend {
    fn from_js(val: &JsValue) -> Result<Self, String> {
        let obj = val
            .clone()
            .dyn_into::<Object>()
            .map_err(|_| "expected gateway trust backend object".to_owned())?;
        let get_fn = |name: &str| -> Result<Function, String> {
            prop_get(&obj, name)
                .map_err(|_| format!("backend missing {name}"))?
                .dyn_into::<Function>()
                .map_err(|_| format!("backend.{name} is not a function"))
        };
        Ok(Self {
            stamp_fn: get_fn("stamp")?,
            load_fn: get_fn("load")?,
            save_fn: get_fn("save")?,
            obj,
        })
    }

    fn err_text(val: JsValue) -> String {
        prop_get(&val, "message")
            .ok()
            .and_then(|v| v.as_string())
            .or_else(|| val.as_string())
            .unwrap_or_else(|| "trust backend failed".to_owned())
    }
}

fn string_array_from_js(val: &JsValue, key: &str) -> Result<Vec<String>, String> {
    let prop = prop_get(val, key).map_err(|_| format!("missing {key}"))?;
    if !Array::is_array(&prop) {
        return Err(format!("{key} must be an array"));
    }
    let arr = Array::from(&prop);
    let mut out = Vec::with_capacity(arr.length() as usize);
    for item in arr.iter() {
        out.push(
            item.as_string()
                .ok_or_else(|| format!("{key} item must be a string"))?,
        );
    }
    Ok(out)
}

impl GatewayTrustBackend for JsCallbackTrustBackend {
    fn stamp(&self) -> Result<String, String> {
        let res = self.stamp_fn.call0(&self.obj).map_err(Self::err_text)?;
        res.as_string()
            .ok_or_else(|| "backend.stamp did not return a string".to_owned())
    }

    fn load(&self) -> Result<LoadedGatewayTrust, String> {
        let res = self.load_fn.call0(&self.obj).map_err(Self::err_text)?;
        Ok(LoadedGatewayTrust {
            devices: string_array_from_js(&res, "devices")?,
            principals: string_array_from_js(&res, "principals")?,
            machines: string_array_from_js(&res, "machines")?,
        })
    }

    fn save(&self, trust: &LoadedGatewayTrust) -> Result<(), String> {
        let to_arr = |items: &[String]| -> JsValue {
            items
                .iter()
                .map(|s| JsValue::from_str(s))
                .collect::<Array>()
                .into()
        };
        let obj = Object::new();
        prop_set(&obj, "devices", &to_arr(&trust.devices));
        prop_set(&obj, "principals", &to_arr(&trust.principals));
        prop_set(&obj, "machines", &to_arr(&trust.machines));
        self.save_fn
            .call1(&self.obj, &obj.into())
            .map_err(Self::err_text)?;
        Ok(())
    }
}

enum ParsedBackend {
    None,
    Host {
        host: Object,
        location: GatewayTrustLocation,
    },
    Callbacks(JsCallbackTrustBackend),
}

impl ParsedBackend {
    fn parse(val: &JsValue) -> Result<Self, String> {
        if val.is_undefined() || val.is_null() {
            return Ok(Self::None);
        }
        match optional_str_prop(val, "kind")?.as_deref() {
            Some("host") => {
                let host_js =
                    prop_get(val, "host").map_err(|_| "missing backend host".to_owned())?;
                let host = host_js
                    .dyn_into::<Object>()
                    .map_err(|_| "expected HostAdapter object".to_owned())?;
                let location = GatewayTrustLocation {
                    dir: optional_str_prop(val, "dir")?,
                    data_dir: optional_str_prop(val, "dataDir")?,
                };
                Ok(Self::Host { host, location })
            }
            Some("callbacks") => Ok(Self::Callbacks(JsCallbackTrustBackend::from_js(val)?)),
            other => Err(format!("unknown trust backend kind: {other:?}")),
        }
    }

    fn with_dyn<R>(&self, f: impl FnOnce(Option<&dyn GatewayTrustBackend>) -> R) -> R {
        match self {
            Self::None => f(None),
            Self::Host { host, location } => {
                let jh = JsHost(host);
                let backend = FileGatewayTrustBackend::new(&jh, location);
                f(Some(&backend))
            }
            Self::Callbacks(cb) => f(Some(cb)),
        }
    }
}

#[wasm_bindgen]
pub struct WasmGatewayTrust {
    inner: GatewayTrust,
}

#[wasm_bindgen]
impl WasmGatewayTrust {
    #[wasm_bindgen(constructor)]
    pub fn new(now_ms: f64, backend: &JsValue) -> Result<WasmGatewayTrust, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        let inner = parsed
            .with_dyn(|b| GatewayTrust::with_backend(now_ms.max(0.0) as u64, b))
            .map_err(|e| to_js_err(&e))?;
        Ok(Self { inner })
    }

    pub fn add(&mut self, now_ms: f64, backend: &JsValue, device_hex: &str) -> Result<(), JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| self.inner.add(now_ms.max(0.0) as u64, b, device_hex))
            .map_err(|e| to_js_err(&e))
    }

    pub fn remove(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<(), JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| self.inner.remove(now_ms.max(0.0) as u64, b, device_hex))
            .map_err(|e| to_js_err(&e))
    }

    pub fn list(&mut self, now_ms: f64, backend: &JsValue) -> Result<Vec<String>, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| self.inner.list(now_ms.max(0.0) as u64, b))
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = isTrusted)]
    pub fn is_trusted(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<bool, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| self.inner.is_trusted(now_ms.max(0.0) as u64, b, device_hex))
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = isReachable)]
    pub fn is_reachable(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<bool, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .is_reachable(now_ms.max(0.0) as u64, b, device_hex)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = isVouchedBy)]
    pub fn is_vouched_by(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
        kind: &str,
    ) -> Result<bool, JsValue> {
        let parsed_kind =
            GroupKind::from_str_checked(kind).ok_or_else(|| to_js_err("invalid group kind"))?;
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .is_vouched_by(now_ms.max(0.0) as u64, b, device_hex, parsed_kind)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = noteVerifiedMember)]
    pub fn note_verified_member(
        &mut self,
        now_ms: f64,
        device_hex: &str,
        kind: &str,
        issuer: &str,
        expires_at: f64,
    ) -> Result<(), JsValue> {
        let parsed_kind =
            GroupKind::from_str_checked(kind).ok_or_else(|| to_js_err("invalid group kind"))?;
        self.inner.note_verified_member(
            now_ms.max(0.0) as u64,
            device_hex,
            &Voucher {
                kind: parsed_kind,
                issuer: issuer.to_owned(),
            },
            expires_at,
        );
        Ok(())
    }

    #[wasm_bindgen(js_name = listVerifiedMembers)]
    pub fn list_verified_members(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        let members = parsed
            .with_dyn(|b| self.inner.list_verified_members(now_ms.max(0.0) as u64, b))
            .map_err(|e| to_js_err(&e))?;
        let arr: Array = members
            .into_iter()
            .map(|m| {
                let obj = Object::new();
                prop_set(&obj, "device", &JsValue::from_str(&m.device));
                prop_set(&obj, "kind", &JsValue::from_str(m.kind.as_str()));
                prop_set(&obj, "issuer", &JsValue::from_str(&m.issuer));
                JsValue::from(obj)
            })
            .collect();
        Ok(arr.into())
    }

    #[wasm_bindgen(js_name = addPrincipal)]
    pub fn add_principal(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<(), JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .add_principal(now_ms.max(0.0) as u64, b, device_hex)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = removePrincipal)]
    pub fn remove_principal(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<(), JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .remove_principal(now_ms.max(0.0) as u64, b, device_hex)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = listPrincipals)]
    pub fn list_principals(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
    ) -> Result<Vec<String>, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| self.inner.list_principals(now_ms.max(0.0) as u64, b))
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = isTrustedPrincipal)]
    pub fn is_trusted_principal(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<bool, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .is_trusted_principal(now_ms.max(0.0) as u64, b, device_hex)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = addMachine)]
    pub fn add_machine(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<(), JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .add_machine(now_ms.max(0.0) as u64, b, device_hex)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = removeMachine)]
    pub fn remove_machine(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        device_hex: &str,
    ) -> Result<(), JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .remove_machine(now_ms.max(0.0) as u64, b, device_hex)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = listMachines)]
    pub fn list_machines(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
    ) -> Result<Vec<String>, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| self.inner.list_machines(now_ms.max(0.0) as u64, b))
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = isTrustedFor)]
    pub fn is_trusted_for(
        &mut self,
        now_ms: f64,
        backend: &JsValue,
        bearer_hex: &str,
        root_issuer_hex: &str,
    ) -> Result<bool, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| {
                self.inner
                    .is_trusted_for(now_ms.max(0.0) as u64, b, bearer_hex, root_issuer_hex)
            })
            .map_err(|e| to_js_err(&e))
    }

    #[wasm_bindgen(js_name = hasAny)]
    pub fn has_any(&mut self, now_ms: f64, backend: &JsValue) -> Result<bool, JsValue> {
        let parsed = ParsedBackend::parse(backend).map_err(|e| to_js_err(&e))?;
        parsed
            .with_dyn(|b| self.inner.has_any(now_ms.max(0.0) as u64, b))
            .map_err(|e| to_js_err(&e))
    }
}

// ─── ConnectionCodeLedger ────────────────────────────────────────────────────

fn parse_connection_code_js(val: &JsValue) -> Result<ConnectionCode, String> {
    Ok(ConnectionCode {
        code: required_str_prop(val, "code")?,
        expires_at: required_str_prop(val, "expiresAt")?,
        device_id: required_str_prop(val, "deviceId")?,
        signature: optional_str_prop(val, "signature")?,
    })
}

fn connection_code_to_js(code: &ConnectionCode) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "code", &JsValue::from_str(&code.code));
    prop_set(&obj, "expiresAt", &JsValue::from_str(&code.expires_at));
    prop_set(&obj, "deviceId", &JsValue::from_str(&code.device_id));
    if let Some(ref sig) = code.signature {
        prop_set(&obj, "signature", &JsValue::from_str(sig));
    }
    obj.into()
}

fn redeem_err_to_js(err: ConnectionCodeOpError) -> JsValue {
    match err {
        ConnectionCodeOpError::Rejected(cc) => err_connection_code(cc.reason, &cc.message),
        ConnectionCodeOpError::Host(msg) => err_msg(&msg),
    }
}

#[wasm_bindgen]
pub struct WasmConnectionCodeLedger {
    inner: ConnectionCodeLedger,
}

#[wasm_bindgen]
impl WasmConnectionCodeLedger {
    #[wasm_bindgen(constructor)]
    pub fn new(host: &JsValue, slot: &JsValue) -> Result<WasmConnectionCodeLedger, JsValue> {
        let host_obj = require_host(host)?;
        let jh = JsHost(&host_obj);
        let parsed_slot = if slot.is_undefined() || slot.is_null() {
            None
        } else {
            Some(parse_identity_slot(slot).map_err(|e| to_js_err(&e))?)
        };
        let inner = ConnectionCodeLedger::new(&jh, parsed_slot).map_err(|e| to_js_err(&e))?;
        Ok(Self { inner })
    }

    #[wasm_bindgen(js_name = beginGenerate)]
    pub fn begin_generate(
        &mut self,
        host: &JsValue,
        device_id: &str,
        ttl_ms: Option<f64>,
        now_ms: Option<f64>,
    ) -> Result<JsValue, JsValue> {
        let host_obj = require_host(host)?;
        let jh = JsHost(&host_obj);
        let res = self.inner.begin_generate(
            &jh,
            device_id,
            ttl_ms.map(|v| v as i64),
            now_ms.map(|v| v as i64),
        );
        Ok(match res {
            Ok(pending) => {
                let obj = Object::new();
                prop_set(&obj, "code", &JsValue::from_str(&pending.code));
                prop_set(&obj, "expiresAt", &JsValue::from_str(&pending.expires_at));
                prop_set(&obj, "deviceId", &JsValue::from_str(&pending.device_id));
                prop_set(&obj, "message", &JsValue::from_str(&pending.message));
                ok_js(&obj.into())
            }
            Err(msg) => err_msg(&msg),
        })
    }

    #[wasm_bindgen(js_name = finishGenerate)]
    pub fn finish_generate(
        &mut self,
        host: &JsValue,
        pending: &JsValue,
        signature: Option<String>,
    ) -> Result<JsValue, JsValue> {
        let host_obj = require_host(host)?;
        let jh = JsHost(&host_obj);
        let p = match (|| -> Result<_, String> {
            Ok(
                agent_comms_core::connection_code::PendingConnectionCodeGenerate {
                    code: required_str_prop(pending, "code")?,
                    expires_at: required_str_prop(pending, "expiresAt")?,
                    device_id: required_str_prop(pending, "deviceId")?,
                    message: required_str_prop(pending, "message")?,
                },
            )
        })() {
            Ok(v) => v,
            Err(msg) => return Ok(err_msg(&msg)),
        };
        Ok(match self.inner.finish_generate(&jh, p, signature) {
            Ok(code) => ok_js(&connection_code_to_js(&code)),
            Err(msg) => err_msg(&msg),
        })
    }

    #[wasm_bindgen(js_name = beginRedeem)]
    pub fn begin_redeem(
        &mut self,
        host: &JsValue,
        candidate: &JsValue,
        public_key_armored: Option<String>,
        expected_fingerprint: Option<String>,
        now_ms: Option<f64>,
    ) -> Result<JsValue, JsValue> {
        let host_obj = require_host(host)?;
        let jh = JsHost(&host_obj);
        let cand = match parse_connection_code_js(candidate) {
            Ok(c) => c,
            Err(msg) => return Ok(err_msg(&msg)),
        };
        Ok(
            match self.inner.begin_redeem(
                &jh,
                &cand,
                public_key_armored.as_deref(),
                expected_fingerprint.as_deref(),
                now_ms.map(|v| v as i64),
            ) {
                Ok(RedeemStep::Done(r)) => {
                    let res = Object::new();
                    prop_set(&res, "deviceId", &JsValue::from_str(&r.device_id));
                    if let Some(ref fp) = r.fingerprint {
                        prop_set(&res, "fingerprint", &JsValue::from_str(fp));
                    }
                    let obj = Object::new();
                    prop_set(&obj, "done", &JsValue::TRUE);
                    prop_set(&obj, "result", &res.into());
                    ok_js(&obj.into())
                }
                Ok(RedeemStep::NeedVerify { message }) => {
                    let obj = Object::new();
                    prop_set(&obj, "done", &JsValue::FALSE);
                    prop_set(&obj, "message", &JsValue::from_str(&message));
                    ok_js(&obj.into())
                }
                Err(e) => redeem_err_to_js(e),
            },
        )
    }

    #[wasm_bindgen(js_name = finishRedeemVerified)]
    pub fn finish_redeem_verified(
        &mut self,
        host: &JsValue,
        candidate: &JsValue,
        expected_fingerprint: Option<String>,
        valid: bool,
        fingerprint: Option<String>,
    ) -> Result<JsValue, JsValue> {
        let host_obj = require_host(host)?;
        let jh = JsHost(&host_obj);
        let cand = match parse_connection_code_js(candidate) {
            Ok(c) => c,
            Err(msg) => return Ok(err_msg(&msg)),
        };
        Ok(
            match self.inner.finish_redeem_verified(
                &jh,
                &cand,
                expected_fingerprint.as_deref(),
                PgpVerifyResult { valid, fingerprint },
            ) {
                Ok(r) => {
                    let res = Object::new();
                    prop_set(&res, "deviceId", &JsValue::from_str(&r.device_id));
                    if let Some(ref fp) = r.fingerprint {
                        prop_set(&res, "fingerprint", &JsValue::from_str(fp));
                    }
                    ok_js(&res.into())
                }
                Err(e) => redeem_err_to_js(e),
            },
        )
    }
}

// ─── FileStore ───────────────────────────────────────────────────────────────

fn shape_prop<T: Shape>(obj: &JsValue, key: &str) -> Result<Option<T>, String> {
    let val = prop_get(obj, key).map_err(|_| format!("failed to read {key}"))?;
    if val.is_undefined() {
        return Ok(None);
    }
    let shape = js_to_shape(&val).map_err(|_| format!("invalid value for {key}"))?;
    T::from_json(&shape)
        .map(Some)
        .map_err(|_| format!("invalid {key}"))
}

fn required_u32_prop(obj: &JsValue, key: &str) -> Result<u32, String> {
    let val = prop_get(obj, key).map_err(|_| format!("failed to read {key}"))?;
    val.as_f64()
        .map(|n| n as u32)
        .ok_or_else(|| format!("expected number for {key}"))
}

fn optional_u32_prop(obj: &JsValue, key: &str) -> Result<Option<u32>, String> {
    let val = prop_get(obj, key).map_err(|_| format!("failed to read {key}"))?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    val.as_f64()
        .map(|n| Some(n as u32))
        .ok_or_else(|| format!("expected number for {key}"))
}

fn sent_room_message_to_js(sent: &SentRoomMessage) -> Result<JsValue, String> {
    let message =
        serde_to_js(&sent.message).map_err(|_| "failed to convert room message".to_owned())?;
    let deliveries = Array::new();
    for item in &sent.deliveries {
        let d = serde_to_js(&item.delivery).map_err(|_| "failed to convert delivery".to_owned())?;
        let entry = Object::new();
        prop_set(&entry, "member", &JsValue::from_str(&item.member));
        prop_set(&entry, "delivery", &d);
        deliveries.push(&entry.into());
    }
    let obj = Object::new();
    prop_set(&obj, "message", &message);
    prop_set(&obj, "deliveries", &deliveries.into());
    Ok(obj.into())
}

fn sent_dm_to_js(sent: &SentDm) -> Result<JsValue, String> {
    let message =
        serde_to_js(&sent.message).map_err(|_| "failed to convert dm message".to_owned())?;
    let delivery =
        serde_to_js(&sent.delivery).map_err(|_| "failed to convert delivery".to_owned())?;
    let obj = Object::new();
    prop_set(&obj, "message", &message);
    prop_set(&obj, "delivery", &delivery);
    Ok(obj.into())
}

#[wasm_bindgen(js_name = fileStoreDefaultRoot)]
pub fn wasm_file_store_default_root(host: &JsValue) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    Ok(match FileStoreCore::new(&jh, None) {
        Ok(fs) => ok_js(&JsValue::from_str(&fs.root)),
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreAgentPath)]
pub fn wasm_file_store_agent_path(host: &JsValue, root: &str, id: &str) -> Result<String, JsValue> {
    let host_obj = require_host(host)?;
    Ok(FileStoreCore {
        root: root.to_owned(),
    }
    .agent_path(&JsHost(&host_obj), id))
}

#[wasm_bindgen(js_name = fileStoreRoomPath)]
pub fn wasm_file_store_room_path(host: &JsValue, root: &str, id: &str) -> Result<String, JsValue> {
    let host_obj = require_host(host)?;
    Ok(FileStoreCore {
        root: root.to_owned(),
    }
    .room_path(&JsHost(&host_obj), id))
}

#[wasm_bindgen(js_name = fileStoreRoomMessagesDir)]
pub fn wasm_file_store_room_messages_dir(
    host: &JsValue,
    root: &str,
    id: &str,
) -> Result<String, JsValue> {
    let host_obj = require_host(host)?;
    Ok(FileStoreCore {
        root: root.to_owned(),
    }
    .room_messages_dir(&JsHost(&host_obj), id))
}

#[wasm_bindgen(js_name = fileStoreDmDir)]
pub fn wasm_file_store_dm_dir(
    host: &JsValue,
    root: &str,
    a: &str,
    b: &str,
) -> Result<String, JsValue> {
    let host_obj = require_host(host)?;
    Ok(FileStoreCore {
        root: root.to_owned(),
    }
    .dm_dir(&JsHost(&host_obj), a, b))
}

#[wasm_bindgen(js_name = fileStoreDeliveryDir)]
pub fn wasm_file_store_delivery_dir(
    host: &JsValue,
    root: &str,
    id: &str,
) -> Result<String, JsValue> {
    let host_obj = require_host(host)?;
    Ok(FileStoreCore {
        root: root.to_owned(),
    }
    .delivery_dir(&JsHost(&host_obj), id))
}

#[wasm_bindgen(js_name = fileStoreIdentityPath)]
pub fn wasm_file_store_identity_path(
    host: &JsValue,
    root: &str,
    harness: &str,
    cwd: &str,
) -> Result<String, JsValue> {
    let host_obj = require_host(host)?;
    Ok(FileStoreCore {
        root: root.to_owned(),
    }
    .identity_path(&JsHost(&host_obj), harness, cwd))
}

#[wasm_bindgen(js_name = fileStoreReadIdentity)]
pub fn wasm_file_store_read_identity(
    host: &JsValue,
    root: &str,
    harness: &str,
    cwd: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    let val = match fs.read_identity(&jh, harness, cwd) {
        Some(r) => {
            let obj = Object::new();
            prop_set(&obj, "id", &JsValue::from_str(&r.id));
            obj.into()
        }
        None => JsValue::UNDEFINED,
    };
    Ok(ok_js(&val))
}

#[wasm_bindgen(js_name = fileStoreWriteIdentity)]
pub fn wasm_file_store_write_identity(
    host: &JsValue,
    root: &str,
    harness: &str,
    cwd: &str,
    id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.write_identity(&jh, harness, cwd, id) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreRegisterAgent)]
pub fn wasm_file_store_register_agent(
    host: &JsValue,
    root: &str,
    opts: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let parsed = match (|| -> Result<RegisterAgentOptions, String> {
        Ok(RegisterAgentOptions {
            name: required_str_prop(opts, "name")?,
            harness: required_str_prop(opts, "harness")?,
            cwd: required_str_prop(opts, "cwd")?,
            pid: required_u32_prop(opts, "pid")?,
            visibility: shape_prop::<Visibility>(opts, "visibility")?
                .ok_or_else(|| "missing visibility".to_owned())?,
            tags: shape_prop::<Vec<String>>(opts, "tags")?
                .ok_or_else(|| "missing tags".to_owned())?,
        })
    })() {
        Ok(o) => o,
        Err(msg) => return Ok(err_msg(&msg)),
    };
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.register_agent(&jh, parsed) {
        Ok(agent) => match serde_to_js(&agent) {
            Ok(v) => ok_js(&v),
            Err(_) => err_msg("failed to serialize agent"),
        },
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreGetAgent)]
pub fn wasm_file_store_get_agent(host: &JsValue, root: &str, id: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.get_agent(&jh, id) {
        Some(agent) => match serde_to_js(&agent) {
            Ok(v) => ok_js(&v),
            Err(_) => err_msg("failed to serialize agent"),
        },
        None => ok_js(&JsValue::UNDEFINED),
    })
}

#[wasm_bindgen(js_name = fileStoreUpdateAgent)]
pub fn wasm_file_store_update_agent(
    host: &JsValue,
    root: &str,
    id: &str,
    patch: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let parsed = match (|| -> Result<AgentPatch, String> {
        Ok(AgentPatch {
            name: optional_str_prop(patch, "name")?,
            visibility: shape_prop::<Visibility>(patch, "visibility")?,
            status: shape_prop::<AgentStatus>(patch, "status")?,
            tags: shape_prop::<Vec<String>>(patch, "tags")?,
            pid: optional_u32_prop(patch, "pid")?,
        })
    })() {
        Ok(p) => p,
        Err(msg) => return Ok(err_msg(&msg)),
    };
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.update_agent(&jh, id, parsed) {
        Ok(agent) => match serde_to_js(&agent) {
            Ok(v) => ok_js(&v),
            Err(_) => err_msg("failed to serialize agent"),
        },
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreListAgents)]
pub fn wasm_file_store_list_agents(
    host: &JsValue,
    root: &str,
    requester_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.list_agents(&jh, requester_id) {
        Ok(agents) => match serde_to_js(&agents) {
            Ok(v) => ok_js(&v),
            Err(_) => err_msg("failed to serialize agents"),
        },
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreSetAgentOffline)]
pub fn wasm_file_store_set_agent_offline(
    host: &JsValue,
    root: &str,
    id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.set_agent_offline(&jh, id) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreCreateRoom)]
pub fn wasm_file_store_create_room(
    host: &JsValue,
    root: &str,
    opts: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let parsed = match (|| -> Result<CreateRoomOptions, String> {
        Ok(CreateRoomOptions {
            name: required_str_prop(opts, "name")?,
            r#type: shape_prop::<RoomType>(opts, "type")?
                .ok_or_else(|| "missing room type".to_owned())?,
            owner: required_str_prop(opts, "owner")?,
            description: required_str_prop(opts, "description")?,
        })
    })() {
        Ok(o) => o,
        Err(msg) => return Ok(err_msg(&msg)),
    };
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.create_room(&jh, parsed) {
        Ok(room) => match serde_to_js(&room) {
            Ok(v) => ok_js(&v),
            Err(_) => err_msg("failed to serialize room"),
        },
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreGetRoom)]
pub fn wasm_file_store_get_room(host: &JsValue, root: &str, id: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.get_room(&jh, id) {
        Some(room) => match serde_to_js(&room) {
            Ok(v) => ok_js(&v),
            Err(_) => err_msg("failed to serialize room"),
        },
        None => ok_js(&JsValue::UNDEFINED),
    })
}

#[wasm_bindgen(js_name = fileStoreListRooms)]
pub fn wasm_file_store_list_rooms(
    host: &JsValue,
    root: &str,
    requester_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    let rooms = fs.list_rooms(&jh, requester_id);
    Ok(match serde_to_js(&rooms) {
        Ok(v) => ok_js(&v),
        Err(_) => err_msg("failed to serialize rooms"),
    })
}

#[wasm_bindgen(js_name = fileStoreJoinRoom)]
pub fn wasm_file_store_join_room(
    host: &JsValue,
    root: &str,
    room_id: &str,
    agent_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.join_room(&jh, room_id, agent_id) {
        Ok(room) => match serde_to_js(&room) {
            Ok(v) => ok_js(&v),
            Err(_) => err_msg("failed to serialize room"),
        },
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreLeaveRoom)]
pub fn wasm_file_store_leave_room(
    host: &JsValue,
    root: &str,
    room_id: &str,
    agent_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.leave_room(&jh, room_id, agent_id) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreInviteToRoom)]
pub fn wasm_file_store_invite_to_room(
    host: &JsValue,
    root: &str,
    room_id: &str,
    target_id: &str,
    inviter_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(
        match fs.invite_to_room(&jh, room_id, target_id, inviter_id) {
            Ok(()) => ok_js(&JsValue::UNDEFINED),
            Err(err) => err_store(&err),
        },
    )
}

#[wasm_bindgen(js_name = fileStoreDeclineInvite)]
pub fn wasm_file_store_decline_invite(
    host: &JsValue,
    root: &str,
    room_id: &str,
    agent_id: &str,
    reason: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.decline_invite(&jh, room_id, agent_id, reason) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreKickFromRoom)]
pub fn wasm_file_store_kick_from_room(
    host: &JsValue,
    root: &str,
    room_id: &str,
    target_id: &str,
    kicker_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(
        match fs.kick_from_room(&jh, room_id, target_id, kicker_id) {
            Ok(()) => ok_js(&JsValue::UNDEFINED),
            Err(err) => err_store(&err),
        },
    )
}

#[wasm_bindgen(js_name = fileStoreDestroyRoom)]
pub fn wasm_file_store_destroy_room(
    host: &JsValue,
    root: &str,
    room_id: &str,
    agent_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.destroy_room(&jh, room_id, agent_id) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreSendRoomMessage)]
pub fn wasm_file_store_send_room_message(
    host: &JsValue,
    root: &str,
    room_id: &str,
    from: &str,
    content: &str,
    options: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let parsed_opts = if options.is_undefined() || options.is_null() {
        None
    } else {
        match (|| -> Result<SendRoomMessageOptions, String> {
            Ok(SendRoomMessageOptions {
                reply_to: optional_str_prop(options, "replyTo")?,
                streaming_behavior: shape_prop::<StreamingBehavior>(options, "streamingBehavior")?,
                durable: prop_get(options, "durable").ok().and_then(|v| v.as_bool()),
            })
        })() {
            Ok(o) => Some(o),
            Err(msg) => return Ok(err_msg(&msg)),
        }
    };
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(
        match fs.send_room_message(&jh, room_id, from, content, parsed_opts.as_ref()) {
            Ok(sent) => match sent_room_message_to_js(&sent) {
                Ok(v) => ok_js(&v),
                Err(msg) => err_msg(&msg),
            },
            Err(err) => err_store(&err),
        },
    )
}

#[wasm_bindgen(js_name = fileStoreReadRoomMessages)]
pub fn wasm_file_store_read_room_messages(
    host: &JsValue,
    root: &str,
    room_id: &str,
    since: Option<String>,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    let msgs: Vec<RoomMessage> = fs.read_room_messages(&jh, room_id, since.as_deref());
    Ok(match serde_to_js(&msgs) {
        Ok(v) => ok_js(&v),
        Err(_) => err_msg("failed to serialize room messages"),
    })
}

#[wasm_bindgen(js_name = fileStoreSendDm)]
pub fn wasm_file_store_send_dm(
    host: &JsValue,
    root: &str,
    from: &str,
    to: &str,
    content: &str,
    streaming_behavior: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let behavior = if streaming_behavior.is_undefined() || streaming_behavior.is_null() {
        None
    } else {
        match js_to_shape(streaming_behavior)
            .ok()
            .and_then(|s| StreamingBehavior::from_json(&s).ok())
        {
            Some(b) => Some(b),
            None => return Ok(err_msg("invalid streamingBehavior")),
        }
    };
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.send_dm(&jh, from, to, content, behavior) {
        Ok(sent) => match sent_dm_to_js(&sent) {
            Ok(v) => ok_js(&v),
            Err(msg) => err_msg(&msg),
        },
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreDeliver)]
pub fn wasm_file_store_deliver(
    host: &JsValue,
    root: &str,
    agent_id: &str,
    event: &JsValue,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let evt = match js_to_shape(event)
        .ok()
        .and_then(|s| DeliveryEvent::from_json(&s).ok())
    {
        Some(e) => e,
        None => return Ok(err_msg("invalid DeliveryEvent")),
    };
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.deliver(&jh, agent_id, &evt) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_store(&err),
    })
}

#[wasm_bindgen(js_name = fileStoreDrainDelivery)]
pub fn wasm_file_store_drain_delivery(
    host: &JsValue,
    root: &str,
    agent_id: &str,
) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    let events = REPORTED_DELIVERY_FILES
        .with(|reported| fs.drain_delivery(&jh, agent_id, &mut reported.borrow_mut()));
    Ok(match serde_to_js(&events) {
        Ok(v) => ok_js(&v),
        Err(_) => err_msg("failed to serialize delivery events"),
    })
}

#[wasm_bindgen(js_name = fileStoreInit)]
pub fn wasm_file_store_init(host: &JsValue, root: &str) -> Result<JsValue, JsValue> {
    let host_obj = require_host(host)?;
    let jh = JsHost(&host_obj);
    let fs = FileStoreCore {
        root: root.to_owned(),
    };
    Ok(match fs.init(&jh) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_store(&err),
    })
}
