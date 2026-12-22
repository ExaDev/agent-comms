//! Shared user-facing chat controller backing the web server and interactive UIs (`#543`, `#523`).

use std::fmt;
use std::io::Write as _;
use std::sync::{Arc, Mutex as StdMutex};

use agent_comms_core::agent_registry::{AgentUpdatePatch, RegisterAgentInput};
use agent_comms_core::bridge::plan_project_room;
use agent_comms_core::bridge_pure::format_delivery_event;
use agent_comms_core::host::{Host as _, PathStyle};
use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_core::mesh_graph::MeshGraph;
use agent_comms_core::mesh_store_shared::{HUB_URL_ENV_VAR, resolve_hub_url};
use agent_comms_core::naming::DisplayNameParts;
use agent_comms_core::tool::CommsContext;
use agent_comms_core::tool_format::CommsResult;
use agent_comms_core::web_events::{ActionResult, ParsedWebAction, parse_web_action};
use agent_comms_types::{
    AgentIdentity, CommsAction, CommsError, DeliveryEvent, Room, RoomMessage, RoomType, Visibility,
};
use serde_json::{Map, Value};
use tokio::sync::OnceCell;

use crate::bridge_mesh::{
    BridgeFirstContactPort, BridgeHubUrl, BridgeMesh, BridgeMeshOptions, create_bridge_mesh,
    format_mesh_error_line,
};
use crate::cc_peer::{
    DefaultCcPeerFrontHandle, DefaultCcPeerFrontOptions, wire_default_cc_peer_front,
};
use crate::mesh::{FIRST_CONTACT_PORT, NativeMeshCallbacks, NativeMeshNode};
use crate::std_host::StdHost;
use crate::version_check::{VersionDriftChecker, VersionFetcher};

/// Callback invoked for every delivery event received on the controller's agent/store.
pub type ChatMessageCallback = Arc<dyn Fn(&DeliveryEvent) + Send + Sync>;

/// Callback invoked for mesh operational errors when at least one UI listener is attached.
pub type ChatErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Custom stderr sink used when no error listener is attached (primarily for unit/integration tests).
pub type StderrWriter = Arc<dyn Fn(&str) + Send + Sync>;

/// Startup configuration for a standalone [`ChatController::init`] instance.
///
/// [`Self::default`] keeps `hub_url`, `first_contact_port`, `enable_gossip_interval`,
/// `enable_version_check`, and `wire_default_cc_peer_front` disabled so tests remain hermetic;
/// CLI entrypoints use [`Self::for_cli`].
#[derive(Clone, Default)]
pub struct ChatControllerOptions {
    pub user_name: String,
    pub cwd: Option<String>,
    pub data_dir: Option<String>,
    pub coordinator_port: Option<u16>,
    pub hub_url: Option<String>,
    pub first_contact_port: Option<u16>,
    pub presence_stale_after_ms: Option<f64>,
    pub enable_gossip_interval: bool,
    pub presence_readvertise_interval_ms: Option<u64>,
    pub enable_version_check: bool,
    pub version_fetcher: Option<VersionFetcher>,
    pub wire_default_cc_peer_front: bool,
    pub stderr_writer: Option<StderrWriter>,
}

impl fmt::Debug for ChatControllerOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatControllerOptions")
            .field("user_name", &self.user_name)
            .field("cwd", &self.cwd)
            .field("data_dir", &self.data_dir)
            .field("coordinator_port", &self.coordinator_port)
            .field("hub_url", &self.hub_url)
            .field("first_contact_port", &self.first_contact_port)
            .field("presence_stale_after_ms", &self.presence_stale_after_ms)
            .field("enable_gossip_interval", &self.enable_gossip_interval)
            .field(
                "presence_readvertise_interval_ms",
                &self.presence_readvertise_interval_ms,
            )
            .field("enable_version_check", &self.enable_version_check)
            .field("has_version_fetcher", &self.version_fetcher.is_some())
            .field(
                "wire_default_cc_peer_front",
                &self.wire_default_cc_peer_front,
            )
            .field("has_stderr_writer", &self.stderr_writer.is_some())
            .finish()
    }
}

impl ChatControllerOptions {
    /// Builds CLI production defaults mirroring `src/bridges/user/controller.ts`:
    /// resolves `AGENT_COMMS_HUB_URL`, enables UDP first-contact presence on [`FIRST_CONTACT_PORT`],
    /// enables periodic gossip, starts release version drift checks, and wires the coordinator's
    /// default `cc-peer` front.
    ///
    /// # Errors
    ///
    /// Returns an error if `AGENT_COMMS_HUB_URL` is invalid.
    pub fn for_cli(user_name: String) -> Result<Self, String> {
        let host = StdHost::new();
        let hub_url =
            resolve_hub_url(host.env_var(HUB_URL_ENV_VAR).as_deref()).map_err(|e| e.to_string())?;
        Ok(Self {
            user_name,
            cwd: None,
            data_dir: None,
            coordinator_port: None,
            hub_url: Some(hub_url),
            first_contact_port: Some(FIRST_CONTACT_PORT),
            presence_stale_after_ms: None,
            enable_gossip_interval: true,
            presence_readvertise_interval_ms: None,
            enable_version_check: true,
            version_fetcher: None,
            wire_default_cc_peer_front: true,
            stderr_writer: None,
        })
    }
}

struct ControllerInner {
    node: NativeMeshNode,
    ctx: CommsContext,
    owned_bridge: Option<BridgeMesh>,
    front_handle: StdMutex<Option<DefaultCcPeerFrontHandle>>,
    current_room: StdMutex<Option<String>>,
    message_listeners: Arc<StdMutex<Vec<(u64, ChatMessageCallback)>>>,
    error_listeners: Arc<StdMutex<Vec<(u64, ChatErrorCallback)>>>,
    next_listener_id: StdMutex<u64>,
    delivery_listener_token: StdMutex<Option<u64>>,
    shutdown_once: OnceCell<()>,
}

/// Shared UI controller wrapping [`NativeMeshNode`] and [`CommsTool`].
#[derive(Clone)]
pub struct ChatController {
    inner: Arc<ControllerInner>,
}

impl std::fmt::Debug for ChatController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatController")
            .field("agent_id", &self.inner.ctx.agent_id)
            .finish_non_exhaustive()
    }
}

impl ChatController {
    /// Wraps an already-initialised [`NativeMeshNode`] and agent registration without owning its
    /// store or identity lock (used by existing bridges and tests sharing one peer).
    #[must_use]
    pub fn from_existing(node: NativeMeshNode, ctx: CommsContext) -> Self {
        let message_listeners: Arc<StdMutex<Vec<(u64, ChatMessageCallback)>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let error_listeners: Arc<StdMutex<Vec<(u64, ChatErrorCallback)>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let listeners_for_cb = Arc::clone(&message_listeners);
        // An observer, not a delivery listener: the dashboard showing a message is not the agent
        // receiving it, so the peer's bridge must still find it unread in the queue.
        let token = node.add_delivery_observer(Arc::new(move |_agent_id, event| {
            let snapshot: Vec<ChatMessageCallback> = listeners_for_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|(_, cb)| Arc::clone(cb))
                .collect();
            for cb in snapshot {
                cb(event);
            }
        }));

        Self {
            inner: Arc::new(ControllerInner {
                node,
                ctx,
                owned_bridge: None,
                front_handle: StdMutex::new(None),
                current_room: StdMutex::new(None),
                message_listeners,
                error_listeners,
                next_listener_id: StdMutex::new(1),
                delivery_listener_token: StdMutex::new(Some(token)),
                shutdown_once: OnceCell::new(),
            }),
        }
    }

    /// Initialises a standalone persistent `"user"` mesh peer for the current directory and
    /// registers `<user_name> (user)` with `visibility: visible` and tag `"user"`.
    ///
    /// # Errors
    ///
    /// Fails if identity loading, mesh startup, agent registration, or project-room provisioning fails.
    pub async fn init(options: ChatControllerOptions) -> Result<Self, String> {
        let cwd = match options.cwd {
            Some(c) => c,
            None => std::env::current_dir()
                .map_err(|e| format!("failed to resolve current directory: {e}"))?
                .to_string_lossy()
                .into_owned(),
        };
        let slot = IdentitySlot {
            harness: "user".to_owned(),
            cwd: cwd.clone(),
            dir: None,
            data_dir: options.data_dir.clone(),
            agent_session_id: None,
            stream_id: None,
        };

        let message_listeners: Arc<StdMutex<Vec<(u64, ChatMessageCallback)>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let error_listeners: Arc<StdMutex<Vec<(u64, ChatErrorCallback)>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let listeners_for_cb = Arc::clone(&message_listeners);
        let errors_for_cb = Arc::clone(&error_listeners);
        let stderr_writer = options.stderr_writer;

        let callbacks = NativeMeshCallbacks {
            on_delivery: Some(Arc::new(move |_agent_id, event| {
                let snapshot: Vec<ChatMessageCallback> = listeners_for_cb
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .map(|(_, cb)| Arc::clone(cb))
                    .collect();
                for cb in snapshot {
                    cb(event);
                }
            })),
            on_error: Some(Arc::new(move |msg| {
                let snapshot: Vec<ChatErrorCallback> = errors_for_cb
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .map(|(_, cb)| Arc::clone(cb))
                    .collect();
                if snapshot.is_empty() {
                    let line = format_mesh_error_line(msg);
                    if let Some(ref writer) = stderr_writer {
                        writer(&line);
                    } else {
                        let _ = std::io::stderr().write_all(line.as_bytes());
                    }
                    return;
                }
                for cb in snapshot {
                    cb(msg);
                }
            })),
            ..NativeMeshCallbacks::default()
        };

        let hub_url = match options.hub_url {
            Some(url) => BridgeHubUrl::Custom(url),
            None => BridgeHubUrl::Disabled,
        };
        let first_contact_port = match options.first_contact_port {
            Some(port) => BridgeFirstContactPort::Port(port),
            None => BridgeFirstContactPort::Disabled,
        };
        let bridge = create_bridge_mesh(
            &slot,
            BridgeMeshOptions {
                coordinator_port: options.coordinator_port,
                hub_url,
                first_contact_port,
                enable_gossip_interval: options.enable_gossip_interval,
                presence_stale_after_ms: options.presence_stale_after_ms,
                presence_readvertise_interval_ms: options.presence_readvertise_interval_ms,
                enable_version_check: options.enable_version_check,
                version_fetcher: options.version_fetcher,
                current_version: None,
                callbacks,
            },
        )?;

        let front_handle = if options.wire_default_cc_peer_front {
            let mut front_opts = DefaultCcPeerFrontOptions::for_node(&bridge.node);
            front_opts.data_dir = slot.data_dir.clone();
            Some(wire_default_cc_peer_front(&bridge.node, front_opts))
        } else {
            None
        };

        if let Err(err) = bridge.node.init().await {
            if let Some(front) = front_handle {
                front.stop().await;
            }
            bridge.shutdown().await;
            return Err(err);
        }

        let pid = std::process::id();
        let default_name = format!("{} (user)", options.user_name);
        let agent_id = match bridge
            .node
            .register_agent(&RegisterAgentInput {
                name: default_name,
                harness: "user".to_owned(),
                cwd: cwd.clone(),
                pid: f64::from(pid),
                visibility: Visibility::Visible,
                tags: vec!["user".to_owned()],
            })
            .await
        {
            Ok(agent) => agent.id,
            Err(err) => {
                if let Some(front) = front_handle {
                    front.stop().await;
                }
                bridge.shutdown().await;
                return Err(err.to_string());
            }
        };

        let path_style = if cfg!(windows) {
            PathStyle::Windows
        } else {
            PathStyle::Posix
        };
        let room_plan = match plan_project_room(path_style, &agent_id, &cwd) {
            Ok(plan) => plan,
            Err(err) => {
                if let Some(front) = front_handle {
                    front.stop().await;
                }
                bridge.shutdown().await;
                return Err(err.to_string());
            }
        };
        let ensure_res = if let Some(existing) = bridge.node.get_room(&room_plan.room_id) {
            if existing.members.iter().any(|m| m == &agent_id) {
                Ok(())
            } else {
                bridge
                    .node
                    .join_room(&room_plan.room_id, &agent_id)
                    .await
                    .map(|_| ())
            }
        } else {
            bridge
                .node
                .create_room(
                    &room_plan.local_name,
                    RoomType::Public,
                    &agent_id,
                    &room_plan.description,
                )
                .await
                .map(|_| ())
        };
        if let Err(err) = ensure_res {
            if let Some(front) = front_handle {
                front.stop().await;
            }
            bridge.shutdown().await;
            return Err(err.to_string());
        }

        let node = bridge.node.clone();
        let ctx = CommsContext {
            agent_id,
            harness: "user".to_owned(),
            cwd,
            pid,
        };
        Ok(Self {
            inner: Arc::new(ControllerInner {
                node,
                ctx,
                owned_bridge: Some(bridge),
                front_handle: StdMutex::new(front_handle),
                current_room: StdMutex::new(None),
                message_listeners,
                error_listeners,
                next_listener_id: StdMutex::new(1),
                delivery_listener_token: StdMutex::new(None),
                shutdown_once: OnceCell::new(),
            }),
        })
    }

    /// Returns the underlying [`NativeMeshNode`].
    #[must_use]
    pub fn mesh_node(&self) -> &NativeMeshNode {
        &self.inner.node
    }

    /// Returns this controller's registered agent ID.
    #[must_use]
    pub fn agent_id(&self) -> &str {
        &self.inner.ctx.agent_id
    }

    /// Returns the background [`VersionDriftChecker`] when enabled on an owned bridge.
    #[must_use]
    pub fn version_checker(&self) -> Option<&Arc<VersionDriftChecker>> {
        self.inner
            .owned_bridge
            .as_ref()
            .and_then(|bridge| bridge.version_checker.as_ref())
    }

    /// Returns the currently selected room ID or name, if any.
    #[must_use]
    pub fn active_room(&self) -> Option<String> {
        self.inner
            .current_room
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Subscribes to inbound [`DeliveryEvent`] messages forwarded by this controller.
    pub fn add_message_listener(&self, cb: ChatMessageCallback) -> u64 {
        let mut next = self
            .inner
            .next_listener_id
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let id = *next;
        *next = next.saturating_add(1);
        self.inner
            .message_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, cb));
        id
    }

    /// Removes a previously registered message listener by ID.
    pub fn remove_message_listener(&self, id: u64) -> bool {
        let mut listeners = self
            .inner
            .message_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let before = listeners.len();
        listeners.retain(|(entry_id, _)| *entry_id != id);
        listeners.len() != before
    }

    /// Subscribes to mesh error notifications instead of writing them directly to stderr.
    pub fn add_error_listener(&self, cb: ChatErrorCallback) -> u64 {
        let mut next = self
            .inner
            .next_listener_id
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let id = *next;
        *next = next.saturating_add(1);
        self.inner
            .error_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, cb));
        id
    }

    /// Removes a previously registered error listener by ID.
    pub fn remove_error_listener(&self, id: u64) -> bool {
        let mut listeners = self
            .inner
            .error_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let before = listeners.len();
        listeners.retain(|(entry_id, _)| *entry_id != id);
        listeners.len() != before
    }

    /// Executes `list_agents` through `CommsTool`.
    pub async fn list_agents(&self) -> CommsResult {
        self.inner
            .node
            .execute_comms_action(&self.inner.ctx, CommsAction::ListAgents)
            .await
    }

    /// Executes `list_rooms` through `CommsTool`.
    pub async fn list_rooms(&self) -> CommsResult {
        self.inner
            .node
            .execute_comms_action(&self.inner.ctx, CommsAction::ListRooms)
            .await
    }

    /// Creates a room and sets `active_room` to `name`.
    pub async fn create_room(
        &self,
        name: &str,
        room_type: RoomType,
        description: Option<&str>,
    ) -> CommsResult {
        let res = self
            .inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::CreateRoom {
                    name: name.to_owned(),
                    r#type: room_type,
                    description: description.unwrap_or_default().to_owned(),
                },
            )
            .await;
        *self
            .inner
            .current_room
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(name.to_owned());
        res
    }

    /// Joins `room_id` and updates `active_room` to `room_id`.
    pub async fn join_room(&self, room_id: &str) -> CommsResult {
        let res = self
            .inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::JoinRoom {
                    room: room_id.to_owned(),
                },
            )
            .await;
        *self
            .inner
            .current_room
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(room_id.to_owned());
        res
    }

    /// Leaves `room_id` or the current active room, clearing `active_room` when matched.
    pub async fn leave_room(&self, room_id: Option<&str>) -> CommsResult {
        let target = room_id
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.active_room().filter(|s| !s.is_empty()));
        let Some(target) = target else {
            return CommsResult::err("No room to leave. Join a room first.");
        };
        let res = self
            .inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::LeaveRoom {
                    room: target.clone(),
                },
            )
            .await;
        let mut current = self
            .inner
            .current_room
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if current.as_deref() == Some(target.as_str()) {
            *current = None;
        }
        res
    }

    /// Sends a message to room `target`.
    pub async fn send(&self, target: &str, content: &str) -> CommsResult {
        self.inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::Send {
                    target: target.to_owned(),
                    content: content.to_owned(),
                    reply_to: None,
                    streaming_behavior: None,
                },
            )
            .await
    }

    /// Sends a message to `active_room`, returning an error when no active room is selected.
    pub async fn send_to_current_room(&self, content: &str) -> CommsResult {
        let Some(room) = self.active_room().filter(|s| !s.is_empty()) else {
            return CommsResult::err("No active room. Join a room first.");
        };
        self.send(&room, content).await
    }

    /// Sends a direct message to `target_agent_id`.
    pub async fn dm(&self, target_agent_id: &str, content: &str) -> CommsResult {
        self.inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::Dm {
                    target: target_agent_id.to_owned(),
                    content: content.to_owned(),
                    streaming_behavior: None,
                },
            )
            .await
    }

    /// Reads messages from `room_id` or `active_room`, optionally after `since`.
    pub async fn read_room(&self, room_id: Option<&str>, since: Option<&str>) -> CommsResult {
        let target = room_id
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.active_room().filter(|s| !s.is_empty()));
        let Some(target) = target else {
            return CommsResult::err("No room to read. Join a room first.");
        };
        self.inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::ReadRoom {
                    room: target,
                    since: since.filter(|s| !s.is_empty()).map(str::to_owned),
                },
            )
            .await
    }

    /// Invites `agent_id` to `room_id`.
    pub async fn invite(&self, room_id: &str, agent_id: &str) -> CommsResult {
        self.inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::Invite {
                    room: room_id.to_owned(),
                    agent: agent_id.to_owned(),
                },
            )
            .await
    }

    /// Declines an invitation to `room_id`.
    pub async fn decline_invite(&self, room_id: &str, reason: &str) -> CommsResult {
        self.inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::DeclineInvite {
                    room: room_id.to_owned(),
                    reason: reason.to_owned(),
                },
            )
            .await
    }

    /// Kicks `agent_id` from `room_id`.
    pub async fn kick(&self, room_id: &str, agent_id: &str) -> CommsResult {
        self.inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::Kick {
                    room: room_id.to_owned(),
                    agent: agent_id.to_owned(),
                },
            )
            .await
    }

    /// Renames an agent directly in the store, returning `"Agent <id> not found."` when absent.
    ///
    /// # Errors
    ///
    /// Propagates [`CommsError`] if updating the agent record fails (matching TS `updateAgent`).
    pub async fn rename_agent(
        &self,
        agent_id: &str,
        new_name: &str,
    ) -> Result<CommsResult, CommsError> {
        let Some(agent) = self.inner.node.get_agent(agent_id) else {
            return Ok(CommsResult::err(format!("Agent {agent_id} not found.")));
        };
        let old_name = agent.name;
        self.inner
            .node
            .update_agent(
                agent_id,
                &AgentUpdatePatch {
                    name: Some(new_name.to_owned()),
                    ..AgentUpdatePatch::default()
                },
            )
            .await?;
        Ok(CommsResult::ok(format!(
            "Renamed {old_name} to {new_name}."
        )))
    }

    /// Destroys `room_id` and clears `active_room` when matched.
    pub async fn destroy_room(&self, room_id: &str) -> CommsResult {
        let res = self
            .inner
            .node
            .execute_comms_action(
                &self.inner.ctx,
                CommsAction::DestroyRoom {
                    room: room_id.to_owned(),
                },
            )
            .await;
        let mut current = self
            .inner
            .current_room
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if current.as_deref() == Some(room_id) {
            *current = None;
        }
        res
    }

    /// Switches `active_room` to a room matching ID or name, joining it first if not a member.
    pub async fn switch_room(&self, room_id: &str) -> CommsResult {
        let rooms = self.get_rooms();
        let Some(room) = rooms
            .into_iter()
            .find(|r| r.id == room_id || r.name == room_id)
        else {
            return CommsResult::err(format!("Room \"{room_id}\" not found."));
        };
        if !room.members.iter().any(|m| m == &self.inner.ctx.agent_id) {
            let joined = self.join_room(&room.id).await;
            if joined.is_error {
                return joined;
            }
        }
        *self
            .inner
            .current_room
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(room.id.clone());
        CommsResult::ok(format!("Switched to {}.", room.name))
    }

    /// Raw agent list for REST API endpoints (`GET /api/agents`).
    #[must_use]
    pub fn get_agents(&self) -> Vec<AgentIdentity> {
        self.inner.node.list_agents(&self.inner.ctx.agent_id)
    }

    /// Raw room list for REST API endpoints (`GET /api/rooms`).
    #[must_use]
    pub fn get_rooms(&self) -> Vec<Room> {
        self.inner.node.list_rooms(&self.inner.ctx.agent_id)
    }

    /// Raw room messages for REST API endpoints (`GET /api/rooms/:id/messages`).
    ///
    /// # Errors
    ///
    /// Propagates ambiguous room name errors.
    pub fn get_room_messages(
        &self,
        room_id: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, CommsError> {
        self.inner.node.read_room_messages(room_id, since)
    }

    /// Resolved viewer display name parts (`GET /api/display-names`).
    #[must_use]
    pub fn get_display_names(&self) -> Vec<DisplayNameParts> {
        self.inner.node.display_name_parts(&self.inner.ctx.agent_id)
    }

    /// Computes the mesh connection topology graph (`GET /api/mesh/graph`).
    ///
    /// # Errors
    ///
    /// Propagates [`CommsError`].
    pub fn mesh_graph(&self) -> Result<MeshGraph, CommsError> {
        self.inner.node.mesh_graph()
    }

    /// Traces the direct or hub-relayed path to `target` (`GET /api/mesh/trace`).
    ///
    /// # Errors
    ///
    /// Propagates [`CommsError`].
    pub async fn mesh_trace(
        &self,
        target: &str,
        timeout_ms: Option<u64>,
    ) -> Result<Value, CommsError> {
        self.inner.node.mesh_trace(target, timeout_ms).await
    }

    /// Formats one [`DeliveryEvent`] into a human-readable line.
    #[must_use]
    pub fn format_event(&self, event: &DeliveryEvent) -> String {
        format_delivery_event(event)
    }

    /// Executes one parsed `POST /api/action` command matching `src/bridges/user/web/actions.ts`.
    ///
    /// # Errors
    ///
    /// Propagates [`CommsError`] raised by [`Self::rename_agent`] so internal store failures surface
    /// as HTTP 500 matching TS `serveRoute`.
    pub async fn execute_web_action(
        &self,
        params: &Map<String, Value>,
    ) -> Result<ActionResult, CommsError> {
        let res = match parse_web_action(params) {
            ParsedWebAction::Send { target, content } => self.send(&target, &content).await,
            ParsedWebAction::Dm { target, content } => self.dm(&target, &content).await,
            ParsedWebAction::JoinRoom { room } => self.join_room(&room).await,
            ParsedWebAction::LeaveRoom { room } => self.leave_room(room.as_deref()).await,
            ParsedWebAction::CreateRoom {
                name,
                room_type,
                description,
            } => {
                self.create_room(&name, room_type, description.as_deref())
                    .await
            }
            ParsedWebAction::ListRooms => self.list_rooms().await,
            ParsedWebAction::ListAgents => self.list_agents().await,
            ParsedWebAction::ReadRoom { room } => self.read_room(room.as_deref(), None).await,
            ParsedWebAction::DestroyRoom { room } => self.destroy_room(&room).await,
            ParsedWebAction::Invite { room, agent } => self.invite(&room, &agent).await,
            ParsedWebAction::DeclineInvite { room, reason } => {
                self.decline_invite(&room, &reason).await
            }
            ParsedWebAction::Kick { room, agent } => self.kick(&room, &agent).await,
            ParsedWebAction::RenameAgent { agent, name } => {
                self.rename_agent(&agent, &name).await?
            }
            ParsedWebAction::ValidationError(msg) | ParsedWebAction::Unknown(msg) => {
                return Ok(ActionResult {
                    content: msg,
                    is_error: true,
                });
            }
        };
        Ok(ActionResult::from(res))
    }

    /// Detaches any listener, stops any coordinator front, marks this controller's agent
    /// offline, and shuts down owned mesh/version-checker/lock state idempotently.
    pub async fn shutdown(&self) {
        let inner = Arc::clone(&self.inner);
        self.inner
            .shutdown_once
            .get_or_init(|| async move {
                let token = inner
                    .delivery_listener_token
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(tok) = token {
                    let _ = inner.node.remove_delivery_observer(tok);
                }
                let front = inner
                    .front_handle
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(handle) = front {
                    handle.stop().await;
                }
                inner.node.set_agent_offline(&inner.ctx.agent_id).await;
                if let Some(ref bridge) = inner.owned_bridge {
                    bridge.shutdown().await;
                }
            })
            .await;
    }
}
