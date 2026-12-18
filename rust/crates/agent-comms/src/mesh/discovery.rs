//! Mesh discovery manager and backends (`mdns` UDP broadcast beacon & `tailscale` probe) (`#517`).
//!
//! Mirrors `src/core/discovery.ts`, `discovery-default.ts`, `discovery-mdns.ts`, and
//! `discovery-tailscale.ts` and implements [`agent_comms_core::tool::ToolDiscovery`].

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read as _;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use agent_comms_core::comms_store::StoreError;
use agent_comms_core::nanoid::{DEFAULT_NANOID_SIZE, nanoid};
use agent_comms_core::tool::ToolDiscovery;
use agent_comms_core::tool_format::DiscoveredMeshInput;
use agent_comms_types::MeshVisibility;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::MissedTickBehavior;

use crate::std_host::StdHost;

use super::first_contact::{
    BROADCAST_ADDRESS, FIRST_CONTACT_GROUP, FIRST_CONTACT_INTERVAL_MS, FIRST_CONTACT_PORT,
};
use super::udp_shared::bind_first_contact_udp_v4;

const DEFAULT_MDNS_DISCOVER_TIMEOUT_MS: u64 = 5_000;
const TAILSCALE_COORDINATOR_PORT: u16 = 19876;
const TAILSCALE_API_PORT: u16 = 49156;
const TAILSCALE_TCP_PROBE_TIMEOUT_MS: u64 = 500;
const TAILSCALE_LOCAL_API_TIMEOUT_MS: u64 = 5_000;
const TAILSCALE_CLI_TIMEOUT_MS: u64 = 5_000;
const TAILSCALE_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const UDP_RECV_BUF_BYTES: usize = 65_535;

/// Discovered mesh coordinator entry returned by a [`DiscoveryBackend`] or [`DiscoveryManager`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredMesh {
    pub host: String,
    pub port: u16,
    pub name: String,
    pub agent_count: Option<u64>,
    pub policies: Option<Vec<String>>,
}

/// Information disclosure policy advertised by a discovery backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvertisePolicy {
    Full,
    NameOnly,
}

/// Options supplied to `advertise` / `start_advertising`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvertiseOptions {
    pub name: String,
    pub port: u16,
    pub adapter: Option<String>,
    pub policy: Option<AdvertisePolicy>,
}

/// Contract implemented by discovery backends (`mdns`, `tailscale`, or test doubles).
#[async_trait::async_trait]
pub trait DiscoveryBackend: Send + Sync {
    fn name(&self) -> &str;
    async fn start_advertising(&self, opts: &AdvertiseOptions) -> Result<String, String>;
    async fn stop_advertising(&self, id: &str) -> Result<(), String>;
    async fn discover(&self, timeout_ms: Option<u64>) -> Result<Vec<DiscoveredMesh>, String>;
    async fn stop(&self) -> Result<(), String>;
}

#[derive(Clone)]
struct ActiveAdvertisement {
    backend_name: String,
    backend_id: String,
    opts: AdvertiseOptions,
}

#[derive(Clone)]
struct PausedAdvertisement {
    backend_name: String,
    opts: AdvertiseOptions,
}

type PausedActiveItem = (
    String,
    ActiveAdvertisement,
    Option<Arc<dyn DiscoveryBackend>>,
);

struct DiscoveryState {
    backends: Vec<(String, Arc<dyn DiscoveryBackend>)>,
    active_advertisements: HashMap<String, ActiveAdvertisement>,
    paused_advertisements: HashMap<String, PausedAdvertisement>,
    mesh_visibility: MeshVisibility,
    per_adapter_visibility: HashMap<String, MeshVisibility>,
}

impl Default for DiscoveryState {
    fn default() -> Self {
        Self {
            backends: Vec::new(),
            active_advertisements: HashMap::new(),
            paused_advertisements: HashMap::new(),
            mesh_visibility: MeshVisibility::Discoverable,
            per_adapter_visibility: HashMap::new(),
        }
    }
}

/// Opt-in tool-facing discovery manager handling visibility transitions (`discoverable`,
/// `quiet`, `dark`), stable advertisement IDs across pause/resume, and result deduplication.
pub struct DiscoveryManager {
    state: StdMutex<DiscoveryState>,
    lifecycle_lock: AsyncMutex<()>,
}

impl Default for DiscoveryManager {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for DiscoveryManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock_state();
        let names: Vec<&str> = state.backends.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("DiscoveryManager")
            .field("backends", &names)
            .field("mesh_visibility", &state.mesh_visibility)
            .field("active_count", &state.active_advertisements.len())
            .field("paused_count", &state.paused_advertisements.len())
            .finish()
    }
}

impl DiscoveryManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: StdMutex::new(DiscoveryState::default()),
            lifecycle_lock: AsyncMutex::new(()),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, DiscoveryState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Registers or replaces a backend under `backend.name()`.
    pub fn register_backend(&self, backend: Arc<dyn DiscoveryBackend>) {
        let mut state = self.lock_state();
        let name = backend.name().to_owned();
        if let Some(slot) = state.backends.iter_mut().find(|(n, _)| n == &name) {
            slot.1 = backend;
        } else {
            state.backends.push((name, backend));
        }
    }

    fn backend_by_name(&self, name: &str) -> Result<Arc<dyn DiscoveryBackend>, String> {
        let state = self.lock_state();
        if let Some((_, backend)) = state.backends.iter().find(|(n, _)| n == name) {
            return Ok(Arc::clone(backend));
        }
        let available: Vec<&str> = state.backends.iter().map(|(n, _)| n.as_str()).collect();
        Err(format!(
            "Unknown discovery backend: \"{name}\". Available: {}",
            available.join(", ")
        ))
    }

    /// Starts advertising on `backend_name` and returns a stable external advertisement ID.
    ///
    /// # Errors
    ///
    /// Returns an error if `backend_name` is unknown, the backend rejects startup, or ID minting fails.
    pub async fn advertise(
        &self,
        backend_name: &str,
        opts: &AdvertiseOptions,
    ) -> Result<String, String> {
        let _guard = self.lifecycle_lock.lock().await;
        let backend = self.backend_by_name(backend_name)?;
        let backend_id = backend.start_advertising(opts).await?;
        let id = nanoid(&StdHost::new(), DEFAULT_NANOID_SIZE).map_err(|e| e.to_string())?;
        let mut state = self.lock_state();
        state.active_advertisements.insert(
            id.clone(),
            ActiveAdvertisement {
                backend_name: backend_name.to_owned(),
                backend_id,
                opts: opts.clone(),
            },
        );
        Ok(id)
    }

    /// Stops a previously started advertisement identified by its external `id`.
    ///
    /// # Errors
    ///
    /// Propagates errors from the owning backend's `stop_advertising`.
    pub async fn stop_advertising(&self, id: &str) -> Result<(), String> {
        let _guard = self.lifecycle_lock.lock().await;
        let active = {
            let state = self.lock_state();
            let Some(active) = state.active_advertisements.get(id).cloned() else {
                return Ok(());
            };
            let backend = state
                .backends
                .iter()
                .find(|(n, _)| n == &active.backend_name)
                .map(|(_, b)| Arc::clone(b));
            (active, backend)
        };
        let Some(backend) = active.1 else {
            return Ok(());
        };
        backend.stop_advertising(&active.0.backend_id).await?;
        self.lock_state().active_advertisements.remove(id);
        Ok(())
    }

    /// Stops every backend and clears all active and paused advertisements.
    pub async fn stop(&self) {
        let _guard = self.lifecycle_lock.lock().await;
        let backends: Vec<Arc<dyn DiscoveryBackend>> = {
            let mut state = self.lock_state();
            state.active_advertisements.clear();
            state.paused_advertisements.clear();
            state.backends.iter().map(|(_, b)| Arc::clone(b)).collect()
        };
        for backend in backends {
            let _ = backend.stop().await;
        }
    }

    /// Updates global visibility or a per-adapter override, pausing/resuming advertisements and
    /// stopping backend sockets when moving to `dark`.
    ///
    /// # Errors
    ///
    /// Propagates errors when resuming previously paused advertisements.
    pub async fn set_visibility(
        &self,
        level: MeshVisibility,
        adapter: Option<&str>,
    ) -> Result<(), String> {
        let _guard = self.lifecycle_lock.lock().await;
        if let Some(adapter_name) = adapter {
            return self
                .set_adapter_visibility_locked(adapter_name, level)
                .await;
        }

        let prev = {
            let mut state = self.lock_state();
            let prev = state.mesh_visibility;
            state.mesh_visibility = level;
            prev
        };
        if prev == level {
            return Ok(());
        }

        match level {
            MeshVisibility::Quiet => {
                self.pause_all_advertisements_locked().await;
                Ok(())
            }
            MeshVisibility::Dark => {
                self.pause_all_advertisements_locked().await;
                self.stop_all_backends_locked().await;
                Ok(())
            }
            MeshVisibility::Discoverable => self.resume_all_advertisements_locked().await,
        }
    }

    /// Returns global visibility or the effective visibility for `adapter`.
    #[must_use]
    pub fn get_visibility(&self, adapter: Option<&str>) -> MeshVisibility {
        let state = self.lock_state();
        if let Some(adapter_name) = adapter {
            state
                .per_adapter_visibility
                .get(adapter_name)
                .copied()
                .unwrap_or(state.mesh_visibility)
        } else {
            state.mesh_visibility
        }
    }

    /// Returns whether an external advertisement ID is currently paused by a visibility change.
    #[must_use]
    pub fn is_paused(&self, id: &str) -> bool {
        self.lock_state().paused_advertisements.contains_key(id)
    }

    /// Discovers meshes across `backend_name` (or all active non-`dark` backends), deduplicating
    /// by `host:port`.
    ///
    /// # Errors
    ///
    /// Propagates errors returned by any queried backend.
    pub async fn discover(
        &self,
        backend_name: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<Vec<DiscoveredMesh>, String> {
        let targets: Vec<Arc<dyn DiscoveryBackend>> = {
            let state = self.lock_state();
            let candidate_names: Vec<(String, Arc<dyn DiscoveryBackend>)> = match backend_name {
                Some(name) => state
                    .backends
                    .iter()
                    .find(|(n, _)| n == name)
                    .cloned()
                    .into_iter()
                    .collect(),
                None => state.backends.clone(),
            };
            candidate_names
                .into_iter()
                .filter(|(name, _)| {
                    let vis = state
                        .per_adapter_visibility
                        .get(name)
                        .copied()
                        .unwrap_or(state.mesh_visibility);
                    vis != MeshVisibility::Dark
                })
                .map(|(_, b)| b)
                .collect()
        };

        let mut per_backend_results: Vec<Option<Vec<DiscoveredMesh>>> = vec![None; targets.len()];
        let mut join_set: JoinSet<(usize, Result<Vec<DiscoveredMesh>, String>)> = JoinSet::new();
        for (idx, backend) in targets.into_iter().enumerate() {
            join_set.spawn(async move {
                let res = backend.discover(timeout_ms).await;
                (idx, res)
            });
        }
        while let Some(joined) = join_set.join_next().await {
            let (idx, res) = joined.map_err(|err| err.to_string())?;
            per_backend_results[idx] = Some(res?);
        }

        let mut seen = HashSet::new();
        let mut deduped = Vec::new();
        for meshes in per_backend_results.into_iter().flatten() {
            for mesh in meshes {
                let key = format!("{}:{}", mesh.host, mesh.port);
                if seen.insert(key) {
                    deduped.push(mesh);
                }
            }
        }
        Ok(deduped)
    }

    async fn set_adapter_visibility_locked(
        &self,
        adapter: &str,
        level: MeshVisibility,
    ) -> Result<(), String> {
        let (prev, backend) = {
            let mut state = self.lock_state();
            let prev = state
                .per_adapter_visibility
                .get(adapter)
                .copied()
                .unwrap_or(state.mesh_visibility);
            state
                .per_adapter_visibility
                .insert(adapter.to_owned(), level);
            let backend = state
                .backends
                .iter()
                .find(|(n, _)| n == adapter)
                .map(|(_, b)| Arc::clone(b));
            (prev, backend)
        };
        if prev == level {
            return Ok(());
        }
        match level {
            MeshVisibility::Quiet => {
                self.pause_advertisements_for_backend_locked(adapter).await;
                Ok(())
            }
            MeshVisibility::Dark => {
                self.pause_advertisements_for_backend_locked(adapter).await;
                if let Some(b) = backend {
                    let _ = b.stop().await;
                }
                Ok(())
            }
            MeshVisibility::Discoverable => {
                self.resume_advertisements_for_backend_locked(adapter).await
            }
        }
    }

    async fn pause_all_advertisements_locked(&self) {
        let items: Vec<PausedActiveItem> = {
            let mut state = self.lock_state();
            let active = std::mem::take(&mut state.active_advertisements);
            let mut out = Vec::with_capacity(active.len());
            for (id, entry) in active {
                state.paused_advertisements.insert(
                    id.clone(),
                    PausedAdvertisement {
                        backend_name: entry.backend_name.clone(),
                        opts: entry.opts.clone(),
                    },
                );
                let backend = state
                    .backends
                    .iter()
                    .find(|(n, _)| n == &entry.backend_name)
                    .map(|(_, b)| Arc::clone(b));
                out.push((id, entry, backend));
            }
            out
        };
        for (_, entry, backend) in items {
            if let Some(b) = backend {
                let _ = b.stop_advertising(&entry.backend_id).await;
            }
        }
    }

    async fn pause_advertisements_for_backend_locked(&self, backend_name: &str) {
        let items: Vec<(String, ActiveAdvertisement)> = {
            let mut state = self.lock_state();
            let matching_ids: Vec<String> = state
                .active_advertisements
                .iter()
                .filter(|(_, entry)| entry.backend_name == backend_name)
                .map(|(id, _)| id.clone())
                .collect();
            let mut out = Vec::with_capacity(matching_ids.len());
            for id in matching_ids {
                if let Some(entry) = state.active_advertisements.remove(&id) {
                    state.paused_advertisements.insert(
                        id.clone(),
                        PausedAdvertisement {
                            backend_name: backend_name.to_owned(),
                            opts: entry.opts.clone(),
                        },
                    );
                    out.push((id, entry));
                }
            }
            out
        };
        let backend = {
            let state = self.lock_state();
            state
                .backends
                .iter()
                .find(|(n, _)| n == backend_name)
                .map(|(_, b)| Arc::clone(b))
        };
        if let Some(b) = backend {
            for (_, entry) in items {
                let _ = b.stop_advertising(&entry.backend_id).await;
            }
        }
    }

    async fn stop_all_backends_locked(&self) {
        let backends: Vec<Arc<dyn DiscoveryBackend>> = {
            let state = self.lock_state();
            state.backends.iter().map(|(_, b)| Arc::clone(b)).collect()
        };
        for backend in backends {
            let _ = backend.stop().await;
        }
    }

    async fn resume_all_advertisements_locked(&self) -> Result<(), String> {
        let paused: Vec<(String, PausedAdvertisement)> = {
            let mut state = self.lock_state();
            let map = std::mem::take(&mut state.paused_advertisements);
            map.into_iter().collect()
        };
        for (idx, (id, entry)) in paused.iter().enumerate() {
            let backend = {
                let state = self.lock_state();
                state
                    .backends
                    .iter()
                    .find(|(n, _)| n == &entry.backend_name)
                    .map(|(_, b)| Arc::clone(b))
            };
            let Some(b) = backend else {
                continue;
            };
            match b.start_advertising(&entry.opts).await {
                Ok(backend_id) => {
                    self.lock_state().active_advertisements.insert(
                        id.clone(),
                        ActiveAdvertisement {
                            backend_name: entry.backend_name.clone(),
                            backend_id,
                            opts: entry.opts.clone(),
                        },
                    );
                }
                Err(err) => {
                    let mut state = self.lock_state();
                    for (rem_id, rem_entry) in &paused[idx..] {
                        state
                            .paused_advertisements
                            .insert(rem_id.clone(), rem_entry.clone());
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    async fn resume_advertisements_for_backend_locked(
        &self,
        backend_name: &str,
    ) -> Result<(), String> {
        let paused: Vec<(String, PausedAdvertisement)> = {
            let mut state = self.lock_state();
            let ids: Vec<String> = state
                .paused_advertisements
                .iter()
                .filter(|(_, entry)| entry.backend_name == backend_name)
                .map(|(id, _)| id.clone())
                .collect();
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(entry) = state.paused_advertisements.remove(&id) {
                    out.push((id, entry));
                }
            }
            out
        };
        let backend = {
            let state = self.lock_state();
            state
                .backends
                .iter()
                .find(|(n, _)| n == backend_name)
                .map(|(_, b)| Arc::clone(b))
        };
        let Some(b) = backend else {
            return Ok(());
        };
        for (idx, (id, entry)) in paused.iter().enumerate() {
            match b.start_advertising(&entry.opts).await {
                Ok(backend_id) => {
                    self.lock_state().active_advertisements.insert(
                        id.clone(),
                        ActiveAdvertisement {
                            backend_name: backend_name.to_owned(),
                            backend_id,
                            opts: entry.opts.clone(),
                        },
                    );
                }
                Err(err) => {
                    let mut state = self.lock_state();
                    for (rem_id, rem_entry) in &paused[idx..] {
                        state
                            .paused_advertisements
                            .insert(rem_id.clone(), rem_entry.clone());
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }
}

fn to_discovered_mesh_input(mesh: DiscoveredMesh) -> DiscoveredMeshInput {
    DiscoveredMeshInput {
        host: mesh.host,
        port: f64::from(mesh.port),
        name: mesh.name,
        agent_count: mesh.agent_count.map(|n| n as f64),
    }
}

#[async_trait::async_trait(?Send)]
impl ToolDiscovery for DiscoveryManager {
    async fn discover(
        &self,
        backend_name: Option<&str>,
    ) -> Result<Vec<DiscoveredMeshInput>, StoreError> {
        let meshes = DiscoveryManager::discover(self, backend_name, None)
            .await
            .map_err(StoreError::InvalidRecord)?;
        Ok(meshes.into_iter().map(to_discovered_mesh_input).collect())
    }

    async fn advertise(
        &self,
        method: &str,
        name: &str,
        port: f64,
        adapter: Option<&str>,
    ) -> Result<String, StoreError> {
        if !port.is_finite() || port.fract() != 0.0 || port < 1.0 || port > f64::from(u16::MAX) {
            return Err(StoreError::InvalidRecord(format!(
                "Invalid advertise port: {port}"
            )));
        }
        let opts = AdvertiseOptions {
            name: name.to_owned(),
            port: port as u16,
            adapter: adapter.map(str::to_owned),
            policy: None,
        };
        DiscoveryManager::advertise(self, method, &opts)
            .await
            .map_err(StoreError::InvalidRecord)
    }

    async fn stop_advertising(&self, id: &str) -> Result<(), StoreError> {
        DiscoveryManager::stop_advertising(self, id)
            .await
            .map_err(StoreError::InvalidRecord)
    }
}

// ---------------------------------------------------------------------------
// mDNS (UDP broadcast beacon) backend
// ---------------------------------------------------------------------------

/// Configuration for [`MdnsDiscoveryBackend`].
#[derive(Clone, Debug)]
pub struct MdnsDiscoveryBackendOptions {
    pub port: u16,
    pub beacon_interval_ms: u64,
    pub default_discover_timeout_ms: u64,
    pub broadcast_address: Ipv4Addr,
}

impl Default for MdnsDiscoveryBackendOptions {
    fn default() -> Self {
        Self {
            port: FIRST_CONTACT_PORT,
            beacon_interval_ms: FIRST_CONTACT_INTERVAL_MS,
            default_discover_timeout_ms: DEFAULT_MDNS_DISCOVER_TIMEOUT_MS,
            broadcast_address: BROADCAST_ADDRESS,
        }
    }
}

type UdpDatagramSender = mpsc::UnboundedSender<(Vec<u8>, SocketAddr)>;
type MdnsListenerMap = Arc<StdMutex<HashMap<u64, UdpDatagramSender>>>;

struct MdnsSocketHandle {
    socket: Arc<UdpSocket>,
    recv_task: JoinHandle<()>,
}

struct MdnsInner {
    current_payload: Option<Vec<u8>>,
    beacon_task: Option<JoinHandle<()>>,
    socket: Option<MdnsSocketHandle>,
    next_listener_id: u64,
    listeners: MdnsListenerMap,
}

/// UDP broadcast beacon backend named `"mdns"` matching TypeScript `MdnsDiscoveryBackend`.
///
/// Concurrent `advertise` and `discover` calls share a single UDPv4 socket bound with
/// `SO_REUSEADDR` and `SO_REUSEPORT` (on Unix). A failed bind cleans up immediately without
/// leaving an open socket handle.
pub struct MdnsDiscoveryBackend {
    opts: MdnsDiscoveryBackendOptions,
    inner: AsyncMutex<MdnsInner>,
    open_sockets: Arc<AtomicUsize>,
    created_sockets: Arc<AtomicUsize>,
}

impl Default for MdnsDiscoveryBackend {
    fn default() -> Self {
        Self::new(MdnsDiscoveryBackendOptions::default())
    }
}

impl MdnsDiscoveryBackend {
    #[must_use]
    pub fn new(opts: MdnsDiscoveryBackendOptions) -> Self {
        Self {
            opts,
            inner: AsyncMutex::new(MdnsInner {
                current_payload: None,
                beacon_task: None,
                socket: None,
                next_listener_id: 1,
                listeners: Arc::new(StdMutex::new(HashMap::new())),
            }),
            open_sockets: Arc::new(AtomicUsize::new(0)),
            created_sockets: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Number of currently bound UDP sockets held by this backend (`0` or `1`).
    #[must_use]
    pub fn open_socket_count(&self) -> usize {
        self.open_sockets.load(Ordering::SeqCst)
    }

    /// Cumulative number of sockets bound across the lifetime of this backend.
    #[must_use]
    pub fn created_socket_count(&self) -> usize {
        self.created_sockets.load(Ordering::SeqCst)
    }

    fn ensure_socket_locked(&self, inner: &mut MdnsInner) -> Result<Arc<UdpSocket>, String> {
        if let Some(handle) = &inner.socket {
            return Ok(Arc::clone(&handle.socket));
        }

        let (udp, _multicast_err) = bind_first_contact_udp_v4(self.opts.port, FIRST_CONTACT_GROUP)
            .map_err(|err| err.to_string())?;
        let socket = Arc::new(udp);
        self.created_sockets.fetch_add(1, Ordering::SeqCst);
        self.open_sockets.fetch_add(1, Ordering::SeqCst);

        let rx_sock = Arc::clone(&socket);
        let listeners = Arc::clone(&inner.listeners);
        let recv_task = tokio::spawn(async move {
            let mut buf = vec![0u8; UDP_RECV_BUF_BYTES];
            loop {
                match rx_sock.recv_from(&mut buf).await {
                    Ok((len, src)) => {
                        let pkt = buf[..len].to_vec();
                        let targets: Vec<UdpDatagramSender> = {
                            let guard = listeners
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard.values().cloned().collect()
                        };
                        for tx in targets {
                            let _ = tx.send((pkt.clone(), src));
                        }
                    }
                    Err(_) => {
                        // Match TypeScript `socket.on("error", () => undefined)`: a bound UDP
                        // socket stays open across transient ICMP / network errors.
                    }
                }
            }
        });

        inner.socket = Some(MdnsSocketHandle {
            socket: Arc::clone(&socket),
            recv_task,
        });
        Ok(socket)
    }

    fn start_beacon_locked(&self, inner: &mut MdnsInner, socket: Arc<UdpSocket>) {
        if let Some(prev) = inner.beacon_task.take() {
            prev.abort();
        }
        let Some(payload) = inner.current_payload.clone() else {
            return;
        };
        let mut targets = Vec::with_capacity(2);
        if self.opts.broadcast_address == BROADCAST_ADDRESS {
            targets.push(SocketAddrV4::new(FIRST_CONTACT_GROUP, self.opts.port));
        }
        targets.push(SocketAddrV4::new(
            self.opts.broadcast_address,
            self.opts.port,
        ));
        let interval_ms = self.opts.beacon_interval_ms.max(1);
        inner.beacon_task = Some(tokio::spawn(async move {
            for &target in &targets {
                let _ = socket.send_to(&payload, target).await;
            }
            let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                for &target in &targets {
                    let _ = socket.send_to(&payload, target).await;
                }
            }
        }));
    }

    async fn close_socket_locked(&self, inner: &mut MdnsInner) {
        if let Some(handle) = inner.socket.take() {
            handle.recv_task.abort();
            let _ = handle.recv_task.await;
            drop(handle.socket);
            self.open_sockets.fetch_sub(1, Ordering::SeqCst);
        }
    }

    async fn release_if_idle_locked(&self, inner: &mut MdnsInner) {
        let has_listeners = {
            let guard = inner
                .listeners
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            !guard.is_empty()
        };
        if inner.current_payload.is_none() && !has_listeners {
            self.close_socket_locked(inner).await;
        }
    }
}

impl Drop for MdnsDiscoveryBackend {
    fn drop(&mut self) {
        let inner = self.inner.get_mut();
        if let Some(task) = inner.beacon_task.take() {
            task.abort();
        }
        if let Some(handle) = inner.socket.take() {
            handle.recv_task.abort();
            drop(handle.socket);
            self.open_sockets.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[async_trait::async_trait]
impl DiscoveryBackend for MdnsDiscoveryBackend {
    fn name(&self) -> &str {
        "mdns"
    }

    async fn start_advertising(&self, opts: &AdvertiseOptions) -> Result<String, String> {
        let policies = match opts.policy {
            Some(AdvertisePolicy::NameOnly) => ["name-only"],
            Some(AdvertisePolicy::Full) | None => ["full"],
        };
        let payload = json!({
            "type": "agent-comms-beacon",
            "name": opts.name,
            "port": opts.port,
            "policies": policies,
        })
        .to_string()
        .into_bytes();

        let mut inner = self.inner.lock().await;
        inner.current_payload = Some(payload);
        let socket = match self.ensure_socket_locked(&mut inner) {
            Ok(sock) => sock,
            Err(err) => {
                inner.current_payload = None;
                return Err(err);
            }
        };
        self.start_beacon_locked(&mut inner, socket);
        Ok(format!("mdns-{}", opts.port))
    }

    async fn stop_advertising(&self, _id: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        if let Some(task) = inner.beacon_task.take() {
            task.abort();
            let _ = task.await;
        }
        inner.current_payload = None;
        self.release_if_idle_locked(&mut inner).await;
        Ok(())
    }

    async fn discover(&self, timeout_ms: Option<u64>) -> Result<Vec<DiscoveredMesh>, String> {
        let wait_ms = timeout_ms.unwrap_or(self.opts.default_discover_timeout_ms);
        let (listener_id, mut rx, listeners_arc) = {
            let mut inner = self.inner.lock().await;
            let _ = self.ensure_socket_locked(&mut inner)?;
            let id = inner.next_listener_id;
            inner.next_listener_id += 1;
            let (tx, rx) = mpsc::unbounded_channel();
            {
                let mut guard = inner
                    .listeners
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.insert(id, tx);
            }
            (id, rx, Arc::clone(&inner.listeners))
        };

        let mut discovered: HashMap<String, DiscoveredMesh> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        while let Ok(Some((pkt, src))) = tokio::time::timeout_at(deadline, rx.recv()).await {
            if let Some(mesh) = parse_mdns_beacon(&pkt, src) {
                let key = format!("{}:{}", mesh.host, mesh.port);
                if !discovered.contains_key(&key) {
                    order.push(key.clone());
                }
                discovered.insert(key, mesh);
            }
        }

        {
            let mut guard = listeners_arc
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.remove(&listener_id);
        }

        let mut inner = self.inner.lock().await;
        self.release_if_idle_locked(&mut inner).await;

        Ok(order
            .into_iter()
            .filter_map(|k| discovered.remove(&k))
            .collect())
    }

    async fn stop(&self) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        if let Some(task) = inner.beacon_task.take() {
            task.abort();
            let _ = task.await;
        }
        inner.current_payload = None;
        {
            let mut guard = inner
                .listeners
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.clear();
        }
        self.close_socket_locked(&mut inner).await;
        Ok(())
    }
}

/// Parses an mDNS/UDP broadcast beacon datagram, ignoring unknown fields such as `peerId`.
#[must_use]
pub fn parse_mdns_beacon(bytes: &[u8], src: SocketAddr) -> Option<DiscoveredMesh> {
    let parsed = serde_json::from_slice::<Value>(bytes).ok()?;
    let obj = parsed.as_object()?;
    if obj.get("type")?.as_str()? != "agent-comms-beacon" {
        return None;
    }
    let name = obj.get("name")?.as_str()?;
    let port_val = obj.get("port")?;
    let port = if let Some(n) = port_val.as_u64() {
        u16::try_from(n).ok()?
    } else {
        let f = port_val.as_f64()?;
        if !f.is_finite() || f.fract() != 0.0 || f < 0.0 || f > f64::from(u16::MAX) {
            return None;
        }
        f as u16
    };

    let agent_count = obj.get("agents").and_then(|v| {
        if let Some(n) = v.as_u64() {
            Some(n)
        } else if let Some(f) = v.as_f64() {
            (f.is_finite() && f >= 0.0 && f.fract() == 0.0).then_some(f as u64)
        } else {
            None
        }
    });

    let policies = obj.get("policies").and_then(|v| {
        let arr = v.as_array()?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            out.push(item.as_str()?.to_owned());
        }
        Some(out)
    });

    Some(DiscoveredMesh {
        host: src.ip().to_string(),
        port,
        name: name.to_owned(),
        agent_count,
        policies,
    })
}

// ---------------------------------------------------------------------------
// Tailscale backend
// ---------------------------------------------------------------------------

/// Configuration for [`TailscaleDiscoveryBackend`].
#[derive(Clone, Debug)]
pub struct TailscaleDiscoveryOptions {
    pub cli_bin: String,
    pub cli_timeout_ms: u64,
    pub local_api_host: String,
    pub local_api_port: u16,
    pub local_api_timeout_ms: u64,
    pub probe_port: u16,
    pub probe_timeout_ms: u64,
}

impl Default for TailscaleDiscoveryOptions {
    fn default() -> Self {
        Self {
            cli_bin: "tailscale".to_owned(),
            cli_timeout_ms: TAILSCALE_CLI_TIMEOUT_MS,
            local_api_host: "127.0.0.1".to_owned(),
            local_api_port: TAILSCALE_API_PORT,
            local_api_timeout_ms: TAILSCALE_LOCAL_API_TIMEOUT_MS,
            probe_port: TAILSCALE_COORDINATOR_PORT,
            probe_timeout_ms: TAILSCALE_TCP_PROBE_TIMEOUT_MS,
        }
    }
}

/// Tailscale backend: runs `tailscale status --json`, falls back to the local HTTP API, and
/// TCP-probes online peers on port `19876`.
pub struct TailscaleDiscoveryBackend {
    opts: TailscaleDiscoveryOptions,
}

impl Default for TailscaleDiscoveryBackend {
    fn default() -> Self {
        Self::new(TailscaleDiscoveryOptions::default())
    }
}

impl TailscaleDiscoveryBackend {
    #[must_use]
    pub const fn new(opts: TailscaleDiscoveryOptions) -> Self {
        Self { opts }
    }

    async fn fetch_tailscale_status(&self) -> Option<Value> {
        if let Ok(status) = run_tailscale_cli(&self.opts.cli_bin, self.opts.cli_timeout_ms).await {
            return Some(status);
        }
        fetch_tailscale_local_api(
            &self.opts.local_api_host,
            self.opts.local_api_port,
            self.opts.local_api_timeout_ms,
        )
        .await
        .ok()
    }

    async fn get_peers(&self) -> Vec<(String, String)> {
        let Some(status) = self.fetch_tailscale_status().await else {
            return Vec::new();
        };
        extract_online_tailscale_peers(&status)
    }
}

#[async_trait::async_trait]
impl DiscoveryBackend for TailscaleDiscoveryBackend {
    fn name(&self) -> &str {
        "tailscale"
    }

    async fn start_advertising(&self, opts: &AdvertiseOptions) -> Result<String, String> {
        Ok(format!("tailscale-{}", opts.port))
    }

    async fn stop_advertising(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn stop(&self) -> Result<(), String> {
        Ok(())
    }

    async fn discover(&self, _timeout_ms: Option<u64>) -> Result<Vec<DiscoveredMesh>, String> {
        let peers = self.get_peers().await;
        if peers.is_empty() {
            return Ok(Vec::new());
        }

        let probe_port = self.opts.probe_port;
        let probe_timeout = Duration::from_millis(self.opts.probe_timeout_ms.max(1));
        let mut results: Vec<Option<DiscoveredMesh>> = vec![None; peers.len()];
        let mut join_set = JoinSet::new();

        for (idx, (ip, hostname)) in peers.into_iter().enumerate() {
            join_set.spawn(async move {
                let res = tokio::time::timeout(
                    probe_timeout,
                    TcpStream::connect((ip.as_str(), probe_port)),
                )
                .await;
                let mesh = match res {
                    Ok(Ok(stream)) => {
                        drop(stream);
                        Some(DiscoveredMesh {
                            host: ip,
                            port: probe_port,
                            name: hostname,
                            agent_count: None,
                            policies: None,
                        })
                    }
                    Ok(Err(_)) | Err(_) => None,
                };
                (idx, mesh)
            });
        }

        while let Some(joined) = join_set.join_next().await {
            if let Ok((idx, mesh)) = joined {
                results[idx] = mesh;
            }
        }

        Ok(results.into_iter().flatten().collect())
    }
}

fn extract_online_tailscale_peers(status: &Value) -> Vec<(String, String)> {
    let Some(peer_map) = status.get("Peer").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for peer in peer_map.values() {
        let Some(peer_obj) = peer.as_object() else {
            continue;
        };
        if peer_obj.get("Online").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(ips) = peer_obj.get("TailscaleIPs").and_then(Value::as_array) else {
            continue;
        };
        let ip_strs: Vec<&str> = ips.iter().filter_map(Value::as_str).collect();
        let chosen = ip_strs
            .iter()
            .copied()
            .find(|s| s.contains('.'))
            .or_else(|| ip_strs.first().copied());
        let Some(ip) = chosen.filter(|s| !s.is_empty()) else {
            continue;
        };

        let hostname = peer_obj
            .get("HostName")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                peer_obj
                    .get("DNSName")
                    .and_then(Value::as_str)
                    .map(strip_tailnet_suffix)
            })
            .unwrap_or_else(|| ip.to_owned());

        out.push((ip.to_owned(), hostname));
    }
    out
}

fn strip_tailnet_suffix(dns_name: &str) -> String {
    match dns_name.find(".tailnet") {
        Some(idx) => dns_name[..idx].to_owned(),
        None => dns_name.to_owned(),
    }
}

/// Runs `tailscale status --json` using `std::process::Command` in `spawn_blocking` with a
/// bounded stdout reader thread and kill-on-timeout so Tokio does not need `"process"`.
async fn run_tailscale_cli(cli_bin: &str, timeout_ms: u64) -> Result<Value, String> {
    let bin = cli_bin.to_owned();
    let timeout = Duration::from_millis(timeout_ms.max(1));
    tokio::task::spawn_blocking(move || run_tailscale_cli_blocking(&bin, timeout))
        .await
        .map_err(|err| err.to_string())?
}

fn run_tailscale_cli_blocking(cli_bin: &str, timeout: Duration) -> Result<Value, String> {
    let mut child = Command::new(cli_bin)
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| err.to_string())?;

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| "missing stdout pipe".to_owned())?;
    let reader_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        let mut limited = stdout_pipe.take((TAILSCALE_MAX_OUTPUT_BYTES + 1) as u64);
        limited.read_to_end(&mut buf)?;
        Ok(buf)
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(reader_handle);
                    return Err("tailscale status --json timed out".to_owned());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                drop(reader_handle);
                return Err(err.to_string());
            }
        }
    };

    let bytes = reader_handle
        .join()
        .map_err(|_| "tailscale stdout reader panicked".to_owned())?
        .map_err(|err| err.to_string())?;
    if bytes.len() > TAILSCALE_MAX_OUTPUT_BYTES {
        return Err("tailscale status --json output too large".to_owned());
    }
    if !status.success() {
        return Err(format!("tailscale exited with {status}"));
    }
    let val: Value = serde_json::from_slice(&bytes).map_err(|err| err.to_string())?;
    if !val.is_object() {
        return Err("Invalid TailscaleStatus: expected object".to_owned());
    }
    Ok(val)
}

async fn fetch_tailscale_local_api(
    host: &str,
    port: u16,
    timeout_ms: u64,
) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms.max(1));
    tokio::time::timeout_at(deadline, async {
        let mut stream = TcpStream::connect((host, port))
            .await
            .map_err(|err| err.to_string())?;
        let req = format!(
            "GET /localapi/v0/status HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|err| err.to_string())?;
        stream.shutdown().await.ok();

        let mut raw = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = stream.read(&mut tmp).await.map_err(|err| err.to_string())?;
            if n == 0 {
                break;
            }
            if raw.len() + n > TAILSCALE_MAX_OUTPUT_BYTES {
                return Err("Tailscale local API response too large".to_owned());
            }
            raw.extend_from_slice(&tmp[..n]);
            if http_response_complete(&raw) {
                break;
            }
        }

        let body = extract_http_json_body(&raw)?;
        let val: Value = serde_json::from_slice(&body).map_err(|err| err.to_string())?;
        if !val.is_object() {
            return Err("Invalid TailscaleStatus: expected object".to_owned());
        }
        Ok(val)
    })
    .await
    .map_err(|_| "Tailscale local API timeout".to_owned())?
}

fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn http_response_complete(raw: &[u8]) -> bool {
    let Some(body_start) = find_header_end(raw) else {
        return false;
    };
    let headers = String::from_utf8_lossy(&raw[..body_start]);
    let body = &raw[body_start..];
    if is_chunked_headers(&headers) {
        return decode_chunked_body(body).is_ok();
    }
    if let Some(len) = parse_content_length(&headers) {
        return body.len() >= len;
    }
    false
}

fn is_chunked_headers(headers: &str) -> bool {
    headers.lines().any(|line| {
        if let Some((name, val)) = line.split_once(':') {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
        } else {
            false
        }
    })
}

fn parse_content_length(headers: &str) -> Option<usize> {
    for line in headers.lines() {
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
            && let Ok(len) = val.trim().parse::<usize>()
        {
            return Some(len);
        }
    }
    None
}

fn extract_http_json_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    let body_start =
        find_header_end(raw).ok_or_else(|| "malformed HTTP response headers".to_owned())?;
    let headers = String::from_utf8_lossy(&raw[..body_start]);
    let status_line = headers.lines().next().unwrap_or_default();
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| "malformed HTTP status line".to_owned())?;
    if !(200..300).contains(&status_code) {
        return Err(format!("Tailscale local API HTTP {status_code}"));
    }
    let body = &raw[body_start..];
    if is_chunked_headers(&headers) {
        decode_chunked_body(body)
    } else if let Some(len) = parse_content_length(&headers) {
        if body.len() < len {
            Err("truncated HTTP response body".to_owned())
        } else {
            Ok(body[..len].to_vec())
        }
    } else {
        Ok(body.to_vec())
    }
}

fn decode_chunked_body(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(crlf_pos) = data.windows(2).position(|w| w == b"\r\n") else {
            return Err("incomplete chunk header".to_owned());
        };
        let size_line = std::str::from_utf8(&data[..crlf_pos]).map_err(|e| e.to_string())?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| format!("invalid chunk size: {hex_part}"))?;
        data = &data[crlf_pos + 2..];
        if chunk_len == 0 {
            if data.starts_with(b"\r\n") || data.windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok(out);
            }
            return Err("missing terminal chunk CRLF".to_owned());
        }
        if data.len() < chunk_len + 2 {
            return Err("truncated chunk payload".to_owned());
        }
        out.extend_from_slice(&data[..chunk_len]);
        if &data[chunk_len..chunk_len + 2] != b"\r\n" {
            return Err("missing chunk trailing CRLF".to_owned());
        }
        data = &data[chunk_len + 2..];
    }
}

/// Creates a [`DiscoveryManager`] registered with default `"mdns"` and `"tailscale"` backends.
#[must_use]
pub fn create_default_discovery() -> DiscoveryManager {
    let manager = DiscoveryManager::new();
    manager.register_backend(Arc::new(MdnsDiscoveryBackend::default()));
    manager.register_backend(Arc::new(TailscaleDiscoveryBackend::default()));
    manager
}
