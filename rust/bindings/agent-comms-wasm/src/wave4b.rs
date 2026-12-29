//! Wasm bindings for Wave 4B (`#507`, `#508`): coordinator role election,
//! election sessions, state intake bounds, deferred intake, peer lifecycle,
//! gossip directory index, directory admission, peer versions, agent details,
//! mesh graph, and hub forwarding.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use agent_comms_core::agent_details::{
    AGENT_DETAILS_CAPABILITY_VERB, AGENT_DETAILS_VERB, AgentDetails, AgentDetailsCache,
    DETAILS_ROUTE_RETRY_MS, DETAILS_ROUTE_WAIT_MS, RefreshAgentSummary,
    handle_agent_details_request, is_transient_details_outcome, own_agent_details_of,
    parse_agent_details, plan_agent_details_refresh_summaries,
};
use agent_comms_core::coordinator_role::{
    CoordinatorRoleState, DeparturePlan, HandleClaimPlan, HoldingTransition,
};
use agent_comms_core::deferred_intake::{
    DeferredIntake, MAX_HELD_AGENTS_PER_SENDER, MAX_HELD_DEPARTURES_PER_SENDER, MAX_HELD_SENDERS,
};
use agent_comms_core::directory_admission::{
    DirectoryAdmissionState, MAX_VERIFICATIONS_PER_BATCH, NEGATIVE_VERDICT_TTL_MS,
    ProofCheckDecision, stays_admitted,
};
use agent_comms_core::election_sessions::ElectionSessionsState;
use agent_comms_core::gateway_trust::GroupKind;
use agent_comms_core::gossip_directory::{
    KnownDevicesIndex, MembershipProofField, NameClaimField, ReadvertiseGossipInput,
    build_readvertise_gossip_payloads, parse_presence_status, should_start_gossip_interval,
};
use agent_comms_core::gossip_extensions::{AGENT_SELF_GOSSIP_KEY, PRESENCE_GOSSIP_KEY};
use agent_comms_core::hub_forwarding::{not_connected_manage_outcome, plan_hub_forwarding};
use agent_comms_core::mesh_graph::{
    build_topology_directory_entry, compute_mesh_graph, handle_path_trace_request,
    not_connected_trace_result, plan_trace_mesh_path,
};
use agent_comms_core::ordered_json::OrderedJsonValue;
use agent_comms_core::peer_lifecycle::{
    ContestCoordinatorState, HandleDataMessagePlan, PeerLifecycleState, build_introduced_peer,
    coordinator_takeover_rounds, plan_claim_while_alone, plan_coordinator_handover,
    plan_join_bind_error, plan_peer_list_dials, should_dial_joined_peer,
    should_retire_departed_agent, state_to_share,
};
use agent_comms_core::peer_versions::{
    AGENT_COMMS_VERSION_GOSSIP_KEY, WIRE_MESH_CORE_VERSION_GOSSIP_KEY,
    parse_agent_comms_versions_advert, parse_query_version_outcome,
};
use agent_comms_core::room_discovery::HostedRoomAdvert;
use agent_comms_core::state_intake::{
    AgentSlotsBackend, AgentSlotsState, MAX_AGENTS_PER_SOURCE, MAX_KNOWN_AGENTS,
    MAX_SNAPSHOT_ENTRIES, StateSender, admit_patch_json_with_claimed,
    admit_snapshot_json_with_claimed, is_awaiting_authority_json, is_well_formed_agent_value,
};
use agent_comms_types::PeerInfo;
use js_sys::{Array, Function, JSON, Object, Reflect, Uint8Array};
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wire_mesh_kernel::domain::room_path::{bytes_to_hex, device_id_to_hex};
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::introspection::RelayedPeer;
use wire_mesh_kernel::wire::transport::CoordinatorFrame;

use crate::wave2a::{
    js_to_ordered_object, js_to_ordered_value, ordered_value_to_js, prop_get, prop_set,
};
use crate::wave3a::{js_to_device_id, to_js_err};
use crate::{js_to_serde, serde_to_js};

pub(crate) fn u64_from_js_int(val: &JsValue, label: &str) -> Result<u64, JsValue> {
    let n = val
        .as_f64()
        .ok_or_else(|| to_js_err(&format!("{label} must be a number")))?;
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > (u64::MAX as f64) {
        return Err(to_js_err(&format!(
            "{label} must be a non-negative integer"
        )));
    }
    Ok(n as u64)
}

fn u64_ms_clamped(n: f64) -> u64 {
    if !n.is_finite() || n < 0.0 {
        0
    } else if n > (u64::MAX as f64) {
        u64::MAX
    } else {
        n as u64
    }
}

fn js_to_coordinator_frame(val: &JsValue) -> Result<CoordinatorFrame, JsValue> {
    let frame_type = prop_get(val, "type")?.as_string();
    if frame_type.as_deref() != Some("coordinator") {
        return Err(to_js_err(
            "expected CoordinatorFrame with type 'coordinator'",
        ));
    }
    let term = u64_from_js_int(&prop_get(val, "term")?, "frame.term")?;
    let coordinator = js_to_device_id(&prop_get(val, "coordinator")?)?;
    let raw_hint = prop_get(val, "capacity-hint")?;
    let capacity_hint = if raw_hint.is_undefined() || raw_hint.is_null() {
        None
    } else {
        Some(u64_from_js_int(&raw_hint, "frame.capacity-hint")?)
    };
    Ok(CoordinatorFrame {
        term,
        coordinator,
        capacity_hint,
    })
}

fn coordinator_frame_to_js(frame: &CoordinatorFrame) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "type", &JsValue::from_str("coordinator"));
    prop_set(&obj, "term", &JsValue::from_f64(frame.term as f64));
    prop_set(
        &obj,
        "coordinator",
        &Uint8Array::from(frame.coordinator.0.as_slice()).into(),
    );
    if let Some(hint) = frame.capacity_hint {
        prop_set(&obj, "capacity-hint", &JsValue::from_f64(hint as f64));
    }
    obj.into()
}

fn js_to_string_set(val: &JsValue) -> Result<HashSet<String>, JsValue> {
    let list: Vec<String> = if val.is_undefined() || val.is_null() {
        Vec::new()
    } else {
        js_to_serde(val)?
    };
    Ok(list.into_iter().collect())
}

fn js_value_to_serde_json(val: &JsValue) -> Result<Value, JsValue> {
    let json_js = JSON::stringify(val).map_err(|_| to_js_err("value is not JSON-serializable"))?;
    let raw = json_js
        .as_string()
        .ok_or_else(|| to_js_err("value serialized to undefined"))?;
    serde_json::from_str(&raw).map_err(|e| to_js_err(&e.to_string()))
}

fn serde_json_to_js_value(val: &Value) -> Result<JsValue, JsValue> {
    let raw = serde_json::to_string(val).map_err(|e| to_js_err(&e.to_string()))?;
    JSON::parse(&raw).map_err(|_| to_js_err("failed to parse serialized JSON"))
}

// ---------------------------------------------------------------------------
// Constants & generic byte-hex helper
// ---------------------------------------------------------------------------

/// Lowercase byte-exact hex for arbitrary-length device/session byte strings.
#[wasm_bindgen(js_name = bytesToHex)]
#[must_use]
pub fn wasm_bytes_to_hex(bytes: &[u8]) -> String {
    bytes_to_hex(bytes)
}

#[wasm_bindgen(js_name = wave4bConstants)]
#[must_use]
pub fn wasm_wave4b_constants() -> JsValue {
    let obj = Object::new();
    prop_set(
        &obj,
        "MAX_SNAPSHOT_ENTRIES",
        &JsValue::from_f64(MAX_SNAPSHOT_ENTRIES as f64),
    );
    prop_set(
        &obj,
        "MAX_KNOWN_AGENTS",
        &JsValue::from_f64(MAX_KNOWN_AGENTS as f64),
    );
    prop_set(
        &obj,
        "MAX_AGENTS_PER_SOURCE",
        &JsValue::from_f64(MAX_AGENTS_PER_SOURCE as f64),
    );
    prop_set(
        &obj,
        "MAX_HELD_SENDERS",
        &JsValue::from_f64(MAX_HELD_SENDERS as f64),
    );
    prop_set(
        &obj,
        "MAX_HELD_AGENTS_PER_SENDER",
        &JsValue::from_f64(MAX_HELD_AGENTS_PER_SENDER as f64),
    );
    prop_set(
        &obj,
        "MAX_HELD_DEPARTURES_PER_SENDER",
        &JsValue::from_f64(MAX_HELD_DEPARTURES_PER_SENDER as f64),
    );
    prop_set(
        &obj,
        "COORDINATOR_TAKEOVER_ROUNDS",
        &JsValue::from_f64(f64::from(coordinator_takeover_rounds())),
    );
    prop_set(
        &obj,
        "MAX_VERIFICATIONS_PER_BATCH",
        &JsValue::from_f64(MAX_VERIFICATIONS_PER_BATCH as f64),
    );
    prop_set(
        &obj,
        "NEGATIVE_VERDICT_TTL_MS",
        &JsValue::from_f64(NEGATIVE_VERDICT_TTL_MS),
    );
    prop_set(
        &obj,
        "AGENT_COMMS_VERSION_GOSSIP_KEY",
        &JsValue::from_str(AGENT_COMMS_VERSION_GOSSIP_KEY),
    );
    prop_set(
        &obj,
        "AGENT_DETAILS_VERB",
        &JsValue::from_str(AGENT_DETAILS_VERB),
    );
    prop_set(
        &obj,
        "AGENT_DETAILS_CAPABILITY_VERB",
        &JsValue::from_str(AGENT_DETAILS_CAPABILITY_VERB),
    );
    prop_set(
        &obj,
        "DETAILS_ROUTE_WAIT_MS",
        &JsValue::from_f64(DETAILS_ROUTE_WAIT_MS),
    );
    prop_set(
        &obj,
        "DETAILS_ROUTE_RETRY_MS",
        &JsValue::from_f64(DETAILS_ROUTE_RETRY_MS),
    );
    obj.into()
}

// ---------------------------------------------------------------------------
// coordinator_role (#507)
// ---------------------------------------------------------------------------

#[wasm_bindgen]
pub struct WasmCoordinatorRole {
    inner: CoordinatorRoleState,
}

#[wasm_bindgen]
impl WasmCoordinatorRole {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new(claim_wait_ms: f64) -> Self {
        Self {
            inner: CoordinatorRoleState::new(u64_ms_clamped(claim_wait_ms)),
        }
    }

    #[wasm_bindgen(js_name = isHolder)]
    #[must_use]
    pub fn is_holder(&self) -> bool {
        self.inner.is_holder()
    }

    #[wasm_bindgen]
    pub fn current(&self) -> Result<JsValue, JsValue> {
        match self.inner.current() {
            Some(view) => serde_to_js(&view),
            None => Ok(JsValue::UNDEFINED),
        }
    }

    #[wasm_bindgen(js_name = claimIfVacant)]
    pub fn claim_if_vacant(&mut self, own_peer_id: &str) -> Result<JsValue, JsValue> {
        let frame = self
            .inner
            .claim_if_vacant(own_peer_id)
            .map_err(|e| to_js_err(&e))?;
        Ok(frame.map_or(JsValue::UNDEFINED, |f| coordinator_frame_to_js(&f)))
    }

    #[wasm_bindgen(js_name = claimIfVacantAfterWait)]
    pub fn claim_if_vacant_after_wait(&mut self, own_peer_id: &str) -> Result<JsValue, JsValue> {
        let schedule = self
            .inner
            .claim_if_vacant_after_wait(own_peer_id)
            .map_err(|e| to_js_err(&e))?;
        let Some(s) = schedule else {
            return Ok(JsValue::UNDEFINED);
        };
        let obj = Object::new();
        prop_set(&obj, "generation", &JsValue::from_f64(s.generation as f64));
        prop_set(&obj, "waitMs", &JsValue::from_f64(s.wait_ms as f64));
        Ok(obj.into())
    }

    #[wasm_bindgen(js_name = announceToBegin)]
    pub fn announce_to_begin(
        &mut self,
        handle_id: &str,
        election_peers: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let peers = js_to_string_set(election_peers)?;
        let plan = self.inner.announce_to_begin(handle_id, &peers);
        let out = Object::new();
        if let Some(frame) = plan.current_frame {
            prop_set(&out, "currentFrame", &coordinator_frame_to_js(&frame));
        }
        let cancelled = Array::new();
        for id in plan.cancelled_pending_ids {
            cancelled.push(&JsValue::from_f64(id as f64));
        }
        prop_set(&out, "cancelledPendingIds", &cancelled.into());
        let released = Array::new();
        for item in plan.released {
            let entry = Object::new();
            prop_set(&entry, "senderId", &JsValue::from_str(&item.sender_id));
            prop_set(&entry, "frame", &coordinator_frame_to_js(&item.frame));
            released.push(&entry.into());
        }
        prop_set(&out, "released", &released.into());
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = handleClaim)]
    pub fn handle_claim(
        &mut self,
        own_peer_id: &str,
        sender_id: &str,
        frame_js: &JsValue,
        election_peers: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let frame = js_to_coordinator_frame(frame_js)?;
        let peers = js_to_string_set(election_peers)?;
        let plan = self
            .inner
            .handle_claim(own_peer_id, sender_id, frame, &peers)
            .map_err(|e| to_js_err(&e))?;
        let obj = Object::new();
        match plan {
            HandleClaimPlan::Noop => {
                prop_set(&obj, "kind", &JsValue::from_str("noop"));
            }
            HandleClaimPlan::SetAside {
                schedule_pending_id,
                cancelled_pending_ids,
                wait_ms,
            } => {
                prop_set(&obj, "kind", &JsValue::from_str("setAside"));
                if let Some(id) = schedule_pending_id {
                    prop_set(&obj, "schedulePendingId", &JsValue::from_f64(id as f64));
                }
                let cancelled = Array::new();
                for id in cancelled_pending_ids {
                    cancelled.push(&JsValue::from_f64(id as f64));
                }
                prop_set(&obj, "cancelledPendingIds", &cancelled.into());
                prop_set(&obj, "waitMs", &JsValue::from_f64(wait_ms as f64));
            }
            HandleClaimPlan::Accepted {
                holder_hex,
                broadcast_frame,
            } => {
                prop_set(&obj, "kind", &JsValue::from_str("accepted"));
                prop_set(&obj, "holderHex", &JsValue::from_str(&holder_hex));
                prop_set(
                    &obj,
                    "broadcastFrame",
                    &coordinator_frame_to_js(&broadcast_frame),
                );
            }
            HandleClaimPlan::RetainedReply { reply_frame } => {
                prop_set(&obj, "kind", &JsValue::from_str("retainedReply"));
                prop_set(&obj, "replyFrame", &coordinator_frame_to_js(&reply_frame));
            }
        }
        Ok(obj.into())
    }

    #[wasm_bindgen(js_name = expirePending)]
    pub fn expire_pending(&mut self, pending_id: f64) {
        self.inner.expire_pending(u64_ms_clamped(pending_id));
    }

    #[wasm_bindgen(js_name = handleDeparture)]
    pub fn handle_departure(
        &mut self,
        own_peer_id: &str,
        departed_peer_id: &str,
        election_peers: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let peers = js_to_string_set(election_peers)?;
        let plan = self
            .inner
            .handle_departure(own_peer_id, departed_peer_id, &peers)
            .map_err(|e| to_js_err(&e))?;
        let obj = Object::new();
        match plan {
            DeparturePlan::Ignore => {
                prop_set(&obj, "kind", &JsValue::from_str("ignore"));
            }
            DeparturePlan::ClaimNow { frame } => {
                prop_set(&obj, "kind", &JsValue::from_str("claimNow"));
                prop_set(&obj, "frame", &coordinator_frame_to_js(&frame));
            }
            DeparturePlan::WaitForTakeover(schedule) => {
                prop_set(&obj, "kind", &JsValue::from_str("waitForTakeover"));
                prop_set(
                    &obj,
                    "generation",
                    &JsValue::from_f64(schedule.generation as f64),
                );
                prop_set(&obj, "waitMs", &JsValue::from_f64(schedule.wait_ms as f64));
            }
        }
        Ok(obj.into())
    }

    #[wasm_bindgen(js_name = onClaimWaitFired)]
    pub fn on_claim_wait_fired(
        &mut self,
        own_peer_id: &str,
        generation: f64,
        election_peers: &JsValue,
    ) -> Result<JsValue, JsValue> {
        let peers = js_to_string_set(election_peers)?;
        let claimed = self
            .inner
            .on_claim_wait_fired(own_peer_id, u64_ms_clamped(generation), &peers)
            .map_err(|e| to_js_err(&e))?;
        Ok(claimed.map_or(JsValue::UNDEFINED, |f| coordinator_frame_to_js(&f)))
    }

    #[wasm_bindgen(js_name = applyHoldingTransition)]
    #[must_use]
    pub fn apply_holding_transition(&mut self) -> JsValue {
        match self.inner.apply_holding_transition() {
            Some(HoldingTransition::Gained) => JsValue::from_str("gained"),
            Some(HoldingTransition::Lost) => JsValue::from_str("lost"),
            None => JsValue::UNDEFINED,
        }
    }

    #[wasm_bindgen]
    #[must_use]
    pub fn stop(&mut self) -> JsValue {
        let plan = self.inner.stop();
        let arr = Array::new();
        for id in plan.cancelled_pending_ids {
            arr.push(&JsValue::from_f64(id as f64));
        }
        let obj = Object::new();
        prop_set(&obj, "cancelledPendingIds", &arr.into());
        obj.into()
    }
}

// ---------------------------------------------------------------------------
// election_sessions (#507)
// ---------------------------------------------------------------------------

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmElectionSessions {
    inner: ElectionSessionsState,
}

#[wasm_bindgen]
impl WasmElectionSessions {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen]
    pub fn enrol(&mut self, session_id: f64, peer_id: &str) {
        self.inner.enrol(u64_ms_clamped(session_id), peer_id);
    }

    #[wasm_bindgen(js_name = isEnrolled)]
    #[must_use]
    pub fn is_enrolled(&self, session_id: f64) -> bool {
        self.inner.is_enrolled(u64_ms_clamped(session_id))
    }

    #[wasm_bindgen]
    pub fn delete(&mut self, session_id: f64) {
        self.inner.delete(u64_ms_clamped(session_id));
    }

    #[wasm_bindgen]
    pub fn clear(&mut self) {
        self.inner.clear();
    }

    #[wasm_bindgen(js_name = hasPeer)]
    #[must_use]
    pub fn has_peer(&self, device_hex: &str) -> bool {
        self.inner.has_peer(device_hex)
    }

    #[wasm_bindgen(js_name = peerIds)]
    pub fn peer_ids(&self) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.peer_ids())
    }

    #[wasm_bindgen(js_name = beginBroadcast)]
    pub fn begin_broadcast(&mut self, frame_js: &JsValue) -> Result<JsValue, JsValue> {
        let frame = js_to_coordinator_frame(frame_js)?;
        let ids = self.inner.begin_broadcast(&frame);
        let arr = Array::new();
        for id in ids {
            arr.push(&JsValue::from_f64(id as f64));
        }
        Ok(arr.into())
    }

    #[wasm_bindgen(js_name = beginSendTo)]
    pub fn begin_send_to(&mut self, peer_id: &str, frame_js: &JsValue) -> Result<JsValue, JsValue> {
        let frame = js_to_coordinator_frame(frame_js)?;
        let ids = self.inner.begin_send_to(peer_id, &frame);
        let arr = Array::new();
        for id in ids {
            arr.push(&JsValue::from_f64(id as f64));
        }
        Ok(arr.into())
    }

    #[wasm_bindgen(js_name = finishSend)]
    #[must_use]
    pub fn finish_send(&mut self, session_id: f64) -> JsValue {
        self.inner
            .finish_send(u64_ms_clamped(session_id))
            .map_or(JsValue::UNDEFINED, |f| coordinator_frame_to_js(&f))
    }
}

// ---------------------------------------------------------------------------
// state_intake (#507)
// ---------------------------------------------------------------------------

struct JsAgentSlotsBackend<'a> {
    obj: &'a Object,
    pending_deletes: &'a RefCell<Vec<String>>,
}

impl<'a> JsAgentSlotsBackend<'a> {
    fn invoke(&self, method: &str, args: &[&JsValue]) -> Option<JsValue> {
        let fn_val = Reflect::get(self.obj, &JsValue::from_str(method)).ok()?;
        let func: Function = fn_val.dyn_into().ok()?;
        let arr = Array::new();
        for arg in args {
            arr.push(arg);
        }
        func.apply(self.obj, &arr).ok()
    }
}

impl AgentSlotsBackend for JsAgentSlotsBackend<'_> {
    fn has_agent(&self, agent_id: &str) -> bool {
        self.invoke("has", &[&JsValue::from_str(agent_id)])
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    fn agent_count(&self) -> usize {
        self.invoke("size", &[])
            .and_then(|v| v.as_f64())
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map_or(0, |n| n as usize)
    }

    fn is_offline_agent(&self, agent_id: &str) -> bool {
        self.invoke("statusOf", &[&JsValue::from_str(agent_id)])
            .and_then(|v| v.as_string())
            .as_deref()
            == Some("offline")
    }

    fn own_id(&self) -> String {
        self.invoke("ownId", &[])
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    }

    fn evict_first_matching(
        &mut self,
        keep: &HashSet<String>,
        own_id: &str,
        source_filter: Option<&HashMap<String, String>>,
        source: Option<&str>,
    ) -> Option<String> {
        let iterable = self.invoke("offlineOldestFirst", &[])?;
        let iter = js_sys::try_iter(&iterable).ok()??;
        for step in iter {
            let Ok(id_val) = step else {
                break;
            };
            let Some(id) = id_val.as_string() else {
                continue;
            };
            if keep.contains(&id) || id == own_id {
                continue;
            }
            if !self.is_offline_agent(&id) {
                continue;
            }
            if let Some(src) = source {
                let recorded = source_filter
                    .and_then(|map| map.get(&id))
                    .map(String::as_str);
                if recorded != Some(src) {
                    continue;
                }
            }
            let _ = self.invoke("forget", &[&JsValue::from_str(&id)]);
            return Some(id);
        }
        None
    }

    fn take_deferred_deletions(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.pending_deletes.borrow_mut())
    }
}

fn require_backend(val: &JsValue) -> Result<Object, JsValue> {
    val.clone()
        .dyn_into::<Object>()
        .map_err(|_| to_js_err("expected AgentSlotsBackend object"))
}

fn js_to_state_sender(sender: &JsValue) -> Result<StateSender, JsValue> {
    let id = prop_get(sender, "id")?
        .as_string()
        .ok_or_else(|| to_js_err("StateSender.id must be a string"))?;
    let is_coordinator = prop_get(sender, "isCoordinator")?
        .as_bool()
        .unwrap_or(false);
    Ok(StateSender { id, is_coordinator })
}

#[wasm_bindgen(js_name = isWellFormedAgent)]
pub fn wasm_is_well_formed_agent(key: &str, agent: &JsValue) -> Result<bool, JsValue> {
    let val = js_to_ordered_value(agent).map_err(|e| to_js_err(&e))?;
    Ok(is_well_formed_agent_value(key, &val))
}

#[wasm_bindgen(js_name = isAwaitingAuthority)]
pub fn wasm_is_awaiting_authority(patch: &JsValue, sender: &JsValue) -> Result<bool, JsValue> {
    let obj = js_to_ordered_object(patch).map_err(|e| to_js_err(&e))?;
    let sender = js_to_state_sender(sender)?;
    Ok(is_awaiting_authority_json(&obj, &sender))
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmAgentSlots {
    inner: RefCell<AgentSlotsState>,
    pending_deletes: RefCell<Vec<String>>,
}

impl WasmAgentSlots {
    fn flush_pending(&self) {
        loop {
            let pending = {
                let mut q = self.pending_deletes.borrow_mut();
                if q.is_empty() {
                    return;
                }
                std::mem::take(&mut *q)
            };
            let mut inner = self.inner.borrow_mut();
            for id in pending {
                inner.on_agent_deleted(&id);
            }
        }
    }
}

#[wasm_bindgen]
impl WasmAgentSlots {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = onAgentDeleted)]
    pub fn on_agent_deleted(&self, agent_id: &str) {
        if let Ok(mut guard) = self.inner.try_borrow_mut() {
            guard.on_agent_deleted(agent_id);
        } else {
            self.pending_deletes.borrow_mut().push(agent_id.to_owned());
        }
    }

    #[wasm_bindgen(js_name = sourceOf)]
    #[must_use]
    pub fn source_of(&self, agent_id: &str) -> Option<String> {
        self.flush_pending();
        self.inner.borrow().source_of(agent_id).map(str::to_owned)
    }

    #[wasm_bindgen(js_name = heldFrom)]
    pub fn held_from(
        &self,
        source: &str,
        keep: &JsValue,
        backend_js: &JsValue,
    ) -> Result<f64, JsValue> {
        self.flush_pending();
        let keep_set = js_to_string_set(keep)?;
        let backend_obj = require_backend(backend_js)?;
        let backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        let res = self
            .inner
            .borrow_mut()
            .held_from(source, &keep_set, &backend) as f64;
        self.flush_pending();
        Ok(res)
    }

    #[wasm_bindgen]
    pub fn release(&self, source: &str, backend_js: &JsValue) -> Result<(), JsValue> {
        self.flush_pending();
        let backend_obj = require_backend(backend_js)?;
        let backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        self.inner.borrow_mut().release(source, &backend);
        self.flush_pending();
        Ok(())
    }

    #[wasm_bindgen]
    pub fn tag(&self, agent_id: &str, source: &str) {
        self.flush_pending();
        self.inner.borrow_mut().tag(agent_id, source);
    }

    #[wasm_bindgen(js_name = evictOne)]
    pub fn evict_one(
        &self,
        keep: &JsValue,
        source: Option<String>,
        backend_js: &JsValue,
    ) -> Result<bool, JsValue> {
        self.flush_pending();
        let keep_set = js_to_string_set(keep)?;
        let backend_obj = require_backend(backend_js)?;
        let mut backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        let evicted = self
            .inner
            .borrow_mut()
            .evict_one(&keep_set, source.as_deref(), &mut backend);
        self.flush_pending();
        Ok(evicted)
    }

    #[wasm_bindgen]
    pub fn claim(
        &self,
        source: &str,
        claimed_js: &JsValue,
        agent_id: &str,
        backend_js: &JsValue,
    ) -> Result<JsValue, JsValue> {
        self.flush_pending();
        let mut claimed = js_to_string_set(claimed_js)?;
        let prev_len = claimed.len();
        let backend_obj = require_backend(backend_js)?;
        let mut backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        let admitted = self
            .inner
            .borrow_mut()
            .claim(source, &mut claimed, agent_id, &mut backend);
        self.flush_pending();
        let obj = Object::new();
        prop_set(&obj, "admitted", &JsValue::from_bool(admitted));
        prop_set(&obj, "added", &JsValue::from_bool(claimed.len() > prev_len));
        Ok(obj.into())
    }

    #[wasm_bindgen(js_name = admitSnapshot)]
    #[allow(clippy::too_many_arguments)]
    pub fn admit_snapshot(
        &self,
        state_js: &JsValue,
        sender_js: &JsValue,
        own_id: &str,
        source: &str,
        claimed_js: &JsValue,
        backend_js: &JsValue,
    ) -> Result<JsValue, JsValue> {
        self.flush_pending();
        let state = js_to_ordered_object(state_js).map_err(|e| to_js_err(&e))?;
        let sender = js_to_state_sender(sender_js)?;
        let backend_obj = require_backend(backend_js)?;
        let mut backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        let mut claimed = js_to_string_set(claimed_js)?;
        let res = {
            let mut inner = self.inner.borrow_mut();
            admit_snapshot_json_with_claimed(
                &state,
                &sender,
                own_id,
                &mut inner,
                source,
                &mut claimed,
                &mut backend,
            )
        };
        self.flush_pending();
        let out = Object::new();
        let val_js =
            ordered_value_to_js(&OrderedJsonValue::Object(res.value)).map_err(|e| to_js_err(&e))?;
        prop_set(&out, "value", &val_js);
        prop_set(&out, "refused", &JsValue::from_f64(res.refused as f64));
        let awaiting = Array::new();
        for a in &res.awaiting_authority {
            awaiting.push(&ordered_value_to_js(a).map_err(|e| to_js_err(&e))?);
        }
        prop_set(&out, "awaitingAuthority", &awaiting.into());
        prop_set(&out, "addedClaims", &serde_to_js(&res.added_claims)?);
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = admitPatch)]
    #[allow(clippy::too_many_arguments)]
    pub fn admit_patch(
        &self,
        patch_js: &JsValue,
        sender_js: &JsValue,
        own_id: &str,
        source: &str,
        claimed_js: &JsValue,
        backend_js: &JsValue,
    ) -> Result<JsValue, JsValue> {
        self.flush_pending();
        let patch = js_to_ordered_object(patch_js).map_err(|e| to_js_err(&e))?;
        let sender = js_to_state_sender(sender_js)?;
        let mut claimed = js_to_string_set(claimed_js)?;
        let backend_obj = require_backend(backend_js)?;
        let mut backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        let (admitted, added_id) = {
            let mut inner = self.inner.borrow_mut();
            admit_patch_json_with_claimed(
                &patch,
                &sender,
                own_id,
                &mut inner,
                source,
                &mut claimed,
                &mut backend,
            )
        };
        self.flush_pending();
        let out = Object::new();
        prop_set(&out, "admitted", &JsValue::from_bool(admitted));
        if let Some(id) = added_id {
            prop_set(&out, "addedId", &JsValue::from_str(&id));
        }
        Ok(out.into())
    }
}

// ---------------------------------------------------------------------------
// deferred_intake (#507)
// ---------------------------------------------------------------------------

#[wasm_bindgen]
pub struct WasmDeferredIntake {
    inner: DeferredIntake<OrderedJsonValue>,
}

#[wasm_bindgen]
impl WasmDeferredIntake {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new(ttl_ms: f64) -> Self {
        Self {
            inner: DeferredIntake::new(u64_ms_clamped(ttl_ms) as i64),
        }
    }

    #[wasm_bindgen(js_name = holdAgent)]
    pub fn hold_agent(
        &mut self,
        now_ms: f64,
        sender_id: &str,
        agent_js: &JsValue,
    ) -> Result<(), JsValue> {
        let val = js_to_ordered_value(agent_js).map_err(|e| to_js_err(&e))?;
        let id = val
            .as_object()
            .and_then(|o| o.get_str("id"))
            .ok_or_else(|| to_js_err("agent missing id"))?
            .to_owned();
        self.inner.hold_agent(now_ms as i64, sender_id, &id, val);
        Ok(())
    }

    #[wasm_bindgen(js_name = holdDeparture)]
    pub fn hold_departure(
        &mut self,
        now_ms: f64,
        sender_id: &str,
        agent_id: &str,
        current_version: Option<f64>,
    ) {
        self.inner
            .hold_departure(now_ms as i64, sender_id, agent_id, current_version);
    }

    #[wasm_bindgen]
    pub fn release(
        &mut self,
        now_ms: f64,
        holder_id: &str,
        version_of_fn: &Function,
    ) -> Result<JsValue, JsValue> {
        let released = self.inner.release(now_ms as i64, holder_id, |id| {
            version_of_fn
                .call1(&JsValue::UNDEFINED, &JsValue::from_str(id))
                .ok()
                .and_then(|v| {
                    if v.is_undefined() || v.is_null() {
                        None
                    } else {
                        v.as_f64()
                    }
                })
        });
        let agents = Array::new();
        for a in &released.agents {
            agents.push(&ordered_value_to_js(a).map_err(|e| to_js_err(&e))?);
        }
        let obj = Object::new();
        prop_set(&obj, "agents", &agents.into());
        prop_set(&obj, "departures", &serde_to_js(&released.departures)?);
        Ok(obj.into())
    }

    #[wasm_bindgen]
    pub fn drop(&mut self, sender_id: &str) {
        self.inner.drop_sender(sender_id);
    }
}

// ---------------------------------------------------------------------------
// peer_lifecycle (#507)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = planPeerListDials)]
pub fn wasm_plan_peer_list_dials(own_id: &str, peers: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<PeerInfo> = js_to_serde(peers)?;
    serde_to_js(&plan_peer_list_dials(own_id, &parsed))
}

#[wasm_bindgen(js_name = shouldDialJoinedPeer)]
#[must_use]
pub fn wasm_should_dial_joined_peer(own_id: &str, peer_id: &str) -> bool {
    should_dial_joined_peer(own_id, peer_id)
}

#[wasm_bindgen(js_name = buildIntroducedPeer)]
pub fn wasm_build_introduced_peer(
    peer_id: &str,
    data_port: f64,
    started_at: &str,
) -> Result<JsValue, JsValue> {
    serde_to_js(&build_introduced_peer(peer_id, data_port, started_at))
}

#[wasm_bindgen(js_name = stateToShare)]
pub fn wasm_state_to_share(
    state_js: &JsValue,
    own_id: &str,
    is_coordinator_or_holder: bool,
) -> Result<JsValue, JsValue> {
    let state = js_to_ordered_object(state_js).map_err(|e| to_js_err(&e))?;
    let shared = state_to_share(state, own_id, is_coordinator_or_holder);
    ordered_value_to_js(&OrderedJsonValue::Object(shared)).map_err(|e| to_js_err(&e))
}

#[wasm_bindgen(js_name = planJoinBindError)]
pub fn wasm_plan_join_bind_error(
    port: f64,
    errno_code: Option<String>,
    error_message: &str,
) -> Result<JsValue, JsValue> {
    serde_to_js(&plan_join_bind_error(
        port as u16,
        errno_code.as_deref(),
        error_message,
    ))
}

#[wasm_bindgen(js_name = planClaimWhileAlone)]
#[must_use]
pub fn wasm_plan_claim_while_alone(has_first_contact: bool) -> String {
    match plan_claim_while_alone(has_first_contact) {
        agent_comms_core::peer_lifecycle::ClaimWhileAlonePlan::ClaimNow => "claimNow".to_owned(),
        agent_comms_core::peer_lifecycle::ClaimWhileAlonePlan::ClaimAfterWait => {
            "claimAfterWait".to_owned()
        }
    }
}

#[wasm_bindgen(js_name = planCoordinatorHandover)]
pub fn wasm_plan_coordinator_handover(
    is_coordinator: bool,
    own_id: &str,
    peers_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let peers: Vec<PeerInfo> = js_to_serde(peers_js)?;
    match plan_coordinator_handover(is_coordinator, own_id, &peers) {
        Some(plan) => serde_to_js(&plan),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = shouldRetireDepartedAgent)]
#[must_use]
pub fn wasm_should_retire_departed_agent(is_holder: bool, agent_status: Option<String>) -> bool {
    should_retire_departed_agent(is_holder, agent_status.as_deref())
}

#[wasm_bindgen]
pub struct WasmContestCoordinator {
    inner: ContestCoordinatorState,
}

#[wasm_bindgen]
impl WasmContestCoordinator {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new(self_id: &str, lost_coordinator_id: &str) -> Self {
        Self {
            inner: ContestCoordinatorState::new(self_id.to_owned(), lost_coordinator_id.to_owned()),
        }
    }

    #[wasm_bindgen(js_name = hasNextRound)]
    #[must_use]
    pub fn has_next_round(&self) -> bool {
        self.inner.round < self.inner.max_rounds
    }

    #[wasm_bindgen(js_name = onBindFailed)]
    pub fn on_bind_failed(
        &self,
        errno_code: Option<String>,
        error_message: &str,
        is_now_coordinator: bool,
    ) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.on_bind_failed(
            errno_code.as_deref(),
            error_message,
            is_now_coordinator,
        ))
    }

    #[wasm_bindgen(js_name = onRejoinOutcome)]
    pub fn on_rejoin_outcome(
        &mut self,
        dial_errno_code: Option<String>,
        dial_error_message: Option<String>,
        reached_peer_id: Option<String>,
    ) -> Result<JsValue, JsValue> {
        let err = dial_error_message
            .as_deref()
            .map(|msg| (dial_errno_code.as_deref(), msg));
        serde_to_js(
            &self
                .inner
                .on_rejoin_outcome(err, reached_peer_id.as_deref()),
        )
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmPeerLifecycle {
    inner: RefCell<PeerLifecycleState>,
    pending_deletes: RefCell<Vec<String>>,
}

impl WasmPeerLifecycle {
    fn flush_pending(&self) {
        loop {
            let pending = {
                let mut q = self.pending_deletes.borrow_mut();
                if q.is_empty() {
                    return;
                }
                std::mem::take(&mut *q)
            };
            let mut inner = self.inner.borrow_mut();
            for id in pending {
                inner.on_agent_deleted(&id);
            }
        }
    }
}

#[wasm_bindgen]
impl WasmPeerLifecycle {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = onAgentDeleted)]
    pub fn on_agent_deleted(&self, agent_id: &str) {
        if let Ok(mut guard) = self.inner.try_borrow_mut() {
            guard.on_agent_deleted(agent_id);
        } else {
            self.pending_deletes.borrow_mut().push(agent_id.to_owned());
        }
    }

    #[wasm_bindgen(js_name = forgetSource)]
    pub fn forget_source(&self, peer_id: &str, backend_js: &JsValue) -> Result<(), JsValue> {
        self.flush_pending();
        let backend_obj = require_backend(backend_js)?;
        let backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        self.inner.borrow_mut().forget_source(peer_id, &backend);
        self.flush_pending();
        Ok(())
    }

    #[wasm_bindgen(js_name = tryBeginContest)]
    #[must_use]
    pub fn try_begin_contest(&self) -> bool {
        self.flush_pending();
        let started = self.inner.borrow_mut().try_begin_contest();
        self.flush_pending();
        started
    }

    #[wasm_bindgen(js_name = endContest)]
    pub fn end_contest(&self) {
        self.flush_pending();
        self.inner.borrow_mut().end_contest();
        self.flush_pending();
    }

    #[wasm_bindgen(js_name = recordRefused)]
    #[must_use]
    pub fn record_refused(&self, peer_id: &str, refused: f64) -> Option<String> {
        self.flush_pending();
        let warning = self
            .inner
            .borrow_mut()
            .record_refused(peer_id, refused.max(0.0) as usize);
        self.flush_pending();
        warning
    }

    #[wasm_bindgen(js_name = handleDataMessage)]
    #[allow(clippy::too_many_arguments)]
    pub fn handle_data_message(
        &self,
        now_ms: f64,
        sender_id: &str,
        is_coordinator: bool,
        own_id: &str,
        msg_js: &JsValue,
        backend_js: &JsValue,
        version_of_fn: &Function,
    ) -> Result<JsValue, JsValue> {
        self.flush_pending();
        let msg = js_to_ordered_object(msg_js).map_err(|e| to_js_err(&e))?;
        let sender = StateSender {
            id: sender_id.to_owned(),
            is_coordinator,
        };
        let backend_obj = require_backend(backend_js)?;
        let mut backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        let plan = {
            let mut inner = self.inner.borrow_mut();
            inner.handle_data_message_json(
                now_ms as i64,
                &sender,
                own_id,
                &msg,
                &mut backend,
                |id| {
                    version_of_fn
                        .call1(&JsValue::UNDEFINED, &JsValue::from_str(id))
                        .ok()
                        .and_then(|v| {
                            if v.is_undefined() || v.is_null() {
                                None
                            } else {
                                v.as_f64()
                            }
                        })
                },
            )
        };
        self.flush_pending();
        let obj = Object::new();
        match plan {
            HandleDataMessagePlan::Noop => {
                prop_set(&obj, "kind", &JsValue::from_str("noop"));
            }
            HandleDataMessagePlan::ApplyStateSync {
                value,
                refusal_warning,
            } => {
                prop_set(&obj, "kind", &JsValue::from_str("applyStateSync"));
                let val_js = ordered_value_to_js(&OrderedJsonValue::Object(value))
                    .map_err(|e| to_js_err(&e))?;
                prop_set(&obj, "value", &val_js);
                if let Some(warn) = refusal_warning {
                    prop_set(&obj, "refusalWarning", &JsValue::from_str(&warn));
                }
            }
            HandleDataMessagePlan::ApplyPatch => {
                prop_set(&obj, "kind", &JsValue::from_str("applyPatch"));
            }
            HandleDataMessagePlan::RefusedPatch { refusal_warning } => {
                prop_set(&obj, "kind", &JsValue::from_str("refusedPatch"));
                if let Some(warn) = refusal_warning {
                    prop_set(&obj, "refusalWarning", &JsValue::from_str(&warn));
                }
            }
        }
        Ok(obj.into())
    }

    #[wasm_bindgen(js_name = handleHolderAccepted)]
    pub fn handle_holder_accepted(
        &self,
        now_ms: f64,
        holder_id: &str,
        own_id: &str,
        backend_js: &JsValue,
        version_of_fn: &Function,
    ) -> Result<JsValue, JsValue> {
        self.flush_pending();
        let backend_obj = require_backend(backend_js)?;
        let mut backend = JsAgentSlotsBackend {
            obj: &backend_obj,
            pending_deletes: &self.pending_deletes,
        };
        let plan = {
            let mut inner = self.inner.borrow_mut();
            inner.handle_holder_accepted_json(
                now_ms as i64,
                holder_id,
                own_id,
                &mut backend,
                |id| {
                    version_of_fn
                        .call1(&JsValue::UNDEFINED, &JsValue::from_str(id))
                        .ok()
                        .and_then(|v| {
                            if v.is_undefined() || v.is_null() {
                                None
                            } else {
                                v.as_f64()
                            }
                        })
                },
            )
        };
        self.flush_pending();
        let obj = Object::new();
        if let Some(sync) = plan.state_sync {
            let val_js =
                ordered_value_to_js(&OrderedJsonValue::Object(sync)).map_err(|e| to_js_err(&e))?;
            prop_set(&obj, "stateSync", &val_js);
        }
        prop_set(&obj, "departures", &serde_to_js(&plan.departures)?);
        Ok(obj.into())
    }
}

// ---------------------------------------------------------------------------
// gossip_directory (#508)
// ---------------------------------------------------------------------------

pub(crate) fn require_array(val: &JsValue, label: &str) -> Result<Array, JsValue> {
    if Array::is_array(val) {
        Ok(Array::from(val))
    } else {
        Err(to_js_err(&format!("{label} must be an array")))
    }
}

fn read_agent_self_str_prop(advert_js: &JsValue, key: &str) -> Result<Option<String>, JsValue> {
    if !advert_js.is_object() || advert_js.is_null() {
        return Ok(None);
    }
    let self_val = prop_get(advert_js, AGENT_SELF_GOSSIP_KEY)?;
    if !self_val.is_object() || self_val.is_null() || Array::is_array(&self_val) {
        return Ok(None);
    }
    Ok(prop_get(&self_val, key)?.as_string())
}

fn extract_directory_entry_headers(entries_js: &JsValue) -> Result<Vec<(String, i64)>, JsValue> {
    let arr = require_array(entries_js, "entries")?;
    let mut out = Vec::with_capacity(arr.length() as usize);
    for item in arr.iter() {
        let dev = js_to_device_id(&prop_get(&item, "device")?)?;
        let hex = device_id_to_hex(&dev);
        let advert = prop_get(&item, "advert")?;
        let snap = prop_get(&advert, "snapshot-seconds")?
            .as_f64()
            .ok_or_else(|| to_js_err("advert.snapshot-seconds must be a number"))?
            as i64;
        out.push((hex, snap));
    }
    Ok(out)
}

#[wasm_bindgen(js_name = mergeKnownDevicesDecisions)]
pub fn wasm_merge_known_devices_decisions(
    existing_snapshots_js: &JsValue,
    incoming_entries_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let existing_pairs: Vec<(String, i64)> = js_to_serde(existing_snapshots_js)?;
    let mut index = KnownDevicesIndex::new();
    let _ = index.merge_decisions(&existing_pairs, false);
    let incoming = extract_directory_entry_headers(incoming_entries_js)?;
    let indices = index.merge_decisions(&incoming, false);
    let out = Object::new();
    let hexes = Array::new();
    for (hex, _) in &incoming {
        hexes.push(&JsValue::from_str(hex));
    }
    let idx_arr = Array::new();
    for i in indices {
        idx_arr.push(&JsValue::from_f64(i as f64));
    }
    prop_set(&out, "deviceHexes", &hexes.into());
    prop_set(&out, "acceptedIndices", &idx_arr.into());
    Ok(out.into())
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmKnownDevicesIndex {
    inner: KnownDevicesIndex,
}

#[wasm_bindgen]
impl WasmKnownDevicesIndex {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = mergeDirectory)]
    pub fn merge_directory(
        &mut self,
        incoming_entries_js: &JsValue,
        is_local: bool,
    ) -> Result<JsValue, JsValue> {
        let incoming = extract_directory_entry_headers(incoming_entries_js)?;
        let indices = self.inner.merge_decisions(&incoming, is_local);
        let out = Object::new();
        let hexes = Array::new();
        for (hex, _) in &incoming {
            hexes.push(&JsValue::from_str(hex));
        }
        let idx_arr = Array::new();
        for i in indices {
            idx_arr.push(&JsValue::from_f64(i as f64));
        }
        prop_set(&out, "deviceHexes", &hexes.into());
        prop_set(&out, "acceptedIndices", &idx_arr.into());
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = pruneUnadmitted)]
    pub fn prune_unadmitted(&mut self, admitted_fn: &Function) -> Result<JsValue, JsValue> {
        let dropped = self.inner.prune_unadmitted(|device_hex| {
            admitted_fn
                .call1(&JsValue::UNDEFINED, &JsValue::from_str(device_hex))
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        });
        serde_to_js(&dropped)
    }
}

#[wasm_bindgen(js_name = findPresenceAdvert)]
pub fn wasm_find_presence_advert(
    device_id_hex: &str,
    directory_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let arr = require_array(directory_js, "directory")?;
    for item in arr.iter() {
        let dev = js_to_device_id(&prop_get(&item, "device")?)?;
        if device_id_to_hex(&dev) != device_id_hex {
            continue;
        }
        let advert = prop_get(&item, "advert")?;
        if !advert.is_object() || advert.is_null() {
            return Ok(JsValue::UNDEFINED);
        }
        let Some(raw_status) = prop_get(&advert, PRESENCE_GOSSIP_KEY)?.as_string() else {
            return Ok(JsValue::UNDEFINED);
        };
        return match parse_presence_status(&raw_status) {
            Some(status) => serde_to_js(&status),
            None => Ok(JsValue::UNDEFINED),
        };
    }
    Ok(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = readMembershipProof)]
pub fn wasm_read_membership_proof(
    advert_js: &JsValue,
    field: &str,
) -> Result<Option<String>, JsValue> {
    let f = match field {
        "membership" => MembershipProofField::Membership,
        "machine" => MembershipProofField::Machine,
        other => return Err(to_js_err(&format!("unknown membership field: {other}"))),
    };
    read_agent_self_str_prop(advert_js, f.as_key())
}

#[wasm_bindgen(js_name = readNameClaim)]
pub fn wasm_read_name_claim(advert_js: &JsValue, field: &str) -> Result<Option<String>, JsValue> {
    let f = match field {
        "machineName" => NameClaimField::MachineName,
        "principalName" => NameClaimField::PrincipalName,
        other => return Err(to_js_err(&format!("unknown name claim field: {other}"))),
    };
    read_agent_self_str_prop(advert_js, f.as_key())
}

#[wasm_bindgen(js_name = buildReadvertiseGossipPayloads)]
pub fn wasm_build_readvertise_gossip_payloads(input_js: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_value_to_serde_json(input_js)?;
    let input: ReadvertiseGossipInput =
        serde_json::from_value(val).map_err(|e| to_js_err(&e.to_string()))?;
    let payloads = build_readvertise_gossip_payloads(&input).map_err(|e| to_js_err(&e))?;
    let serialized = serde_json::to_value(&payloads).map_err(|e| to_js_err(&e.to_string()))?;
    serde_json_to_js_value(&serialized)
}

#[wasm_bindgen(js_name = shouldStartGossipInterval)]
#[must_use]
pub fn wasm_should_start_gossip_interval(
    has_presence: bool,
    has_hosted_rooms: bool,
    has_self_agent: bool,
) -> bool {
    should_start_gossip_interval(has_presence, has_hosted_rooms, has_self_agent)
}

// ---------------------------------------------------------------------------
// directory_admission (#508)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = staysAdmitted)]
#[must_use]
pub fn wasm_stays_admitted(is_reachable: bool, is_trusted_principal: bool) -> bool {
    stays_admitted(is_reachable, is_trusted_principal)
}

#[wasm_bindgen(js_name = prepareDirectoryAdmissionEntries)]
pub fn wasm_prepare_directory_admission_entries(entries_js: &JsValue) -> Result<JsValue, JsValue> {
    let arr = require_array(entries_js, "entries")?;
    let out = Array::new();
    for item in arr.iter() {
        let dev = js_to_device_id(&prop_get(&item, "device")?)?;
        let device_hex = device_id_to_hex(&dev);
        let advert = prop_get(&item, "advert")?;
        let entry = Object::new();
        prop_set(&entry, "deviceHex", &JsValue::from_str(&device_hex));
        if let Some(m) =
            read_agent_self_str_prop(&advert, MembershipProofField::Membership.as_key())?
        {
            prop_set(&entry, "membershipProof", &JsValue::from_str(&m));
        }
        if let Some(m) = read_agent_self_str_prop(&advert, MembershipProofField::Machine.as_key())?
        {
            prop_set(&entry, "machineProof", &JsValue::from_str(&m));
        }
        out.push(&entry.into());
    }
    Ok(out.into())
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmDirectoryAdmission {
    inner: DirectoryAdmissionState,
}

#[wasm_bindgen]
impl WasmDirectoryAdmission {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = checkProof)]
    pub fn check_proof(
        &self,
        kind_str: &str,
        device_hex: &str,
        proof: &str,
        is_vouched_by: bool,
        now_ms: f64,
        budget: f64,
    ) -> Result<JsValue, JsValue> {
        let kind = GroupKind::from_str_checked(kind_str)
            .ok_or_else(|| to_js_err(&format!("invalid group kind: {kind_str}")))?;
        let mut remaining = budget.max(0.0) as usize;
        let decision = self.inner.check_proof(
            kind,
            device_hex,
            proof,
            is_vouched_by,
            now_ms,
            &mut remaining,
        );
        let out = Object::new();
        match decision {
            ProofCheckDecision::CachedAdmitted => {
                prop_set(&out, "kind", &JsValue::from_str("cachedAdmitted"));
            }
            ProofCheckDecision::CachedRefused => {
                prop_set(&out, "kind", &JsValue::from_str("cachedRefused"));
            }
            ProofCheckDecision::BudgetExhausted => {
                prop_set(&out, "kind", &JsValue::from_str("budgetExhausted"));
            }
            ProofCheckDecision::Verify { key } => {
                prop_set(&out, "kind", &JsValue::from_str("verify"));
                prop_set(&out, "key", &JsValue::from_str(&key));
            }
        }
        prop_set(&out, "budget", &JsValue::from_f64(remaining as f64));
        Ok(out.into())
    }

    #[wasm_bindgen(js_name = recordVerdict)]
    pub fn record_verdict(&mut self, key: &str, ok: bool, now_ms: f64) {
        self.inner.record_verdict(key.to_owned(), ok, now_ms);
    }
}

// ---------------------------------------------------------------------------
// peer_versions (#508)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = extractPeerWireMeshCoreVersion)]
pub fn wasm_extract_peer_wire_mesh_core_version(
    devices_js: &JsValue,
    device_id: &str,
) -> Result<Option<String>, JsValue> {
    let arr = require_array(devices_js, "devices")?;
    for item in arr.iter() {
        let id = prop_get(&item, "deviceId")?
            .as_string()
            .ok_or_else(|| to_js_err("KnownDevice.deviceId must be string"))?;
        if id != device_id {
            continue;
        }
        let advert = prop_get(&item, "advert")?;
        if !advert.is_object() || advert.is_null() {
            return Ok(None);
        }
        return Ok(prop_get(&advert, WIRE_MESH_CORE_VERSION_GOSSIP_KEY)?.as_string());
    }
    Ok(None)
}

#[wasm_bindgen(js_name = extractPeerAgentCommsVersions)]
pub fn wasm_extract_peer_agent_comms_versions(
    devices_js: &JsValue,
    device_id: &str,
) -> Result<JsValue, JsValue> {
    let arr = require_array(devices_js, "devices")?;
    for item in arr.iter() {
        let id = prop_get(&item, "deviceId")?
            .as_string()
            .ok_or_else(|| to_js_err("KnownDevice.deviceId must be string"))?;
        if id != device_id {
            continue;
        }
        let advert = prop_get(&item, "advert")?;
        if !advert.is_object() || advert.is_null() {
            return Ok(JsValue::UNDEFINED);
        }
        let raw = prop_get(&advert, AGENT_COMMS_VERSION_GOSSIP_KEY)?;
        if !raw.is_object() || raw.is_null() || Array::is_array(&raw) {
            return Ok(JsValue::UNDEFINED);
        }
        let val = js_value_to_serde_json(&raw)?;
        return match parse_agent_comms_versions_advert(&val) {
            Some(ver) => serde_to_js(&ver),
            None => Ok(JsValue::UNDEFINED),
        };
    }
    Ok(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = parseQueryVersionOutcome)]
pub fn wasm_parse_query_version_outcome(outcome_js: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_value_to_serde_json(outcome_js)?;
    let obj = Object::new();
    match parse_query_version_outcome(&val) {
        Ok(version) => {
            prop_set(&obj, "version", &JsValue::from_str(&version));
        }
        Err(error) => {
            prop_set(&obj, "error", &JsValue::from_str(&error));
        }
    }
    Ok(obj.into())
}

// ---------------------------------------------------------------------------
// agent_details (#508)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = handleAgentDetailsRequest)]
pub fn wasm_handle_agent_details_request(
    is_trusted: bool,
    details_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let details: Option<AgentDetails> = if details_js.is_undefined() || details_js.is_null() {
        None
    } else {
        Some(js_to_serde(details_js)?)
    };
    let val = handle_agent_details_request(is_trusted, details.as_ref());
    serde_json_to_js_value(&val)
}

#[wasm_bindgen(js_name = parseAgentDetails)]
pub fn wasm_parse_agent_details(outcome_js: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_value_to_serde_json(outcome_js)?;
    match parse_agent_details(&val) {
        Some(details) => serde_to_js(&details),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = ownAgentDetailsOf)]
pub fn wasm_own_agent_details_of(
    cwd: &str,
    tags_js: &JsValue,
    hosted_rooms_js: &JsValue,
) -> Result<JsValue, JsValue> {
    let tags: Vec<String> = js_to_serde(tags_js)?;
    let hosted_rooms: Vec<HostedRoomAdvert> = js_to_serde(hosted_rooms_js)?;
    serde_to_js(&own_agent_details_of(cwd, &tags, &hosted_rooms))
}

#[wasm_bindgen(js_name = planAgentDetailsRefresh)]
pub fn wasm_plan_agent_details_refresh(
    agents_js: &JsValue,
    self_peer_id: &str,
    is_trusted_fn: &Function,
) -> Result<JsValue, JsValue> {
    let agents: Vec<RefreshAgentSummary> = js_to_serde(agents_js)?;
    let (shown, to_fetch) = plan_agent_details_refresh_summaries(&agents, self_peer_id, |id| {
        is_trusted_fn
            .call1(&JsValue::UNDEFINED, &JsValue::from_str(id))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    });
    let obj = Object::new();
    prop_set(&obj, "shown", &serde_to_js(&shown)?);
    prop_set(&obj, "toFetch", &serde_to_js(&to_fetch)?);
    Ok(obj.into())
}

#[wasm_bindgen(js_name = isTransientDetailsOutcome)]
pub fn wasm_is_transient_details_outcome(outcome_js: &JsValue) -> Result<bool, JsValue> {
    let val = js_value_to_serde_json(outcome_js)?;
    Ok(is_transient_details_outcome(&val))
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmAgentDetailsCache {
    inner: AgentDetailsCache,
}

#[wasm_bindgen]
impl WasmAgentDetailsCache {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen]
    pub fn set(&mut self, agent_id: &str, details_js: &JsValue) -> Result<(), JsValue> {
        let details: AgentDetails = js_to_serde(details_js)?;
        self.inner.set(agent_id, details);
        Ok(())
    }

    #[wasm_bindgen]
    pub fn get(&self, agent_id: &str) -> Result<JsValue, JsValue> {
        match self.inner.get(agent_id) {
            Some(details) => serde_to_js(details),
            None => Ok(JsValue::UNDEFINED),
        }
    }

    #[wasm_bindgen]
    pub fn retain(&mut self, agent_ids_js: &JsValue) -> Result<(), JsValue> {
        let set = js_to_string_set(agent_ids_js)?;
        self.inner.retain(&set);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// mesh_graph & hub_forwarding (#508)
// ---------------------------------------------------------------------------

fn parse_device_id_opt(val: &JsValue) -> Option<DeviceId> {
    if val.is_undefined() || val.is_null() {
        return None;
    }
    js_to_device_id(val).ok()
}

#[wasm_bindgen(js_name = computeMeshGraph)]
pub fn wasm_compute_mesh_graph(adverts_js: &JsValue) -> Result<JsValue, JsValue> {
    let arr = require_array(adverts_js, "adverts")?;
    let mut directory = Vec::with_capacity(arr.length() as usize);
    for advert in arr.iter() {
        let device = js_to_device_id(&prop_get(&advert, "device")?)?;
        let topo = prop_get(&advert, "topology/peers").ok();
        let mut direct = Vec::new();
        let mut relayed = Vec::new();
        if let Some(topo_val) = topo
            && !topo_val.is_undefined()
            && !topo_val.is_null()
            && topo_val.is_object()
        {
            if let Ok(direct_val) = prop_get(&topo_val, "direct")
                && Array::is_array(&direct_val)
            {
                let items = Array::from(&direct_val);
                let mut valid = true;
                for d in items.iter() {
                    if let Some(dev) = parse_device_id_opt(&d) {
                        direct.push(dev);
                    } else {
                        valid = false;
                        break;
                    }
                }
                if !valid {
                    direct.clear();
                }
            }
            if let Ok(relayed_val) = prop_get(&topo_val, "relayed")
                && Array::is_array(&relayed_val)
            {
                let items = Array::from(&relayed_val);
                for r in items.iter() {
                    if !r.is_object() || r.is_null() {
                        relayed.clear();
                        break;
                    }
                    let Ok(dev_val) = prop_get(&r, "device") else {
                        relayed.clear();
                        break;
                    };
                    let Some(rel_dev) = parse_device_id_opt(&dev_val) else {
                        relayed.clear();
                        break;
                    };
                    let via = prop_get(&r, "via").ok().and_then(|v| {
                        if v.is_undefined() || v.is_null() {
                            None
                        } else {
                            Some(parse_device_id_opt(&v))
                        }
                    });
                    match via {
                        Some(None) => {
                            relayed.clear();
                            break;
                        }
                        Some(Some(via_dev)) => relayed.push(RelayedPeer {
                            device: rel_dev,
                            via: Some(via_dev),
                        }),
                        None => relayed.push(RelayedPeer {
                            device: rel_dev,
                            via: None,
                        }),
                    }
                }
            }
        }
        directory.push(build_topology_directory_entry(device, direct, relayed));
    }
    serde_to_js(&compute_mesh_graph(&directory))
}

#[wasm_bindgen(js_name = handlePathTraceRequest)]
pub fn wasm_handle_path_trace_request(
    relayed: bool,
    relay_hub_address: Option<String>,
) -> Result<JsValue, JsValue> {
    let val = handle_path_trace_request(relayed, relay_hub_address.as_deref());
    serde_json_to_js_value(&val)
}

#[wasm_bindgen(js_name = planTraceMeshPath)]
#[must_use]
pub fn wasm_plan_trace_mesh_path(has_direct_session: bool, hub_connected: bool) -> String {
    match plan_trace_mesh_path(has_direct_session, hub_connected) {
        agent_comms_core::mesh_graph::TracePathRoute::Direct => "direct".to_owned(),
        agent_comms_core::mesh_graph::TracePathRoute::Hub => "hub".to_owned(),
        agent_comms_core::mesh_graph::TracePathRoute::NotConnected => "notConnected".to_owned(),
    }
}

#[wasm_bindgen(js_name = notConnectedTraceResult)]
pub fn wasm_not_connected_trace_result() -> Result<JsValue, JsValue> {
    serde_json_to_js_value(&not_connected_trace_result())
}

#[wasm_bindgen(js_name = planHubForwarding)]
#[must_use]
pub fn wasm_plan_hub_forwarding(hub_connected: bool) -> String {
    match plan_hub_forwarding(hub_connected) {
        agent_comms_core::hub_forwarding::HubForwardDecision::SendViaHub => "sendViaHub".to_owned(),
        agent_comms_core::hub_forwarding::HubForwardDecision::NotConnected => {
            "notConnected".to_owned()
        }
    }
}

#[wasm_bindgen(js_name = notConnectedManageOutcome)]
pub fn wasm_not_connected_manage_outcome() -> Result<JsValue, JsValue> {
    serde_json_to_js_value(&not_connected_manage_outcome())
}
