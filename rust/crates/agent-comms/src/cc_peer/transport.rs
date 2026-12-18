//! Native Unix domain socket `cc-peer` client transport, `SharedPeer`, and runtime port traits (`#522`).

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_comms_cc_peer::{
    AliasMessage, CcPeerError, CcPeerState, DEFAULT_HEARTBEAT_MS, DEFAULT_LINGER_MS,
    FromModeOption, InboundConnectionState, InboundEvent, InboundMessage, LineDecoder,
    NewRegistryEntryInput, PathConfig, PeerKeyFile, PeerRef, Platform, RegistryEntry, RosterProbe,
    SendOptions, SessionKind, build_registry_entry, filter_roster, format_uuid_v4,
    format_wire_payload, generate_peer_token_hex, is_registry_filename, key_file_path,
    parse_key_file, parse_registry_entry, registry_file_path, resolve_peer_ref, serialize_key_file,
    serialize_registry_entry, sessions_dir, socket_path_for_pid, touch_registry_entry,
};
use agent_comms_core::host::Host as _;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::AbortHandle;

#[cfg(unix)]
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};

use crate::std_host::StdHost;

/// Callback invoked whenever a `cc-peer` peer receives an authenticated inbound message.
pub type CcPeerMessageCallback = Arc<dyn Fn(InboundMessage) + Send + Sync>;

/// Callback invoked whenever a reply-alias worker receives a message from a local session.
pub type AliasMessageCallback = Arc<dyn Fn(AliasMessage) + Send + Sync>;

/// Error callback invoked by `NativeCcPeer`, `ReExecAliasPool`, and `cc-peer` bridges.
pub type CcPeerErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Minimal async `cc-peer` client port satisfied by [`NativeCcPeer`] and test doubles.
#[async_trait::async_trait]
pub trait CcPeerClientPort: Send + Sync {
    async fn roster(&self) -> Result<Vec<RegistryEntry>, CcPeerError>;
    fn on_message(&self, listener: CcPeerMessageCallback);
    async fn send(
        &self,
        target: &PeerRef,
        body: &str,
        options: SendOptions,
    ) -> Result<String, CcPeerError>;
    async fn stop(&self);
}

/// Minimal async reply-alias pool port satisfied by [`super::alias_pool::ReExecAliasPool`] and test doubles.
#[async_trait::async_trait]
pub trait AliasPoolPort: Send + Sync {
    fn on_message(&self, listener: AliasMessageCallback);
    async fn send(&self, alias: &str, target: &PeerRef, body: &str) -> Result<String, CcPeerError>;
    async fn stop_all(&self);
}

/// Construction options for [`NativeCcPeer`].
#[derive(Clone)]
pub struct NativeCcPeerOptions {
    pub name: Option<String>,
    pub session_id: Option<String>,
    pub kind: SessionKind,
    pub cwd: Option<String>,
    pub path_config: PathConfig,
    pub heartbeat_ms: u64,
    pub linger_ms: u64,
    pub on_error: Option<CcPeerErrorCallback>,
}

impl Default for NativeCcPeerOptions {
    fn default() -> Self {
        Self {
            name: None,
            session_id: None,
            kind: SessionKind::Bg,
            cwd: None,
            path_config: PathConfig::default(),
            heartbeat_ms: DEFAULT_HEARTBEAT_MS,
            linger_ms: DEFAULT_LINGER_MS,
            on_error: None,
        }
    }
}

/// Process-wide lazy holder for a shared `cc-peer` peer (`shared-peer.ts`).
///
/// Concurrent `get()` calls share a single in-flight creation, failed attempts are never cached
/// so subsequent callers retry, and `release()` returns any live instance while clearing the slot.
pub struct SharedPeer<P, F, Fut>
where
    P: ?Sized + Send + Sync,
    F: Fn() -> Fut + Send + Sync,
    Fut: Future<Output = Result<Arc<P>, CcPeerError>> + Send,
{
    slot: AsyncMutex<Option<Arc<P>>>,
    create: F,
}

impl<P, F, Fut> SharedPeer<P, F, Fut>
where
    P: ?Sized + Send + Sync,
    F: Fn() -> Fut + Send + Sync,
    Fut: Future<Output = Result<Arc<P>, CcPeerError>> + Send,
{
    /// Creates an empty lazy holder backed by `create`.
    #[must_use]
    pub fn new(create: F) -> Self {
        Self {
            slot: AsyncMutex::new(None),
            create,
        }
    }

    /// Returns the shared peer, constructing it at most once across concurrent callers.
    ///
    /// # Errors
    ///
    /// Propagates factory failures without caching them.
    pub async fn get(&self) -> Result<Arc<P>, CcPeerError> {
        let mut guard = self.slot.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(Arc::clone(existing));
        }
        let created = (self.create)().await?;
        *guard = Some(Arc::clone(&created));
        Ok(created)
    }

    /// Takes the created peer out of the holder if one exists.
    pub async fn release(&self) -> Option<Arc<P>> {
        self.slot.lock().await.take()
    }
}

/// Native Unix-domain-socket implementation of Claude Code's local `cc-peer` protocol.
pub struct NativeCcPeer {
    inner: Arc<NativeCcPeerInner>,
}

struct NativeCcPeerInner {
    state: StdMutex<CcPeerState>,
    stopped: AtomicBool,
    path_config: PathConfig,
    home_dir: String,
    registry_path: String,
    key_path: String,
    socket_path: String,
    registry_entry: StdMutex<RegistryEntry>,
    listeners: StdMutex<Vec<CcPeerMessageCallback>>,
    on_error: Option<CcPeerErrorCallback>,
    proc_cache: AsyncMutex<CachedProcInfo>,
    accept_task: StdMutex<Option<AbortHandle>>,
    heartbeat_task: StdMutex<Option<AbortHandle>>,
    linger_ms: u64,
}

#[derive(Default)]
struct CachedProcInfo {
    #[cfg(unix)]
    entries: HashMap<u32, (Option<String>, String)>,
    #[cfg(not(unix))]
    _phantom: std::marker::PhantomData<u32>,
}

impl NativeCcPeer {
    /// Creates, registers, and binds a local `cc-peer` endpoint for the current OS process.
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError`] if the socket path is already held by another live peer in this
    /// process, or if filesystem, process-probe, or UDS bind setup fails.
    pub async fn start(options: NativeCcPeerOptions) -> Result<Arc<Self>, CcPeerError> {
        #[cfg(not(unix))]
        {
            let _ = options;
            Err(CcPeerError::NotStarted(
                "native cc-peer transport requires a Unix host".to_owned(),
            ))
        }

        #[cfg(unix)]
        {
            Self::start_unix(options).await
        }
    }

    #[cfg(unix)]
    async fn start_unix(options: NativeCcPeerOptions) -> Result<Arc<Self>, CcPeerError> {
        const CONNECT_PROBE_TIMEOUT_MS: u64 = 250;

        let host = StdHost::new();
        let home_dir = match options.path_config.home_dir {
            Some(ref h) if !h.trim().is_empty() => h.clone(),
            _ => host
                .home_dir()
                .map_err(|e| CcPeerError::NotStarted(format!("resolve home dir: {e}")))?,
        };
        let cwd = match options.cwd {
            Some(ref c) if !c.trim().is_empty() => c.clone(),
            _ => std::env::current_dir()
                .map_err(|e| CcPeerError::NotStarted(format!("resolve cwd: {e}")))?
                .to_string_lossy()
                .into_owned(),
        };
        let path_config = PathConfig {
            home_dir: Some(home_dir.clone()),
            socket_dir: options.path_config.socket_dir.clone(),
        };

        let pid = std::process::id();
        let sock_path = socket_path_for_pid(pid, &path_config, Platform::current());
        let sess_dir = sessions_dir(&home_dir);
        let reg_path = registry_file_path(pid, &home_dir);
        let k_path = key_file_path(&sock_path, &home_dir);

        if let Some(sock_parent) = Path::new(&sock_path).parent() {
            ensure_dir_0700(sock_parent)
                .map_err(|e| CcPeerError::NotStarted(format!("create socket dir: {e}")))?;
        }
        ensure_dir_0700(Path::new(&sess_dir))
            .map_err(|e| CcPeerError::NotStarted(format!("create sessions dir: {e}")))?;

        if Path::new(&sock_path).exists() {
            let live = tokio::time::timeout(
                Duration::from_millis(CONNECT_PROBE_TIMEOUT_MS),
                UnixStream::connect(&sock_path),
            )
            .await;
            if matches!(live, Ok(Ok(_))) {
                return Err(CcPeerError::NotStarted(format!(
                    "cc-peer socket {sock_path} is already bound by a live peer"
                )));
            }
            let _ = std::fs::remove_file(&sock_path);
        }

        let listener = UnixListener::bind(&sock_path)
            .map_err(|e| CcPeerError::NotStarted(format!("bind {sock_path}: {e}")))?;
        let _ = set_mode_0600(Path::new(&sock_path));

        let mut proc_cache = CachedProcInfo::default();
        let Some(proc_start) = proc_cache.probe_proc_start(pid).await else {
            let _ = std::fs::remove_file(&sock_path);
            return Err(CcPeerError::NotStarted(format!(
                "unable to read ps lstart for pid {pid}"
            )));
        };

        let pid_domain = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        }
        .to_owned();

        let mut token_bytes = [0u8; 16];
        getrandom::fill(&mut token_bytes)
            .map_err(|e| CcPeerError::NotStarted(format!("getrandom failed: {e}")))?;
        let key_file = PeerKeyFile {
            peer_token: generate_peer_token_hex(&token_bytes),
            proc_start: proc_start.clone(),
            pid_domain: pid_domain.clone(),
        };
        let key_json = serialize_key_file(&key_file)?;

        let session_id = match options.session_id {
            Some(id) if !id.is_empty() => id,
            _ => {
                let mut sid_bytes = [0u8; 16];
                getrandom::fill(&mut sid_bytes)
                    .map_err(|e| CcPeerError::NotStarted(format!("getrandom failed: {e}")))?;
                format_uuid_v4(&sid_bytes)
            }
        };

        let now = now_unix_ms();
        let entry = build_registry_entry(NewRegistryEntryInput {
            pid,
            session_id: session_id.clone(),
            cwd,
            proc_start,
            pid_domain,
            messaging_socket_path: sock_path.clone(),
            kind: options.kind,
            name: options.name.clone(),
            now_ms: now,
        });
        let entry_json = serialize_registry_entry(&entry)?;

        if let Err(err) = write_file_atomic_0600(Path::new(&k_path), &key_json) {
            let _ = std::fs::remove_file(&sock_path);
            return Err(CcPeerError::NotStarted(format!(
                "write key file {k_path}: {err}"
            )));
        }
        if let Err(err) = write_file_atomic_0600(Path::new(&reg_path), &entry_json) {
            let _ = std::fs::remove_file(&k_path);
            let _ = std::fs::remove_file(&sock_path);
            return Err(CcPeerError::NotStarted(format!(
                "write registry file {reg_path}: {err}"
            )));
        }

        let own_token = key_file.peer_token.clone();
        let state = CcPeerState::started(
            sock_path.clone(),
            options.name,
            Some(session_id),
            key_file,
            now,
        )?;

        let inner = Arc::new(NativeCcPeerInner {
            state: StdMutex::new(state),
            stopped: AtomicBool::new(false),
            path_config,
            home_dir,
            registry_path: reg_path,
            key_path: k_path,
            socket_path: sock_path,
            registry_entry: StdMutex::new(entry),
            listeners: StdMutex::new(Vec::new()),
            on_error: options.on_error,
            proc_cache: AsyncMutex::new(proc_cache),
            accept_task: StdMutex::new(None),
            heartbeat_task: StdMutex::new(None),
            linger_ms: options.linger_ms,
        });

        let weak_accept = Arc::downgrade(&inner);
        let accept_handle = tokio::spawn(async move {
            loop {
                let accepted = listener.accept().await;
                let Some(inner_ref) = weak_accept.upgrade() else {
                    break;
                };
                if inner_ref.stopped.load(Ordering::Acquire) {
                    break;
                }
                match accepted {
                    Ok((stream, _)) => {
                        let tok = own_token.clone();
                        let inner_conn = Arc::clone(&inner_ref);
                        tokio::spawn(async move {
                            handle_inbound_uds_connection(stream, tok, inner_conn).await;
                        });
                    }
                    Err(err) => {
                        if !inner_ref.stopped.load(Ordering::Acquire) {
                            report_peer_error(&inner_ref, &format!("cc-peer accept error: {err}"));
                        }
                        break;
                    }
                }
            }
        })
        .abort_handle();
        *inner.accept_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(accept_handle);

        let hb_ms = options.heartbeat_ms.max(250);
        let weak_hb = Arc::downgrade(&inner);
        let hb_handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(hb_ms));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Some(inner_ref) = weak_hb.upgrade() else {
                    break;
                };
                if inner_ref.stopped.load(Ordering::Acquire) {
                    break;
                }
                let updated = {
                    let mut reg = inner_ref
                        .registry_entry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    *reg = touch_registry_entry(&reg, now_unix_ms());
                    reg.clone()
                };
                if let Ok(json) = serialize_registry_entry(&updated) {
                    let _ = write_file_atomic_0600(Path::new(&inner_ref.registry_path), &json);
                }
            }
        })
        .abort_handle();
        *inner
            .heartbeat_task
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(hb_handle);

        Ok(Arc::new(Self { inner }))
    }

    /// Returns this peer's bound Unix domain socket path.
    #[must_use]
    pub fn socket_path(&self) -> &str {
        &self.inner.socket_path
    }

    /// Returns this peer's sessions home directory (`~/.claude/sessions` root parent).
    #[must_use]
    pub fn home_dir(&self) -> &str {
        &self.inner.home_dir
    }

    /// Enumerates live local `cc-peer` and Claude Code sessions from `<home>/.claude/sessions`.
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError`] if the peer was stopped or the sessions directory cannot be read.
    pub async fn roster(&self) -> Result<Vec<RegistryEntry>, CcPeerError> {
        #[cfg(not(unix))]
        {
            Err(CcPeerError::NotStarted(
                "native cc-peer roster requires a Unix host".to_owned(),
            ))
        }

        #[cfg(unix)]
        {
            const SOCKET_PROBE_TIMEOUT_MS: u64 = 500;
            if self.inner.stopped.load(Ordering::Acquire) {
                return Err(CcPeerError::NotStarted("peer is stopped".to_owned()));
            }
            let dir = sessions_dir(&self.inner.home_dir);
            let read_dir = match std::fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(err) => {
                    return Err(CcPeerError::NotStarted(format!(
                        "read sessions directory {dir}: {err}"
                    )));
                }
            };

            let mut candidates = Vec::new();
            for entry_res in read_dir.flatten() {
                let file_name = entry_res.file_name();
                let Some(name_str) = file_name.to_str() else {
                    continue;
                };
                if is_registry_filename(name_str).is_none() {
                    continue;
                }
                let Ok(raw) = std::fs::read_to_string(entry_res.path()) else {
                    continue;
                };
                let Ok(parsed) = parse_registry_entry(&raw) else {
                    continue;
                };
                candidates.push(parsed);
            }

            let host = StdHost::new();
            let mut probes = HashMap::with_capacity(candidates.len());
            {
                let mut cache = self.inner.proc_cache.lock().await;
                for entry in &candidates {
                    if entry.messaging_socket_path.is_empty()
                        || entry.messaging_socket_path == self.inner.socket_path
                    {
                        probes.insert(
                            entry.messaging_socket_path.clone(),
                            RosterProbe {
                                pid_alive: false,
                                observed_lstart: None,
                                socket_reachable: false,
                            },
                        );
                        continue;
                    }
                    let pid_alive = host.is_pid_alive(entry.pid);
                    let observed_lstart = if pid_alive {
                        cache.probe_proc_start(entry.pid).await
                    } else {
                        None
                    };
                    let socket_reachable = if pid_alive
                        && observed_lstart.as_deref() == Some(entry.proc_start.as_str())
                    {
                        matches!(
                            tokio::time::timeout(
                                Duration::from_millis(SOCKET_PROBE_TIMEOUT_MS),
                                UnixStream::connect(&entry.messaging_socket_path),
                            )
                            .await,
                            Ok(Ok(_))
                        )
                    } else {
                        false
                    };
                    probes.insert(
                        entry.messaging_socket_path.clone(),
                        RosterProbe {
                            pid_alive,
                            observed_lstart,
                            socket_reachable,
                        },
                    );
                }
            }

            let admitted = filter_roster(&candidates, Some(&self.inner.socket_path), |entry| {
                probes
                    .get(&entry.messaging_socket_path)
                    .cloned()
                    .unwrap_or(RosterProbe {
                        pid_alive: false,
                        observed_lstart: None,
                        socket_reachable: false,
                    })
            });
            Ok(admitted.into_iter().cloned().collect())
        }
    }

    /// Registers an inbound authenticated message listener.
    pub fn on_message(&self, listener: CcPeerMessageCallback) {
        self.inner
            .listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(listener);
    }

    /// Sends a message to `target`, authenticating against its `.key` file over its UDS inbox.
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError`] if the peer is stopped, the target cannot be found, the keyfile is
    /// missing/invalid, the frame violates envelope limits, or the UDS write fails.
    pub async fn send(
        &self,
        target: &PeerRef,
        body: &str,
        options: SendOptions,
    ) -> Result<String, CcPeerError> {
        #[cfg(not(unix))]
        {
            let _ = (target, body, options);
            Err(CcPeerError::NotStarted(
                "native cc-peer send requires a Unix host".to_owned(),
            ))
        }

        #[cfg(unix)]
        {
            const CONNECT_SEND_TIMEOUT_MS: u64 = 2_000;
            if self.inner.stopped.load(Ordering::Acquire) {
                return Err(CcPeerError::NotStarted("peer is stopped".to_owned()));
            }

            let target_socket_path = match target {
                PeerRef::Name(_) => {
                    let roster = self.roster().await?;
                    resolve_peer_ref(
                        target,
                        &roster,
                        &self.inner.path_config,
                        Platform::current(),
                    )?
                }
                PeerRef::Pid(pid) => {
                    let direct =
                        socket_path_for_pid(*pid, &self.inner.path_config, Platform::current());
                    if Path::new(&direct).exists() || self.inner.path_config.socket_dir.is_some() {
                        direct
                    } else {
                        let reg_path = registry_file_path(*pid, &self.inner.home_dir);
                        std::fs::read_to_string(&reg_path)
                            .ok()
                            .and_then(|raw| parse_registry_entry(&raw).ok())
                            .map(|entry| entry.messaging_socket_path)
                            .unwrap_or(direct)
                    }
                }
                PeerRef::Address(_) => {
                    resolve_peer_ref(target, &[], &self.inner.path_config, Platform::current())?
                }
            };

            let target_key_path = key_file_path(&target_socket_path, &self.inner.home_dir);
            let target_key_raw = std::fs::read_to_string(&target_key_path).map_err(|err| {
                CcPeerError::UnknownPeer(format!(
                    "unable to read target key file {target_key_path}: {err}"
                ))
            })?;
            let target_key = parse_key_file(&target_key_raw)?;

            let mut msg_bytes = [0u8; 16];
            getrandom::fill(&mut msg_bytes)
                .map_err(|e| CcPeerError::NotStarted(format!("getrandom failed: {e}")))?;
            let msg_id = format_uuid_v4(&msg_bytes);

            let prepared = {
                let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.prepare_send(
                    &target_socket_path,
                    &target_key,
                    body,
                    &options,
                    msg_id,
                    now_unix_ms(),
                )?
            };

            if prepared.wait_ms > 0 {
                tokio::time::sleep(Duration::from_millis(prepared.wait_ms)).await;
                let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let _ = guard.consume_pacer_token(now_unix_ms());
            }

            let mut stream = tokio::time::timeout(
                Duration::from_millis(CONNECT_SEND_TIMEOUT_MS),
                UnixStream::connect(&prepared.socket_path),
            )
            .await
            .map_err(|_| {
                CcPeerError::UnknownPeer(format!(
                    "timed out connecting to target socket {}",
                    prepared.socket_path
                ))
            })?
            .map_err(|err| {
                CcPeerError::UnknownPeer(format!(
                    "failed to connect to target socket {}: {err}",
                    prepared.socket_path
                ))
            })?;

            let payload = format_wire_payload(&prepared.lines);
            stream.write_all(&payload).await.map_err(|err| {
                CcPeerError::UnknownPeer(format!(
                    "failed writing to target socket {}: {err}",
                    prepared.socket_path
                ))
            })?;
            stream.flush().await.map_err(|err| {
                CcPeerError::UnknownPeer(format!(
                    "failed flushing target socket {}: {err}",
                    prepared.socket_path
                ))
            })?;
            if self.inner.linger_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.inner.linger_ms)).await;
            }
            let _ = stream.shutdown().await;
            Ok(prepared.msg_id)
        }
    }

    /// Stops this peer idempotently, aborting background tasks and removing its socket, key, and
    /// registry files.
    pub async fn stop(&self) {
        if self.inner.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.stop();
        }
        if let Some(handle) = self
            .inner
            .accept_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .inner
            .heartbeat_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        let _ = std::fs::remove_file(&self.inner.registry_path);
        let _ = std::fs::remove_file(&self.inner.key_path);
        let _ = std::fs::remove_file(&self.inner.socket_path);
    }
}

impl Drop for NativeCcPeer {
    fn drop(&mut self) {
        // Only abort background tasks if this was the last handle or wait — Inner owns Drop too.
    }
}

impl Drop for NativeCcPeerInner {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(handle) = self
            .accept_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .heartbeat_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        let _ = std::fs::remove_file(&self.registry_path);
        let _ = std::fs::remove_file(&self.key_path);
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

#[async_trait::async_trait]
impl CcPeerClientPort for NativeCcPeer {
    async fn roster(&self) -> Result<Vec<RegistryEntry>, CcPeerError> {
        Self::roster(self).await
    }

    fn on_message(&self, listener: CcPeerMessageCallback) {
        Self::on_message(self, listener);
    }

    async fn send(
        &self,
        target: &PeerRef,
        body: &str,
        options: SendOptions,
    ) -> Result<String, CcPeerError> {
        Self::send(self, target, body, options).await
    }

    async fn stop(&self) {
        Self::stop(self).await;
    }
}

/// Default `SendOptions` matching `cc-peer`'s `send(target, body)` convenience call (`fromMode: "bypass"`).
#[must_use]
pub fn default_send_options() -> SendOptions {
    SendOptions {
        from_mode: FromModeOption::DefaultBypass,
        ..SendOptions::default()
    }
}

fn report_peer_error(inner: &NativeCcPeerInner, msg: &str) {
    if let Some(ref on_error) = inner.on_error {
        on_error(msg);
    }
}

#[cfg(unix)]
async fn handle_inbound_uds_connection(
    mut stream: UnixStream,
    own_token: String,
    inner: Arc<NativeCcPeerInner>,
) {
    let mut decoder = LineDecoder::new();
    let mut conn_state = InboundConnectionState::new(own_token, Platform::current());
    let mut buf = [0u8; 4096];

    loop {
        match stream.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                let lines = match decoder.push_bytes(&buf[..n]) {
                    Ok(lines) => lines,
                    Err(err) => {
                        report_peer_error(&inner, &format!("cc-peer decode error: {err}"));
                        break;
                    }
                };
                for line in lines {
                    match conn_state.feed_line(&line) {
                        Some(InboundEvent::CloseUnauthorized) => return,
                        Some(InboundEvent::AuthMismatch) => {
                            report_peer_error(&inner, "cc-peer inbound connection failed auth");
                        }
                        Some(InboundEvent::Message(msg)) if conn_state.is_authenticated() => {
                            let listeners: Vec<CcPeerMessageCallback> = inner
                                .listeners
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            for listener in listeners {
                                listener(msg.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(unix)]
impl CachedProcInfo {
    async fn probe_proc_start(&mut self, pid: u32) -> Option<String> {
        let marker = linux_proc_start_ticks(pid);
        if let Some((cached_marker, cached_lstart)) = self.entries.get(&pid)
            && cached_marker.is_some()
            && *cached_marker == marker
        {
            return Some(cached_lstart.clone());
        }

        let observed = tokio::task::spawn_blocking(move || read_ps_lstart_sync(pid))
            .await
            .ok()
            .flatten()?;
        self.entries.insert(pid, (marker, observed.clone()));
        Some(observed)
    }
}

#[cfg(unix)]
fn read_ps_lstart_sync(pid: u32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let trimmed = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(target_os = "linux")]
fn linux_proc_start_ticks(pid: u32) -> Option<String> {
    const PROC_STAT_START_TIME_INDEX: usize = 19;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close_paren = stat.rfind(')')?;
    let rest = stat.get(close_paren + 2..)?;
    rest.split(' ')
        .nth(PROC_STAT_START_TIME_INDEX)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn linux_proc_start_ticks(_pid: u32) -> Option<String> {
    None
}

#[cfg(unix)]
fn ensure_dir_0700(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut perms = std::fs::metadata(dir)?.permissions();
    perms.set_mode(0o700);
    std::fs::set_permissions(dir, perms)
}

#[cfg(unix)]
fn set_mode_0600(path: &Path) -> std::io::Result<()> {
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(path, perms)
}

#[cfg(unix)]
fn write_file_atomic_0600(path: &Path, contents: &str) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing parent directory"))?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("invalid target filename"))?;
    let mut nonce = [0u8; 6];
    let _ = getrandom::fill(&mut nonce);
    let tmp_name = format!(
        ".{file_name}.{}.{:02x}{:02x}{:02x}{:02x}.tmp",
        std::process::id(),
        nonce[0],
        nonce[1],
        nonce[2],
        nonce[3]
    );
    let tmp_path = parent.join(tmp_name);

    {
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        set_mode_0600(&tmp_path)?;
        f.write_all(contents.as_bytes())?;
        f.flush()?;
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn now_unix_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
    )
    .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[tokio::test]
    async fn shared_peer_is_lazy_single_shot_retries_on_failure_and_releases() {
        let create_count = Arc::new(AtomicUsize::new(0));
        let fail_first = Arc::new(AtomicBool::new(true));
        let next_id = Arc::new(AtomicUsize::new(1));

        let shared = Arc::new(SharedPeer::new({
            let create_count = Arc::clone(&create_count);
            let fail_first = Arc::clone(&fail_first);
            let next_id = Arc::clone(&next_id);
            move || {
                let create_count = Arc::clone(&create_count);
                let fail_first = Arc::clone(&fail_first);
                let next_id = Arc::clone(&next_id);
                async move {
                    create_count.fetch_add(1, Ordering::SeqCst);
                    if fail_first.swap(false, Ordering::SeqCst) {
                        return Err(CcPeerError::NotStarted("listen EADDRINUSE".to_owned()));
                    }
                    Ok(Arc::new(next_id.fetch_add(1, Ordering::SeqCst)))
                }
            }
        }));

        assert_eq!(create_count.load(Ordering::SeqCst), 0);
        assert!(shared.release().await.is_none());

        let first_err = shared.get().await.unwrap_err();
        assert!(first_err.to_string().contains("listen EADDRINUSE"));
        assert!(shared.release().await.is_none());

        let (r1, r2) = tokio::join!(shared.get(), shared.get());
        let p1 = r1.unwrap();
        let p2 = r2.unwrap();
        assert!(Arc::ptr_eq(&p1, &p2));
        assert_eq!(*p1, 1);

        let p3 = shared.get().await.unwrap();
        assert!(Arc::ptr_eq(&p1, &p3));
        assert_eq!(create_count.load(Ordering::SeqCst), 2);

        let released = shared.release().await.unwrap();
        assert!(Arc::ptr_eq(&released, &p1));
        assert!(shared.release().await.is_none());

        let recreated = shared.get().await.unwrap();
        assert_eq!(*recreated, 2);
        assert_eq!(create_count.load(Ordering::SeqCst), 3);
    }
}
