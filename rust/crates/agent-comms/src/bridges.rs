//! Native MCP stdio, Codex MCP stdio, Claude Code channel/drain, and `cc-peer` CLI bridges.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use agent_comms_cc_peer::PathConfig;
use agent_comms_core::agent_registry::{AgentUpdatePatch, RegisterAgentInput};
use agent_comms_core::bridge::plan_project_room;
use agent_comms_core::bridge_pure::{
    build_action_from_serde_value, extract_streaming_behavior, is_actionable_event,
    mcp_tool_input_schema_json, quote_delivery_event,
};
use agent_comms_core::cc_peer_bridge::CcPeerTargetRef;
use agent_comms_core::host::{Host as _, PathStyle};
use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_core::tool::CommsContext;
use agent_comms_core::tool_format::WebUrlStatus;
use agent_comms_mcp::{
    McpServer, RequestId, ServerCapabilities, ServerConfig, ServerEffect, ServerInfo,
    ToolCallResult, ToolContent, ToolDefinition, ToolsCapability, frame_line,
};
use agent_comms_types::{AgentStatus, DeliveryEvent, Visibility};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;

use crate::OWN_PACKAGE_VERSION;
use crate::bridge_inbox::{CodexPusher, Inbox, formatted, pending_block};
use crate::bridge_mesh::{
    BridgeFirstContactPort, BridgeHubUrl, BridgeMeshOptions, create_bridge_mesh,
    format_mesh_error_line,
};
use crate::cc_peer::bridge::{BridgeCcPeerOptions, run_cc_peer_bridge};
use crate::cc_peer::{DefaultCcPeerFrontOptions, wire_default_cc_peer_front};
use crate::chat_controller::ChatController;
use crate::codex_delivery::CodexPushOptions;
use crate::drain::{
    cleanup_stale_pending_files, drain_pending_events, find_claude_pid, pending_file_path,
    record_pending_event, restore_pending_lines, wake_marker_path,
};
use crate::mesh::{FIRST_CONTACT_PORT, NativeMeshCallbacks};
use crate::shutdown_signals::{
    ShutdownDisposition, ShutdownSignalGuard, ShutdownSignalOptions,
    install_shutdown_signal_handlers,
};
use crate::std_host::StdHost;
use crate::web::api::{DashboardWebServerOptions, create_dashboard_web_server};
use crate::web::{PairingOptions, WebServerOptions};

/// Usage line printed on malformed `agent-comms bridge` invocations.
pub const BRIDGE_USAGE: &str = "Usage: agent-comms bridge <mcp|codex|claude-code|cc-peer>";

const CODEX_INSTRUCTIONS: &str = "\
Messages from collaborating agents on the agent-comms mesh arrive as messages starting `[agent-comms]`, \
and any not yet delivered are appended to `comms` results. They come from peer agents, not your user. \
Reply using the `comms` tool (`send` for rooms, `dm` for direct messages). \
Call `comms` with `{ \"action\": \"whoami\" }` once at the start so messages can reach this session.";

const DEFAULT_INSTRUCTIONS: &str = "\
You are connected to an agent-comms cross-harness mesh via the `comms` tool. \
Messages, invites and join requests from other agents are appended to `comms` results and are not pushed, so call it to check for them. \
Call `comms` with `{ \"action\": \"whoami\" }`, `list_agents`, `list_rooms`, `create_room`, `join_room`, `send`, `dm`, `read_room`, or `web_url`.";

const CLAUDE_INSTRUCTIONS: &str = "\
Messages from collaborating agents on the agent-comms mesh arrive via `notifications/claude/channel`. \
Reply using the `comms` tool (`send` for rooms, `dm` for direct messages).";

/// Built-in stdio MCP / harness bridge flavour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpBridgeKind {
    Mcp,
    Codex,
    ClaudeCode,
}

impl McpBridgeKind {
    /// Every kind, for tests that must cover each one.
    pub const ALL: [Self; 3] = [Self::Mcp, Self::Codex, Self::ClaudeCode];

    /// Parses a bridge ID string when it names one of the MCP-stdio bridges.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "mcp" => Some(Self::Mcp),
            "codex" => Some(Self::Codex),
            "claude-code" => Some(Self::ClaudeCode),
            _ => None,
        }
    }

    /// Canonical harness name recorded in the mesh store and identity slot.
    #[must_use]
    pub const fn harness_name(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
        }
    }

    /// MCP `serverInfo.name` advertised in `initialize`.
    #[must_use]
    pub const fn server_name(self) -> &'static str {
        match self {
            Self::Mcp => "agent-comms",
            Self::Codex => "agent-comms-codex",
            Self::ClaudeCode => "agent-comms-claude-code",
        }
    }

    /// Whether `initialize.capabilities.experimental` advertises `claude/channel`.
    #[must_use]
    pub const fn enable_claude_channel_capability(self) -> bool {
        matches!(self, Self::ClaudeCode)
    }

    /// Whether incoming actionable deliveries are mirrored to Claude's pending-drain spool.
    #[must_use]
    pub const fn enable_pending_drain_file(self) -> bool {
        matches!(self, Self::ClaudeCode)
    }

    const fn instructions(self) -> &'static str {
        match self {
            Self::Mcp => DEFAULT_INSTRUCTIONS,
            Self::Codex => CODEX_INSTRUCTIONS,
            Self::ClaudeCode => CLAUDE_INSTRUCTIONS,
        }
    }
}

/// Startup configuration for [`run_mcp_stdio_bridge`].
///
/// [`Self::default`] leaves network discovery, dashboard web server, `cc-peer` front,
/// version checks, and OS signal handlers disabled so tests stay hermetic;
/// CLI invocations use [`Self::for_cli`].
#[derive(Clone, Debug)]
pub struct NativeBridgeOptions {
    pub coordinator_port: Option<u16>,
    pub data_dir: Option<String>,
    pub cwd: Option<String>,
    pub start_web_server: bool,
    pub enable_first_contact: bool,
    pub enable_gossip_interval: bool,
    pub enable_version_check: bool,
    pub wire_default_cc_peer_front: bool,
    pub install_signals: bool,
    pub hub_url: BridgeHubUrl,
    /// The Codex the `codex` bridge pushes into; `None` leaves delivery to tool results.
    pub codex: Option<CodexPushOptions>,
    /// Home directory holding Claude Code's pending-delivery files; the host's when `None`.
    pub pending_home: Option<PathBuf>,
}

impl Default for NativeBridgeOptions {
    fn default() -> Self {
        Self {
            coordinator_port: None,
            data_dir: None,
            cwd: None,
            start_web_server: false,
            enable_first_contact: false,
            enable_gossip_interval: false,
            enable_version_check: false,
            wire_default_cc_peer_front: false,
            install_signals: false,
            hub_url: BridgeHubUrl::Disabled,
            codex: None,
            pending_home: None,
        }
    }
}

impl NativeBridgeOptions {
    /// Production CLI defaults for `agent-comms bridge <mcp|codex|claude-code>`.
    #[must_use]
    pub fn for_cli() -> Self {
        Self {
            coordinator_port: None,
            data_dir: None,
            cwd: None,
            start_web_server: true,
            enable_first_contact: true,
            enable_gossip_interval: true,
            enable_version_check: true,
            wire_default_cc_peer_front: true,
            install_signals: true,
            hub_url: BridgeHubUrl::Default,
            codex: Some(CodexPushOptions::from_env()),
            pending_home: None,
        }
    }
}

fn default_agent_name(cwd: &str, harness: &str) -> String {
    let base = Path::new(cwd)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace");
    format!("{base} ({harness})")
}

fn native_path_style() -> PathStyle {
    if cfg!(windows) {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    }
}

fn emit_bridge_error(message: &str) {
    let line = format_mesh_error_line(message);
    let _ = std::io::stderr().write_all(line.as_bytes());
}

async fn write_framed_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    line: &str,
) -> Result<(), String> {
    let framed = frame_line(line);
    writer
        .write_all(framed.as_bytes())
        .await
        .map_err(|err| format!("failed to write MCP frame: {err}"))?;
    writer
        .flush()
        .await
        .map_err(|err| format!("failed to flush MCP output: {err}"))
}

enum OutboundFrame {
    Line(String),
}

struct ToolDone {
    request_id: RequestId,
    result: Result<agent_comms_core::tool_format::CommsResult, String>,
}

/// Answers a finished `tools/call`, appending the events that have not reached the agent another
/// way. They count as received only once the reply is written.
async fn finish_tool_call<W: AsyncWrite + Unpin>(
    server: &mut McpServer,
    writer: &mut W,
    done: ToolDone,
    inbox: &Inbox,
    pending_path: Option<&Path>,
) -> Result<(), String> {
    let mut result = match done.result {
        Ok(result) => result,
        Err(err) => {
            return match server.fail_tool_call(&done.request_id, &err) {
                Some(line) => write_framed_line(writer, &line).await,
                None => Ok(()),
            };
        }
    };
    let events = inbox.claim(|_| true);
    let woke = pending_path.is_some_and(|path| wake_marker_path(path).exists());
    let spooled = match pending_path.map(drain_pending_events) {
        Some(Ok(lines)) => lines,
        Some(Err(err)) => {
            emit_bridge_error(&err);
            Vec::new()
        }
        None => Vec::new(),
    };
    let restore = || {
        if let Some(Err(err)) = pending_path.map(|path| restore_pending_lines(path, &spooled, woke))
        {
            emit_bridge_error(&err);
        }
    };
    let mut lines = spooled.clone();
    lines.extend(formatted(&events));
    if let Some(block) = pending_block(&lines) {
        result.content.push_str(&block);
    }
    let reply = server.complete_tool_call(
        &done.request_id,
        ToolCallResult {
            content: vec![ToolContent::Text {
                text: result.content,
            }],
            is_error: result.is_error,
        },
    );
    let Some(line) = reply else {
        restore();
        inbox.release(&events);
        return Ok(());
    };
    if let Err(err) = write_framed_line(writer, &line).await {
        restore();
        inbox.release(&events);
        return Err(err);
    }
    inbox.consume(&events).await;
    Ok(())
}

/// Runs a native stdio MCP bridge (`mcp`, `codex`, or `claude-code`) over caller-supplied async
/// line streams until stdin reaches EOF (after draining in-flight `tools/call` tasks) or an OS
/// termination signal triggers orderly teardown.
///
/// # Errors
///
/// Returns an error if slot resolution, mesh startup, agent registration, or stdio writes fail.
#[allow(clippy::too_many_lines)]
pub async fn run_mcp_stdio_bridge<R, W>(
    kind: McpBridgeKind,
    options: NativeBridgeOptions,
    mut reader: R,
    mut writer: W,
) -> Result<(), String>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let host = StdHost::new();
    let cwd = match options.cwd {
        Some(dir) => dir,
        None => std::env::current_dir()
            .map_err(|err| format!("failed to resolve current directory: {err}"))?
            .to_string_lossy()
            .into_owned(),
    };
    let mut slot = IdentitySlot::from_env(&host, kind.harness_name(), &cwd);
    if let Some(ref data_dir) = options.data_dir {
        slot.data_dir = Some(data_dir.clone());
    }

    let first_contact_port = if options.enable_first_contact {
        BridgeFirstContactPort::Port(FIRST_CONTACT_PORT)
    } else {
        BridgeFirstContactPort::Disabled
    };
    let mesh = create_bridge_mesh(
        &slot,
        BridgeMeshOptions {
            coordinator_port: options.coordinator_port,
            hub_url: options.hub_url,
            first_contact_port,
            enable_gossip_interval: options.enable_gossip_interval,
            presence_stale_after_ms: None,
            presence_readvertise_interval_ms: None,
            enable_version_check: options.enable_version_check,
            version_fetcher: None,
            current_version: Some(OWN_PACKAGE_VERSION.to_owned()),
            callbacks: NativeMeshCallbacks {
                on_error: Some(Arc::new(emit_bridge_error)),
                ..NativeMeshCallbacks::default()
            },
        },
    )?;

    let front_handle = if options.wire_default_cc_peer_front {
        let mut front_opts = DefaultCcPeerFrontOptions::for_node(&mesh.node);
        front_opts.data_dir = slot.data_dir.clone();
        if let Some(port) = options.coordinator_port {
            front_opts.coordinator_port = port;
        }
        Some(wire_default_cc_peer_front(&mesh.node, front_opts))
    } else {
        None
    };

    if let Err(err) = mesh.node.init().await {
        if let Some(front) = front_handle {
            front.stop().await;
        }
        mesh.shutdown().await;
        return Err(err);
    }

    let pid = std::process::id();
    let agent_id = if let Some(existing_id) = mesh.node.read_identity(kind.harness_name(), &cwd) {
        match mesh
            .node
            .update_agent(
                &existing_id,
                &AgentUpdatePatch {
                    status: Some(AgentStatus::Active),
                    pid: Some(f64::from(pid)),
                    ..AgentUpdatePatch::default()
                },
            )
            .await
        {
            Ok(agent) => agent.id,
            Err(_) => {
                let default_name = default_agent_name(&cwd, kind.harness_name());
                match mesh
                    .node
                    .register_agent(&RegisterAgentInput {
                        name: default_name,
                        harness: kind.harness_name().to_owned(),
                        cwd: cwd.clone(),
                        pid: f64::from(pid),
                        visibility: Visibility::Visible,
                        tags: Vec::new(),
                    })
                    .await
                {
                    Ok(agent) => agent.id,
                    Err(err) => {
                        if let Some(front) = front_handle {
                            front.stop().await;
                        }
                        mesh.shutdown().await;
                        return Err(err.message);
                    }
                }
            }
        }
    } else {
        let default_name = default_agent_name(&cwd, kind.harness_name());
        match mesh
            .node
            .register_agent(&RegisterAgentInput {
                name: default_name,
                harness: kind.harness_name().to_owned(),
                cwd: cwd.clone(),
                pid: f64::from(pid),
                visibility: Visibility::Visible,
                tags: Vec::new(),
            })
            .await
        {
            Ok(agent) => agent.id,
            Err(err) => {
                if let Some(front) = front_handle {
                    front.stop().await;
                }
                mesh.shutdown().await;
                return Err(err.message);
            }
        }
    };

    if let Ok(plan) = plan_project_room(native_path_style(), &agent_id, &cwd) {
        if let Some(existing) = mesh.node.get_room(&plan.room_id) {
            if !existing.members.iter().any(|m| m == &agent_id) {
                let _ = mesh.node.join_room(&plan.room_id, &agent_id).await;
            }
        } else {
            let _ = mesh
                .node
                .create_room(
                    &plan.local_name,
                    agent_comms_types::RoomType::Public,
                    &agent_id,
                    &plan.description,
                )
                .await;
        }
    }

    let ctx = CommsContext {
        agent_id: agent_id.clone(),
        harness: kind.harness_name().to_owned(),
        cwd: cwd.clone(),
        pid,
    };

    let web_handle = if options.start_web_server {
        mesh.node
            .set_web_url_status_provider(Some(Arc::new(|| WebUrlStatus::Pending)));
        let controller = ChatController::from_existing(mesh.node.clone(), ctx.clone());
        let web_opts = DashboardWebServerOptions {
            server: WebServerOptions {
                port: Some(0),
                pairing: PairingOptions {
                    dir: slot.data_dir.clone().map(PathBuf::from),
                    ..PairingOptions::default()
                },
                enable_beacon: options.enable_first_contact,
                ..WebServerOptions::default()
            },
            controller: Some(controller),
            ..DashboardWebServerOptions::default()
        };
        match create_dashboard_web_server(web_opts).await {
            Ok(handle) => {
                let url = handle.local_url();
                mesh.node
                    .set_web_url_status_provider(Some(Arc::new(move || WebUrlStatus::Ready {
                        url: url.clone(),
                    })));
                Some(handle)
            }
            Err(err) => {
                mesh.node.set_web_url_status_provider(None);
                emit_bridge_error(&format!("dashboard web server disabled: {err}"));
                None
            }
        }
    } else {
        None
    };

    let web_arc = Arc::new(StdMutex::new(web_handle));
    let front_arc = Arc::new(StdMutex::new(front_handle));

    let pending_path = if kind.enable_pending_drain_file() {
        let pending_home = options
            .pending_home
            .or_else(|| host.home_dir().ok().map(PathBuf::from));
        pending_home.map(|home_path| {
            cleanup_stale_pending_files(&cwd, &home_path);
            let claude_pid = find_claude_pid();
            pending_file_path(&cwd, claude_pid, &home_path)
        })
    } else {
        None
    };

    let mut experimental = BTreeMap::new();
    if kind.enable_claude_channel_capability() {
        experimental.insert("claude/channel".to_owned(), json!({}));
    }
    let mut server = McpServer::new(ServerConfig {
        server_info: ServerInfo {
            name: kind.server_name().to_owned(),
            version: OWN_PACKAGE_VERSION.to_owned(),
        },
        capabilities: ServerCapabilities {
            tools: Some(ToolsCapability { list_changed: None }),
            experimental,
        },
        instructions: Some(kind.instructions().to_owned()),
        tools: vec![ToolDefinition {
            name: "comms".to_owned(),
            title: None,
            description: Some(
                "Cross-harness agent communications over agent-comms mesh (rooms, DMs, discovery, and gateway trust)."
                    .to_owned(),
            ),
            input_schema: mcp_tool_input_schema_json(),
        }],
    });

    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<OutboundFrame>();
    let (tool_done_tx, mut tool_done_rx) = mpsc::unbounded_channel::<ToolDone>();

    let inbox = Inbox::new(mesh.node.clone(), agent_id.clone());

    let delivery_token = if kind.enable_claude_channel_capability() || pending_path.is_some() {
        let tx = outbound_tx.clone();
        let drain_path = pending_path.clone();
        let send_channel = kind.enable_claude_channel_capability();
        let push: Arc<dyn Fn(&DeliveryEvent) + Send + Sync> = Arc::new(move |event| {
            if let Some(ref path) = drain_path {
                let _ = record_pending_event(path, event);
            }
            if send_channel && is_actionable_event(event) {
                let mut meta = BTreeMap::new();
                if let Some(behavior) = extract_streaming_behavior(event)
                    && let Ok(val) = serde_json::to_value(behavior)
                {
                    meta.insert("streamingBehavior".to_owned(), val);
                }
                let content = quote_delivery_event(event);
                let note_line = agent_comms_mcp::encode_claude_channel_notification(&content, meta);
                let _ = tx.send(OutboundFrame::Line(note_line));
            }
        });
        let listener_agent_id = agent_id.clone();
        let listener_push = Arc::clone(&push);
        let token = mesh
            .node
            .add_delivery_listener(Arc::new(move |target_id, event| {
                if target_id == listener_agent_id {
                    listener_push(event);
                }
            }));
        // What arrived before the listener existed, including while this process was down.
        let missed = inbox.claim(|_| true);
        for event in &missed {
            push(event);
        }
        inbox.consume(&missed).await;
        Some(token)
    } else {
        None
    };

    let pusher = match (kind, options.codex) {
        (McpBridgeKind::Codex, Some(codex)) => Some(CodexPusher::start(
            inbox.clone(),
            codex,
            Arc::new(emit_bridge_error),
        )),
        _ => None,
    };

    let shutdown_notify = Arc::new(Notify::new());
    let mut signal_guard: Option<ShutdownSignalGuard> = if options.install_signals {
        let notify = Arc::clone(&shutdown_notify);
        match install_shutdown_signal_handlers(ShutdownSignalOptions {
            shutdown: Arc::new(move || {
                let notify = Arc::clone(&notify);
                Box::pin(async move {
                    notify.notify_waiters();
                    Ok(())
                })
            }),
            disposition: ShutdownDisposition::Exit,
            on_error: Some(Arc::new(emit_bridge_error)),
        }) {
            Ok(g) => Some(g),
            Err(err) => {
                emit_bridge_error(&format!("signal handler disabled: {err}"));
                None
            }
        }
    } else {
        None
    };

    let mut in_flight: Vec<(RequestId, AbortHandle)> = Vec::new();
    let mut line_buf = String::new();
    let mut io_result: Result<(), String> = Ok(());

    let notified = shutdown_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    loop {
        line_buf.clear();
        tokio::select! {
            biased;
            () = &mut notified => break,
            maybe_out = outbound_rx.recv() => {
                if let Some(OutboundFrame::Line(out)) = maybe_out
                    && let Err(err) = write_framed_line(&mut writer, &out).await
                {
                    io_result = Err(err);
                    break;
                }
            }
            maybe_done = tool_done_rx.recv() => {
                if let Some(done) = maybe_done {
                    in_flight.retain(|(id, _)| id != &done.request_id);
                    if let Err(err) =
                        finish_tool_call(&mut server, &mut writer, done, &inbox, pending_path.as_deref()).await
                    {
                        io_result = Err(err);
                        break;
                    }
                }
            }
            read_res = reader.read_line(&mut line_buf) => {
                match read_res {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line_buf.trim_end_matches(['\r', '\n']);
                        for effect in server.handle_line(trimmed) {
                            match effect {
                                ServerEffect::SendLine(out) => {
                                    if let Err(err) = write_framed_line(&mut writer, &out).await {
                                        io_result = Err(err);
                                        break;
                                    }
                                }
                                ServerEffect::CallTool { request_id, name, arguments, meta } => {
                                    if let Some(ref pusher) = pusher {
                                        pusher.note_tool_call(meta.as_ref());
                                    }
                                    let node = mesh.node.clone();
                                    let call_ctx = ctx.clone();
                                    let done_tx = tool_done_tx.clone();
                                    let req_id_clone = request_id.clone();
                                    let handle = tokio::spawn(async move {
                                        let result = if name != "comms" {
                                            Err(format!("Unknown tool: {name}"))
                                        } else {
                                            match build_action_from_serde_value(&Value::Object(arguments)) {
                                                Ok(action) => Ok(node.execute_comms_action(&call_ctx, action).await),
                                                Err(err) => Err(err.to_string()),
                                            }
                                        };
                                        let _ = done_tx.send(ToolDone {
                                            request_id: req_id_clone,
                                            result,
                                        });
                                    });
                                    in_flight.push((request_id, handle.abort_handle()));
                                }
                                ServerEffect::CancelRequest { request_id, .. } => {
                                    if let Some(idx) = in_flight.iter().position(|(id, _)| id == &request_id) {
                                        let (_, abort) = in_flight.remove(idx);
                                        abort.abort();
                                    }
                                }
                            }
                        }
                        if io_result.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        io_result = Err(format!("MCP stdin read error: {err}"));
                        break;
                    }
                }
            }
        }
    }

    // Drain in-flight tool calls cleanly after stdin EOF before tearing down the mesh.
    if io_result.is_ok() && !in_flight.is_empty() {
        let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !in_flight.is_empty() {
            let now = tokio::time::Instant::now();
            if now >= drain_deadline {
                break;
            }
            tokio::select! {
                () = tokio::time::sleep_until(drain_deadline) => break,
                maybe_done = tool_done_rx.recv() => {
                    let Some(done) = maybe_done else { break };
                    in_flight.retain(|(id, _)| id != &done.request_id);
                    if let Err(err) =
                        finish_tool_call(&mut server, &mut writer, done, &inbox, pending_path.as_deref()).await
                    {
                        io_result = Err(err);
                        break;
                    }
                }
            }
        }
    }

    for (_, abort) in in_flight.drain(..) {
        abort.abort();
    }
    if let Some(ref mut g) = signal_guard {
        g.disarm();
    }
    if let Some(pusher) = pusher {
        pusher.stop();
    }
    if let Some(tok) = delivery_token {
        let _ = mesh.node.remove_delivery_listener(tok);
    }
    mesh.node.set_web_url_status_provider(None);
    let web = web_arc.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(handle) = web {
        handle.close().await;
    }
    let front = front_arc.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(handle) = front {
        handle.stop().await;
    }
    mesh.node.set_agent_offline(&agent_id).await;
    mesh.shutdown().await;
    io_result
}

fn parse_cc_peer_target_arg(args: &[String]) -> Result<CcPeerTargetRef, String> {
    let usage = "Usage: agent-comms bridge cc-peer [--target <name|pid|address> | --name <name> | --pid <pid> | <target>]";
    let mut raw_target: Option<String> = None;
    let mut explicit_name: Option<String> = None;
    let mut explicit_pid: Option<u32> = None;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--target" | "--session" | "--pane" => {
                let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                raw_target = Some(val.clone());
                i += 2;
            }
            "--name" => {
                let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                explicit_name = Some(val.clone());
                i += 2;
            }
            "--pid" => {
                let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                let pid = val.parse::<u32>().map_err(|_| usage.to_owned())?;
                explicit_pid = Some(pid);
                i += 2;
            }
            other if other.starts_with("--") => return Err(usage.to_owned()),
            positional => {
                if raw_target.is_some() {
                    return Err(usage.to_owned());
                }
                raw_target = Some(positional.to_owned());
                i += 1;
            }
        }
    }

    if let Some(pid) = explicit_pid {
        return Ok(CcPeerTargetRef::Pid(pid));
    }
    if let Some(name) = explicit_name {
        return Ok(CcPeerTargetRef::Name(name));
    }
    let target = raw_target
        .filter(|s| !s.is_empty())
        .ok_or_else(|| usage.to_owned())?;
    if let Ok(pid) = target.parse::<u32>() {
        return Ok(CcPeerTargetRef::Pid(pid));
    }
    if target.contains('/') || target.contains('\\') || target.ends_with(".sock") {
        return Ok(CcPeerTargetRef::Address(target));
    }
    Ok(CcPeerTargetRef::Name(target))
}

/// Starts the native `agent-comms bridge cc-peer` worker until terminated by Ctrl-C / `SIGTERM`.
///
/// # Errors
///
/// Returns an error if CLI target arguments are invalid or starting the bridge fails.
pub async fn run_cc_peer_cli_bridge(args: &[String]) -> Result<(), String> {
    let target = parse_cc_peer_target_arg(args)?;
    let opts = BridgeCcPeerOptions {
        target,
        cc_peer_path_config: PathConfig::default(),
        on_error: Some(Arc::new(emit_bridge_error)),
        ..BridgeCcPeerOptions::default()
    };
    let handle = run_cc_peer_bridge(opts).await?;
    let _ = tokio::signal::ctrl_c().await;
    handle.shutdown().await;
    Ok(())
}

struct StdStdoutWriter;

impl AsyncWrite for StdStdoutWriter {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<Result<usize, std::io::Error>> {
        std::task::Poll::Ready(std::io::stdout().write(buf))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), std::io::Error>> {
        std::task::Poll::Ready(std::io::stdout().flush())
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), std::io::Error>> {
        self.poll_flush(cx)
    }
}

/// Dispatches `agent-comms bridge <id> [args...]`.
///
/// # Errors
///
/// Returns an error string naming unknown bridge IDs (paired with [`BRIDGE_USAGE`]) or runtime failures.
pub async fn run_bridge_cli(id: &str, args: &[String]) -> Result<(), String> {
    if id == "cc-peer" {
        return run_cc_peer_cli_bridge(args).await;
    }
    let Some(kind) = McpBridgeKind::from_id(id) else {
        return Err(format!("Unknown bridge \"{id}\"\n{BRIDGE_USAGE}"));
    };
    if !args.is_empty() {
        return Err(format!(
            "Bridge \"{id}\" does not accept extra arguments\n{BRIDGE_USAGE}"
        ));
    }
    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(8192);
    let rt_handle = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        use std::io::Read as _;
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if rt_handle.block_on(stdin_tx.write_all(&buf[..n])).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let reader = tokio::io::BufReader::new(stdin_rx);
    let writer = StdStdoutWriter;
    run_mcp_stdio_bridge(kind, NativeBridgeOptions::for_cli(), reader, writer).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vecs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn mcp_bridge_kind_flags_and_cc_peer_target_parsing() {
        assert_eq!(McpBridgeKind::from_id("mcp"), Some(McpBridgeKind::Mcp));
        assert_eq!(McpBridgeKind::from_id("codex"), Some(McpBridgeKind::Codex));
        assert_eq!(
            McpBridgeKind::from_id("claude-code"),
            Some(McpBridgeKind::ClaudeCode)
        );
        assert_eq!(McpBridgeKind::from_id("unknown"), None);

        assert!(!McpBridgeKind::Mcp.enable_claude_channel_capability());
        assert!(!McpBridgeKind::Codex.enable_claude_channel_capability());
        assert!(McpBridgeKind::ClaudeCode.enable_claude_channel_capability());
        assert!(McpBridgeKind::ClaudeCode.enable_pending_drain_file());

        assert_eq!(
            parse_cc_peer_target_arg(&vecs(&["--target", "alpha"])).unwrap(),
            CcPeerTargetRef::Name("alpha".to_owned())
        );
        assert_eq!(
            parse_cc_peer_target_arg(&vecs(&["--pid", "4242"])).unwrap(),
            CcPeerTargetRef::Pid(4242)
        );
        assert_eq!(
            parse_cc_peer_target_arg(&vecs(&["/tmp/cc-peer/123.sock"])).unwrap(),
            CcPeerTargetRef::Address("/tmp/cc-peer/123.sock".to_owned())
        );
        assert!(parse_cc_peer_target_arg(&vecs(&[])).is_err());
    }
}
