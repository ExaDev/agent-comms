//! Shared validators, constants, UTF-16 helpers, and exact response formatters for
//! `CommsTool` and its Wasm bindings (`tool.ts`, `mesh-network-actions.ts`,
//! `gateway-trust-actions.ts`, `connection-code-tool.ts`, `mesh-graph-trace-tool.ts`).

use agent_comms_types::{
    AgentIdentity, AgentStatus, CommsError, ConnectionCode, MessageDelivery, NetworkInterface,
    NetworkInterfaceFamily, Room, RoomMessage, RoomType, Visibility,
};
use serde::{Deserialize, Serialize};

use crate::comms_store::MemberDelivery;
use crate::connection_code::RedeemConnectionCodeResult;
use crate::display_name::short_id;
use crate::dm_grant_actions::DmActionResult;
use crate::gateway_trust::VerifiedMember;
use crate::ledger_gaps::StalledLedgerLog;
use crate::mesh_graph::{MeshGraph, MeshGraphEdge};
use crate::name_claim::format_ecma_number;
use crate::naming::NameOptions;
use crate::naming_actions::NamingActionResult;
use crate::room_path::is_device_id;
use crate::send_outcome::describe_message_delivery_for;
use crate::version_report::{
    QueryVersionResult, format_update_version_suffix, format_whoami_version_lines,
};

pub const ROOM_TYPE_COLUMN_WIDTH: usize = 7;
pub const ISO_TIME_START_INDEX: usize = 11;
pub const ISO_TIME_END_INDEX: usize = 19;
pub const UNKNOWN_ACTION_PREVIEW_LENGTH: usize = 100;
pub const MAX_STALLED_LEDGER_LINES: usize = 8;

pub const INTERFACE_NAME_COLUMN_WIDTH: usize = 12;
pub const INTERFACE_FAMILY_COLUMN_WIDTH: usize = 4;
pub const LISTENER_HOST_COLUMN_WIDTH: usize = 15;
pub const LISTENER_PORT_COLUMN_WIDTH: usize = 6;
pub const LISTENER_POLICY_COLUMN_WIDTH: usize = 11;
pub const DEFAULT_MESH_COORDINATOR_PORT: f64 = 19876.0;
pub const MESH_GRAPH_EDGE_KIND_COLUMN_WIDTH: usize = 6;
pub const VALID_LISTENER_POLICIES: [&str; 4] = ["full", "observe", "rooms-only", "gateway"];

/// Result returned by every tool action handler.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommsResult {
    pub content: String,
    pub is_error: bool,
}

impl CommsResult {
    #[must_use]
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
        }
    }

    #[must_use]
    pub fn err(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }
}

impl From<NamingActionResult> for CommsResult {
    fn from(value: NamingActionResult) -> Self {
        Self {
            content: value.content,
            is_error: value.is_error,
        }
    }
}

impl From<DmActionResult> for CommsResult {
    fn from(value: DmActionResult) -> Self {
        Self {
            content: value.content,
            is_error: value.is_error,
        }
    }
}

impl From<QueryVersionResult> for CommsResult {
    fn from(value: QueryVersionResult) -> Self {
        Self {
            content: value.content,
            is_error: value.is_error,
        }
    }
}

/// Web UI status reported by `web_url`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebUrlStatus {
    NotRunning,
    Pending,
    Ready { url: String },
}

/// Active coordinator listener summary formatted by `mesh_listeners`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenerInfoInput {
    pub id: String,
    pub host: String,
    pub port: f64,
    pub policy: String,
    pub is_default: bool,
}

/// Discovered mesh summary formatted by `mesh_discover`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredMeshInput {
    pub host: String,
    pub port: f64,
    pub name: String,
    #[serde(default)]
    pub agent_count: Option<f64>,
}

/// Pending inbound connection formatted by `mesh_pending`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingConnectionInput {
    pub connection_id: String,
    pub peer_id: String,
    pub data_port: f64,
    pub name: String,
    pub fingerprint: String,
}

/// Pending incoming `room.join` request formatted by `room_pending`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRoomJoinInput {
    pub room_path: String,
    pub requester_id: String,
}

/// Pending incoming capability request formatted by `capability_pending`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingCapabilityInput {
    pub request_id: String,
    pub capability: String,
    pub scope_kind: String,
    #[serde(default)]
    pub scope_path: Option<String>,
    pub requester_device: String,
}

/// Local or remote leg summary in `mesh_trace`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshTraceSideInput {
    pub relayed: bool,
    #[serde(default)]
    pub hub_address: Option<String>,
}

/// Outcome envelope inside [`MeshTraceResultInput`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshTraceOutcomeInput {
    pub result: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Path trace measurement payload formatted by `mesh_trace`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshTraceResultInput {
    pub rtt_ms: f64,
    pub local: MeshTraceSideInput,
    #[serde(default)]
    pub remote: Option<MeshTraceSideInput>,
    pub outcome: MeshTraceOutcomeInput,
}

/// Target bucket selected by `gateway_trust` / `gateway_untrust`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayTrustTarget {
    Device,
    Principal,
    Machine,
}

/// UTF-16 code-unit length matching JavaScript `String.prototype.length`.
#[must_use]
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Pads `s` on the right with ASCII spaces to reach `width` UTF-16 code units, matching
/// JavaScript `String.prototype.padEnd(width)`.
#[must_use]
pub fn utf16_pad_end(s: &str, width: usize) -> String {
    let current = utf16_len(s);
    if current >= width {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + (width - current));
    out.push_str(s);
    for _ in 0..(width - current) {
        out.push(' ');
    }
    out
}

/// Slices `s` on UTF-16 code-unit indices `[start..end]`, matching JavaScript `String.prototype.slice`
/// semantics for non-negative indices.
#[must_use]
pub fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    if start >= end || start >= units.len() {
        return String::new();
    }
    let clamped_end = end.min(units.len());
    String::from_utf16_lossy(&units[start..clamped_end])
}

const fn visibility_str(vis: Visibility) -> &'static str {
    match vis {
        Visibility::Visible => "visible",
        Visibility::Hidden => "hidden",
        Visibility::Ghost => "ghost",
    }
}

const fn agent_status_str(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Active => "active",
        AgentStatus::Idle => "idle",
        AgentStatus::Busy => "busy",
        AgentStatus::Offline => "offline",
    }
}

const fn room_type_str(room_type: RoomType) -> &'static str {
    match room_type {
        RoomType::Public => "public",
        RoomType::Private => "private",
        RoomType::Secret => "secret",
    }
}

const fn network_family_str(family: NetworkInterfaceFamily) -> &'static str {
    match family {
        NetworkInterfaceFamily::IPv4 => "IPv4",
        NetworkInterfaceFamily::IPv6 => "IPv6",
    }
}

// ─── Shared Error Wrappers ───────────────────────────────────────────────────

#[must_use]
pub fn not_mesh_backed(action: &str) -> CommsResult {
    CommsResult::err(format!(
        "{action} requires a mesh-backed store (this session is running on FileStore)"
    ))
}

#[must_use]
pub fn format_mesh_action_error(verb: &str, message: &str) -> CommsResult {
    CommsResult::err(format!("Failed to {verb}: {message}"))
}

#[must_use]
pub fn format_comms_error(err: &CommsError) -> CommsResult {
    format_comms_error_parts(&err.code, &err.message)
}

#[must_use]
pub fn format_comms_error_parts(code: &str, message: &str) -> CommsResult {
    CommsResult::err(format!("Error: {message} ({code})"))
}

#[must_use]
pub fn format_internal_error(message: &str) -> CommsResult {
    CommsResult::err(format!("Internal error: {message}"))
}

#[must_use]
pub fn format_unknown_action_error(action_json: &str) -> CommsResult {
    CommsResult::err(format!(
        "Unknown action: {}",
        utf16_slice(action_json, 0, UNKNOWN_ACTION_PREVIEW_LENGTH)
    ))
}

// ─── Core Action Formatters ──────────────────────────────────────────────────

#[must_use]
pub fn format_register_result(agent: &AgentIdentity) -> CommsResult {
    CommsResult::ok(format!(
        "Registered as {} ({}) with visibility \"{}\".",
        agent.name,
        agent.id,
        visibility_str(agent.visibility)
    ))
}

#[must_use]
pub fn format_stalled_ledger_lines(stalled: &[StalledLedgerLog]) -> Vec<String> {
    let mut lines: Vec<String> = stalled
        .iter()
        .take(MAX_STALLED_LEDGER_LINES)
        .map(|log| {
            format!(
                "Account ledger log {} is behind: this machine holds up to entry {}, a peer announces {}, and {} rounds have passed without the missing entries arriving; a grant or a revocation in them is not applied here",
                log.log,
                log.local_head,
                log.announced_head,
                log.rounds
            )
        })
        .collect();
    if stalled.len() > MAX_STALLED_LEDGER_LINES {
        lines.push(format!(
            "Account ledger: {} more logs are behind",
            stalled.len() - MAX_STALLED_LEDGER_LINES
        ));
    }
    lines
}

#[must_use]
pub fn format_update_available_line(
    own_version: &str,
    newer_version: Option<&str>,
) -> Option<String> {
    newer_version.map(|newer| format!("Update available: {newer} (running {own_version})"))
}

#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn format_update_result(
    agent: &AgentIdentity,
    own_version: &str,
    wire_mesh_core_version: &str,
    cc_peer_version: Option<&str>,
    unreadable_ledger: usize,
    stalled: &[StalledLedgerLog],
    newer_version: Option<&str>,
) -> CommsResult {
    let version_suffix = format_update_version_suffix(wire_mesh_core_version, cc_peer_version);
    let mut lines = vec![format!(
        "Updated: name={}, visibility={}, status={}, version={own_version}{version_suffix}",
        agent.name,
        visibility_str(agent.visibility),
        agent_status_str(agent.status),
    )];
    if unreadable_ledger > 0 {
        lines.push(format!(
            "Account ledger: {unreadable_ledger} unreadable entries; a grant or revocation recorded only in them is not applied here until they are repaired or replaced from another machine's replica"
        ));
    }
    lines.extend(format_stalled_ledger_lines(stalled));
    if let Some(update_line) = format_update_available_line(own_version, newer_version) {
        lines.push(update_line);
    }
    CommsResult::ok(lines.join("\n"))
}

#[must_use]
pub fn whoami_not_registered() -> CommsResult {
    CommsResult::err("Not registered.")
}

fn issuer_name_line(label: &str, issuer: Option<&str>, named: Option<&str>) -> Option<String> {
    let id = issuer?;
    let name = named?;
    if name == short_id(id) {
        None
    } else {
        Some(format!("{label}: {name}"))
    }
}

#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn format_whoami_result(
    agent: &AgentIdentity,
    principal: Option<&str>,
    principal_named: Option<&str>,
    machine: Option<&str>,
    machine_named: Option<&str>,
    own_version: &str,
    wire_mesh_core_version: &str,
    cc_peer_version: Option<&str>,
    stalled: &[StalledLedgerLog],
    newer_version: Option<&str>,
) -> CommsResult {
    let mut lines = vec![format!("ID: {}", agent.id)];
    if let Some(p) = principal {
        lines.push(format!("Principal: {p}"));
    }
    if let Some(m) = machine {
        lines.push(format!("Machine: {m}"));
    }
    if let Some(line) = issuer_name_line("Principal name", principal, principal_named) {
        lines.push(line);
    }
    if let Some(line) = issuer_name_line("Machine name", machine, machine_named) {
        lines.push(line);
    }
    lines.push(format!("Name: {}", agent.name));
    lines.push(format!("Harness: {}", agent.harness));
    lines.push(format!("Visibility: {}", visibility_str(agent.visibility)));
    lines.push(format!("Status: {}", agent_status_str(agent.status)));
    lines.push(format!("Version: {own_version}"));
    lines.extend(format_whoami_version_lines(
        wire_mesh_core_version,
        cc_peer_version,
    ));
    let joined_tags = agent.tags.join(", ");
    let tags = if joined_tags.is_empty() {
        "(none)"
    } else {
        &joined_tags
    };
    lines.push(format!("Tags: {tags}"));
    let joined_rooms = agent.subscribed_rooms.join(", ");
    let rooms = if joined_rooms.is_empty() {
        "(none)"
    } else {
        &joined_rooms
    };
    lines.push(format!("Rooms: {rooms}"));
    lines.extend(format_stalled_ledger_lines(stalled));
    if let Some(update_line) = format_update_available_line(own_version, newer_version) {
        lines.push(update_line);
    }
    CommsResult::ok(lines.join("\n"))
}

#[must_use]
pub fn format_web_url_status(status: &WebUrlStatus) -> CommsResult {
    match status {
        WebUrlStatus::NotRunning => CommsResult::err("Web UI is not running."),
        WebUrlStatus::Pending => CommsResult::err("Web UI port not yet assigned."),
        WebUrlStatus::Ready { url } => CommsResult::ok(url.clone()),
    }
}

#[must_use]
pub fn format_create_room_result(room: &Room) -> CommsResult {
    CommsResult::ok(format!(
        "Created {} room \"{}\" ({}).",
        room_type_str(room.r#type),
        room.name,
        room.id
    ))
}

#[must_use]
pub fn format_list_rooms_result(rooms: &[Room], agent_id: &str) -> CommsResult {
    if rooms.is_empty() {
        return CommsResult::ok("No rooms found.");
    }
    let lines: Vec<String> = rooms
        .iter()
        .map(|r| {
            let member_flag = if r.members.iter().any(|m| m == agent_id) {
                "✓"
            } else {
                " "
            };
            format!(
                "[{member_flag}] {} {} ({} members) — {}",
                utf16_pad_end(room_type_str(r.r#type), ROOM_TYPE_COLUMN_WIDTH),
                r.name,
                r.members.len(),
                r.description
            )
        })
        .collect();
    CommsResult::ok(format!("Rooms ([✓] = joined):\n{}", lines.join("\n")))
}

#[must_use]
pub fn format_join_room_result(room: &Room) -> CommsResult {
    CommsResult::ok(format!(
        "Joined room \"{}\" ({} members).",
        room.name,
        room.members.len()
    ))
}

#[must_use]
pub fn format_leave_room_result(room: &str) -> CommsResult {
    CommsResult::ok(format!("Left room \"{room}\"."))
}

#[must_use]
pub fn format_send_room_result(
    target: &str,
    message_id: &str,
    deliveries: &[MemberDelivery],
) -> CommsResult {
    let unsettled: Vec<&MemberDelivery> = deliveries
        .iter()
        .filter(|entry| !matches!(entry.delivery, MessageDelivery::Delivered))
        .collect();
    if unsettled.is_empty() {
        return CommsResult::ok(format!("Sent to {target}: {message_id}"));
    }
    let detail: Vec<String> = unsettled
        .iter()
        .map(|entry| describe_message_delivery_for(&entry.delivery, &entry.member))
        .collect();
    let refused = unsettled
        .iter()
        .any(|entry| matches!(entry.delivery, MessageDelivery::Refused { .. }));
    CommsResult {
        content: format!(
            "Sent to {target}: {message_id}. Not delivered to every member: {}.",
            detail.join("; ")
        ),
        is_error: refused,
    }
}

#[must_use]
pub fn format_dm_result(target: &str, message_id: &str, delivery: &MessageDelivery) -> CommsResult {
    CommsResult::ok(format!(
        "DM {}: {message_id}",
        describe_message_delivery_for(delivery, target)
    ))
}

#[must_use]
pub fn format_read_room_result(messages: &[RoomMessage]) -> CommsResult {
    if messages.is_empty() {
        return CommsResult::ok("No messages.");
    }
    let lines: Vec<String> = messages
        .iter()
        .map(|m| {
            let time = utf16_slice(&m.timestamp, ISO_TIME_START_INDEX, ISO_TIME_END_INDEX);
            format!("[{time}] {}: {}", m.from, m.content)
        })
        .collect();
    CommsResult::ok(lines.join("\n"))
}

#[must_use]
pub fn format_invite_result(agent: &str, room: &str) -> CommsResult {
    CommsResult::ok(format!("Invited {agent} to {room}."))
}

#[must_use]
pub fn format_decline_invite_result(room: &str) -> CommsResult {
    CommsResult::ok(format!("Declined invite to {room}."))
}

#[must_use]
pub fn format_kick_result(agent: &str, room: &str) -> CommsResult {
    CommsResult::ok(format!("Kicked {agent} from {room}."))
}

#[must_use]
pub fn format_destroy_room_result(room: &str) -> CommsResult {
    CommsResult::ok(format!("Destroyed room \"{room}\"."))
}

// ─── Mesh Connection, Room-Join, Capability Admission Formatters ─────────────

#[must_use]
pub fn format_mesh_connect_result(host: &str, port: f64) -> String {
    let target = if host.starts_with("ws://") || host.starts_with("wss://") {
        host.to_owned()
    } else {
        format!("{host}:{}", format_ecma_number(port))
    };
    format!("Connection request sent to {target}.")
}

#[must_use]
pub fn format_mesh_accept_result(connection_id: &str) -> String {
    format!("Accepted connection {connection_id}.")
}

#[must_use]
pub fn format_mesh_reject_result(connection_id: &str, reason: &str) -> String {
    format!("Rejected connection {connection_id}: {reason}")
}

#[must_use]
pub fn format_mesh_pending_result(pending: &[PendingConnectionInput]) -> CommsResult {
    if pending.is_empty() {
        return CommsResult::ok("No pending connections.");
    }
    let lines: Vec<String> = pending
        .iter()
        .map(|p| {
            format!(
                "{}  {}  {}  port:{}  fp:{}",
                p.connection_id,
                p.peer_id,
                p.name,
                format_ecma_number(p.data_port),
                p.fingerprint
            )
        })
        .collect();
    CommsResult::ok(format!("Pending connections:\n{}", lines.join("\n")))
}

#[must_use]
pub fn format_room_accept_result(room: &str, requester_id: &str) -> String {
    format!("Accepted {requester_id}'s request to join {room}.")
}

#[must_use]
pub fn format_room_reject_result(room: &str, requester_id: &str) -> String {
    format!("Rejected {requester_id}'s request to join {room}.")
}

#[must_use]
pub fn format_room_pending_result(pending: &[PendingRoomJoinInput]) -> CommsResult {
    if pending.is_empty() {
        return CommsResult::ok("No pending room join requests.");
    }
    let lines: Vec<String> = pending
        .iter()
        .map(|p| format!("{}  {}", p.room_path, p.requester_id))
        .collect();
    CommsResult::ok(format!("Pending room join requests:\n{}", lines.join("\n")))
}

#[must_use]
pub fn format_capability_accept_result(request_id: &str) -> String {
    format!("Accepted capability request {request_id}.")
}

#[must_use]
pub fn format_capability_reject_result(request_id: &str) -> String {
    format!("Rejected capability request {request_id}.")
}

#[must_use]
pub fn format_capability_pending_result(pending: &[PendingCapabilityInput]) -> CommsResult {
    if pending.is_empty() {
        return CommsResult::ok("No pending capability requests.");
    }
    let lines: Vec<String> = pending
        .iter()
        .map(|p| {
            let scope_suffix = match &p.scope_path {
                Some(path) => format!(":{path}"),
                None => String::new(),
            };
            format!(
                "{}  {}  {}{scope_suffix}  from {}",
                p.request_id, p.capability, p.scope_kind, p.requester_device
            )
        })
        .collect();
    CommsResult::ok(format!(
        "Pending capability requests:\n{}",
        lines.join("\n")
    ))
}

// ─── Mesh Discovery, Network, Listener & Visibility Formatters ───────────────

#[must_use]
pub fn discovery_unavailable() -> CommsResult {
    CommsResult::err("Discovery is not available (no backends registered).")
}

#[must_use]
pub fn visibility_unavailable() -> CommsResult {
    CommsResult::err("Visibility control is not available on this store.")
}

#[must_use]
pub fn format_mesh_discover_result(meshes: &[DiscoveredMeshInput]) -> CommsResult {
    if meshes.is_empty() {
        return CommsResult::ok("No meshes discovered.");
    }
    let lines: Vec<String> = meshes
        .iter()
        .map(|m| {
            let agents = m.agent_count.map_or_else(String::new, |n| {
                format!(" ({} agents)", format_ecma_number(n))
            });
            format!(
                "  {}:{}  {}{agents}",
                m.host,
                format_ecma_number(m.port),
                m.name
            )
        })
        .collect();
    CommsResult::ok(format!("Discovered meshes:\n{}", lines.join("\n")))
}

#[must_use]
pub fn format_mesh_advertise_result(name: &str, method: &str, port: f64, id: &str) -> CommsResult {
    CommsResult::ok(format!(
        "Advertising mesh \"{name}\" on {method} (port {}). ID: {id}",
        format_ecma_number(port)
    ))
}

#[must_use]
pub fn format_mesh_unadvertise_result(id: &str) -> CommsResult {
    CommsResult::ok(format!("Stopped advertising {id}."))
}

#[must_use]
pub fn format_mesh_interfaces_result(interfaces: &[NetworkInterface]) -> CommsResult {
    if interfaces.is_empty() {
        return CommsResult::ok("No network interfaces found.");
    }
    let lines: Vec<String> = interfaces
        .iter()
        .map(|iface| {
            let internal = if iface.internal { " (internal)" } else { "" };
            format!(
                "{} {} {}{internal}",
                utf16_pad_end(&iface.name, INTERFACE_NAME_COLUMN_WIDTH),
                utf16_pad_end(
                    network_family_str(iface.family),
                    INTERFACE_FAMILY_COLUMN_WIDTH
                ),
                iface.address
            )
        })
        .collect();
    CommsResult::ok(format!("Interfaces:\n{}", lines.join("\n")))
}

/// Validates and defaults `mesh_listen`'s optional `policy` argument.
///
/// # Errors
///
/// Returns [`CommsResult`] (`is_error: true`) naming invalid policy values.
pub fn validate_listener_policy(policy: Option<&str>) -> Result<&str, CommsResult> {
    let resolved = policy.unwrap_or("full");
    if VALID_LISTENER_POLICIES.contains(&resolved) {
        Ok(resolved)
    } else {
        Err(CommsResult::err(format!(
            "Invalid policy \"{resolved}\". Must be one of: {}",
            VALID_LISTENER_POLICIES.join(", ")
        )))
    }
}

#[must_use]
pub fn format_mesh_listen_result(id: &str, host: &str, port: Option<f64>, policy: &str) -> String {
    let port_text = match port {
        Some(p) => format_ecma_number(p),
        None => "auto".to_owned(),
    };
    format!("Listener added: {id} on {host}{port_text} with policy {policy}.")
}

#[must_use]
pub fn format_mesh_unlisten_result(id: &str) -> String {
    format!("Listener {id} removed.")
}

#[must_use]
pub fn format_mesh_listeners_result(listeners: &[ListenerInfoInput]) -> CommsResult {
    if listeners.is_empty() {
        return CommsResult::ok("No listeners (not coordinator).");
    }
    let lines: Vec<String> = listeners
        .iter()
        .map(|l| {
            let flag = if l.is_default { " (default)" } else { "" };
            format!(
                "  {}  {} {} {}{flag}",
                l.id,
                utf16_pad_end(&l.host, LISTENER_HOST_COLUMN_WIDTH),
                utf16_pad_end(&format_ecma_number(l.port), LISTENER_PORT_COLUMN_WIDTH),
                utf16_pad_end(&l.policy, LISTENER_POLICY_COLUMN_WIDTH)
            )
        })
        .collect();
    CommsResult::ok(format!(
        "Listeners:\n  ID      Host             Port   Policy      \n{}",
        lines.join("\n")
    ))
}

#[must_use]
pub fn format_mesh_set_visibility_result(visibility: &str, adapter: Option<&str>) -> CommsResult {
    let suffix = adapter.map_or_else(String::new, |a| format!(" on adapter \"{a}\""));
    CommsResult::ok(format!("Mesh visibility set to \"{visibility}\"{suffix}."))
}

#[must_use]
pub fn format_mesh_get_visibility_result(visibility: &str) -> CommsResult {
    CommsResult::ok(format!("Mesh visibility: {visibility}"))
}

// ─── Mesh Graph & Trace Formatters ───────────────────────────────────────────

/// Renders a pre-named mesh graph. Each entry in `nodes_id_with_names` is `idWithNames(node, namer)`
/// and each entry in `edge_lines` is `(kind, from_name, to_name, via_name)`.
#[must_use]
pub fn format_mesh_graph_parts(
    nodes_id_with_names: &[String],
    edge_lines: &[(String, String, String, Option<String>)],
) -> CommsResult {
    if nodes_id_with_names.is_empty() {
        return CommsResult::ok("No known devices in the mesh graph.");
    }
    let nodes_block: Vec<String> = nodes_id_with_names
        .iter()
        .map(|entry| format!("  {entry}"))
        .collect();
    let rendered_edges: Vec<String> = edge_lines
        .iter()
        .map(|(kind, from_name, to_name, via_name)| {
            let via = via_name
                .as_deref()
                .map_or_else(String::new, |v| format!(" via {v}"));
            format!(
                "  {} {from_name} -> {to_name}{via}",
                utf16_pad_end(kind, MESH_GRAPH_EDGE_KIND_COLUMN_WIDTH)
            )
        })
        .collect();
    let edges_block = if rendered_edges.is_empty() {
        "  (no edges reported)".to_owned()
    } else {
        rendered_edges.join("\n")
    };
    CommsResult::ok(format!(
        "Mesh graph:\nNodes ({}):\n{}\nEdges:\n{edges_block}",
        nodes_id_with_names.len(),
        nodes_block.join("\n")
    ))
}

/// Renders a [`MeshGraph`] using a caller-supplied `namer`.
pub fn format_mesh_graph_with_namer<F>(graph: &MeshGraph, namer: F) -> CommsResult
where
    F: Fn(&str, &NameOptions) -> String,
{
    let beside = NameOptions {
        self_name: None,
        beside_full_id: true,
    };
    let plain = NameOptions::default();
    let nodes: Vec<String> = graph
        .nodes
        .iter()
        .map(|node| crate::naming::id_with_names(node, &namer(node, &beside)))
        .collect();
    let edges: Vec<(String, String, String, Option<String>)> = graph
        .edges
        .iter()
        .map(|edge| match edge {
            MeshGraphEdge::Direct { from, to } => (
                "direct".to_owned(),
                namer(from, &plain),
                namer(to, &plain),
                None,
            ),
            MeshGraphEdge::Relay { from, to, via } => (
                "relay".to_owned(),
                namer(from, &plain),
                namer(to, &plain),
                via.as_deref().map(|v| namer(v, &plain)),
            ),
        })
        .collect();
    format_mesh_graph_parts(&nodes, &edges)
}

/// Renders a `mesh_trace` measurement or returns an inner error string to pass to
/// [`format_mesh_action_error`].
///
/// # Errors
///
/// Returns `"{code}: {message}"` (or `"{code}"`) when `result.outcome.result == "error"`.
pub fn format_mesh_trace_result(
    target: &str,
    result: &MeshTraceResultInput,
) -> Result<String, String> {
    if result.outcome.result == "error" {
        let code = result.outcome.code.as_deref().unwrap_or("");
        return match &result.outcome.message {
            Some(msg) => Err(format!("{code}: {msg}")),
            None => Err(code.to_owned()),
        };
    }
    let local_hub = result
        .local
        .hub_address
        .as_deref()
        .map_or_else(String::new, |addr| format!(" (hub {addr})"));
    let mut lines = vec![
        format!("Trace to {target}:"),
        format!("  RTT: {}ms", format_ecma_number(result.rtt_ms)),
        format!(
            "  Local:  {}{local_hub}",
            if result.local.relayed {
                "relayed"
            } else {
                "direct"
            }
        ),
    ];
    if let Some(remote) = &result.remote {
        let remote_hub = remote
            .hub_address
            .as_deref()
            .map_or_else(String::new, |addr| format!(" (hub {addr})"));
        lines.push(format!(
            "  Remote: {}{remote_hub}",
            if remote.relayed { "relayed" } else { "direct" }
        ));
    }
    Ok(lines.join("\n"))
}

// ─── Gateway Trust Validators & Formatters ───────────────────────────────────

#[must_use]
pub fn gateway_trust_unavailable() -> CommsResult {
    CommsResult::err("Gateway trust is not available on this store.")
}

#[must_use]
pub fn principal_or_machine_error() -> CommsResult {
    CommsResult::err("Pass principal or machine, not both.")
}

#[must_use]
pub fn not_a_device_id_error(device: &str) -> CommsResult {
    let quoted = serde_json::to_string(device).unwrap_or_else(|_| format!("{device:?}"));
    CommsResult::err(format!(
        "{quoted} is not a device-id: pass the full 64-character hex id (whoami prints this side's)."
    ))
}

fn select_trust_target(
    principal: Option<bool>,
    machine: Option<bool>,
) -> Result<GatewayTrustTarget, CommsResult> {
    let is_principal = principal == Some(true);
    let is_machine = machine == Some(true);
    if is_principal && is_machine {
        return Err(principal_or_machine_error());
    }
    if is_machine {
        Ok(GatewayTrustTarget::Machine)
    } else if is_principal {
        Ok(GatewayTrustTarget::Principal)
    } else {
        Ok(GatewayTrustTarget::Device)
    }
}

/// Validates `gateway_trust` inputs and picks the target trust bucket.
///
/// # Errors
///
/// Returns [`CommsResult`] if both `principal` and `machine` are true, or `device` is not 64 hex chars.
pub fn validate_gateway_trust_input(
    device: &str,
    principal: Option<bool>,
    machine: Option<bool>,
) -> Result<GatewayTrustTarget, CommsResult> {
    let target = select_trust_target(principal, machine)?;
    if !is_device_id(&device.to_ascii_lowercase()) {
        return Err(not_a_device_id_error(device));
    }
    Ok(target)
}

/// Validates `gateway_untrust` inputs and picks the target trust bucket, allowing non-hex entries
/// that are already present in `listed` to be withdrawn.
///
/// # Errors
///
/// Returns [`CommsResult`] if both flags are true or `device` is neither valid hex nor listed.
pub fn validate_gateway_untrust_input(
    device: &str,
    principal: Option<bool>,
    machine: Option<bool>,
    listed: &[String],
) -> Result<GatewayTrustTarget, CommsResult> {
    let target = select_trust_target(principal, machine)?;
    let lower = device.to_lowercase();
    let is_listed = listed.iter().any(|entry| entry == &lower);
    if !is_device_id(&lower) && !is_listed {
        return Err(not_a_device_id_error(device));
    }
    Ok(target)
}

#[must_use]
pub fn format_gateway_trust_result(target: GatewayTrustTarget, device: &str) -> CommsResult {
    let content = match target {
        GatewayTrustTarget::Machine => {
            format!(
                "Trusted remote machine {device}: every device it vouches for is now reachable."
            )
        }
        GatewayTrustTarget::Principal => {
            format!("Trusted remote gateway principal {device}.")
        }
        GatewayTrustTarget::Device => {
            format!("Trusted remote gateway device {device}.")
        }
    };
    CommsResult::ok(content)
}

#[must_use]
pub fn format_gateway_untrust_result(target: GatewayTrustTarget, device: &str) -> CommsResult {
    let content = match target {
        GatewayTrustTarget::Machine => {
            format!(
                "Untrusted remote machine {device}: no device is reachable through it any more."
            )
        }
        GatewayTrustTarget::Principal => {
            format!("Untrusted remote gateway principal {device}.")
        }
        GatewayTrustTarget::Device => {
            format!("Untrusted remote gateway device {device}.")
        }
    };
    CommsResult::ok(content)
}

/// Formats `gateway_list_trusted` from pre-named lists of `idWithNames(id, namer)` entries and
/// verified members `(device_with_names, issuer_name)`.
#[must_use]
pub fn format_gateway_list_trusted_parts(
    devices: &[String],
    principals: &[String],
    machines: &[String],
    principal_members: &[(String, String)],
    machine_members: &[(String, String)],
) -> CommsResult {
    let mut sections: Vec<String> = Vec::new();
    let mut push_section = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            let indented: Vec<String> = lines.into_iter().map(|line| format!("  {line}")).collect();
            sections.push(format!("{title}:\n{}", indented.join("\n")));
        }
    };

    push_section("Trusted remote gateway devices", devices.to_vec());
    push_section("Trusted remote gateway principals", principals.to_vec());
    push_section("Trusted remote machines", machines.to_vec());
    push_section(
        "Devices trusted through a principal",
        principal_members
            .iter()
            .map(|(entry, issuer)| format!("{entry} (vouched for by {issuer})"))
            .collect(),
    );
    push_section(
        "Devices trusted through a machine",
        machine_members
            .iter()
            .map(|(entry, issuer)| format!("{entry} (runs on {issuer})"))
            .collect(),
    );

    if sections.is_empty() {
        CommsResult::ok("No remote gateway devices, principals or machines are trusted.")
    } else {
        CommsResult::ok(sections.join("\n"))
    }
}

/// Renders `gateway_list_trusted` using a caller-supplied `namer`.
pub fn format_gateway_list_trusted_with_namer<F>(
    devices: &[String],
    principals: &[String],
    machines: &[String],
    members: &[VerifiedMember],
    namer: F,
) -> CommsResult
where
    F: Fn(&str, &NameOptions) -> String,
{
    let beside = NameOptions {
        self_name: None,
        beside_full_id: true,
    };
    let plain = NameOptions::default();
    let entry = |id: &str| crate::naming::id_with_names(id, &namer(id, &beside));

    let dev_entries: Vec<String> = devices.iter().map(|id| entry(id)).collect();
    let pri_entries: Vec<String> = principals.iter().map(|id| entry(id)).collect();
    let mac_entries: Vec<String> = machines.iter().map(|id| entry(id)).collect();
    let mut pri_members = Vec::new();
    let mut mac_members = Vec::new();
    for m in members {
        let pair = (entry(&m.device), namer(&m.issuer, &plain));
        match m.kind {
            crate::gateway_trust::GroupKind::Principal => pri_members.push(pair),
            crate::gateway_trust::GroupKind::Machine => mac_members.push(pair),
        }
    }
    format_gateway_list_trusted_parts(
        &dev_entries,
        &pri_entries,
        &mac_entries,
        &pri_members,
        &mac_members,
    )
}

// ─── Connection Code Tool Formatters ─────────────────────────────────────────

/// CLI command a human runs to redeem an unsigned or unpinned connection code.
pub const GATEWAY_REDEEM_COMMAND: &str = "agent-comms gateway redeem";

#[must_use]
pub fn connection_codes_unavailable() -> CommsResult {
    CommsResult::err("Connection codes are not available on this store.")
}

#[must_use]
pub fn format_redeem_refusal(reason: &str) -> CommsResult {
    CommsResult::err(format!(
        "{reason} Redeem it yourself, in a terminal, with `{GATEWAY_REDEEM_COMMAND}`, which shows the device it vouches for and asks you to confirm."
    ))
}

/// Formats `gateway_generate_connection_code` success text with exact camelCase JSON line.
///
/// # Errors
///
/// Propagates JSON serialisation errors if serialising `code` fails.
pub fn format_generate_connection_code_result(code: &ConnectionCode) -> Result<String, String> {
    let signed_note = if code.signature.is_some() {
        " (PGP-signed)"
    } else {
        " (unsigned)"
    };
    let json = serde_json::to_string(code).map_err(|e| e.to_string())?;
    Ok(format!(
        "Connection code generated{signed_note}, valid until {}. Share it with the counterpart out of band; it can be redeemed once, and the counterpart redeems it by running `{GATEWAY_REDEEM_COMMAND}` in a terminal (an agent's tool refuses an unsigned code and a signed one it was not given a key or fingerprint for):\n{json}",
        code.expires_at
    ))
}

#[must_use]
pub fn format_pgp_fetch_error(fingerprint: &str, message: &str) -> CommsResult {
    CommsResult::err(format!(
        "Failed to fetch PGP public key for fingerprint {fingerprint}: {message}"
    ))
}

#[must_use]
pub fn format_redeem_connection_code_result(result: &RedeemConnectionCodeResult) -> String {
    let fp = result.fingerprint.as_deref().unwrap_or("unknown");
    format!(
        "Trusted remote gateway device {} via connection code (signature verified, signing key fingerprint {fp}).",
        result.device_id
    )
}

#[cfg(test)]
mod tests {
    use agent_comms_types::TransientSendFailure;

    use super::*;

    #[test]
    fn utf16_padding_and_slicing_match_js() {
        // Surrogate pair '😀' counts as 2 UTF-16 code units.
        assert_eq!(utf16_len("😀"), 2);
        assert_eq!(utf16_pad_end("😀", 4), "😀  ");
        assert_eq!(utf16_pad_end("public", ROOM_TYPE_COLUMN_WIDTH), "public ");
        assert_eq!(
            utf16_slice(
                "2026-02-02T12:34:56.789Z",
                ISO_TIME_START_INDEX,
                ISO_TIME_END_INDEX
            ),
            "12:34:56"
        );
    }

    #[test]
    fn stalled_ledger_lines_cap_at_eight() {
        let logs: Vec<StalledLedgerLog> = (0..10)
            .map(|i| StalledLedgerLog {
                log: format!("log-{i}"),
                local_head: i,
                announced_head: i + 2,
                rounds: 3,
            })
            .collect();
        let lines = format_stalled_ledger_lines(&logs);
        assert_eq!(lines.len(), 9);
        assert!(lines[0].contains("Account ledger log log-0 is behind: this machine holds up to entry 0, a peer announces 2, and 3 rounds have passed"));
        assert_eq!(lines[8], "Account ledger: 2 more logs are behind");
    }

    #[test]
    fn listener_formatting_and_policy_validation_match_ts() {
        assert_eq!(validate_listener_policy(None), Ok("full"));
        assert_eq!(validate_listener_policy(Some("gateway")), Ok("gateway"));
        let bad = validate_listener_policy(Some("bogus")).expect_err("must reject");
        assert_eq!(
            bad,
            CommsResult::err(
                "Invalid policy \"bogus\". Must be one of: full, observe, rooms-only, gateway"
            )
        );

        assert_eq!(
            format_mesh_listen_result("l-1", "127.0.0.1", None, "full"),
            "Listener added: l-1 on 127.0.0.1auto with policy full."
        );
        assert_eq!(
            format_mesh_listen_result("l-2", "0.0.0.0", Some(19880.0), "gateway"),
            "Listener added: l-2 on 0.0.0.019880 with policy gateway."
        );
        let listed = format_mesh_listeners_result(&[ListenerInfoInput {
            id: "l-0".to_owned(),
            host: "127.0.0.1".to_owned(),
            port: 19876.0,
            policy: "full".to_owned(),
            is_default: true,
        }]);
        assert_eq!(
            listed.content,
            "Listeners:\n  ID      Host             Port   Policy      \n  l-0  127.0.0.1       19876  full        (default)"
        );
    }

    #[test]
    fn send_room_distinguishes_refused_from_queued() {
        let ok = format_send_room_result(
            "general",
            "msg-1",
            &[MemberDelivery {
                member: "bob".to_owned(),
                delivery: MessageDelivery::Delivered,
            }],
        );
        assert_eq!(ok, CommsResult::ok("Sent to general: msg-1"));

        let queued = format_send_room_result(
            "general",
            "msg-2",
            &[MemberDelivery {
                member: "bob".to_owned(),
                delivery: MessageDelivery::Queued {
                    reason: TransientSendFailure::NotConnected,
                },
            }],
        );
        assert!(!queued.is_error);
        assert_eq!(
            queued.content,
            "Sent to general: msg-2. Not delivered to every member: queued for bob (not_connected), not yet delivered."
        );

        let refused = format_send_room_result(
            "general",
            "msg-3",
            &[MemberDelivery {
                member: "carol".to_owned(),
                delivery: MessageDelivery::Refused {
                    code: "NO_GRANT".to_owned(),
                },
            }],
        );
        assert!(refused.is_error);
        assert_eq!(
            refused.content,
            "Sent to general: msg-3. Not delivered to every member: refused by carol (NO_GRANT)."
        );
    }

    #[test]
    fn gateway_untrust_allows_existing_legacy_non_hex_entries() {
        let dev = "legacy-entry".to_owned();
        assert_eq!(
            validate_gateway_untrust_input("LEGACY-ENTRY", None, None, &[dev]),
            Ok(GatewayTrustTarget::Device)
        );
        let err = validate_gateway_untrust_input("not-hex", None, None, &[]).expect_err("reject");
        assert!(err.is_error);
        assert!(err.content.contains("is not a device-id"));
    }

    #[test]
    fn connection_code_and_trace_format_preserve_contracts() {
        let code = ConnectionCode {
            code: "abc".to_owned(),
            expires_at: "2026-02-02T01:00:00.000Z".to_owned(),
            device_id: "aa".repeat(32),
            signature: None,
        };
        let rendered = format_generate_connection_code_result(&code).expect("format");
        let last_line = rendered.lines().last().expect("json line");
        let parsed: serde_json::Value = serde_json::from_str(last_line).expect("valid json");
        assert_eq!(parsed["expiresAt"], "2026-02-02T01:00:00.000Z");
        assert_eq!(parsed["deviceId"], "aa".repeat(32));
        assert!(parsed.get("signature").is_none());

        let trace_err = format_mesh_trace_result(
            "dev1",
            &MeshTraceResultInput {
                rtt_ms: 0.0,
                local: MeshTraceSideInput {
                    relayed: false,
                    hub_address: None,
                },
                remote: None,
                outcome: MeshTraceOutcomeInput {
                    result: "error".to_owned(),
                    code: Some("not_connected".to_owned()),
                    message: Some("no session".to_owned()),
                },
            },
        )
        .expect_err("trace error");
        assert_eq!(trace_err, "not_connected: no session");
    }
}
