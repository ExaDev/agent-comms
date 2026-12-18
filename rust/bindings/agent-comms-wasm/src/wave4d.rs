//! Wasm bindings for Wave 4D (`#511`, `#541`): `message-limits`, `bridge`, `tool-format`, and
//! `version-report` helpers consumed by `generated/core.js`.

use agent_comms_core::bridge::{drain_and_format_events, plan_project_room};
use agent_comms_core::comms_store::MemberDelivery;
use agent_comms_core::connection_code::RedeemConnectionCodeResult;
use agent_comms_core::host::PathStyle;
use agent_comms_core::ledger_gaps::StalledLedgerLog;
use agent_comms_core::message_limits::require_message_within_limit;
use agent_comms_core::send_outcome::describe_message_delivery_for;
use agent_comms_core::tool_format::{
    DiscoveredMeshInput, GatewayTrustTarget, ListenerInfoInput, MeshTraceResultInput,
    PendingCapabilityInput, PendingConnectionInput, PendingRoomJoinInput, WebUrlStatus,
    connection_codes_unavailable, discovery_unavailable, format_capability_accept_result,
    format_capability_pending_result, format_capability_reject_result, format_comms_error_parts,
    format_create_room_result, format_decline_invite_result, format_destroy_room_result,
    format_dm_result, format_gateway_list_trusted_parts, format_gateway_trust_result,
    format_gateway_untrust_result, format_generate_connection_code_result, format_internal_error,
    format_invite_result, format_join_room_result, format_kick_result, format_leave_room_result,
    format_list_rooms_result, format_mesh_accept_result, format_mesh_action_error,
    format_mesh_advertise_result, format_mesh_connect_result, format_mesh_discover_result,
    format_mesh_get_visibility_result, format_mesh_graph_parts, format_mesh_interfaces_result,
    format_mesh_listen_result, format_mesh_listeners_result, format_mesh_pending_result,
    format_mesh_reject_result, format_mesh_set_visibility_result, format_mesh_trace_result,
    format_mesh_unadvertise_result, format_mesh_unlisten_result, format_pgp_fetch_error,
    format_read_room_result, format_redeem_connection_code_result, format_register_result,
    format_room_accept_result, format_room_pending_result, format_room_reject_result,
    format_send_room_result, format_unknown_action_error, format_update_result,
    format_web_url_status, format_whoami_result, gateway_trust_unavailable, not_mesh_backed,
    validate_gateway_trust_input, validate_gateway_untrust_input, validate_listener_policy,
    visibility_unavailable, whoami_not_registered,
};
use agent_comms_core::version_report::{format_update_version_suffix, format_whoami_version_lines};
use agent_comms_types::{
    AgentIdentity, ConnectionCode, DeliveryEvent, MessageDelivery, NetworkInterface, Room,
    RoomMessage,
};
use js_sys::{Array, Object};
use serde::Deserialize;
use trilean_json_shape::Shape;
use wasm_bindgen::prelude::*;

use crate::wave2a::{err_comms, err_msg, ok_js, prop_set};
use crate::{js_to_serde, js_to_shape, serde_to_js};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemberDeliveryJs {
    member: String,
    delivery: MessageDelivery,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StalledLedgerLogJs {
    log: String,
    local_head: u64,
    announced_head: u64,
    rounds: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MeshGraphEdgeJs {
    kind: String,
    from_name: String,
    to_name: String,
    #[serde(default)]
    via_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GatewayMemberPairJs {
    entry: String,
    issuer: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RedeemConnectionCodeResultJs {
    device_id: String,
    #[serde(default)]
    fingerprint: Option<String>,
}

fn parse_stalled_logs(val: &JsValue) -> Result<Vec<StalledLedgerLog>, JsValue> {
    if val.is_undefined() || val.is_null() {
        return Ok(Vec::new());
    }
    let items: Vec<StalledLedgerLogJs> = js_to_serde(val)?;
    Ok(items
        .into_iter()
        .map(|s| StalledLedgerLog {
            log: s.log,
            local_head: s.local_head,
            announced_head: s.announced_head,
            rounds: s.rounds,
        })
        .collect())
}

fn trust_target_str(target: GatewayTrustTarget) -> &'static str {
    match target {
        GatewayTrustTarget::Device => "device",
        GatewayTrustTarget::Principal => "principal",
        GatewayTrustTarget::Machine => "machine",
    }
}

fn parse_trust_target(target: &str) -> Result<GatewayTrustTarget, JsValue> {
    match target {
        "device" => Ok(GatewayTrustTarget::Device),
        "principal" => Ok(GatewayTrustTarget::Principal),
        "machine" => Ok(GatewayTrustTarget::Machine),
        other => Err(js_sys::Error::new(&format!("invalid trust target {other:?}")).into()),
    }
}

fn strings_array(items: Vec<String>) -> Array {
    let arr = Array::new();
    for item in items {
        arr.push(&JsValue::from_str(&item));
    }
    arr
}

fn parse_f64_usize(value: f64) -> usize {
    if value.is_finite() && value >= 0.0 {
        value.trunc() as usize
    } else {
        0
    }
}

// ─── Message Limits & Delivery Formatting ────────────────────────────────────

#[wasm_bindgen(js_name = requireMessageWithinLimit)]
#[must_use]
pub fn wasm_require_message_within_limit(content: &str) -> JsValue {
    match require_message_within_limit(content) {
        Ok(()) => ok_js(&JsValue::UNDEFINED),
        Err(err) => err_comms(&err),
    }
}

#[wasm_bindgen(js_name = describeMessageDeliveryFor)]
pub fn wasm_describe_message_delivery_for(
    delivery: &JsValue,
    agent: &str,
) -> Result<String, JsValue> {
    let shape = js_to_shape(delivery)?;
    let parsed = MessageDelivery::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid MessageDelivery: {e:?}")))?;
    Ok(describe_message_delivery_for(&parsed, agent))
}

#[wasm_bindgen(js_name = formatWhoamiVersionLines)]
#[must_use]
pub fn wasm_format_whoami_version_lines(wire_mesh_core: &str, cc_peer: Option<String>) -> Array {
    strings_array(format_whoami_version_lines(
        wire_mesh_core,
        cc_peer.as_deref(),
    ))
}

#[wasm_bindgen(js_name = formatUpdateVersionSuffix)]
#[must_use]
pub fn wasm_format_update_version_suffix(wire_mesh_core: &str, cc_peer: Option<String>) -> String {
    format_update_version_suffix(wire_mesh_core, cc_peer.as_deref())
}

// ─── Bridge Lifecycle ────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = planProjectRoom)]
#[must_use]
pub fn wasm_plan_project_room(path_style: &str, agent_id: &str, cwd: &str) -> JsValue {
    let style = if path_style == "windows" {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    };
    match plan_project_room(style, agent_id, cwd) {
        Ok(plan) => match serde_to_js(&plan) {
            Ok(val) => ok_js(&val),
            Err(_) => err_msg("failed to serialise ProjectRoomPlan"),
        },
        Err(err) => err_comms(&err),
    }
}

#[wasm_bindgen(js_name = drainAndFormatEvents)]
pub fn wasm_drain_and_format_events(events: &JsValue) -> Result<Array, JsValue> {
    let parsed: Vec<DeliveryEvent> = js_to_serde(events)?;
    Ok(strings_array(drain_and_format_events(&parsed)))
}

// ─── Shared Tool Error Wrappers ──────────────────────────────────────────────

#[wasm_bindgen(js_name = notMeshBacked)]
pub fn wasm_not_mesh_backed(action: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&not_mesh_backed(action))
}

#[wasm_bindgen(js_name = formatMeshActionError)]
pub fn wasm_format_mesh_action_error(verb: &str, message: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_mesh_action_error(verb, message))
}

#[wasm_bindgen(js_name = formatCommsToolError)]
pub fn wasm_format_comms_tool_error(code: &str, message: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_comms_error_parts(code, message))
}

#[wasm_bindgen(js_name = formatInternalToolError)]
pub fn wasm_format_internal_tool_error(message: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_internal_error(message))
}

#[wasm_bindgen(js_name = formatUnknownActionError)]
pub fn wasm_format_unknown_action_error(action_json: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_unknown_action_error(action_json))
}

// ─── Core Tool Action Formatters ─────────────────────────────────────────────

#[wasm_bindgen(js_name = formatRegisterResult)]
pub fn wasm_format_register_result(agent: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: AgentIdentity = js_to_serde(agent)?;
    serde_to_js(&format_register_result(&parsed))
}

#[wasm_bindgen(js_name = formatUpdateResult)]
#[allow(clippy::too_many_arguments)]
pub fn wasm_format_update_result(
    agent: &JsValue,
    own_version: &str,
    wire_mesh_core_version: &str,
    cc_peer_version: Option<String>,
    unreadable_ledger: f64,
    stalled: &JsValue,
    newer_version: Option<String>,
) -> Result<JsValue, JsValue> {
    let parsed_agent: AgentIdentity = js_to_serde(agent)?;
    let parsed_stalled = parse_stalled_logs(stalled)?;
    serde_to_js(&format_update_result(
        &parsed_agent,
        own_version,
        wire_mesh_core_version,
        cc_peer_version.as_deref(),
        parse_f64_usize(unreadable_ledger),
        &parsed_stalled,
        newer_version.as_deref(),
    ))
}

#[wasm_bindgen(js_name = whoamiNotRegistered)]
pub fn wasm_whoami_not_registered() -> Result<JsValue, JsValue> {
    serde_to_js(&whoami_not_registered())
}

#[wasm_bindgen(js_name = formatWhoamiResult)]
#[allow(clippy::too_many_arguments)]
pub fn wasm_format_whoami_result(
    agent: &JsValue,
    principal: Option<String>,
    principal_named: Option<String>,
    machine: Option<String>,
    machine_named: Option<String>,
    own_version: &str,
    wire_mesh_core_version: &str,
    cc_peer_version: Option<String>,
    stalled: &JsValue,
    newer_version: Option<String>,
) -> Result<JsValue, JsValue> {
    let parsed_agent: AgentIdentity = js_to_serde(agent)?;
    let parsed_stalled = parse_stalled_logs(stalled)?;
    serde_to_js(&format_whoami_result(
        &parsed_agent,
        principal.as_deref(),
        principal_named.as_deref(),
        machine.as_deref(),
        machine_named.as_deref(),
        own_version,
        wire_mesh_core_version,
        cc_peer_version.as_deref(),
        &parsed_stalled,
        newer_version.as_deref(),
    ))
}

#[wasm_bindgen(js_name = formatWebUrlStatus)]
pub fn wasm_format_web_url_status(status: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: WebUrlStatus = js_to_serde(status)?;
    serde_to_js(&format_web_url_status(&parsed))
}

#[wasm_bindgen(js_name = formatCreateRoomResult)]
pub fn wasm_format_create_room_result(room: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Room = js_to_serde(room)?;
    serde_to_js(&format_create_room_result(&parsed))
}

#[wasm_bindgen(js_name = formatListRoomsResult)]
pub fn wasm_format_list_rooms_result(rooms: &JsValue, agent_id: &str) -> Result<JsValue, JsValue> {
    let parsed: Vec<Room> = js_to_serde(rooms)?;
    serde_to_js(&format_list_rooms_result(&parsed, agent_id))
}

#[wasm_bindgen(js_name = formatJoinRoomResult)]
pub fn wasm_format_join_room_result(room: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Room = js_to_serde(room)?;
    serde_to_js(&format_join_room_result(&parsed))
}

#[wasm_bindgen(js_name = formatLeaveRoomResult)]
pub fn wasm_format_leave_room_result(room: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_leave_room_result(room))
}

#[wasm_bindgen(js_name = formatSendRoomResult)]
pub fn wasm_format_send_room_result(
    target: &str,
    message_id: &str,
    deliveries: &JsValue,
) -> Result<JsValue, JsValue> {
    let raw: Vec<MemberDeliveryJs> = js_to_serde(deliveries)?;
    let parsed: Vec<MemberDelivery> = raw
        .into_iter()
        .map(|entry| MemberDelivery {
            member: entry.member,
            delivery: entry.delivery,
        })
        .collect();
    serde_to_js(&format_send_room_result(target, message_id, &parsed))
}

#[wasm_bindgen(js_name = formatDmResult)]
pub fn wasm_format_dm_result(
    target: &str,
    message_id: &str,
    delivery: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed: MessageDelivery = js_to_serde(delivery)?;
    serde_to_js(&format_dm_result(target, message_id, &parsed))
}

#[wasm_bindgen(js_name = formatReadRoomResult)]
pub fn wasm_format_read_room_result(messages: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<RoomMessage> = js_to_serde(messages)?;
    serde_to_js(&format_read_room_result(&parsed))
}

#[wasm_bindgen(js_name = formatInviteResult)]
pub fn wasm_format_invite_result(agent: &str, room: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_invite_result(agent, room))
}

#[wasm_bindgen(js_name = formatDeclineInviteResult)]
pub fn wasm_format_decline_invite_result(room: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_decline_invite_result(room))
}

#[wasm_bindgen(js_name = formatKickResult)]
pub fn wasm_format_kick_result(agent: &str, room: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_kick_result(agent, room))
}

#[wasm_bindgen(js_name = formatDestroyRoomResult)]
pub fn wasm_format_destroy_room_result(room: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_destroy_room_result(room))
}

// ─── Mesh Connection, Room-Join, Capability Admission Formatters ─────────────

#[wasm_bindgen(js_name = formatMeshConnectResult)]
#[must_use]
pub fn wasm_format_mesh_connect_result(host: &str, port: f64) -> String {
    format_mesh_connect_result(host, port)
}

#[wasm_bindgen(js_name = formatMeshAcceptResult)]
#[must_use]
pub fn wasm_format_mesh_accept_result(connection_id: &str) -> String {
    format_mesh_accept_result(connection_id)
}

#[wasm_bindgen(js_name = formatMeshRejectResult)]
#[must_use]
pub fn wasm_format_mesh_reject_result(connection_id: &str, reason: &str) -> String {
    format_mesh_reject_result(connection_id, reason)
}

#[wasm_bindgen(js_name = formatMeshPendingResult)]
pub fn wasm_format_mesh_pending_result(pending: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<PendingConnectionInput> = js_to_serde(pending)?;
    serde_to_js(&format_mesh_pending_result(&parsed))
}

#[wasm_bindgen(js_name = formatRoomAcceptResult)]
#[must_use]
pub fn wasm_format_room_accept_result(room: &str, requester_id: &str) -> String {
    format_room_accept_result(room, requester_id)
}

#[wasm_bindgen(js_name = formatRoomRejectResult)]
#[must_use]
pub fn wasm_format_room_reject_result(room: &str, requester_id: &str) -> String {
    format_room_reject_result(room, requester_id)
}

#[wasm_bindgen(js_name = formatRoomPendingResult)]
pub fn wasm_format_room_pending_result(pending: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<PendingRoomJoinInput> = js_to_serde(pending)?;
    serde_to_js(&format_room_pending_result(&parsed))
}

#[wasm_bindgen(js_name = formatCapabilityAcceptResult)]
#[must_use]
pub fn wasm_format_capability_accept_result(request_id: &str) -> String {
    format_capability_accept_result(request_id)
}

#[wasm_bindgen(js_name = formatCapabilityRejectResult)]
#[must_use]
pub fn wasm_format_capability_reject_result(request_id: &str) -> String {
    format_capability_reject_result(request_id)
}

#[wasm_bindgen(js_name = formatCapabilityPendingResult)]
pub fn wasm_format_capability_pending_result(pending: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<PendingCapabilityInput> = js_to_serde(pending)?;
    serde_to_js(&format_capability_pending_result(&parsed))
}

// ─── Mesh Discovery, Network, Listener & Visibility ──────────────────────────

#[wasm_bindgen(js_name = discoveryUnavailable)]
pub fn wasm_discovery_unavailable() -> Result<JsValue, JsValue> {
    serde_to_js(&discovery_unavailable())
}

#[wasm_bindgen(js_name = visibilityUnavailable)]
pub fn wasm_visibility_unavailable() -> Result<JsValue, JsValue> {
    serde_to_js(&visibility_unavailable())
}

#[wasm_bindgen(js_name = formatMeshDiscoverResult)]
pub fn wasm_format_mesh_discover_result(meshes: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<DiscoveredMeshInput> = js_to_serde(meshes)?;
    serde_to_js(&format_mesh_discover_result(&parsed))
}

#[wasm_bindgen(js_name = formatMeshAdvertiseResult)]
pub fn wasm_format_mesh_advertise_result(
    name: &str,
    method: &str,
    port: f64,
    id: &str,
) -> Result<JsValue, JsValue> {
    serde_to_js(&format_mesh_advertise_result(name, method, port, id))
}

#[wasm_bindgen(js_name = formatMeshUnadvertiseResult)]
pub fn wasm_format_mesh_unadvertise_result(id: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_mesh_unadvertise_result(id))
}

#[wasm_bindgen(js_name = formatMeshInterfacesResult)]
pub fn wasm_format_mesh_interfaces_result(interfaces: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<NetworkInterface> = js_to_serde(interfaces)?;
    serde_to_js(&format_mesh_interfaces_result(&parsed))
}

#[wasm_bindgen(js_name = validateListenerPolicy)]
pub fn wasm_validate_listener_policy(policy: Option<String>) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    match validate_listener_policy(policy.as_deref()) {
        Ok(valid) => {
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "policy", &JsValue::from_str(valid));
        }
        Err(res) => {
            prop_set(&obj, "ok", &JsValue::FALSE);
            prop_set(&obj, "result", &serde_to_js(&res)?);
        }
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = formatMeshListenResult)]
#[must_use]
pub fn wasm_format_mesh_listen_result(
    id: &str,
    host: &str,
    port: Option<f64>,
    policy: &str,
) -> String {
    format_mesh_listen_result(id, host, port, policy)
}

#[wasm_bindgen(js_name = formatMeshUnlistenResult)]
#[must_use]
pub fn wasm_format_mesh_unlisten_result(id: &str) -> String {
    format_mesh_unlisten_result(id)
}

#[wasm_bindgen(js_name = formatMeshListenersResult)]
pub fn wasm_format_mesh_listeners_result(listeners: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<ListenerInfoInput> = js_to_serde(listeners)?;
    serde_to_js(&format_mesh_listeners_result(&parsed))
}

#[wasm_bindgen(js_name = formatMeshSetVisibilityResult)]
pub fn wasm_format_mesh_set_visibility_result(
    visibility: &str,
    adapter: Option<String>,
) -> Result<JsValue, JsValue> {
    serde_to_js(&format_mesh_set_visibility_result(
        visibility,
        adapter.as_deref(),
    ))
}

#[wasm_bindgen(js_name = formatMeshGetVisibilityResult)]
pub fn wasm_format_mesh_get_visibility_result(visibility: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_mesh_get_visibility_result(visibility))
}

// ─── Graph, Trace, Gateway Trust, Connection Codes ───────────────────────────

#[wasm_bindgen(js_name = formatMeshGraphParts)]
pub fn wasm_format_mesh_graph_parts(nodes: &JsValue, edges: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_nodes: Vec<String> = js_to_serde(nodes)?;
    let raw_edges: Vec<MeshGraphEdgeJs> = js_to_serde(edges)?;
    let parsed_edges: Vec<(String, String, String, Option<String>)> = raw_edges
        .into_iter()
        .map(|e| (e.kind, e.from_name, e.to_name, e.via_name))
        .collect();
    serde_to_js(&format_mesh_graph_parts(&parsed_nodes, &parsed_edges))
}

#[wasm_bindgen(js_name = formatMeshTraceResult)]
pub fn wasm_format_mesh_trace_result(target: &str, trace: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: MeshTraceResultInput = js_to_serde(trace)?;
    let obj = Object::new();
    match format_mesh_trace_result(target, &parsed) {
        Ok(content) => {
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "value", &JsValue::from_str(&content));
        }
        Err(msg) => {
            prop_set(&obj, "ok", &JsValue::FALSE);
            prop_set(&obj, "error", &JsValue::from_str(&msg));
        }
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = gatewayTrustUnavailable)]
pub fn wasm_gateway_trust_unavailable() -> Result<JsValue, JsValue> {
    serde_to_js(&gateway_trust_unavailable())
}

#[wasm_bindgen(js_name = validateGatewayTrustInput)]
pub fn wasm_validate_gateway_trust_input(
    device: &str,
    principal: Option<bool>,
    machine: Option<bool>,
) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    match validate_gateway_trust_input(device, principal, machine) {
        Ok(target) => {
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "target", &JsValue::from_str(trust_target_str(target)));
        }
        Err(res) => {
            prop_set(&obj, "ok", &JsValue::FALSE);
            prop_set(&obj, "result", &serde_to_js(&res)?);
        }
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = validateGatewayUntrustInput)]
pub fn wasm_validate_gateway_untrust_input(
    device: &str,
    principal: Option<bool>,
    machine: Option<bool>,
    listed: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed_listed: Vec<String> = if listed.is_undefined() || listed.is_null() {
        Vec::new()
    } else {
        js_to_serde(listed)?
    };
    let obj = Object::new();
    match validate_gateway_untrust_input(device, principal, machine, &parsed_listed) {
        Ok(target) => {
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "target", &JsValue::from_str(trust_target_str(target)));
        }
        Err(res) => {
            prop_set(&obj, "ok", &JsValue::FALSE);
            prop_set(&obj, "result", &serde_to_js(&res)?);
        }
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = formatGatewayTrustResult)]
pub fn wasm_format_gateway_trust_result(target: &str, device: &str) -> Result<JsValue, JsValue> {
    let kind = parse_trust_target(target)?;
    serde_to_js(&format_gateway_trust_result(kind, device))
}

#[wasm_bindgen(js_name = formatGatewayUntrustResult)]
pub fn wasm_format_gateway_untrust_result(target: &str, device: &str) -> Result<JsValue, JsValue> {
    let kind = parse_trust_target(target)?;
    serde_to_js(&format_gateway_untrust_result(kind, device))
}

#[wasm_bindgen(js_name = formatGatewayListTrustedParts)]
pub fn wasm_format_gateway_list_trusted_parts(
    devices: &JsValue,
    principals: &JsValue,
    machines: &JsValue,
    principal_members: &JsValue,
    machine_members: &JsValue,
) -> Result<JsValue, JsValue> {
    let devs: Vec<String> = js_to_serde(devices)?;
    let pris: Vec<String> = js_to_serde(principals)?;
    let macs: Vec<String> = js_to_serde(machines)?;
    let pri_m: Vec<GatewayMemberPairJs> = js_to_serde(principal_members)?;
    let mac_m: Vec<GatewayMemberPairJs> = js_to_serde(machine_members)?;
    let pri_pairs: Vec<(String, String)> = pri_m.into_iter().map(|m| (m.entry, m.issuer)).collect();
    let mac_pairs: Vec<(String, String)> = mac_m.into_iter().map(|m| (m.entry, m.issuer)).collect();
    serde_to_js(&format_gateway_list_trusted_parts(
        &devs, &pris, &macs, &pri_pairs, &mac_pairs,
    ))
}

#[wasm_bindgen(js_name = connectionCodesUnavailable)]
pub fn wasm_connection_codes_unavailable() -> Result<JsValue, JsValue> {
    serde_to_js(&connection_codes_unavailable())
}

#[wasm_bindgen(js_name = formatGenerateConnectionCodeResult)]
pub fn wasm_format_generate_connection_code_result(code: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: ConnectionCode = js_to_serde(code)?;
    let obj = Object::new();
    match format_generate_connection_code_result(&parsed) {
        Ok(content) => {
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "value", &JsValue::from_str(&content));
        }
        Err(msg) => {
            prop_set(&obj, "ok", &JsValue::FALSE);
            prop_set(&obj, "error", &JsValue::from_str(&msg));
        }
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = formatPgpFetchError)]
pub fn wasm_format_pgp_fetch_error(fingerprint: &str, message: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&format_pgp_fetch_error(fingerprint, message))
}

#[wasm_bindgen(js_name = formatRedeemConnectionCodeResult)]
pub fn wasm_format_redeem_connection_code_result(result: &JsValue) -> Result<String, JsValue> {
    let parsed: RedeemConnectionCodeResultJs = js_to_serde(result)?;
    Ok(format_redeem_connection_code_result(
        &RedeemConnectionCodeResult {
            device_id: parsed.device_id,
            fingerprint: parsed.fingerprint,
        },
    ))
}
