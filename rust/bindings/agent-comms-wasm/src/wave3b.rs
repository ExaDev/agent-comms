//! Wasm bindings for Wave 3B (`#500` + `#501`): known agents, receiver sets,
//! agent registry, stale-agent probe, connection approval, naming & formatting,
//! LAN web UIs, agent list formatting, and delivery engine.

use agent_comms_core::agent_list_format::{
    RenderAgentListInput, abbreviate_cwd, render_agent_list,
};
use agent_comms_core::agent_registry::{
    AgentUpdatePatch, KnownDeviceAdvert, RegisterAgentInput, details_shared, identity_cache_key,
    plan_register_agent, plan_set_agent_offline, plan_update_agent, select_agent,
    select_visible_agents,
};
use agent_comms_core::connection_approval::{
    ConnectionApprovalCore, InboundConnectionRequest, build_connect_to_remote, build_self_peer_info,
};
use agent_comms_core::delivery_engine::{
    DeliverySyncLocalState, MAX_LOCAL_DELIVERY_DEDUP_KEYS, canonical_event_key,
    delivery_queue_evict_count, merge_room_records, plan_agent_offline, plan_agent_upsert,
    plan_apply_patch_delivery, plan_deliver_to_room, plan_drain_delivery,
    plan_emit_delivery_status, plan_fire_local_delivery, plan_mark_read,
    plan_notify_rooms_of_name_change, plan_notify_rooms_of_status, plan_presence_advert,
    plan_room_upsert, plan_state_sync, record_room_member_op, refresh_room_membership,
};
use agent_comms_core::known_agents::OfflineOrderTracker;
use agent_comms_core::lan_web_uis::{
    LAN_WEB_UI_STALE_AFTER_MS, LanWebUiEntry, LanWebUis, format_lan_web_uis_action,
};
use agent_comms_core::naming::{
    DisplayNameParts, NameOptions, ResolvedNamer, collect_name_parts, format_name_for,
    id_with_names, merge_self_names, plain_namer, validate_machine_name, validate_principal_name,
};
use agent_comms_core::naming_actions::{
    format_machine_name, format_petname_clear, format_petname_list, format_petname_set,
    format_principal_name, naming_unavailable,
};
use agent_comms_core::receiver_set::ReceiverSetIndex;
use agent_comms_core::stale_agent_checker::{
    OFFLINE_PURGE_THRESHOLD_MS, PROBE_INTERVAL_MS, ProbeAgentSummary, find_dead_active_agents,
    find_purgeable_offline_agents,
};
use agent_comms_types::{
    AgentIdentity, AgentStatus, DeliveryEvent, MessageDelivery, OrderedMap, Room, SerialisedState,
};
use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;

use crate::wave2a::{prop_get, prop_set};
use crate::{comms_result_to_js, js_to_serde, serde_to_js};

fn to_js_err(message: &str) -> JsValue {
    js_sys::Error::new(message).into()
}

fn nonneg_usize(n: f64) -> usize {
    if n.is_finite() && n >= 0.0 {
        n as usize
    } else {
        0
    }
}

fn js_to_ordered_string_map(val: &JsValue) -> Result<OrderedMap<String>, JsValue> {
    if val.is_undefined() || val.is_null() {
        return Ok(OrderedMap::default());
    }
    if Array::is_array(val) {
        let pairs: Vec<(String, String)> = js_to_serde(val)?;
        return Ok(OrderedMap::from(pairs));
    }
    js_to_serde(val)
}

fn js_to_name_options(val: &JsValue) -> NameOptions {
    if val.is_undefined() || val.is_null() || !val.is_object() {
        return NameOptions::default();
    }
    let self_name = prop_get(val, "selfName").ok().and_then(|v| v.as_string());
    let beside_full_id = prop_get(val, "besideFullId")
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    NameOptions {
        self_name,
        beside_full_id,
    }
}

// ---------------------------------------------------------------------------
// KnownAgents offline order tracker (#500)
// ---------------------------------------------------------------------------

/// Wasm handle tracking oldest-first offline order for `KnownAgents`.
#[wasm_bindgen]
#[derive(Default)]
pub struct WasmOfflineOrderTracker {
    inner: OfflineOrderTracker,
}

#[wasm_bindgen]
impl WasmOfflineOrderTracker {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = setStatus)]
    pub fn set_status(&mut self, agent_id: &str, offline: bool) {
        self.inner.set_status(agent_id, offline);
    }

    #[wasm_bindgen]
    pub fn delete(&mut self, agent_id: &str) {
        self.inner.delete(agent_id);
    }

    #[wasm_bindgen]
    pub fn clear(&mut self) {
        self.inner.clear();
    }

    #[wasm_bindgen(js_name = oldestFirst)]
    pub fn oldest_first(&self) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.oldest_first())
    }
}

// ---------------------------------------------------------------------------
// ReceiverSet token index (#500)
// ---------------------------------------------------------------------------

/// Wasm handle tracking receiver registration tokens and active state for `ReceiverSet`.
#[wasm_bindgen]
#[derive(Default)]
pub struct WasmReceiverSetIndex {
    inner: ReceiverSetIndex,
}

#[wasm_bindgen]
impl WasmReceiverSetIndex {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen]
    pub fn add(&mut self) -> f64 {
        self.inner.add() as f64
    }

    #[wasm_bindgen]
    pub fn remove(&mut self, token_id: f64) -> bool {
        if !token_id.is_finite() || token_id < 0.0 || token_id.fract() != 0.0 {
            return false;
        }
        self.inner.remove(token_id as u64)
    }

    #[wasm_bindgen(js_name = hasAny)]
    #[must_use]
    pub fn has_any(&self, has_primary: bool) -> bool {
        self.inner.has_any(has_primary)
    }

    #[wasm_bindgen(js_name = isEmpty)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.inner.has_any(false)
    }

    #[wasm_bindgen]
    #[must_use]
    pub fn snapshot(&self) -> Array {
        self.inner
            .snapshot()
            .into_iter()
            .map(|id| JsValue::from_f64(id as f64))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// AgentRegistry (#500)
// ---------------------------------------------------------------------------

fn read_js_optional_string(obj: &JsValue, key: &str, out: &mut Map<String, Value>) {
    let key_js = JsValue::from_str(key);
    if !Reflect::has(obj, &key_js).unwrap_or(false) {
        return;
    }
    let val = match Reflect::get(obj, &key_js).ok().and_then(|v| v.as_string()) {
        Some(s) => Value::String(s),
        None => Value::Null,
    };
    out.insert(key.to_owned(), val);
}

fn read_js_optional_number(obj: &JsValue, key: &str, out: &mut Map<String, Value>) {
    let key_js = JsValue::from_str(key);
    if !Reflect::has(obj, &key_js).unwrap_or(false) {
        return;
    }
    let val = match Reflect::get(obj, &key_js)
        .ok()
        .and_then(|v| v.as_f64())
        .and_then(serde_json::Number::from_f64)
    {
        Some(num) => Value::Number(num),
        None => Value::Null,
    };
    out.insert(key.to_owned(), val);
}

fn read_js_optional_string_array(obj: &JsValue, key: &str, out: &mut Map<String, Value>) {
    let key_js = JsValue::from_str(key);
    if !Reflect::has(obj, &key_js).unwrap_or(false) {
        return;
    }
    let Ok(raw) = Reflect::get(obj, &key_js) else {
        out.insert(key.to_owned(), Value::Null);
        return;
    };
    if !Array::is_array(&raw) {
        out.insert(key.to_owned(), Value::Null);
        return;
    }
    let arr: &Array = raw.unchecked_ref();
    let elems: Vec<Value> = arr
        .iter()
        .filter_map(|item| item.as_string().map(Value::String))
        .collect();
    out.insert(key.to_owned(), Value::Array(elems));
}

fn js_agent_self_advert_to_json(val: &JsValue) -> Option<Value> {
    if !val.is_object() || val.is_null() || Array::is_array(val) {
        return None;
    }
    let mut map = Map::new();
    let name = Reflect::get(val, &JsValue::from_str("name"))
        .ok()
        .and_then(|v| v.as_string())?;
    map.insert("name".to_owned(), Value::String(name));
    let harness = Reflect::get(val, &JsValue::from_str("harness"))
        .ok()
        .and_then(|v| v.as_string())?;
    map.insert("harness".to_owned(), Value::String(harness));
    for key in [
        "membership",
        "machine",
        "machineName",
        "principalName",
        "cwd",
        "startedAt",
    ] {
        read_js_optional_string(val, key, &mut map);
    }
    read_js_optional_number(val, "pid", &mut map);
    for key in ["tags", "subscribedRooms"] {
        read_js_optional_string_array(val, key, &mut map);
    }
    Some(Value::Object(map))
}

/// Extracts only `agent/self`, `snapshot-seconds`, and `presence/status` via `Reflect::get`,
/// never passing raw `PeerAdvert` (`Uint8Array` fields) through `js_to_shape`.
fn js_known_devices_to_rust(val: &JsValue) -> Vec<KnownDeviceAdvert> {
    if !Array::is_array(val) {
        return Vec::new();
    }
    let list: &Array = val.unchecked_ref();
    let mut out = Vec::with_capacity(list.length() as usize);
    for entry in list.iter() {
        if !entry.is_object() || entry.is_null() {
            continue;
        }
        let Some(device_id) = Reflect::get(&entry, &JsValue::from_str("deviceId"))
            .ok()
            .and_then(|v| v.as_string())
        else {
            continue;
        };
        let Ok(advert_js) = Reflect::get(&entry, &JsValue::from_str("advert")) else {
            continue;
        };
        if !advert_js.is_object() || advert_js.is_null() {
            continue;
        }
        let mut advert_map = Map::new();
        if let Ok(self_val) = Reflect::get(&advert_js, &JsValue::from_str("agent/self"))
            && let Some(parsed_self) = js_agent_self_advert_to_json(&self_val)
        {
            advert_map.insert("agent/self".to_owned(), parsed_self);
        }
        if let Ok(ss) = Reflect::get(&advert_js, &JsValue::from_str("snapshot-seconds"))
            && let Some(num) = ss.as_f64().and_then(serde_json::Number::from_f64)
        {
            advert_map.insert("snapshot-seconds".to_owned(), Value::Number(num));
        }
        if let Ok(ps) = Reflect::get(&advert_js, &JsValue::from_str("presence/status"))
            && let Some(s) = ps.as_string()
        {
            advert_map.insert("presence/status".to_owned(), Value::String(s));
        }
        out.push(KnownDeviceAdvert {
            device_id,
            advert: advert_map,
        });
    }
    out
}

#[wasm_bindgen(js_name = detailsShared)]
pub fn wasm_details_shared(agent: &JsValue) -> Result<bool, JsValue> {
    let parsed: AgentIdentity = js_to_serde(agent)?;
    Ok(details_shared(&parsed))
}

#[wasm_bindgen(js_name = identityCacheKey)]
#[must_use]
pub fn wasm_identity_cache_key(harness: &str, cwd: &str) -> String {
    identity_cache_key(harness, cwd)
}

#[wasm_bindgen(js_name = planRegisterAgent)]
pub fn wasm_plan_register_agent(
    opts: &JsValue,
    existing_cached_id: Option<String>,
    peer_id: &str,
    started_at: &str,
) -> Result<JsValue, JsValue> {
    let parsed_opts: RegisterAgentInput = js_to_serde(opts)?;
    comms_result_to_js(plan_register_agent(
        &parsed_opts,
        existing_cached_id.as_deref(),
        peer_id,
        started_at,
    ))
}

#[wasm_bindgen(js_name = planUpdateAgent)]
pub fn wasm_plan_update_agent(
    existing: &JsValue,
    id: &str,
    patch: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed_existing: Option<AgentIdentity> = if existing.is_undefined() || existing.is_null() {
        None
    } else {
        Some(js_to_serde(existing)?)
    };
    let parsed_patch: AgentUpdatePatch = js_to_serde(patch)?;
    comms_result_to_js(plan_update_agent(
        parsed_existing.as_ref(),
        id,
        &parsed_patch,
    ))
}

#[wasm_bindgen(js_name = selectAgent)]
pub fn wasm_select_agent(
    local: &JsValue,
    known_devices: &JsValue,
    now_ms: f64,
    presence_stale_after_ms: f64,
    id: &str,
) -> Result<JsValue, JsValue> {
    let parsed_local: Option<AgentIdentity> = if local.is_undefined() || local.is_null() {
        None
    } else {
        Some(js_to_serde(local)?)
    };
    let devices = js_known_devices_to_rust(known_devices);
    match select_agent(
        parsed_local.as_ref(),
        &devices,
        now_ms,
        presence_stale_after_ms,
        id,
    ) {
        Some(agent) => serde_to_js(&agent),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = selectVisibleAgents)]
pub fn wasm_select_visible_agents(
    local_agents: &JsValue,
    known_devices: &JsValue,
    now_ms: f64,
    presence_stale_after_ms: f64,
    requester_id: &str,
) -> Result<JsValue, JsValue> {
    let parsed_local: Vec<AgentIdentity> = js_to_serde(local_agents)?;
    let devices = js_known_devices_to_rust(known_devices);
    serde_to_js(&select_visible_agents(
        &parsed_local,
        &devices,
        now_ms,
        presence_stale_after_ms,
        requester_id,
    ))
}

#[wasm_bindgen(js_name = planSetAgentOffline)]
pub fn wasm_plan_set_agent_offline(
    existing: &JsValue,
    id: &str,
    owner_peer_id: &str,
) -> Result<JsValue, JsValue> {
    let parsed_existing: Option<AgentIdentity> = if existing.is_undefined() || existing.is_null() {
        None
    } else {
        Some(js_to_serde(existing)?)
    };
    serde_to_js(&plan_set_agent_offline(
        parsed_existing.as_ref(),
        id,
        owner_peer_id,
    ))
}

// ---------------------------------------------------------------------------
// StaleAgentChecker (#500)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = probeIntervalMs)]
#[must_use]
pub fn wasm_probe_interval_ms() -> f64 {
    PROBE_INTERVAL_MS as f64
}

#[wasm_bindgen(js_name = offlinePurgeThresholdMs)]
#[must_use]
pub fn wasm_offline_purge_threshold_ms() -> f64 {
    OFFLINE_PURGE_THRESHOLD_MS as f64
}

#[wasm_bindgen(js_name = findDeadActiveAgents)]
pub fn wasm_find_dead_active_agents(
    agents: &JsValue,
    is_alive_fn: &Function,
) -> Result<JsValue, JsValue> {
    let parsed: Vec<ProbeAgentSummary> = js_to_serde(agents)?;
    let mut js_err: Option<JsValue> = None;
    let dead = find_dead_active_agents(&parsed, |pid| {
        if js_err.is_some() {
            return false;
        }
        match is_alive_fn.call1(&JsValue::UNDEFINED, &JsValue::from_f64(pid)) {
            Ok(val) => val.as_bool().unwrap_or(false),
            Err(err) => {
                js_err = Some(err);
                false
            }
        }
    });
    if let Some(err) = js_err {
        return Err(err);
    }
    serde_to_js(&dead)
}

#[wasm_bindgen(js_name = findPurgeableOfflineAgents)]
pub fn wasm_find_purgeable_offline_agents(
    agents: &JsValue,
    now_ms: f64,
) -> Result<JsValue, JsValue> {
    let parsed: Vec<ProbeAgentSummary> = js_to_serde(agents)?;
    serde_to_js(&find_purgeable_offline_agents(&parsed, now_ms))
}

// ---------------------------------------------------------------------------
// ConnectionApproval (#500)
// ---------------------------------------------------------------------------

/// Wasm handle managing pending inbound connection approvals.
#[wasm_bindgen]
#[derive(Default)]
pub struct WasmConnectionApproval {
    inner: ConnectionApprovalCore,
}

#[wasm_bindgen]
impl WasmConnectionApproval {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = handleConnectionRequest)]
    pub fn handle_connection_request(
        &mut self,
        connection_id: &str,
        req: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let parsed: InboundConnectionRequest = js_to_serde(req)?;
        let event = self.inner.handle_connection_request(connection_id, parsed);
        serde_to_js(&event)
    }

    #[wasm_bindgen(js_name = acceptConnection)]
    pub fn accept_connection(&mut self, connection_id: &str) -> Result<JsValue, JsValue> {
        match self.inner.accept_connection(connection_id) {
            Ok(pending) => serde_to_js(&pending),
            Err(msg) => Err(to_js_err(&msg)),
        }
    }

    #[wasm_bindgen(js_name = rejectConnection)]
    pub fn reject_connection(&mut self, connection_id: &str) -> Result<JsValue, JsValue> {
        match self.inner.reject_connection(connection_id) {
            Ok(pending) => serde_to_js(&pending),
            Err(msg) => Err(to_js_err(&msg)),
        }
    }

    #[wasm_bindgen(js_name = listPendingConnections)]
    pub fn list_pending_connections(&self) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.list_pending_connections())
    }
}

#[wasm_bindgen(js_name = buildConnectToRemote)]
pub fn wasm_build_connect_to_remote(
    host: &str,
    port: f64,
    peer_id: &str,
    data_port: f64,
    local_agent_name: Option<String>,
) -> Result<JsValue, JsValue> {
    serde_to_js(&build_connect_to_remote(
        host,
        port,
        peer_id,
        data_port,
        local_agent_name.as_deref(),
    ))
}

#[wasm_bindgen(js_name = buildSelfPeerInfo)]
pub fn wasm_build_self_peer_info(
    peer_id: &str,
    data_port: f64,
    started_at: &str,
) -> Result<JsValue, JsValue> {
    serde_to_js(&build_self_peer_info(peer_id, data_port, started_at))
}

// ---------------------------------------------------------------------------
// Naming and NamingActions (#500)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = formatNameFor)]
pub fn wasm_format_name_for(
    parts: &JsValue,
    beside_full_id: Option<bool>,
) -> Result<String, JsValue> {
    let id = prop_get(parts, "id")?
        .as_string()
        .ok_or_else(|| to_js_err("parts.id must be a string"))?;
    let petname = prop_get(parts, "petname").ok().and_then(|v| v.as_string());
    let self_name = prop_get(parts, "selfName").ok().and_then(|v| v.as_string());
    Ok(format_name_for(
        &DisplayNameParts {
            id,
            petname,
            self_name,
        },
        beside_full_id.unwrap_or(false),
    ))
}

#[wasm_bindgen(js_name = plainNamer)]
#[must_use]
pub fn wasm_plain_namer(id: &str, options: &JsValue) -> String {
    plain_namer(id, &js_to_name_options(options))
}

#[wasm_bindgen(js_name = idWithNames)]
#[must_use]
pub fn wasm_id_with_names(id: &str, names_beside_full_id: &str) -> String {
    id_with_names(id, names_beside_full_id)
}

#[wasm_bindgen(js_name = validateMachineName)]
pub fn wasm_validate_machine_name(name: Option<String>) -> Result<JsValue, JsValue> {
    comms_result_to_js(validate_machine_name(name.as_deref()))
}

#[wasm_bindgen(js_name = validatePrincipalName)]
pub fn wasm_validate_principal_name(name: Option<String>) -> Result<JsValue, JsValue> {
    comms_result_to_js(validate_principal_name(name.as_deref()))
}

#[wasm_bindgen(js_name = mergeSelfNames)]
pub fn wasm_merge_self_names(issuer_names: &JsValue, agents: &JsValue) -> Result<JsValue, JsValue> {
    let issuers: Vec<(String, String)> = js_to_serde(issuer_names)?;
    let arr = Array::from(agents);
    let mut agent_pairs = Vec::with_capacity(arr.length() as usize);
    for item in arr.iter() {
        let Some(id) = prop_get(&item, "id").ok().and_then(|v| v.as_string()) else {
            continue;
        };
        let Some(name) = prop_get(&item, "name").ok().and_then(|v| v.as_string()) else {
            continue;
        };
        agent_pairs.push((id, name));
    }
    let merged = merge_self_names(&issuers, &agent_pairs);
    let pairs: Vec<(String, String)> = merged.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    serde_to_js(&pairs)
}

#[wasm_bindgen(js_name = collectNameParts)]
pub fn wasm_collect_name_parts(
    petnames: &JsValue,
    self_names: &JsValue,
) -> Result<JsValue, JsValue> {
    let pet_map = js_to_ordered_string_map(petnames)?;
    let self_map = js_to_ordered_string_map(self_names)?;
    serde_to_js(&collect_name_parts(&pet_map, &self_map))
}

/// Wasm handle wrapping a resolved snapshot namer for one requester's view.
#[wasm_bindgen]
pub struct WasmResolvedNamer {
    inner: ResolvedNamer,
}

#[wasm_bindgen]
impl WasmResolvedNamer {
    #[wasm_bindgen(constructor)]
    pub fn new(petnames: &JsValue, self_names: &JsValue) -> Result<Self, JsValue> {
        let pet_map = js_to_ordered_string_map(petnames)?;
        let self_map = js_to_ordered_string_map(self_names)?;
        Ok(Self {
            inner: ResolvedNamer::new(pet_map, self_map),
        })
    }

    #[wasm_bindgen]
    #[must_use]
    pub fn format(&self, id: &str, options: &JsValue) -> String {
        self.inner.format(id, &js_to_name_options(options))
    }
}

#[wasm_bindgen(js_name = namingUnavailable)]
pub fn wasm_naming_unavailable() -> Result<JsValue, JsValue> {
    serde_to_js(&naming_unavailable())
}

#[wasm_bindgen(js_name = formatPetnameSet)]
pub fn wasm_format_petname_set(device: &str, label: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_petname_set(device, label))
}

#[wasm_bindgen(js_name = formatPetnameClear)]
pub fn wasm_format_petname_clear(device: &str, cleared: bool) -> Result<JsValue, JsValue> {
    serde_to_js(&format_petname_clear(device, cleared))
}

#[wasm_bindgen(js_name = formatPetnameList)]
pub fn wasm_format_petname_list(entries: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<(String, String)> = js_to_serde(entries)?;
    serde_to_js(&format_petname_list(&parsed))
}

#[wasm_bindgen(js_name = formatMachineName)]
pub fn wasm_format_machine_name(name: Option<String>) -> Result<JsValue, JsValue> {
    serde_to_js(&format_machine_name(name.as_deref()))
}

#[wasm_bindgen(js_name = formatPrincipalName)]
pub fn wasm_format_principal_name(name: Option<String>) -> Result<JsValue, JsValue> {
    serde_to_js(&format_principal_name(name.as_deref()))
}

// ---------------------------------------------------------------------------
// LanWebUis (#500)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = lanWebUiStaleAfterMs)]
#[must_use]
pub fn wasm_lan_web_ui_stale_after_ms() -> f64 {
    LAN_WEB_UI_STALE_AFTER_MS as f64
}

/// Wasm handle owning the bounded, expiring LAN web UI table.
#[wasm_bindgen]
#[derive(Default)]
pub struct WasmLanWebUis {
    inner: LanWebUis,
}

#[wasm_bindgen]
impl WasmLanWebUis {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen]
    pub fn record(
        &mut self,
        peer_id: &str,
        host: &str,
        web_port: f64,
        now_ms: f64,
    ) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.record(peer_id, host, web_port, now_ms))
    }

    #[wasm_bindgen]
    pub fn list(&mut self, now_ms: f64) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.list(now_ms))
    }
}

#[wasm_bindgen(js_name = formatLanWebUisAction)]
pub fn wasm_format_lan_web_uis_action(entries: &JsValue) -> Result<JsValue, JsValue> {
    if entries.is_undefined() || entries.is_null() {
        return serde_to_js(&format_lan_web_uis_action(None));
    }
    let parsed: Vec<(LanWebUiEntry, String)> = js_to_serde(entries)?;
    serde_to_js(&format_lan_web_uis_action(Some(&parsed)))
}

// ---------------------------------------------------------------------------
// AgentListFormat (#500)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = abbreviateCwd)]
#[must_use]
pub fn wasm_abbreviate_cwd(cwd: &str, home_dir: &str) -> String {
    abbreviate_cwd(cwd, home_dir)
}

#[wasm_bindgen(js_name = renderAgentList)]
pub fn wasm_render_agent_list(input: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: RenderAgentListInput = js_to_serde(input)?;
    serde_to_js(&render_agent_list(&parsed))
}

// ---------------------------------------------------------------------------
// DeliveryEngine (#501)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = maxLocalDeliveryDedupKeys)]
#[must_use]
pub fn wasm_max_local_delivery_dedup_keys() -> f64 {
    MAX_LOCAL_DELIVERY_DEDUP_KEYS as f64
}

#[wasm_bindgen(js_name = deliveryQueueEvictCount)]
#[must_use]
pub fn wasm_delivery_queue_evict_count(queue_len: f64) -> f64 {
    let len = if queue_len.is_finite() && queue_len >= 0.0 {
        queue_len as usize
    } else {
        0
    };
    delivery_queue_evict_count(len) as f64
}

#[wasm_bindgen(js_name = canonicalEventKey)]
pub fn wasm_canonical_event_key(event: &JsValue) -> Result<String, JsValue> {
    let parsed: DeliveryEvent = js_to_serde(event)?;
    Ok(canonical_event_key(&parsed))
}

#[wasm_bindgen(js_name = mergeRoomRecords)]
pub fn wasm_merge_room_records(existing: &JsValue, incoming: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_existing: Option<Room> = if existing.is_undefined() || existing.is_null() {
        None
    } else {
        Some(js_to_serde(existing)?)
    };
    let parsed_incoming: Room = js_to_serde(incoming)?;
    serde_to_js(&merge_room_records(
        parsed_existing.as_ref(),
        parsed_incoming,
    ))
}

#[wasm_bindgen(js_name = refreshRoomMembership)]
pub fn wasm_refresh_room_membership(room: &JsValue) -> Result<JsValue, JsValue> {
    let mut parsed: Room = js_to_serde(room)?;
    refresh_room_membership(&mut parsed);
    serde_to_js(&parsed)
}

#[wasm_bindgen(js_name = recordRoomMemberOp)]
pub fn wasm_record_room_member_op(
    room: &JsValue,
    is_invited: bool,
    is_join: bool,
    agent_id: &str,
) -> Result<JsValue, JsValue> {
    let mut parsed: Room = js_to_serde(room)?;
    record_room_member_op(&mut parsed, is_invited, is_join, agent_id);
    serde_to_js(&parsed)
}

#[wasm_bindgen(js_name = planPresenceAdvert)]
pub fn wasm_plan_presence_advert(existing: &JsValue, status: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_existing: Option<AgentIdentity> = if existing.is_undefined() || existing.is_null() {
        None
    } else {
        Some(js_to_serde(existing)?)
    };
    let parsed_status: AgentStatus = js_to_serde(status)?;
    match plan_presence_advert(parsed_existing.as_ref(), parsed_status) {
        Some(updated) => serde_to_js(&updated),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = planAgentUpsert)]
pub fn wasm_plan_agent_upsert(existing: &JsValue, incoming: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_existing: Option<AgentIdentity> = if existing.is_undefined() || existing.is_null() {
        None
    } else {
        Some(js_to_serde(existing)?)
    };
    let parsed_incoming: AgentIdentity = js_to_serde(incoming)?;
    match plan_agent_upsert(parsed_existing.as_ref(), parsed_incoming) {
        Some(merged) => serde_to_js(&merged),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = planAgentOffline)]
pub fn wasm_plan_agent_offline(
    peer_id: &str,
    existing: &JsValue,
    agent_id: &str,
) -> Result<JsValue, JsValue> {
    let parsed_existing: Option<AgentIdentity> = if existing.is_undefined() || existing.is_null() {
        None
    } else {
        Some(js_to_serde(existing)?)
    };
    serde_to_js(&plan_agent_offline(
        peer_id,
        parsed_existing.as_ref(),
        agent_id,
    ))
}

#[wasm_bindgen(js_name = planRoomUpsert)]
pub fn wasm_plan_room_upsert(existing: &JsValue, incoming: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_existing: Option<Room> = if existing.is_undefined() || existing.is_null() {
        None
    } else {
        Some(js_to_serde(existing)?)
    };
    let parsed_incoming: Room = js_to_serde(incoming)?;
    match plan_room_upsert(parsed_existing.as_ref(), parsed_incoming) {
        Some(merged) => serde_to_js(&merged),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = planApplyPatchDelivery)]
pub fn wasm_plan_apply_patch_delivery(
    peer_id: &str,
    agent_id: &str,
    has_on_delivery: bool,
    event: &JsValue,
    local_keys: &JsValue,
    is_shut_down: bool,
) -> Result<JsValue, JsValue> {
    let parsed_event: DeliveryEvent = js_to_serde(event)?;
    let parsed_keys: Vec<String> = js_to_serde(local_keys)?;
    serde_to_js(&plan_apply_patch_delivery(
        peer_id,
        agent_id,
        has_on_delivery,
        &parsed_event,
        &parsed_keys,
        is_shut_down,
    ))
}

#[wasm_bindgen(js_name = planFireLocalDelivery)]
pub fn wasm_plan_fire_local_delivery(
    peer_id: &str,
    agent_id: &str,
    has_on_delivery: bool,
    event: &JsValue,
    queued: &JsValue,
    local_keys: &JsValue,
    is_shut_down: bool,
) -> Result<JsValue, JsValue> {
    let parsed_event: DeliveryEvent = js_to_serde(event)?;
    let parsed_queued: Vec<DeliveryEvent> = if queued.is_undefined() || queued.is_null() {
        Vec::new()
    } else {
        js_to_serde(queued)?
    };
    let parsed_keys: Vec<String> = js_to_serde(local_keys)?;
    serde_to_js(&plan_fire_local_delivery(
        peer_id,
        agent_id,
        has_on_delivery,
        &parsed_event,
        &parsed_queued,
        &parsed_keys,
        is_shut_down,
    ))
}

/// Zero-copy routing check for `deliverToMember` without crossing the boundary with `event`.
#[wasm_bindgen(js_name = planDeliverToMemberRoute)]
#[must_use]
pub fn wasm_plan_deliver_to_member_route(
    peer_id: &str,
    member_id: &str,
    queue_len: f64,
) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "isLocal", &JsValue::from_bool(member_id == peer_id));
    prop_set(
        &obj,
        "evictCount",
        &JsValue::from_f64(delivery_queue_evict_count(nonneg_usize(queue_len)) as f64),
    );
    obj.into()
}

#[wasm_bindgen(js_name = planDeliverToRoom)]
pub fn wasm_plan_deliver_to_room(
    peer_id: &str,
    room_id: &str,
    members: &JsValue,
    event: &JsValue,
    exclude_agent: Option<String>,
) -> Result<JsValue, JsValue> {
    let parsed_members: Vec<String> = js_to_serde(members)?;
    let parsed_event: DeliveryEvent = js_to_serde(event)?;
    serde_to_js(&plan_deliver_to_room(
        peer_id,
        room_id,
        &parsed_members,
        &parsed_event,
        exclude_agent.as_deref(),
    ))
}

#[wasm_bindgen(js_name = planNotifyRoomsOfStatus)]
pub fn wasm_plan_notify_rooms_of_status(
    peer_id: &str,
    agent_id: &str,
    status: &JsValue,
    subscribed_rooms: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed_status: AgentStatus = js_to_serde(status)?;
    let parsed_rooms: Vec<(String, Vec<String>)> = js_to_serde(subscribed_rooms)?;
    serde_to_js(&plan_notify_rooms_of_status(
        peer_id,
        agent_id,
        parsed_status,
        &parsed_rooms,
    ))
}

#[wasm_bindgen(js_name = planNotifyRoomsOfNameChange)]
pub fn wasm_plan_notify_rooms_of_name_change(
    peer_id: &str,
    agent_id: &str,
    old_name: &str,
    new_name: &str,
    subscribed_rooms: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed_rooms: Vec<(String, Vec<String>)> = js_to_serde(subscribed_rooms)?;
    comms_result_to_js(plan_notify_rooms_of_name_change(
        peer_id,
        agent_id,
        old_name,
        new_name,
        &parsed_rooms,
    ))
}

#[wasm_bindgen(js_name = planEmitDeliveryStatus)]
pub fn wasm_plan_emit_delivery_status(
    peer_id: &str,
    message_id: &str,
    agent_id: &str,
    delivery: &JsValue,
    room: Option<String>,
    room_path: Option<String>,
    sender_id: Option<String>,
) -> Result<JsValue, JsValue> {
    let parsed_delivery: MessageDelivery = js_to_serde(delivery)?;
    let location = room_path.zip(sender_id);
    match plan_emit_delivery_status(
        peer_id,
        message_id,
        agent_id,
        parsed_delivery,
        room.as_deref(),
        location,
    ) {
        Some(plan) => serde_to_js(&plan),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = planMarkRead)]
pub fn wasm_plan_mark_read(
    message_id: &str,
    read_by: &str,
    room_path: &str,
    sender_id: &str,
    already_read: bool,
    has_token: bool,
    now_ms: f64,
) -> Result<JsValue, JsValue> {
    let now_u64 = if now_ms.is_finite() && now_ms >= 0.0 {
        now_ms as u64
    } else {
        0
    };
    let plan = plan_mark_read(
        message_id,
        read_by,
        room_path,
        sender_id,
        already_read,
        has_token,
        now_u64,
    )
    .map_err(|msg| to_js_err(&msg))?;

    let obj = Object::new();
    prop_set(
        &obj,
        "appendReadBy",
        &JsValue::from_bool(plan.append_read_by),
    );
    prop_set(&obj, "sendRemote", &JsValue::from_bool(plan.send_remote));
    if let Some(member_id) = plan.member_id {
        prop_set(&obj, "memberId", &JsValue::from_str(&member_id));
    }
    if let Some(path) = plan.room_path {
        prop_set(&obj, "roomPath", &JsValue::from_str(&path));
    }
    if let Some(bytes) = plan.message_id_bytes {
        prop_set(
            &obj,
            "messageIdBytes",
            &Uint8Array::from(bytes.as_slice()).into(),
        );
    }
    if let Some(at) = plan.at {
        prop_set(&obj, "at", &JsValue::from_f64(at as f64));
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = planDrainDelivery)]
pub fn wasm_plan_drain_delivery(events: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<DeliveryEvent> = js_to_serde(events)?;
    serde_to_js(&plan_drain_delivery(&parsed))
}

#[wasm_bindgen(js_name = planStateSync)]
pub fn wasm_plan_state_sync(
    peer_id: &str,
    local: &JsValue,
    incoming: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed_local: DeliverySyncLocalState = js_to_serde(local)?;
    let parsed_incoming: SerialisedState = js_to_serde(incoming)?;
    serde_to_js(&plan_state_sync(peer_id, &parsed_local, &parsed_incoming))
}
