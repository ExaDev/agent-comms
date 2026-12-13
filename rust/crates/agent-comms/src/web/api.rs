//! Native dashboard HTTP API routes, action dispatcher, SSE event stream, and server builder (`#543`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use agent_comms_core::mesh_graph::MeshGraph;
use agent_comms_core::message_limits::MAX_MESSAGE_BYTES;
use agent_comms_core::naming::DisplayNameParts;
use agent_comms_core::web_access::SESSION_HEADER;
use agent_comms_core::web_events::{
    ActionResult, BrowserSerialisedState, DEFAULT_MAX_BUFFERED_EVENTS, DEFAULT_RETENTION_MS,
    EVENT_STREAM_KEEPALIVE, EVENT_STREAM_KEEPALIVE_MS, LAST_EVENT_ID_HEADER, MeshEvent,
    extract_resume_id, format_event_stream_event,
};
use agent_comms_types::{AgentIdentity, CommsError, Room, RoomMessage};
use async_trait::async_trait;
use bytes::Bytes;
use hyper::body::Incoming;
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, mpsc};

use crate::chat_controller::{ChatController, ChatControllerOptions};
use crate::web::access::single_header_value;
use crate::web::event_publisher::MeshEventPublisher;
use crate::web::pairing::{HostedSessions, PairingSecretStore, PairingTicketBook};
use crate::web::request_handling::{SseBodyStream, WebResponse, read_bounded_body};
use crate::web::server::{
    WebApiHandler, WebRequestContext, WebServerHandle, WebServerOptions, WebServerStartError,
    start_web_server,
};

const EVENTS_PATH: &str = "/api/events";
const DISPLAY_NAMES_PATH: &str = "/api/display-names";
const AGENTS_PATH: &str = "/api/agents";
const ROOMS_PATH: &str = "/api/rooms";
const MESH_GRAPH_PATH: &str = "/api/mesh/graph";
const MESH_TRACE_PATH: &str = "/api/mesh/trace";
const ACTION_PATH: &str = "/api/action";

/// Errors surfaced by [`DashboardBackend`] operations before mapping to HTTP responses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DashboardError {
    NotSupported(String),
    Client(String),
    Internal(String),
}

impl std::fmt::Display for DashboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSupported(msg) | Self::Client(msg) | Self::Internal(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DashboardError {}

impl From<CommsError> for DashboardError {
    fn from(err: CommsError) -> Self {
        if err.code == "NOT_SUPPORTED" {
            Self::NotSupported(err.message)
        } else {
            Self::Client(err.message)
        }
    }
}

/// Abstract backend consumed by [`DashboardApiHandler`], implemented by [`ChatController`] and
/// mockable in tests for exercising HTTP 500/501 error boundaries directly.
#[async_trait]
pub trait DashboardBackend: Send + Sync {
    async fn get_agents(&self) -> Result<Vec<AgentIdentity>, DashboardError>;
    async fn get_rooms(&self) -> Result<Vec<Room>, DashboardError>;
    async fn get_room_messages(
        &self,
        room_id: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, DashboardError>;
    async fn get_display_names(&self) -> Result<Vec<DisplayNameParts>, DashboardError>;
    async fn get_mesh_graph(&self) -> Result<MeshGraph, DashboardError>;
    async fn get_mesh_trace(
        &self,
        target: &str,
        timeout_ms: Option<u64>,
    ) -> Result<Value, DashboardError>;
    async fn execute_web_action(
        &self,
        params: &Map<String, Value>,
    ) -> Result<ActionResult, DashboardError>;
    fn serialise_browser_state(&self) -> BrowserSerialisedState;
}

#[async_trait]
impl DashboardBackend for ChatController {
    async fn get_agents(&self) -> Result<Vec<AgentIdentity>, DashboardError> {
        Ok(Self::get_agents(self))
    }

    async fn get_rooms(&self) -> Result<Vec<Room>, DashboardError> {
        Ok(Self::get_rooms(self))
    }

    async fn get_room_messages(
        &self,
        room_id: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, DashboardError> {
        Self::get_room_messages(self, room_id, since).map_err(DashboardError::from)
    }

    async fn get_display_names(&self) -> Result<Vec<DisplayNameParts>, DashboardError> {
        Ok(Self::get_display_names(self))
    }

    async fn get_mesh_graph(&self) -> Result<MeshGraph, DashboardError> {
        Self::mesh_graph(self).map_err(DashboardError::from)
    }

    async fn get_mesh_trace(
        &self,
        target: &str,
        timeout_ms: Option<u64>,
    ) -> Result<Value, DashboardError> {
        Self::mesh_trace(self, target, timeout_ms)
            .await
            .map_err(DashboardError::from)
    }

    async fn execute_web_action(
        &self,
        params: &Map<String, Value>,
    ) -> Result<ActionResult, DashboardError> {
        Self::execute_web_action(self, params)
            .await
            .map_err(DashboardError::from)
    }

    fn serialise_browser_state(&self) -> BrowserSerialisedState {
        BrowserSerialisedState::from(self.mesh_node().serialise())
    }
}

struct StreamControl {
    stream_id: u64,
    ended: AtomicBool,
    abort: Notify,
    sub_id: u64,
    publisher: Arc<MeshEventPublisher>,
    sessions: Arc<HostedSessions>,
    session_token: StdMutex<Option<String>>,
    active_streams: Weak<StdMutex<HashMap<u64, Arc<StreamControl>>>>,
}

impl StreamControl {
    fn teardown(&self) {
        if self.ended.swap(true, Ordering::AcqRel) {
            return;
        }
        self.abort.notify_waiters();
        self.publisher.unsubscribe(self.sub_id);
        if let Some(map) = self.active_streams.upgrade() {
            map.lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.stream_id);
        }
        if let Some(token) = self
            .session_token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            self.sessions.close(&token);
        }
    }
}

/// [`WebApiHandler`] implementing `/api/events` (SSE), REST read endpoints, and `POST /api/action`.
pub struct DashboardApiHandler {
    backend: Arc<dyn DashboardBackend>,
    publisher: Arc<MeshEventPublisher>,
    keepalive_ms: u64,
    max_body_bytes: usize,
    active_streams: Arc<StdMutex<HashMap<u64, Arc<StreamControl>>>>,
    next_stream_id: AtomicU64,
}

impl std::fmt::Debug for DashboardApiHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashboardApiHandler")
            .field("keepalive_ms", &self.keepalive_ms)
            .field("max_body_bytes", &self.max_body_bytes)
            .field("open_event_streams", &self.open_event_streams())
            .finish_non_exhaustive()
    }
}

impl DashboardApiHandler {
    /// Creates a handler using default 15 s SSE keepalives and `MAX_MESSAGE_BYTES` action limits.
    #[must_use]
    pub fn new(backend: Arc<dyn DashboardBackend>, publisher: Arc<MeshEventPublisher>) -> Self {
        Self::with_limits(
            backend,
            publisher,
            EVENT_STREAM_KEEPALIVE_MS,
            MAX_MESSAGE_BYTES,
        )
    }

    /// Creates a handler with explicit SSE keepalive interval and bounded POST body limit.
    #[must_use]
    pub fn with_limits(
        backend: Arc<dyn DashboardBackend>,
        publisher: Arc<MeshEventPublisher>,
        keepalive_ms: u64,
        max_body_bytes: usize,
    ) -> Self {
        Self {
            backend,
            publisher,
            keepalive_ms: keepalive_ms.max(1),
            max_body_bytes: max_body_bytes.max(1),
            active_streams: Arc::new(StdMutex::new(HashMap::new())),
            next_stream_id: AtomicU64::new(1),
        }
    }

    /// Number of currently open `GET /api/events` streams.
    #[must_use]
    pub fn open_event_streams(&self) -> usize {
        self.active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Closes every currently open `GET /api/events` stream immediately.
    pub fn drop_event_streams(&self) {
        let streams: Vec<Arc<StreamControl>> = self
            .active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for ctl in streams {
            ctl.teardown();
        }
    }

    fn serve_event_stream(&self, ctx: &WebRequestContext) -> WebResponse {
        let header_resume = single_header_value(&ctx.headers, LAST_EVENT_ID_HEADER);
        let query_resume = find_query_param(ctx.query.as_deref(), "lastEventId");
        let resume_id = extract_resume_id(header_resume.as_deref(), query_resume.as_deref());

        let (sub_id, initial_events, mut live_rx) =
            self.publisher
                .subscribe_with_initial(resume_id.as_deref(), || MeshEvent::StateSync {
                    state: self.backend.serialise_browser_state(),
                });

        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let control = Arc::new(StreamControl {
            stream_id,
            ended: AtomicBool::new(false),
            abort: Notify::new(),
            sub_id,
            publisher: Arc::clone(&self.publisher),
            sessions: Arc::clone(&ctx.sessions),
            session_token: StdMutex::new(None),
            active_streams: Arc::downgrade(&self.active_streams),
        });

        let mut session_header: Option<String> = None;
        if ctx.hosted {
            let revoke_ctl = Arc::clone(&control);
            let Some(token) = ctx.sessions.open(move || {
                revoke_ctl.teardown();
            }) else {
                control.teardown();
                return WebResponse::text(401, "text/plain; charset=utf-8", "Unauthorized")
                    .with_header("www-authenticate", "Bearer");
            };
            *control
                .session_token
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(token.clone());
            session_header = Some(token);
        }

        self.active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(stream_id, Arc::clone(&control));

        let (tx, rx) = mpsc::unbounded_channel::<Bytes>();
        let drop_ctl = Arc::clone(&control);
        let sse_body = SseBodyStream::new(rx, move || {
            drop_ctl.teardown();
        });

        let writer_ctl = Arc::clone(&control);
        let shutdown = Arc::clone(&ctx.shutdown);
        let closed = Arc::clone(&ctx.closed);
        let keepalive_ms = self.keepalive_ms;

        tokio::spawn(async move {
            let shutdown_fut = shutdown.notified();
            tokio::pin!(shutdown_fut);
            // Enable readiness tracking before reading `closed` so a concurrent `close()` notify
            // can never be missed.
            shutdown_fut.as_mut().enable();

            let abort_fut = writer_ctl.abort.notified();
            tokio::pin!(abort_fut);
            abort_fut.as_mut().enable();

            if closed.load(Ordering::Acquire) || writer_ctl.ended.load(Ordering::Acquire) {
                writer_ctl.teardown();
                return;
            }

            for item in initial_events {
                if writer_ctl.ended.load(Ordering::Acquire)
                    || tx
                        .send(Bytes::from(format_event_stream_event(&item)))
                        .is_err()
                {
                    writer_ctl.teardown();
                    return;
                }
            }

            let mut keepalive = tokio::time::interval(Duration::from_millis(keepalive_ms));
            keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            keepalive.tick().await;

            loop {
                tokio::select! {
                    biased;
                    () = &mut abort_fut => break,
                    () = &mut shutdown_fut => break,
                    maybe_event = live_rx.recv() => {
                        match maybe_event {
                            Some(ev) => {
                                if tx.send(Bytes::from(format_event_stream_event(&ev))).is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    _ = keepalive.tick() => {
                        if tx
                            .send(Bytes::from_static(EVENT_STREAM_KEEPALIVE.as_bytes()))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            writer_ctl.teardown();
        });

        let mut resp = WebResponse::sse(sse_body);
        if let Some(token) = session_header {
            resp = resp.with_header(SESSION_HEADER, token);
        }
        resp
    }
}

#[async_trait]
impl WebApiHandler for DashboardApiHandler {
    async fn handle(
        &self,
        ctx: WebRequestContext,
        req: hyper::Request<Incoming>,
    ) -> Option<WebResponse> {
        if ctx.path == EVENTS_PATH && ctx.method == "GET" {
            return Some(self.serve_event_stream(&ctx));
        }

        if ctx.path == DISPLAY_NAMES_PATH && ctx.method == "GET" {
            return Some(json_route_bytes(
                self.backend
                    .get_display_names()
                    .await
                    .map(|v| serde_json::to_vec(&v)),
            ));
        }

        if ctx.path == AGENTS_PATH && ctx.method == "GET" {
            return Some(json_route_bytes(
                self.backend
                    .get_agents()
                    .await
                    .map(|v| serde_json::to_vec(&v)),
            ));
        }

        if ctx.path == ROOMS_PATH && ctx.method == "GET" {
            return Some(json_route_bytes(
                self.backend
                    .get_rooms()
                    .await
                    .map(|v| serde_json::to_vec(&v)),
            ));
        }

        if ctx.method == "GET"
            && let Some(raw_room_id) = match_room_messages_segment(&ctx.path)
        {
            if raw_room_id.is_empty() {
                return Some(json_error(400, "Room ID required"));
            }
            let Ok(room_id) = decode_uri_component(raw_room_id) else {
                return Some(json_error(400, "Invalid room ID"));
            };
            let since = find_query_param(ctx.query.as_deref(), "since");
            return Some(json_route_bytes(
                self.backend
                    .get_room_messages(&room_id, since.as_deref())
                    .await
                    .map(|v| serde_json::to_vec(&v)),
            ));
        }

        if ctx.path == MESH_GRAPH_PATH && ctx.method == "GET" {
            return Some(match self.backend.get_mesh_graph().await {
                Ok(graph) => json_bytes_response(serde_json::to_vec(&graph)),
                Err(DashboardError::NotSupported(msg)) => json_error(501, &msg),
                Err(DashboardError::Client(msg)) => json_error(500, &msg),
                Err(DashboardError::Internal(msg)) => {
                    eprintln!("agent-comms web UI: {msg}");
                    json_error(500, "Internal server error")
                }
            });
        }

        if ctx.path == MESH_TRACE_PATH && ctx.method == "GET" {
            let target = find_query_param(ctx.query.as_deref(), "target");
            let Some(target) = target.filter(|s| !s.is_empty()) else {
                return Some(json_error(400, "target query parameter required"));
            };
            let timeout_ms = parse_timeout_ms_query(ctx.query.as_deref());
            return Some(
                match self.backend.get_mesh_trace(&target, timeout_ms).await {
                    Ok(val) => WebResponse::json(200, &val),
                    Err(DashboardError::NotSupported(msg)) => json_error(501, &msg),
                    Err(DashboardError::Client(msg)) => json_error(400, &msg),
                    Err(DashboardError::Internal(msg)) => {
                        eprintln!("agent-comms web UI: {msg}");
                        json_error(400, "Internal server error")
                    }
                },
            );
        }

        if ctx.path == ACTION_PATH && ctx.method == "POST" {
            let content_length = ctx
                .headers
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            let body_bytes = match read_bounded_body(
                req.into_body(),
                content_length,
                self.max_body_bytes,
                ctx.request_timeout_ms,
            )
            .await
            {
                Ok(b) => b,
                Err(err) => return Some(err.into_response()),
            };
            let Ok(text) = std::str::from_utf8(&body_bytes) else {
                return Some(json_error(400, "Invalid JSON"));
            };
            let Ok(Value::Object(params)) = serde_json::from_str::<Value>(text) else {
                return Some(json_error(400, "Invalid JSON"));
            };
            return Some(json_route_bytes(
                self.backend
                    .execute_web_action(&params)
                    .await
                    .map(|v| serde_json::to_vec(&v)),
            ));
        }

        None
    }
}

/// Subscription tokens attaching a [`ChatController`] / `NativeMeshNode` to a [`MeshEventPublisher`].
#[derive(Debug)]
pub struct PublisherWiring {
    controller: ChatController,
    patch_token: StdMutex<Option<u64>>,
    message_token: StdMutex<Option<u64>>,
}

impl PublisherWiring {
    /// Detaches both mesh state-patch and delivery callbacks idempotently.
    pub fn detach(&self) {
        if let Some(tok) = self
            .patch_token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = self.controller.mesh_node().remove_patch_listener(tok);
        }
        if let Some(tok) = self
            .message_token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = self.controller.remove_message_listener(tok);
        }
    }
}

impl Drop for PublisherWiring {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Subscribes `publisher` to live state patches and delivery events from `controller`.
#[must_use]
pub fn attach_controller_to_publisher(
    controller: &ChatController,
    publisher: &Arc<MeshEventPublisher>,
) -> PublisherWiring {
    let pub_for_patch = Arc::clone(publisher);
    let patch_token = controller
        .mesh_node()
        .add_patch_listener(Arc::new(move |patch| {
            pub_for_patch.publish(MeshEvent::StatePatch {
                patch: patch.clone(),
            });
        }));

    let pub_for_delivery = Arc::clone(publisher);
    let message_token = controller.add_message_listener(Arc::new(move |event| {
        pub_for_delivery.publish(MeshEvent::Delivery {
            event: event.clone(),
        });
    }));

    PublisherWiring {
        controller: controller.clone(),
        patch_token: StdMutex::new(Some(patch_token)),
        message_token: StdMutex::new(Some(message_token)),
    }
}

/// Configuration for [`create_dashboard_web_server`].
#[derive(Default)]
pub struct DashboardWebServerOptions {
    pub server: WebServerOptions,
    pub controller: Option<ChatController>,
    pub controller_init: Option<ChatControllerOptions>,
    pub backend_override: Option<Arc<dyn DashboardBackend>>,
    pub keepalive_ms: Option<u64>,
    pub max_body_bytes: Option<usize>,
    pub retention_ms: Option<u64>,
    pub max_buffered_events: Option<usize>,
    pub clock: Option<crate::web::event_publisher::PublisherClock>,
}

/// Combined controller + HTTP/SSE dashboard server handle.
pub struct DashboardWebServerHandle {
    server: WebServerHandle,
    controller: ChatController,
    owns_controller: bool,
    publisher: Arc<MeshEventPublisher>,
    api: Arc<DashboardApiHandler>,
    wiring: StdMutex<Option<PublisherWiring>>,
}

impl std::fmt::Debug for DashboardWebServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashboardWebServerHandle")
            .field("port", &self.server.port())
            .field("bind_host", &self.server.bind_host())
            .field("owns_controller", &self.owns_controller)
            .finish_non_exhaustive()
    }
}

impl DashboardWebServerHandle {
    #[must_use]
    pub fn server(&self) -> &WebServerHandle {
        &self.server
    }

    #[must_use]
    pub fn controller(&self) -> &ChatController {
        &self.controller
    }

    #[must_use]
    pub fn publisher(&self) -> &Arc<MeshEventPublisher> {
        &self.publisher
    }

    #[must_use]
    pub const fn port(&self) -> u16 {
        self.server.port()
    }

    #[must_use]
    pub fn bind_host(&self) -> &str {
        self.server.bind_host()
    }

    #[must_use]
    pub fn local_url(&self) -> String {
        self.server.local_url()
    }

    #[must_use]
    pub fn access_token(&self) -> Option<&str> {
        self.server.access_token()
    }

    #[must_use]
    pub fn access_urls(&self) -> Vec<String> {
        self.server.access_urls()
    }

    #[must_use]
    pub fn pairing(&self) -> &Arc<PairingSecretStore> {
        self.server.pairing()
    }

    #[must_use]
    pub fn tickets(&self) -> &Arc<PairingTicketBook> {
        self.server.tickets()
    }

    #[must_use]
    pub fn sessions(&self) -> &Arc<HostedSessions> {
        self.server.sessions()
    }

    #[must_use]
    pub fn open_event_streams(&self) -> usize {
        self.api.open_event_streams()
    }

    pub fn drop_event_streams(&self) {
        self.api.drop_event_streams();
    }

    /// Drops active SSE streams, detaches publisher listeners, and shuts down the HTTP server.
    pub async fn close(&self) {
        self.api.drop_event_streams();
        if let Some(wiring) = self.wiring.lock().unwrap_or_else(|e| e.into_inner()).take() {
            wiring.detach();
        }
        self.server.close().await;
        if self.owns_controller {
            self.controller.shutdown().await;
        }
    }
}

/// Starts the full native web server wired with `/api/events`, REST endpoints, and `POST /api/action`.
///
/// # Errors
///
/// Returns [`WebServerStartError`] if controller initialisation, binding, or pairing setup fails;
/// releases an internally-created controller on failure before returning.
pub async fn create_dashboard_web_server(
    mut options: DashboardWebServerOptions,
) -> Result<DashboardWebServerHandle, WebServerStartError> {
    let (controller, owns_controller) = match options.controller.take() {
        Some(existing) => (existing, false),
        None => {
            let init_opts =
                options
                    .controller_init
                    .take()
                    .unwrap_or_else(|| ChatControllerOptions {
                        user_name: "user".to_owned(),
                        ..ChatControllerOptions::default()
                    });
            let ctrl = ChatController::init(init_opts)
                .await
                .map_err(WebServerStartError::Random)?;
            (ctrl, true)
        }
    };

    let retention_ms = options.retention_ms.unwrap_or(DEFAULT_RETENTION_MS);
    let max_buffered = options
        .max_buffered_events
        .unwrap_or(DEFAULT_MAX_BUFFERED_EVENTS);
    let publisher = match options.clock.take() {
        Some(clock) => Arc::new(MeshEventPublisher::with_clock(
            retention_ms,
            max_buffered,
            clock,
        )),
        None => Arc::new(MeshEventPublisher::with_options(retention_ms, max_buffered)),
    };

    let backend: Arc<dyn DashboardBackend> = options
        .backend_override
        .take()
        .unwrap_or_else(|| Arc::new(controller.clone()));
    let api = Arc::new(DashboardApiHandler::with_limits(
        backend,
        Arc::clone(&publisher),
        options.keepalive_ms.unwrap_or(EVENT_STREAM_KEEPALIVE_MS),
        options.max_body_bytes.unwrap_or(MAX_MESSAGE_BYTES),
    ));

    let mut server_opts = options.server;
    if server_opts.peer_id == "local-bridge" {
        server_opts.peer_id = controller.mesh_node().peer_id().to_owned();
    }
    server_opts.api_handler = Some(Arc::clone(&api) as Arc<dyn WebApiHandler>);

    let server = match start_web_server(server_opts).await {
        Ok(srv) => srv,
        Err(err) => {
            if owns_controller {
                controller.shutdown().await;
            }
            return Err(err);
        }
    };

    let wiring = attach_controller_to_publisher(&controller, &publisher);
    Ok(DashboardWebServerHandle {
        server,
        controller,
        owns_controller,
        publisher,
        api,
        wiring: StdMutex::new(Some(wiring)),
    })
}

fn json_error(status: u16, message: &str) -> WebResponse {
    WebResponse::json(status, &json!({ "error": message }))
}

fn json_bytes_response(encoded: serde_json::Result<Vec<u8>>) -> WebResponse {
    match encoded {
        Ok(bytes) => WebResponse::bytes(200, "application/json; charset=utf-8", bytes),
        Err(err) => {
            eprintln!("agent-comms web UI: failed to serialise JSON response: {err}");
            json_error(500, "Internal server error")
        }
    }
}

fn json_route_bytes(res: Result<serde_json::Result<Vec<u8>>, DashboardError>) -> WebResponse {
    match res {
        Ok(encoded) => json_bytes_response(encoded),
        Err(err) => {
            eprintln!("agent-comms web UI: {err}");
            json_error(500, "Internal server error")
        }
    }
}

fn match_room_messages_segment(path: &str) -> Option<&str> {
    let mut iter = path.split('/');
    let first = iter.next()?;
    let seg1 = iter.next()?;
    let seg2 = iter.next()?;
    let seg3 = iter.next()?;
    let seg4 = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    if first.is_empty() && seg1 == "api" && seg2 == "rooms" && seg4 == "messages" {
        Some(seg3)
    } else {
        None
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Strict UTF-8 percent-decoder matching ECMAScript `decodeURIComponent`.
fn decode_uri_component(raw: &str) -> Result<String, ()> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return Err(());
            }
            let hi = hex_nibble(bytes[idx + 1]).ok_or(())?;
            let lo = hex_nibble(bytes[idx + 2]).ok_or(())?;
            out.push((hi << 4) | lo);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn decode_form_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        match bytes[idx] {
            b'+' => {
                out.push(b' ');
                idx += 1;
            }
            b'%' if idx + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) =
                    (hex_nibble(bytes[idx + 1]), hex_nibble(bytes[idx + 2]))
                {
                    out.push((hi << 4) | lo);
                    idx += 3;
                } else {
                    out.push(b'%');
                    idx += 1;
                }
            }
            other => {
                out.push(other);
                idx += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn find_query_param(query: Option<&str>, target_key: &str) -> Option<String> {
    let raw_query = query?;
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if decode_form_component(k) == target_key {
            return Some(decode_form_component(v));
        }
    }
    None
}

fn parse_timeout_ms_query(query: Option<&str>) -> Option<u64> {
    let raw = find_query_param(query, "timeoutMs")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let val = trimmed.parse::<f64>().ok()?;
    if val.is_finite() && val >= 0.0 {
        Some(val as u64)
    } else {
        None
    }
}
