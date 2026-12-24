//! One-shot `cc-peer` bridge relaying one local Claude Code session onto the mesh (`#522`).

use std::path::PathBuf;
use std::sync::Arc;

use agent_comms_cc_peer::{
    CC_PEER_VERSION, CcPeerError, InboundMessage, PathConfig, PeerRef, RegistryEntry, SessionKind,
};
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::bridge::plan_project_room;
use agent_comms_core::cc_peer_bridge::{
    CC_PEER_BRIDGE_AGENT_NAME, CC_PEER_BRIDGE_HARNESS, CC_PEER_BRIDGE_PEER_NAME,
    CcPeerRosterEntrySummary, CcPeerTargetRef, DEFAULT_CC_PEER_FRONT_POLL_INTERVAL_MS,
    approval_command_to_action, format_cc_peer_delivery, format_cc_peer_inbound_message,
    parse_approval_command, target_matches_entry,
};
use agent_comms_core::host::Host as _;
use agent_comms_core::identity_store::{
    IdentitySlot, SlotStore, load_or_create_identity, probe_slot_owner, release_identity_lock,
};
use agent_comms_core::mesh_node::{DEFAULT_COORDINATOR_PORT, MeshNodeOptions};
use agent_comms_core::tool::CommsContext;
use agent_comms_types::{CommsAction, RoomType, Visibility};

use crate::cc_peer::front::{
    DefaultCcPeerFrontHandle, DefaultCcPeerFrontOptions, SessionExcludeFn,
    wire_default_cc_peer_front,
};
use crate::cc_peer::transport::{
    AliasPoolPort, CcPeerClientPort, CcPeerErrorCallback, NativeCcPeer, NativeCcPeerOptions,
    default_send_options,
};
use crate::mesh::{NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use crate::std_host::StdHost;

/// Converts [`CcPeerTargetRef`] into [`PeerRef`] for `cc-peer` sends.
#[must_use]
pub fn to_cc_peer_ref(target: &CcPeerTargetRef) -> PeerRef {
    match target {
        CcPeerTargetRef::Pid(pid) => PeerRef::Pid(*pid),
        CcPeerTargetRef::Name(name) => PeerRef::Name(name.clone()),
        CcPeerTargetRef::Address(addr) => PeerRef::Address(addr.clone()),
    }
}

/// Checks whether a live `cc-peer` roster entry matches `target` (`bridge.ts`).
#[must_use]
pub fn target_matches_registry_entry(target: &CcPeerTargetRef, entry: &RegistryEntry) -> bool {
    let summary = CcPeerRosterEntrySummary {
        pid: entry.pid,
        cwd: entry.cwd.clone(),
        name: entry.name.clone(),
        version: Some(entry.version.clone()),
        messaging_socket_path: entry.messaging_socket_path.clone(),
    };
    target_matches_entry(target, &summary)
}

/// Re-reads the `cc-peer` roster when needed to verify whether an inbound message originated from
/// `target` (`createTargetSenderMatcher`).
///
/// Address targets match `msg.from` directly without calling `peer.roster()`.
pub async fn is_message_from_target(
    target: &CcPeerTargetRef,
    peer: &Arc<dyn CcPeerClientPort>,
    msg: &InboundMessage,
) -> bool {
    let Some(ref from) = msg.from else {
        return false;
    };
    if let CcPeerTargetRef::Address(addr) = target {
        return from == addr;
    }
    let Ok(roster) = peer.roster().await else {
        return false;
    };
    roster
        .iter()
        .find(|entry| {
            !entry.messaging_socket_path.is_empty()
                && format!("uds:{}", entry.messaging_socket_path) == *from
        })
        .is_some_and(|sender| target_matches_registry_entry(target, sender))
}

/// Dependency-injected parameters for [`wire_cc_peer_bridge`].
#[derive(Clone)]
pub struct WireCcPeerBridgeOptions {
    pub node: NativeMeshNode,
    pub peer: Arc<dyn CcPeerClientPort>,
    pub agent_id: String,
    pub room_id: String,
    pub target: CcPeerTargetRef,
    pub cwd: String,
    pub peer_name: String,
}

/// Wires bidirectional relay between `options.node` and a target session on `options.peer`.
pub fn wire_cc_peer_bridge(options: WireCcPeerBridgeOptions) {
    let handle = tokio::runtime::Handle::current();
    let target_ref = to_cc_peer_ref(&options.target);

    let peer_in = Arc::clone(&options.peer);
    let node_in = options.node.clone();
    let agent_in = options.agent_id;
    let room_in = options.room_id;
    let target_in = options.target;
    let target_ref_in = target_ref.clone();
    let cwd_in = options.cwd;
    let handle_in = handle.clone();

    options.peer.on_message(Arc::new(move |msg| {
        let peer_cb = Arc::clone(&peer_in);
        let node_cb = node_in.clone();
        let agent_cb = agent_in.clone();
        let room_cb = room_in.clone();
        let target_cb = target_in.clone();
        let target_ref_cb = target_ref_in.clone();
        let cwd_cb = cwd_in.clone();
        handle_in.spawn(async move {
            if !is_message_from_target(&target_cb, &peer_cb, &msg).await {
                return;
            }
            let ctx = CommsContext {
                agent_id: agent_cb,
                harness: CC_PEER_BRIDGE_HARNESS.to_owned(),
                cwd: cwd_cb,
                pid: std::process::id(),
            };
            if let Some(decision) = parse_approval_command(&msg.body) {
                let outcome = node_cb
                    .execute_comms_action(&ctx, approval_command_to_action(decision))
                    .await;
                if let Err(err) = peer_cb
                    .send(&target_ref_cb, &outcome.content, default_send_options())
                    .await
                {
                    node_cb.report_error(&err.to_string());
                }
                return;
            }

            let content = format_cc_peer_inbound_message(
                msg.from_name.as_deref(),
                msg.from.as_deref(),
                &msg.body,
            );
            let outcome = node_cb
                .execute_comms_action(
                    &ctx,
                    CommsAction::Send {
                        target: room_cb,
                        content,
                        reply_to: None,
                        streaming_behavior: None,
                    },
                )
                .await;
            if outcome.is_error {
                node_cb.report_error(&outcome.content);
            }
        });
    }));

    let peer_out = Arc::clone(&options.peer);
    let node_out = options.node.clone();
    let peer_name_out = options.peer_name;
    let target_ref_out = target_ref;
    options
        .node
        .set_on_delivery(Some(Arc::new(move |_id, event| {
            let formatted = format_cc_peer_delivery(event, &peer_name_out);
            let peer_send = Arc::clone(&peer_out);
            let node_send = node_out.clone();
            let target_send = target_ref_out.clone();
            handle.spawn(async move {
                if let Err(err) = peer_send
                    .send(&target_send, &formatted, default_send_options())
                    .await
                {
                    node_send.report_error(&err.to_string());
                }
            });
        })));
}

/// Options for starting the standalone native `bridge cc-peer` runtime (`run.ts`).
#[derive(Clone)]
pub struct BridgeCcPeerOptions {
    pub target: CcPeerTargetRef,
    pub cwd: Option<String>,
    pub data_dir: Option<String>,
    pub cc_peer_path_config: PathConfig,
    pub coordinator_port: u16,
    pub hub_url: Option<String>,
    pub first_contact_port: Option<u16>,
    pub front_poll_interval_ms: u64,
    pub worker_exe: Option<PathBuf>,
    pub alias_pool: Option<Arc<dyn AliasPoolPort>>,
    pub on_error: Option<CcPeerErrorCallback>,
}

impl Default for BridgeCcPeerOptions {
    fn default() -> Self {
        Self {
            target: CcPeerTargetRef::Name(String::new()),
            cwd: None,
            data_dir: None,
            cc_peer_path_config: PathConfig::default(),
            coordinator_port: DEFAULT_COORDINATOR_PORT,
            hub_url: None,
            first_contact_port: None,
            front_poll_interval_ms: DEFAULT_CC_PEER_FRONT_POLL_INTERVAL_MS,
            worker_exe: None,
            alias_pool: None,
            on_error: None,
        }
    }
}

/// Live handle owning a `bridge cc-peer` mesh peer, its single `cc-peer` socket, and the shared
/// default front it lends that socket to.
pub struct CcPeerBridgeHandle {
    node: NativeMeshNode,
    agent_id: String,
    room_id: String,
    slot: IdentitySlot,
    owns_lock: bool,
    peer: Arc<NativeCcPeer>,
    front_handle: DefaultCcPeerFrontHandle,
}

impl CcPeerBridgeHandle {
    /// Returns the bridge's underlying [`NativeMeshNode`].
    #[must_use]
    pub fn node(&self) -> &NativeMeshNode {
        &self.node
    }

    /// Returns this bridge's registered agent ID.
    #[must_use]
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// Returns this bridge's project room ID.
    #[must_use]
    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// Returns the front controller sharing this bridge's single `cc-peer` socket.
    #[must_use]
    pub fn front_handle(&self) -> &DefaultCcPeerFrontHandle {
        &self.front_handle
    }

    /// Gracefully stops the front, `cc-peer` endpoint, agent presence, mesh node, and finally
    /// releases the identity slot lock after mesh handover completes.
    pub async fn shutdown(self) {
        self.front_handle.stop().await;
        self.peer.stop().await;
        self.node.set_agent_offline(&self.agent_id).await;
        self.node.shutdown().await;
        if self.owns_lock {
            let host = StdHost::new();
            let _ = release_identity_lock(&host, &self.slot);
        }
    }
}

/// Starts the native `bridge cc-peer` runtime and lends its single `cc-peer` socket to the
/// coordinator-owned default front while excluding `options.target`.
///
/// # Errors
///
/// Returns an error string if slot resolution, UDS startup, mesh startup, agent registration, or
/// project-room creation fails.
pub async fn run_cc_peer_bridge(
    options: BridgeCcPeerOptions,
) -> Result<CcPeerBridgeHandle, String> {
    let host = StdHost::new();
    let cwd = match options.cwd {
        Some(c) if !c.trim().is_empty() => c,
        _ => std::env::current_dir()
            .map_err(|e| format!("failed to resolve current directory: {e}"))?
            .to_string_lossy()
            .into_owned(),
    };

    let peer_on_error = options.on_error.clone();
    let peer = NativeCcPeer::start(NativeCcPeerOptions {
        name: Some(CC_PEER_BRIDGE_PEER_NAME.to_owned()),
        session_id: None,
        kind: SessionKind::Bg,
        cwd: Some(cwd.clone()),
        path_config: options.cc_peer_path_config.clone(),
        on_error: peer_on_error,
        ..NativeCcPeerOptions::default()
    })
    .await
    .map_err(|e| format!("failed to start cc-peer endpoint: {e}"))?;

    let slot = IdentitySlot {
        harness: CC_PEER_BRIDGE_HARNESS.to_owned(),
        cwd: cwd.clone(),
        dir: None,
        data_dir: options.data_dir.clone(),
        agent_session_id: None,
        stream_id: None,
    };

    let mut slot_store = SlotStore::new();
    let identity = match load_or_create_identity(&mut slot_store, &host, &slot) {
        Ok(id) => id,
        Err(err) => {
            peer.stop().await;
            return Err(err.to_string());
        }
    };
    let owns_lock = probe_slot_owner(&host, &slot).unwrap_or(None) == Some(host.pid());

    let node_options = MeshNodeOptions {
        coordinator_port: options.coordinator_port,
        hub_url: options.hub_url.clone(),
        first_contact_port: options.first_contact_port,
        slot: Some(slot.clone()),
        ..MeshNodeOptions::default()
    };

    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = node_options;
    cfg.cc_peer_version = Some(CC_PEER_VERSION.to_owned());
    if let Err(err) = cfg.attach_groups(options.data_dir.as_deref()) {
        peer.stop().await;
        if owns_lock {
            let _ = release_identity_lock(&host, &slot);
        }
        return Err(err);
    }

    let callbacks = NativeMeshCallbacks {
        on_error: options.on_error.clone(),
        ..NativeMeshCallbacks::default()
    };

    let node = match NativeMeshNode::new(cfg, callbacks) {
        Ok(n) => n,
        Err(err) => {
            peer.stop().await;
            if owns_lock {
                let _ = release_identity_lock(&host, &slot);
            }
            return Err(err);
        }
    };

    if !owns_lock && let Err(err) = node.mark_slot_ephemeral(&slot) {
        peer.stop().await;
        return Err(err);
    }

    let peer_port: Arc<dyn CcPeerClientPort> = peer.clone();
    let exclude_target = options.target.clone();
    let exclude_fn: SessionExcludeFn =
        Arc::new(move |entry| target_matches_registry_entry(&exclude_target, entry));
    let front_handle = wire_default_cc_peer_front(
        &node,
        DefaultCcPeerFrontOptions {
            coordinator_port: options.coordinator_port,
            hub_url: options.hub_url,
            poll_interval_ms: options.front_poll_interval_ms,
            cc_peer_path_config: options.cc_peer_path_config,
            data_dir: options.data_dir,
            worker_exe: options.worker_exe,
            peer: Some(Arc::clone(&peer_port)),
            peer_name: CC_PEER_BRIDGE_PEER_NAME.to_owned(),
            alias_pool: options.alias_pool,
            exclude_session: Some(exclude_fn),
            on_error: options.on_error,
        },
    );

    if let Err(err) = node.init().await {
        front_handle.stop().await;
        peer.stop().await;
        node.shutdown().await;
        if owns_lock {
            let _ = release_identity_lock(&host, &slot);
        }
        return Err(err);
    }

    let agent = match node
        .register_agent(&RegisterAgentInput {
            name: CC_PEER_BRIDGE_AGENT_NAME.to_owned(),
            harness: CC_PEER_BRIDGE_HARNESS.to_owned(),
            cwd: cwd.clone(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
    {
        Ok(a) => a,
        Err(err) => {
            front_handle.stop().await;
            peer.stop().await;
            node.shutdown().await;
            if owns_lock {
                let _ = release_identity_lock(&host, &slot);
            }
            return Err(err.to_string());
        }
    };

    let room_plan = match plan_project_room(host.path_style(), &agent.id, &cwd) {
        Ok(plan) => plan,
        Err(err) => {
            front_handle.stop().await;
            peer.stop().await;
            node.set_agent_offline(&agent.id).await;
            node.shutdown().await;
            if owns_lock {
                let _ = release_identity_lock(&host, &slot);
            }
            return Err(err.to_string());
        }
    };
    let room_res = if let Some(existing) = node.get_room(&room_plan.room_id) {
        if !existing.members.iter().any(|m| m == &agent.id) {
            node.join_room(&room_plan.room_id, &agent.id)
                .await
                .map(|_| ())
        } else {
            Ok(())
        }
    } else {
        node.create_room(
            &room_plan.local_name,
            RoomType::Public,
            &agent.id,
            &room_plan.description,
        )
        .await
        .map(|_| ())
    };
    if let Err(err) = room_res {
        front_handle.stop().await;
        peer.stop().await;
        node.set_agent_offline(&agent.id).await;
        node.shutdown().await;
        if owns_lock {
            let _ = release_identity_lock(&host, &slot);
        }
        return Err(err.to_string());
    }

    wire_cc_peer_bridge(WireCcPeerBridgeOptions {
        node: node.clone(),
        peer: Arc::clone(&peer_port),
        agent_id: agent.id.clone(),
        room_id: room_plan.room_id.clone(),
        target: options.target.clone(),
        cwd,
        peer_name: CC_PEER_BRIDGE_PEER_NAME.to_owned(),
    });

    let target_ref = to_cc_peer_ref(&options.target);
    for queued in node.drain_delivery(&agent.id).await {
        let formatted = format_cc_peer_delivery(&queued, CC_PEER_BRIDGE_PEER_NAME);
        if let Err(err) = peer
            .send(&target_ref, &formatted, default_send_options())
            .await
        {
            node.report_error(&err.to_string());
        }
    }

    Ok(CcPeerBridgeHandle {
        node,
        agent_id: agent.id,
        room_id: room_plan.room_id,
        slot,
        owns_lock,
        peer,
        front_handle,
    })
}

#[allow(dead_code)]
fn _assert_error_is_send_sync(_err: CcPeerError) {}
