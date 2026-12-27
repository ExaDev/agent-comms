//! Pure frontend dashboard helpers: boot logic, slash-command parser, messages, project tree, and deep links.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};

use serde::{Deserialize, Serialize};

use agent_comms_types::{
    AgentStatus, DeliveryEvent, MessageDelivery, RoomMessage, TransientSendFailure,
};

use crate::ordering::compare_display_names;

/// Prefix marking auto-created project rooms in their descriptions.
pub const PROJECT_ROOM_PREFIX: &str = "Project room for ";

/// Host and protocol tuple representing `window.location`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BrowserLocation {
    pub host: String,
    pub protocol: String,
}

/// Returns whether the stored `hasConnectedBefore` flag indicates a returning user.
#[must_use]
pub fn has_connected_before(flag: Option<&str>) -> bool {
    flag == Some("true")
}

fn strip_port(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(host);
    }
    match host.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

fn is_private_lan_v4(v4: Ipv4Addr) -> bool {
    v4.is_private() || v4.is_loopback()
}

/// Returns whether the dashboard URL indicates it is served directly by a local/LAN bridge.
#[must_use]
pub fn is_served_by_bridge(loc: &BrowserLocation) -> bool {
    let _ = &loc.protocol;
    let hostname = strip_port(&loc.host);
    if hostname.eq_ignore_ascii_case("localhost") || hostname.ends_with(".local") {
        return true;
    }
    match hostname.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => is_private_lan_v4(v4),
        Ok(IpAddr::V6(v6)) => v6.is_loopback(),
        Err(_) => false,
    }
}

/// Returns whether the dashboard should connect immediately on mount.
#[must_use]
pub fn should_auto_connect(loc: &BrowserLocation, connected_flag: Option<&str>) -> bool {
    is_served_by_bridge(loc) || has_connected_before(connected_flag)
}

/// Action dispatched over WebSocket by the dashboard input bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DashboardAction {
    Send {
        target: String,
        content: String,
    },
    Dm {
        target: String,
        content: String,
    },
    JoinRoom {
        room: String,
    },
    LeaveRoom {
        room: String,
    },
    CreateRoom {
        name: String,
        #[serde(rename = "type")]
        r#type: String,
    },
    DestroyRoom {
        room: String,
    },
    ListRooms,
    ListAgents,
    RenameAgent {
        agent: String,
        name: String,
    },
}

/// Local informational or error banner rendered inside the chat view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LocalFeedback {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

/// Parsed result of dashboard text box submission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParsedInput {
    Ignored,
    Action { action: DashboardAction },
    Local { result: LocalFeedback },
}

/// Local room-navigation interception performed by [`route_parsed_input`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocalRoute {
    JoinRoom { room: String },
    LeaveRoom,
}

fn local_feedback(kind: &str, text: impl Into<String>) -> ParsedInput {
    ParsedInput::Local {
        result: LocalFeedback {
            kind: kind.to_owned(),
            text: text.into(),
        },
    }
}

/// Parses dashboard chat input (plain messages or `/commands`) into an action, local message, or ignored empty input.
#[must_use]
pub fn parse_input(raw: &str, current_room: Option<&str>, dm_target: Option<&str>) -> ParsedInput {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedInput::Ignored;
    }
    if let Some(cmd_body) = trimmed.strip_prefix('/') {
        let mut parts = cmd_body.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        return match cmd {
            "join" => match parts.next() {
                Some(room) => ParsedInput::Action {
                    action: DashboardAction::JoinRoom {
                        room: room.to_owned(),
                    },
                },
                None => local_feedback("error", "Usage: /join <room>"),
            },
            "leave" => {
                let target = parts.next().or(current_room);
                match target {
                    Some(room) => ParsedInput::Action {
                        action: DashboardAction::LeaveRoom {
                            room: room.to_owned(),
                        },
                    },
                    None => local_feedback("error", "Usage: /leave [room]"),
                }
            }
            "rooms" => ParsedInput::Action {
                action: DashboardAction::ListRooms,
            },
            "agents" => ParsedInput::Action {
                action: DashboardAction::ListAgents,
            },
            "dm" => {
                let after_cmd = cmd_body["dm".len()..].trim_start();
                let mut words = after_cmd.splitn(2, char::is_whitespace);
                let target = words.next().unwrap_or("");
                let content = words.next().unwrap_or("").trim_start();
                if target.is_empty() || content.is_empty() {
                    local_feedback("error", "Usage: /dm <agent> <message>")
                } else {
                    ParsedInput::Action {
                        action: DashboardAction::Dm {
                            target: target.to_owned(),
                            content: content.to_owned(),
                        },
                    }
                }
            }
            "create" => match parts.next() {
                Some(name) => ParsedInput::Action {
                    action: DashboardAction::CreateRoom {
                        name: name.to_owned(),
                        r#type: "public".to_owned(),
                    },
                },
                None => local_feedback("error", "Usage: /create <name>"),
            },
            "destroy" => match parts.next() {
                Some(room) => ParsedInput::Action {
                    action: DashboardAction::DestroyRoom {
                        room: room.to_owned(),
                    },
                },
                None => local_feedback("error", "Usage: /destroy <room>"),
            },
            "rename" => {
                let after_cmd = cmd_body["rename".len()..].trim_start();
                let mut words = after_cmd.splitn(2, char::is_whitespace);
                let agent = words.next().unwrap_or("");
                let name = words.next().unwrap_or("").trim_start();
                if agent.is_empty() || name.is_empty() {
                    local_feedback("error", "Usage: /rename <agent> <new-name>")
                } else {
                    ParsedInput::Action {
                        action: DashboardAction::RenameAgent {
                            agent: agent.to_owned(),
                            name: name.to_owned(),
                        },
                    }
                }
            }
            "help" => local_feedback(
                "help",
                "Commands: /join, /leave, /rooms, /agents, /dm, /create, /destroy, /rename, /help",
            ),
            other => local_feedback("unknown", format!("Unknown command: /{other}")),
        };
    }

    if let Some(room) = current_room {
        return ParsedInput::Action {
            action: DashboardAction::Send {
                target: room.to_owned(),
                content: trimmed.to_owned(),
            },
        };
    }
    if let Some(target) = dm_target {
        return ParsedInput::Action {
            action: DashboardAction::Dm {
                target: target.to_owned(),
                content: trimmed.to_owned(),
            },
        };
    }
    local_feedback("error", "Join a room or select an agent first")
}

/// Returns the local UI state route (if any) triggered alongside sending an action.
#[must_use]
pub fn route_parsed_input(parsed: &ParsedInput) -> Option<LocalRoute> {
    match parsed {
        ParsedInput::Action {
            action: DashboardAction::JoinRoom { room },
        } => Some(LocalRoute::JoinRoom { room: room.clone() }),
        ParsedInput::Action {
            action: DashboardAction::LeaveRoom { .. },
        } => Some(LocalRoute::LeaveRoom),
        _ => None,
    }
}

/// Extracts `HH:MM:SS` from an ISO 8601 timestamp string.
#[must_use]
pub fn format_time(timestamp: &str) -> String {
    timestamp.get(11..19).unwrap_or(timestamp).to_owned()
}

/// Timeline item displayed in the web dashboard message list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DisplayMessage {
    Chat {
        sender: String,
        content: String,
        timestamp: String,
    },
    Dm {
        sender: String,
        content: String,
        timestamp: String,
    },
    System {
        text: String,
    },
    Status {
        text: String,
    },
}

/// Converts a historical [`RoomMessage`] into a [`DisplayMessage`].
#[must_use]
pub fn room_message_to_display(message: &RoomMessage) -> DisplayMessage {
    DisplayMessage::Chat {
        sender: message.from.clone(),
        content: message.content.clone(),
        timestamp: message.timestamp.clone(),
    }
}

fn status_word(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Active => "active",
        AgentStatus::Idle => "idle",
        AgentStatus::Busy => "busy",
        AgentStatus::Offline => "offline",
    }
}

fn transient_word(reason: TransientSendFailure) -> &'static str {
    match reason {
        TransientSendFailure::Timeout => "timeout",
        TransientSendFailure::NotConnected => "not_connected",
        TransientSendFailure::ConnectionLost => "connection_lost",
    }
}

/// Converts an inbound [`DeliveryEvent`] into a dashboard [`DisplayMessage`], filtering out unrelated rooms.
#[must_use]
pub fn delivery_event_to_message(
    event: &DeliveryEvent,
    current_room: Option<&str>,
) -> Option<DisplayMessage> {
    match event {
        DeliveryEvent::RoomMessage { message } => {
            (current_room == Some(message.room.as_str())).then(|| room_message_to_display(message))
        }
        DeliveryEvent::Dm { message } => Some(DisplayMessage::Dm {
            sender: message.from.clone(),
            content: message.content.clone(),
            timestamp: message.timestamp.clone(),
        }),
        DeliveryEvent::MemberJoined { room, agent, .. } => Some(DisplayMessage::System {
            text: format!("{agent} joined {room}"),
        }),
        DeliveryEvent::MemberLeft { room, agent, .. } => Some(DisplayMessage::System {
            text: format!("{agent} left {room}"),
        }),
        DeliveryEvent::MemberStatus {
            room,
            agent,
            status,
            ..
        } => Some(DisplayMessage::Status {
            text: format!("{agent} is now {} in {room}", status_word(*status)),
        }),
        DeliveryEvent::DeliveryStatus {
            message_id,
            agent,
            delivery,
            ..
        } => {
            let text = match delivery {
                MessageDelivery::Delivered => format!("Message {message_id} delivered to {agent}"),
                MessageDelivery::Read => format!("Message {message_id} read by {agent}"),
                MessageDelivery::Queued { reason } => format!(
                    "Message {message_id} queued for {agent} ({}), not yet delivered",
                    transient_word(*reason)
                ),
                MessageDelivery::Refused { code } => {
                    format!("Message {message_id} refused by {agent} ({code})")
                }
                MessageDelivery::Dropped => format!("Message {message_id} dropped for {agent}"),
                MessageDelivery::Expired => format!("Message {message_id} expired for {agent}"),
            };
            Some(DisplayMessage::Status { text })
        }
        DeliveryEvent::RoomMembers { room, members, .. } => {
            if current_room != Some(room.as_str()) {
                return None;
            }
            let summary: Vec<String> = members
                .iter()
                .map(|m| format!("{} ({})", m.name, status_word(m.status)))
                .collect();
            Some(DisplayMessage::System {
                text: format!("Members: {}", summary.join(", ")),
            })
        }
        DeliveryEvent::RoomInvite {
            room,
            room_description,
            from_name,
            ..
        } => {
            let text = if room_description.is_empty() {
                format!("{from_name} invited you to \"{room}\"")
            } else {
                format!("{from_name} invited you to \"{room}\" — {room_description}")
            };
            Some(DisplayMessage::System { text })
        }
        DeliveryEvent::InviteDeclined {
            room,
            agent_name,
            reason,
            ..
        } => Some(DisplayMessage::System {
            text: format!("{agent_name} declined invite to {room}: \"{reason}\""),
        }),
        DeliveryEvent::NameChanged {
            old_name, new_name, ..
        } => Some(DisplayMessage::System {
            text: format!("{old_name} is now known as {new_name}"),
        }),
        DeliveryEvent::ConnectionRequest {
            connection_id,
            peer_id,
            name,
            ..
        } => Some(DisplayMessage::System {
            text: format!("Connection request {connection_id} from {name} ({peer_id})"),
        }),
        DeliveryEvent::RoomJoinRequest { room, requester_id } => Some(DisplayMessage::System {
            text: format!("{requester_id} requested to join {room}"),
        }),
        DeliveryEvent::CapabilityRequest {
            request_id,
            capability,
            requester_device,
            ..
        } => Some(DisplayMessage::System {
            text: format!(
                "Capability request {request_id} for {capability} from {requester_device}"
            ),
        }),
    }
}

/// Agent input entry accepted by [`build_project_tree`] (partial fields default cleanly).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTreeAgentInput {
    pub id: String,
    pub cwd: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

/// Room input entry accepted by [`build_project_tree`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTreeRoomInput {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub r#type: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub members: Option<Vec<String>>,
    #[serde(default)]
    pub invited: Option<Vec<String>>,
}

/// Output room metadata placed in [`ProjectTree::manual_rooms`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualRoom {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub owner: String,
    pub created_at: String,
    pub description: String,
    pub members: Vec<String>,
    pub invited: Vec<String>,
}

/// Tree node representing either a directory (optionally backed by a project room) or an agent leaf.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TreeNode {
    Directory {
        name: String,
        path: String,
        #[serde(rename = "roomId", skip_serializing_if = "Option::is_none")]
        room_id: Option<String>,
        children: Vec<TreeNode>,
    },
    Agent {
        #[serde(rename = "agentId")]
        agent_id: String,
        name: String,
        status: String,
        cwd: String,
    },
}

/// Top-level result returned by [`build_project_tree`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTree {
    pub roots: Vec<TreeNode>,
    pub manual_rooms: Vec<ManualRoom>,
}

#[derive(Default)]
struct DirBuilder {
    name: String,
    path: String,
    room_id: Option<String>,
    dirs: HashMap<String, DirBuilder>,
    agents: Vec<TreeNode>,
}

fn cmp_display(a: &str, b: &str) -> Ordering {
    match compare_display_names(a, b) {
        -1 => Ordering::Less,
        1 => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

impl DirBuilder {
    fn ensure_path(&mut self, full_path: &str) -> &mut Self {
        let trimmed = full_path.trim_end_matches('/');
        if trimmed.is_empty() {
            return self;
        }
        let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
        let mut current = self;
        let mut acc = String::new();
        for seg in segments {
            acc.push('/');
            acc.push_str(seg);
            current = current.dirs.entry(seg.to_owned()).or_insert_with(|| Self {
                name: seg.to_owned(),
                path: acc.clone(),
                ..Self::default()
            });
        }
        current
    }

    fn trim_roots(self) -> Vec<Self> {
        let mut dirs: Vec<Self> = self.dirs.into_values().collect();
        loop {
            if dirs.len() == 1
                && dirs[0].agents.is_empty()
                && dirs[0].room_id.is_none()
                && dirs[0].dirs.len() == 1
            {
                let only = dirs.pop().expect("len == 1");
                dirs = only.dirs.into_values().collect();
            } else {
                break;
            }
        }
        dirs
    }

    fn into_node(self) -> TreeNode {
        let mut child_dirs: Vec<Self> = self.dirs.into_values().collect();
        child_dirs.sort_by(|a, b| cmp_display(&a.name, &b.name));
        let mut agents = self.agents;
        agents.sort_by(|a, b| match (a, b) {
            (TreeNode::Agent { name: na, .. }, TreeNode::Agent { name: nb, .. }) => {
                cmp_display(na, nb)
            }
            _ => Ordering::Equal,
        });
        let mut children: Vec<TreeNode> = child_dirs.into_iter().map(Self::into_node).collect();
        children.extend(agents);
        TreeNode::Directory {
            name: self.name,
            path: self.path,
            room_id: self.room_id,
            children,
        }
    }
}

/// Organises live agents and project rooms into a trimmed filesystem tree plus separate manual rooms.
#[must_use]
pub fn build_project_tree(
    agents: &[ProjectTreeAgentInput],
    rooms: &[ProjectTreeRoomInput],
) -> ProjectTree {
    let mut root_trie = DirBuilder::default();
    let mut manual_rooms = Vec::new();

    for room in rooms {
        let desc = room.description.as_deref().unwrap_or("");
        if let Some(proj_path) = desc.strip_prefix(PROJECT_ROOM_PREFIX) {
            let dir = root_trie.ensure_path(proj_path);
            dir.room_id = Some(room.id.clone());
        } else {
            manual_rooms.push(ManualRoom {
                id: room.id.clone(),
                name: room.name.clone().unwrap_or_else(|| room.id.clone()),
                r#type: room.r#type.clone().unwrap_or_else(|| "public".to_owned()),
                owner: room.owner.clone().unwrap_or_else(|| "a1".to_owned()),
                created_at: room.created_at.clone().unwrap_or_default(),
                description: desc.to_owned(),
                members: room.members.clone().unwrap_or_default(),
                invited: room.invited.clone().unwrap_or_default(),
            });
        }
    }

    for agent in agents {
        let dir = root_trie.ensure_path(&agent.cwd);
        dir.agents.push(TreeNode::Agent {
            agent_id: agent.id.clone(),
            name: agent
                .name
                .clone()
                .unwrap_or_else(|| format!("agent-{}", agent.id)),
            status: agent.status.clone().unwrap_or_else(|| "active".to_owned()),
            cwd: agent.cwd.clone(),
        });
    }

    let mut trimmed = root_trie.trim_roots();
    trimmed.sort_by(|a, b| cmp_display(&a.name, &b.name));
    let roots = trimmed.into_iter().map(DirBuilder::into_node).collect();

    ProjectTree {
        roots,
        manual_rooms,
    }
}

/// Deep link parsed from `window.location.search`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeepLink {
    Room {
        #[serde(rename = "roomId")]
        room_id: String,
    },
    Dm {
        #[serde(rename = "agentId")]
        agent_id: String,
    },
    Cwd {
        path: String,
    },
}

/// Resolved target produced by [`resolve_parsed_deep_link`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedDeepLink {
    pub kind: String,
    pub target_id: String,
}

/// Minimal room record required to validate `room` or `cwd` deep links.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DeepLinkRoom {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

/// Current selection synchronised back into the browser query string.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UrlSyncState {
    #[serde(default)]
    pub current_room: Option<String>,
    #[serde(default)]
    pub dm_target: Option<String>,
}

fn percent_decode(raw: &str) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let raw_bytes = raw.as_bytes();
    let mut i = 0;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'+' {
            bytes.push(b' ');
            i += 1;
        } else if raw_bytes[i] == b'%'
            && i + 2 < raw_bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(raw_bytes[i + 1]), hex_val(raw_bytes[i + 2]))
        {
            bytes.push((hi << 4) | lo);
            i += 3;
        } else {
            bytes.push(raw_bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

/// Parses a URL search string (`?room=...`, `?dm=...`, or `?cwd=...`) using priority `room > dm > cwd`.
#[must_use]
pub fn parse_deep_link(search: &str) -> Option<DeepLink> {
    let query = search.strip_prefix('?').unwrap_or(search);
    if query.is_empty() {
        return None;
    }
    let mut params: HashMap<String, String> = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        params
            .entry(percent_decode(k))
            .or_insert_with(|| percent_decode(v));
    }
    if let Some(room_id) = params.get("room").filter(|s| !s.is_empty()) {
        return Some(DeepLink::Room {
            room_id: room_id.clone(),
        });
    }
    if let Some(agent_id) = params.get("dm").filter(|s| !s.is_empty()) {
        return Some(DeepLink::Dm {
            agent_id: agent_id.clone(),
        });
    }
    if let Some(path) = params.get("cwd").filter(|s| !s.is_empty()) {
        return Some(DeepLink::Cwd { path: path.clone() });
    }
    None
}

/// Resolves a deep-link query string against available rooms.
#[must_use]
pub fn resolve_parsed_deep_link(search: &str, rooms: &[DeepLinkRoom]) -> Option<ResolvedDeepLink> {
    match parse_deep_link(search)? {
        DeepLink::Room { room_id } => {
            rooms
                .iter()
                .any(|r| r.id == room_id)
                .then_some(ResolvedDeepLink {
                    kind: "room".to_owned(),
                    target_id: room_id,
                })
        }
        DeepLink::Dm { agent_id } => Some(ResolvedDeepLink {
            kind: "dm".to_owned(),
            target_id: agent_id,
        }),
        DeepLink::Cwd { path } => {
            let expected_desc = format!("{PROJECT_ROOM_PREFIX}{path}");
            rooms
                .iter()
                .find(|r| r.description.as_deref() == Some(expected_desc.as_str()))
                .map(|r| ResolvedDeepLink {
                    kind: "room".to_owned(),
                    target_id: r.id.clone(),
                })
        }
    }
}

/// Builds the browser URL path (`/?room=...`, `/?dm=...`, or `/`) corresponding to `state`.
#[must_use]
pub fn sync_url(state: &UrlSyncState) -> String {
    if let Some(room) = state.current_room.as_deref().filter(|s| !s.is_empty()) {
        return format!("/?room={}", percent_encode(room));
    }
    if let Some(dm) = state.dm_target.as_deref().filter(|s| !s.is_empty()) {
        return format!("/?dm={}", percent_encode(dm));
    }
    "/".to_owned()
}
