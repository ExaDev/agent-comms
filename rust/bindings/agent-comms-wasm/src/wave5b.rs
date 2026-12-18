//! Wasm bindings for Wave 5B (`#513`, `#542`): sans-IO `MeshNode` options,
//! lifecycle state helpers, quarantine gate, and transport event/query helpers.

use agent_comms_core::group_proofs::GroupAdvertFields;
use agent_comms_core::mesh_node::MeshNode;
use agent_comms_core::mesh_node::effects::{
    QuarantineDecision, decide_quarantined_frame, transport_event_target,
};
use agent_comms_core::mesh_node::options::{
    DEFAULT_COORDINATOR_PORT, DEFAULT_PENDING_CONNECTION_TIMEOUT_MS, DEVICE_ID_BYTE_LENGTH,
    MeshNodeOptions, parse_listener_policy, require_mesh_graph_error, require_mesh_trace_error,
};
use agent_comms_core::room_router::FRAME_VERB;
use agent_comms_types::{AgentIdentity, Visibility};
use serde::Serialize;
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;

use crate::wave2a::{JsHost, err_comms, ok_js, prop_get, require_host};
use crate::wave3a::to_js_err;
use crate::wave4a::wasm_extract_router_message;
use crate::{js_to_serde, serde_to_js};

#[derive(Serialize)]
#[allow(non_snake_case)]
struct MeshNodeConstants {
    DEFAULT_COORDINATOR_PORT: u16,
    DEVICE_ID_BYTE_LENGTH: usize,
    DEFAULT_PENDING_CONNECTION_TIMEOUT_MS: u64,
}

/// Returns `MeshNode` and quarantine constants matching Rust defaults.
///
/// # Errors
///
/// Returns a JS error if conversion fails (infallible in practice).
#[wasm_bindgen(js_name = meshNodeConstants)]
pub fn wasm_mesh_node_constants() -> Result<JsValue, JsValue> {
    serde_to_js(&MeshNodeConstants {
        DEFAULT_COORDINATOR_PORT,
        DEVICE_ID_BYTE_LENGTH,
        DEFAULT_PENDING_CONNECTION_TIMEOUT_MS,
    })
}

fn opt_f64_prop(obj: &JsValue, key: &str) -> Result<Option<f64>, JsValue> {
    let val = prop_get(obj, key)?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    val.as_f64()
        .map(Some)
        .ok_or_else(|| to_js_err(&format!("MeshNodeOptions.{key} must be a number")))
}

fn opt_string_prop(obj: &JsValue, key: &str) -> Result<Option<String>, JsValue> {
    let val = prop_get(obj, key)?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    val.as_string()
        .map(Some)
        .ok_or_else(|| to_js_err(&format!("MeshNodeOptions.{key} must be a string")))
}

fn parse_visibility(raw: Option<&str>) -> Option<Visibility> {
    match raw {
        Some("visible") => Some(Visibility::Visible),
        Some("hidden") => Some(Visibility::Hidden),
        Some("ghost") => Some(Visibility::Ghost),
        _ => None,
    }
}

fn parse_group_advert_fields(obj: &JsValue) -> GroupAdvertFields {
    if obj.is_undefined() || obj.is_null() || !obj.is_object() {
        return GroupAdvertFields::default();
    }
    let read = |key: &str| {
        prop_get(obj, key)
            .ok()
            .filter(|v| !v.is_undefined() && !v.is_null())
            .and_then(|v| v.as_string())
    };
    GroupAdvertFields {
        membership: read("membership"),
        machine: read("machine"),
        machine_name: read("machineName"),
        principal_name: read("principalName"),
    }
}

/// Wasm-backed `MeshNode` options, ID/lifecycle state, and gating queries.
#[wasm_bindgen]
pub struct WasmMeshNode {
    inner: MeshNode,
}

#[wasm_bindgen]
impl WasmMeshNode {
    /// Creates a new `WasmMeshNode` using the provided `HostAdapter` for RNG and clock.
    ///
    /// Passes `slot: None` into `MeshNode::new` so TS `GatewayTrust`/`Petnames`/`ConnectionCodeLedger`
    /// do not duplicate disk loads while reusing Rust default options and 32-byte random `peerId`.
    ///
    /// # Errors
    ///
    /// Returns a JS `Error` if `host_js` is invalid, option types mismatch, or host RNG fails.
    #[wasm_bindgen(constructor)]
    pub fn new(host_js: &JsValue, options_js: &JsValue) -> Result<WasmMeshNode, JsValue> {
        let host_obj = require_host(host_js)?;
        let host = JsHost(&host_obj);
        let mut opts = MeshNodeOptions {
            slot: None,
            ..MeshNodeOptions::default()
        };
        if !options_js.is_undefined() && !options_js.is_null() {
            if !options_js.is_object() {
                return Err(to_js_err("expected MeshStoreOptions object"));
            }
            if let Some(n) = opt_f64_prop(options_js, "coordinatorPort")? {
                opts.coordinator_port = n.clamp(0.0, f64::from(u16::MAX)) as u16;
            }
            if let Some(url) = opt_string_prop(options_js, "hubUrl")? {
                opts.hub_url = Some(url);
            }
            if let Some(n) = opt_f64_prop(options_js, "roomJoinApprovalTimeoutMs")? {
                opts.room_join_approval_timeout_ms = n.max(0.0) as u64;
            }
            if let Some(n) = opt_f64_prop(options_js, "presenceStaleAfterMs")? {
                opts.presence_stale_after_ms = n;
            }
            if let Some(n) = opt_f64_prop(options_js, "firstContactPort")? {
                opts.first_contact_port = Some(n.clamp(0.0, f64::from(u16::MAX)) as u16);
            }
            if let Some(n) = opt_f64_prop(options_js, "coordinatorClaimWaitMs")? {
                opts.coordinator_claim_wait_ms = n.max(0.0) as u64;
            }
            if let Some(n) = opt_f64_prop(options_js, "pendingConnectionTimeoutMs")? {
                opts.pending_connection_timeout_ms = n.max(0.0) as u64;
            }
        }
        let inner = MeshNode::new(&host, opts).map_err(|msg| to_js_err(&msg))?;
        Ok(Self { inner })
    }

    #[wasm_bindgen(js_name = peerId)]
    #[must_use]
    pub fn peer_id(&self) -> String {
        self.inner.peer_id.clone()
    }

    #[wasm_bindgen(js_name = setPeerId)]
    pub fn set_peer_id(&mut self, peer_id: String) {
        self.inner.set_peer_id(peer_id);
    }

    #[wasm_bindgen(js_name = startedAt)]
    #[must_use]
    pub fn started_at(&self) -> String {
        self.inner.started_at.clone()
    }

    #[wasm_bindgen(js_name = coordinatorPort)]
    #[must_use]
    pub fn coordinator_port(&self) -> u16 {
        self.inner.options.coordinator_port
    }

    #[wasm_bindgen(js_name = hubUrl)]
    #[must_use]
    pub fn hub_url(&self) -> Option<String> {
        self.inner.options.hub_url.clone()
    }

    #[wasm_bindgen(js_name = roomJoinApprovalTimeoutMs)]
    #[must_use]
    pub fn room_join_approval_timeout_ms(&self) -> f64 {
        self.inner.options.room_join_approval_timeout_ms as f64
    }

    #[wasm_bindgen(js_name = presenceStaleAfterMs)]
    #[must_use]
    pub fn presence_stale_after_ms(&self) -> f64 {
        self.inner.options.presence_stale_after_ms
    }

    #[wasm_bindgen(js_name = firstContactPort)]
    #[must_use]
    pub fn first_contact_port(&self) -> Option<u16> {
        self.inner.options.first_contact_port
    }

    #[wasm_bindgen(js_name = coordinatorClaimWaitMs)]
    #[must_use]
    pub fn coordinator_claim_wait_ms(&self) -> f64 {
        self.inner.options.coordinator_claim_wait_ms as f64
    }

    #[wasm_bindgen(js_name = pendingConnectionTimeoutMs)]
    #[must_use]
    pub fn pending_connection_timeout_ms(&self) -> f64 {
        self.inner.options.pending_connection_timeout_ms as f64
    }

    #[wasm_bindgen(js_name = setTransportAttached)]
    pub fn set_transport_attached(&mut self, attached: bool) {
        self.inner.set_transport_attached(attached);
    }

    /// Ensures a transport has been attached.
    ///
    /// # Errors
    ///
    /// Throws a plain JS `Error` matching `MeshStore.requireTransport()` when unset.
    #[wasm_bindgen(js_name = requireTransport)]
    pub fn require_transport(&self) -> Result<(), JsValue> {
        self.inner
            .require_transport()
            .map_err(|msg| to_js_err(&msg))
    }

    #[wasm_bindgen(js_name = setIdentityAttached)]
    pub fn set_identity_attached(
        &mut self,
        attached: bool,
        user_principal_id: Option<String>,
        machine_id: Option<String>,
    ) {
        self.inner
            .set_identity_attached(attached, user_principal_id, machine_id);
    }

    /// Ensures an identity has been attached.
    ///
    /// # Errors
    ///
    /// Throws a plain JS `Error` matching `MeshStore.requireIdentity()` when unset.
    #[wasm_bindgen(js_name = requireIdentity)]
    pub fn require_identity(&self) -> Result<(), JsValue> {
        self.inner.require_identity().map_err(|msg| to_js_err(&msg))
    }

    #[wasm_bindgen(js_name = isConnected)]
    #[must_use]
    pub fn is_connected(&self, is_coordinator: bool, has_coordinator_connection: bool) -> bool {
        MeshNode::is_connected_flags(is_coordinator, has_coordinator_connection)
    }

    #[wasm_bindgen(js_name = wantsHubSession)]
    #[must_use]
    pub fn wants_hub_session(&self, visibility: Option<String>, has_any_trust: bool) -> bool {
        MeshNode::wants_hub_session_for(parse_visibility(visibility.as_deref()), has_any_trust)
    }

    /// Computes the gossip-safe `agent/self` advert payload when `agent_js` has `visibility: "visible"`.
    ///
    /// # Errors
    ///
    /// Returns a JS error if `agent_js` fails deserialisation when `visibility` is `"visible"`.
    #[wasm_bindgen(js_name = selfAgentAdvert)]
    pub fn self_agent_advert(
        &self,
        agent_js: &JsValue,
        group_fields_js: &JsValue,
    ) -> Result<JsValue, JsValue> {
        if agent_js.is_undefined() || agent_js.is_null() {
            return Ok(JsValue::UNDEFINED);
        }
        let vis = prop_get(agent_js, "visibility")
            .ok()
            .and_then(|v| v.as_string());
        if vis.as_deref() != Some("visible") {
            return Ok(JsValue::UNDEFINED);
        }
        let agent: AgentIdentity = js_to_serde(agent_js)?;
        let group_fields = parse_group_advert_fields(group_fields_js);
        match MeshNode::build_self_agent_advert(Some(&agent), group_fields) {
            Some(payload) => serde_to_js(&payload),
            None => Ok(JsValue::UNDEFINED),
        }
    }

    /// Runs the idempotent `init()` startup gate and returns `{ run, hubUrl? }`.
    ///
    /// # Errors
    ///
    /// Throws a plain JS `Error` if no transport has been attached.
    #[wasm_bindgen(js_name = beginInit)]
    pub fn begin_init(&mut self) -> Result<JsValue, JsValue> {
        let plan = self.inner.begin_init().map_err(|msg| to_js_err(&msg))?;
        serde_to_js(&plan)
    }

    /// Builds this node's own `PeerInfo` entry for `data_port`.
    ///
    /// # Errors
    ///
    /// Returns a JS error if serialization fails.
    #[wasm_bindgen(js_name = buildSelfPeerInfo)]
    pub fn build_self_peer_info(&self, data_port: u16) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.self_peer_info(data_port))
    }

    /// Runs the idempotent `shutdown()` gate and returns `{ run, farewellPatch? }`.
    ///
    /// # Errors
    ///
    /// Returns a JS error if serialization fails.
    #[wasm_bindgen(js_name = beginShutdown)]
    pub fn begin_shutdown(&mut self, has_self_agent: bool) -> Result<JsValue, JsValue> {
        let plan = self.inner.begin_shutdown(has_self_agent);
        serde_to_js(&plan)
    }

    #[wasm_bindgen(js_name = isShutDown)]
    #[must_use]
    pub fn is_shut_down(&self) -> bool {
        self.inner.is_shut_down()
    }
}

/// Parses a caller-supplied listener policy string (`ok`/`comms` envelope).
#[wasm_bindgen(js_name = parseListenerPolicy)]
pub fn wasm_parse_listener_policy(policy: &str) -> JsValue {
    match parse_listener_policy(policy) {
        Ok(parsed) => ok_js(&JsValue::from_str(parsed.as_str())),
        Err(err) => err_comms(&err),
    }
}

/// Returns the canonical `NOT_SUPPORTED` `CommsError` envelope for `mesh_graph`.
#[wasm_bindgen(js_name = requireMeshGraphError)]
#[must_use]
pub fn wasm_require_mesh_graph_error() -> JsValue {
    err_comms(&require_mesh_graph_error())
}

/// Returns the canonical `NOT_SUPPORTED` `CommsError` envelope for `mesh_trace`.
#[wasm_bindgen(js_name = requireMeshTraceError)]
#[must_use]
pub fn wasm_require_mesh_trace_error() -> JsValue {
    err_comms(&require_mesh_trace_error())
}

/// Evaluates an incoming `manage` command received during or after quarantine without serialising
/// arbitrary non-frame command payloads (which may contain `Uint8Array` fields).
///
/// # Errors
///
/// Returns a JS error if extracting or serialising the decision fails.
#[wasm_bindgen(js_name = decideQuarantinedFrame)]
pub fn wasm_decide_quarantined_frame(
    shut_down: bool,
    approved: bool,
    command: &JsValue,
    timeout_ms: f64,
) -> Result<JsValue, JsValue> {
    if shut_down {
        return serde_to_js(&QuarantineDecision::Stop);
    }
    if approved {
        return serde_to_js(&QuarantineDecision::RouteLocalRequest);
    }
    let message = wasm_extract_router_message(command)?;
    if message.is_undefined() || message.is_null() {
        return serde_to_js(&QuarantineDecision::RespondOkAndContinue);
    }
    let mut msg_obj = Map::new();
    if let Ok(method_val) = prop_get(&message, "method")
        && let Some(method) = method_val.as_string()
    {
        msg_obj.insert("method".to_owned(), Value::String(method));
    }
    if let Ok(port_val) = prop_get(&message, "dataPort")
        && let Some(port) = port_val.as_f64()
        && let Some(num) = serde_json::Number::from_f64(port)
    {
        msg_obj.insert("dataPort".to_owned(), Value::Number(num));
    }
    if let Ok(name_val) = prop_get(&message, "name")
        && let Some(name) = name_val.as_string()
    {
        msg_obj.insert("name".to_owned(), Value::String(name));
    }
    if let Ok(fp_val) = prop_get(&message, "fingerprint")
        && let Some(fp) = fp_val.as_string()
    {
        msg_obj.insert("fingerprint".to_owned(), Value::String(fp));
    }
    let cmd_val = serde_json::json!({
        "verb": FRAME_VERB,
        "params": { "message": Value::Object(msg_obj) }
    });
    let timeout_u64 = if timeout_ms.is_finite() && timeout_ms >= 0.0 {
        timeout_ms as u64
    } else {
        DEFAULT_PENDING_CONNECTION_TIMEOUT_MS
    };
    let decision = decide_quarantined_frame(false, false, &cmd_val, timeout_u64);
    serde_to_js(&decision)
}

/// Returns the owning collaborator target name for a `TransportEvents` callback name.
#[wasm_bindgen(js_name = transportEventTarget)]
#[must_use]
pub fn wasm_transport_event_target(event_name: &str) -> Option<String> {
    transport_event_target(event_name).map(str::to_owned)
}
