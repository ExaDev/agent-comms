//! Native `hyper` HTTP/1.1 + `/ws/hello` pairing web server (`#519`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_comms_core::host::Host as _;
use agent_comms_core::web_access::{
    ACCESS_QUERY_PARAM, AuthoriseDecision, HOSTED_DASHBOARD_ORIGIN, PROBE_PATH, SESSION_HEADER,
    TICKET_HEADER, local_web_url, requires_access_token, wildcard_after_resolve,
};
use agent_comms_core::web_pairing::{
    FRONTEND_NOT_BUILT_BODY, HELLO_TIMEOUT_MS, MAX_HELLO_SOCKETS, PAIRING_PAGE_HEADERS,
    PAIRING_PAGE_PATH, ROTATION_SWEEP_MS, pairing_page_html, probe_identity_json,
};
use async_trait::async_trait;
use http::HeaderMap;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::mesh::{FIRST_CONTACT_PORT, WebBeacon, WebBeaconOptions};
use crate::std_host::StdHost;
use crate::web::access::{WebAccessPolicy, is_normalised_hosted_origin, single_header_value};
use crate::web::assets::{AssetLoader, AssetLookup, WebAssetsSource};
use crate::web::console_static::{resolve_web_console_dist, serve_web_console};
use crate::web::hyper_rt::{HyperIo, SharedTcpIo, TokioTimer};
use crate::web::listen::{WebBindError, bind_web_listener};
use crate::web::pairing::{
    HostedSessions, PairingSecretError, PairingSecretStore, PairingTicketBook,
};
use crate::web::request_handling::{
    DEFAULT_REQUEST_TIMEOUT_MS, RAW_HEADER_TIMEOUT_RESPONSE, WebBody, WebResponse,
};

const LAST_EVENT_ID_HEADER: &str = "last-event-id";
const PAIRING_WATCH_POLL_MS: u64 = 50;
const GRACEFUL_CLOSE_WAIT_MS: u64 = 500;
const LINGER_CLOSE_TIMEOUT_MS: u64 = 250;
const LINGER_CLOSE_MAX_BYTES: usize = 2 * 1024 * 1024;
const ACCESS_TOKEN_BYTES: usize = 32;

/// Controls whether `/web-console/*` is mounted and where its static files are resolved from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WebConsoleMount {
    /// Mount `/web-console` only if `AGENT_COMMS_WEB_CONSOLE_DIST` points to a built directory.
    #[default]
    FromEnv,
    /// Mount `/web-console` from an explicit built directory.
    Directory(PathBuf),
    /// Never mount `/web-console`.
    Disabled,
}

/// Request metadata passed to [`WebApiHandler`] on non-static routes.
#[derive(Clone, Debug)]
pub struct WebRequestContext {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub remote_address: String,
    pub hosted: bool,
    pub is_own_client: bool,
    pub request_timeout_ms: u64,
    pub sessions: Arc<HostedSessions>,
    pub tickets: Arc<PairingTicketBook>,
    pub pairing: Arc<PairingSecretStore>,
    pub shutdown: Arc<Notify>,
    pub closed: Arc<AtomicBool>,
}

/// Extension hook allowing Wave 12+ routes (`/api/events`, `/api/agents`, etc.) to plug
/// into the native web server without duplicating listener/CORS/auth wiring.
#[async_trait]
pub trait WebApiHandler: Send + Sync {
    /// Handles an authenticated HTTP request not matched by built-in static/probe/pair routes.
    async fn handle(
        &self,
        ctx: WebRequestContext,
        req: hyper::Request<Incoming>,
    ) -> Option<WebResponse>;
}

/// Callback invoked when an existing malformed pairing secret file must be replaced.
pub type SecretReplacedHook = Arc<dyn Fn(&Path) + Send + Sync>;

/// Pairing secret storage, watcher, and handshake timing configuration.
#[derive(Clone)]
pub struct PairingOptions {
    pub dir: Option<PathBuf>,
    pub sweep_ms: u64,
    pub watch_file: bool,
    pub hello_timeout_ms: u64,
    pub on_secret_replaced: Option<SecretReplacedHook>,
}

impl std::fmt::Debug for PairingOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingOptions")
            .field("dir", &self.dir)
            .field("sweep_ms", &self.sweep_ms)
            .field("watch_file", &self.watch_file)
            .field("hello_timeout_ms", &self.hello_timeout_ms)
            .finish_non_exhaustive()
    }
}

impl Default for PairingOptions {
    fn default() -> Self {
        Self {
            dir: None,
            sweep_ms: ROTATION_SWEEP_MS,
            watch_file: true,
            hello_timeout_ms: HELLO_TIMEOUT_MS,
            on_secret_replaced: None,
        }
    }
}

/// Options accepted by [`start_web_server`].
#[derive(Clone)]
pub struct WebServerOptions {
    /// Explicit TCP port (`None` probes `bridge_port_range`, `Some(0)` chooses an OS port).
    pub port: Option<u16>,
    /// Override starting port of the 10-port bridge range when `port` is `None`.
    pub port_base: Option<u16>,
    /// Explicit bind host override (`None` checks `AGENT_COMMS_WEB_HOST` else `127.0.0.1`).
    pub host: Option<String>,
    /// Environment map override (`None` reads `std::env::vars()`).
    pub env: Option<HashMap<String, String>>,
    /// Peer ID advertised in the LAN web beacon when bound beyond loopback.
    pub peer_id: String,
    /// Optional explicit non-loopback bearer/cookie token (generated when `None` if needed).
    pub access_token: Option<String>,
    /// UDP port for the LAN web beacon (defaults to [`FIRST_CONTACT_PORT`]).
    pub beacon_port: Option<u16>,
    /// Enables LAN UDP beacon when bound beyond loopback (default `true`).
    pub enable_beacon: bool,
    /// Dashboard frontend asset source (default embedded).
    pub assets: WebAssetsSource,
    /// Optional `/web-console` static asset mount source.
    pub web_console: WebConsoleMount,
    /// HTTP header and request timeout in ms (default `30_000`).
    pub request_timeout_ms: u64,
    /// Pairing secret and `/ws/hello` configuration.
    pub pairing: PairingOptions,
    /// Optional API route handler (Wave 12+).
    pub api_handler: Option<Arc<dyn WebApiHandler>>,
}

impl std::fmt::Debug for WebServerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebServerOptions")
            .field("port", &self.port)
            .field("port_base", &self.port_base)
            .field("host", &self.host)
            .field("peer_id", &self.peer_id)
            .field("beacon_port", &self.beacon_port)
            .field("enable_beacon", &self.enable_beacon)
            .field("assets", &self.assets)
            .field("web_console", &self.web_console)
            .field("request_timeout_ms", &self.request_timeout_ms)
            .field("pairing", &self.pairing)
            .finish_non_exhaustive()
    }
}

impl Default for WebServerOptions {
    fn default() -> Self {
        Self {
            port: None,
            port_base: None,
            host: None,
            env: None,
            peer_id: "local-bridge".to_owned(),
            access_token: None,
            beacon_port: None,
            enable_beacon: true,
            assets: WebAssetsSource::Embedded,
            web_console: WebConsoleMount::FromEnv,
            request_timeout_ms: DEFAULT_REQUEST_TIMEOUT_MS,
            pairing: PairingOptions::default(),
            api_handler: None,
        }
    }
}

/// Unified error returned by [`start_web_server`].
#[derive(Debug)]
pub enum WebServerStartError {
    Bind(WebBindError),
    Pairing(PairingSecretError),
    Random(String),
}

impl std::fmt::Display for WebServerStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bind(err) => err.fmt(f),
            Self::Pairing(err) => err.fmt(f),
            Self::Random(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for WebServerStartError {}

impl From<WebBindError> for WebServerStartError {
    fn from(err: WebBindError) -> Self {
        Self::Bind(err)
    }
}

impl From<PairingSecretError> for WebServerStartError {
    fn from(err: PairingSecretError) -> Self {
        Self::Pairing(err)
    }
}

struct ServerState {
    policy: WebAccessPolicy,
    assets: AssetLoader,
    web_console_dist: Option<PathBuf>,
    pairing: Arc<PairingSecretStore>,
    tickets: Arc<PairingTicketBook>,
    sessions: Arc<HostedSessions>,
    hello_timeout_ms: u64,
    request_timeout_ms: u64,
    active_hello_sockets: Arc<AtomicUsize>,
    api_handler: Option<Arc<dyn WebApiHandler>>,
    shutdown: Arc<Notify>,
    closed: Arc<AtomicBool>,
}

/// Running native web server handle. Call [`Self::close`] for deterministic shutdown.
pub struct WebServerHandle {
    state: Arc<ServerState>,
    port: u16,
    bind_host: String,
    fallback_from: Option<u16>,
    beacon: Mutex<Option<WebBeacon>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for WebServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebServerHandle")
            .field("port", &self.port)
            .field("bind_host", &self.bind_host)
            .field("fallback_from", &self.fallback_from)
            .finish_non_exhaustive()
    }
}

impl WebServerHandle {
    /// Returns the actual bound TCP port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Returns the canonicalised bind host IP address.
    #[must_use]
    pub fn bind_host(&self) -> &str {
        &self.bind_host
    }

    /// Returns the loopback URL (`http://127.0.0.1:<port>`, or `http://<bind_host>:<port>`).
    #[must_use]
    pub fn local_url(&self) -> String {
        local_web_url(&self.bind_host, self.port)
    }

    /// Returns the non-loopback bearer/cookie token when bound beyond loopback.
    #[must_use]
    pub fn access_token(&self) -> Option<&str> {
        self.state.policy.config.token.as_deref()
    }

    /// Returns reachable LAN URLs carrying `?token=...` when bound beyond loopback.
    #[must_use]
    pub fn access_urls(&self) -> Vec<String> {
        self.state.policy.access_urls()
    }

    /// When probing the bridge port range fell back to `:0`, returns the initial base port.
    #[must_use]
    pub const fn fallback_from(&self) -> Option<u16> {
        self.fallback_from
    }

    /// Returns the active [`PairingSecretStore`].
    #[must_use]
    pub fn pairing(&self) -> &Arc<PairingSecretStore> {
        &self.state.pairing
    }

    /// Returns the [`PairingTicketBook`] used by `/ws/hello` and hosted `/events`.
    #[must_use]
    pub fn tickets(&self) -> &Arc<PairingTicketBook> {
        &self.state.tickets
    }

    /// Returns the [`HostedSessions`] book tracking open hosted streams.
    #[must_use]
    pub fn sessions(&self) -> &Arc<HostedSessions> {
        &self.state.sessions
    }

    /// Shuts down the TCP accept loop, LAN UDP beacon, pairing sweep/watcher tasks, and revokes
    /// every open hosted session. Idempotent.
    pub async fn close(&self) {
        if self.state.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.state.shutdown.notify_waiters();

        let beacon = self.beacon.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut running_beacon) = beacon {
            running_beacon.stop().await;
        }

        self.state.sessions.close_all();

        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            let _ =
                tokio::time::timeout(Duration::from_millis(GRACEFUL_CLOSE_WAIT_MS), handle).await;
        }
    }
}

impl Drop for WebServerHandle {
    fn drop(&mut self) {
        self.state.closed.store(true, Ordering::Release);
        self.state.shutdown.notify_waiters();
        if let Ok(mut guard) = self.beacon.lock() {
            drop(guard.take());
        }
        self.state.sessions.close_all();
        if let Ok(mut handles) = self.tasks.lock() {
            for handle in handles.drain(..) {
                handle.abort();
            }
        }
    }
}

fn generate_access_token() -> Result<String, WebServerStartError> {
    let mut bytes = [0u8; ACCESS_TOKEN_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|err| WebServerStartError::Random(format!("token generation failed: {err}")))?;
    Ok(agent_comms_core::ordered_json::hex_encode_lower(&bytes))
}

fn resolve_console_mount(
    mount: &WebConsoleMount,
    env: &HashMap<String, String>,
) -> Option<PathBuf> {
    match mount {
        WebConsoleMount::Disabled => None,
        WebConsoleMount::Directory(dir) => resolve_web_console_dist(Some(dir.as_path())),
        WebConsoleMount::FromEnv => env
            .get("AGENT_COMMS_WEB_CONSOLE_DIST")
            .filter(|v| !v.is_empty())
            .and_then(|v| resolve_web_console_dist(Some(Path::new(v)))),
    }
}

/// Starts the native `hyper` web server with pairing, static assets, CORS/access policy,
/// request hardening, and optional LAN discovery beacon.
///
/// # Errors
///
/// Returns [`WebServerStartError`] if binding the listener or initialising the pairing secret fails.
pub async fn start_web_server(
    options: WebServerOptions,
) -> Result<WebServerHandle, WebServerStartError> {
    let env = options
        .env
        .unwrap_or_else(|| std::env::vars().collect::<HashMap<_, _>>());

    let bound = bind_web_listener(
        options.port,
        options.port_base,
        options.host.as_deref(),
        &env,
    )
    .await?;

    let local_ip = bound.local_addr.ip().to_string();
    let needs_token = requires_access_token(&bound.bind_host)
        || wildcard_after_resolve(&local_ip).requires_access_token;
    let access_token = match options.access_token {
        Some(explicit) if !explicit.is_empty() => Some(explicit),
        _ if needs_token => Some(generate_access_token()?),
        _ => None,
    };

    let host_name = StdHost::new().hostname();
    let policy = WebAccessPolicy::new(
        bound.bind_host.clone(),
        bound.port,
        access_token.clone(),
        (!host_name.is_empty()).then_some(host_name.as_str()),
    );

    let pairing = Arc::new(PairingSecretStore::open(
        options.pairing.dir.as_deref(),
        options.pairing.on_secret_replaced,
    )?);
    // Initialise secret file and parent directory immediately at startup so file watching works.
    let _ = pairing.current()?;
    let tickets = Arc::new(PairingTicketBook::new(Arc::clone(&pairing)));
    let sessions = Arc::new(HostedSessions::new(Arc::clone(&pairing)));

    let web_console_dist = resolve_console_mount(&options.web_console, &env);
    let shutdown = Arc::new(Notify::new());

    let state = Arc::new(ServerState {
        policy,
        assets: AssetLoader::new(options.assets),
        web_console_dist,
        pairing: Arc::clone(&pairing),
        tickets,
        sessions: Arc::clone(&sessions),
        hello_timeout_ms: options.pairing.hello_timeout_ms,
        request_timeout_ms: options.request_timeout_ms.max(1),
        active_hello_sockets: Arc::new(AtomicUsize::new(0)),
        api_handler: options.api_handler,
        shutdown: Arc::clone(&shutdown),
        closed: Arc::new(AtomicBool::new(false)),
    });

    announce_urls(&state, bound.port, access_token.as_deref());

    let beacon = if access_token.is_some() && options.enable_beacon {
        let mut beacon_opts = WebBeaconOptions::new(options.peer_id, bound.port);
        beacon_opts.port = options.beacon_port.unwrap_or(FIRST_CONTACT_PORT);
        beacon_opts.on_error = Some(Arc::new(|err| {
            eprintln!("Agent Comms web UI beacon: {err}");
        }));
        Some(WebBeacon::start(beacon_opts))
    } else {
        None
    };

    let mut tasks = Vec::new();

    // Background periodic sweep revoking sessions under superseded secrets.
    let sweep_ms = options.pairing.sweep_ms.max(10);
    let sweep_sessions = Arc::clone(&sessions);
    let sweep_shutdown = Arc::clone(&shutdown);
    let sweep_state = Arc::clone(&state);
    tasks.push(tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(sweep_ms));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = sweep_shutdown.notified() => break,
                _ = ticker.tick() => {
                    if sweep_state.closed.load(Ordering::Acquire) {
                        break;
                    }
                    sweep_sessions.sweep();
                }
            }
        }
    }));

    // Fast metadata-stamp watcher acting as an immediate local rotation detector.
    if options.pairing.watch_file {
        let watch_pairing = Arc::clone(&pairing);
        let watch_sessions = Arc::clone(&sessions);
        let watch_shutdown = Arc::clone(&shutdown);
        let watch_state = Arc::clone(&state);
        tasks.push(tokio::spawn(async move {
            let mut last_stamp = watch_pairing.stamp();
            let mut ticker = tokio::time::interval(Duration::from_millis(PAIRING_WATCH_POLL_MS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = watch_shutdown.notified() => break,
                    _ = ticker.tick() => {
                        if watch_state.closed.load(Ordering::Acquire) {
                            break;
                        }
                        let current_stamp = watch_pairing.stamp();
                        if current_stamp != last_stamp {
                            last_stamp = current_stamp;
                            watch_sessions.sweep();
                        }
                    }
                }
            }
        }));
    }

    let accept_state = Arc::clone(&state);
    tasks.push(tokio::spawn(accept_loop(bound.listener, accept_state)));

    Ok(WebServerHandle {
        state,
        port: bound.port,
        bind_host: bound.bind_host,
        fallback_from: bound.fallback_from,
        beacon: Mutex::new(beacon),
        tasks: Mutex::new(tasks),
    })
}

fn announce_urls(state: &ServerState, port: u16, access_token: Option<&str>) {
    // Emit operator banners to stderr so stdout remains reserved for stdio MCP framing.
    let local = local_web_url(&state.policy.config.bind_host, port);
    eprintln!("Agent Comms web UI: {local}");
    eprintln!(
        "To pair the hosted dashboard with this bridge, open {local}{PAIRING_PAGE_PATH} in the browser you use"
    );
    if let Some(token) = access_token {
        eprintln!(
            "Agent Comms web UI is reachable beyond loopback. Open one of these from a device on the network; the token is required for every non-loopback request:"
        );
        let urls = state.policy.access_urls();
        if urls.is_empty() {
            eprintln!(
                "No external address of this machine was found. Reach it by a name or address the network knows, at port {port}, and open /?{ACCESS_QUERY_PARAM}={token}"
            );
        }
        for url in urls {
            eprintln!("  {url}");
        }
    }
}

async fn accept_loop(listener: TcpListener, state: Arc<ServerState>) {
    loop {
        tokio::select! {
            _ = state.shutdown.notified() => break,
            accepted = listener.accept() => {
                let Ok((stream, peer_addr)) = accepted else {
                    break;
                };
                if state.closed.load(Ordering::Acquire) {
                    break;
                }
                let conn_state = Arc::clone(&state);
                tokio::spawn(async move {
                    serve_connection(stream, peer_addr, conn_state).await;
                });
            }
        }
    }
}

async fn serve_connection(stream: TcpStream, peer_addr: SocketAddr, state: Arc<ServerState>) {
    let _ = stream.set_nodelay(true);
    let remote_ip = peer_addr.ip().to_string();
    let io = SharedTcpIo::new(stream);
    let io_watchdog = io.clone();

    let svc_state = Arc::clone(&state);
    let svc_remote = remote_ip.clone();
    let service = service_fn(move |req: hyper::Request<Incoming>| {
        let req_state = Arc::clone(&svc_state);
        let remote = svc_remote.clone();
        async move { Ok::<_, std::convert::Infallible>(handle_request(req, &remote, req_state).await) }
    });

    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer)
        .header_read_timeout(Duration::from_millis(state.request_timeout_ms))
        .keep_alive(true);

    let should_linger = {
        let conn = builder.serve_connection(io, service).with_upgrades();
        let mut conn = std::pin::pin!(conn);

        tokio::select! {
            result = &mut conn => {
                match result {
                    Ok(()) => true,
                    Err(err) => {
                        if err.is_timeout() && io_watchdog.should_write_timeout_response() {
                            let raw = io_watchdog.stream();
                            write_raw_timeout_and_close(&raw).await;
                        }
                        false
                    }
                }
            }
            _ = state.shutdown.notified() => {
                conn.as_mut().graceful_shutdown();
                let _ = tokio::time::timeout(
                    Duration::from_millis(GRACEFUL_CLOSE_WAIT_MS),
                    &mut conn,
                ).await;
                false
            }
        }
    };

    if should_linger {
        let raw = io_watchdog.into_stream();
        // Only linger-close when no upgraded WebSocket task still owns this stream.
        if Arc::strong_count(&raw) == 1 {
            lingering_close(&raw, &state.shutdown).await;
        }
    }
}

async fn lingering_close(stream: &TcpStream, shutdown: &Notify) {
    let _ = socket2::SockRef::from(stream).shutdown(std::net::Shutdown::Write);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(LINGER_CLOSE_TIMEOUT_MS);
    let mut drained = 0usize;
    let mut discard = [0u8; 8192];

    while drained < LINGER_CLOSE_MAX_BYTES {
        tokio::select! {
            _ = shutdown.notified() => break,
            _ = tokio::time::sleep_until(deadline) => break,
            ready = stream.readable() => {
                if ready.is_err() {
                    break;
                }
                loop {
                    match stream.try_read(&mut discard) {
                        Ok(0) => return,
                        Ok(n) => {
                            drained = drained.saturating_add(n);
                            if drained >= LINGER_CLOSE_MAX_BYTES {
                                return;
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => return,
                    }
                }
            }
        }
    }
}

async fn write_raw_timeout_and_close(stream: &TcpStream) {
    let mut offset = 0;
    while offset < RAW_HEADER_TIMEOUT_RESPONSE.len() {
        if stream.writable().await.is_err() {
            break;
        }
        match stream.try_write(&RAW_HEADER_TIMEOUT_RESPONSE[offset..]) {
            Ok(0) => break,
            Ok(n) => offset += n,
            Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(_) => break,
        }
    }
    let _ = socket2::SockRef::from(stream).shutdown(std::net::Shutdown::Both);
}

struct HelloSlotGuard(Arc<AtomicUsize>);

impl Drop for HelloSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_hello_slot(counter: &Arc<AtomicUsize>) -> Option<HelloSlotGuard> {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            if current < MAX_HELLO_SOCKETS {
                Some(current + 1)
            } else {
                None
            }
        })
        .ok()?;
    Some(HelloSlotGuard(Arc::clone(counter)))
}

fn is_websocket_upgrade(req: &hyper::Request<Incoming>) -> bool {
    *req.method() == http::Method::GET
        && req
            .headers()
            .get(http::header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
        && req
            .headers()
            .get(http::header::CONNECTION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
            })
}

fn raw_request_target(req: &hyper::Request<Incoming>) -> Result<String, ()> {
    if req.uri().scheme().is_some() {
        return Err(());
    }
    let pq = req.uri().path_and_query().map_or("/", |v| v.as_str());
    if !pq.starts_with('/') || pq.starts_with("//") {
        return Err(());
    }
    Ok(pq.to_owned())
}

async fn handle_request(
    req: hyper::Request<Incoming>,
    remote_address: &str,
    state: Arc<ServerState>,
) -> hyper::Response<WebBody> {
    let is_head = *req.method() == http::Method::HEAD;
    let Ok(raw_target) = raw_request_target(&req) else {
        return WebResponse::json(400, &json!({ "error": "Bad request" }))
            .into_hyper_response(is_head);
    };

    if is_websocket_upgrade(&req) {
        return handle_ws_upgrade(req, &raw_target, remote_address, state).await;
    }

    let method = req.method().as_str().to_owned();
    let decision = state.policy.authorise_http(
        &method,
        &raw_target,
        req.headers(),
        remote_address,
        |cand| state.tickets.consume(cand),
        |cand| state.sessions.check(cand),
    );

    match decision {
        AuthoriseDecision::Exchange {
            status,
            location,
            cookie,
        } => WebResponse::redirect(status, location)
            .with_header("set-cookie", cookie)
            .with_header("cache-control", "no-store")
            .into_hyper_response(is_head),
        AuthoriseDecision::Deny { status, message } => {
            let mut resp = WebResponse::text(status, "text/plain; charset=utf-8", message);
            if status == 401 {
                resp = resp.with_header("www-authenticate", "Bearer");
            }
            resp.into_hyper_response(is_head)
        }
        AuthoriseDecision::Allow => {
            let hosted = single_header_value(req.headers(), "origin")
                .is_some_and(|origin| is_normalised_hosted_origin(&origin));

            if hosted && *req.method() == http::Method::OPTIONS {
                return apply_hosted_cors(preflight_response(), true).into_hyper_response(false);
            }

            let response = route_admitted_request(req, remote_address, hosted, state).await;
            apply_hosted_cors(response, hosted).into_hyper_response(is_head)
        }
    }
}

async fn handle_ws_upgrade(
    mut req: hyper::Request<Incoming>,
    raw_target: &str,
    remote_address: &str,
    state: Arc<ServerState>,
) -> hyper::Response<WebBody> {
    let decision = state.policy.authorise_http(
        req.method().as_str(),
        raw_target,
        req.headers(),
        remote_address,
        |_| false,
        |_| false,
    );

    match decision {
        AuthoriseDecision::Allow => {}
        AuthoriseDecision::Deny { status, message } => {
            let mut resp = WebResponse::text(status, "text/plain; charset=utf-8", message);
            if status == 401 {
                resp = resp.with_header("www-authenticate", "Bearer");
            }
            return resp.into_hyper_response(false);
        }
        AuthoriseDecision::Exchange { .. } => {
            return WebResponse::text(401, "text/plain; charset=utf-8", "Unauthorized")
                .with_header("www-authenticate", "Bearer")
                .into_hyper_response(false);
        }
    }

    let path = req.uri().path();
    let Some(ws_key) = single_header_value(req.headers(), "sec-websocket-key") else {
        return WebResponse::empty(400).into_hyper_response(false);
    };

    if path != agent_comms_core::web_access::HELLO_PATH {
        return WebResponse::text(404, "text/plain; charset=utf-8", "Not Found")
            .into_hyper_response(false);
    }

    let Some(slot_guard) = try_acquire_hello_slot(&state.active_hello_sockets) else {
        return WebResponse::text(503, "text/plain; charset=utf-8", "Service Unavailable")
            .into_hyper_response(false);
    };

    let accept = crate::mesh::relay_server::compute_ws_accept(&ws_key);
    let upgrade_future = hyper::upgrade::on(&mut req);
    let pairing = Arc::clone(&state.pairing);
    let tickets = Arc::clone(&state.tickets);
    let port = state.policy.config.port;
    let timeout_ms = state.hello_timeout_ms;

    tokio::spawn(async move {
        let _guard = slot_guard;
        if let Ok(upgraded) = upgrade_future.await {
            crate::web::pairing::serve_hello_websocket(
                HyperIo::new(upgraded),
                pairing,
                tickets,
                port,
                timeout_ms,
            )
            .await;
        }
    });

    hyper::Response::builder()
        .status(101)
        .header("upgrade", "websocket")
        .header("connection", "Upgrade")
        .header("sec-websocket-accept", accept)
        .body(WebBody::empty())
        .unwrap_or_else(|_| hyper::Response::new(WebBody::empty()))
}

fn preflight_response() -> WebResponse {
    WebResponse::empty(204)
        .with_header("access-control-allow-methods", "GET, POST")
        .with_header(
            "access-control-allow-headers",
            format!("content-type, {LAST_EVENT_ID_HEADER}, {TICKET_HEADER}, {SESSION_HEADER}"),
        )
        .with_header("access-control-allow-private-network", "true")
        .with_header("access-control-max-age", "600")
}

fn apply_hosted_cors(mut resp: WebResponse, hosted: bool) -> WebResponse {
    if hosted {
        resp = resp
            .with_header("access-control-allow-origin", HOSTED_DASHBOARD_ORIGIN)
            .with_header("vary", "Origin")
            .with_header("access-control-expose-headers", SESSION_HEADER);
    }
    resp
}

async fn route_admitted_request(
    req: hyper::Request<Incoming>,
    remote_address: &str,
    hosted: bool,
    state: Arc<ServerState>,
) -> WebResponse {
    let method_str = req.method().as_str().to_owned();
    let is_get_or_head = *req.method() == http::Method::GET || *req.method() == http::Method::HEAD;
    let path = req.uri().path().to_owned();
    let query = req.uri().query().map(str::to_owned);
    let is_own = state.policy.is_own_client(remote_address);

    if is_get_or_head
        && let Some(dist_root) = &state.web_console_dist
        && let Some(console_resp) = serve_web_console(dist_root, &path)
    {
        return console_resp;
    }

    if is_get_or_head && path == PAIRING_PAGE_PATH {
        return serve_pairing_page(req.headers(), is_own, hosted, &state.pairing);
    }

    if is_get_or_head {
        match state.assets.resolve(&path) {
            AssetLookup::Found(payload) => {
                let mut resp = WebResponse::bytes(200, payload.content_type, payload.bytes);
                for (name, val) in payload.extra_headers {
                    resp = resp.with_header(*name, *val);
                }
                return resp;
            }
            AssetLookup::Unavailable => {
                return WebResponse::text(
                    503,
                    "text/plain; charset=utf-8",
                    FRONTEND_NOT_BUILT_BODY,
                );
            }
            AssetLookup::NotFound => {}
        }
    }

    if is_get_or_head && path == PROBE_PATH {
        return WebResponse::text(200, "application/json", probe_identity_json())
            .with_header("cache-control", "no-store");
    }

    if let Some(handler) = &state.api_handler {
        let ctx = WebRequestContext {
            method: method_str,
            path,
            query,
            headers: req.headers().clone(),
            remote_address: remote_address.to_owned(),
            hosted,
            is_own_client: is_own,
            request_timeout_ms: state.request_timeout_ms,
            sessions: Arc::clone(&state.sessions),
            tickets: Arc::clone(&state.tickets),
            pairing: Arc::clone(&state.pairing),
            shutdown: Arc::clone(&state.shutdown),
            closed: Arc::clone(&state.closed),
        };
        if let Some(resp) = handler.handle(ctx, req).await {
            return resp;
        }
    }

    WebResponse::json(404, &json!({ "error": "Not found" }))
}

fn serve_pairing_page(
    headers: &HeaderMap,
    is_own_client: bool,
    hosted: bool,
    pairing: &PairingSecretStore,
) -> WebResponse {
    let sec_fetch_bad = match headers.get_all("sec-fetch-site").iter().count() {
        0 => false,
        1 => headers
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .is_none_or(|site| !matches!(site.trim(), "none" | "same-origin")),
        _ => true,
    };

    if !is_own_client || sec_fetch_bad || hosted {
        return WebResponse::text(403, "text/plain", "Forbidden");
    }

    let secret = match pairing.current() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("agent-comms web UI pairing secret error: {err}");
            return WebResponse::json(500, &json!({ "error": "Internal server error" }));
        }
    };

    let mut resp = WebResponse::text(200, "text/html; charset=utf-8", pairing_page_html(&secret));
    for (name, val) in PAIRING_PAGE_HEADERS {
        resp = resp.with_header(*name, *val);
    }
    resp
}
