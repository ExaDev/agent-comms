//! Tokio runtime, mutual-TLS session lifecycle, quarantine gate, listener
//! management, coordinator election, and gossip integration around `MeshNode`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Duration;

use agent_comms_core::agent_registry::{AgentUpdatePatch, RegisterAgentInput};
use agent_comms_core::comms_store::{
    AgentPatch, AsyncCommsStore, CreateRoomOptions, RegisterAgentOptions, SendRoomMessageOptions,
    SentDm, SentRoomMessage, StoreError, StoredIdentityRef,
};
use agent_comms_core::coordinator_role::CoordinatorClaimView;
use agent_comms_core::data_directory::resolve_data_dir;
use agent_comms_core::delivery_engine::DeliveryEffect;
use agent_comms_core::directory_admission::{MAX_VERIFICATIONS_PER_BATCH, PROOF_SOURCES};
use agent_comms_core::election_sessions::ElectionSessionsState;
use agent_comms_core::gateway_trust::{
    FileGatewayTrustBackend, GroupKind, VerifiedMember, Voucher,
};
use agent_comms_core::gossip_directory::{HubAnnouncement, find_presence_advert};
use agent_comms_core::gossip_extensions::{
    HUB_HEARTBEAT_INTERVAL_MS, PRESENCE_READVERTISE_INTERVAL_MS,
};
use agent_comms_core::host::Host;
use agent_comms_core::hub_forwarding::{HubForwardDecision, plan_hub_forwarding};
use agent_comms_core::identity::PeerIdentity;
use agent_comms_core::identity_store::CapabilityTokenData;
use agent_comms_core::lan_web_uis::LanWebUiEntry;
use agent_comms_core::machine_identity::{MachineIdentityOptions, load_or_create_machine_identity};
use agent_comms_core::membership_proof::{
    MembershipProofVerdict, mint_membership_proof, verify_membership_proof,
};
use agent_comms_core::membership_proofs::PROOF_REFRESH_INTERVAL_MS;
use agent_comms_core::mesh_graph::{
    MeshGraph, TracePathRoute, compute_mesh_graph_from_adverts, format_mesh_trace_result_json,
    not_connected_trace_result, plan_trace_mesh_path,
};
use agent_comms_core::mesh_node::{
    ListenerPolicy, MeshEffect, MeshNode, MeshNodeOptions, QuarantineDecision, TransportEvent,
    decide_quarantined_frame,
};
use agent_comms_core::naming::{
    DisplayNameParts, ResolvedNamer, collect_name_parts, merge_self_names,
};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::pgp_keyserver::KEYSERVER_BASE_URL;
use agent_comms_core::request_timeouts::{ROOM_REQUEST_TIMEOUT_MS, manage_request_timeout_ms};
use agent_comms_core::room_lifecycle::{
    JoinRoomStartPlan, LeaveRoomPlan, joins_on_record, plan_create_room, plan_decline_invite,
    plan_destroy_room, plan_kick_from_room,
};
use agent_comms_core::room_protocol::PendingRoomRequestQueue;
use agent_comms_core::room_router::{LegacyRouteAction, RoomRouterDecision, plan_incoming_request};
use agent_comms_core::send_outcome::{SendOutcome, classify_manage_outcome};
use agent_comms_core::tool::{
    CommsContext, CommsTool, CommsToolOptions, MeshOnlyFeatures, ToolHost, ToolNamer, ToolNaming,
};
use agent_comms_core::tool_format::{
    CommsResult, ListenerInfoInput, MeshTraceResultInput, PendingConnectionInput,
    PendingRoomJoinInput, format_internal_error,
};
use agent_comms_core::user_identity::{UserIdentityOptions, load_or_create_user_identity};
use agent_comms_core::wire_mesh_bridge::{cose_sign1_from_token_data, token_data_from_cose_sign1};
use agent_comms_types::errors::CODE_INVALID_NAME;
use agent_comms_types::{
    AgentIdentity, AgentStatus, CODE_MINT_FAILED, CommsAction, CommsError, DeliveryEvent,
    DmMessage, MeshMessage, MeshStatePatch, MeshVisibility, OrderedMap, PeerInfo, Room,
    RoomMessage, RoomType, SerialisedState, StreamingBehavior, format_iso_timestamp_ms,
};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, oneshot};
use tokio::task::AbortHandle;
use wire_mesh_kernel::adapters::SystemClock;
use wire_mesh_kernel::adapters::node_identity::NodeIdentity;
use wire_mesh_kernel::domain::path_trace::{
    PathTraceLocal, PathTraceResult, TracePath, build_path_trace_command, path_trace_scope,
    trace_path,
};
use wire_mesh_kernel::domain::room_path::device_id_from_hex;
use wire_mesh_kernel::domain::topology::DirectoryEntry;
use wire_mesh_kernel::ports::{Clock, Connection, Identity, ListenGuard, Transport};
use wire_mesh_kernel::wire::management::{
    ManageCommand, ManageError, ManageOk, ManageOutcome, ManageParams,
};
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb};
use wire_mesh_kernel::wire::transport::CoordinatorFrame;
use wire_mesh_kernel::wire::value::{CanonicalMap, CborValue};
use wire_mesh_tokio::adapters::{ChannelTls, TlsIdentity, TlsTransport};
use wire_mesh_tokio::domain::session::{GossipConfig, HANDSHAKE_TIMEOUT};
use wire_mesh_tokio::domain::{
    HandlerRegistry, IncomingManageRequest, ManageRequestHandler, Session, SessionEvent,
    SessionOptions,
};

use agent_comms_core::tool_format::WebUrlStatus;

use crate::https_client::{HttpsClient, fetch_pgp_public_key_by_fingerprint_from};
use crate::std_host::StdHost;
use crate::version_check::VersionDriftChecker;

use super::DOMAIN;
use super::cbor_json::{
    build_frame_command, format_host_port, is_loopback_address, json_map_to_extension_pairs,
    manage_command_to_json, peer_advert_to_gossip_entry,
};
use super::discovery::{DiscoveryManager, create_default_discovery};
use super::first_contact::{
    DiscoveredPeer, FIRST_CONTACT_INTERVAL_MS, FirstContact, FirstContactOptions,
    beacon_name_for_peer,
};
use super::frame_scope;
use super::hub_link::{
    HUB_LINK_POLL_INTERVAL_MS, HUB_RECONNECT_INITIAL_DELAY_MS, HUB_RECONNECT_MAX_DELAY_MS,
};
use super::hub_session::{HubSession, HubSessionDeps};
use super::listener_registry::{
    ListenerInfo, ListenerRegistry, TrackedListener, listener_port, mint_listener_id,
    retry_bind_on_addr_in_use, retry_dial,
};
use super::pending_connection::{PendingConnectionEntry, PendingConnections};
use super::relay_role::{RelayRole, RelayRoleDeps};
use super::relay_server::{
    ALL_INTERFACES_HOST, RELAY_ADMISSION_TIMEOUT_MS, RELAY_REQUEST_TIMEOUT_MS,
};
use super::room_wire::{
    RoomJoinDecision, SharedRevocationView, directed_payload_to_params,
    register_default_room_verb_handlers,
};
use super::ws_dial;

const COORDINATOR_HOST: &str = "127.0.0.1";
/// Set in the reply to a `peer_list` frame by a node that sends its state on every session it opens. A node without it (11.4.2 and earlier) sends state only to whoever dials its data server.
const SHARES_STATE_KEY: &str = "sharesStateOnConnect";
/// Set in the reply to an introduction by a node that still counts the peer as present when one of their two sessions closes. A node without it takes the peer for gone, so its sessions are left alone.
const KEEPS_PEER_KEY: &str = "keepsPeerWithAnotherSession";
const DRAIN_CLOSE_TIMEOUT_MS: u64 = 500;

/// How long a node that shuts down waits for all its sessions to close.
const SESSIONS_CLOSE_WAIT: Duration = Duration::from_secs(2);

/// How long a node that shuts down waits for its peers to answer that it is leaving. Whoever ended it may not wait much longer, and the role still has to be handed over.
const FAREWELL_WAIT: Duration = Duration::from_secs(3);

/// After what time a message that no peer answers is given up if it still waits to be sent: the time an answer may take to any other.
pub(super) const STUCK_SEND_LIMIT: Duration = Duration::from_millis(ROOM_REQUEST_TIMEOUT_MS as u64);
/// How long a node that belongs to no coordinator waits before it dials the well-known port again.
/// It is well inside the wait before a claim, so a node that missed one dial joins without claiming.
const COORDINATOR_REJOIN_INTERVAL_MS: u64 = 2_000;

/// How long a message for every peer, which none has to answer, waits to be sent before its sender goes on without the slow ones.
pub(super) const PEER_SEND_WAIT: Duration = Duration::from_secs(1);

/// Metadata describing where an incoming room-verb request arrived from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomRequestOrigin {
    pub relay_hub_address: Option<String>,
}

/// Session metadata handed to [`NativeRoomVerbHandler`].
#[derive(Clone, Debug)]
pub struct SessionRequestContext {
    pub peer_id: String,
    pub policy: Option<ListenerPolicy>,
    pub origin: RoomRequestOrigin,
}

/// Async handler invoked for approved non-frame room/capability verbs keyed by `params.verb`.
#[async_trait::async_trait]
pub trait NativeRoomVerbHandler: Send + Sync {
    async fn handle(
        &self,
        request: IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome;
}

pub type DeliveryCallback = Arc<dyn Fn(&str, &DeliveryEvent) + Send + Sync>;
pub type PatchCallback = Arc<dyn Fn(&MeshStatePatch) + Send + Sync>;
pub type ErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;
pub type CoordinatorRoleCallback = Arc<dyn Fn(bool) + Send + Sync>;

/// Optional event callbacks and room-verb handlers wired into [`NativeMeshNode`].
#[derive(Clone, Default)]
pub struct NativeMeshCallbacks {
    pub on_delivery: Option<DeliveryCallback>,
    pub on_patch: Option<PatchCallback>,
    pub on_error: Option<ErrorCallback>,
    pub on_coordinator_role_changed: Option<CoordinatorRoleCallback>,
    pub room_verb_handlers: HashMap<String, Arc<dyn NativeRoomVerbHandler>>,
}

/// The account key and the machine key, in that order.
pub(crate) struct GroupKeys([NodeIdentity; 2]);

impl fmt::Debug for GroupKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GroupKeys(..)")
    }
}

/// Construction settings for [`NativeMeshNode`].
#[derive(Clone, Debug)]
pub struct NativeMeshConfig {
    pub identity: PeerIdentity,
    pub node_options: MeshNodeOptions,
    pub presence_readvertise_interval_ms: u64,
    /// How often an unchanged advert is announced to the hub again.
    pub hub_heartbeat_interval_ms: u64,
    pub enable_gossip_interval: bool,
    /// How often a node that belongs to no coordinator dials the well-known port again.
    pub coordinator_rejoin_interval_ms: u64,
    pub agent_comms_version: String,
    pub cc_peer_version: Option<String>,
    pub relay_listen_host: String,
    pub hub_reconnect_initial_delay_ms: u64,
    pub hub_reconnect_max_delay_ms: u64,
    pub hub_link_poll_interval_ms: u64,
    pub relay_request_timeout_ms: u64,
    pub relay_admission_timeout_ms: u64,
    pub discovery: Option<Arc<DiscoveryManager>>,
    pub https_client: Option<Arc<HttpsClient>>,
    pub pgp_keyserver_base_url: Option<String>,
    pub user_principal_id: Option<String>,
    pub machine_id: Option<String>,
    /// The account and machine keys that vouch for this device, set by [`Self::attach_groups`].
    pub(crate) group_keys: Option<Arc<GroupKeys>>,
    pub version_checker: Option<Arc<VersionDriftChecker>>,
}

/// How long a node waits for its machine before it dials the public hub itself.
struct RelayWaits {
    /// For a coordinator nobody has told it of.
    election: Duration,
    /// For a session to a coordinator it has been told of.
    known_coordinator: Duration,
    /// For the relay of a coordinator it has a session to.
    machine_relay: Duration,
}

impl RelayWaits {
    const fn of(config: &NativeMeshConfig) -> Self {
        let claim_wait_ms = config.node_options.coordinator_claim_wait_ms;
        let poll_ms = config.hub_link_poll_interval_ms;
        Self {
            // Another node may claim the role only at the end of the claim wait, and that claim still has to arrive.
            election: Duration::from_millis(claim_wait_ms + 2 * poll_ms),
            // The coordinator may only be slow to dial this node, as on an overloaded machine. If it is gone, the first claim to follow it may be made after one claim wait and the next after twice as long.
            known_coordinator: Duration::from_millis(3 * claim_wait_ms + 2 * poll_ms),
            // A coordinator finds at its next poll at the latest that it wants a hub session, and then starts its relay and announces it. Its announcement may take as long to arrive as a claim.
            machine_relay: Duration::from_millis(claim_wait_ms + poll_ms),
        }
    }
}

impl NativeMeshConfig {
    /// Creates a [`NativeMeshConfig`] with default mesh options, 20 s gossip cadence,
    /// and standard hub/relay timeouts.
    #[must_use]
    pub fn new(identity: PeerIdentity) -> Self {
        Self {
            identity,
            node_options: MeshNodeOptions::default(),
            presence_readvertise_interval_ms: PRESENCE_READVERTISE_INTERVAL_MS,
            hub_heartbeat_interval_ms: HUB_HEARTBEAT_INTERVAL_MS,
            enable_gossip_interval: true,
            coordinator_rejoin_interval_ms: COORDINATOR_REJOIN_INTERVAL_MS,
            agent_comms_version: crate::OWN_PACKAGE_VERSION.to_owned(),
            cc_peer_version: None,
            relay_listen_host: ALL_INTERFACES_HOST.to_owned(),
            hub_reconnect_initial_delay_ms: HUB_RECONNECT_INITIAL_DELAY_MS,
            hub_reconnect_max_delay_ms: HUB_RECONNECT_MAX_DELAY_MS,
            hub_link_poll_interval_ms: HUB_LINK_POLL_INTERVAL_MS,
            relay_request_timeout_ms: RELAY_REQUEST_TIMEOUT_MS,
            relay_admission_timeout_ms: RELAY_ADMISSION_TIMEOUT_MS,
            discovery: None,
            https_client: None,
            pgp_keyserver_base_url: None,
            user_principal_id: None,
            machine_id: None,
            group_keys: None,
            version_checker: None,
        }
    }

    /// Puts the node in this host's account and machine groups, creating either identity in
    /// `data_dir` if it is missing. The keys are read once: a bridge picks up another account when
    /// it restarts.
    ///
    /// # Errors
    ///
    /// Returns an error if the data directory or an identity file in it cannot be used.
    pub fn attach_groups(&mut self, data_dir: Option<&str>) -> Result<(), String> {
        let host = StdHost::new();
        let dir = Some(resolve_data_dir(&host, data_dir, None)?);
        let user =
            load_or_create_user_identity(&host, Some(&UserIdentityOptions { dir: dir.clone() }))
                .map_err(|e| e.to_string())?;
        let machine = load_or_create_machine_identity(&host, Some(&MachineIdentityOptions { dir }))
            .map_err(|e| e.to_string())?;
        self.user_principal_id = Some(hex_encode_lower(&user.device_id));
        self.machine_id = Some(hex_encode_lower(&machine.device_id));
        self.group_keys = Some(Arc::new(GroupKeys([
            user.to_wire_mesh_identity().map_err(|e| e.to_string())?,
            machine.to_wire_mesh_identity().map_err(|e| e.to_string())?,
        ])));
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialState {
    InFlight,
    Session(u64),
}

#[derive(Clone, Copy, Debug)]
struct AcceptOptions {
    policy: Option<ListenerPolicy>,
    fire_on_peer_connected: bool,
    requires_approval: bool,
    machine_local: bool,
}

/// Whether the group proofs are due again. Wall-clock time, because the proofs expire by it: a
/// monotonic clock stops while the machine sleeps, and would leave expired proofs in place after.
fn group_proofs_due(minted_at_ms: Option<u64>, now_ms: u64) -> bool {
    minted_at_ms.is_none_or(|at| now_ms.abs_diff(at) >= PROOF_REFRESH_INTERVAL_MS)
}

const DATA_SERVER_ACCEPT: AcceptOptions = AcceptOptions {
    policy: None,
    fire_on_peer_connected: true,
    requires_approval: false,
    machine_local: true,
};

const DEFAULT_LISTENER_ACCEPT: AcceptOptions = AcceptOptions {
    policy: Some(ListenerPolicy::Full),
    fire_on_peer_connected: false,
    requires_approval: true,
    machine_local: true,
};

const fn operator_listener_accept(policy: ListenerPolicy) -> AcceptOptions {
    AcceptOptions {
        policy: Some(policy),
        fire_on_peer_connected: false,
        requires_approval: true,
        machine_local: false,
    }
}

struct SessionRecord {
    session: Arc<Session>,
    peer_id: String,
    policy: Option<ListenerPolicy>,
    machine_local: bool,
    approved: bool,
    /// Both ends send their state over this session as it opens, so no second session to the peer is needed. False for a session opened through an approval-gated listener or `connect_to_remote`, where state still travels over the data dial that follows acceptance.
    shares_state: bool,
    refused: bool,
}

pub(super) struct CoreState {
    pub(super) host: StdHost,
    pub(super) node: MeshNode,
    next_session_id: u64,
    all_sessions: HashMap<u64, SessionRecord>,
    pub(super) peer_sessions: HashMap<String, (u64, Arc<Session>)>,
    data_dials: HashMap<String, DialState>,
    /// Peers found not to share state on the sessions they open, which are therefore dialled even though a session to them already exists.
    dial_for_state: HashSet<String>,
    election_sessions: ElectionSessionsState,
    election_sending_guards: HashSet<u64>,
    coordinator_session_id: Option<u64>,
    /// The session this node opened by dialling the well-known port, once its peer has admitted it with [`KEEPS_PEER_KEY`].
    port_session_id: Option<u64>,
    coordinator_device_hex: Option<String>,
    listeners: ListenerRegistry,
    data_listener: Option<Box<dyn ListenGuard>>,
    data_port: u16,
    pending_connections: PendingConnections,
    pub(super) next_pending_join_seq: u64,
    pub(super) pending_join_resolvers: HashMap<String, (u64, oneshot::Sender<RoomJoinDecision>)>,
    /// The rooms this device has asked to join and has no answer for yet. The owner counts it as a
    /// member before the answer arrives, so a message can come first.
    pub(super) joining_rooms: HashSet<String>,
    /// The sessions an advert is being sent on, each with the advert to send after it, if there is a newer one.
    next_adverts: HashMap<u64, Option<AdvertExtensions>>,
    pub(super) pending_room_requests: PendingRoomRequestQueue<ManageParams>,
    draining_sessions: HashMap<u64, Arc<Notify>>,
    claim_wait_timer: Option<(u64, AbortHandle)>,
    pending_claim_timers: HashMap<u64, AbortHandle>,
    mark_read_timers: HashMap<u64, AbortHandle>,
    stale_probe_timer: Option<AbortHandle>,
    gossip_timer: Option<AbortHandle>,
    rejoin_timer: Option<AbortHandle>,
    /// The hub session last announced to, and what it was told.
    hub_announcement: (Weak<Session>, HubAnnouncement),
    first_contact: Option<FirstContact>,
}

impl CoreState {
    /// A session to `peer_hex` besides `session_id` that carries all that one does.
    fn other_session_to(&self, peer_hex: &str, session_id: u64) -> Option<(u64, Arc<Session>)> {
        self.all_sessions
            .iter()
            .find(|(id, record)| {
                **id != session_id
                    && record.peer_id == peer_hex
                    && record.approved
                    && record.shares_state
            })
            .map(|(id, record)| (*id, Arc::clone(&record.session)))
    }
}

/// Settled outcome of an issued account invite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountInviteOutcome {
    Redeemed,
    Expired,
}

/// Issued account invite code paired with a one-shot settlement receiver.
#[derive(Debug)]
pub struct AccountInviteHandle {
    pub code: agent_comms_types::ConnectionCode,
    pub settled: oneshot::Receiver<AccountInviteOutcome>,
}

/// Options accepted by [`NativeMeshNode::join_account`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountJoinOptions {
    pub public_key_armored: Option<String>,
    pub expected_fingerprint: Option<String>,
    pub label: Option<String>,
}

/// Result returned by [`NativeMeshNode::join_account`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountJoinResult {
    pub principal: String,
    pub replaced_file: Option<String>,
}

type WebUrlStatusProvider = Arc<dyn Fn() -> WebUrlStatus + Send + Sync>;

pub(super) struct RuntimeInner {
    pub(super) peer_id: String,
    wire_transport: Arc<TlsTransport>,
    pub(super) wire_identity: Arc<dyn Identity>,
    pub(super) clock: Arc<dyn Clock>,
    config: NativeMeshConfig,
    callbacks: Arc<StdMutex<NativeMeshCallbacks>>,
    extra_delivery_listeners: StdMutex<Vec<(u64, DeliveryCallback)>>,
    delivery_observers: StdMutex<Vec<(u64, DeliveryCallback)>>,
    extra_patch_listeners: StdMutex<Vec<(u64, PatchCallback)>>,
    web_url_status_provider: StdMutex<Option<WebUrlStatusProvider>>,
    pub(super) account_invite_settlers:
        StdMutex<HashMap<String, oneshot::Sender<AccountInviteOutcome>>>,
    state: StdMutex<CoreState>,
    pub(super) revocation_view: SharedRevocationView,
    pub(super) hub: Arc<HubSession>,
    relay: Arc<RelayRole>,
    discovery: Arc<DiscoveryManager>,
    inflight_outbound: AtomicUsize,
    outbound_drained: Notify,
}

struct InflightOutboundGuard {
    inner: Arc<RuntimeInner>,
}

impl InflightOutboundGuard {
    fn new(inner: &Arc<RuntimeInner>) -> Self {
        inner.inflight_outbound.fetch_add(1, Ordering::AcqRel);
        Self {
            inner: Arc::clone(inner),
        }
    }
}

impl Drop for InflightOutboundGuard {
    fn drop(&mut self) {
        if self.inner.inflight_outbound.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.inner.outbound_drained.notify_waiters();
        }
    }
}

/// Live Tokio + mutual-TLS native peer mesh node wrapping `agent_comms_core::MeshNode`.
#[derive(Clone)]
pub struct NativeMeshNode {
    pub(super) inner: Arc<RuntimeInner>,
}

impl Drop for CoreState {
    fn drop(&mut self) {
        if let Some((_, abort)) = self.claim_wait_timer.take() {
            abort.abort();
        }
        for (_, abort) in self.pending_claim_timers.drain() {
            abort.abort();
        }
        for (_, abort) in self.mark_read_timers.drain() {
            abort.abort();
        }
        if let Some(abort) = self.stale_probe_timer.take() {
            abort.abort();
        }
        if let Some(abort) = self.gossip_timer.take() {
            abort.abort();
        }
        if let Some(abort) = self.rejoin_timer.take() {
            abort.abort();
        }
        drop(self.first_contact.take());
    }
}

impl NativeMeshNode {
    /// Builds a new native mesh node bound to `config.identity` and `config.node_options`.
    /// Call [`NativeMeshNode::init`] inside a Tokio runtime to start listening and join the mesh.
    ///
    /// # Errors
    ///
    /// Returns an error if the TLS identity or wire-mesh ECDSA identity cannot be parsed, or if
    /// persisted state initialisation fails.
    pub fn new(config: NativeMeshConfig, callbacks: NativeMeshCallbacks) -> Result<Self, String> {
        let peer_id = hex_encode_lower(&config.identity.device_id);
        let tls_identity =
            TlsIdentity::from_pem(&config.identity.certificate, &config.identity.private_key)
                .map_err(|err| format!("failed to parse TLS identity: {err}"))?;
        let tls_device_id = tls_identity
            .device_id()
            .map_err(|err| format!("failed to derive TLS device id: {err}"))?;
        let tls_device_hex = hex_encode_lower(tls_device_id.as_bytes());
        if tls_device_hex != peer_id {
            return Err(format!(
                "TLS certificate device id {tls_device_hex} does not match identity {peer_id}"
            ));
        }

        let wire_identity: Arc<dyn Identity> = Arc::new(
            config
                .identity
                .to_wire_mesh_identity()
                .map_err(|err| format!("failed to build wire-mesh identity: {err}"))?,
        );
        let own_wire_device = *wire_identity.device_id();
        let channel_tls = Arc::new(
            ChannelTls::new(tls_identity.clone())
                .map_err(|err| format!("failed to initialise relay TLS: {err}"))?,
        );
        let wire_transport = Arc::new(TlsTransport::new(tls_identity));
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let host = StdHost::new();
        let mut node = MeshNode::new(&host, config.node_options.clone())?;
        node.set_peer_id(peer_id.clone());
        node.set_transport_attached(true);
        node.set_identity_attached(
            true,
            config.user_principal_id.clone(),
            config.machine_id.clone(),
        );
        node.set_has_on_delivery(callbacks.on_delivery.is_some());
        node.set_has_on_patch(callbacks.on_patch.is_some());

        let approval_timeout_ms = node.options.room_join_approval_timeout_ms;
        let callbacks = Arc::new(StdMutex::new(callbacks));
        let core_state = CoreState {
            host,
            node,
            next_session_id: 1,
            all_sessions: HashMap::new(),
            peer_sessions: HashMap::new(),
            data_dials: HashMap::new(),
            dial_for_state: HashSet::new(),
            election_sessions: ElectionSessionsState::new(),
            election_sending_guards: HashSet::new(),
            coordinator_session_id: None,
            port_session_id: None,
            coordinator_device_hex: None,
            listeners: ListenerRegistry::default(),
            data_listener: None,
            data_port: 0,
            pending_connections: PendingConnections::default(),
            draining_sessions: HashMap::new(),
            claim_wait_timer: None,
            pending_claim_timers: HashMap::new(),
            mark_read_timers: HashMap::new(),
            stale_probe_timer: None,
            gossip_timer: None,
            rejoin_timer: None,
            hub_announcement: (Weak::new(), HubAnnouncement::default()),
            first_contact: None,
            next_pending_join_seq: 1,
            pending_join_resolvers: HashMap::new(),
            joining_rooms: HashSet::new(),
            next_adverts: HashMap::new(),
            pending_room_requests: PendingRoomRequestQueue::new(),
        };

        let inner = Arc::new_cyclic(|weak: &Weak<RuntimeInner>| {
            {
                let mut cb = callbacks.lock().unwrap_or_else(|e| e.into_inner());
                register_default_room_verb_handlers(&mut cb, weak);
            }
            let hub_shutdown = {
                let w = weak.clone();
                Arc::new(move || {
                    w.upgrade()
                        .is_none_or(|i| lock_state_inner(&i).node.is_shut_down())
                })
            };
            let hub_addrs = {
                let w = weak.clone();
                Arc::new(move || {
                    w.upgrade()
                        .map(|i| lock_state_inner(&i).listeners.advertised_addresses())
                        .unwrap_or_default()
                })
            };
            let hub_is_trusted = {
                let w = weak.clone();
                Arc::new(move |hex: &str| {
                    w.upgrade().is_some_and(|i| {
                        let mut state = lock_state_inner(&i);
                        check_is_trusted(&mut state, hex)
                    })
                })
            };
            let hub_is_reachable = {
                let w = weak.clone();
                Arc::new(move |hex: &str| {
                    w.upgrade()
                        .is_some_and(|i| check_is_reachable(&mut lock_state_inner(&i), hex))
                })
            };
            let hub_trusts_groups = {
                let w = weak.clone();
                Arc::new(move || {
                    w.upgrade().is_some_and(|i| {
                        let mut state = lock_state_inner(&i);
                        let host = state.host.clone();
                        [
                            state.node.list_trusted_gateway_principals(&host),
                            state.node.list_trusted_gateway_machines(&host),
                        ]
                        .into_iter()
                        .any(|trusted| trusted.is_ok_and(|ids| !ids.is_empty()))
                    })
                })
            };
            let hub_admit = {
                let w = weak.clone();
                Arc::new(move |entries: Vec<DirectoryEntry>| {
                    let w = w.clone();
                    Box::pin(async move {
                        let Some(i) = w.upgrade() else {
                            return Vec::new();
                        };
                        let node_handle = NativeMeshNode { inner: i };
                        node_handle.admit_hub_directory_entries(entries).await
                    }) as Pin<Box<dyn Future<Output = Vec<String>> + Send>>
                })
            };
            let hub_error = {
                let w = weak.clone();
                Arc::new(move |msg: &str| {
                    if let Some(i) = w.upgrade() {
                        emit_error_inner(&i, msg);
                    }
                })
            };
            let hub_revocations = {
                let w = weak.clone();
                Arc::new(
                    move |entries: Vec<wire_mesh_kernel::wire::management::RevocationEntry>| {
                        if let Some(i) = w.upgrade() {
                            let node_handle = NativeMeshNode { inner: i };
                            tokio::spawn(async move {
                                for entry in entries {
                                    if let Err(err) =
                                        node_handle.record_revocation_entry(&entry).await
                                    {
                                        node_handle
                                            .emit_error(&format!("record hub revocation: {err}"));
                                    }
                                }
                            });
                        }
                    },
                )
            };

            let hub = HubSession::new(HubSessionDeps {
                own_device: own_wire_device,
                room_join_approval_timeout_ms: approval_timeout_ms,
                wire_identity: Arc::clone(&wire_identity),
                channel_tls,
                clock: Arc::clone(&clock),
                callbacks: Arc::clone(&callbacks),
                is_shutting_down: hub_shutdown,
                advertised_addresses: hub_addrs,
                is_trusted: hub_is_trusted,
                is_reachable: hub_is_reachable,
                trusts_groups: hub_trusts_groups,
                admit_directory: hub_admit,
                on_error: hub_error,
                on_revocations: hub_revocations,
            });

            let relay_adverts = {
                let w = weak.clone();
                Arc::new(move || {
                    w.upgrade()
                        .map(|i| lock_state_inner(&i).node.list_known_devices())
                        .unwrap_or_default()
                })
            };
            let relay_local = {
                let w = weak.clone();
                Arc::new(move |hex: &str| {
                    w.upgrade()
                        .is_some_and(|i| lock_state_inner(&i).election_sessions.has_peer(hex))
                })
            };
            let relay_reachable = {
                let w = weak.clone();
                Arc::new(move |hex: &str| {
                    w.upgrade().is_some_and(|i| {
                        let mut state = lock_state_inner(&i);
                        check_is_reachable(&mut state, hex)
                    })
                })
            };
            let relay_awaits_coordinator = {
                let w = weak.clone();
                Arc::new(move || {
                    w.upgrade().is_some_and(|i| {
                        let state = lock_state_inner(&i);
                        // An offer counts as this machine's only by the session to its coordinator, so the coordinator has to be one there is a session to.
                        state.node.awaits_coordinator()
                            || state.node.coordinator_claim().is_some_and(|claim| {
                                claim.holder != i.peer_id
                                    && !state.election_sessions.has_peer(&claim.holder)
                            })
                    })
                })
            };
            let relay_knows_of_coordinator = {
                let w = weak.clone();
                Arc::new(move || {
                    w.upgrade()
                        .is_some_and(|i| lock_state_inner(&i).node.knows_of_coordinator())
                })
            };
            let relay_readvertise = {
                let w = weak.clone();
                Arc::new(move || {
                    if let Some(i) = w.upgrade() {
                        let node_handle = NativeMeshNode { inner: i };
                        tokio::spawn(async move {
                            node_handle.trigger_gossip_readvertise().await;
                        });
                    }
                })
            };
            let relay_error = {
                let w = weak.clone();
                Arc::new(move |msg: &str| {
                    if let Some(i) = w.upgrade() {
                        emit_error_inner(&i, msg);
                    }
                })
            };

            let relay_waits = RelayWaits::of(&config);
            let relay = RelayRole::new(RelayRoleDeps {
                listen_host: config.relay_listen_host.clone(),
                own_device_hex: peer_id.clone(),
                wire_identity: Arc::clone(&wire_identity),
                known_adverts: relay_adverts,
                is_machine_local: relay_local,
                is_reachable: relay_reachable,
                awaits_coordinator: relay_awaits_coordinator,
                knows_of_coordinator: relay_knows_of_coordinator,
                readvertise: relay_readvertise,
                on_error: relay_error,
                local_networks: None,
                election_wait: relay_waits.election,
                known_coordinator_wait: relay_waits.known_coordinator,
                machine_relay_wait: relay_waits.machine_relay,
                hub_reconnect_initial_delay_ms: config.hub_reconnect_initial_delay_ms,
                hub_reconnect_max_delay_ms: config.hub_reconnect_max_delay_ms,
                hub_link_poll_interval_ms: config.hub_link_poll_interval_ms,
                relay_request_timeout_ms: config.relay_request_timeout_ms,
                relay_admission_timeout_ms: config.relay_admission_timeout_ms,
            });

            let discovery = config
                .discovery
                .clone()
                .unwrap_or_else(|| Arc::new(create_default_discovery()));

            RuntimeInner {
                peer_id,
                wire_transport,
                wire_identity,
                clock,
                config,
                callbacks,
                extra_delivery_listeners: StdMutex::new(Vec::new()),
                delivery_observers: StdMutex::new(Vec::new()),
                extra_patch_listeners: StdMutex::new(Vec::new()),
                state: StdMutex::new(core_state),
                hub,
                relay,
                discovery,
                revocation_view: SharedRevocationView::default(),
                inflight_outbound: AtomicUsize::new(0),
                outbound_drained: Notify::new(),
                web_url_status_provider: StdMutex::new(None),
                account_invite_settlers: StdMutex::new(HashMap::new()),
            }
        });

        Ok(Self { inner })
    }

    pub(super) fn from_inner(inner: Arc<RuntimeInner>) -> Self {
        Self { inner }
    }

    /// Starts the loopback data server, joins or binds the well-known coordinator port,
    /// and begins periodic gossip re-advertisement.
    ///
    /// # Errors
    ///
    /// Returns an error if binding the data server or non-recoverable coordinator port bind fails.
    pub async fn init(&self) -> Result<(), String> {
        let effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Err("NativeMeshNode has shut down".to_owned());
            }
            state.node.init()?
        };
        if effects.is_empty() {
            return Ok(());
        }
        if let Some(checker) = &self.inner.config.version_checker {
            checker.start();
        }
        self.start_gossip_timer_if_enabled();
        self.execute_effects(effects).await?;
        self.start_rejoin_timer();
        Ok(())
    }

    /// Shuts down the mesh node cleanly, announcing agent offline status, handing off the
    /// well-known coordinator port if held, rejecting pending requests with `shutting_down`,
    /// closing every session, and releasing all listeners and timers.
    pub async fn shutdown(&self) {
        if let Some(checker) = &self.inner.config.version_checker {
            checker.stop();
        }
        let effects = {
            let mut state = self.lock_state();
            if let Some(abort) = state.gossip_timer.take() {
                abort.abort();
            }
            if let Some(abort) = state.rejoin_timer.take() {
                abort.abort();
            }
            if let Some((_, abort)) = state.claim_wait_timer.take() {
                abort.abort();
            }
            for (_, abort) in state.pending_claim_timers.drain() {
                abort.abort();
            }
            for (_, abort) in state.mark_read_timers.drain() {
                abort.abort();
            }
            if let Some(abort) = state.stale_probe_timer.take() {
                abort.abort();
            }
            state.data_dials.clear();
            let pending_keys: Vec<String> = state
                .pending_join_resolvers
                .drain()
                .map(|(k, _)| k)
                .collect();
            for key in pending_keys {
                state.node.pending_room_joins.remove(&key);
            }
            state.node.shutdown()
        };
        let expired_invites: Vec<oneshot::Sender<AccountInviteOutcome>> = self
            .inner
            .account_invite_settlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in expired_invites {
            let _ = tx.send(AccountInviteOutcome::Expired);
        }
        if let Err(err) = self.execute_effects(effects).await {
            self.emit_error(&err);
        }
    }

    /// Returns this node's 64-char hex device identifier.
    #[must_use]
    pub fn peer_id(&self) -> &str {
        &self.inner.peer_id
    }

    /// Returns the port bound by the loopback data server, or `0` before [`Self::init`].
    #[must_use]
    pub fn data_port(&self) -> u16 {
        self.lock_state().data_port
    }

    /// Returns whether this node currently holds the well-known coordinator listener.
    #[must_use]
    pub fn is_coordinator(&self) -> bool {
        self.lock_state().listeners.default_listener_id.is_some()
    }

    /// Returns whether this node holds an active coordinator client connection.
    #[must_use]
    pub fn has_coordinator_connection(&self) -> bool {
        self.lock_state().coordinator_session_id.is_some()
    }

    /// To how many direct peers an advert waits to be sent until the one before it is.
    #[must_use]
    pub fn adverts_waiting(&self) -> usize {
        let state = self.lock_state();
        state.next_adverts.values().flatten().count()
    }

    /// How many sessions this node currently holds open to each peer, keyed by the peer's device id in hex. Every session is one established connection, so this is the node's connection count broken down by the peer at the far end.
    #[must_use]
    pub fn sessions_per_peer(&self) -> BTreeMap<String, usize> {
        let state = self.lock_state();
        let mut tally = BTreeMap::new();
        for record in state.all_sessions.values() {
            *tally.entry(record.peer_id.clone()).or_insert(0) += 1;
        }
        tally
    }

    /// Returns how many `SerialisedState` sync snapshots this node has applied from peers.
    #[must_use]
    pub fn state_sync_applied_count(&self) -> u64 {
        self.lock_state().node.state_sync_applied_count()
    }

    /// Waits for initial coordinator state sync to land (no-op when running as coordinator or with
    /// no coordinator session).
    pub async fn wait_for_initial_state_sync(&self, timeout: Duration) -> bool {
        if self.is_coordinator() || !self.has_coordinator_connection() {
            return true;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.state_sync_applied_count() > 0 {
                return true;
            }
            if self.is_coordinator() || !self.has_coordinator_connection() {
                return true;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return false;
            }
            let step = (deadline - now).min(Duration::from_millis(10));
            tokio::time::sleep(step).await;
        }
    }

    /// Waits until all background outbound mesh/room send tasks spawned by this node finish
    /// (or `timeout` elapses).
    pub async fn flush_outbound(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.inner.outbound_drained.notified();
            if self.inner.inflight_outbound.load(Ordering::Acquire) == 0 {
                return;
            }
            let Some(remaining) = deadline.checked_duration_since(tokio::time::Instant::now())
            else {
                return;
            };
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return;
            }
        }
    }

    /// Returns the currently tracked coordinator peer ID when connected as a non-coordinator.
    #[must_use]
    pub fn coordinator_peer_id(&self) -> Option<String> {
        self.lock_state().coordinator_device_hex.clone()
    }

    /// Returns whether this node is connected to the mesh (coordinator listener or connection).
    #[must_use]
    pub fn connected(&self) -> bool {
        self.lock_state().node.connected()
    }

    /// Returns whether this node holds the elected coordinator role.
    #[must_use]
    pub fn holds_coordinator_role(&self) -> bool {
        self.lock_state().node.holds_coordinator_role()
    }

    /// Returns the currently accepted coordinator election claim, if any.
    #[must_use]
    pub fn coordinator_claim(&self) -> Option<CoordinatorClaimView> {
        self.lock_state().node.coordinator_claim()
    }

    /// Returns the configured localhost TCP port on which coordinator discovery runs.
    #[must_use]
    pub fn coordinator_port(&self) -> u16 {
        self.inner.config.node_options.coordinator_port
    }

    /// Returns the configured relay hub URL option, if any, regardless of current connection state.
    #[must_use]
    pub fn configured_hub_url(&self) -> Option<String> {
        self.inner.config.node_options.hub_url.clone()
    }

    /// Replaces the primary delivery callback and updates observer presence on [`MeshNode`].
    pub fn set_on_delivery(&self, cb: Option<DeliveryCallback>) {
        let has_cb = cb.is_some();
        self.inner
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_delivery = cb;
        self.lock_state().node.set_has_on_delivery(has_cb);
    }

    /// Replaces the coordinator-role transition callback.
    pub fn set_on_coordinator_role_changed(&self, cb: Option<CoordinatorRoleCallback>) {
        self.inner
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_coordinator_role_changed = cb;
    }

    /// Replaces the error reporting callback.
    pub fn set_on_error(&self, cb: Option<ErrorCallback>) {
        self.inner
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_error = cb;
    }

    /// Emits an internal/operational error through the active `on_error` callback or stderr.
    pub fn report_error(&self, msg: &str) {
        self.emit_error(msg);
    }

    /// Updates the group identity IDs recorded on `MeshNode` and registers proof visibility.
    pub fn set_identity_group_ids(
        &self,
        user_principal_id: Option<String>,
        machine_id: Option<String>,
    ) {
        self.lock_state()
            .node
            .set_identity_attached(true, user_principal_id, machine_id);
    }

    /// Installs or clears the callback used by the `comms` MCP `web_url` action to report
    /// the live web-dashboard status (`not_running` / `pending` / `ready`).
    pub fn set_web_url_status_provider(
        &self,
        provider: Option<
            Arc<dyn Fn() -> agent_comms_core::tool_format::WebUrlStatus + Send + Sync>,
        >,
    ) {
        *self
            .inner
            .web_url_status_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = provider;
    }

    pub(super) fn prune_expired_account_invites(&self) {
        let expired_codes = {
            let mut state = self.lock_state();
            let now_ms = state.host.now_ms();
            state.node.account_invites.prune_expired(now_ms)
        };
        if !expired_codes.is_empty() {
            let mut settlers = self
                .inner
                .account_invite_settlers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for code in expired_codes {
                if let Some(tx) = settlers.remove(&code) {
                    let _ = tx.send(AccountInviteOutcome::Expired);
                }
            }
        }
    }

    /// Generates a single-use connection code vouching for this node's device ID, optionally
    /// signed with an armored OpenPGP private key off the runtime state mutex.
    ///
    /// # Errors
    ///
    /// Returns an error if the node has shut down, OpenPGP signing fails, or persistence fails.
    pub async fn generate_connection_code(
        &self,
        ttl_ms: Option<u64>,
        private_key_armored: Option<&str>,
        passphrase: Option<&str>,
    ) -> Result<agent_comms_types::ConnectionCode, String> {
        let ttl_i64 = ttl_ms
            .map(i64::try_from)
            .transpose()
            .map_err(|_| "connection code TTL exceeds supported integer range".to_owned())?;
        let pending = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Err("NativeMeshNode has shut down".to_owned());
            }
            let host = state.host.clone();
            state
                .node
                .connection_codes
                .begin_generate(&host, &self.inner.peer_id, ttl_i64, None)?
        };
        let signature = match private_key_armored {
            None => None,
            Some(priv_key) => {
                let message = pending.message.clone();
                let priv_key = priv_key.to_owned();
                let passphrase = passphrase.map(str::to_owned);
                let sig = tokio::task::spawn_blocking(move || {
                    use agent_comms_core::connection_code::OpenPgpSigner as _;
                    crate::pgp_cli::GpgOpenPgpSigner.sign_detached(
                        &message,
                        &priv_key,
                        passphrase.as_deref(),
                    )
                })
                .await
                .map_err(|err| format!("connection code signing task failed: {err}"))??;
                Some(sig)
            }
        };
        let mut state = self.lock_state();
        if state.node.is_shut_down() {
            return Err("NativeMeshNode has shut down".to_owned());
        }
        let host = state.host.clone();
        state
            .node
            .connection_codes
            .finish_generate(&host, pending, signature)
    }

    /// Validates and redeems `candidate`, trusts the issuer device in `gateway-trust.json`,
    /// and reconsiders hub connectivity and queued requests.
    ///
    /// # Errors
    ///
    /// Returns an error string if validation, OpenPGP verification, or trust persistence fails.
    pub async fn redeem_connection_code(
        &self,
        candidate: &agent_comms_types::ConnectionCode,
        public_key_armored: Option<&str>,
        expected_fingerprint: Option<&str>,
    ) -> Result<agent_comms_core::connection_code::RedeemConnectionCodeResult, String> {
        let mut resolved_key = public_key_armored.map(str::to_owned);
        if candidate.signature.is_some()
            && resolved_key.is_none()
            && let Some(fp) = expected_fingerprint
        {
            resolved_key = Some(self.fetch_pgp_public_key_by_fingerprint(fp).await?);
        }

        let step = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Err("NativeMeshNode has shut down".to_owned());
            }
            let host = state.host.clone();
            state
                .node
                .connection_codes
                .begin_redeem(
                    &host,
                    candidate,
                    resolved_key.as_deref(),
                    expected_fingerprint,
                    None,
                )
                .map_err(|e| e.to_string())?
        };

        let result = match step {
            agent_comms_core::connection_code::RedeemStep::Done(res) => res,
            agent_comms_core::connection_code::RedeemStep::NeedVerify { message } => {
                let sig = candidate.signature.clone().unwrap_or_default();
                let pub_key = resolved_key.unwrap_or_default();
                let verification = tokio::task::spawn_blocking(move || {
                    use agent_comms_core::connection_code::OpenPgpSigner as _;
                    crate::pgp_cli::GpgOpenPgpSigner.verify_detached(&message, &sig, &pub_key)
                })
                .await
                .map_err(|err| format!("connection code verification task failed: {err}"))??;

                let mut state = self.lock_state();
                if state.node.is_shut_down() {
                    return Err("NativeMeshNode has shut down".to_owned());
                }
                let host = state.host.clone();
                state
                    .node
                    .connection_codes
                    .finish_redeem_verified(&host, candidate, expected_fingerprint, verification)
                    .map_err(|e| e.to_string())?
            }
        };

        let trust_effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                Vec::new()
            } else {
                let host = state.host.clone();
                state.node.add_trusted_gateway(&host, &result.device_id)?
            }
        };
        if !trust_effects.is_empty() {
            self.execute_effects(trust_effects).await?;
        }
        Ok(result)
    }

    /// Creates a short-lived one-time account invite backed by a signed or unsigned
    /// connection code, trusting this machine's user principal so the joining device can
    /// authenticate over the hub once enrolled.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] if TTL validation, user identity lookup, signing, or trust persistence fails.
    pub async fn invite_to_account(
        &self,
        ttl_ms: Option<u64>,
        private_key_armored: Option<&str>,
        passphrase: Option<&str>,
    ) -> Result<AccountInviteHandle, CommsError> {
        let ttl = agent_comms_core::account_join::validate_invite_ttl(ttl_ms)?;

        let (principal_hex, principal_effects) = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Err(CommsError::new(
                    "NativeMeshNode has shut down",
                    "SHUTTING_DOWN",
                ));
            }
            let host = state.host.clone();
            let existing = state.node.get_user_principal_id().map(str::to_owned);
            let principal_hex = match existing {
                Some(id) => id,
                None => {
                    let user_opts = agent_comms_core::user_identity::UserIdentityOptions {
                        dir: state.node.effective_slot().data_dir.clone(),
                    };
                    let identity = agent_comms_core::user_identity::load_or_create_user_identity(
                        &host,
                        Some(&user_opts),
                    )
                    .map_err(|e| CommsError::new(e.to_string(), "ACCOUNT_UNAVAILABLE"))?;
                    hex_encode_lower(&identity.device_id)
                }
            };
            let machine_id = state.node.get_machine_id().map(str::to_owned);
            state
                .node
                .set_identity_attached(true, Some(principal_hex.clone()), machine_id);
            let fx = state
                .node
                .add_trusted_gateway_principal(&host, &principal_hex)
                .map_err(|e| CommsError::new(e, "TRUST_FAILED"))?;
            (principal_hex, fx)
        };
        let _ = &principal_hex;
        if !principal_effects.is_empty()
            && let Err(err) = self.execute_effects(principal_effects).await
        {
            self.emit_error(&err);
        }

        let code = self
            .generate_connection_code(Some(ttl), private_key_armored, passphrase)
            .await
            .map_err(|e| CommsError::new(e, "INVITE_FAILED"))?;

        let (tx, rx) = oneshot::channel::<AccountInviteOutcome>();
        {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Err(CommsError::new(
                    "NativeMeshNode has shut down",
                    "SHUTTING_DOWN",
                ));
            }
            state.node.account_invites.register(
                agent_comms_core::account_bundle::AccountInviteSecret {
                    code: code.code.clone(),
                    expires_at: code.expires_at.clone(),
                    device_id: self.inner.peer_id.clone(),
                },
            );
        }
        let _ = self
            .inner
            .account_invite_settlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(code.code.clone(), tx);

        let me = self.clone();
        let expire_code = code.code.clone();
        let exp_ms = agent_comms_types::parse_iso_timestamp_ms(&code.expires_at)
            .and_then(|v| u64::try_from(v).ok());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ttl)).await;
            let stale = {
                let mut state = me.lock_state();
                let now_ms = state.host.now_ms();
                let prune_ms = exp_ms.map_or(now_ms, |e| now_ms.max(e));
                state.node.account_invites.prune_expired(prune_ms)
            };
            let mut settlers = me
                .inner
                .account_invite_settlers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for expired in stale {
                if let Some(sender) = settlers.remove(&expired) {
                    let _ = sender.send(AccountInviteOutcome::Expired);
                }
            }
            if let Some(sender) = settlers.remove(&expire_code) {
                let _ = sender.send(AccountInviteOutcome::Expired);
            }
        });

        Ok(AccountInviteHandle { code, settled: rx })
    }

    /// Joins the inviter's account over `account.join` after validating `options.label` and
    /// redeeming `candidate`, rolling back transient device trust if any step fails.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] if label validation, code redemption, `account.join` RPC, decryption,
    /// or `user-identity.json` import fails.
    pub async fn join_account(
        &self,
        candidate: &agent_comms_types::ConnectionCode,
        options: &AccountJoinOptions,
    ) -> Result<AccountJoinResult, CommsError> {
        let clean_label =
            agent_comms_core::account_join::validate_join_label(options.label.as_deref())?;

        let (was_trusted, machine_id, data_dir) = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Err(CommsError::new(
                    "NativeMeshNode has shut down",
                    "SHUTTING_DOWN",
                ));
            }
            let trusted = check_is_trusted(&mut state, &candidate.device_id);
            let data_dir = state.node.effective_slot().data_dir.clone();
            let host = state.host.clone();
            let machine = state.node.get_machine_id().map(str::to_owned).or_else(|| {
                let m_opts = agent_comms_core::machine_identity::MachineIdentityOptions {
                    dir: data_dir.clone(),
                };
                agent_comms_core::machine_identity::load_or_create_machine_identity(
                    &host,
                    Some(&m_opts),
                )
                .ok()
                .map(|id| hex_encode_lower(&id.device_id))
            });
            (trusted, machine, data_dir)
        };

        self.redeem_connection_code(
            candidate,
            options.public_key_armored.as_deref(),
            options.expected_fingerprint.as_deref(),
        )
        .await
        .map_err(|err| CommsError::new(err, agent_comms_types::errors::CODE_INVITE_REFUSED))?;

        let rollback_trust = || {
            let this = self.clone();
            let target = candidate.device_id.clone();
            async move {
                if !was_trusted {
                    let fx = {
                        let mut state = this.lock_state();
                        let host = state.host.clone();
                        state
                            .node
                            .remove_trusted_gateway(&host, &target)
                            .unwrap_or_default()
                    };
                    if !fx.is_empty() {
                        let _ = this.execute_effects(fx).await;
                    }
                    this.reconsider_hub();
                }
            }
        };

        let mut params = CanonicalMap::new();
        let _ = params.insert(
            "verb".to_owned(),
            wire_mesh_kernel::wire::value::CborValue::Text(
                agent_comms_core::account_join::ACCOUNT_JOIN_VERB.to_owned(),
            ),
        );
        let _ = params.insert(
            "code".to_owned(),
            wire_mesh_kernel::wire::value::CborValue::Text(candidate.code.clone()),
        );
        if let Some(ref label) = clean_label {
            let _ = params.insert(
                "label".to_owned(),
                wire_mesh_kernel::wire::value::CborValue::Text(label.clone()),
            );
        }
        if let Some(ref m) = machine_id {
            let _ = params.insert(
                "machine".to_owned(),
                wire_mesh_kernel::wire::value::CborValue::Text(m.clone()),
            );
        }
        let command = ManageCommand {
            verb: CapabilityVerb(
                agent_comms_core::account_join::ACCOUNT_JOIN_CAPABILITY_VERB.to_owned(),
            ),
            params: ManageParams::Json(params),
        };
        let scope = CapabilityScope {
            kind: "node".to_owned(),
            path: None,
        };

        let budget_ms = ROOM_REQUEST_TIMEOUT_MS as u64;
        let started = tokio::time::Instant::now();
        let mut retry_delay_ms = 100u64;
        let sealed_res = loop {
            if self.lock_state().node.is_shut_down() {
                rollback_trust().await;
                return Err(CommsError::new(
                    "NativeMeshNode has shut down",
                    "SHUTTING_DOWN",
                ));
            }
            let outcome = self
                .send_room_request(&candidate.device_id, command.clone(), scope.clone(), None)
                .await;
            match outcome {
                ManageOutcome::Ok(ok) => {
                    let sealed = ok.extra.get(&"sealed".to_owned()).and_then(|v| match v {
                        wire_mesh_kernel::wire::value::CborValue::Text(s) => Some(s.as_str()),
                        _ => None,
                    });
                    break agent_comms_core::account_join::extract_sealed_invite_reply(
                        "ok", sealed, None, None,
                    );
                }
                ManageOutcome::Error(err) => {
                    let elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    if agent_comms_core::account_join::should_retry_join_route(
                        "error",
                        Some(&err.code),
                        elapsed_ms,
                        budget_ms,
                    ) {
                        let remaining = budget_ms.saturating_sub(elapsed_ms);
                        let sleep_ms = retry_delay_ms.min(remaining).max(25);
                        tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                        retry_delay_ms = retry_delay_ms.saturating_mul(2).min(1_000);
                        continue;
                    }
                    break agent_comms_core::account_join::extract_sealed_invite_reply(
                        "error",
                        None,
                        Some(&err.code),
                        err.message.as_deref(),
                    );
                }
            }
        };

        let sealed = match sealed_res {
            Ok(s) => s,
            Err(err) => {
                rollback_trust().await;
                return Err(err);
            }
        };

        let contents = match agent_comms_core::account_bundle::open_account_key_from_invite(
            &sealed,
            &agent_comms_core::account_bundle::AccountInviteSecret {
                code: candidate.code.clone(),
                expires_at: candidate.expires_at.clone(),
                device_id: candidate.device_id.clone(),
            },
        ) {
            Ok(c) => c,
            Err(err) => {
                rollback_trust().await;
                return Err(err);
            }
        };

        let import_res = {
            let state = self.lock_state();
            let host = state.host.clone();
            let user_opts = agent_comms_core::user_identity::UserIdentityOptions { dir: data_dir };
            agent_comms_core::user_identity::import_account_key_sync(
                &host,
                Some(&user_opts),
                &contents,
            )
        };
        let imported = match import_res {
            Ok(res) => res,
            Err(err) => {
                rollback_trust().await;
                let comms_err = match err {
                    agent_comms_core::user_identity::UserIdentityError::Comms(e) => e,
                    other => CommsError::new(other.to_string(), "IMPORT_FAILED"),
                };
                return Err(comms_err);
            }
        };

        let principal = hex_encode_lower(&imported.identity.device_id);
        self.set_identity_group_ids(Some(principal.clone()), machine_id);
        let trust_principal_fx = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state
                .node
                .add_trusted_gateway_principal(&host, &principal)
                .map_err(|e| CommsError::new(e, "TRUST_FAILED"))?
        };
        if !trust_principal_fx.is_empty()
            && let Err(err) = self.execute_effects(trust_principal_fx).await
        {
            self.emit_error(&err);
        }

        Ok(AccountJoinResult {
            principal,
            replaced_file: imported.replaced_file,
        })
    }

    /// Records minted user-principal and/or machine membership proofs on `MeshNode` so outgoing
    /// `agent/self` adverts carry `membership` and `machine`.
    pub fn set_membership_proofs(
        &self,
        principal_proof: Option<String>,
        machine_proof: Option<String>,
    ) {
        let mut state = self.lock_state();
        if let Some(proof) = principal_proof {
            state.node.group_proofs.principal.finish_refresh_ok(proof);
        }
        if let Some(proof) = machine_proof {
            state.node.group_proofs.machine.finish_refresh_ok(proof);
        }
    }

    /// Updates `gateway_trust` with a trusted remote device hex.
    ///
    /// # Errors
    ///
    /// Propagates trust store persistence failures.
    pub async fn add_trusted_gateway(&self, device_hex: &str) -> Result<(), String> {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.add_trusted_gateway(&host, device_hex)?
        };
        self.execute_effects(effects).await
    }

    /// Withdraws trust from a remote device hex.
    ///
    /// # Errors
    ///
    /// Propagates trust store persistence failures.
    pub async fn remove_trusted_gateway(&self, device_hex: &str) -> Result<(), String> {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.remove_trusted_gateway(&host, device_hex)?
        };
        self.execute_effects(effects).await
    }

    /// Trusts a remote user principal hex and re-evaluates hub connectivity.
    ///
    /// # Errors
    ///
    /// Propagates trust store persistence failures.
    pub async fn add_trusted_gateway_principal(&self, principal_hex: &str) -> Result<(), String> {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state
                .node
                .add_trusted_gateway_principal(&host, principal_hex)?
        };
        self.execute_effects(effects).await
    }

    /// Trusts a remote machine identity hex and re-evaluates hub connectivity.
    ///
    /// # Errors
    ///
    /// Propagates trust store persistence failures.
    pub async fn add_trusted_gateway_machine(&self, machine_hex: &str) -> Result<(), String> {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.add_trusted_gateway_machine(&host, machine_hex)?
        };
        self.execute_effects(effects).await
    }

    /// Whether the relay-hub WebSocket session is currently connected.
    #[must_use]
    pub fn hub_is_connected(&self) -> bool {
        self.inner.hub.is_connected()
    }

    /// Device hex IDs admitted via the hub session.
    #[must_use]
    pub fn hub_peers(&self) -> Vec<String> {
        self.inner.hub.peers()
    }

    /// URL currently dialled by the hub session, if connected.
    #[must_use]
    pub fn hub_url(&self) -> Option<String> {
        self.inner.hub.current_url()
    }

    /// Offered `ws://` URLs of the coordinator's served relay, or `None` when not serving.
    #[must_use]
    pub fn relay_offer(&self) -> Option<Vec<String>> {
        self.inner.relay.offer()
    }

    /// Number of WebSocket clients currently connected to the served relay (`0` when not serving).
    #[must_use]
    pub fn relay_served_connection_count(&self) -> usize {
        self.inner.relay.served_connection_count()
    }

    /// Number of routable clients registered on the served relay (`0` when not serving).
    #[must_use]
    pub fn relay_routable_client_count(&self) -> usize {
        self.inner.relay.routable_client_count()
    }

    /// Returns the attached opt-in tool-facing discovery manager.
    #[must_use]
    pub fn discovery(&self) -> Arc<DiscoveryManager> {
        Arc::clone(&self.inner.discovery)
    }

    /// Updates global discovery visibility (`discoverable`, `quiet`, `dark`) or a per-adapter override.
    ///
    /// # Errors
    ///
    /// Propagates errors when resuming previously paused advertisements.
    pub async fn set_visibility(
        &self,
        level: MeshVisibility,
        adapter: Option<&str>,
    ) -> Result<(), String> {
        self.inner.discovery.set_visibility(level, adapter).await
    }

    /// Returns the effective global or per-adapter discovery visibility.
    #[must_use]
    pub fn get_visibility(&self, adapter: Option<&str>) -> MeshVisibility {
        self.inner.discovery.get_visibility(adapter)
    }

    /// Lists live neighbouring LAN web UI beacons heard on the first-contact port.
    #[must_use]
    pub fn list_lan_web_uis(&self) -> Vec<LanWebUiEntry> {
        let mut state = self.lock_state();
        let host = state.host.clone();
        state.node.list_lan_web_uis(&host)
    }

    /// Returns the actual bound UDP first-contact port when active, or `None`.
    #[must_use]
    pub fn first_contact_port(&self) -> Option<u16> {
        self.lock_state()
            .first_contact
            .as_ref()
            .and_then(FirstContact::local_port)
    }

    async fn start_first_contact(&self, port: u16) {
        let (skip, data_port, peer_id) = {
            let state = self.lock_state();
            (
                state.first_contact.is_some() || state.node.is_shut_down(),
                state.data_port,
                self.inner.peer_id.clone(),
            )
        };
        if skip {
            return;
        }
        let weak_peer = Arc::downgrade(&self.inner);
        let weak_wb = Arc::downgrade(&self.inner);
        let weak_err = Arc::downgrade(&self.inner);
        let opts = FirstContactOptions {
            peer_id: peer_id.clone(),
            data_port,
            name: beacon_name_for_peer(&peer_id),
            port,
            interval_ms: FIRST_CONTACT_INTERVAL_MS,
            on_peer_discovered: Arc::new(move |peer| {
                if let Some(inner) = weak_peer.upgrade() {
                    let node_handle = NativeMeshNode { inner };
                    tokio::spawn(async move {
                        node_handle.handle_first_contact_peer(peer).await;
                    });
                }
            }),
            on_web_beacon: Some(Arc::new(move |beacon| {
                if let Some(inner) = weak_wb.upgrade() {
                    let mut state = lock_state_inner(&inner);
                    if state.node.is_shut_down() {
                        return;
                    }
                    let host = state.host.clone();
                    let _ = state.node.handle_transport_event(
                        &host,
                        TransportEvent::WebBeacon {
                            peer_id: beacon.peer_id,
                            host: beacon.host,
                            web_port: f64::from(beacon.web_port),
                        },
                    );
                }
            })),
            on_error: Some(Arc::new(move |msg| {
                if let Some(inner) = weak_err.upgrade() {
                    emit_error_inner(&inner, msg);
                }
            })),
        };
        let mut fc = FirstContact::start(opts);
        let discard = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() || state.first_contact.is_some() {
                true
            } else {
                state.first_contact = Some(fc);
                return;
            }
        };
        if discard {
            fc.stop().await;
        }
    }

    async fn handle_first_contact_peer(&self, peer: DiscoveredPeer) {
        let fx = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return;
            }
            let host = state.host.clone();
            let now_iso = format_iso_timestamp_ms(host.now_ms() as i64);
            let info = PeerInfo {
                id: peer.peer_id,
                port: f64::from(peer.port),
                started_at: now_iso,
                host: Some(peer.host),
            };
            state
                .node
                .handle_transport_event(&host, TransportEvent::PeerList { peers: vec![info] })
        };
        if !fx.is_empty()
            && let Err(err) = self.execute_effects(fx).await
        {
            self.emit_error(&err);
        }
    }

    /// Starts maintaining the hub session over the best-ranked relay with `public_hub_url`
    /// as fallback and upstream. Idempotent.
    pub fn join_hub(&self, public_hub_url: &str) {
        let weak = Arc::downgrade(&self.inner);
        let pred: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
            weak.upgrade().is_some_and(|inner| {
                let mut state = lock_state_inner(&inner);
                if state.node.is_shut_down() {
                    return false;
                }
                let host = state.host.clone();
                state.node.wants_hub_session(&host)
            })
        });
        self.join_hub_with(public_hub_url, pred);
    }

    /// Starts maintaining the hub session with a caller-supplied `should_connect` predicate. Idempotent.
    pub fn join_hub_with(
        &self,
        public_hub_url: &str,
        should_connect: Arc<dyn Fn() -> bool + Send + Sync>,
    ) {
        self.inner.relay.join_hub(
            Arc::clone(&self.inner.hub),
            public_hub_url.to_owned(),
            should_connect,
        );
    }

    /// Wakes `HubLink` immediately to re-evaluate whether a hub session is wanted or should move.
    pub fn reconsider_hub(&self) {
        self.inner.relay.reconsider_hub();
    }

    /// Sets whether this node holds coordinator-role relay eligibility.
    pub fn set_relay_eligible(&self, eligible: bool) {
        self.inner.relay.set_eligible(eligible);
    }

    /// Registers or updates the local agent bound to `(input.harness, input.cwd)`.
    ///
    /// # Errors
    ///
    /// Propagates validation errors from [`MeshNode::register_agent`].
    pub async fn register_agent(
        &self,
        input: &agent_comms_core::agent_registry::RegisterAgentInput,
    ) -> Result<AgentIdentity, CommsError> {
        let (agent, effects) = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.register_agent(&host, input)?
        };
        if let Err(err) = self.execute_effects(effects).await {
            self.emit_error(&err);
        }
        Ok(agent)
    }

    /// Updates an existing agent's fields and broadcasts patches/notifications.
    ///
    /// # Errors
    ///
    /// Propagates validation or missing-agent errors from [`MeshNode::update_agent`].
    pub async fn update_agent(
        &self,
        id: &str,
        patch: &agent_comms_core::agent_registry::AgentUpdatePatch,
    ) -> Result<AgentIdentity, CommsError> {
        let (agent, effects) = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.update_agent(&host, id, patch)?
        };
        if let Err(err) = self.execute_effects(effects).await {
            self.emit_error(&err);
        }
        Ok(agent)
    }

    /// Looks up an agent across local records and gossip-discovered devices.
    #[must_use]
    pub fn get_agent(&self, id: &str) -> Option<AgentIdentity> {
        let state = self.lock_state();
        state.node.get_agent(&state.host, id)
    }

    /// Lists all agents visible to `requester_id`, merging gossip-discovered visible devices.
    #[must_use]
    pub fn list_agents(&self, requester_id: &str) -> Vec<AgentIdentity> {
        let state = self.lock_state();
        state.node.list_agents(&state.host, requester_id)
    }

    /// Lists device hex IDs currently held in the gossip-derived device directory.
    #[must_use]
    pub fn list_known_device_ids(&self) -> Vec<String> {
        self.lock_state()
            .node
            .list_known_devices()
            .into_iter()
            .map(|(device_id, _)| device_id)
            .collect()
    }

    /// Mints a non-delegable root `room:member` capability token signed by this
    /// node's identity for `bearer_hex` on `room_path`.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] (`MINT_FAILED`) if `bearer_hex` is invalid or signing fails.
    pub async fn mint_room_member_token(
        &self,
        room_path: &str,
        bearer_hex: &str,
    ) -> Result<CapabilityTokenData, CommsError> {
        let cose = self.issue_room_member_token(room_path, bearer_hex).await?;
        Ok(token_data_from_cose_sign1(&cose))
    }

    /// Saves a `room:member` capability token into this node's slot storage.
    ///
    /// # Errors
    ///
    /// Propagates slot storage errors.
    pub fn store_room_token(
        &self,
        room_path: &str,
        token: &CapabilityTokenData,
    ) -> Result<(), String> {
        let mut state = self.lock_state();
        let host = state.host.clone();
        state.node.store_room_token(&host, room_path, token)
    }

    /// Creates a new owned room locally and broadcasts the update.
    ///
    /// # Errors
    ///
    /// Propagates room validation or conflict errors from [`MeshNode::create_room`].
    pub async fn create_room(
        &self,
        name: &str,
        room_type: RoomType,
        owner: &str,
        description: &str,
    ) -> Result<Room, CommsError> {
        let planned_room_id = {
            let state = self.lock_state();
            state
                .node
                .require_identity()
                .map_err(|msg| CommsError::new(msg, "NO_IDENTITY"))?;
            let existing_ids: Vec<String> = state
                .node
                .delivery
                .rooms
                .iter()
                .map(|(id, _)| id.clone())
                .collect();
            let created_at = agent_comms_types::format_iso_timestamp_ms(state.host.now_ms() as i64);
            let plan = plan_create_room(
                name,
                room_type,
                owner,
                description,
                &created_at,
                &existing_ids,
            )?;
            (owner == self.inner.peer_id).then_some(plan.room_id)
        };
        let minted = if let Some(ref room_path) = planned_room_id {
            Some((
                room_path.clone(),
                self.mint_room_member_token(room_path, owner).await?,
            ))
        } else {
            None
        };
        let (room, effects) = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            if let Some((ref room_path, ref token)) = minted {
                state
                    .node
                    .store_room_token(&host, room_path, token)
                    .map_err(|msg| CommsError::new(msg, CODE_MINT_FAILED))?;
            }
            state
                .node
                .create_room(&host, name, room_type, owner, description)?
        };
        if let Err(err) = self.execute_effects(effects).await {
            self.emit_error(&err);
        }
        Ok(room)
    }

    /// Joins an existing local/replicated room and broadcasts membership state.
    ///
    /// # Errors
    ///
    /// Propagates missing room or invitation errors.
    pub async fn join_room_local(
        &self,
        room_id_or_name: &str,
        agent_id: &str,
        record_invited_leave: bool,
    ) -> Result<Room, CommsError> {
        let (room, effects) = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state
                .node
                .join_room_local(&host, room_id_or_name, agent_id, record_invited_leave)?
        };
        if let Err(err) = self.execute_effects(effects).await {
            self.emit_error(&err);
        }
        Ok(room)
    }

    /// Records and delivers a room message to room members via wire `room.send`.
    ///
    /// # Errors
    ///
    /// Propagates room/membership/content errors.
    pub async fn send_room_message(
        &self,
        room_id_or_name: &str,
        from: &str,
        content: &str,
        reply_to: Option<&str>,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<RoomMessage, CommsError> {
        let sent = self
            .send_room_message_with_deliveries_impl(
                room_id_or_name,
                from,
                content,
                reply_to,
                streaming_behavior,
            )
            .await?;
        Ok(sent.message)
    }

    /// Reads messages recorded for `room_id_or_name`.
    ///
    /// # Errors
    ///
    /// Propagates ambiguous room name errors.
    pub fn read_room_messages(
        &self,
        room_id_or_name: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, CommsError> {
        self.lock_state()
            .node
            .read_room_messages(room_id_or_name, since)
    }

    /// Records and delivers a direct message, returning the message and delivery state.
    ///
    /// # Errors
    ///
    /// Propagates recipient validation or transport errors.
    pub async fn send_dm_with_delivery(
        &self,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<SentDm, CommsError> {
        self.send_dm_with_delivery_impl(from, to, content, streaming_behavior)
            .await
    }

    /// Records and delivers a direct message.
    ///
    /// # Errors
    ///
    /// Propagates recipient validation or transport errors.
    pub async fn send_dm(
        &self,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<DmMessage, CommsError> {
        self.send_dm_with_delivery(from, to, content, streaming_behavior)
            .await
            .map(|sent| sent.message)
    }

    /// Drains queued delivery events for `agent_id`.
    pub async fn drain_delivery(&self, agent_id: &str) -> Vec<DeliveryEvent> {
        let (events, effects) = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.drain_delivery(&host, agent_id)
        };
        if let Err(err) = self.execute_effects(effects).await {
            self.emit_error(&err);
        }
        events
    }

    /// Reads a room record by ID.
    #[must_use]
    pub fn get_room(&self, room_id: &str) -> Option<Room> {
        self.lock_state().node.get_room(room_id)
    }

    /// Lists known rooms visible to `requester_id`.
    #[must_use]
    pub fn list_rooms(&self, requester_id: &str) -> Vec<Room> {
        let state = self.lock_state();
        state.node.list_rooms(&state.host, requester_id)
    }

    /// Lists all known gossiped device adverts `(device_hex, raw_advert)`.
    #[must_use]
    pub fn list_known_devices(&self) -> Vec<(String, Value)> {
        self.lock_state().node.list_known_devices()
    }

    /// Registers an additional delivery listener invoked alongside [`NativeMeshCallbacks::on_delivery`].
    pub fn add_delivery_listener(&self, cb: DeliveryCallback) -> u64 {
        let token = self.lock_state().node.add_delivery_listener();
        self.inner
            .extra_delivery_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((token, cb));
        token
    }

    /// Unregisters a previously added delivery listener token.
    pub fn remove_delivery_listener(&self, token: u64) -> bool {
        self.inner
            .extra_delivery_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != token);
        self.lock_state().node.remove_delivery_listener(token)
    }

    /// Registers an additional state-patch listener invoked alongside [`NativeMeshCallbacks::on_patch`].
    pub fn add_patch_listener(&self, cb: PatchCallback) -> u64 {
        let token = self.lock_state().node.add_patch_listener();
        self.inner
            .extra_patch_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((token, cb));
        token
    }

    /// Unregisters a previously added state-patch listener token.
    pub fn remove_patch_listener(&self, token: u64) -> bool {
        self.inner
            .extra_patch_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != token);
        self.lock_state().node.remove_patch_listener(token)
    }

    /// Serialises current mesh store state (`agents`, `rooms`, `messages`, `dms`, `deliveryQueues`).
    #[must_use]
    pub fn serialise(&self) -> SerialisedState {
        self.lock_state().node.serialise()
    }

    /// Looks up a previously written in-memory agent identity for `(harness, cwd)`.
    #[must_use]
    pub fn read_identity(&self, harness: &str, cwd: &str) -> Option<String> {
        self.lock_state()
            .node
            .read_identity(harness, cwd)
            .map(str::to_owned)
    }

    /// Writes an in-memory agent identity mapping for `(harness, cwd)`.
    pub fn write_identity(&self, harness: &str, cwd: &str, id: impl Into<String>) {
        self.lock_state().node.write_identity(harness, cwd, id);
    }

    /// Marks `slot` as backed by ephemeral in-memory token records when lock acquisition failed.
    ///
    /// # Errors
    ///
    /// Returns an error if resolving the slot path fails.
    pub fn mark_slot_ephemeral(
        &self,
        slot: &agent_comms_core::identity_store::IdentitySlot,
    ) -> Result<(), String> {
        let mut state = self.lock_state();
        let host = state.host.clone();
        state.node.slot_store.mark_ephemeral(&host, slot)
    }

    /// Marks `id` offline and emits local room notifications and `AgentOffline` patch effects.
    pub async fn set_agent_offline(&self, id: &str) {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.set_agent_offline(&host, id)
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
    }

    /// Joins a room locally or via wire `room.join` with the room's owner.
    ///
    /// # Errors
    ///
    /// Propagates `ROOM_NOT_FOUND`, `NOT_INVITED`, `AMBIGUOUS_ROOM_NAME`, `MINT_FAILED`, or
    /// rejection / timeout errors from remote approval.
    pub async fn join_room(
        &self,
        room_id_or_name: &str,
        agent_id: &str,
    ) -> Result<Room, CommsError> {
        let mint_owner_room_id = {
            let state = self.lock_state();
            let host = state.host.clone();
            state
                .node
                .resolve_room_id(room_id_or_name)
                .ok()
                .and_then(|room_id| match state.node.get_room(&room_id) {
                    Some(ref existing)
                        if existing.owner == self.inner.peer_id
                            && agent_id == self.inner.peer_id
                            && state.node.load_room_token(&host, &room_id).is_none() =>
                    {
                        Some(room_id)
                    }
                    _ => None,
                })
        };
        if let Some(room_id) = mint_owner_room_id {
            let token = self.mint_room_member_token(&room_id, agent_id).await?;
            self.store_room_token(&room_id, &token)
                .map_err(|msg| CommsError::new(msg, CODE_MINT_FAILED))?;
        }
        enum ResolvedJoin {
            Remote {
                room_id: String,
                owner: String,
                local_name: String,
            },
            Local(Box<Room>, Vec<MeshEffect>),
        }
        let resolved = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            let joins_on_record = state
                .node
                .resolve_room_id(room_id_or_name)
                .ok()
                .is_some_and(|rid| {
                    let record = state.node.get_room(&rid);
                    let token = state.node.room_token_holder(&host, &rid);
                    joins_on_record(&self.inner.peer_id, record.as_ref(), token)
                });
            match state
                .node
                .plan_join_room(room_id_or_name, agent_id, joins_on_record)?
            {
                JoinRoomStartPlan::Remote {
                    room_id,
                    owner,
                    local_name,
                } => ResolvedJoin::Remote {
                    room_id,
                    owner,
                    local_name,
                },
                JoinRoomStartPlan::Local {
                    room_id,
                    record_invited_leave,
                } => {
                    if agent_id == self.inner.peer_id {
                        state
                            .node
                            .answer_room_invite(&host, &room_id)
                            .map_err(|msg| CommsError::new(msg, CODE_MINT_FAILED))?;
                    }
                    let (room, effects) = state.node.join_room_local(
                        &host,
                        &room_id,
                        agent_id,
                        record_invited_leave,
                    )?;
                    ResolvedJoin::Local(Box::new(room), effects)
                }
            }
        };
        match resolved {
            ResolvedJoin::Remote {
                room_id,
                owner,
                local_name,
            } => self.join_remote_room(&room_id, &owner, &local_name).await,
            ResolvedJoin::Local(room, effects) => {
                if !effects.is_empty()
                    && let Err(err) = self.execute_effects(effects).await
                {
                    self.emit_error(&err);
                }
                Ok(*room)
            }
        }
    }

    /// Leaves `room_id_or_name` for `agent_id`, notifying remote owners via `room.leave`
    /// or updating and revoking local owner rooms.
    ///
    /// # Errors
    ///
    /// Propagates `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
    pub async fn leave_room(
        &self,
        room_id_or_name: &str,
        agent_id: &str,
    ) -> Result<(), CommsError> {
        enum ResolvedLeave {
            Remote {
                room_id: String,
                owner: String,
            },
            Local {
                room_id: String,
                is_owner: bool,
                empty_room: bool,
                effects: Vec<MeshEffect>,
            },
        }
        let resolved = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            match state.node.plan_leave_room(room_id_or_name, agent_id)? {
                LeaveRoomPlan::Remote { room_id, owner } => {
                    ResolvedLeave::Remote { room_id, owner }
                }
                LeaveRoomPlan::Local {
                    room_id,
                    broadcast_agent_upsert,
                    is_owner,
                } => {
                    let effects = state.node.leave_room_local(
                        &host,
                        &room_id,
                        agent_id,
                        broadcast_agent_upsert,
                        is_owner,
                    )?;
                    let empty_room = state
                        .node
                        .get_room(&room_id)
                        .is_none_or(|room| room.members.is_empty());
                    ResolvedLeave::Local {
                        room_id,
                        is_owner,
                        empty_room,
                        effects,
                    }
                }
            }
        };
        match resolved {
            ResolvedLeave::Remote { room_id, owner } => {
                self.leave_remote_room(&room_id, &owner, None).await
            }
            ResolvedLeave::Local {
                room_id,
                is_owner,
                empty_room,
                effects,
            } => {
                if is_owner && empty_room {
                    self.revoke_member_grant(&room_id, agent_id).await;
                }
                if !effects.is_empty()
                    && let Err(err) = self.execute_effects(effects).await
                {
                    self.emit_error(&err);
                }
                Ok(())
            }
        }
    }

    /// Invites `target_id` to `room_id_or_name`, delivering the invite locally or via wire `room.invite`.
    ///
    /// # Errors
    ///
    /// Propagates `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, `NOT_OWNER`, or transport/mint errors.
    pub async fn invite_to_room(
        &self,
        room_id_or_name: &str,
        target_id: &str,
        inviter_id: &str,
    ) -> Result<(), CommsError> {
        let (room, inviter_name, inviter_cwd, local_effects) = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            let (plan, room) =
                state
                    .node
                    .invite_to_room_local(room_id_or_name, target_id, inviter_id)?;
            let inviter = state.node.get_agent(&host, inviter_id);
            let inviter_name = inviter.as_ref().map(|a| a.name.clone());
            let inviter_cwd = inviter.map(|a| a.cwd);
            if target_id == self.inner.peer_id {
                let from_name = inviter_name
                    .clone()
                    .unwrap_or_else(|| inviter_id.to_owned());
                let from_cwd = inviter_cwd.clone().unwrap_or_default();
                let room_description = room.description.clone();
                let mut effects = Vec::new();
                for dfx in state
                    .node
                    .delivery
                    .broadcast_patch(MeshStatePatch::RoomUpsert { room: room.clone() })
                {
                    push_delivery_effect(dfx, &mut effects);
                }
                effects.extend(state.node.deliver(
                    &host,
                    target_id,
                    DeliveryEvent::RoomInvite {
                        id: None,
                        room: plan.room_id,
                        room_description,
                        from: inviter_id.to_owned(),
                        from_name,
                        from_cwd,
                    },
                ));
                (room, inviter_name, inviter_cwd, Some(effects))
            } else {
                (room, inviter_name, inviter_cwd, None)
            }
        };
        if let Some(effects) = local_effects {
            if !effects.is_empty()
                && let Err(err) = self.execute_effects(effects).await
            {
                self.emit_error(&err);
            }
            Ok(())
        } else {
            self.send_wire_room_invite(
                &room,
                target_id,
                inviter_name.as_deref(),
                inviter_cwd.as_deref(),
            )
            .await
        }
    }

    /// Declines an invitation to `room_id_or_name` by sending wire `room.leave` with reason to owner.
    ///
    /// # Errors
    ///
    /// Propagates `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, `NOT_SELF`, or transport errors.
    pub async fn decline_invite(
        &self,
        room_id_or_name: &str,
        agent_id: &str,
        reason: &str,
    ) -> Result<(), CommsError> {
        let (room_id, owner) = {
            let state = self.lock_state();
            let room_id = state.node.resolve_room_id(room_id_or_name)?;
            let owner = plan_decline_invite(&room_id, agent_id, &self.inner.peer_id)?;
            (room_id, owner)
        };
        self.leave_remote_room(&room_id, &owner, Some(reason)).await
    }

    /// Kicks `target_id` from `room_id_or_name`, revoking their grant and broadcasting `RoomUpsert`.
    ///
    /// # Errors
    ///
    /// Propagates `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
    pub async fn kick_from_room(
        &self,
        room_id_or_name: &str,
        target_id: &str,
        kicker_id: &str,
    ) -> Result<(), CommsError> {
        let room_id = {
            let state = self.lock_state();
            let local_rooms: Vec<Room> = state
                .node
                .delivery
                .rooms
                .iter()
                .map(|(_, r)| r.clone())
                .collect();
            let discovered = state.node.discovered_rooms();
            plan_kick_from_room(room_id_or_name, kicker_id, &local_rooms, &discovered)?
        };
        self.revoke_member_grant(&room_id, target_id).await;
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            let (resolved_id, mut effects) = state
                .node
                .kick_from_room_local(&host, &room_id, target_id, kicker_id)?;
            if let Some(updated_room) = state.node.get_room(&resolved_id) {
                for dfx in state
                    .node
                    .delivery
                    .broadcast_patch(MeshStatePatch::RoomUpsert { room: updated_room })
                {
                    push_delivery_effect(dfx, &mut effects);
                }
            }
            effects
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
        Ok(())
    }

    /// Destroys a room owned by `agent_id`, revoking member grants and broadcasting `RoomDelete`.
    ///
    /// # Errors
    ///
    /// Propagates `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
    pub async fn destroy_room(
        &self,
        room_id_or_name: &str,
        agent_id: &str,
    ) -> Result<(), CommsError> {
        let plan = {
            let state = self.lock_state();
            let local_rooms: Vec<Room> = state
                .node
                .delivery
                .rooms
                .iter()
                .map(|(_, r)| r.clone())
                .collect();
            let discovered = state.node.discovered_rooms();
            plan_destroy_room(room_id_or_name, agent_id, &local_rooms, &discovered)?
        };
        for member_id in plan.member_ids.iter().chain(&plan.invited_ids) {
            self.revoke_member_grant(&plan.room_id, member_id).await;
        }
        let effects = {
            let mut state = self.lock_state();
            state.node.destroy_room(&plan.room_id, agent_id)?
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
        Ok(())
    }

    /// Delivers a local/remote [`DeliveryEvent`] to `agent_id` via `MeshNode::deliver`.
    pub async fn deliver(&self, agent_id: &str, event: DeliveryEvent) {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.deliver(&host, agent_id, event)
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
    }

    /// Sends a room message and returns both the stored message and per-member delivery states.
    ///
    /// # Errors
    ///
    /// Propagates [`MeshNode::send_room_message`] and wire delivery errors.
    pub async fn send_room_message_with_deliveries(
        &self,
        room_id_or_name: &str,
        from: &str,
        content: &str,
        reply_to: Option<&str>,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<SentRoomMessage, CommsError> {
        self.send_room_message_with_deliveries_impl(
            room_id_or_name,
            from,
            content,
            reply_to,
            streaming_behavior,
        )
        .await
    }

    /// Computes the mesh connection topology graph from currently gossiped device adverts.
    ///
    /// # Errors
    ///
    /// Currently infallible once backed by `NativeMeshNode`, matching TS `CommsError` result type.
    pub fn mesh_graph(&self) -> Result<MeshGraph, CommsError> {
        Ok(compute_mesh_graph_from_adverts(&self.list_known_devices()))
    }

    /// Traces a direct or hub-relayed path to `target` and formats it as dashboard JSON.
    ///
    /// # Errors
    ///
    /// Returns `INVALID_NAME` if `target` is not a 64-character lowercase hex device ID,
    /// or `TRACE_FAILED` if path tracing fails.
    pub async fn mesh_trace(
        &self,
        target: &str,
        timeout_ms: Option<u64>,
    ) -> Result<Value, CommsError> {
        if device_id_from_hex(target).is_none() {
            return Err(CommsError::new(
                format!("Invalid target device ID: {target:?}"),
                CODE_INVALID_NAME,
            ));
        }
        let has_direct = self.lock_state().peer_sessions.contains_key(target);
        let hub_connected = self.hub_is_connected();
        if matches!(
            plan_trace_mesh_path(has_direct, hub_connected),
            TracePathRoute::NotConnected
        ) {
            return Ok(not_connected_trace_result());
        }
        let res = self
            .trace_path_result(target, timeout_ms)
            .await
            .map_err(|msg| CommsError::new(msg, "TRACE_FAILED"))?;
        Ok(format_mesh_trace_result_json(&res))
    }

    /// Collects resolved display name parts (`id`, `petname`, `selfName`) visible to `requester_id`.
    #[must_use]
    pub fn display_name_parts(&self, requester_id: &str) -> Vec<DisplayNameParts> {
        let state = self.lock_state();
        let host = state.host.clone();
        let petname_pairs = state.node.list_petnames(&host).unwrap_or_default();
        let mut petnames = OrderedMap::default();
        for (device, label) in petname_pairs {
            petnames.set(device.to_ascii_lowercase(), label);
        }
        let agents = state.node.list_agents(&host, requester_id);
        let agent_self_names: Vec<(String, String)> = agents
            .into_iter()
            .map(|agent| (agent.id.to_ascii_lowercase(), agent.name))
            .collect();
        let self_names = merge_self_names(&[], &agent_self_names);
        collect_name_parts(&petnames, &self_names)
    }

    /// Fetches an armored OpenPGP public key by fingerprint from the configured VKS server
    /// (defaults to `keys.openpgp.org`), using [`HttpsClient`].
    ///
    /// # Errors
    ///
    /// Returns an error if HTTPS client initialisation, TLS verification, HTTP status, or transport fails.
    pub async fn fetch_pgp_public_key_by_fingerprint(
        &self,
        fingerprint: &str,
    ) -> Result<String, String> {
        let client = match self.inner.config.https_client {
            Some(ref c) => Arc::clone(c),
            None => Arc::new(HttpsClient::new().map_err(|e| e.to_string())?),
        };
        let base_url = self
            .inner
            .config
            .pgp_keyserver_base_url
            .as_deref()
            .unwrap_or(KEYSERVER_BASE_URL);
        fetch_pgp_public_key_by_fingerprint_from(&client, base_url, fingerprint).await
    }

    /// Dispatches one strongly-typed [`CommsAction`] through [`CommsTool`], bridging its `?Send`
    /// async traits cleanly from both `current_thread` and `multi_thread` Tokio runtimes.
    pub async fn execute_comms_action(
        &self,
        ctx: &CommsContext,
        action: CommsAction,
    ) -> CommsResult {
        let handle = tokio::runtime::Handle::current();
        let node = self.clone();
        let ctx_owned = ctx.clone();
        match tokio::task::spawn_blocking(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else {
                return format_internal_error("failed to create CommsTool worker runtime");
            };
            rt.block_on(async move {
                let store = NativeCommsStoreAdapter {
                    node: node.clone(),
                    handle: handle.clone(),
                };
                let naming = NativeToolNamingAdapter { node: node.clone() };
                let features = NativeMeshFeaturesAdapter {
                    node: node.clone(),
                    handle: handle.clone(),
                };
                let host = NativeToolHost {
                    node: node.clone(),
                    handle: handle.clone(),
                };
                let version_checker = node.inner.config.version_checker.clone();
                let get_newer_version_if_any =
                    version_checker.map(|checker| -> Box<dyn Fn() -> Option<String> + '_> {
                        Box::new(move || checker.get_newer_version_if_any())
                    });
                let node_for_web = node.clone();
                let get_web_url_status: Option<
                    Box<dyn Fn() -> agent_comms_core::tool_format::WebUrlStatus + '_>,
                > = Some(Box::new(move || {
                    let provider = node_for_web
                        .inner
                        .web_url_status_provider
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    provider.map_or(
                        agent_comms_core::tool_format::WebUrlStatus::NotRunning,
                        |p| p(),
                    )
                }));
                let tool = CommsTool::new(
                    &store,
                    &features,
                    &host,
                    CommsToolOptions {
                        naming: Some(&naming),
                        get_newer_version_if_any,
                        get_web_url_status,
                        ..CommsToolOptions::default()
                    },
                );
                tool.handle(&ctx_owned, action).await
            })
        })
        .await
        {
            Ok(res) => res,
            Err(err) => format_internal_error(&format!("CommsTool task failed: {err}")),
        }
    }

    /// Lists all pending inbound `connect_request` entries awaiting approval.
    #[must_use]
    pub fn list_pending_connections(
        &self,
    ) -> Vec<agent_comms_core::connection_approval::PendingInboundConnection> {
        self.lock_state().node.list_pending_connections()
    }

    /// Accepts a held inbound `connect_request` connection, promoting the session with
    /// the accepting listener's policy and introducing the peer to the mesh.
    ///
    /// # Errors
    ///
    /// Returns an error if no pending connection matches `connection_id`.
    pub async fn accept_connection(&self, connection_id: &str) -> Result<(), String> {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.accept_connection(&host, connection_id)?
        };
        self.execute_effects(effects).await
    }

    /// Rejects a held inbound `connect_request` connection with `"rejected"` and
    /// `reason`, then closes the underlying session after flushing the reply.
    ///
    /// # Errors
    ///
    /// Returns an error if no pending connection matches `connection_id`.
    pub async fn reject_connection(&self, connection_id: &str, reason: &str) -> Result<(), String> {
        let effects = {
            let mut state = self.lock_state();
            state.node.reject_connection(connection_id, reason)?
        };
        self.execute_effects(effects).await
    }

    /// Adds an operator TLS listener at `host:port` under `policy` (non-machine-local
    /// and quarantined until approved), returning its minted listener ID.
    ///
    /// # Errors
    ///
    /// Returns an error if binding the TLS socket fails or the node has shut down.
    pub async fn add_listener(
        &self,
        host: &str,
        port: u16,
        policy: ListenerPolicy,
    ) -> Result<String, String> {
        if self.lock_state().node.is_shut_down() {
            return Err("addListener: the transport has shut down".to_owned());
        }
        let id = mint_listener_id();
        let addr = format_host_port(host, port);
        let guard = self
            .listen_with_accept(&addr, operator_listener_accept(policy))
            .await?;
        let bound_port = listener_port(&*guard);
        let shut_down = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                true
            } else {
                state.listeners.insert(
                    id.clone(),
                    TrackedListener {
                        guard,
                        policy,
                        host: host.to_owned(),
                        port: bound_port,
                        is_default: false,
                    },
                );
                return Ok(id);
            }
        };
        if shut_down {
            drop(guard);
            tokio::task::yield_now().await;
            return Err("addListener: the transport has shut down".to_owned());
        }
        Ok(id)
    }

    /// Closes and removes a previously registered operator listener.
    ///
    /// # Errors
    ///
    /// Returns `"Cannot remove the default listener"` when targeting the bootstrap port.
    pub async fn remove_listener(&self, id: &str) -> Result<(), String> {
        let removed = {
            let mut state = self.lock_state();
            state.listeners.remove_operator_listener(id)?
        };
        if let Some(tracked) = removed {
            drop(tracked);
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
        }
        Ok(())
    }

    /// Lists all active listeners in registration order.
    #[must_use]
    pub fn list_listeners(&self) -> Vec<ListenerInfo> {
        self.lock_state().listeners.list()
    }

    /// Returns operator-registered `host:port` candidates included in gossip adverts,
    /// deliberately excluding the default localhost coordinator listener.
    #[must_use]
    pub fn advertised_addresses(&self) -> Vec<String> {
        self.lock_state().listeners.advertised_addresses()
    }

    /// Dials a remote listener and sends an approval-required `connect_request`,
    /// waiting for human decision and establishing a non-machine-local session on approval.
    ///
    /// # Errors
    ///
    /// Returns an error carrying the peer's exact rejection message (including `""`) or
    /// transport error if refused, timed out, or disconnected.
    pub async fn connect_to_remote(
        &self,
        host: &str,
        port: u16,
        name: &str,
        fingerprint: &str,
    ) -> Result<(), String> {
        if self.lock_state().node.is_shut_down() {
            return Err("connectToRemote: the transport has shut down".to_owned());
        }
        let connection = ws_dial::dial_remote(&self.inner.wire_transport, host, port).await?;
        let remote_device_id = connection.peer_device_id();
        let opened = self.open_session(connection, false).await?;
        let Some((session_id, session, _request_gate, events_rx, ready, session_slot)) = opened
        else {
            return Err("connectToRemote: the transport has shut down".to_owned());
        };
        let remote_hex = remote_device_id
            .map(|d| hex_encode_lower(d.as_bytes()))
            .unwrap_or_default();
        self.register_outbound_session(
            session_id,
            Arc::clone(&session),
            remote_hex.clone(),
            false,
            true,
        );

        let (peer_id, data_port) = {
            let state = self.lock_state();
            (self.inner.peer_id.clone(), state.data_port)
        };
        let command = build_frame_command(&MeshMessage::ConnectRequest {
            peer_id,
            data_port: f64::from(data_port),
            name: name.to_owned(),
            fingerprint: fingerprint.to_owned(),
        })?;
        let outcome = session
            .send_manage_request(command, frame_scope(), None, None)
            .await;

        match outcome {
            Ok(ManageOutcome::Ok(_)) => {
                if !remote_hex.is_empty() {
                    let mut state = self.lock_state();
                    state
                        .peer_sessions
                        .insert(remote_hex.clone(), (session_id, Arc::clone(&session)));
                    drop(state);
                    let _ = session_slot.set(Arc::clone(&session));
                    ready.notify_waiters();
                    self.spawn_session_watcher(session_id, remote_hex, session, events_rx);
                } else {
                    let _ = session_slot.set(Arc::clone(&session));
                    ready.notify_waiters();
                }
                Ok(())
            }
            Ok(ManageOutcome::Error(err)) => {
                self.cleanup_failed_outbound_session(session_id, &session)
                    .await;
                Err(err.message.unwrap_or(err.code))
            }
            Err(err) => {
                self.cleanup_failed_outbound_session(session_id, &session)
                    .await;
                Err(err.to_string())
            }
        }
    }

    /// Sends one opaque `MeshMessage` to `peer_id` if a session is tracked, with the
    /// ordinary network deadline (`ROOM_REQUEST_TIMEOUT_MS`). Silent no-op when untracked.
    pub async fn send_mesh_message(&self, peer_id: &str, message: &MeshMessage) {
        let session = {
            let state = self.lock_state();
            state.peer_sessions.get(peer_id).map(|(_, s)| Arc::clone(s))
        };
        let Some(session) = session else {
            return;
        };
        match build_frame_command(message) {
            Ok(cmd) => {
                let deadline = Duration::from_millis(ROOM_REQUEST_TIMEOUT_MS as u64);
                let res = session
                    .send_manage_request(cmd, frame_scope(), None, Some(deadline))
                    .await;
                match res {
                    Ok(ManageOutcome::Ok(ok))
                        if matches!(message, MeshMessage::PeerList { .. })
                            && ok.extra.get(&SHARES_STATE_KEY.to_owned()).is_none() =>
                    {
                        self.dial_for_state(peer_id).await;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        if !self.lock_state().node.is_shut_down() {
                            self.emit_error(&format!("send({peer_id}) failed: {err}"));
                        }
                    }
                }
            }
            Err(err) => self.emit_error(&format!("send({peer_id}) failed: {err}")),
        }
    }

    /// Records that `peer_id` only shares its state with whoever dials it, and dials it if its data port is known. The record outlives a failed dial, so the dial is made again when the peer is next listed.
    async fn dial_for_state(&self, peer_id: &str) {
        self.lock_state().dial_for_state.insert(peer_id.to_owned());
        self.dial_wanted_for_state().await;
    }

    /// Dials every peer recorded by [`Self::dial_for_state`] that is listed and has no data dial made or under way.
    async fn dial_wanted_for_state(&self) {
        let effects: Vec<MeshEffect> = {
            let state = self.lock_state();
            state
                .dial_for_state
                .iter()
                .filter(|peer_id| !state.data_dials.contains_key(*peer_id))
                .filter_map(|peer_id| state.node.peer_info.get(peer_id).cloned())
                .map(|peer| MeshEffect::ConnectToPeer {
                    peer,
                    self_peer_id: self.inner.peer_id.clone(),
                })
                .collect()
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
    }

    /// Broadcasts one opaque `MeshMessage` across every tracked peer session, and returns once each has answered or run out of time.
    ///
    /// Every peer is sent it at the same time: a node that joins is reached by the coordinator only once this message has told the coordinator of it, which must not wait for the peers that are slow to answer.
    pub async fn broadcast_mesh_message(&self, message: &MeshMessage) {
        let sessions: Vec<Arc<Session>> = {
            let state = self.lock_state();
            state
                .peer_sessions
                .values()
                .map(|(_, s)| Arc::clone(s))
                .collect()
        };
        let Ok(cmd) = build_frame_command(message) else {
            return;
        };
        let deadline = Duration::from_millis(ROOM_REQUEST_TIMEOUT_MS as u64);
        let mut sends = tokio::task::JoinSet::new();
        for session in sessions {
            let cmd = cmd.clone();
            sends.spawn(async move {
                let _ = session
                    .send_manage_request(cmd, frame_scope(), None, Some(deadline))
                    .await;
            });
        }
        while sends.join_next().await.is_some() {}
    }

    /// Sends a manage/room request to `member_id` directly if connected, or through the
    /// hub session when reachable via gateway trust (`no_route` / `not_connected` otherwise).
    pub async fn send_room_request(
        &self,
        member_id: &str,
        command: ManageCommand,
        scope: CapabilityScope,
        token: Option<wire_mesh_kernel::wire::tokens::CoseSign1>,
    ) -> ManageOutcome {
        let (session, is_reachable, approval_timeout_ms) = {
            let mut state = self.lock_state();
            let session = state
                .peer_sessions
                .get(member_id)
                .map(|(_, s)| Arc::clone(s));
            let reachable = if session.is_some() {
                true
            } else {
                check_is_reachable(&mut state, member_id)
            };
            (
                session,
                reachable,
                state.node.options.room_join_approval_timeout_ms,
            )
        };

        if let Some(session) = session {
            let timeout_ms = manage_request_timeout_ms(
                Some(command.params.command_verb()),
                approval_timeout_ms as f64,
            ) as u64;
            return match session
                .send_manage_request(
                    command,
                    scope,
                    token,
                    Some(Duration::from_millis(timeout_ms)),
                )
                .await
            {
                Ok(outcome) => outcome,
                Err(err) => ManageOutcome::Error(ManageError {
                    code: "no_route".to_owned(),
                    message: Some(err.to_string()),
                }),
            };
        }

        if !is_reachable {
            return ManageOutcome::Error(ManageError {
                code: "no_route".to_owned(),
                message: None,
            });
        }
        match plan_hub_forwarding(self.hub_is_connected()) {
            HubForwardDecision::NotConnected => ManageOutcome::Error(ManageError {
                code: "not_connected".to_owned(),
                message: None,
            }),
            HubForwardDecision::SendViaHub => {
                self.inner
                    .hub
                    .send_room_request(member_id, command, scope, token)
                    .await
            }
        }
    }

    /// Sends a manage/room request and classifies its outcome (`no_route` -> `not_connected`).
    pub async fn send_room_request_classified(
        &self,
        member_id: &str,
        command: ManageCommand,
        scope: CapabilityScope,
        token: Option<wire_mesh_kernel::wire::tokens::CoseSign1>,
    ) -> SendOutcome {
        let outcome = self
            .send_room_request(member_id, command, scope, token)
            .await;
        match outcome {
            ManageOutcome::Ok(_) => classify_manage_outcome("ok", None, None),
            ManageOutcome::Error(err) => {
                classify_manage_outcome("error", Some(&err.code), err.message.as_deref())
            }
        }
    }

    /// Queries `device_id` for its live `wire-mesh-core` version over `version.get`.
    pub async fn query_version(&self, device_id: &str) -> ManageOutcome {
        let mut params = CanonicalMap::new();
        let _ = params.insert(
            "verb".to_owned(),
            wire_mesh_kernel::wire::value::CborValue::Text("version.get".to_owned()),
        );
        self.send_room_request(
            device_id,
            ManageCommand {
                verb: CapabilityVerb("version:get".to_owned()),
                params: ManageParams::Json(params),
            },
            CapabilityScope {
                kind: "node".to_owned(),
                path: None,
            },
            None,
        )
        .await
    }

    /// Queries `device_id` with built-in `path.trace`.
    pub async fn trace_path(&self, device_id: &str) -> ManageOutcome {
        self.send_room_request(
            device_id,
            build_path_trace_command(),
            path_trace_scope(),
            None,
        )
        .await
    }

    /// Traces `device_id` directly or through the active relay hub and returns structured RTT and hop metadata.
    ///
    /// # Errors
    ///
    /// Propagates send or response-format failures from `wire_mesh_kernel::domain::path_trace::trace_path`.
    pub async fn trace_path_result(
        &self,
        device_id: &str,
        timeout_ms: Option<u64>,
    ) -> Result<PathTraceResult, String> {
        let (session, is_reachable) = {
            let mut state = self.lock_state();
            let session = state
                .peer_sessions
                .get(device_id)
                .map(|(_, s)| Arc::clone(s));
            let reachable = if session.is_some() {
                true
            } else {
                check_is_reachable(&mut state, device_id)
            };
            (session, reachable)
        };
        if let Some(session) = session {
            let timeout =
                Duration::from_millis(timeout_ms.unwrap_or(ROOM_REQUEST_TIMEOUT_MS as u64));
            return trace_path(TracePath {
                sender: session.as_ref(),
                clock: self.inner.clock.as_ref(),
                scope: None,
                token: None,
                timeout: Some(timeout),
                relayed: false,
                local_hub_address: None,
            })
            .await
            .map_err(|err| err.to_string());
        }
        if !is_reachable {
            return Ok(PathTraceResult {
                rtt_ms: 0,
                local: PathTraceLocal {
                    relayed: false,
                    hub_address: None,
                },
                remote: None,
                outcome: ManageOutcome::Error(ManageError {
                    code: "no_route".to_owned(),
                    message: None,
                }),
            });
        }
        self.inner.hub.trace_path(device_id, timeout_ms).await
    }

    /// Forces one gossip re-advertisement pass across every active peer and hub session now.
    pub async fn trigger_gossip_readvertise(&self) {
        self.readvertise(true).await;
    }

    /// Tells the peer of a session that has just opened of the relay this node serves, if it serves one.
    ///
    /// Every session opens with an advert that names no relay and takes the place of the one the peer holds, so without this the peer would know of no relay until the next gossip pass, whether or not another session had told it of one.
    async fn announce_relay_to(&self, session_id: u64, session: &Arc<Session>) {
        if self.relay_offer().is_none_or(|urls| urls.is_empty()) {
            return;
        }
        let Some((to_send, _)) = self.queue_adverts(Some((session_id, session))) else {
            return;
        };
        self.send_queued_adverts(to_send).await;
    }

    /// Has the present advert sent on `only`, or on every session to a direct peer, and returns the sessions no advert is being sent on yet, with what the hub is to be told.
    ///
    /// The advert is made and queued in one step, and one that waits is replaced, since a peer takes the advert it is sent last for the newest: an older one that arrived after it would hide the relay again.
    fn queue_adverts(&self, only: Option<(u64, &Arc<Session>)>) -> Option<QueuedAdverts> {
        let mut state = self.lock_state();
        let host = state.host.clone();
        let relay_offer = self.relay_offer().filter(|urls| !urls.is_empty());
        let payloads = state
            .node
            .build_gossip_payloads(
                &host,
                self.inner.config.agent_comms_version.clone(),
                self.inner.config.cc_peer_version.clone(),
                relay_offer,
            )
            .ok()?;
        let peer_pairs = json_map_to_extension_pairs(&payloads.peer_extensions).ok()?;
        let hub_pairs = payloads
            .hub_extensions
            .and_then(|m| json_map_to_extension_pairs(&m).ok().map(|pairs| (m, pairs)));
        let sessions: Vec<(u64, Arc<Session>)> = match only {
            Some((id, session)) => vec![(id, Arc::clone(session))],
            None => state
                .all_sessions
                .iter()
                .map(|(id, record)| (*id, Arc::clone(&record.session)))
                .collect(),
        };
        let to_send = sessions
            .into_iter()
            .filter(|(id, _)| {
                state
                    .next_adverts
                    .insert(*id, Some(peer_pairs.clone()))
                    .is_none()
            })
            .collect();
        Some((to_send, hub_pairs))
    }

    /// Sends what is queued for every session of `to_send` at the same time, and waits for that no longer than [`PEER_SEND_WAIT`].
    ///
    /// A peer that has stopped reading holds up only its own adverts. A send that has begun is left to go on, so that a peer which is only slow still gets it, but not for good, since the session cannot be closed before it ends.
    async fn send_queued_adverts(&self, to_send: Vec<(u64, Arc<Session>)>) {
        let mut sends = tokio::task::JoinSet::new();
        for (session_id, session) in to_send {
            let mut sender = AdvertSender {
                node: self.clone(),
                session_id,
                finished: false,
            };
            sends.spawn(async move {
                while let Some(extensions) = sender.next_advert() {
                    let _ = tokio::time::timeout(
                        STUCK_SEND_LIMIT,
                        session.send_gossip_update(extensions),
                    )
                    .await;
                }
            });
        }
        finish_or_leave(sends, PEER_SEND_WAIT).await;
    }

    /// One gossip re-advertisement pass: every peer session, and the hub session when it has something to hear or `force` says so.
    async fn readvertise(&self, force: bool) {
        let Some((to_send, hub_pairs)) = self.queue_adverts(None) else {
            return;
        };
        self.send_queued_adverts(to_send).await;
        if let Some((extensions, pairs)) = hub_pairs
            && let Some(hub_session) = self.inner.hub.current_session()
        {
            let session = Arc::downgrade(&hub_session);
            let now_ms = self.inner.clock.now_unix_ms();
            {
                let mut state = self.lock_state();
                if !state.hub_announcement.0.ptr_eq(&session) {
                    state.hub_announcement = (session.clone(), HubAnnouncement::default());
                }
                if !force
                    && !state.hub_announcement.1.is_due(
                        &extensions,
                        now_ms,
                        self.inner.config.hub_heartbeat_interval_ms,
                    )
                {
                    return;
                }
            }
            if hub_session.send_gossip_update(pairs).await.is_ok() {
                let mut state = self.lock_state();
                if state.hub_announcement.0.ptr_eq(&session) {
                    state.hub_announcement.1.announced(extensions, now_ms);
                }
            }
        }
    }

    /// Sets this node as coordinator listener synchronously at the well-known/port `0`
    /// without dialing first (useful for tests exercising `becomeCoordinator` directly).
    ///
    /// # Errors
    ///
    /// Returns an error if binding fails.
    pub async fn become_coordinator_for_test(&self, host: &str, port: u16) -> Result<(), String> {
        self.start_coordinator_listener(host, port)
            .await
            .map_err(|(_, msg)| msg)
    }

    /// Connects to a coordinator address directly without `start_data_server` (test helper).
    ///
    /// # Errors
    ///
    /// Returns an error if connection or session open fails.
    pub async fn connect_to_coordinator_direct(&self, host: &str, port: u16) -> Result<(), String> {
        let peer_id = self.inner.peer_id.clone();
        let data_port = self.data_port();
        if self
            .try_connect_to_coordinator(host, port, peer_id, data_port)
            .await
        {
            Ok(())
        } else {
            Err("connect_to_coordinator failed".to_owned())
        }
    }

    /// Connects directly to `peer`'s data server (test helper for `connectToPeer`).
    pub async fn connect_to_peer_direct(&self, peer: PeerInfo) {
        self.execute_connect_to_peer(peer).await;
    }

    // -----------------------------------------------------------------------
    // Internal transport, session, quarantine, election, and timer machinery
    // -----------------------------------------------------------------------

    pub(super) fn lock_state(&self) -> std::sync::MutexGuard<'_, CoreState> {
        lock_state_inner(&self.inner)
    }

    pub(super) fn emit_error(&self, msg: &str) {
        emit_error_inner(&self.inner, msg);
    }

    async fn admit_hub_directory_entries(&self, entries: Vec<DirectoryEntry>) -> Vec<String> {
        let gossip_entries: Vec<_> = entries.iter().map(peer_advert_to_gossip_entry).collect();
        // One pass verifies a bounded number of proofs, so a frame that carries more takes several.
        let proofs = gossip_entries.len() * PROOF_SOURCES.len();
        for _ in 0..=proofs.div_ceil(MAX_VERIFICATIONS_PER_BATCH) {
            let (pending_verifications, principals, machines) = {
                let mut state = self.lock_state();
                if state.node.is_shut_down() {
                    return Vec::new();
                }
                let host = state.host.clone();
                let admission =
                    state
                        .node
                        .admit_gossip_entries(&host, gossip_entries.clone(), false);
                let principals = state
                    .node
                    .list_trusted_gateway_principals(&host)
                    .unwrap_or_default();
                let machines = state
                    .node
                    .list_trusted_gateway_machines(&host)
                    .unwrap_or_default();
                (admission.pending_verifications, principals, machines)
            };

            if pending_verifications.is_empty() {
                break;
            }
            let mut verdicts = Vec::with_capacity(pending_verifications.len());
            for pending in pending_verifications {
                let issuers = match pending.kind {
                    GroupKind::Principal => &principals,
                    GroupKind::Machine => &machines,
                };
                let mut matched: Option<(GroupKind, String, f64)> = None;
                if let Some(dev_id) = device_id_from_hex(&pending.device_id) {
                    for issuer_hex in issuers {
                        if let Some(issuer_id) = device_id_from_hex(issuer_hex)
                            && let MembershipProofVerdict::Valid { expires } =
                                verify_membership_proof(
                                    &pending.proof,
                                    dev_id,
                                    issuer_id,
                                    self.inner.wire_identity.as_ref(),
                                    self.inner.clock.as_ref(),
                                    &self.inner.revocation_view,
                                )
                                .await
                        {
                            matched = Some((pending.kind, issuer_hex.clone(), expires as f64));
                            break;
                        }
                    }
                }
                verdicts.push((pending.cache_key, pending.device_id, matched));
            }
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Vec::new();
            }
            let host = state.host.clone();
            for (cache_key, device_id, matched) in verdicts {
                if let Some((kind, issuer, expires_at)) = matched {
                    let voucher = Voucher { kind, issuer };
                    state.node.record_gossip_proof_verdict(
                        &host,
                        cache_key,
                        &device_id,
                        Some((&voucher, expires_at)),
                    );
                } else {
                    state
                        .node
                        .record_gossip_proof_verdict(&host, cache_key, &device_id, None);
                }
            }
        }

        let (admitted_devices, reach_fx) = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return Vec::new();
            }
            let host = state.host.clone();
            let mut admitted = Vec::new();
            let mut seen = HashSet::new();
            let mut fx = Vec::new();
            for entry in &gossip_entries {
                if state.node.known_devices_index.contains(&entry.device_id)
                    && check_is_reachable(&mut state, &entry.device_id)
                    && seen.insert(entry.device_id.clone())
                {
                    admitted.push(entry.device_id.clone());
                    fx.extend(state.node.handle_transport_event(
                        &host,
                        TransportEvent::DeviceReachable {
                            device_hex: entry.device_id.clone(),
                        },
                    ));
                }
            }
            (admitted, fx)
        };
        if !reach_fx.is_empty()
            && let Err(err) = self.execute_effects(reach_fx).await
        {
            self.emit_error(&err);
        }
        admitted_devices
    }

    fn emit_delivery(&self, agent_id: &str, event: &DeliveryEvent) {
        let primary = self
            .inner
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_delivery
            .clone();
        let extras: Vec<DeliveryCallback> = self
            .inner
            .extra_delivery_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(_, cb)| Arc::clone(cb))
            .collect();
        if let Some(cb) = primary {
            cb(agent_id, event);
        }
        for cb in extras {
            cb(agent_id, event);
        }
    }

    fn emit_observed_delivery(&self, agent_id: &str, event: &DeliveryEvent) {
        let observers: Vec<DeliveryCallback> = self
            .inner
            .delivery_observers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(_, cb)| Arc::clone(cb))
            .collect();
        for cb in observers {
            cb(agent_id, event);
        }
    }

    /// Registers a watcher of arriving events. Unlike [`Self::add_delivery_listener`] it does not
    /// consume them: they stay queued, unread, until [`Self::consume_delivery`].
    pub fn add_delivery_observer(&self, cb: DeliveryCallback) -> u64 {
        let token = self.lock_state().node.add_delivery_observer();
        self.inner
            .delivery_observers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((token, cb));
        token
    }

    /// Unregisters a token from [`Self::add_delivery_observer`].
    pub fn remove_delivery_observer(&self, token: u64) -> bool {
        self.inner
            .delivery_observers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != token);
        self.lock_state().node.remove_delivery_observer(token)
    }

    /// The unread events queued for `agent_id`, left in the queue.
    #[must_use]
    pub fn peek_delivery(&self, agent_id: &str) -> Vec<DeliveryEvent> {
        self.lock_state().node.peek_delivery(agent_id)
    }

    /// Removes events returned by [`Self::peek_delivery`] once they have reached the agent, and
    /// sends their read receipts.
    pub async fn consume_delivery(&self, agent_id: &str, consumed: &[DeliveryEvent]) {
        let effects = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state.node.consume_delivery(&host, agent_id, consumed)
        };
        if let Err(err) = self.execute_effects(effects).await {
            self.emit_error(&err);
        }
    }

    fn emit_patch(&self, patch: &MeshStatePatch) {
        let primary = self
            .inner
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_patch
            .clone();
        let extras: Vec<PatchCallback> = self
            .inner
            .extra_patch_listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(_, cb)| Arc::clone(cb))
            .collect();
        if let Some(cb) = primary {
            cb(patch);
        }
        for cb in extras {
            cb(patch);
        }
    }

    fn emit_coordinator_role_changed(&self, is_holder: bool) {
        let cb = self
            .inner
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_coordinator_role_changed
            .clone();
        if let Some(cb) = cb {
            cb(is_holder);
        }
    }

    async fn listen_with_accept(
        &self,
        addr: &str,
        accept: AcceptOptions,
    ) -> Result<Box<dyn ListenGuard>, String> {
        let me = self.clone();
        let on_conn = Arc::new(move |connection: Box<dyn Connection>| {
            let me = me.clone();
            tokio::spawn(async move {
                me.handle_accepted_connection(connection, accept).await;
            });
        });
        self.inner
            .wire_transport
            .listen(addr, on_conn)
            .await
            .map_err(|err| err.to_string())
    }

    async fn open_session(
        &self,
        connection: Box<dyn Connection>,
        accepted: bool,
    ) -> Result<
        Option<(
            u64,
            Arc<Session>,
            Arc<AsyncMutex<()>>,
            mpsc::UnboundedReceiver<SessionEvent>,
            Arc<Notify>,
            Arc<OnceLock<Arc<Session>>>,
        )>,
        String,
    > {
        let Some((session_id, addresses)) = ({
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                None
            } else {
                let sid = state.next_session_id;
                state.next_session_id = state.next_session_id.saturating_add(1);
                let addrs = state.listeners.advertised_addresses();
                Some((sid, addrs))
            }
        }) else {
            let mut conn = connection;
            let _ = conn.close().await;
            return Ok(None);
        };

        let session_slot: Arc<OnceLock<Arc<Session>>> = Arc::new(OnceLock::new());
        let ready = Arc::new(Notify::new());
        let request_gate = Arc::new(AsyncMutex::new(()));
        let handler = Arc::new(SessionRequestHandler {
            node: self.clone(),
            session_id,
            session_slot: Arc::clone(&session_slot),
            ready: Arc::clone(&ready),
            request_gate: Arc::clone(&request_gate),
        });
        let registry = HandlerRegistry::new().fallback(handler);
        let gossip_cfg = GossipConfig {
            identity: Arc::clone(&self.inner.wire_identity),
            clock: Arc::clone(&self.inner.clock),
            addresses,
            accepted,
            handshake_timeout: HANDSHAKE_TIMEOUT,
        };
        let options = SessionOptions::new().gossiping(gossip_cfg);
        let (session, events_rx) =
            Session::accept_with(connection, [DOMAIN.to_owned()], registry, options)
                .await
                .map_err(|err| err.to_string())?;
        let session = Arc::new(session);

        if self.lock_state().node.is_shut_down() {
            let _ = session.close().await;
            return Ok(None);
        }

        Ok(Some((
            session_id,
            session,
            request_gate,
            events_rx,
            ready,
            session_slot,
        )))
    }

    async fn open_session_simple(
        &self,
        connection: Box<dyn Connection>,
        accepted: bool,
    ) -> Result<
        Option<(
            u64,
            Arc<Session>,
            Arc<AsyncMutex<()>>,
            mpsc::UnboundedReceiver<SessionEvent>,
            Arc<Notify>,
            Arc<OnceLock<Arc<Session>>>,
        )>,
        String,
    > {
        self.open_session(connection, accepted).await
    }

    async fn handle_accepted_connection(
        &self,
        mut connection: Box<dyn Connection>,
        accept: AcceptOptions,
    ) {
        let Some(peer_dev) = connection.peer_device_id() else {
            let _ = connection.close().await;
            return;
        };
        let peer_hex = hex_encode_lower(peer_dev.as_bytes());
        let opened = match self.open_session_simple(connection, true).await {
            Ok(Some(v)) => v,
            Ok(None) => return,
            Err(err) => {
                self.emit_error(&format!("incoming connection session failed: {err}"));
                return;
            }
        };
        let (session_id, session, _gate, events_rx, ready, session_slot) = opened;

        let Some(follow_up_effects) = ({
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                None
            } else {
                let mut effects = Vec::new();
                let approved = !accept.requires_approval;
                state.all_sessions.insert(
                    session_id,
                    SessionRecord {
                        session: Arc::clone(&session),
                        peer_id: peer_hex.clone(),
                        policy: accept.policy,
                        machine_local: accept.machine_local,
                        approved,
                        shares_state: accept.fire_on_peer_connected,
                        refused: false,
                    },
                );
                if approved {
                    state
                        .peer_sessions
                        .insert(peer_hex.clone(), (session_id, Arc::clone(&session)));
                    if accept.fire_on_peer_connected {
                        effects.extend(Self::peer_connected_effects(&mut state, &peer_hex));
                    }
                    if accept.machine_local {
                        state.election_sessions.enrol(session_id, &peer_hex);
                        let host = state.host.clone();
                        effects.extend(state.node.handle_transport_event(
                            &host,
                            TransportEvent::ElectionSessionEnrolled {
                                connection_id: peer_hex.clone(),
                            },
                        ));
                    }
                }
                Some(effects)
            }
        }) else {
            let _ = session.close().await;
            return;
        };
        let _ = session_slot.set(Arc::clone(&session));
        ready.notify_waiters();
        self.spawn_session_watcher(session_id, peer_hex.clone(), session, events_rx);

        if !follow_up_effects.is_empty()
            && let Err(err) = self.execute_effects(follow_up_effects).await
        {
            self.emit_error(&err);
        }
        self.close_crossed_port_session(&peer_hex).await;
    }

    async fn open_session_for_outbound(
        &self,
        connection: Box<dyn Connection>,
    ) -> Result<
        Option<(
            u64,
            Arc<Session>,
            Arc<AsyncMutex<()>>,
            mpsc::UnboundedReceiver<SessionEvent>,
            Arc<Notify>,
            Arc<OnceLock<Arc<Session>>>,
        )>,
        String,
    > {
        self.open_session(connection, false).await
    }

    async fn cleanup_failed_outbound_session(&self, session_id: u64, session: &Arc<Session>) {
        let _ = session.close().await;
        let mut state = self.lock_state();
        state.all_sessions.remove(&session_id);
        state.election_sessions.delete(session_id);
    }

    fn register_outbound_session(
        &self,
        session_id: u64,
        session: Arc<Session>,
        peer_hex: String,
        machine_local: bool,
        approved: bool,
    ) {
        let mut state = self.lock_state();
        state.all_sessions.insert(
            session_id,
            SessionRecord {
                session,
                peer_id: peer_hex,
                policy: None,
                machine_local,
                approved,
                shares_state: false,
                refused: false,
            },
        );
    }

    /// Effects owed to a peer as soon as a mesh session to it is usable: this node's state, its peer list and any queued room requests. A pair holds one session, so both ends must do this, whichever of them dialled.
    fn peer_connected_effects(state: &mut CoreState, peer_hex: &str) -> Vec<MeshEffect> {
        let host = state.host.clone();
        let started_at = agent_comms_types::format_iso_timestamp_ms(host.now_ms() as i64);
        state.node.handle_transport_event(
            &host,
            TransportEvent::PeerConnected {
                connection_id: peer_hex.to_owned(),
                info: PeerInfo {
                    id: peer_hex.to_owned(),
                    port: 0.0,
                    started_at,
                    host: None,
                },
            },
        )
    }

    fn spawn_session_watcher(
        &self,
        session_id: u64,
        peer_hex: String,
        session: Arc<Session>,
        mut events_rx: mpsc::UnboundedReceiver<SessionEvent>,
    ) {
        let me = self.clone();
        tokio::spawn(async move {
            me.announce_relay_to(session_id, &session).await;
            let mut reported_presence: Option<AgentStatus> = None;
            while let Some(ev) = events_rx.recv().await {
                match ev {
                    SessionEvent::DirectoryChanged { .. } => {
                        let dir = session.directory().await;
                        let mut presence_update = None;
                        {
                            let mut state = me.lock_state();
                            for entry in &dir {
                                let entry_hex = hex_encode_lower(entry.device.as_bytes());
                                let gossip_entry = peer_advert_to_gossip_entry(entry);
                                if entry_hex == peer_hex
                                    && let Some(status) = find_presence_advert(
                                        &peer_hex,
                                        &[(peer_hex.clone(), gossip_entry.advert.clone())],
                                    )
                                    && Some(status) != reported_presence
                                {
                                    reported_presence = Some(status);
                                    presence_update = Some(status);
                                }
                                let _ = state.node.merge_local_gossip_advert(gossip_entry);
                            }
                        }
                        // The peer may have announced a relay this node is waiting for.
                        me.reconsider_hub();
                        if let Some(status) = presence_update {
                            let fx = {
                                let mut state = me.lock_state();
                                let host = state.host.clone();
                                state.node.handle_transport_event(
                                    &host,
                                    TransportEvent::PresenceAdvert {
                                        connection_id: peer_hex.clone(),
                                        status,
                                    },
                                )
                            };
                            if let Err(err) = me.execute_effects(fx).await {
                                me.emit_error(&err);
                            }
                        }
                    }
                    SessionEvent::CoordinatorClaimed { frame } => {
                        let fx = {
                            let mut state = me.lock_state();
                            if !state.election_sessions.is_enrolled(session_id) {
                                continue;
                            }
                            let host = state.host.clone();
                            state.node.handle_transport_event(
                                &host,
                                TransportEvent::CoordinatorClaim {
                                    connection_id: peer_hex.clone(),
                                    frame,
                                },
                            )
                        };
                        if let Err(err) = me.execute_effects(fx).await {
                            me.emit_error(&err);
                        }
                    }
                    SessionEvent::RevocationAnnounced { entries } => {
                        let mut verified_claims = Vec::new();
                        for entry in entries {
                            match me.record_revocation_entry(&entry).await {
                                Ok(()) => {
                                    if let Ok(claims) = entry.decode_claims() {
                                        verified_claims.push(claims);
                                    }
                                }
                                Err(err) => {
                                    me.emit_error(&format!("verify revocation entry: {err}"));
                                }
                            }
                        }
                        let mut fx = Vec::new();
                        {
                            let mut state = me.lock_state();
                            let host = state.host.clone();
                            for claims in verified_claims {
                                fx.extend(state.node.handle_transport_event(
                                    &host,
                                    TransportEvent::RevocationAnnounce {
                                        token_id: claims.token_id,
                                        issuer: claims.issuer.as_bytes().to_vec(),
                                        revoked_at: claims.revoked_at,
                                    },
                                ));
                            }
                        }
                        if !fx.is_empty()
                            && let Err(err) = me.execute_effects(fx).await
                        {
                            me.emit_error(&err);
                        }
                    }
                    SessionEvent::Disconnected { .. } => break,
                    SessionEvent::HandshakeNegotiated { .. }
                    | SessionEvent::HandshakeRejected { .. }
                    | SessionEvent::HandshakeUnanswered
                    | SessionEvent::AdvertsRefused { .. }
                    | SessionEvent::Data { .. }
                    | SessionEvent::RelayedData { .. }
                    | SessionEvent::DirectPathOpened { .. }
                    | SessionEvent::DirectPathClosed { .. }
                    | SessionEvent::ChannelLost { .. }
                    | SessionEvent::Bulk { .. } => {}
                }
            }

            let (fx, draining_notify) = {
                let mut state = me.lock_state();
                let notify = state.draining_sessions.remove(&session_id);
                state.all_sessions.remove(&session_id);
                // A session takes part in the election before the peer has answered its introduction, and is tracked only after.
                let was_enrolled = state.election_sessions.is_enrolled(session_id);
                state.election_sessions.delete(session_id);
                state.election_sending_guards.remove(&session_id);
                let other = state.other_session_to(&peer_hex, session_id);
                if state.coordinator_session_id == Some(session_id) {
                    state.coordinator_session_id = other.as_ref().map(|(id, _)| *id);
                }
                if matches!(state.data_dials.get(&peer_hex), Some(DialState::Session(id)) if *id == session_id)
                {
                    state.data_dials.remove(&peer_hex);
                }
                if state.port_session_id == Some(session_id) {
                    state.port_session_id = None;
                }
                let was_tracked = state
                    .peer_sessions
                    .get(&peer_hex)
                    .is_some_and(|(sid, _)| *sid == session_id);
                // The peer is still there while another session to it is.
                let peer_left = was_tracked && other.is_none();
                let never_arrived = was_enrolled && !was_tracked && other.is_none();
                if was_tracked {
                    match other {
                        Some(other) => state.peer_sessions.insert(peer_hex.clone(), other),
                        None => state.peer_sessions.remove(&peer_hex),
                    };
                }
                if !state
                    .all_sessions
                    .values()
                    .any(|record| record.peer_id == peer_hex)
                {
                    state.dial_for_state.remove(&peer_hex);
                }
                let pending = state
                    .pending_connections
                    .remove_if_session(&peer_hex, session_id);
                if let Some(entry) = pending {
                    let _ = entry.reply_tx.send((
                        ManageOutcome::Error(ManageError {
                            code: "disconnected".to_owned(),
                            message: None,
                        }),
                        false,
                    ));
                    let _ = state.node.clear_pending_connection_on_disconnect(&peer_hex);
                }

                let shut_down = state.node.is_shut_down();
                let fx = if peer_left && !shut_down {
                    let host = state.host.clone();
                    state.node.handle_transport_event(
                        &host,
                        TransportEvent::PeerDisconnected {
                            connection_id: peer_hex.clone(),
                        },
                    )
                } else if never_arrived && !shut_down {
                    let host = state.host.clone();
                    state.node.handle_transport_event(
                        &host,
                        TransportEvent::ElectionSessionLost {
                            connection_id: peer_hex.clone(),
                        },
                    )
                } else {
                    Vec::new()
                };
                (fx, notify)
            };

            if let Some(notify) = draining_notify {
                notify.notify_waiters();
            }
            if !fx.is_empty()
                && let Err(err) = me.execute_effects(fx).await
            {
                me.emit_error(&err);
            }
        });
    }

    async fn start_coordinator_listener(
        &self,
        host: &str,
        port: u16,
    ) -> Result<(), (bool, String)> {
        let addr = format_host_port(host, port);
        let guard = retry_bind_on_addr_in_use(|| {
            let me = self.clone();
            let addr = addr.clone();
            async move { me.listen_with_accept(&addr, DEFAULT_LISTENER_ACCEPT).await }
        })
        .await?;

        let bound_port = listener_port(&*guard);
        let shut_down = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                true
            } else {
                let id = mint_listener_id();
                state.listeners.insert(
                    id,
                    TrackedListener {
                        guard,
                        policy: ListenerPolicy::Full,
                        host: host.to_owned(),
                        port: bound_port,
                        is_default: true,
                    },
                );
                state.coordinator_session_id = None;
                state.coordinator_device_hex = None;
                false
            }
        };
        if shut_down {
            tokio::task::yield_now().await;
            return Err((
                false,
                "becomeCoordinator: the transport has shut down".to_owned(),
            ));
        }
        Ok(())
    }

    /// Introduces this node to the port holder over a session they already share. The holder answers with the peers it knows and tells them about this one: the previous holder may have left before two of the survivors had heard of each other.
    async fn introduce_over(&self, session: &Session) {
        let data_port = self.lock_state().data_port;
        let Ok(cmd) = build_frame_command(&MeshMessage::Introduce {
            peer_id: self.inner.peer_id.clone(),
            data_port: f64::from(data_port),
        }) else {
            return;
        };
        let deadline = Duration::from_millis(ROOM_REQUEST_TIMEOUT_MS as u64);
        let _ = session
            .send_manage_request(cmd, frame_scope(), None, Some(deadline))
            .await;
    }

    /// Leaves a pair with one session when a data dial, by either side, crossed this node's dial of the well-known port. Only the side that dialled the port closes one, and only that session, so the two sides never close one each.
    async fn close_crossed_port_session(&self, peer_hex: &str) {
        let (crossed, kept) = {
            let mut state = self.lock_state();
            let Some(port_session_id) = state.port_session_id else {
                return;
            };
            if state.dial_for_state.contains(peer_hex) {
                return;
            }
            let Some(crossed) = state
                .all_sessions
                .get(&port_session_id)
                .filter(|record| record.peer_id == peer_hex)
                .map(|record| Arc::clone(&record.session))
            else {
                return;
            };
            let Some((kept_id, kept)) = state.other_session_to(peer_hex, port_session_id) else {
                return;
            };
            state.port_session_id = None;
            if state.coordinator_session_id == Some(port_session_id) {
                state.coordinator_session_id = Some(kept_id);
            }
            if let Some(tracked) = state.peer_sessions.get_mut(peer_hex)
                && tracked.0 == port_session_id
            {
                *tracked = (kept_id, Arc::clone(&kept));
            }
            (crossed, kept)
        };
        let _ = crossed.close().await;
        // What the holder was sending over the closed session may be lost, the list of peers with it.
        self.introduce_over(&kept).await;
    }

    async fn try_connect_to_coordinator(
        &self,
        host: &str,
        port: u16,
        peer_id: String,
        data_port: u16,
    ) -> bool {
        let addr = format_host_port(host, port);
        let Ok(connection) = self.inner.wire_transport.connect(&addr).await else {
            return false;
        };
        let Some(coord_dev) = connection.peer_device_id() else {
            let mut conn = connection;
            let _ = conn.close().await;
            return false;
        };
        let coord_hex = hex_encode_lower(coord_dev.as_bytes());
        // After a handover the new holder is a peer this node already shares a session with, and a pair holds one: that session is then the one to the port holder.
        let shared = {
            let mut state = self.lock_state();
            let shared = state
                .all_sessions
                .iter()
                .find(|(_, record)| record.shares_state && record.peer_id == coord_hex)
                .map(|(id, record)| (*id, Arc::clone(&record.session)));
            if let Some((id, _)) = &shared {
                state.coordinator_session_id = Some(*id);
                state.coordinator_device_hex = Some(coord_hex.clone());
            }
            shared
        };
        if let Some((_, session)) = shared {
            let mut conn = connection;
            let _ = conn.close().await;
            self.introduce_over(&session).await;
            return true;
        }
        let Ok(Some((session_id, session, _gate, events_rx, ready, session_slot))) =
            self.open_session_for_outbound(connection).await
        else {
            return false;
        };

        let machine_local = is_loopback_address(host);
        let registered = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                false
            } else {
                state.coordinator_session_id = Some(session_id);
                state.coordinator_device_hex = Some(coord_hex.clone());
                state.all_sessions.insert(
                    session_id,
                    SessionRecord {
                        session: Arc::clone(&session),
                        peer_id: coord_hex.clone(),
                        policy: None,
                        machine_local,
                        approved: true,
                        shares_state: true,
                        refused: false,
                    },
                );
                if machine_local {
                    state.election_sessions.enrol(session_id, &coord_hex);
                }
                true
            }
        };
        if !registered {
            let _ = session.close().await;
            return false;
        }

        let _ = session_slot.set(Arc::clone(&session));
        ready.notify_waiters();
        self.spawn_session_watcher(
            session_id,
            coord_hex.clone(),
            Arc::clone(&session),
            events_rx,
        );

        let Ok(cmd) = build_frame_command(&MeshMessage::Introduce {
            peer_id,
            data_port: f64::from(data_port),
        }) else {
            let _ = session.close().await;
            let mut state = self.lock_state();
            if state.coordinator_session_id == Some(session_id) {
                state.coordinator_session_id = None;
            }
            if state.coordinator_session_id.is_none()
                && state.coordinator_device_hex.as_deref() == Some(coord_hex.as_str())
            {
                state.coordinator_device_hex = None;
            }
            return false;
        };

        let deadline = Duration::from_millis(ROOM_REQUEST_TIMEOUT_MS as u64);
        let intro_res = session
            .send_manage_request(cmd, frame_scope(), None, Some(deadline))
            .await;
        let Ok(ManageOutcome::Ok(admitted)) = intro_res else {
            let _ = session.close().await;
            let mut state = self.lock_state();
            if state.coordinator_session_id == Some(session_id) {
                state.coordinator_session_id = None;
            }
            if state.coordinator_session_id.is_none()
                && state.coordinator_device_hex.as_deref() == Some(coord_hex.as_str())
            {
                state.coordinator_device_hex = None;
            }
            return false;
        };
        let keeps_peer = admitted.extra.get(&KEEPS_PEER_KEY.to_owned()).is_some();

        let Some(enrolled_effects) = ({
            let mut state = self.lock_state();
            if state.node.is_shut_down() || !state.all_sessions.contains_key(&session_id) {
                if state.coordinator_session_id.is_none()
                    && state.coordinator_device_hex.as_deref() == Some(coord_hex.as_str())
                {
                    state.coordinator_device_hex = None;
                }
                None
            } else {
                if keeps_peer {
                    state.port_session_id = Some(session_id);
                }
                state
                    .peer_sessions
                    .entry(coord_hex.clone())
                    .or_insert((session_id, Arc::clone(&session)));
                let mut effects = Self::peer_connected_effects(&mut state, &coord_hex);
                if machine_local {
                    let host_ref = state.host.clone();
                    effects.extend(state.node.handle_transport_event(
                        &host_ref,
                        TransportEvent::ElectionSessionEnrolled {
                            connection_id: coord_hex.clone(),
                        },
                    ));
                }
                Some(effects)
            }
        }) else {
            let _ = session.close().await;
            return false;
        };

        if !enrolled_effects.is_empty()
            && let Err(err) = self.execute_effects(enrolled_effects).await
        {
            self.emit_error(&err);
        }
        self.close_crossed_port_session(&coord_hex).await;
        true
    }

    async fn execute_connect_to_peer(&self, peer: PeerInfo) {
        {
            let mut state = self.lock_state();
            // A session already open to the peer that shares state (the one to the port holder, or one it opened to our data server) carries everything a dialled one would, unless the peer only shares its state with whoever dials it.
            if state.node.is_shut_down()
                || state.data_dials.contains_key(&peer.id)
                || (!state.dial_for_state.contains(&peer.id)
                    && state
                        .all_sessions
                        .values()
                        .any(|record| record.shares_state && record.peer_id == peer.id))
            {
                return;
            }
            state
                .data_dials
                .insert(peer.id.clone(), DialState::InFlight);
        }

        // Always this machine, whatever address the peer is listed at: whoever answers is admitted
        // with nobody asked, any session in the mesh can name a peer, and a data server listens on
        // loopback only.
        let port = peer.port as u16;
        let addr = format_host_port(COORDINATOR_HOST, port);

        // Only this side of the pair dials, so a dial that fails once has no second attempt from the other end.
        let conn_res = retry_dial(|| self.inner.wire_transport.connect(&addr)).await;
        let connection = match conn_res {
            Ok(c) => c,
            Err(err) => {
                if !self.lock_state().node.is_shut_down() {
                    self.emit_error(&format!("connectToPeer({}, port {}): {err}", peer.id, port));
                }
                self.finish_failed_data_dial(&peer).await;
                return;
            }
        };

        let Some(actual_dev) = connection.peer_device_id() else {
            self.emit_error(&format!(
                "connectToPeer: peer at port {port} presented no device id, expected {}",
                peer.id
            ));
            let mut c = connection;
            let _ = c.close().await;
            self.finish_failed_data_dial(&peer).await;
            return;
        };
        let actual_hex = hex_encode_lower(actual_dev.as_bytes());
        if actual_hex != peer.id {
            self.emit_error(&format!(
                "connectToPeer: peer at port {port} authenticated as {actual_hex}, expected {}",
                peer.id
            ));
            let mut c = connection;
            let _ = c.close().await;
            self.finish_failed_data_dial(&peer).await;
            return;
        }

        let Ok(Some((session_id, session, _gate, events_rx, ready, session_slot))) =
            self.open_session_for_outbound(connection).await
        else {
            let mut state = self.lock_state();
            state.data_dials.remove(&peer.id);
            return;
        };

        let Some(follow_up) = ({
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                state.data_dials.remove(&peer.id);
                None
            } else {
                state
                    .data_dials
                    .insert(peer.id.clone(), DialState::Session(session_id));
                state.all_sessions.insert(
                    session_id,
                    SessionRecord {
                        session: Arc::clone(&session),
                        peer_id: actual_hex.clone(),
                        policy: None,
                        machine_local: true,
                        approved: true,
                        shares_state: true,
                        refused: false,
                    },
                );
                state
                    .peer_sessions
                    .insert(actual_hex.clone(), (session_id, Arc::clone(&session)));
                let mut effects = Self::peer_connected_effects(&mut state, &actual_hex);
                state.election_sessions.enrol(session_id, &actual_hex);
                let host_ref = state.host.clone();
                effects.extend(state.node.handle_transport_event(
                    &host_ref,
                    TransportEvent::ElectionSessionEnrolled {
                        connection_id: actual_hex.clone(),
                    },
                ));
                Some(effects)
            }
        }) else {
            let _ = session.close().await;
            return;
        };
        let _ = session_slot.set(Arc::clone(&session));
        ready.notify_waiters();
        self.spawn_session_watcher(session_id, actual_hex.clone(), session, events_rx);

        if !follow_up.is_empty()
            && let Err(err) = self.execute_effects(follow_up).await
        {
            self.emit_error(&err);
        }
        self.close_crossed_port_session(&actual_hex).await;
    }

    async fn finish_failed_data_dial(&self, peer: &PeerInfo) {
        let fx = {
            let mut state = self.lock_state();
            state.data_dials.remove(&peer.id);
            if state.peer_sessions.contains_key(&peer.id) || state.node.is_shut_down() {
                Vec::new()
            } else {
                let host = state.host.clone();
                state.node.handle_transport_event(
                    &host,
                    TransportEvent::PeerUnreachable { peer: peer.clone() },
                )
            }
        };
        if !fx.is_empty()
            && let Err(err) = self.execute_effects(fx).await
        {
            self.emit_error(&err);
        }
    }

    fn spawn_election_send_loops(&self, session_ids: Vec<u64>, initial: CoordinatorFrame) {
        for sid in session_ids {
            let me = self.clone();
            let mut current = initial.clone();
            tokio::spawn(async move {
                loop {
                    let session = {
                        let state = me.lock_state();
                        state.all_sessions.get(&sid).map(|r| Arc::clone(&r.session))
                    };
                    let Some(session) = session else {
                        let mut state = me.lock_state();
                        state.election_sending_guards.remove(&sid);
                        break;
                    };
                    if let Err(err) = session.send_coordinator_claim(current).await {
                        me.emit_error(&format!("sendCoordinatorClaim: {err}"));
                    }
                    let next = {
                        let mut state = me.lock_state();
                        state.election_sessions.finish_send(sid)
                    };
                    match next {
                        Some(frame) => current = frame,
                        None => break,
                    }
                }
            });
        }
    }

    /// Mints this device's account and machine proofs, which peers that trust the account or the
    /// machine need before they admit it. Returns when, in Unix milliseconds, or `None` if it failed
    /// and is to be retried.
    async fn mint_group_proofs(&self) -> Option<u64> {
        let now = SystemClock.now_unix_ms();
        let Some(keys) = &self.inner.config.group_keys else {
            return Some(now); // a node that was given no account or machine
        };
        let host = self.lock_state().host.clone();
        let minted = async {
            let device = device_id_from_hex(self.peer_id()).ok_or("peer id is not a device id")?;
            let GroupKeys([user, machine]) = keys.as_ref();
            let principal = mint_membership_proof(user, &SystemClock, &host, device).await;
            let machine = mint_membership_proof(machine, &SystemClock, &host, device).await;
            Ok::<_, String>((
                principal.map_err(|e| e.to_string())?,
                machine.map_err(|e| e.to_string())?,
            ))
        }
        .await;
        match minted {
            Ok((principal, machine)) => {
                self.set_membership_proofs(Some(principal), Some(machine));
                Some(now)
            }
            Err(err) => {
                self.emit_error(&err);
                None
            }
        }
    }

    fn start_gossip_timer_if_enabled(&self) {
        if !self.inner.config.enable_gossip_interval {
            return;
        }
        let interval_ms = self.inner.config.presence_readvertise_interval_ms.max(1);
        let me = self.clone();
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            let mut proofs_minted_at = me.mint_group_proofs().await;
            loop {
                ticker.tick().await;
                if me.lock_state().node.is_shut_down() {
                    break;
                }
                if group_proofs_due(proofs_minted_at, SystemClock.now_unix_ms()) {
                    proofs_minted_at = me.mint_group_proofs().await;
                }
                me.readvertise(false).await;
            }
        });
        let mut state = self.lock_state();
        if let Some(prev) = state.gossip_timer.replace(handle.abort_handle()) {
            prev.abort();
        }
    }

    /// Keeps this node in the machine's mesh for as long as it runs: see
    /// [`MeshNode::rejoin_coordinator`].
    fn start_rejoin_timer(&self) {
        let me = self.clone();
        let interval = Duration::from_millis(self.inner.config.coordinator_rejoin_interval_ms);
        let handle = tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let effects = {
                    let mut state = me.lock_state();
                    if state.node.is_shut_down() {
                        break;
                    }
                    let has_connection = state.coordinator_session_id.is_some();
                    state.node.rejoin_coordinator(has_connection)
                };
                if let Err(err) = me.execute_effects(effects).await {
                    me.emit_error(&err);
                }
            }
        });
        let mut state = self.lock_state();
        if state.node.is_shut_down() {
            handle.abort();
        } else {
            state.rejoin_timer = Some(handle.abort_handle());
        }
    }

    pub(super) fn execute_effects<'a>(
        &'a self,
        effects: Vec<MeshEffect>,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            for effect in effects {
                match effect {
                    MeshEffect::StartDataServer => {
                        let addr = format_host_port(COORDINATOR_HOST, 0);
                        let guard = self.listen_with_accept(&addr, DATA_SERVER_ACCEPT).await?;
                        let port = listener_port(&*guard);
                        let follow_up = {
                            let mut state = self.lock_state();
                            state.data_listener = Some(guard);
                            state.data_port = port;
                            state.node.on_data_server_started(port)
                        };
                        self.execute_effects(follow_up).await?;
                    }
                    MeshEffect::JoinHub { url } => {
                        self.join_hub(&url);
                    }
                    MeshEffect::ReconsiderHub => {
                        self.reconsider_hub();
                    }
                    MeshEffect::SetRelayEligible(eligible) => {
                        self.set_relay_eligible(eligible);
                    }
                    MeshEffect::ConnectToCoordinator {
                        host,
                        port,
                        peer_id,
                        data_port,
                    } => {
                        let connected = self
                            .try_connect_to_coordinator(&host, port, peer_id, data_port)
                            .await;
                        let follow_up = {
                            let mut state = self.lock_state();
                            if state.node.is_shut_down() {
                                Vec::new()
                            } else {
                                state.node.on_connect_to_coordinator_result(connected)
                            }
                        };
                        self.execute_effects(follow_up).await?;
                    }
                    MeshEffect::BecomeCoordinator { port } => {
                        let bind_res = self
                            .start_coordinator_listener(COORDINATOR_HOST, port)
                            .await;
                        let follow_up = {
                            let mut state = self.lock_state();
                            match &bind_res {
                                Ok(()) => state.node.on_become_coordinator_result(Ok(()))?,
                                // A handover and a rejoin can bind at once: the port the loser
                                // finds in use is then this node's own.
                                Err((true, _)) if state.listeners.default_listener_id.is_some() => {
                                    state.node.on_become_coordinator_result(Ok(()))?
                                }
                                Err((is_in_use, msg)) => {
                                    let code = is_in_use.then_some("EADDRINUSE");
                                    state
                                        .node
                                        .on_become_coordinator_result(Err((code, msg.as_str())))?
                                }
                            }
                        };
                        self.execute_effects(follow_up).await?;
                    }
                    MeshEffect::StartFirstContact { port } => {
                        self.start_first_contact(port).await;
                    }
                    MeshEffect::StopFirstContact => {
                        let fc = self.lock_state().first_contact.take();
                        if let Some(mut fc) = fc {
                            fc.stop().await;
                        }
                    }
                    MeshEffect::StopDiscovery => {
                        self.inner.discovery.stop().await;
                    }
                    MeshEffect::FlushPendingRoomRequests { device_hex } => {
                        let me = self.clone();
                        let is_shut_down = self.lock_state().node.is_shut_down();
                        if is_shut_down {
                            me.flush_pending_room_requests(&device_hex).await;
                        } else {
                            let guard = InflightOutboundGuard::new(&self.inner);
                            tokio::spawn(async move {
                                let _guard = guard;
                                me.flush_pending_room_requests(&device_hex).await;
                            });
                        }
                    }
                    MeshEffect::SendRoomRequest {
                        member_id,
                        room_path,
                        token,
                        payload,
                    } => match directed_payload_to_params(payload) {
                        Ok(params) => {
                            let cose = cose_sign1_from_token_data(&token);
                            let me = self.clone();
                            let is_shut_down = self.lock_state().node.is_shut_down();
                            if is_shut_down {
                                let _ = me
                                    .send_room_request_to_member(
                                        &member_id, &room_path, cose, params,
                                    )
                                    .await;
                            } else {
                                let guard = InflightOutboundGuard::new(&self.inner);
                                tokio::spawn(async move {
                                    let _guard = guard;
                                    let _ = me
                                        .send_room_request_to_member(
                                            &member_id, &room_path, cose, params,
                                        )
                                        .await;
                                });
                            }
                        }
                        Err(err) => {
                            self.emit_error(&format!("encode directed room request: {err}"));
                        }
                    },
                    MeshEffect::UnrefListeners
                    | MeshEffect::StopMembershipProofs
                    | MeshEffect::StopLedgerRevocations
                    | MeshEffect::RecordRevocation { .. }
                    | MeshEffect::RespondManageRequest { .. }
                    | MeshEffect::PromoteSession { .. } => {}
                    MeshEffect::BeginCloseListeners => {
                        let guards = {
                            let mut state = self.lock_state();
                            let mut all = Vec::new();
                            if let Some(dl) = state.data_listener.take() {
                                all.push(dl);
                            }
                            all.extend(state.listeners.take_all());
                            state.data_port = 0;
                            all
                        };
                        drop(guards);
                        self.inner.relay.stop().await;
                        tokio::task::yield_now().await;
                        tokio::task::yield_now().await;
                    }
                    MeshEffect::CloseAllSessions => {
                        let (draining, to_close) = {
                            let mut state = self.lock_state();
                            let mut draining = Vec::new();
                            let mut to_close = Vec::new();
                            let all_sessions = std::mem::take(&mut state.all_sessions);
                            for (sid, rec) in all_sessions {
                                if let Some(notify) = state.draining_sessions.get(&sid) {
                                    draining.push((Arc::clone(notify), rec.session));
                                } else {
                                    to_close.push(rec.session);
                                }
                            }
                            state.peer_sessions.clear();
                            state.election_sessions.clear();
                            state.coordinator_session_id = None;
                            state.coordinator_device_hex = None;
                            (draining, to_close)
                        };
                        let mut closes = tokio::task::JoinSet::new();
                        for session in to_close {
                            closes.spawn(async move {
                                let _ = session.close().await;
                            });
                        }
                        for (notify, session) in draining {
                            closes.spawn(async move {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(DRAIN_CLOSE_TIMEOUT_MS),
                                    notify.notified(),
                                )
                                .await;
                                let _ = session.close().await;
                            });
                        }
                        // A session closes only once a send that is waiting on it has ended, which takes as long as its peer does not read.
                        finish_or_leave(closes, SESSIONS_CLOSE_WAIT).await;
                    }
                    MeshEffect::AwaitCloseListeners => {
                        tokio::task::yield_now().await;
                    }
                    MeshEffect::ConnectToPeer { peer, .. } => {
                        if !self.lock_state().node.is_shut_down() {
                            let me = self.clone();
                            tokio::spawn(async move {
                                me.execute_connect_to_peer(peer).await;
                            });
                        }
                    }
                    MeshEffect::SendMeshMessage { peer_id, message } => {
                        let shut_down = self.lock_state().node.is_shut_down();
                        let me = self.clone();
                        if shut_down {
                            me.send_mesh_message(&peer_id, &message).await;
                        } else {
                            let guard = InflightOutboundGuard::new(&self.inner);
                            tokio::spawn(async move {
                                let _guard = guard;
                                me.send_mesh_message(&peer_id, &message).await;
                            });
                        }
                    }
                    MeshEffect::BroadcastMeshMessage {
                        message,
                        await_after_transport_shutdown,
                    } => {
                        let me = self.clone();
                        if await_after_transport_shutdown {
                            // By then the farewell is on its way to every peer that still reads, and only answers are missing.
                            let _ = tokio::time::timeout(
                                FAREWELL_WAIT,
                                me.broadcast_mesh_message(&message),
                            )
                            .await;
                        } else {
                            let guard = InflightOutboundGuard::new(&self.inner);
                            tokio::spawn(async move {
                                let _guard = guard;
                                me.broadcast_mesh_message(&message).await;
                            });
                        }
                    }
                    MeshEffect::AcceptPendingConnection {
                        connection_id,
                        peer_id,
                        ..
                    } => {
                        let enrolled_fx = {
                            let mut state = self.lock_state();
                            state.pending_connections.cancel_timeout(&connection_id);
                            let Some(pending) = state.pending_connections.remove(&connection_id)
                            else {
                                continue;
                            };
                            let sid = pending.session_id;
                            let sess = Arc::clone(&pending.session);
                            if let Some(rec) = state.all_sessions.get_mut(&sid) {
                                rec.approved = true;
                            }
                            state
                                .peer_sessions
                                .insert(peer_id.clone(), (sid, Arc::clone(&sess)));
                            let outcome = ManageOutcome::Ok(ManageOk {
                                extra: CanonicalMap::new(),
                            });
                            let _ = pending.reply_tx.send((outcome, false));
                            if pending.machine_local {
                                state.election_sessions.enrol(sid, &peer_id);
                                let host = state.host.clone();
                                state.node.handle_transport_event(
                                    &host,
                                    TransportEvent::ElectionSessionEnrolled {
                                        connection_id: peer_id,
                                    },
                                )
                            } else {
                                Vec::new()
                            }
                        };
                        if !enrolled_fx.is_empty() {
                            self.execute_effects(enrolled_fx).await?;
                        }
                    }
                    MeshEffect::RejectPendingConnection {
                        connection_id,
                        code,
                        reason,
                    } => {
                        let mut state = self.lock_state();
                        state.pending_connections.cancel_timeout(&connection_id);
                        if let Some(pending) = state.pending_connections.remove(&connection_id) {
                            let sid = pending.session_id;
                            if let Some(rec) = state.all_sessions.get_mut(&sid) {
                                rec.refused = true;
                            }
                            state.draining_sessions.insert(sid, Arc::new(Notify::new()));
                            let message = if code == "shutting_down" {
                                None
                            } else {
                                Some(reason)
                            };
                            let _ = pending
                                .reply_tx
                                .send((ManageOutcome::Error(ManageError { code, message }), true));
                        }
                    }
                    MeshEffect::CloseSession { connection_id } => {
                        let session_to_close = {
                            let mut state = self.lock_state();
                            if let Some((sid, _)) = state.peer_sessions.get(&connection_id).cloned()
                            {
                                if state.draining_sessions.contains_key(&sid) {
                                    None
                                } else {
                                    state.peer_sessions.remove(&connection_id).map(|(_, s)| s)
                                }
                            } else {
                                None
                            }
                        };
                        if let Some(sess) = session_to_close {
                            let _ = sess.close().await;
                        }
                    }
                    MeshEffect::SchedulePendingConnectionTimeout {
                        connection_id,
                        timeout_ms,
                    } => {
                        let me = self.clone();
                        let conn_for_task = connection_id.clone();
                        let handle = tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
                            let fx = {
                                let mut state = me.lock_state();
                                if state.node.is_shut_down() {
                                    Vec::new()
                                } else {
                                    state.node.expire_pending_connection(&conn_for_task)
                                }
                            };
                            if !fx.is_empty()
                                && let Err(err) = me.execute_effects(fx).await
                            {
                                me.emit_error(&err);
                            }
                        });
                        self.lock_state()
                            .pending_connections
                            .set_timeout_abort(&connection_id, handle.abort_handle());
                    }
                    MeshEffect::CancelPendingConnectionTimeout { connection_id } => {
                        self.lock_state()
                            .pending_connections
                            .cancel_timeout(&connection_id);
                    }
                    MeshEffect::BroadcastCoordinatorClaim(frame) => {
                        let start_ids = {
                            let mut state = self.lock_state();
                            state.election_sessions.begin_broadcast(&frame)
                        };
                        self.spawn_election_send_loops(start_ids, frame);
                    }
                    MeshEffect::SendCoordinatorClaim { peer_id, frame } => {
                        let start_ids = {
                            let mut state = self.lock_state();
                            state.election_sessions.begin_send_to(&peer_id, &frame)
                        };
                        self.spawn_election_send_loops(start_ids, frame);
                    }
                    MeshEffect::ScheduleClaimWaitTimer {
                        generation,
                        wait_ms,
                    } => {
                        let me = self.clone();
                        let handle = tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                            let fx = {
                                let mut state = me.lock_state();
                                if state.node.is_shut_down() {
                                    Vec::new()
                                } else {
                                    state.node.on_claim_wait_timer(generation)
                                }
                            };
                            if !fx.is_empty()
                                && let Err(err) = me.execute_effects(fx).await
                            {
                                me.emit_error(&err);
                            }
                        });
                        let mut state = self.lock_state();
                        if let Some((_, prev)) = state
                            .claim_wait_timer
                            .replace((generation, handle.abort_handle()))
                        {
                            prev.abort();
                        }
                    }
                    MeshEffect::CancelClaimWaitTimer => {
                        if let Some((_, prev)) = self.lock_state().claim_wait_timer.take() {
                            prev.abort();
                        }
                    }
                    MeshEffect::SchedulePendingClaimTimer {
                        pending_id,
                        wait_ms,
                    } => {
                        let me = self.clone();
                        let handle = tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                            let mut state = me.lock_state();
                            state.pending_claim_timers.remove(&pending_id);
                            if !state.node.is_shut_down() {
                                state.node.on_pending_claim_timer(pending_id);
                            }
                        });
                        let mut state = self.lock_state();
                        if let Some(prev) = state
                            .pending_claim_timers
                            .insert(pending_id, handle.abort_handle())
                        {
                            prev.abort();
                        }
                    }
                    MeshEffect::CancelPendingClaimTimer { pending_id } => {
                        if let Some(prev) =
                            self.lock_state().pending_claim_timers.remove(&pending_id)
                        {
                            prev.abort();
                        }
                    }
                    MeshEffect::StartStaleAgentProbe { interval_ms } => {
                        let me = self.clone();
                        let period = Duration::from_millis(interval_ms.max(1));
                        let handle = tokio::spawn(async move {
                            let mut ticker = tokio::time::interval(period);
                            ticker.tick().await;
                            loop {
                                ticker.tick().await;
                                let fx = {
                                    let mut state = me.lock_state();
                                    if state.node.is_shut_down() {
                                        break;
                                    }
                                    let host = state.host.clone();
                                    state.node.on_stale_agent_probe(&host)
                                };
                                if !fx.is_empty()
                                    && let Err(err) = me.execute_effects(fx).await
                                {
                                    me.emit_error(&err);
                                }
                            }
                        });
                        let mut state = self.lock_state();
                        if let Some(prev) = state.stale_probe_timer.replace(handle.abort_handle()) {
                            prev.abort();
                        }
                    }
                    MeshEffect::StopStaleAgentProbe => {
                        if let Some(prev) = self.lock_state().stale_probe_timer.take() {
                            prev.abort();
                        }
                    }
                    MeshEffect::ScheduleMarkReadTimer { timer_id, .. } => {
                        let me = self.clone();
                        let handle = tokio::spawn(async move {
                            tokio::task::yield_now().await;
                            let fx = {
                                let mut state = me.lock_state();
                                state.mark_read_timers.remove(&timer_id);
                                if state.node.is_shut_down() {
                                    Vec::new()
                                } else {
                                    let host = state.host.clone();
                                    state.node.on_mark_read_timer_fired(&host, timer_id)
                                }
                            };
                            if !fx.is_empty()
                                && let Err(err) = me.execute_effects(fx).await
                            {
                                me.emit_error(&err);
                            }
                        });
                        let mut state = self.lock_state();
                        if let Some(prev) = state
                            .mark_read_timers
                            .insert(timer_id, handle.abort_handle())
                        {
                            prev.abort();
                        }
                    }
                    MeshEffect::CancelMarkReadTimers(ids) => {
                        let mut state = self.lock_state();
                        for id in ids {
                            if let Some(prev) = state.mark_read_timers.remove(&id) {
                                prev.abort();
                            }
                        }
                    }
                    MeshEffect::DeliverLocally { agent_id, event } => {
                        self.emit_delivery(&agent_id, &event);
                    }
                    MeshEffect::ObserveDelivery { agent_id, event } => {
                        self.emit_observed_delivery(&agent_id, &event);
                    }
                    MeshEffect::NotifyPatch(patch) => {
                        self.emit_patch(&patch);
                    }
                    MeshEffect::CoordinatorRoleChanged(is_holder) => {
                        self.emit_coordinator_role_changed(is_holder);
                    }
                    MeshEffect::ReportError(msg) => {
                        self.emit_error(&msg);
                    }
                }
            }
            Ok(())
        })
    }
}

struct SessionRequestHandler {
    node: NativeMeshNode,
    session_id: u64,
    session_slot: Arc<OnceLock<Arc<Session>>>,
    ready: Arc<Notify>,
    request_gate: Arc<AsyncMutex<()>>,
}

#[async_trait::async_trait]
impl ManageRequestHandler for SessionRequestHandler {
    async fn handle(&self, request: IncomingManageRequest) -> ManageOutcome {
        let _gate = self.request_gate.lock().await;
        let session = loop {
            let notified = self.ready.notified();
            if let Some(s) = self.session_slot.get() {
                break Arc::clone(s);
            }
            notified.await;
        };

        let cmd_json = manage_command_to_json(&request.command);
        let registered_verbs: Vec<String> = self
            .node
            .inner
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .room_verb_handlers
            .keys()
            .cloned()
            .collect();

        let (peer_id, policy, machine_local, approved, refused, shut_down, timeout_ms) = {
            let state = self.node.lock_state();
            let Some(rec) = state.all_sessions.get(&self.session_id) else {
                return ManageOutcome::Error(ManageError {
                    code: "shutting_down".to_owned(),
                    message: None,
                });
            };
            (
                rec.peer_id.clone(),
                rec.policy,
                rec.machine_local,
                rec.approved,
                rec.refused,
                state.node.is_shut_down(),
                state.node.options.pending_connection_timeout_ms,
            )
        };

        if refused {
            session.close_after_response(request.request_id);
            return ManageOutcome::Error(ManageError {
                code: "not_approved".to_owned(),
                message: None,
            });
        }

        let decision = decide_quarantined_frame(shut_down, approved, &cmd_json, timeout_ms)
            .on_session(machine_local);
        match decision {
            QuarantineDecision::Stop => {
                // An approved session stays open: this node still has its farewell and coordinator handover to send over it, and `CloseAllSessions` closes it after those.
                if !approved {
                    session.close_after_response(request.request_id);
                }
                ManageOutcome::Error(ManageError {
                    code: "shutting_down".to_owned(),
                    message: None,
                })
            }
            QuarantineDecision::RespondOkAndContinue => ManageOutcome::Ok(ManageOk {
                extra: CanonicalMap::new(),
            }),
            QuarantineDecision::RefuseNotApprovedAndClose => {
                {
                    let mut state = self.node.lock_state();
                    if let Some(rec) = state.all_sessions.get_mut(&self.session_id) {
                        rec.refused = true;
                    }
                    state
                        .draining_sessions
                        .insert(self.session_id, Arc::new(Notify::new()));
                }
                session.close_after_response(request.request_id);
                ManageOutcome::Error(ManageError {
                    code: "not_approved".to_owned(),
                    message: None,
                })
            }
            QuarantineDecision::PromoteAndIntroduce { data_port } => {
                let fx = {
                    let mut state = self.node.lock_state();
                    if let Some(rec) = state.all_sessions.get_mut(&self.session_id) {
                        rec.approved = true;
                        rec.shares_state = true;
                    }
                    state
                        .peer_sessions
                        .insert(peer_id.clone(), (self.session_id, Arc::clone(&session)));
                    let mut out = Vec::new();
                    let host = state.host.clone();
                    if machine_local {
                        state.election_sessions.enrol(self.session_id, &peer_id);
                        out.extend(state.node.handle_transport_event(
                            &host,
                            TransportEvent::ElectionSessionEnrolled {
                                connection_id: peer_id.clone(),
                            },
                        ));
                    }
                    out.extend(NativeMeshNode::peer_connected_effects(&mut state, &peer_id));
                    out.extend(state.node.handle_transport_event(
                        &host,
                        TransportEvent::Introduction {
                            connection_id: peer_id.clone(),
                            peer_id: peer_id.clone(),
                            data_port,
                        },
                    ));
                    out
                };
                if let Err(err) = self.node.execute_effects(fx).await {
                    self.node.emit_error(&err);
                }
                let mut extra = CanonicalMap::new();
                let _ = extra.insert(KEEPS_PEER_KEY.to_owned(), CborValue::Bool(true));
                ManageOutcome::Ok(ManageOk { extra })
            }
            QuarantineDecision::HoldForApproval {
                data_port,
                name,
                fingerprint,
                timeout_ms: hold_timeout_ms,
            } => {
                let (reply_tx, reply_rx) = oneshot::channel::<(ManageOutcome, bool)>();
                let fx = {
                    let mut state = self.node.lock_state();
                    let replaced = state.pending_connections.insert(
                        peer_id.clone(),
                        PendingConnectionEntry {
                            session_id: self.session_id,
                            session: Arc::clone(&session),
                            machine_local,
                            reply_tx,
                            timeout_abort: None,
                        },
                    );
                    if let Some(old) = replaced {
                        if let Some(abort) = old.timeout_abort {
                            abort.abort();
                        }
                        let _ = old.reply_tx.send((
                            ManageOutcome::Error(ManageError {
                                code: "rejected".to_owned(),
                                message: Some("replaced by newer connection request".to_owned()),
                            }),
                            true,
                        ));
                    }
                    let host = state.host.clone();
                    let mut out = vec![MeshEffect::SchedulePendingConnectionTimeout {
                        connection_id: peer_id.clone(),
                        timeout_ms: hold_timeout_ms,
                    }];
                    out.extend(state.node.handle_transport_event(
                        &host,
                        TransportEvent::ConnectionRequest {
                            connection_id: peer_id.clone(),
                            request:
                                agent_comms_core::connection_approval::InboundConnectionRequest {
                                    peer_id: peer_id.clone(),
                                    data_port,
                                    name,
                                    fingerprint,
                                },
                        },
                    ));
                    out
                };
                if let Err(err) = self.node.execute_effects(fx).await {
                    self.node.emit_error(&err);
                }
                match reply_rx.await {
                    Ok((outcome, should_close)) => {
                        if should_close {
                            self.node
                                .lock_state()
                                .draining_sessions
                                .insert(self.session_id, Arc::new(Notify::new()));
                            session.close_after_response(request.request_id);
                        }
                        outcome
                    }
                    Err(_) => {
                        session.close_after_response(request.request_id);
                        ManageOutcome::Error(ManageError {
                            code: "shutting_down".to_owned(),
                            message: None,
                        })
                    }
                }
            }
            QuarantineDecision::RouteLocalRequest => {
                let verb = cmd_json
                    .get("verb")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let params = cmd_json.get("params");
                match plan_incoming_request(false, &peer_id, verb, params, &registered_verbs) {
                    RoomRouterDecision::LegacyNoopOk => ManageOutcome::Ok(ManageOk {
                        extra: CanonicalMap::new(),
                    }),
                    RoomRouterDecision::LegacyRoute { action } => {
                        let detach_effects =
                            matches!(action, LegacyRouteAction::OnBecomeCoordinator { .. });
                        let event_opt = match action {
                            LegacyRouteAction::OnIntroduction {
                                peer_id: intro_peer,
                                data_port,
                            } => Some(TransportEvent::Introduction {
                                connection_id: peer_id.clone(),
                                peer_id: intro_peer,
                                data_port: data_port
                                    .as_ref()
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0),
                            }),
                            LegacyRouteAction::OnPeerList { peers } => {
                                let parsed: Vec<PeerInfo> = peers
                                    .and_then(|v| serde_json::from_value(v).ok())
                                    .unwrap_or_default();
                                Some(TransportEvent::PeerList { peers: parsed })
                            }
                            LegacyRouteAction::OnPeerJoined { peer } => peer
                                .and_then(|v| serde_json::from_value::<PeerInfo>(v).ok())
                                .map(|p| TransportEvent::PeerJoined { peer: p }),
                            LegacyRouteAction::OnBecomeCoordinator { peer_list } => {
                                let parsed: Vec<PeerInfo> = peer_list
                                    .and_then(|v| serde_json::from_value(v).ok())
                                    .unwrap_or_default();
                                Some(TransportEvent::BecomeCoordinator { peer_list: parsed })
                            }
                            LegacyRouteAction::IgnoreConnectRequest => None,
                            LegacyRouteAction::OnMessage { message } => {
                                Some(TransportEvent::Message {
                                    connection_id: peer_id.clone(),
                                    message,
                                })
                            }
                        };
                        let is_peer_list =
                            matches!(event_opt, Some(TransportEvent::PeerList { .. }));
                        let lists_peers = is_peer_list
                            || matches!(event_opt, Some(TransportEvent::PeerJoined { .. }));
                        if let Some(ev) = event_opt {
                            let fx = {
                                let mut state = self.node.lock_state();
                                let host = state.host.clone();
                                state.node.handle_transport_event(&host, ev)
                            };
                            if !fx.is_empty() {
                                if detach_effects {
                                    let node = self.node.clone();
                                    tokio::spawn(async move {
                                        if let Err(err) = node.execute_effects(fx).await {
                                            node.emit_error(&err);
                                        }
                                    });
                                } else if let Err(err) = self.node.execute_effects(fx).await {
                                    self.node.emit_error(&err);
                                }
                            }
                        }
                        if lists_peers {
                            self.node.dial_wanted_for_state().await;
                        }
                        let mut extra = CanonicalMap::new();
                        if is_peer_list {
                            let _ =
                                extra.insert(SHARES_STATE_KEY.to_owned(), CborValue::Bool(true));
                        }
                        ManageOutcome::Ok(ManageOk { extra })
                    }
                    RoomRouterDecision::DispatchRoomVerb { verb: inner_verb } => {
                        let handler = self
                            .node
                            .inner
                            .callbacks
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .room_verb_handlers
                            .get(&inner_verb)
                            .cloned();
                        drop(_gate);
                        match handler {
                            Some(h) => {
                                h.handle(
                                    request,
                                    SessionRequestContext {
                                        peer_id,
                                        policy,
                                        origin: RoomRequestOrigin::default(),
                                    },
                                )
                                .await
                            }
                            None => ManageOutcome::Error(ManageError {
                                code: "unsupported_verb".to_owned(),
                                message: None,
                            }),
                        }
                    }
                    RoomRouterDecision::UnsupportedVerb => ManageOutcome::Error(ManageError {
                        code: "unsupported_verb".to_owned(),
                        message: None,
                    }),
                }
            }
        }
    }
}

fn lock_state_inner(inner: &RuntimeInner) -> std::sync::MutexGuard<'_, CoreState> {
    inner
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn emit_error_inner(inner: &RuntimeInner, msg: &str) {
    let cb = inner
        .callbacks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .on_error
        .clone();
    if let Some(cb) = cb {
        cb(msg);
    }
}

fn check_is_reachable(state: &mut CoreState, device_hex: &str) -> bool {
    let host = state.host.clone();
    let now_ms = host.now_ms();
    let trust_loc = state.node.options.slot.as_ref().map(|slot| {
        agent_comms_core::gateway_trust::GatewayTrustLocation {
            dir: slot.dir.clone(),
            data_dir: slot.data_dir.clone(),
        }
    });
    let backend = trust_loc
        .as_ref()
        .map(|loc| FileGatewayTrustBackend::new(&host, loc));
    state
        .node
        .gateway_trust
        .is_reachable(
            now_ms,
            backend
                .as_ref()
                .map(|b| b as &dyn agent_comms_core::gateway_trust::GatewayTrustBackend),
            device_hex,
        )
        .unwrap_or(false)
}

fn check_is_trusted(state: &mut CoreState, device_hex: &str) -> bool {
    let host = state.host.clone();
    let now_ms = host.now_ms();
    let trust_loc = state.node.options.slot.as_ref().map(|slot| {
        agent_comms_core::gateway_trust::GatewayTrustLocation {
            dir: slot.dir.clone(),
            data_dir: slot.data_dir.clone(),
        }
    });
    let backend = trust_loc
        .as_ref()
        .map(|loc| FileGatewayTrustBackend::new(&host, loc));
    state
        .node
        .gateway_trust
        .is_trusted(
            now_ms,
            backend
                .as_ref()
                .map(|b| b as &dyn agent_comms_core::gateway_trust::GatewayTrustBackend),
            device_hex,
        )
        .unwrap_or(false)
}

pub(super) fn push_delivery_effect(fx: DeliveryEffect, out: &mut Vec<MeshEffect>) {
    match fx {
        DeliveryEffect::DeliverLocally { agent_id, event } => {
            out.push(MeshEffect::DeliverLocally { agent_id, event });
        }
        DeliveryEffect::ObserveDelivery { agent_id, event } => {
            out.push(MeshEffect::ObserveDelivery { agent_id, event });
        }
        DeliveryEffect::ScheduleMarkReadTimer {
            timer_id,
            message_id,
            read_by,
            room,
        } => out.push(MeshEffect::ScheduleMarkReadTimer {
            timer_id,
            message_id,
            read_by,
            room,
        }),
        DeliveryEffect::CancelMarkReadTimers(ids) => {
            out.push(MeshEffect::CancelMarkReadTimers(ids));
        }
        DeliveryEffect::BroadcastStateUpdate(message) => {
            out.push(MeshEffect::BroadcastMeshMessage {
                message,
                await_after_transport_shutdown: false,
            });
        }
        DeliveryEffect::NotifyPatch(patch) => {
            out.push(MeshEffect::NotifyPatch(patch));
        }
        DeliveryEffect::SendRoomRequest(req) => {
            out.push(MeshEffect::SendRoomRequest {
                member_id: req.member_id,
                room_path: req.room_path,
                token: req.token,
                payload: req.payload,
            });
        }
    }
}

async fn await_on_parent<F, T>(handle: &tokio::runtime::Handle, fut: F) -> Result<T, StoreError>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    handle.spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.await
        .map_err(|_| StoreError::InvalidRecord("mesh runtime task dropped".to_owned()))
}

fn block_on_parent_sync<F, T>(handle: &tokio::runtime::Handle, fut: F) -> Result<T, StoreError>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    handle.spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.recv()
        .map_err(|_| StoreError::InvalidRecord("mesh runtime task dropped".to_owned()))
}

struct NativeCommsStoreAdapter {
    node: NativeMeshNode,
    handle: tokio::runtime::Handle,
}

#[async_trait::async_trait(?Send)]
impl AsyncCommsStore for NativeCommsStoreAdapter {
    async fn read_identity(
        &self,
        harness: &str,
        cwd: &str,
    ) -> Result<Option<StoredIdentityRef>, StoreError> {
        Ok(self
            .node
            .read_identity(harness, cwd)
            .map(|id| StoredIdentityRef { id }))
    }

    async fn write_identity(&self, harness: &str, cwd: &str, id: &str) -> Result<(), StoreError> {
        self.node.write_identity(harness, cwd, id);
        Ok(())
    }

    async fn register_agent(
        &self,
        opts: RegisterAgentOptions,
    ) -> Result<AgentIdentity, StoreError> {
        let node = self.node.clone();
        let input = RegisterAgentInput {
            name: opts.name,
            harness: opts.harness,
            cwd: opts.cwd,
            pid: f64::from(opts.pid),
            visibility: opts.visibility,
            tags: opts.tags,
        };
        await_on_parent(
            &self.handle,
            async move { node.register_agent(&input).await },
        )
        .await?
        .map_err(StoreError::Comms)
    }

    async fn get_agent(&self, id: &str) -> Result<Option<AgentIdentity>, StoreError> {
        Ok(self.node.get_agent(id))
    }

    async fn update_agent(&self, id: &str, patch: AgentPatch) -> Result<AgentIdentity, StoreError> {
        let node = self.node.clone();
        let id = id.to_owned();
        let update_patch = AgentUpdatePatch {
            name: patch.name,
            visibility: patch.visibility,
            status: patch.status,
            tags: patch.tags,
            pid: patch.pid.map(f64::from),
        };
        await_on_parent(&self.handle, async move {
            node.update_agent(&id, &update_patch).await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn list_agents(&self, requester_id: &str) -> Result<Vec<AgentIdentity>, StoreError> {
        Ok(self.node.list_agents(requester_id))
    }

    async fn set_agent_offline(&self, id: &str) -> Result<(), StoreError> {
        let node = self.node.clone();
        let id = id.to_owned();
        await_on_parent(&self.handle, async move {
            node.set_agent_offline(&id).await;
        })
        .await?;
        Ok(())
    }

    async fn create_room(&self, opts: CreateRoomOptions) -> Result<Room, StoreError> {
        let node = self.node.clone();
        await_on_parent(&self.handle, async move {
            node.create_room(&opts.name, opts.r#type, &opts.owner, &opts.description)
                .await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn get_room(&self, id: &str) -> Result<Option<Room>, StoreError> {
        Ok(self.node.get_room(id))
    }

    async fn list_rooms(&self, requester_id: &str) -> Result<Vec<Room>, StoreError> {
        Ok(self.node.list_rooms(requester_id))
    }

    async fn join_room(&self, room_id: &str, agent_id: &str) -> Result<Room, StoreError> {
        let node = self.node.clone();
        let room_id = room_id.to_owned();
        let agent_id = agent_id.to_owned();
        await_on_parent(&self.handle, async move {
            node.join_room(&room_id, &agent_id).await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn leave_room(&self, room_id: &str, agent_id: &str) -> Result<(), StoreError> {
        let node = self.node.clone();
        let room_id = room_id.to_owned();
        let agent_id = agent_id.to_owned();
        await_on_parent(&self.handle, async move {
            node.leave_room(&room_id, &agent_id).await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn invite_to_room(
        &self,
        room_id: &str,
        target_id: &str,
        inviter_id: &str,
    ) -> Result<(), StoreError> {
        let node = self.node.clone();
        let room_id = room_id.to_owned();
        let target_id = target_id.to_owned();
        let inviter_id = inviter_id.to_owned();
        await_on_parent(&self.handle, async move {
            node.invite_to_room(&room_id, &target_id, &inviter_id).await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn decline_invite(
        &self,
        room_id: &str,
        agent_id: &str,
        reason: &str,
    ) -> Result<(), StoreError> {
        let node = self.node.clone();
        let room_id = room_id.to_owned();
        let agent_id = agent_id.to_owned();
        let reason = reason.to_owned();
        await_on_parent(&self.handle, async move {
            node.decline_invite(&room_id, &agent_id, &reason).await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn kick_from_room(
        &self,
        room_id: &str,
        target_id: &str,
        kicker_id: &str,
    ) -> Result<(), StoreError> {
        let node = self.node.clone();
        let room_id = room_id.to_owned();
        let target_id = target_id.to_owned();
        let kicker_id = kicker_id.to_owned();
        await_on_parent(&self.handle, async move {
            node.kick_from_room(&room_id, &target_id, &kicker_id).await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn destroy_room(&self, room_id: &str, agent_id: &str) -> Result<(), StoreError> {
        let node = self.node.clone();
        let room_id = room_id.to_owned();
        let agent_id = agent_id.to_owned();
        await_on_parent(&self.handle, async move {
            node.destroy_room(&room_id, &agent_id).await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn send_room_message(
        &self,
        room_id: &str,
        from: &str,
        content: &str,
        options: Option<&SendRoomMessageOptions>,
    ) -> Result<SentRoomMessage, StoreError> {
        let node = self.node.clone();
        let room_id = room_id.to_owned();
        let from = from.to_owned();
        let content = content.to_owned();
        let reply_to = options.and_then(|o| o.reply_to.clone());
        let streaming = options.and_then(|o| o.streaming_behavior);
        await_on_parent(&self.handle, async move {
            node.send_room_message_with_deliveries(
                &room_id,
                &from,
                &content,
                reply_to.as_deref(),
                streaming,
            )
            .await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn read_room_messages(
        &self,
        room_id: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, StoreError> {
        self.node
            .read_room_messages(room_id, since)
            .map_err(StoreError::Comms)
    }

    async fn send_dm(
        &self,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<SentDm, StoreError> {
        let node = self.node.clone();
        let from = from.to_owned();
        let to = to.to_owned();
        let content = content.to_owned();
        await_on_parent(&self.handle, async move {
            node.send_dm_with_delivery(&from, &to, &content, streaming_behavior)
                .await
        })
        .await?
        .map_err(StoreError::Comms)
    }

    async fn deliver(&self, agent_id: &str, event: &DeliveryEvent) -> Result<(), StoreError> {
        let node = self.node.clone();
        let agent_id = agent_id.to_owned();
        let event = event.clone();
        await_on_parent(&self.handle, async move {
            node.deliver(&agent_id, event).await;
        })
        .await?;
        Ok(())
    }

    async fn drain_delivery(&self, agent_id: &str) -> Result<Vec<DeliveryEvent>, StoreError> {
        let node = self.node.clone();
        let agent_id = agent_id.to_owned();
        await_on_parent(
            &self.handle,
            async move { node.drain_delivery(&agent_id).await },
        )
        .await
    }

    async fn init(&self) -> Result<(), StoreError> {
        let node = self.node.clone();
        await_on_parent(&self.handle, async move { node.init().await })
            .await?
            .map_err(StoreError::InvalidRecord)
    }
}

struct NativeToolNamingAdapter {
    node: NativeMeshNode,
}

fn petnames_error_to_store(err: agent_comms_core::petnames::PetnamesError) -> StoreError {
    match err {
        agent_comms_core::petnames::PetnamesError::Comms(e) => StoreError::Comms(e),
        agent_comms_core::petnames::PetnamesError::Host(e) => StoreError::Host(e),
        agent_comms_core::petnames::PetnamesError::Other(msg) => StoreError::InvalidRecord(msg),
    }
}

#[async_trait::async_trait(?Send)]
impl ToolNaming for NativeToolNamingAdapter {
    fn set_petname(&self, device: &str, name: &str) -> Result<String, StoreError> {
        let mut state = self.node.lock_state();
        let host = state.host.clone();
        state
            .node
            .set_petname(&host, device, name)
            .map_err(petnames_error_to_store)
    }

    fn clear_petname(&self, device: &str) -> Result<bool, StoreError> {
        let mut state = self.node.lock_state();
        let host = state.host.clone();
        state
            .node
            .clear_petname(&host, device)
            .map_err(petnames_error_to_store)
    }

    fn list_petnames(&self) -> Vec<(String, String)> {
        let state = self.node.lock_state();
        state.node.list_petnames(&state.host).unwrap_or_default()
    }

    async fn set_machine_name(&self, _name: Option<&str>) -> Result<Option<String>, StoreError> {
        Err(StoreError::InvalidRecord(
            "machine naming is not configured on this runtime handle".to_owned(),
        ))
    }

    async fn set_principal_name(&self, _name: Option<&str>) -> Result<Option<String>, StoreError> {
        Err(StoreError::InvalidRecord(
            "principal naming is not configured on this runtime handle".to_owned(),
        ))
    }

    async fn namer(&self, requester_id: &str) -> Result<Box<dyn ToolNamer>, StoreError> {
        let state = self.node.lock_state();
        let host = state.host.clone();
        let mut petnames = OrderedMap::default();
        for (dev, label) in state.node.list_petnames(&host).unwrap_or_default() {
            petnames.set(dev.to_ascii_lowercase(), label);
        }
        let agent_names: Vec<(String, String)> = state
            .node
            .list_agents(&host, requester_id)
            .into_iter()
            .map(|a| (a.id.to_ascii_lowercase(), a.name))
            .collect();
        let self_names = merge_self_names(&[], &agent_names);
        Ok(Box::new(ResolvedNamer::new(petnames, self_names)))
    }
}

struct NativeMeshFeaturesAdapter {
    node: NativeMeshNode,
    handle: tokio::runtime::Handle,
}

#[async_trait::async_trait(?Send)]
impl MeshOnlyFeatures for NativeMeshFeaturesAdapter {
    async fn add_listener(
        &self,
        host: &str,
        port: f64,
        policy: &str,
    ) -> Option<Result<String, StoreError>> {
        let parsed_policy = match agent_comms_core::mesh_node::parse_listener_policy(policy) {
            Ok(p) => p,
            Err(err) => return Some(Err(StoreError::Comms(err))),
        };
        let port_u16 = if port.is_finite() && (0.0..=f64::from(u16::MAX)).contains(&port) {
            port as u16
        } else {
            return Some(Err(StoreError::Comms(CommsError::new(
                format!("Invalid port: {port}"),
                "INVALID_POLICY",
            ))));
        };
        let node = self.node.clone();
        let host = host.to_owned();
        match await_on_parent(&self.handle, async move {
            node.add_listener(&host, port_u16, parsed_policy).await
        })
        .await
        {
            Ok(Ok(id)) => Some(Ok(id)),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }

    async fn remove_listener(&self, id: &str) -> Option<Result<(), StoreError>> {
        let node = self.node.clone();
        let id = id.to_owned();
        match await_on_parent(&self.handle, async move { node.remove_listener(&id).await }).await {
            Ok(Ok(())) => Some(Ok(())),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }

    fn list_listeners(&self) -> Option<Vec<ListenerInfoInput>> {
        Some(
            self.node
                .list_listeners()
                .iter()
                .map(ListenerInfoInput::from)
                .collect(),
        )
    }

    async fn accept_connection(&self, connection_id: &str) -> Option<Result<(), StoreError>> {
        let node = self.node.clone();
        let connection_id = connection_id.to_owned();
        match await_on_parent(&self.handle, async move {
            node.accept_connection(&connection_id).await
        })
        .await
        {
            Ok(Ok(())) => Some(Ok(())),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }

    async fn reject_connection(
        &self,
        connection_id: &str,
        reason: &str,
    ) -> Option<Result<(), StoreError>> {
        let node = self.node.clone();
        let connection_id = connection_id.to_owned();
        let reason = reason.to_owned();
        match await_on_parent(&self.handle, async move {
            node.reject_connection(&connection_id, &reason).await
        })
        .await
        {
            Ok(Ok(())) => Some(Ok(())),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }

    fn list_pending_connections(&self) -> Option<Vec<PendingConnectionInput>> {
        Some(
            self.node
                .list_pending_connections()
                .into_iter()
                .map(|item| PendingConnectionInput {
                    connection_id: item.connection_id,
                    peer_id: item.peer_id,
                    data_port: item.data_port,
                    name: item.name,
                    fingerprint: item.fingerprint,
                })
                .collect(),
        )
    }

    fn list_pending_room_joins(&self) -> Option<Vec<PendingRoomJoinInput>> {
        Some(
            self.node
                .lock_state()
                .node
                .list_pending_room_joins()
                .into_iter()
                .map(|item| PendingRoomJoinInput {
                    room_path: item.room_path,
                    requester_id: item.requester_id,
                })
                .collect(),
        )
    }

    fn accept_room_join(
        &self,
        room_path: &str,
        requester_id: &str,
    ) -> Option<Result<(), StoreError>> {
        Some(
            self.node
                .accept_room_join(room_path, requester_id)
                .map_err(StoreError::Comms),
        )
    }

    fn reject_room_join(
        &self,
        room_path: &str,
        requester_id: &str,
        reason: Option<&str>,
    ) -> Option<Result<(), StoreError>> {
        Some(
            self.node
                .reject_room_join(room_path, requester_id, reason)
                .map_err(StoreError::Comms),
        )
    }

    async fn connect_to_remote(&self, host: &str, port: f64) -> Option<Result<(), StoreError>> {
        let port_u16 = if port.is_finite() && (1.0..=f64::from(u16::MAX)).contains(&port) {
            port as u16
        } else {
            return Some(Err(StoreError::InvalidRecord(format!(
                "Invalid port: {port}"
            ))));
        };
        let node = self.node.clone();
        let host = host.to_owned();
        match await_on_parent(&self.handle, async move {
            node.connect_to_remote(&host, port_u16, "", "").await
        })
        .await
        {
            Ok(Ok(())) => Some(Ok(())),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }

    async fn set_visibility(
        &self,
        level: MeshVisibility,
        adapter: Option<&str>,
    ) -> Option<Result<(), StoreError>> {
        let node = self.node.clone();
        let adapter = adapter.map(str::to_owned);
        match await_on_parent(&self.handle, async move {
            node.set_visibility(level, adapter.as_deref()).await
        })
        .await
        {
            Ok(Ok(())) => Some(Ok(())),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }

    fn get_visibility(&self) -> Option<MeshVisibility> {
        Some(self.node.get_visibility(None))
    }

    fn add_trusted_gateway(&self, device_hex: &str) -> Option<()> {
        let node = self.node.clone();
        let hex = device_hex.to_owned();
        let _ = block_on_parent_sync(&self.handle, async move {
            let _ = node.add_trusted_gateway(&hex).await;
        });
        Some(())
    }

    fn remove_trusted_gateway(&self, device_hex: &str) -> Option<()> {
        let node = self.node.clone();
        let hex = device_hex.to_owned();
        let _ = block_on_parent_sync(&self.handle, async move {
            let _ = node.remove_trusted_gateway(&hex).await;
        });
        Some(())
    }

    fn list_trusted_gateways(&self) -> Option<Vec<String>> {
        let mut state = self.node.lock_state();
        let host = state.host.clone();
        Some(state.node.list_trusted_gateways(&host).unwrap_or_default())
    }

    fn add_trusted_gateway_principal(&self, device_hex: &str) -> Option<()> {
        let node = self.node.clone();
        let hex = device_hex.to_owned();
        let _ = block_on_parent_sync(&self.handle, async move {
            let _ = node.add_trusted_gateway_principal(&hex).await;
        });
        Some(())
    }

    fn remove_trusted_gateway_principal(&self, device_hex: &str) -> Option<()> {
        let node = self.node.clone();
        let hex = device_hex.to_owned();
        let _ = block_on_parent_sync(&self.handle, async move {
            let effects = {
                let mut state = node.lock_state();
                let host = state.host.clone();
                state
                    .node
                    .remove_trusted_gateway_principal(&host, &hex)
                    .unwrap_or_default()
            };
            let _ = node.execute_effects(effects).await;
        });
        Some(())
    }

    fn list_trusted_gateway_principals(&self) -> Option<Vec<String>> {
        let mut state = self.node.lock_state();
        let host = state.host.clone();
        Some(
            state
                .node
                .list_trusted_gateway_principals(&host)
                .unwrap_or_default(),
        )
    }

    fn add_trusted_gateway_machine(&self, device_hex: &str) -> Option<()> {
        let node = self.node.clone();
        let hex = device_hex.to_owned();
        let _ = block_on_parent_sync(&self.handle, async move {
            let _ = node.add_trusted_gateway_machine(&hex).await;
        });
        Some(())
    }

    fn remove_trusted_gateway_machine(&self, device_hex: &str) -> Option<()> {
        let node = self.node.clone();
        let hex = device_hex.to_owned();
        let _ = block_on_parent_sync(&self.handle, async move {
            let effects = {
                let mut state = node.lock_state();
                let host = state.host.clone();
                state
                    .node
                    .remove_trusted_gateway_machine(&host, &hex)
                    .unwrap_or_default()
            };
            let _ = node.execute_effects(effects).await;
        });
        Some(())
    }

    fn list_trusted_gateway_machines(&self) -> Option<Vec<String>> {
        let mut state = self.node.lock_state();
        let host = state.host.clone();
        Some(
            state
                .node
                .list_trusted_gateway_machines(&host)
                .unwrap_or_default(),
        )
    }

    fn list_verified_members(&self) -> Option<Vec<VerifiedMember>> {
        let mut state = self.node.lock_state();
        let host = state.host.clone();
        Some(state.node.list_verified_members(&host).unwrap_or_default())
    }

    fn get_user_principal_id(&self) -> Option<String> {
        self.node
            .lock_state()
            .node
            .get_user_principal_id()
            .map(str::to_owned)
    }

    fn get_machine_id(&self) -> Option<String> {
        self.node
            .lock_state()
            .node
            .get_machine_id()
            .map(str::to_owned)
    }

    fn get_cc_peer_version(&self) -> Option<String> {
        self.node.inner.config.cc_peer_version.clone()
    }

    async fn query_version(&self, device_id: &str) -> Option<Result<String, String>> {
        let node = self.node.clone();
        let device_id = device_id.to_owned();
        let Ok(outcome) =
            await_on_parent(
                &self.handle,
                async move { node.query_version(&device_id).await },
            )
            .await
        else {
            return Some(Err("query_version task dropped".to_owned()));
        };
        match outcome {
            ManageOutcome::Ok(ok) => {
                let key = "version".to_owned();
                let version = ok
                    .extra
                    .get(&key)
                    .and_then(|v| match v {
                        wire_mesh_kernel::wire::value::CborValue::Text(s) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "unknown".to_owned());
                Some(Ok(version))
            }
            ManageOutcome::Error(err) => Some(Err(err.message.unwrap_or(err.code))),
        }
    }

    fn list_lan_web_uis(&self) -> Option<Vec<LanWebUiEntry>> {
        Some(self.node.list_lan_web_uis())
    }

    fn mesh_graph(&self) -> Option<Result<MeshGraph, StoreError>> {
        Some(self.node.mesh_graph().map_err(StoreError::Comms))
    }

    async fn mesh_trace(
        &self,
        target: &str,
        timeout_ms: Option<f64>,
    ) -> Option<Result<MeshTraceResultInput, StoreError>> {
        let timeout_u64 = timeout_ms.and_then(|v| {
            if v.is_finite() && v >= 0.0 {
                Some(v as u64)
            } else {
                None
            }
        });
        let node = self.node.clone();
        let target = target.to_owned();
        match await_on_parent(&self.handle, async move {
            node.mesh_trace(&target, timeout_u64).await
        })
        .await
        {
            Ok(Ok(val)) => match serde_json::from_value::<MeshTraceResultInput>(val) {
                Ok(parsed) => Some(Ok(parsed)),
                Err(err) => Some(Err(StoreError::InvalidRecord(err.to_string()))),
            },
            Ok(Err(err)) => Some(Err(StoreError::Comms(err))),
            Err(e) => Some(Err(e)),
        }
    }

    async fn generate_connection_code(
        &self,
        ttl_ms: Option<f64>,
        private_key: Option<&str>,
        passphrase: Option<&str>,
    ) -> Option<Result<agent_comms_types::ConnectionCode, StoreError>> {
        let ttl_u64 = match ttl_ms {
            None => None,
            Some(v) if v.is_finite() && v >= 0.0 => Some(v as u64),
            Some(_) => {
                return Some(Err(StoreError::InvalidRecord(
                    "ttlMs must be a non-negative finite number".to_owned(),
                )));
            }
        };
        let node = self.node.clone();
        let priv_key = private_key.map(str::to_owned);
        let pass = passphrase.map(str::to_owned);
        match await_on_parent(&self.handle, async move {
            node.generate_connection_code(ttl_u64, priv_key.as_deref(), pass.as_deref())
                .await
        })
        .await
        {
            Ok(Ok(code)) => Some(Ok(code)),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }

    fn has_redeem_connection_code(&self) -> bool {
        true
    }

    async fn redeem_connection_code(
        &self,
        candidate: &agent_comms_types::ConnectionCode,
        public_key_armored: Option<&str>,
        expected_fingerprint: Option<&str>,
    ) -> Option<Result<agent_comms_core::connection_code::RedeemConnectionCodeResult, StoreError>>
    {
        let node = self.node.clone();
        let candidate = candidate.clone();
        let pub_key = public_key_armored.map(str::to_owned);
        let expected_fp = expected_fingerprint.map(str::to_owned);
        match await_on_parent(&self.handle, async move {
            node.redeem_connection_code(&candidate, pub_key.as_deref(), expected_fp.as_deref())
                .await
        })
        .await
        {
            Ok(Ok(res)) => Some(Ok(res)),
            Ok(Err(msg)) => Some(Err(StoreError::InvalidRecord(msg))),
            Err(e) => Some(Err(e)),
        }
    }
}

struct NativeToolHost {
    node: NativeMeshNode,
    handle: tokio::runtime::Handle,
}

#[async_trait::async_trait(?Send)]
impl ToolHost for NativeToolHost {
    fn own_package_version(&self) -> String {
        self.node.inner.config.agent_comms_version.clone()
    }

    fn wire_mesh_core_version(&self) -> String {
        "0.0.0".to_owned()
    }

    fn home_dir_env(&self) -> String {
        std::env::var("HOME").unwrap_or_default()
    }

    async fn fetch_pgp_public_key_by_fingerprint(
        &self,
        fingerprint: &str,
    ) -> Result<String, String> {
        let node = self.node.clone();
        let fp = fingerprint.to_owned();
        match await_on_parent(&self.handle, async move {
            node.fetch_pgp_public_key_by_fingerprint(&fp).await
        })
        .await
        {
            Ok(res) => res,
            Err(err) => Err(err.to_string()),
        }
    }
}

type AdvertExtensions = Vec<(String, CborValue)>;

/// The sessions on which sending has to begin, and the extensions of the advert for the hub, as they are compared and as they are sent.
type QueuedAdverts = (
    Vec<(u64, Arc<Session>)>,
    Option<(serde_json::Map<String, Value>, AdvertExtensions)>,
);

/// The one task that sends adverts on a session, for as long as there are any.
struct AdvertSender {
    node: NativeMeshNode,
    session_id: u64,
    finished: bool,
}

impl AdvertSender {
    /// Takes the advert to send next. Without one the session is given up in the same step, so that whoever queues the next one starts a new sender.
    fn next_advert(&mut self) -> Option<AdvertExtensions> {
        let mut state = self.node.lock_state();
        let next = state
            .next_adverts
            .get_mut(&self.session_id)
            .and_then(Option::take);
        if next.is_none() {
            state.next_adverts.remove(&self.session_id);
            self.finished = true;
        }
        next
    }
}

impl Drop for AdvertSender {
    /// Gives the session up when the sender was stopped in the middle.
    fn drop(&mut self) {
        if !self.finished {
            self.node.lock_state().next_adverts.remove(&self.session_id);
        }
    }
}

/// Waits for `tasks` no longer than `limit`, and leaves those that are not done by then running.
pub(super) async fn finish_or_leave(mut tasks: tokio::task::JoinSet<()>, limit: Duration) {
    let all_done = async { while tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(limit, all_done).await.is_err() {
        tasks.detach_all();
    }
}

#[cfg(test)]
mod advert_send_tests {
    use super::*;

    #[tokio::test]
    async fn a_send_that_is_stuck_neither_holds_up_the_others_nor_is_cut_off() {
        let release = Arc::new(Notify::new());
        let (sent, mut received) = mpsc::unbounded_channel();
        let mut sends = tokio::task::JoinSet::new();
        for number in 0..3 {
            let (release, sent) = (Arc::clone(&release), sent.clone());
            sends.spawn(async move {
                if number == 0 {
                    release.notified().await;
                }
                sent.send(number).expect("the test still listens");
            });
        }
        finish_or_leave(sends, Duration::from_millis(100)).await;
        let mut done = [received.try_recv(), received.try_recv()].map(Result::ok);
        done.sort_unstable();
        assert_eq!(done, [Some(1), Some(2)]);
        assert!(received.try_recv().is_err());
        release.notify_one();
        assert_eq!(received.recv().await, Some(0));
    }
}

#[cfg(test)]
mod relay_waits_tests {
    use agent_comms_core::identity::generate_identity;

    use super::*;

    #[test]
    fn a_node_waits_for_the_relay_as_long_as_its_coordinator_tries_to_announce_it() {
        let config = NativeMeshConfig::new(generate_identity(&StdHost::new()).expect("identity"));
        let next_poll = Duration::from_millis(config.hub_link_poll_interval_ms);
        assert!(RelayWaits::of(&config).machine_relay >= next_poll + STUCK_SEND_LIMIT);
    }
}

#[cfg(test)]
mod group_proof_refresh_tests {
    use super::*;

    #[test]
    fn proofs_are_due_after_a_failure_an_interval_or_a_clock_step() {
        let at = 10 * PROOF_REFRESH_INTERVAL_MS;
        assert!(group_proofs_due(None, at));
        assert!(!group_proofs_due(
            Some(at),
            at + PROOF_REFRESH_INTERVAL_MS - 1
        ));
        assert!(group_proofs_due(Some(at), at + PROOF_REFRESH_INTERVAL_MS));
        assert!(group_proofs_due(Some(at), at - PROOF_REFRESH_INTERVAL_MS));
    }
}

#[cfg(test)]
mod hub_admission_tests {
    use agent_comms_core::identity::generate_identity;
    use agent_comms_core::identity_store::IdentitySlot;
    use agent_comms_core::membership_proof::mint_membership_proof;
    use wire_mesh_kernel::wire::transport::PeerAdvert;
    use wire_mesh_kernel::wire::value::CanonicalMap;

    use super::*;
    use crate::mesh::cbor_json::json_to_cbor;

    #[tokio::test]
    async fn one_frame_admits_every_vouched_device_however_many_proofs_it_carries() {
        let host = StdHost::new();
        let dir = std::env::temp_dir().join(format!("ac-hub-admission-{}", std::process::id()));
        let mut config = NativeMeshConfig::new(generate_identity(&host).expect("identity"));
        config.node_options.slot = Some(IdentitySlot {
            harness: "test".to_owned(),
            cwd: "/tmp".to_owned(),
            dir: None,
            data_dir: Some(dir.display().to_string()),
            agent_session_id: None,
            stream_id: None,
        });
        let node = NativeMeshNode::new(config, NativeMeshCallbacks::default()).expect("node");
        let machine = generate_identity(&host).expect("machine");
        node.add_trusted_gateway_machine(&hex_encode_lower(&machine.device_id))
            .await
            .expect("trust the machine");
        let machine = machine.to_wire_mesh_identity().expect("machine key");

        let mut entries = Vec::new();
        for _ in 0..2 * MAX_VERIFICATIONS_PER_BATCH + 1 {
            let device = generate_identity(&host).expect("device");
            let device = device.to_wire_mesh_identity().expect("device key");
            let id = *device.device_id();
            let proof = mint_membership_proof(&machine, &SystemClock, &host, id)
                .await
                .expect("proof");
            let agent = serde_json::json!({ "membership": "not a proof", "machine": proof });
            let mut extra = CanonicalMap::new();
            let _ = extra.insert("agent/self".to_owned(), json_to_cbor(&agent).expect("cbor"));
            entries.push(DirectoryEntry {
                device: id,
                advert: PeerAdvert {
                    device: id,
                    addresses: Vec::new(),
                    snapshot_seconds: 1,
                    identity_key: device.identity_key().clone(),
                    signature: Vec::new(),
                    extra,
                },
            });
        }
        let admitted = node.admit_hub_directory_entries(entries.clone()).await;
        assert_eq!(admitted.len(), entries.len());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
