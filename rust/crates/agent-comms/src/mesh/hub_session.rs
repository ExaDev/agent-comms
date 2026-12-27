//! Native relay-hub WebSocket client session (`HubSession`), directory admission hook,
//! relayed room-verb dispatch, and `path.trace` support (`src/core/hub-session.ts`, `#516`).

use core::future::Future;
use core::pin::Pin;
use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::request_timeouts::{ROOM_REQUEST_TIMEOUT_MS, manage_request_timeout_ms};
use agent_comms_core::room_router::{
    FRAME_VERB, RoomRouterDecision, admits_relayed_request, plan_incoming_request,
};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use wire_mesh_core::domain::path_trace::{
    ManageRequestSender, PathTraceLocal, PathTraceResult, TracePath, trace_path,
};
use wire_mesh_core::domain::relay_channels::{RelayChannels, RelayOptions};
use wire_mesh_core::domain::relay_client::RelayClient;
use wire_mesh_core::domain::room_path::device_id_from_hex;
use wire_mesh_core::domain::session::{GossipConfig, HANDSHAKE_TIMEOUT};
use wire_mesh_core::domain::topology::DirectoryEntry;
use wire_mesh_core::domain::{
    HandlerRegistry, IncomingManageRequest, ManageRequestHandler, Session, SessionEvent,
    SessionOptions,
};
use wire_mesh_core::ports::{Clock, CoreError, Identity};
use wire_mesh_wire::identity::DeviceId;
use wire_mesh_wire::management::{ManageCommand, ManageError, ManageOutcome, RevocationEntry};
use wire_mesh_wire::tokens::{CapabilityScope, CoseSign1};
use wire_mesh_wire::value::CborValue;

use super::DOMAIN;
use super::cbor_json::manage_command_to_json;
use super::hub_link::HubLinkSession;
use super::relay_uplink::{HubWireHandle, SharedRawConnection, UplinkFeed, wrap_hub_connection};
use super::runtime::{NativeMeshCallbacks, RoomRequestOrigin, SessionRequestContext};
use super::ws_dial::connect_ws_url;

pub type HubBoolFn = Arc<dyn Fn() -> bool + Send + Sync>;
pub type HubTrustedFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type HubErrorFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type HubAddressesFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;
pub type HubAdmitDirectoryFn = Arc<
    dyn Fn(Vec<DirectoryEntry>) -> Pin<Box<dyn Future<Output = Vec<String>> + Send>> + Send + Sync,
>;
pub type HubRevocationsFn = Arc<dyn Fn(Vec<RevocationEntry>) + Send + Sync>;

/// Dependencies injected into [`HubSession`] by `NativeMeshNode`.
pub struct HubSessionDeps {
    pub own_device: DeviceId,
    pub room_join_approval_timeout_ms: u64,
    pub wire_identity: Arc<dyn Identity>,
    pub clock: Arc<dyn Clock>,
    pub callbacks: Arc<StdMutex<NativeMeshCallbacks>>,
    pub is_shutting_down: HubBoolFn,
    pub advertised_addresses: HubAddressesFn,
    pub is_trusted: HubTrustedFn,
    /// Whether a device is trusted by its id or vouched for by a trusted principal or machine.
    pub is_reachable: HubTrustedFn,
    /// Whether any principal or machine is trusted, so that a device may yet be vouched for.
    pub trusts_groups: HubBoolFn,
    pub admit_directory: HubAdmitDirectoryFn,
    pub on_revocations: HubRevocationsFn,
    pub on_error: HubErrorFn,
}

struct ActiveHubState {
    session: Arc<Session>,
    wire: Arc<HubWireHandle>,
    url: String,
    alive_tx: watch::Sender<bool>,
    alive_rx: watch::Receiver<bool>,
}

/// Manages one peer-mode relay-hub WebSocket [`Session`] with end-to-end relayed secure channels.
pub struct HubSession {
    deps: HubSessionDeps,
    active: StdMutex<Option<ActiveHubState>>,
    hub_peers_known: Arc<StdMutex<HashSet<String>>>,
}

impl HubSession {
    /// Creates an idle [`HubSession`].
    #[must_use]
    pub fn new(deps: HubSessionDeps) -> Arc<Self> {
        Arc::new(Self {
            deps,
            active: StdMutex::new(None),
            hub_peers_known: Arc::new(StdMutex::new(HashSet::new())),
        })
    }

    /// Own 64-char hex device identifier.
    #[must_use]
    pub fn own_device_hex(&self) -> String {
        hex_encode_lower(self.deps.own_device.as_bytes())
    }

    /// Whether a live hub session is currently established.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// URL currently dialled by the active hub session, if connected.
    #[must_use]
    pub fn current_url(&self) -> Option<String> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|act| act.url.clone())
    }

    /// Clones the currently active `wire_mesh_core::Session`, if connected.
    #[must_use]
    pub fn current_session(&self) -> Option<Arc<Session>> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|act| Arc::clone(&act.session))
    }

    /// Whether a relay uplink is currently attached to the active hub connection.
    #[must_use]
    pub fn has_uplink(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|act| act.wire.has_uplink())
    }

    /// Lets a coordinator relay attach its uplink onto the active upstream hub connection.
    pub fn attach_uplink(&self, attach: impl FnOnce(SharedRawConnection) -> UplinkFeed) -> bool {
        let wire = {
            self.active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|act| Arc::clone(&act.wire))
        };
        let Some(wire) = wire else {
            return false;
        };
        wire.attach_uplink(attach);
        true
    }

    /// Detaches the active relay uplink (if any), leaving the hub session itself intact.
    pub fn detach_uplink(&self) {
        let wire = {
            self.active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|act| Arc::clone(&act.wire))
        };
        if let Some(wire) = wire {
            wire.detach_uplink();
        }
    }

    /// Device hex identifiers admitted via hub directory gossip or verified trusted hub requests.
    #[must_use]
    pub fn peers(&self) -> Vec<String> {
        self.hub_peers_known
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// Resolves immediately when disconnected, or once the current hub session closes.
    pub async fn when_disconnected(&self) {
        let mut rx = {
            let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(act) => act.alive_rx.clone(),
                None => return,
            }
        };
        while *rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    /// Drops the currently live hub session, if any.
    pub async fn disconnect(&self) {
        let active = { self.active.lock().unwrap_or_else(|e| e.into_inner()).take() };
        if let Some(act) = active {
            let _ = act.alive_tx.send(false);
            act.wire.detach_uplink();
            let _ = act.session.close().await;
        }
    }

    /// Dials `url` (`ws://` or `wss://`) and opens a gossiping + relayed wire-mesh `Session`.
    ///
    /// # Errors
    ///
    /// Returns an error if dialing, WebSocket upgrade, or opening the session fails.
    pub async fn connect(self: &Arc<Self>, url: &str) -> Result<(), String> {
        let raw_conn = connect_ws_url(url).await?;
        if (self.deps.is_shutting_down)() {
            let mut c = raw_conn;
            let _ = c.close().await;
            return Ok(());
        }

        let (wrapped_conn, wire_handle) = wrap_hub_connection(raw_conn, self.deps.own_device)?;

        let relay_id = Arc::clone(&self.deps.wire_identity);
        let relay_clock = Arc::clone(&self.deps.clock);
        let gossip_cfg = GossipConfig {
            identity: Arc::clone(&self.deps.wire_identity),
            clock: Arc::clone(&self.deps.clock),
            addresses: (self.deps.advertised_addresses)(),
            accepted: false,
            handshake_timeout: HANDSHAKE_TIMEOUT,
        };
        let handler = Arc::new(HubManageRequestHandler {
            own_device_hex: self.own_device_hex(),
            is_reachable: Arc::clone(&self.deps.is_reachable),
            trusts_groups: Arc::clone(&self.deps.trusts_groups),
            callbacks: Arc::clone(&self.deps.callbacks),
            is_shutting_down: Arc::clone(&self.deps.is_shutting_down),
            is_trusted: Arc::clone(&self.deps.is_trusted),
            hub_peers_known: Arc::clone(&self.hub_peers_known),
            hub_url: url.to_owned(),
        });
        let registry = HandlerRegistry::new().fallback(handler);
        let options = SessionOptions::new()
            .relayed(move |link| {
                let sender = RelayClient::hello_sender(Arc::clone(&link));
                let channels = Arc::new(RelayChannels::new(
                    relay_id,
                    sender,
                    relay_clock,
                    RelayOptions::default(),
                ));
                Arc::new(RelayClient::new(link, channels))
            })
            .gossiping(gossip_cfg)
            .hub_address(url.to_owned());

        let (session, events_rx) =
            Session::accept_with(wrapped_conn, [DOMAIN.to_owned()], registry, options)
                .await
                .map_err(|err| err.to_string())?;
        let session = Arc::new(session);

        if (self.deps.is_shutting_down)() {
            wire_handle.detach_uplink();
            let _ = session.close().await;
            return Ok(());
        }

        let (alive_tx, alive_rx) = watch::channel(true);
        let replaced = {
            let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            guard.replace(ActiveHubState {
                session: Arc::clone(&session),
                wire: wire_handle,
                url: url.to_owned(),
                alive_tx,
                alive_rx,
            })
        };
        if let Some(old) = replaced {
            let _ = old.alive_tx.send(false);
            old.wire.detach_uplink();
            let _ = old.session.close().await;
        }

        self.spawn_event_loop(session, events_rx);
        Ok(())
    }

    /// Ends `session` and forgets it if it is still the current one.
    ///
    /// The event loop also stops while the hub's connection is up, when the node shuts down. A session that is dropped without being closed keeps its receive task, and with it the connection.
    async fn end_session(&self, session: &Arc<Session>) {
        let cleared = {
            let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .as_ref()
                .is_some_and(|act| Arc::ptr_eq(&act.session, session))
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some(act) = cleared {
            let _ = act.alive_tx.send(false);
            act.wire.detach_uplink();
        }
        let _ = session.close().await;
    }

    fn spawn_event_loop(
        self: &Arc<Self>,
        session: Arc<Session>,
        mut events_rx: mpsc::UnboundedReceiver<SessionEvent>,
    ) {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let mut next = None;
            while let Some(ev) = match next.take() {
                Some(ev) => Some(ev),
                None => events_rx.recv().await,
            } {
                if (me.deps.is_shutting_down)() {
                    break;
                }
                match ev {
                    SessionEvent::DirectoryChanged { .. } => {
                        // A gossip frame queues one event per advert, and one pass over the directory answers them all.
                        while next.is_none()
                            && let Ok(queued) = events_rx.try_recv()
                        {
                            if !matches!(queued, SessionEvent::DirectoryChanged { .. }) {
                                next = Some(queued);
                            }
                        }
                        let dir = session.directory().await;
                        let remote: Vec<DirectoryEntry> = dir
                            .into_iter()
                            .filter(|entry| entry.device != me.deps.own_device)
                            .collect();
                        if !remote.is_empty() {
                            let admitted = (me.deps.admit_directory)(remote).await;
                            if !admitted.is_empty() {
                                let mut known =
                                    me.hub_peers_known.lock().unwrap_or_else(|e| e.into_inner());
                                for dev in admitted {
                                    known.insert(dev);
                                }
                            }
                        }
                    }
                    SessionEvent::AdvertsRefused {
                        first,
                        reason,
                        count,
                    } => {
                        (me.deps.on_error)(&format!(
                            "hub gossip refused {count} advert(s) (first {}: {reason})",
                            hex_encode_lower(first.as_bytes())
                        ));
                    }
                    SessionEvent::RevocationAnnounced { entries } => {
                        if !entries.is_empty() {
                            (me.deps.on_revocations)(entries);
                        }
                    }
                    SessionEvent::Disconnected { .. } => break,
                    SessionEvent::HandshakeNegotiated { .. }
                    | SessionEvent::HandshakeRejected { .. }
                    | SessionEvent::HandshakeUnanswered
                    | SessionEvent::CoordinatorClaimed { .. }
                    | SessionEvent::Data { .. }
                    | SessionEvent::RelayedData { .. }
                    | SessionEvent::Bulk { .. } => {}
                }
            }
            me.end_session(&session).await;
        });
    }

    /// Sends one gossip extension update over the live hub session.
    ///
    /// # Errors
    ///
    /// Returns an error if no hub session is active or encoding/sending fails.
    pub async fn send_gossip_update(
        &self,
        extensions: Vec<(String, CborValue)>,
    ) -> Result<(), String> {
        let Some(session) = self.current_session() else {
            return Err("HubSession: not connected".to_owned());
        };
        session
            .send_gossip_update(extensions)
            .await
            .map_err(|err| err.to_string())
    }

    /// Sends a real room-domain manage request to `peer_device_hex` via a relay pairing on the
    /// hub session, returning `not_connected` when no hub session is live.
    pub async fn send_room_request(
        &self,
        peer_device_hex: &str,
        command: ManageCommand,
        scope: CapabilityScope,
        token: Option<CoseSign1>,
    ) -> ManageOutcome {
        let Some(session) = self.current_session() else {
            return ManageOutcome::Error(ManageError {
                code: "not_connected".to_owned(),
                message: None,
            });
        };
        let Some(target) = device_id_from_hex(peer_device_hex) else {
            return ManageOutcome::Error(ManageError {
                code: "no_route".to_owned(),
                message: Some(format!("invalid peer device id: {peer_device_hex}")),
            });
        };
        let timeout_ms = manage_request_timeout_ms(
            Some(command.params.command_verb()),
            self.deps.room_join_approval_timeout_ms as f64,
        ) as u64;
        match session
            .send_manage_request_via(
                target,
                command,
                scope,
                token,
                Some(Duration::from_millis(timeout_ms)),
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(err) => ManageOutcome::Error(ManageError {
                code: "not_connected".to_owned(),
                message: Some(err.to_string()),
            }),
        }
    }

    /// Traces the relayed hop to `peer_device_hex` via `wire_mesh_core::domain::path_trace::trace_path`.
    ///
    /// # Errors
    ///
    /// Returns an error string if the target ID is malformed or `trace_path` encounters a send/format failure.
    pub async fn trace_path(
        &self,
        peer_device_hex: &str,
        timeout_ms: Option<u64>,
    ) -> Result<PathTraceResult, String> {
        let (session, hub_url) = {
            let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(act) => (Arc::clone(&act.session), Some(act.url.clone())),
                None => {
                    return Ok(PathTraceResult {
                        rtt_ms: 0,
                        local: PathTraceLocal {
                            relayed: true,
                            hub_address: None,
                        },
                        remote: None,
                        outcome: ManageOutcome::Error(ManageError {
                            code: "not_connected".to_owned(),
                            message: None,
                        }),
                    });
                }
            }
        };
        let Some(target) = device_id_from_hex(peer_device_hex) else {
            return Err(format!("invalid peer device id: {peer_device_hex}"));
        };
        let sender = RelayedManageSender { session, target };
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(ROOM_REQUEST_TIMEOUT_MS as u64));
        trace_path(TracePath {
            sender: &sender,
            clock: self.deps.clock.as_ref(),
            scope: None,
            token: None,
            timeout: Some(timeout),
            relayed: true,
            local_hub_address: hub_url,
        })
        .await
        .map_err(|err| err.to_string())
    }
}

/// Thin wrapper adapting `Arc<HubSession>` to [`HubLinkSession`] so `connect` has `&Arc<HubSession>`.
pub struct HubSessionLinkAdapter(pub Arc<HubSession>);

#[async_trait::async_trait]
impl HubLinkSession for HubSessionLinkAdapter {
    async fn connect(&self, url: &str) -> Result<(), String> {
        self.0.connect(url).await
    }

    async fn disconnect(&self) {
        self.0.disconnect().await;
    }

    fn is_connected(&self) -> bool {
        self.0.is_connected()
    }

    async fn when_disconnected(&self) {
        self.0.when_disconnected().await;
    }
}

struct RelayedManageSender {
    session: Arc<Session>,
    target: DeviceId,
}

#[async_trait::async_trait]
impl ManageRequestSender for RelayedManageSender {
    async fn send_manage_request(
        &self,
        command: ManageCommand,
        scope: CapabilityScope,
        token: Option<CoseSign1>,
        timeout: Option<Duration>,
    ) -> Result<ManageOutcome, CoreError> {
        self.session
            .send_manage_request_via(self.target, command, scope, token, timeout)
            .await
    }
}

struct HubManageRequestHandler {
    own_device_hex: String,
    is_reachable: HubTrustedFn,
    trusts_groups: HubBoolFn,
    callbacks: Arc<StdMutex<NativeMeshCallbacks>>,
    is_shutting_down: HubBoolFn,
    is_trusted: HubTrustedFn,
    hub_peers_known: Arc<StdMutex<HashSet<String>>>,
    hub_url: String,
}

#[async_trait::async_trait]
impl ManageRequestHandler for HubManageRequestHandler {
    async fn handle(&self, request: IncomingManageRequest) -> ManageOutcome {
        if (self.is_shutting_down)() {
            return ManageOutcome::Error(ManageError {
                code: "shutting_down".to_owned(),
                message: None,
            });
        }
        if request.command.verb.0 == FRAME_VERB {
            return ManageOutcome::Error(ManageError {
                code: "unsupported_verb".to_owned(),
                message: None,
            });
        }
        let Some(from_device) = request.from_device else {
            return ManageOutcome::Error(ManageError {
                code: "unauthorized".to_owned(),
                message: None,
            });
        };
        let sender_hex = hex_encode_lower(from_device.as_bytes());
        if (self.is_trusted)(&sender_hex) {
            self.hub_peers_known
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(sender_hex.clone());
        }

        let cmd_json = manage_command_to_json(&request.command);
        let verb = cmd_json
            .get("verb")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = cmd_json.get("params");
        let handlers = self
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .room_verb_handlers
            .clone();
        let registered: Vec<String> = handlers.keys().cloned().collect();

        match plan_incoming_request(true, &sender_hex, verb, params, &registered) {
            RoomRouterDecision::DispatchRoomVerb { verb: inner_verb } => {
                if !admits_relayed_request(
                    &self.own_device_hex,
                    &inner_verb,
                    request.scope.path.as_deref(),
                    request.token.is_some(),
                    (self.is_reachable)(&sender_hex),
                ) {
                    // The proof that vouches for a device comes by gossip and may come later than its
                    // request, so the sender is told to try again and not that it is refused.
                    let code = if (self.trusts_groups)() {
                        "not_connected"
                    } else {
                        "unauthorized"
                    };
                    return ManageOutcome::Error(ManageError {
                        code: code.to_owned(),
                        message: None,
                    });
                }
                if let Some(handler) = handlers.get(&inner_verb) {
                    handler
                        .handle(
                            request,
                            SessionRequestContext {
                                peer_id: sender_hex,
                                policy: None,
                                origin: RoomRequestOrigin {
                                    relay_hub_address: Some(self.hub_url.clone()),
                                },
                            },
                        )
                        .await
                } else {
                    ManageOutcome::Error(ManageError {
                        code: "unsupported_verb".to_owned(),
                        message: None,
                    })
                }
            }
            RoomRouterDecision::LegacyNoopOk
            | RoomRouterDecision::LegacyRoute { .. }
            | RoomRouterDecision::UnsupportedVerb => ManageOutcome::Error(ManageError {
                code: "unsupported_verb".to_owned(),
                message: None,
            }),
        }
    }
}
