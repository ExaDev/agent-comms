//! Coordinator-owned default `cc-peer` front, periodic session poll, and reply-alias routing (`#522`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use agent_comms_cc_peer::{
    AliasMessage, CC_PEER_VERSION, CcPeerError, InboundMessage, PathConfig, PeerRef, RegistryEntry,
    SessionKind,
};
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::bridge::plan_project_room;
use agent_comms_core::cc_peer_bridge::{
    CC_PEER_FRONT_HARNESS, CC_PEER_FRONT_PEER_NAME, CcPeerRosterEntrySummary,
    DEFAULT_CC_PEER_FRONT_POLL_INTERVAL_MS, ReplyAliasDirectory, ReplyContext,
    approval_command_to_action, compute_front_slot, default_session_name,
    format_alias_reply_error_notice, format_alias_start_fallback_body, format_cc_peer_delivery,
    format_cc_peer_inbound_message, format_project_room_refusal, format_stale_alias_notice,
    match_inbound_session_index, parse_approval_command, reply_target_for_event,
    select_sessions_to_front,
};
use agent_comms_core::host::Host as _;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::identity_store::{SlotStore, load_identity_for_front, probe_slot_owner};
use agent_comms_core::mesh_node::{DEFAULT_COORDINATOR_PORT, MeshNodeOptions};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::tool::CommsContext;
use agent_comms_types::{CommsAction, DeliveryEvent, RoomType, Visibility};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::Instant;

use crate::cc_peer::alias_pool::{ReExecAliasPool, ReExecAliasPoolOptions};
use crate::cc_peer::transport::{
    AliasPoolPort, CcPeerClientPort, NativeCcPeer, NativeCcPeerOptions, default_send_options,
};
use crate::mesh::{NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use crate::std_host::StdHost;

/// Optional predicate excluding local `cc-peer` sessions from default fronting.
pub type SessionExcludeFn = Arc<dyn Fn(&RegistryEntry) -> bool + Send + Sync>;

/// String error callback used across [`DefaultCcPeerFront`] components.
pub type FrontErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Construction options for [`DefaultCcPeerFront`] and [`wire_default_cc_peer_front`].
#[derive(Clone)]
pub struct DefaultCcPeerFrontOptions {
    pub coordinator_port: u16,
    pub hub_url: Option<String>,
    pub poll_interval_ms: u64,
    pub cc_peer_path_config: PathConfig,
    pub data_dir: Option<String>,
    pub worker_exe: Option<PathBuf>,
    /// Optional shared `cc-peer` endpoint already owned by this process (`bridge cc-peer`).
    pub peer: Option<Arc<dyn CcPeerClientPort>>,
    /// Display name registered on the shared peer (`agent-comms-front` or `agent-comms-bridge`).
    pub peer_name: String,
    /// Optional explicit reply-alias pool (defaults to a lazy [`ReExecAliasPool`]).
    pub alias_pool: Option<Arc<dyn AliasPoolPort>>,
    /// Sessions already relayed by other means in this process that the front must skip.
    pub exclude_session: Option<SessionExcludeFn>,
    pub on_error: Option<FrontErrorCallback>,
}

impl Default for DefaultCcPeerFrontOptions {
    fn default() -> Self {
        Self {
            coordinator_port: DEFAULT_COORDINATOR_PORT,
            hub_url: None,
            poll_interval_ms: DEFAULT_CC_PEER_FRONT_POLL_INTERVAL_MS,
            cc_peer_path_config: PathConfig::default(),
            data_dir: None,
            worker_exe: None,
            peer: None,
            peer_name: CC_PEER_FRONT_PEER_NAME.to_owned(),
            alias_pool: None,
            exclude_session: None,
            on_error: None,
        }
    }
}

impl DefaultCcPeerFrontOptions {
    /// Derives default front options inheriting `coordinator_port`, `hub_url`, and `on_error`
    /// from an existing host [`NativeMeshNode`].
    #[must_use]
    pub fn for_node(node: &NativeMeshNode) -> Self {
        let host_node = node.clone();
        Self {
            coordinator_port: node.coordinator_port(),
            hub_url: node.configured_hub_url().or_else(|| node.hub_url()),
            on_error: Some(Arc::new(move |msg| host_node.report_error(msg))),
            ..Self::default()
        }
    }
}

struct FrontedSessionRecord {
    pid: u32,
    cwd: String,
    messaging_socket_path: String,
    agent_id: String,
    room_id: String,
    /// Device id of the identity its folder's slot file holds, whether or not `node` runs with it.
    folder_device_id: String,
    node: NativeMeshNode,
}

impl FrontedSessionRecord {
    fn holds_folder_identity(&self) -> bool {
        self.node.peer_id() == self.folder_device_id
    }
}

struct FrontInner {
    options: DefaultCcPeerFrontOptions,
    handle: tokio::runtime::Handle,
    running: AtomicBool,
    poll_abort: StdMutex<Option<AbortHandle>>,
    tick_lock: AsyncMutex<()>,
    peer_init_lock: AsyncMutex<()>,
    owned_peer: StdMutex<Option<Arc<dyn CcPeerClientPort>>>,
    alias_pool_init_lock: AsyncMutex<()>,
    owned_alias_pool: StdMutex<Option<Arc<dyn AliasPoolPort>>>,
    fronted: StdMutex<HashMap<u32, Arc<FrontedSessionRecord>>>,
    attaching: StdMutex<HashSet<u32>>,
    alias_directory: Arc<StdMutex<ReplyAliasDirectory>>,
}

/// Manages fronting local unbridged Claude Code sessions whenever this bridge holds the
/// coordinator role (`front-controller.ts`, `front-relay.ts`, `front-runtime.ts`).
pub struct DefaultCcPeerFront {
    inner: Arc<FrontInner>,
}

impl DefaultCcPeerFront {
    /// Creates an idle [`DefaultCcPeerFront`]. Does not create a `cc-peer` socket or spawn any
    /// timers until [`Self::start`] runs and the first poll interval elapses.
    #[must_use]
    pub fn new(options: DefaultCcPeerFrontOptions) -> Arc<Self> {
        let borrowed_peer = options.peer.clone();
        let injected_pool = options.alias_pool.clone();
        let inner = Arc::new(FrontInner {
            options,
            handle: tokio::runtime::Handle::current(),
            running: AtomicBool::new(false),
            poll_abort: StdMutex::new(None),
            tick_lock: AsyncMutex::new(()),
            peer_init_lock: AsyncMutex::new(()),
            owned_peer: StdMutex::new(None),
            alias_pool_init_lock: AsyncMutex::new(()),
            owned_alias_pool: StdMutex::new(None),
            fronted: StdMutex::new(HashMap::new()),
            attaching: StdMutex::new(HashSet::new()),
            alias_directory: Arc::new(StdMutex::new(ReplyAliasDirectory::new())),
        });

        if let Some(peer) = borrowed_peer {
            let weak = Arc::downgrade(&inner);
            peer.on_message(Arc::new(move |msg| {
                if let Some(strong) = weak.upgrade() {
                    handle_inbound_session_message(&strong, &msg);
                }
            }));
        }
        if let Some(pool) = injected_pool {
            let weak = Arc::downgrade(&inner);
            pool.on_message(Arc::new(move |msg| {
                if let Some(strong) = weak.upgrade() {
                    handle_inbound_alias_message(&strong, &msg);
                }
            }));
        }

        Arc::new(Self { inner })
    }

    /// Starts the periodic session discovery timer if not already running.
    ///
    /// Matches TS `CcPeerFront::start()`: does not fire an immediate tick on `start()`.
    pub fn start(&self) {
        if self.inner.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let period = Duration::from_millis(self.inner.options.poll_interval_ms.max(10));
        let weak = Arc::downgrade(&self.inner);
        let abort_handle = self
            .inner
            .handle
            .spawn(async move {
                let mut ticker = tokio::time::interval_at(Instant::now() + period, period);
                loop {
                    ticker.tick().await;
                    let Some(strong) = weak.upgrade() else {
                        break;
                    };
                    if !strong.running.load(Ordering::Acquire) {
                        break;
                    }
                    poll_tick(&strong).await;
                }
            })
            .abort_handle();
        *self
            .inner
            .poll_abort
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(abort_handle);
    }

    /// Runs one poll tick immediately (useful for deterministic unit/integration tests and
    /// controlled lifecycle verification).
    pub async fn tick_once(&self) {
        if !self.inner.running.load(Ordering::Acquire) {
            return;
        }
        poll_tick(&self.inner).await;
    }

    /// Returns PIDs of currently fronted sessions.
    #[must_use]
    pub fn fronted_pids(&self) -> Vec<u32> {
        let mut pids: Vec<u32> = self
            .inner
            .fronted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        pids.sort_unstable();
        pids
    }

    /// Stops periodic polling, detaches all currently fronted sessions, stops any owned `cc-peer`
    /// instance (never stopping a borrowed peer), and shuts down any active alias pool workers.
    pub async fn stop(&self) {
        self.inner.running.store(false, Ordering::Release);
        if let Some(handle) = self
            .inner
            .poll_abort
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }

        let _tick_guard = self.inner.tick_lock.lock().await;
        let records: Vec<Arc<FrontedSessionRecord>> = {
            let mut guard = self.inner.fronted.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, rec)| rec).collect()
        };
        for record in records {
            detach_fronted_record(&self.inner, &record).await;
        }

        let owned_peer = {
            self.inner
                .owned_peer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        };
        if let Some(owned_peer) = owned_peer {
            owned_peer.stop().await;
        }

        let owned_pool = {
            self.inner
                .owned_alias_pool
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        };
        if let Some(pool) = owned_pool {
            pool.stop_all().await;
        } else if let Some(ref injected_pool) = self.inner.options.alias_pool {
            injected_pool.stop_all().await;
        }

        if let Ok(mut dir) = self.inner.alias_directory.lock() {
            *dir = ReplyAliasDirectory::new();
        }
    }
}

impl Drop for FrontInner {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(handle) = self
            .poll_abort
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
    }
}

/// Handle returned by [`wire_default_cc_peer_front`] holding the coordinator-role bridge worker.
pub struct DefaultCcPeerFrontHandle {
    node: NativeMeshNode,
    front: Arc<DefaultCcPeerFront>,
    role_tx: StdMutex<Option<mpsc::UnboundedSender<bool>>>,
    worker: StdMutex<Option<JoinHandle<()>>>,
}

impl DefaultCcPeerFrontHandle {
    /// Returns the managed [`DefaultCcPeerFront`].
    #[must_use]
    pub fn front(&self) -> &Arc<DefaultCcPeerFront> {
        &self.front
    }

    /// Stops the role transition worker and tears down the front cleanly.
    pub async fn stop(&self) {
        self.node.set_on_coordinator_role_changed(None);
        let tx = self
            .role_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(tx);
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = worker {
            let _ = handle.await;
        }
        self.front.stop().await;
    }
}

impl Drop for DefaultCcPeerFrontHandle {
    fn drop(&mut self) {
        self.node.set_on_coordinator_role_changed(None);
        if let Ok(mut tx) = self.role_tx.lock() {
            tx.take();
        }
        if let Ok(mut worker) = self.worker.lock()
            && let Some(handle) = worker.take()
        {
            handle.abort();
        }
    }
}

/// Wires coordinator role changes on `node` to start/stop a [`DefaultCcPeerFront`] sequentially.
#[must_use]
pub fn wire_default_cc_peer_front(
    node: &NativeMeshNode,
    options: DefaultCcPeerFrontOptions,
) -> DefaultCcPeerFrontHandle {
    let front = DefaultCcPeerFront::new(options);
    let (tx, mut rx) = mpsc::unbounded_channel::<bool>();

    let front_worker = Arc::clone(&front);
    let worker = tokio::spawn(async move {
        while let Some(is_holder) = rx.recv().await {
            if is_holder {
                front_worker.start();
            } else {
                front_worker.stop().await;
            }
        }
    });

    let role_tx_cb = tx.clone();
    let front_role_cb = Arc::clone(&front);
    node.set_on_coordinator_role_changed(Some(Arc::new(move |is_holder| {
        if !is_holder {
            front_role_cb.inner.running.store(false, Ordering::Release);
        }
        let _ = role_tx_cb.send(is_holder);
    })));
    if node.holds_coordinator_role() {
        let _ = tx.send(true);
    }

    DefaultCcPeerFrontHandle {
        node: node.clone(),
        front,
        role_tx: StdMutex::new(Some(tx)),
        worker: StdMutex::new(Some(worker)),
    }
}

fn emit_front_error(inner: &FrontInner, msg: &str) {
    if let Some(ref on_error) = inner.options.on_error {
        on_error(msg);
    }
}

async fn ensure_shared_peer(
    inner: &Arc<FrontInner>,
) -> Result<Arc<dyn CcPeerClientPort>, CcPeerError> {
    if let Some(ref borrowed) = inner.options.peer {
        return Ok(Arc::clone(borrowed));
    }
    let _guard = inner.peer_init_lock.lock().await;
    if let Some(existing) = inner
        .owned_peer
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .cloned()
    {
        return Ok(existing);
    }

    let on_err = inner.options.on_error.clone();
    let created = NativeCcPeer::start(NativeCcPeerOptions {
        name: Some(inner.options.peer_name.clone()),
        session_id: None,
        kind: SessionKind::Bg,
        cwd: None,
        path_config: inner.options.cc_peer_path_config.clone(),
        on_error: on_err,
        ..NativeCcPeerOptions::default()
    })
    .await?;

    let weak = Arc::downgrade(inner);
    created.on_message(Arc::new(move |msg| {
        if let Some(strong) = weak.upgrade() {
            handle_inbound_session_message(&strong, &msg);
        }
    }));

    let port: Arc<dyn CcPeerClientPort> = created;
    *inner.owned_peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&port));
    Ok(port)
}

async fn ensure_alias_pool(inner: &Arc<FrontInner>) -> Arc<dyn AliasPoolPort> {
    if let Some(ref injected) = inner.options.alias_pool {
        return Arc::clone(injected);
    }
    let _guard = inner.alias_pool_init_lock.lock().await;
    if let Some(existing) = inner
        .owned_alias_pool
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .cloned()
    {
        return existing;
    }

    let pool: Arc<dyn AliasPoolPort> = ReExecAliasPool::new(ReExecAliasPoolOptions {
        path_config: inner.options.cc_peer_path_config.clone(),
        worker_exe: inner.options.worker_exe.clone(),
        on_error: inner.options.on_error.clone(),
    });
    let weak = Arc::downgrade(inner);
    pool.on_message(Arc::new(move |msg| {
        if let Some(strong) = weak.upgrade() {
            handle_inbound_alias_message(&strong, &msg);
        }
    }));
    *inner
        .owned_alias_pool
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&pool));
    pool
}

fn entry_to_summary(entry: &RegistryEntry) -> CcPeerRosterEntrySummary {
    CcPeerRosterEntrySummary {
        pid: entry.pid,
        cwd: entry.cwd.clone(),
        name: entry.name.clone(),
        version: Some(entry.version.clone()),
        messaging_socket_path: entry.messaging_socket_path.clone(),
    }
}

async fn poll_tick(inner: &Arc<FrontInner>) {
    let _tick_guard = inner.tick_lock.lock().await;
    if !inner.running.load(Ordering::Acquire) {
        return;
    }

    let peer = match ensure_shared_peer(inner).await {
        Ok(p) => p,
        Err(err) => {
            emit_front_error(inner, &err.to_string());
            return;
        }
    };
    let roster = match peer.roster().await {
        Ok(r) => r,
        Err(err) => {
            emit_front_error(inner, &err.to_string());
            return;
        }
    };

    let host = StdHost::new();
    let summaries: Vec<(usize, CcPeerRosterEntrySummary)> = roster
        .iter()
        .enumerate()
        .map(|(idx, entry)| (idx, entry_to_summary(entry)))
        .collect();
    let flat_summaries: Vec<CcPeerRosterEntrySummary> =
        summaries.iter().map(|(_, s)| s.clone()).collect();

    let data_dir = inner.options.data_dir.as_deref();
    let selected_summaries = select_sessions_to_front(&flat_summaries, |slot| {
        let mut scoped_slot = slot.clone();
        scoped_slot.data_dir = data_dir.map(str::to_owned);
        probe_slot_owner(&host, &scoped_slot).unwrap_or(None)
    });

    let mut selected_entries: Vec<RegistryEntry> = Vec::new();
    for sel in selected_summaries {
        if let Some(entry) = roster
            .iter()
            .find(|e| e.pid == sel.pid && e.messaging_socket_path == sel.messaging_socket_path)
            && !inner
                .options
                .exclude_session
                .as_ref()
                .is_some_and(|pred| pred(entry))
        {
            selected_entries.push(entry.clone());
        }
    }
    // Attach order decides which session of a folder runs with the folder's identity, so the oldest comes first whichever bridge serves the front.
    selected_entries.sort_by_key(|entry| (entry.started_at, entry.pid));

    let roster_pids: HashSet<u32> = roster.iter().map(|e| e.pid).collect();
    let selected_pids: HashSet<u32> = selected_entries.iter().map(|e| e.pid).collect();

    let to_detach: Vec<Arc<FrontedSessionRecord>> = {
        let mut fronted = inner.fronted.lock().unwrap_or_else(|e| e.into_inner());
        let stale_pids: Vec<u32> = fronted
            .keys()
            .copied()
            .filter(|pid| !roster_pids.contains(pid) || !selected_pids.contains(pid))
            .collect();
        let mut detached = Vec::with_capacity(stale_pids.len());
        for pid in stale_pids {
            if let Some(rec) = fronted.remove(&pid) {
                detached.push(rec);
            }
        }
        detached
    };
    for rec in to_detach {
        detach_fronted_record(inner, &rec).await;
    }
    for rec in take_heirs_of_folder_identities(inner, &selected_entries) {
        detach_fronted_record(inner, &rec).await;
    }

    for entry in selected_entries {
        if !inner.running.load(Ordering::Acquire) {
            break;
        }
        let skip = {
            let fronted = inner.fronted.lock().unwrap_or_else(|e| e.into_inner());
            let mut attaching = inner.attaching.lock().unwrap_or_else(|e| e.into_inner());
            if fronted.contains_key(&entry.pid) || attaching.contains(&entry.pid) {
                true
            } else {
                attaching.insert(entry.pid);
                false
            }
        };
        if skip {
            continue;
        }

        let attach_result = attach_session(inner, &entry, &peer).await;
        inner
            .attaching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&entry.pid);

        match attach_result {
            Ok(record) => {
                if !inner.running.load(Ordering::Acquire) {
                    detach_fronted_record(inner, &record).await;
                    break;
                }
                inner
                    .fronted
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(entry.pid, record);
            }
            Err(err) => {
                emit_front_error(inner, &err);
            }
        }
    }
}

/// Removes, for each folder whose identity no fronted session runs with, the first of `entries` that is fronted from it, so that this tick attaches that session again with the folder's identity.
///
/// Mail and grants addressed to the folder's identity would otherwise reach nobody while a session is still open there.
fn take_heirs_of_folder_identities(
    inner: &FrontInner,
    entries: &[RegistryEntry],
) -> Vec<Arc<FrontedSessionRecord>> {
    let mut fronted = inner.fronted.lock().unwrap_or_else(|e| e.into_inner());
    let mut held: HashSet<String> = fronted
        .values()
        .filter(|rec| rec.holds_folder_identity())
        .map(|rec| rec.folder_device_id.clone())
        .collect();
    let mut heirs = Vec::new();
    for entry in entries {
        let is_heir = fronted
            .get(&entry.pid)
            .is_some_and(|rec| held.insert(rec.folder_device_id.clone()));
        if is_heir && let Some(rec) = fronted.remove(&entry.pid) {
            heirs.push(rec);
        }
    }
    heirs
}

async fn attach_session(
    inner: &Arc<FrontInner>,
    entry: &RegistryEntry,
    peer: &Arc<dyn CcPeerClientPort>,
) -> Result<Arc<FrontedSessionRecord>, String> {
    let slot = compute_front_slot(&entry.cwd, inner.options.data_dir.as_deref());
    let host = StdHost::new();
    let mut slot_store = SlotStore::new();
    let folder_identity =
        load_identity_for_front(&mut slot_store, &host, &slot).map_err(|e| e.to_string())?;
    let folder_device_id = hex_encode_lower(&folder_identity.device_id);
    let folder_identity_in_use = inner
        .fronted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|rec| rec.node.peer_id() == folder_device_id);
    // Two nodes with one device id are one peer to everybody else, so only one session of a folder can run with the folder's identity.
    let identity = if folder_identity_in_use {
        generate_identity(&host).map_err(|e| e.message)?
    } else {
        folder_identity
    };

    let node_options = MeshNodeOptions {
        coordinator_port: inner.options.coordinator_port,
        hub_url: inner.options.hub_url.clone(),
        first_contact_port: None,
        slot: Some(slot.clone()),
        ..MeshNodeOptions::default()
    };

    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = node_options;
    cfg.cc_peer_version = Some(CC_PEER_VERSION.to_owned());
    cfg.attach_groups(inner.options.data_dir.as_deref())?;

    let err_cb = inner.options.on_error.clone();
    let weak_inner = Arc::downgrade(inner);
    let callbacks = NativeMeshCallbacks {
        on_error: err_cb.map(|cb| -> Arc<dyn Fn(&str) + Send + Sync> {
            Arc::new(move |msg| {
                if weak_inner
                    .upgrade()
                    .is_some_and(|st| st.running.load(Ordering::Acquire))
                {
                    cb(msg);
                }
            })
        }),
        ..NativeMeshCallbacks::default()
    };

    let node = NativeMeshNode::new(cfg, callbacks)?;
    if folder_identity_in_use {
        // The slot file's room and group tokens are bound to the folder's key and belong to the session that runs with it.
        node.mark_slot_ephemeral(&slot)?;
    }
    match attach_session_inner(inner, &node, entry, peer, folder_device_id).await {
        Ok(record) => Ok(record),
        Err(err) => {
            node.shutdown().await;
            Err(err)
        }
    }
}

async fn attach_session_inner(
    inner: &Arc<FrontInner>,
    node: &NativeMeshNode,
    entry: &RegistryEntry,
    peer: &Arc<dyn CcPeerClientPort>,
    folder_device_id: String,
) -> Result<Arc<FrontedSessionRecord>, String> {
    node.init().await?;

    let agent_name = default_session_name(entry.name.as_deref(), entry.pid);
    let agent = node
        .register_agent(&RegisterAgentInput {
            name: agent_name,
            harness: CC_PEER_FRONT_HARNESS.to_owned(),
            cwd: entry.cwd.clone(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .map_err(|e| e.to_string())?;

    let room_plan = plan_project_room(StdHost::new().path_style(), &agent.id, &entry.cwd)
        .map_err(|e| e.to_string())?;
    if let Some(existing) = node.get_room(&room_plan.room_id) {
        if !existing.members.iter().any(|m| m == &agent.id) {
            node.join_room(&room_plan.room_id, &agent.id)
                .await
                .map_err(|e| e.to_string())?;
        }
    } else {
        node.create_room(
            &room_plan.local_name,
            RoomType::Public,
            &agent.id,
            &room_plan.description,
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    let inner_cb = Arc::clone(inner);
    let peer_cb = Arc::clone(peer);
    let peer_name = inner.options.peer_name.clone();
    let session_pid = entry.pid;
    let handle = inner.handle.clone();

    node.set_on_delivery(Some(Arc::new(move |_target_id, event| {
        let inner_delivery = Arc::clone(&inner_cb);
        let peer_delivery = Arc::clone(&peer_cb);
        let peer_name_delivery = peer_name.clone();
        let event_owned = event.clone();
        handle.spawn(async move {
            deliver_event_to_session(
                &inner_delivery,
                &peer_delivery,
                &peer_name_delivery,
                session_pid,
                &event_owned,
            )
            .await;
        });
    })));

    let queued = node.drain_delivery(&agent.id).await;
    for event in queued {
        deliver_event_to_session(inner, peer, &inner.options.peer_name, entry.pid, &event).await;
    }
    node.flush_outbound(Duration::from_secs(2)).await;

    Ok(Arc::new(FrontedSessionRecord {
        pid: entry.pid,
        cwd: entry.cwd.clone(),
        messaging_socket_path: entry.messaging_socket_path.clone(),
        agent_id: agent.id,
        room_id: room_plan.room_id,
        folder_device_id,
        node: node.clone(),
    }))
}

async fn deliver_event_to_session(
    inner: &Arc<FrontInner>,
    peer: &Arc<dyn CcPeerClientPort>,
    peer_name: &str,
    session_pid: u32,
    event: &DeliveryEvent,
) {
    let body = format_cc_peer_delivery(event, peer_name);
    let target_ref = PeerRef::Pid(session_pid);

    let Some(reply_target) = reply_target_for_event(event) else {
        if let Err(err) = peer.send(&target_ref, &body, default_send_options()).await {
            emit_front_error(inner, &err.to_string());
        }
        return;
    };

    let alias_name = {
        let mut dir = inner
            .alias_directory
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        dir.ensure(&reply_target.correspondent_id, reply_target.context)
    };

    let pool = ensure_alias_pool(inner).await;
    if let Err(err) = pool.send(&alias_name, &target_ref, &body).await {
        emit_front_error(inner, &err.to_string());
        let fallback = format_alias_start_fallback_body(&body, &reply_target.correspondent_id);
        let _ = peer
            .send(&target_ref, &fallback, default_send_options())
            .await;
    }
}

async fn detach_fronted_record(inner: &FrontInner, record: &FrontedSessionRecord) {
    record.node.set_on_delivery(None);
    record.node.set_agent_offline(&record.agent_id).await;
    record.node.shutdown().await;
    let _ = inner;
}

fn find_fronted_record_by_from(
    inner: &FrontInner,
    from: Option<&str>,
) -> Option<Arc<FrontedSessionRecord>> {
    let fronted = inner.fronted.lock().unwrap_or_else(|e| e.into_inner());
    let records: Vec<Arc<FrontedSessionRecord>> = fronted.values().cloned().collect();
    let sockets: Vec<&str> = records
        .iter()
        .map(|r| r.messaging_socket_path.as_str())
        .collect();
    let idx = match_inbound_session_index(&sockets, from)?;
    Some(Arc::clone(&records[idx]))
}

fn handle_inbound_session_message(inner: &Arc<FrontInner>, msg: &InboundMessage) {
    if !inner.running.load(Ordering::Acquire) {
        return;
    }
    let Some(record) = find_fronted_record_by_from(inner, msg.from.as_deref()) else {
        return;
    };
    let peer = match inner.options.peer.clone().or_else(|| {
        inner
            .owned_peer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }) {
        Some(p) => p,
        None => return,
    };

    let msg_owned = msg.clone();
    let inner_task = Arc::clone(inner);
    inner.handle.spawn(async move {
        let ctx = CommsContext {
            agent_id: record.agent_id.clone(),
            harness: CC_PEER_FRONT_HARNESS.to_owned(),
            cwd: record.cwd.clone(),
            pid: std::process::id(),
        };
        if let Some(decision) = parse_approval_command(&msg_owned.body) {
            let outcome = record
                .node
                .execute_comms_action(&ctx, approval_command_to_action(decision))
                .await;
            if let Err(err) = peer
                .send(
                    &PeerRef::Pid(record.pid),
                    &outcome.content,
                    default_send_options(),
                )
                .await
            {
                emit_front_error(&inner_task, &err.to_string());
            }
            return;
        }

        let content = format_cc_peer_inbound_message(
            msg_owned.from_name.as_deref(),
            msg_owned.from.as_deref(),
            &msg_owned.body,
        );
        let outcome = record
            .node
            .execute_comms_action(
                &ctx,
                CommsAction::Send {
                    target: record.room_id.clone(),
                    content,
                    reply_to: None,
                    streaming_behavior: None,
                },
            )
            .await;
        if outcome.is_error {
            let notice = format_project_room_refusal(&record.room_id, &outcome.content);
            let _ = peer
                .send(&PeerRef::Pid(record.pid), &notice, default_send_options())
                .await;
        }
    });
}

fn handle_inbound_alias_message(inner: &Arc<FrontInner>, alias_msg: &AliasMessage) {
    if !inner.running.load(Ordering::Acquire) {
        return;
    }
    let Some(record) = find_fronted_record_by_from(inner, alias_msg.message.from.as_deref()) else {
        return;
    };
    let peer = match inner.options.peer.clone().or_else(|| {
        inner
            .owned_peer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }) {
        Some(p) => p,
        None => return,
    };

    let resolved = {
        let dir = inner
            .alias_directory
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let correspondent = dir.correspondent_for(&alias_msg.alias).map(str::to_owned);
        let context = dir.context_for(&alias_msg.alias).cloned();
        correspondent.zip(context)
    };

    let alias_name = alias_msg.alias.clone();
    let body = alias_msg.message.body.clone();
    inner.handle.spawn(async move {
        let Some((correspondent_id, context)) = resolved else {
            let notice = format_stale_alias_notice(&alias_name);
            let _ = peer
                .send(&PeerRef::Pid(record.pid), &notice, default_send_options())
                .await;
            return;
        };

        let ctx = CommsContext {
            agent_id: record.agent_id.clone(),
            harness: CC_PEER_FRONT_HARNESS.to_owned(),
            cwd: record.cwd.clone(),
            pid: std::process::id(),
        };
        let action = match context {
            ReplyContext::Dm => CommsAction::Dm {
                target: correspondent_id.clone(),
                content: body,
                streaming_behavior: None,
            },
            ReplyContext::Room { ref room } => CommsAction::Send {
                target: room.clone(),
                content: body,
                reply_to: None,
                streaming_behavior: None,
            },
        };
        let outcome = record.node.execute_comms_action(&ctx, action).await;
        if outcome.is_error {
            let notice =
                format_alias_reply_error_notice(&context, &correspondent_id, &outcome.content);
            let _ = peer
                .send(&PeerRef::Pid(record.pid), &notice, default_send_options())
                .await;
        }
    });
}
