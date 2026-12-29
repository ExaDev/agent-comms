//! Sans-IO [`MeshNode`] orchestrating local mesh state, room/delivery protocols,
//! transport events, coordinator election, gossip admission, and trust (`#513`, `#542`).

pub mod effects;
mod events;
pub mod options;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use agent_comms_types::{
    AgentIdentity, AgentStatus, CODE_NOT_INVITED, CODE_ROOM_NOT_FOUND, CommsError, ConnectionCode,
    DeliveryEvent, DmMessage, MeshMessage, MeshStatePatch, OrderedMap, PeerInfo, Room, RoomMember,
    RoomMessage, RoomType, SerialisedState, StreamingBehavior, Visibility, format_iso_timestamp_ms,
};
use serde_json::Value;
use wire_mesh_kernel::domain::room_path::bytes_to_hex;

use crate::account_join::AccountInviteTable;
use crate::agent_details::AgentDetailsCache;
use crate::agent_registry::{
    AgentUpdatePatch, KnownDeviceAdvert, RegisterAgentInput, RegisterAgentPlan,
    plan_register_agent, plan_set_agent_offline, plan_update_agent,
};
use crate::capability_ask::{
    AcceptCapabilityOptions, CapabilityAskState, CapabilityDecisionPlan,
    PendingCapabilityRequestInfo,
};
use crate::connection_approval::ConnectionApprovalCore;
use crate::connection_code::{
    ConnectionCodeLedger, ConnectionCodeOpError, GenerateConnectionCodeOptions, PgpVerifyResult,
    RedeemConnectionCodeResult, RedeemStep,
};
use crate::coordinator_role::{CoordinatorClaimView, CoordinatorRoleState, HoldingTransition};
use crate::data_frame_routing::DataConnectionRegistry;
use crate::delivery_engine::{DeliveryEffect, DeliveryEngineCore, DeliveryTokenEnv};
use crate::directory_admission::DirectoryAdmissionState;
use crate::gateway_trust::{
    FileGatewayTrustBackend, GatewayTrust, GatewayTrustLocation, VerifiedMember,
};
use crate::gossip_directory::{
    KnownDevicesIndex, ReadvertiseGossipInput, ReadvertiseGossipPayloads,
    build_readvertise_gossip_payloads,
};
use crate::gossip_extensions::hosted_room_adverts;
use crate::group_proofs::{GroupAdvertFields, GroupProofsCore};
use crate::host::Host;
use crate::identity_store::{
    CapabilityTokenData, IdentitySlot, IdentityStoreError, SlotStore, TokenHolder,
    answer_room_invite_sync, delete_issued_room_grant_sync, delete_room_token_sync,
    deserialize_token, load_issued_room_grant as load_slot_issued_room_grant, load_room_tokens,
    room_token_holder, save_issued_room_grant_sync, save_room_token_sync, serialize_token,
};
use crate::lan_web_uis::{LanWebUiEntry, LanWebUis};
use crate::mesh_store_shared::COORDINATOR_HOST;
use crate::peer_lifecycle::{
    ClaimWhileAlonePlan, JoinBindErrorPlan, PeerLifecycleState, plan_claim_while_alone,
    plan_coordinator_handover, plan_join_bind_error,
};
use crate::petnames::{PetnamesError, PetnamesLocation, PetnamesStore};
use crate::receiver_set::ReceiverSetIndex;
use crate::room_discovery::{DiscoveredRoom, HostedRoomAdvert, extract_discovered_rooms};
use crate::room_lifecycle::{
    InviteToRoomPlan, JoinRoomStartPlan, LeaveRoomPlan, plan_create_room, plan_destroy_room,
    plan_invite_to_room, plan_join_room_start, plan_kick_from_room, plan_leave_room,
    plan_list_rooms, plan_request_dm_access_start, resolve_lifecycle_room_id,
};
use crate::room_messaging::{
    SendDmRoute, build_dm_message, filter_room_messages, plan_send_dm_recipient,
    plan_send_room_message,
};
use crate::room_protocol::{
    ManageErrorResponse, PendingRoomJoinEntry, PendingRoomJoinTable, PendingRoomRequestEntry,
    PendingRoomRequestQueue, plan_handle_room_join_decision,
};
use crate::room_router::RoomRouterCore;
use crate::stale_agent_checker::{PROBE_INTERVAL_MS, StaleAgentCheckerCore, StaleAgentEffect};

pub use effects::{
    AgentSelfAdvertPayload, InitStartPlan, ManageResponseOutcome, MeshEffect, QuarantineDecision,
    ShutdownStartPlan, TransportEvent, decide_quarantined_frame, transport_event_target,
};
pub use events::GossipDirectoryEntry;
pub use options::{
    DEFAULT_COORDINATOR_PORT, DEFAULT_PENDING_CONNECTION_TIMEOUT_MS, DEVICE_ID_BYTE_LENGTH,
    ListenerPolicy, MeshNodeOptions, REQUIRE_IDENTITY_ERROR, REQUIRE_TRANSPORT_ERROR,
    normalise_error_message, parse_listener_policy, require_mesh_graph_error,
    require_mesh_trace_error,
};

const MESSAGE_ID_BYTE_LENGTH: usize = 16;

/// Full sans-IO mesh node orchestrating store state, rooms, delivery, transport events,
/// coordinator election, gossip admission, gateway trust, and connection codes.
#[derive(Debug)]
pub struct MeshNode {
    pub peer_id: String,
    pub started_at: String,
    pub options: MeshNodeOptions,

    initialised: bool,
    port_join_finished: bool,
    shut_down: bool,
    transport_attached: bool,
    identity_attached: bool,
    user_principal_id: Option<String>,
    machine_id: Option<String>,

    transport_is_coordinator: bool,
    transport_has_coordinator_connection: bool,
    transport_coordinator_peer_id: Option<String>,
    transport_data_port: u16,

    trust_location: Option<GatewayTrustLocation>,
    fallback_slot: IdentitySlot,
    pub slot_store: SlotStore,

    pub delivery: DeliveryEngineCore,
    pub identity_cache: HashMap<String, String>,
    pub peer_info: OrderedMap<PeerInfo>,
    pub dm_requests_initiated_by_me: HashSet<String>,
    pub pending_room_requests: PendingRoomRequestQueue<Value>,
    pub pending_room_joins: PendingRoomJoinTable,

    pub gateway_trust: GatewayTrust,
    pub petnames: PetnamesStore,
    pub connection_codes: ConnectionCodeLedger,
    pub lan_web_uis: LanWebUis,
    pub group_proofs: GroupProofsCore,

    pub coordinator_role: CoordinatorRoleState,
    pub peer_lifecycle: PeerLifecycleState,
    pub stale_agent_checker: StaleAgentCheckerCore,
    pub connection_approval: ConnectionApprovalCore,
    pub capability_ask: CapabilityAskState,
    pub account_invites: AccountInviteTable,
    pub agent_details_cache: AgentDetailsCache,
    pub directory_admission: DirectoryAdmissionState,
    pub known_devices_index: KnownDevicesIndex,
    pub data_connections: DataConnectionRegistry,
    pub room_router: RoomRouterCore,

    pub delivery_receivers: ReceiverSetIndex,
    pub delivery_observers: ReceiverSetIndex,
    pub patch_receivers: ReceiverSetIndex,
    has_on_delivery_primary: bool,
    has_on_patch_primary: bool,

    known_device_adverts: OrderedMap<(KnownDeviceAdvert, Value)>,
    unapproved_sessions: HashSet<String>,
    election_peers: HashSet<String>,
    pending_claim_timers: HashSet<u64>,
    claim_wait_timer_gen: Option<u64>,
    state_sync_applied_count: u64,
}

impl MeshNode {
    /// Creates a new sans-IO [`MeshNode`], drawing a 32-byte random stand-in peer ID and loading
    /// persisted trust, petname, and connection-code files through `host` when a `slot` is given.
    ///
    /// # Errors
    ///
    /// Returns an error if host RNG fails or configured persistent stores cannot be loaded.
    pub fn new(host: &dyn Host, options: MeshNodeOptions) -> Result<Self, String> {
        let mut raw_peer = [0u8; DEVICE_ID_BYTE_LENGTH];
        host.fill_random(&mut raw_peer).map_err(|e| e.message)?;
        let peer_id = bytes_to_hex(&raw_peer);
        let started_at = format_iso_timestamp_ms(host.now_ms() as i64);

        let trust_location = options.slot.as_ref().map(|slot| GatewayTrustLocation {
            dir: slot.dir.clone(),
            data_dir: slot.data_dir.clone(),
        });
        let petnames_location = options.slot.as_ref().map(|slot| PetnamesLocation {
            dir: slot.dir.clone(),
            data_dir: slot.data_dir.clone(),
        });
        let gateway_trust = GatewayTrust::with_host(host, trust_location.as_ref())?;
        let petnames = PetnamesStore::new(host, petnames_location.as_ref())?;
        let connection_codes = ConnectionCodeLedger::new(host, options.slot.clone())?;
        let coordinator_claim_wait_ms = options.coordinator_claim_wait_ms;
        let fallback_slot = IdentitySlot::new("mesh-node", peer_id.clone());

        let mut slot_store = SlotStore::new();
        if options.slot.is_none() {
            let _ = slot_store.mark_ephemeral(host, &fallback_slot);
        }

        Ok(Self {
            peer_id: peer_id.clone(),
            started_at,
            options,
            initialised: false,
            port_join_finished: false,
            shut_down: false,
            transport_attached: false,
            identity_attached: false,
            user_principal_id: None,
            machine_id: None,
            transport_is_coordinator: false,
            transport_has_coordinator_connection: false,
            transport_coordinator_peer_id: None,
            transport_data_port: 0,
            trust_location,
            fallback_slot,
            slot_store,
            delivery: DeliveryEngineCore::new(peer_id),
            identity_cache: HashMap::new(),
            peer_info: OrderedMap::default(),
            dm_requests_initiated_by_me: HashSet::new(),
            pending_room_requests: PendingRoomRequestQueue::new(),
            pending_room_joins: PendingRoomJoinTable::new(),
            gateway_trust,
            petnames,
            connection_codes,
            lan_web_uis: LanWebUis::new(),
            group_proofs: GroupProofsCore::new(),
            coordinator_role: CoordinatorRoleState::new(coordinator_claim_wait_ms),
            peer_lifecycle: PeerLifecycleState::new(),
            stale_agent_checker: StaleAgentCheckerCore::new(),
            connection_approval: ConnectionApprovalCore::new(),
            capability_ask: CapabilityAskState::new(),
            account_invites: AccountInviteTable::new(),
            agent_details_cache: AgentDetailsCache::new(),
            directory_admission: DirectoryAdmissionState::new(),
            known_devices_index: KnownDevicesIndex::new(),
            data_connections: DataConnectionRegistry::new(),
            room_router: RoomRouterCore::new(),
            delivery_receivers: ReceiverSetIndex::new(),
            delivery_observers: ReceiverSetIndex::new(),
            patch_receivers: ReceiverSetIndex::new(),
            has_on_delivery_primary: false,
            has_on_patch_primary: false,
            known_device_adverts: OrderedMap::default(),
            unapproved_sessions: HashSet::new(),
            election_peers: HashSet::new(),
            pending_claim_timers: HashSet::new(),
            claim_wait_timer_gen: None,
            state_sync_applied_count: 0,
        })
    }

    /// Replaces the current peer ID (used when a bridge attaches its persisted device ID).
    pub fn set_peer_id(&mut self, peer_id: impl Into<String>) {
        let next = peer_id.into();
        self.peer_id = next.clone();
        self.delivery.peer_id = next;
    }

    /// Marks whether an underlying transport has been wired.
    pub fn set_transport_attached(&mut self, attached: bool) {
        self.transport_attached = attached;
    }

    /// Synchronises transport connection flags (useful for external transport adapters).
    pub fn sync_transport_status(
        &mut self,
        is_coordinator: bool,
        has_coordinator_connection: bool,
        coordinator_peer_id: Option<String>,
        data_port: u16,
    ) {
        self.transport_is_coordinator = is_coordinator;
        self.transport_has_coordinator_connection = has_coordinator_connection;
        self.transport_coordinator_peer_id = coordinator_peer_id;
        self.transport_data_port = data_port;
    }

    /// Marks whether an identity port has been attached, optionally recording principal/machine IDs.
    pub fn set_identity_attached(
        &mut self,
        attached: bool,
        user_principal_id: Option<String>,
        machine_id: Option<String>,
    ) {
        self.identity_attached = attached;
        if attached {
            self.user_principal_id = user_principal_id;
            self.machine_id = machine_id;
        } else {
            self.user_principal_id = None;
            self.machine_id = None;
        }
    }

    /// Ensures a transport has been attached.
    ///
    /// # Errors
    ///
    /// Returns [`REQUIRE_TRANSPORT_ERROR`] if no transport has been attached.
    pub fn require_transport(&self) -> Result<(), String> {
        if self.transport_attached {
            Ok(())
        } else {
            Err(REQUIRE_TRANSPORT_ERROR.to_owned())
        }
    }

    /// Ensures an identity has been attached.
    ///
    /// # Errors
    ///
    /// Returns [`REQUIRE_IDENTITY_ERROR`] if no identity has been attached.
    pub fn require_identity(&self) -> Result<(), String> {
        if self.identity_attached {
            Ok(())
        } else {
            Err(REQUIRE_IDENTITY_ERROR.to_owned())
        }
    }

    /// Updates primary `onDelivery` presence and refreshes [`DeliveryEngineCore::has_on_delivery`].
    pub fn set_has_on_delivery(&mut self, has_primary: bool) {
        self.has_on_delivery_primary = has_primary;
        self.refresh_delivery_observer_flags();
    }

    /// Registers an additional delivery listener token and refreshes delivery observer state.
    pub fn add_delivery_listener(&mut self) -> u64 {
        let token = self.delivery_receivers.add();
        self.refresh_delivery_observer_flags();
        token
    }

    /// Unregisters a delivery listener token and refreshes delivery observer state.
    pub fn remove_delivery_listener(&mut self, token: u64) -> bool {
        let removed = self.delivery_receivers.remove(token);
        self.refresh_delivery_observer_flags();
        removed
    }

    /// Registers a watcher of arriving events that neither consumes them nor marks them read.
    pub fn add_delivery_observer(&mut self) -> u64 {
        let token = self.delivery_observers.add();
        self.refresh_delivery_observer_flags();
        token
    }

    /// Unregisters a token from [`Self::add_delivery_observer`].
    pub fn remove_delivery_observer(&mut self, token: u64) -> bool {
        let removed = self.delivery_observers.remove(token);
        self.refresh_delivery_observer_flags();
        removed
    }

    /// Updates primary `onPatch` presence and refreshes [`DeliveryEngineCore::has_on_patch`].
    pub fn set_has_on_patch(&mut self, has_primary: bool) {
        self.has_on_patch_primary = has_primary;
        self.refresh_delivery_observer_flags();
    }

    /// Registers an additional patch listener token and refreshes patch observer state.
    pub fn add_patch_listener(&mut self) -> u64 {
        let token = self.patch_receivers.add();
        self.refresh_delivery_observer_flags();
        token
    }

    /// Unregisters a patch listener token and refreshes patch observer state.
    pub fn remove_patch_listener(&mut self, token: u64) -> bool {
        let removed = self.patch_receivers.remove(token);
        self.refresh_delivery_observer_flags();
        removed
    }

    fn refresh_delivery_observer_flags(&mut self) {
        self.delivery.has_on_delivery = self
            .delivery_receivers
            .has_any(self.has_on_delivery_primary);
        self.delivery.has_on_patch = self.patch_receivers.has_any(self.has_on_patch_primary);
        self.delivery.has_delivery_observer = self.delivery_observers.has_any(false);
    }

    #[must_use]
    pub fn is_initialised(&self) -> bool {
        self.initialised
    }

    #[must_use]
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
    }

    #[must_use]
    pub fn get_user_principal_id(&self) -> Option<&str> {
        self.user_principal_id.as_deref()
    }

    #[must_use]
    pub fn get_machine_id(&self) -> Option<&str> {
        self.machine_id.as_deref()
    }

    // -----------------------------------------------------------------------
    // Queries & Advertisements
    // -----------------------------------------------------------------------

    /// Whether the mesh has a live coordinator listener or coordinator connection.
    #[must_use]
    pub fn connected(&self) -> bool {
        self.transport_is_coordinator || self.transport_has_coordinator_connection
    }

    /// Static helper mirroring [`Self::connected`] for thin external transport adapters.
    #[must_use]
    pub const fn is_connected_flags(
        is_coordinator: bool,
        has_coordinator_connection: bool,
    ) -> bool {
        is_coordinator || has_coordinator_connection
    }

    /// Whether this machine has no coordinator that this node can reach, as while the next one is elected.
    #[must_use]
    pub fn awaits_coordinator(&self) -> bool {
        self.coordinator_role
            .incumbent_unreachable(&self.peer_id, &self.election_peers)
    }

    /// Whether a peer has told this node of a coordinator, also of one it has no session to yet.
    #[must_use]
    pub fn knows_of_coordinator(&self) -> bool {
        self.coordinator_role.knows_of_coordinator()
    }

    /// Whether this node holds the elected coordinator role.
    #[must_use]
    pub const fn holds_coordinator_role(&self) -> bool {
        self.coordinator_role.is_holder()
    }

    /// Currently accepted coordinator claim, if any.
    #[must_use]
    pub fn coordinator_claim(&self) -> Option<CoordinatorClaimView> {
        self.coordinator_role.current()
    }

    /// Self agent's current presence status, or `None` before registration.
    #[must_use]
    pub fn self_status(&self) -> Option<AgentStatus> {
        self.delivery.agents.get(&self.peer_id).map(|a| a.status)
    }

    /// Hosted public/private rooms owned by this node (`secret` rooms are always excluded).
    #[must_use]
    pub fn hosted_rooms(&self) -> Vec<HostedRoomAdvert> {
        let rooms: Vec<crate::gossip_extensions::RoomForHostedAdvert> = self
            .delivery
            .rooms
            .iter()
            .map(|(_, room)| crate::gossip_extensions::RoomForHostedAdvert {
                id: room.id.clone(),
                name: room.name.clone(),
                r#type: match room.r#type {
                    RoomType::Public => "public".to_owned(),
                    RoomType::Private => "private".to_owned(),
                    RoomType::Secret => "secret".to_owned(),
                },
                owner: room.owner.clone(),
                description: room.description.clone(),
            })
            .collect();
        hosted_room_adverts(&rooms, &self.peer_id)
    }

    /// Builds the gossip-safe `agent/self` advert when an agent is registered as `visible`.
    #[must_use]
    pub fn build_self_agent_advert(
        agent: Option<&AgentIdentity>,
        group_fields: GroupAdvertFields,
    ) -> Option<AgentSelfAdvertPayload> {
        let agent = agent?;
        if agent.visibility != Visibility::Visible {
            return None;
        }
        Some(AgentSelfAdvertPayload {
            name: agent.name.clone(),
            harness: agent.harness.clone(),
            cwd: agent.cwd.clone(),
            pid: agent.pid,
            started_at: agent.started_at.clone(),
            tags: agent.tags.clone(),
            subscribed_rooms: agent.subscribed_rooms.clone(),
            group_fields,
        })
    }

    /// This node's gossip-safe `agent/self` advert, merging current group membership proofs/claims.
    #[must_use]
    pub fn self_agent_advert(&self) -> Option<AgentSelfAdvertPayload> {
        Self::build_self_agent_advert(
            self.delivery.agents.get(&self.peer_id),
            self.group_proofs.advert_fields(),
        )
    }

    /// Computes whether a hub session is desired for given visibility and gateway trust state.
    #[must_use]
    pub const fn wants_hub_session_for(
        self_visibility: Option<Visibility>,
        has_any_trusted_gateway: bool,
    ) -> bool {
        matches!(
            self_visibility,
            Some(Visibility::Visible | Visibility::Hidden)
        ) && has_any_trusted_gateway
    }

    /// Whether this node should maintain an active session on the configured relay hub:
    /// requires a non-ghost self agent AND at least one trusted device, principal, or machine.
    pub fn wants_hub_session(&mut self, host: &dyn Host) -> bool {
        let vis = self
            .delivery
            .agents
            .get(&self.peer_id)
            .map(|a| a.visibility);
        let has_any = self.has_any_trusted_gateway(host).unwrap_or(false);
        Self::wants_hub_session_for(vis, has_any)
    }

    /// Serialises full mesh state for `state_sync` frames.
    #[must_use]
    pub fn serialise(&self) -> SerialisedState {
        SerialisedState {
            agents: OrderedMap::from(
                self.delivery
                    .agents
                    .iter()
                    .map(|(k, v)| (k.to_owned(), v.clone()))
                    .collect::<Vec<_>>(),
            ),
            rooms: self.delivery.rooms.clone(),
            messages: self.delivery.messages.clone(),
            dms: self.delivery.dms.clone(),
            delivery_queues: self.delivery.delivery_queues.clone(),
        }
    }

    /// Builds this node's own [`PeerInfo`] entry from `peer_id`, `started_at`, and `data_port`.
    #[must_use]
    pub fn self_peer_info(&self, data_port: u16) -> PeerInfo {
        PeerInfo {
            id: self.peer_id.clone(),
            port: f64::from(data_port),
            started_at: self.started_at.clone(),
            host: None,
        }
    }

    // -----------------------------------------------------------------------
    // Mesh Lifecycle (init / startup steps / shutdown)
    // -----------------------------------------------------------------------

    /// Idempotent startup gate used by the thin TypeScript adapter (`MeshStore.init`).
    ///
    /// # Errors
    ///
    /// Returns [`REQUIRE_TRANSPORT_ERROR`] if no transport has been attached.
    pub fn begin_init(&mut self) -> Result<InitStartPlan, String> {
        self.require_transport()?;
        if self.initialised {
            return Ok(InitStartPlan {
                run: false,
                hub_url: None,
            });
        }
        self.initialised = true;
        Ok(InitStartPlan {
            run: true,
            hub_url: self.options.hub_url.clone(),
        })
    }

    /// Begins idempotent startup for a full sans-IO node, returning initial transport effects.
    ///
    /// # Errors
    ///
    /// Returns [`REQUIRE_TRANSPORT_ERROR`] if no transport has been attached.
    pub fn init(&mut self) -> Result<Vec<MeshEffect>, String> {
        let plan = self.begin_init()?;
        if !plan.run {
            return Ok(Vec::new());
        }
        let mut effects = vec![MeshEffect::StartDataServer];
        if let Some(url) = plan.hub_url {
            effects.push(MeshEffect::JoinHub { url });
        }
        Ok(effects)
    }

    /// Completes data-server startup by recording self [`PeerInfo`] and dialling the coordinator port.
    pub fn on_data_server_started(&mut self, data_port: u16) -> Vec<MeshEffect> {
        self.transport_data_port = data_port;
        let info = self.self_peer_info(data_port);
        self.peer_info.set(self.peer_id.clone(), info);
        vec![self.connect_to_coordinator_effect()]
    }

    fn connect_to_coordinator_effect(&self) -> MeshEffect {
        MeshEffect::ConnectToCoordinator {
            host: COORDINATOR_HOST.to_owned(),
            port: self.options.coordinator_port,
            peer_id: self.peer_id.clone(),
            data_port: self.transport_data_port,
        }
    }

    /// Dials the well-known port again when this node neither listens on it nor has a session with
    /// whoever does, as `has_coordinator_connection` reports. A node without first contact has no
    /// other way to find a mesh it missed at startup, or one that formed around a new listener.
    pub fn rejoin_coordinator(&mut self, has_coordinator_connection: bool) -> Vec<MeshEffect> {
        self.transport_has_coordinator_connection = has_coordinator_connection;
        if !self.port_join_finished || self.shut_down || self.connected() {
            return Vec::new();
        }
        vec![self.connect_to_coordinator_effect()]
    }

    /// Handles the outcome of attempting to connect to the well-known coordinator port.
    pub fn on_connect_to_coordinator_result(&mut self, connected: bool) -> Vec<MeshEffect> {
        if connected {
            self.transport_has_coordinator_connection = true;
            return self.finish_startup_after_port_join();
        }
        vec![MeshEffect::BecomeCoordinator {
            port: self.options.coordinator_port,
        }]
    }

    /// Handles the outcome of binding the well-known coordinator port (`becomeCoordinator`).
    ///
    /// # Errors
    ///
    /// Rethrows non-`EADDRINUSE` bind errors matching `plan_join_bind_error`.
    pub fn on_become_coordinator_result(
        &mut self,
        result: Result<(), (Option<&str>, &str)>,
    ) -> Result<Vec<MeshEffect>, String> {
        let mut effects = Vec::new();
        match result {
            Ok(()) => {
                self.transport_is_coordinator = true;
                self.claim_while_alone(
                    plan_claim_while_alone(self.options.first_contact_port.is_some()),
                    &mut effects,
                )?;
            }
            Err((code, message)) => {
                self.transport_is_coordinator = false;
                match plan_join_bind_error(self.options.coordinator_port, code, message) {
                    JoinBindErrorPlan::Rethrow => return Err(message.to_owned()),
                    // The first attempt reported this and started the wait for a claim; starting it
                    // again would keep putting the claim off.
                    JoinBindErrorPlan::ReportAndClaim { .. } if self.port_join_finished => {}
                    JoinBindErrorPlan::ReportAndClaim { message: formatted } => {
                        effects.push(MeshEffect::ReportError(formatted));
                        // Something holds the port, so its mesh may yet be reached by dialling again.
                        self.claim_while_alone(ClaimWhileAlonePlan::ClaimAfterWait, &mut effects)?;
                    }
                }
            }
        }
        effects.extend(self.finish_startup_after_port_join());
        Ok(effects)
    }

    /// Runs the last startup steps once, whichever attempt to join the port came first.
    fn finish_startup_after_port_join(&mut self) -> Vec<MeshEffect> {
        if std::mem::replace(&mut self.port_join_finished, true) {
            return Vec::new();
        }
        let mut effects = vec![MeshEffect::UnrefListeners];
        if let Some(port) = self.options.first_contact_port {
            effects.push(MeshEffect::StartFirstContact { port });
        }
        effects
    }

    fn claim_while_alone(
        &mut self,
        plan: ClaimWhileAlonePlan,
        effects: &mut Vec<MeshEffect>,
    ) -> Result<(), String> {
        match plan {
            ClaimWhileAlonePlan::ClaimNow => {
                if let Some(frame) = self.coordinator_role.claim_if_vacant(&self.peer_id)? {
                    effects.push(MeshEffect::BroadcastCoordinatorClaim(frame));
                }
                self.sync_holding_transition(effects);
            }
            ClaimWhileAlonePlan::ClaimAfterWait => {
                if let Some(schedule) = self
                    .coordinator_role
                    .claim_if_vacant_after_wait(&self.peer_id)?
                {
                    self.claim_wait_timer_gen = Some(schedule.generation);
                    effects.push(MeshEffect::ScheduleClaimWaitTimer {
                        generation: schedule.generation,
                        wait_ms: schedule.wait_ms,
                    });
                }
            }
        }
        Ok(())
    }

    /// Idempotent shutdown gate used by the thin TypeScript adapter (`MeshStore.shutdown`).
    pub fn begin_shutdown(&mut self, has_self_agent: bool) -> ShutdownStartPlan {
        if self.shut_down {
            return ShutdownStartPlan {
                run: false,
                farewell_patch: None,
            };
        }
        self.shut_down = true;
        self.delivery.shut_down = true;
        let farewell_patch = if has_self_agent {
            Some(MeshStatePatch::AgentOffline {
                agent_id: self.peer_id.clone(),
            })
        } else {
            None
        };
        ShutdownStartPlan {
            run: true,
            farewell_patch,
        }
    }

    /// Executes idempotent shutdown and emits cleanup/farewell/handover/close effects in order.
    pub fn shutdown(&mut self) -> Vec<MeshEffect> {
        let has_self_agent = self.delivery.agents.get(&self.peer_id).is_some();
        let start = self.begin_shutdown(has_self_agent);
        if !start.run {
            return Vec::new();
        }

        let mut effects = vec![
            MeshEffect::StopMembershipProofs,
            MeshEffect::StopFirstContact,
            MeshEffect::StopDiscovery,
        ];

        Self::push_delivery_effects(self.delivery.shutdown(), &mut effects);

        if let Some(mut agent) = self.delivery.agents.get(&self.peer_id).cloned() {
            agent.status = AgentStatus::Offline;
            self.delivery.agents.set(self.peer_id.clone(), agent);
            effects.push(MeshEffect::BroadcastMeshMessage {
                message: MeshMessage::StateUpdate {
                    patch: MeshStatePatch::AgentOffline {
                        agent_id: self.peer_id.clone(),
                    },
                },
                await_after_transport_shutdown: true,
            });
        }

        self.stop_coordinator_role(&mut effects);

        let peers: Vec<PeerInfo> = self.peer_info.iter().map(|(_, p)| p.clone()).collect();
        if let Some(plan) =
            plan_coordinator_handover(self.transport_is_coordinator, &self.peer_id, &peers)
        {
            effects.push(MeshEffect::SendMeshMessage {
                peer_id: plan.successor_id,
                message: MeshMessage::BecomeCoordinator {
                    peer_list: plan.handoff_list,
                },
            });
        }

        effects.push(MeshEffect::BeginCloseListeners);
        effects.push(MeshEffect::StopLedgerRevocations);

        let pending = self.connection_approval.drain_all();
        for conn in pending {
            effects.push(MeshEffect::CancelPendingConnectionTimeout {
                connection_id: conn.connection_id.clone(),
            });
            effects.push(MeshEffect::RejectPendingConnection {
                connection_id: conn.connection_id,
                code: "shutting_down".to_owned(),
                reason: "shutting_down".to_owned(),
            });
        }

        self.transport_is_coordinator = false;
        self.transport_has_coordinator_connection = false;
        self.transport_coordinator_peer_id = None;
        self.unapproved_sessions.clear();
        self.election_peers.clear();
        self.data_connections = DataConnectionRegistry::new();

        effects.push(MeshEffect::CloseAllSessions);
        effects.push(MeshEffect::AwaitCloseListeners);
        effects
    }

    fn stop_coordinator_role(&mut self, effects: &mut Vec<MeshEffect>) {
        if self.claim_wait_timer_gen.take().is_some() {
            effects.push(MeshEffect::CancelClaimWaitTimer);
        }
        let stop_plan = self.coordinator_role.stop();
        for pending_id in stop_plan.cancelled_pending_ids {
            self.pending_claim_timers.remove(&pending_id);
            effects.push(MeshEffect::CancelPendingClaimTimer { pending_id });
        }
        self.sync_holding_transition(effects);
    }

    pub(crate) fn sync_holding_transition(&mut self, effects: &mut Vec<MeshEffect>) {
        match self.coordinator_role.apply_holding_transition() {
            Some(HoldingTransition::Gained) => {
                if self.stale_agent_checker.start() {
                    effects.push(MeshEffect::StartStaleAgentProbe {
                        interval_ms: PROBE_INTERVAL_MS,
                    });
                }
                effects.push(MeshEffect::SetRelayEligible(true));
                effects.push(MeshEffect::CoordinatorRoleChanged(true));
            }
            Some(HoldingTransition::Lost) => {
                if self.stale_agent_checker.stop() {
                    effects.push(MeshEffect::StopStaleAgentProbe);
                }
                effects.push(MeshEffect::SetRelayEligible(false));
                effects.push(MeshEffect::CoordinatorRoleChanged(false));
            }
            None => {}
        }
    }

    #[must_use]
    pub fn effective_slot(&self) -> &IdentitySlot {
        self.options.slot.as_ref().unwrap_or(&self.fallback_slot)
    }

    pub(crate) fn push_delivery_effects(
        delivery_effects: Vec<DeliveryEffect>,
        out: &mut Vec<MeshEffect>,
    ) {
        for fx in delivery_effects {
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
    }

    // -----------------------------------------------------------------------
    // Identity & Agent Registry
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn read_identity(&self, harness: &str, cwd: &str) -> Option<&str> {
        self.identity_cache
            .get(&crate::agent_registry::identity_cache_key(harness, cwd))
            .map(String::as_str)
    }

    pub fn write_identity(&mut self, harness: &str, cwd: &str, id: impl Into<String>) {
        self.identity_cache.insert(
            crate::agent_registry::identity_cache_key(harness, cwd),
            id.into(),
        );
    }

    /// Registers or updates the local agent bound to `(opts.harness, opts.cwd)`.
    ///
    /// # Errors
    ///
    /// Returns `INVALID_NAME` or `AGENT_NOT_FOUND` on invalid parameters or missing cached agent.
    pub fn register_agent(
        &mut self,
        host: &dyn Host,
        opts: &RegisterAgentInput,
    ) -> Result<(AgentIdentity, Vec<MeshEffect>), CommsError> {
        let cached = self
            .read_identity(&opts.harness, &opts.cwd)
            .map(str::to_owned);
        match plan_register_agent(opts, cached.as_deref(), &self.peer_id, &self.started_at)? {
            RegisterAgentPlan::Update {
                existing_id,
                validated_name,
            } => self.update_agent(
                host,
                &existing_id,
                &AgentUpdatePatch {
                    name: Some(validated_name),
                    visibility: Some(opts.visibility),
                    status: Some(AgentStatus::Active),
                    tags: Some(opts.tags.clone()),
                    pid: Some(opts.pid),
                },
            ),
            RegisterAgentPlan::Create {
                identity_key,
                agent,
                ..
            } => {
                self.delivery.agents.set(agent.id.clone(), agent.clone());
                self.identity_cache.insert(identity_key, agent.id.clone());
                let mut effects = Vec::new();
                Self::push_delivery_effects(
                    self.delivery.broadcast_patch(MeshStatePatch::AgentUpsert {
                        agent: agent.clone(),
                    }),
                    &mut effects,
                );
                effects.push(MeshEffect::ReconsiderHub);
                Ok((agent, effects))
            }
        }
    }

    /// Updates an existing agent's fields and returns room notifications / broadcast effects.
    ///
    /// # Errors
    ///
    /// Returns `AGENT_NOT_FOUND` or `INVALID_NAME`.
    pub fn update_agent(
        &mut self,
        host: &dyn Host,
        id: &str,
        patch: &AgentUpdatePatch,
    ) -> Result<(AgentIdentity, Vec<MeshEffect>), CommsError> {
        let mut plan = plan_update_agent(self.delivery.agents.get(id), id, patch)?;
        plan.updated_agent.version += 1.0;
        self.delivery.agents.set(id, plan.updated_agent.clone());

        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let now_ms = host.now_ms();
        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery.broadcast_patch(MeshStatePatch::AgentUpsert {
                agent: plan.updated_agent.clone(),
            }),
            &mut effects,
        );
        if let Some(change) = plan.name_change {
            Self::push_delivery_effects(
                self.delivery.notify_rooms_of_name_change(
                    id,
                    &change.old_name,
                    &change.new_name,
                    &env,
                ),
                &mut effects,
            );
        }
        if let Some(status) = plan.status_change {
            Self::push_delivery_effects(
                self.delivery
                    .notify_rooms_of_status(id, status, &env, now_ms),
                &mut effects,
            );
        }
        effects.push(MeshEffect::ReconsiderHub);
        Ok((plan.updated_agent, effects))
    }

    /// Looks up an agent across local records and gossip-discovered devices.
    #[must_use]
    pub fn get_agent(&self, host: &dyn Host, id: &str) -> Option<AgentIdentity> {
        let known_devices: Vec<KnownDeviceAdvert> = self
            .known_device_adverts
            .iter()
            .map(|(_, (adv, _))| adv.clone())
            .collect();
        crate::agent_registry::select_agent(
            self.delivery.agents.get(id),
            &known_devices,
            host.now_ms() as f64,
            self.options.presence_stale_after_ms,
            id,
        )
    }

    /// Lists all agents visible to `requester_id`, including gossip-discovered visible devices.
    #[must_use]
    pub fn list_agents(&self, host: &dyn Host, requester_id: &str) -> Vec<AgentIdentity> {
        let local: Vec<AgentIdentity> = self.delivery.agents.values().cloned().collect();
        let known_devices: Vec<KnownDeviceAdvert> = self
            .known_device_adverts
            .iter()
            .map(|(_, (adv, _))| adv.clone())
            .collect();
        crate::agent_registry::select_visible_agents(
            &local,
            &known_devices,
            host.now_ms() as f64,
            self.options.presence_stale_after_ms,
            requester_id,
        )
    }

    /// Marks `id` offline locally and emits notifications/patches if owned by this node.
    pub fn set_agent_offline(&mut self, host: &dyn Host, id: &str) -> Vec<MeshEffect> {
        let plan = plan_set_agent_offline(self.delivery.agents.get(id), id, &self.peer_id);
        if !plan.apply {
            return Vec::new();
        }
        let Some(mut updated) = self.delivery.agents.get(id).cloned() else {
            return Vec::new();
        };
        updated.status = AgentStatus::Offline;
        updated.version += 1.0;
        self.delivery.agents.set(id, updated);

        if !plan.broadcast {
            return Vec::new();
        }
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let now_ms = host.now_ms();
        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery
                .notify_rooms_of_status(id, AgentStatus::Offline, &env, now_ms),
            &mut effects,
        );
        Self::push_delivery_effects(
            self.delivery.broadcast_patch(MeshStatePatch::AgentOffline {
                agent_id: id.to_owned(),
            }),
            &mut effects,
        );
        effects
    }

    // -----------------------------------------------------------------------
    // Room Lifecycle, Protocol, Messaging, & Delivery
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn discovered_rooms(&self) -> Vec<DiscoveredRoom> {
        let entries: Vec<(&str, &Value)> = self
            .known_device_adverts
            .iter()
            .map(|(id, (_, raw))| (id.as_str(), raw))
            .collect();
        extract_discovered_rooms(&entries)
    }

    /// Resolves a room ID or bare room name against local + gossip-discovered rooms.
    ///
    /// # Errors
    ///
    /// Returns [`CODE_AMBIGUOUS_ROOM_NAME`] when multiple distinct candidates share the name.
    pub fn resolve_room_id(&self, room_id_or_name: &str) -> Result<String, CommsError> {
        let local_rooms: Vec<Room> = self.delivery.rooms.iter().map(|(_, r)| r.clone()).collect();
        let discovered = self.discovered_rooms();
        resolve_lifecycle_room_id(&local_rooms, &discovered, room_id_or_name)
    }

    /// Creates a new owned room locally and returns broadcast effects.
    ///
    /// # Errors
    ///
    /// Returns [`REQUIRE_IDENTITY_ERROR`] as `CommsError` if no identity is attached, or
    /// `INVALID_NAME` / `ROOM_EXISTS`.
    pub fn create_room(
        &mut self,
        host: &dyn Host,
        name: &str,
        room_type: RoomType,
        owner: &str,
        description: &str,
    ) -> Result<(Room, Vec<MeshEffect>), CommsError> {
        self.require_identity()
            .map_err(|msg| CommsError::new(msg, "NO_IDENTITY"))?;
        let existing_ids: Vec<String> = self
            .delivery
            .rooms
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        let created_at = format_iso_timestamp_ms(host.now_ms() as i64);
        let plan = plan_create_room(
            name,
            room_type,
            owner,
            description,
            &created_at,
            &existing_ids,
        )?;
        self.delivery
            .rooms
            .set(plan.room_id.clone(), plan.room.clone());
        self.delivery.messages.set(plan.room_id, Vec::new());

        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery.broadcast_patch(MeshStatePatch::RoomUpsert {
                room: plan.room.clone(),
            }),
            &mut effects,
        );
        Ok((plan.room, effects))
    }

    #[must_use]
    pub fn get_room(&self, id: &str) -> Option<Room> {
        self.delivery.rooms.get(id).cloned()
    }

    /// Lists the rooms `requester_id` can see. A room this node is only invited to does not list it as a member, also when the record of the room still does.
    #[must_use]
    pub fn list_rooms(&self, host: &dyn Host, requester_id: &str) -> Vec<Room> {
        let mut local_rooms: Vec<Room> =
            self.delivery.rooms.iter().map(|(_, r)| r.clone()).collect();
        if requester_id == self.peer_id {
            for room in &mut local_rooms {
                if room.members.iter().any(|member| member == requester_id)
                    && self.room_token_holder(host, &room.id) == Some(TokenHolder::Invited)
                {
                    room.members.retain(|member| member != requester_id);
                }
            }
        }
        let discovered = self.discovered_rooms();
        plan_list_rooms(requester_id, &local_rooms, &discovered)
    }

    /// Plans a join request (`local` vs `remote`) without mutating local state yet.
    ///
    /// # Errors
    ///
    /// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_INVITED`.
    pub fn plan_join_room(
        &self,
        room_id_or_name: &str,
        agent_id: &str,
        has_room_token: bool,
    ) -> Result<JoinRoomStartPlan, CommsError> {
        let local_rooms: Vec<Room> = self.delivery.rooms.iter().map(|(_, r)| r.clone()).collect();
        let discovered = self.discovered_rooms();
        plan_join_room_start(
            room_id_or_name,
            agent_id,
            &self.peer_id,
            &local_rooms,
            &discovered,
            has_room_token,
        )
    }

    /// Applies the local CRDT join path to a room already known on this store.
    ///
    /// # Errors
    ///
    /// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_INVITED`.
    pub fn join_room_local(
        &mut self,
        host: &dyn Host,
        room_id_or_name: &str,
        agent_id: &str,
        record_invited_leave: bool,
    ) -> Result<(Room, Vec<MeshEffect>), CommsError> {
        let room_id = self.resolve_room_id(room_id_or_name)?;
        let mut room = self.delivery.rooms.get(&room_id).cloned().ok_or_else(|| {
            CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND)
        })?;
        let already_member = room.members.iter().any(|m| m == agent_id);
        if !already_member
            && room.r#type != RoomType::Public
            && !room.invited.iter().any(|i| i == agent_id)
            && room.owner != agent_id
        {
            return Err(CommsError::new(
                format!("Not invited to room {room_id}"),
                CODE_NOT_INVITED,
            ));
        }
        room.version += 1.0;
        crate::delivery_engine::record_room_member_op(&mut room, false, true, agent_id);
        if record_invited_leave {
            crate::delivery_engine::record_room_member_op(&mut room, true, false, agent_id);
        }
        crate::delivery_engine::refresh_room_membership(&mut room);
        self.delivery.rooms.set(room_id.clone(), room.clone());

        let mut effects = Vec::new();
        if let Some(mut agent) = self.delivery.agents.get(agent_id).cloned()
            && !agent.subscribed_rooms.contains(&room_id)
        {
            agent.subscribed_rooms.push(room_id.clone());
            agent.version += 1.0;
            self.delivery.agents.set(agent_id, agent.clone());
            if agent_id == self.peer_id {
                Self::push_delivery_effects(
                    self.delivery
                        .broadcast_patch(MeshStatePatch::AgentUpsert { agent }),
                    &mut effects,
                );
            }
        }
        Self::push_delivery_effects(
            self.delivery
                .broadcast_patch(MeshStatePatch::RoomUpsert { room: room.clone() }),
            &mut effects,
        );

        let members: Vec<RoomMember> = room
            .members
            .iter()
            .filter_map(|member_id| {
                self.delivery.agents.get(member_id).map(|m| RoomMember {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    status: m.status,
                })
            })
            .collect();

        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        Self::push_delivery_effects(
            self.delivery.deliver_to_member(
                agent_id,
                &room_id,
                DeliveryEvent::RoomMembers {
                    id: None,
                    room: room_id.clone(),
                    members,
                },
                &env,
            ),
            &mut effects,
        );
        Self::push_delivery_effects(
            self.delivery.deliver_to_room(
                &room_id,
                &DeliveryEvent::MemberJoined {
                    id: None,
                    room: room_id.clone(),
                    agent: agent_id.to_owned(),
                },
                Some(agent_id),
                &env,
            ),
            &mut effects,
        );

        Ok((room, effects))
    }

    /// Inserts or updates a remote joined room received via `room.join`.
    pub fn record_remote_joined_room(&mut self, room: Room) {
        let id = room.id.clone();
        self.delivery.rooms.set(id.clone(), room);
        if self.delivery.messages.get(&id).is_none() {
            self.delivery.messages.set(id, Vec::new());
        }
    }

    /// Records an initiated outbound DM access request so reciprocal joins auto-approve.
    ///
    /// # Errors
    ///
    /// Returns `INVALID_NAME` when `counterpart` is invalid or equal to self.
    pub fn begin_request_dm_access(&mut self, counterpart: &str) -> Result<String, CommsError> {
        let dm_path = plan_request_dm_access_start(&self.peer_id, counterpart)?;
        self.dm_requests_initiated_by_me.insert(dm_path.clone());
        Ok(dm_path)
    }

    /// Plans `leaveRoom` across remote vs local execution.
    ///
    /// # Errors
    ///
    /// Returns `AMBIGUOUS_ROOM_NAME` or `ROOM_NOT_FOUND`.
    pub fn plan_leave_room(
        &self,
        room_id_or_name: &str,
        agent_id: &str,
    ) -> Result<LeaveRoomPlan, CommsError> {
        let local_rooms: Vec<Room> = self.delivery.rooms.iter().map(|(_, r)| r.clone()).collect();
        let discovered = self.discovered_rooms();
        plan_leave_room(
            room_id_or_name,
            agent_id,
            &self.peer_id,
            &local_rooms,
            &discovered,
        )
    }

    /// Executes the local CRDT leave path (and destroys empty owner-left rooms).
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND` or `NOT_OWNER`.
    pub fn leave_room_local(
        &mut self,
        host: &dyn Host,
        room_id: &str,
        agent_id: &str,
        broadcast_agent_upsert: bool,
        is_owner: bool,
    ) -> Result<Vec<MeshEffect>, CommsError> {
        let mut room = self.delivery.rooms.get(room_id).cloned().ok_or_else(|| {
            CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND)
        })?;
        room.version += 1.0;
        crate::delivery_engine::record_room_member_op(&mut room, false, false, agent_id);
        crate::delivery_engine::refresh_room_membership(&mut room);
        let empty = room.members.is_empty();
        self.delivery.rooms.set(room_id.to_owned(), room.clone());

        let mut effects = Vec::new();
        if let Some(mut agent) = self.delivery.agents.get(agent_id).cloned() {
            agent.subscribed_rooms.retain(|r| r != room_id);
            self.delivery.agents.set(agent_id, agent.clone());
            if broadcast_agent_upsert {
                Self::push_delivery_effects(
                    self.delivery
                        .broadcast_patch(MeshStatePatch::AgentUpsert { agent }),
                    &mut effects,
                );
            }
        }
        Self::push_delivery_effects(
            self.delivery
                .broadcast_patch(MeshStatePatch::RoomUpsert { room }),
            &mut effects,
        );
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        Self::push_delivery_effects(
            self.delivery.deliver_to_room(
                room_id,
                &DeliveryEvent::MemberLeft {
                    id: None,
                    room: room_id.to_owned(),
                    agent: agent_id.to_owned(),
                },
                None,
                &env,
            ),
            &mut effects,
        );
        if empty && is_owner {
            effects.extend(self.destroy_room(room_id, agent_id)?);
        }
        Ok(effects)
    }

    /// Invites `target_id` to `room_id_or_name` locally (CRDT `invited` update).
    ///
    /// # Errors
    ///
    /// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
    pub fn invite_to_room_local(
        &mut self,
        room_id_or_name: &str,
        target_id: &str,
        inviter_id: &str,
    ) -> Result<(InviteToRoomPlan, Room), CommsError> {
        let local_rooms: Vec<Room> = self.delivery.rooms.iter().map(|(_, r)| r.clone()).collect();
        let discovered = self.discovered_rooms();
        let plan = plan_invite_to_room(
            room_id_or_name,
            target_id,
            inviter_id,
            &local_rooms,
            &discovered,
        )?;
        let mut room = self
            .delivery
            .rooms
            .get(&plan.room_id)
            .cloned()
            .ok_or_else(|| {
                CommsError::new(
                    format!("Room {} not found", plan.room_id),
                    CODE_ROOM_NOT_FOUND,
                )
            })?;
        room.version += 1.0;
        if plan.record_invited_join {
            crate::delivery_engine::record_room_member_op(&mut room, true, true, target_id);
        }
        crate::delivery_engine::refresh_room_membership(&mut room);
        self.delivery.rooms.set(plan.room_id.clone(), room.clone());
        Ok((plan, room))
    }

    /// Removes `target_id` from `room_id_or_name` locally and returns notifications/patch effects.
    ///
    /// # Errors
    ///
    /// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
    pub fn kick_from_room_local(
        &mut self,
        host: &dyn Host,
        room_id_or_name: &str,
        target_id: &str,
        kicker_id: &str,
    ) -> Result<(String, Vec<MeshEffect>), CommsError> {
        let local_rooms: Vec<Room> = self.delivery.rooms.iter().map(|(_, r)| r.clone()).collect();
        let discovered = self.discovered_rooms();
        let room_id = plan_kick_from_room(room_id_or_name, kicker_id, &local_rooms, &discovered)?;
        let mut room = self.delivery.rooms.get(&room_id).cloned().ok_or_else(|| {
            CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND)
        })?;
        room.version += 1.0;
        crate::delivery_engine::record_room_member_op(&mut room, false, false, target_id);
        crate::delivery_engine::refresh_room_membership(&mut room);
        self.delivery.rooms.set(room_id.clone(), room);

        if let Some(mut target) = self.delivery.agents.get(target_id).cloned() {
            target.subscribed_rooms.retain(|r| r != &room_id);
            self.delivery.agents.set(target_id, target);
        }

        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery.deliver_to_member(
                target_id,
                &room_id,
                DeliveryEvent::MemberLeft {
                    id: None,
                    room: room_id.clone(),
                    agent: target_id.to_owned(),
                },
                &env,
            ),
            &mut effects,
        );
        Self::push_delivery_effects(
            self.delivery.deliver_to_room(
                &room_id,
                &DeliveryEvent::MemberLeft {
                    id: None,
                    room: room_id.clone(),
                    agent: target_id.to_owned(),
                },
                None,
                &env,
            ),
            &mut effects,
        );
        Ok((room_id, effects))
    }

    /// Destroys a room owned by `agent_id` and unsubscribes all local/replicated members.
    ///
    /// # Errors
    ///
    /// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
    pub fn destroy_room(
        &mut self,
        room_id_or_name: &str,
        agent_id: &str,
    ) -> Result<Vec<MeshEffect>, CommsError> {
        let local_rooms: Vec<Room> = self.delivery.rooms.iter().map(|(_, r)| r.clone()).collect();
        let discovered = self.discovered_rooms();
        let plan = plan_destroy_room(room_id_or_name, agent_id, &local_rooms, &discovered)?;
        for member_id in &plan.member_ids {
            if let Some(mut member) = self.delivery.agents.get(member_id).cloned() {
                member.subscribed_rooms.retain(|r| r != &plan.room_id);
                self.delivery.agents.set(member_id, member);
            }
        }
        let _ = self.delivery.rooms.remove(&plan.room_id);
        let _ = self.delivery.messages.remove(&plan.room_id);
        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery.broadcast_patch(MeshStatePatch::RoomDelete {
                room_id: plan.room_id,
            }),
            &mut effects,
        );
        Ok(effects)
    }

    /// Lists all held incoming `room.join` requests awaiting owner approval.
    #[must_use]
    pub fn list_pending_room_joins(&self) -> Vec<PendingRoomJoinEntry> {
        self.pending_room_joins.list()
    }

    /// Resolves a held incoming `room.join` with approval (`accept`), removing it from the table.
    ///
    /// # Errors
    ///
    /// Returns `NOT_PENDING` when no matching request is currently held open.
    pub fn accept_room_join(
        &mut self,
        room_path: &str,
        requester_id: &str,
    ) -> Result<String, CommsError> {
        let key = self
            .pending_room_joins
            .require_key(room_path, requester_id)?;
        self.pending_room_joins.remove(&key);
        Ok(key)
    }

    /// Resolves a held incoming `room.join` with denial (`reject`), removing it and returning the
    /// exact wire error response.
    ///
    /// # Errors
    ///
    /// Returns `NOT_PENDING` when no matching request is currently held open.
    pub fn reject_room_join(
        &mut self,
        room_path: &str,
        requester_id: &str,
        reason: Option<&str>,
    ) -> Result<(String, Option<ManageErrorResponse>), CommsError> {
        let key = self
            .pending_room_joins
            .require_key(room_path, requester_id)?;
        self.pending_room_joins.remove(&key);
        Ok((key, plan_handle_room_join_decision("reject", reason)))
    }

    /// Records a newly sent or validated room message locally, queues remote deliveries / emits
    /// `DeliverLocally` + `ScheduleMarkReadTimer` + `MessageAdd` patch.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_MEMBER`, or `INVALID_NAME` on validation failure.
    pub fn send_room_message(
        &mut self,
        host: &dyn Host,
        room_id_or_name: &str,
        from: &str,
        content: &str,
        reply_to: Option<&str>,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<(RoomMessage, Vec<String>, Vec<MeshEffect>), CommsError> {
        let room_id = self.resolve_room_id(room_id_or_name)?;
        let room = self.delivery.rooms.get(&room_id).cloned();
        let room_exists = room.is_some();
        let is_member = room
            .as_ref()
            .is_some_and(|r| r.members.iter().any(|m| m == from));
        let members = room.map_or_else(Vec::new, |r| r.members);

        let slot = self.effective_slot().clone();
        let has_token = if from == self.peer_id {
            crate::identity_store::load_room_tokens(&self.slot_store, host, &slot)
                .map(|entries| entries.iter().any(|(path, _)| path == &room_id))
                .unwrap_or(false)
        } else {
            false
        };
        let mut msg_bytes = [0u8; MESSAGE_ID_BYTE_LENGTH];
        host.fill_random(&mut msg_bytes)
            .map_err(|e| CommsError::new(e.message, "HOST_ERROR"))?;
        let timestamp = format_iso_timestamp_ms(host.now_ms() as i64);

        let plan = plan_send_room_message(
            &room_id,
            room_exists,
            is_member,
            has_token || from != self.peer_id,
            from,
            content,
            &msg_bytes,
            &timestamp,
            reply_to,
            streaming_behavior,
            &members,
        )?;

        let mut list = self
            .delivery
            .messages
            .get(&room_id)
            .cloned()
            .unwrap_or_default();
        list.push(plan.message.clone());
        self.delivery.messages.set(room_id.clone(), list);

        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery.broadcast_patch(MeshStatePatch::MessageAdd {
                room_id,
                message: plan.message.clone(),
            }),
            &mut effects,
        );

        Ok((plan.message, plan.recipients, effects))
    }

    /// Reads messages recorded for `room_id_or_name`, optionally filtered strictly after `since`.
    ///
    /// # Errors
    ///
    /// Returns [`CODE_AMBIGUOUS_ROOM_NAME`] if resolution fails.
    pub fn read_room_messages(
        &self,
        room_id_or_name: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, CommsError> {
        let room_id = self.resolve_room_id(room_id_or_name)?;
        let list = self
            .delivery
            .messages
            .get(&room_id)
            .map_or(&[][..], Vec::as_slice);
        Ok(filter_room_messages(list, since))
    }

    /// Validates, records, and emits delivery/patch effects for a direct message.
    ///
    /// # Errors
    ///
    /// Returns `AGENT_NOT_FOUND` or `INVALID_NAME` when target validation fails.
    pub fn send_dm(
        &mut self,
        host: &dyn Host,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<(DmMessage, SendDmRoute, Vec<MeshEffect>), CommsError> {
        let target = self.get_agent(host, to);
        let route =
            plan_send_dm_recipient(from, to, target.is_some(), target.map(|a| a.visibility))?;
        let mut msg_bytes = [0u8; MESSAGE_ID_BYTE_LENGTH];
        host.fill_random(&mut msg_bytes)
            .map_err(|e| CommsError::new(e.message, "HOST_ERROR"))?;
        let timestamp = format_iso_timestamp_ms(host.now_ms() as i64);
        let message = build_dm_message(
            from,
            to,
            content,
            &msg_bytes,
            &timestamp,
            streaming_behavior,
        );
        let key = match &route {
            SendDmRoute::SelfDm { key } | SendDmRoute::RemoteDm { key } => key.clone(),
        };

        let mut list = self.delivery.dms.get(&key).cloned().unwrap_or_default();
        list.push(message.clone());
        self.delivery.dms.set(key.clone(), list);

        let mut effects = Vec::new();
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let now_ms = host.now_ms();
        match &route {
            SendDmRoute::SelfDm { .. } => {
                Self::push_delivery_effects(
                    self.delivery.deliver_locally_and_broadcast(
                        to,
                        DeliveryEvent::Dm {
                            message: message.clone(),
                        },
                        &env,
                        now_ms,
                    ),
                    &mut effects,
                );
            }
            SendDmRoute::RemoteDm { .. } => {}
        }
        Self::push_delivery_effects(
            self.delivery.broadcast_patch(MeshStatePatch::DmAdd {
                key,
                message: message.clone(),
            }),
            &mut effects,
        );
        Ok((message, route, effects))
    }

    /// Delivers `event` to `agent_id`, queueing and firing locally/broadcasting.
    pub fn deliver(
        &mut self,
        host: &dyn Host,
        agent_id: &str,
        event: DeliveryEvent,
    ) -> Vec<MeshEffect> {
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery
                .deliver_locally_and_broadcast(agent_id, event, &env, host.now_ms()),
            &mut effects,
        );
        effects
    }

    /// The unread events queued for `agent_id`, left in the queue.
    #[must_use]
    pub fn peek_delivery(&self, agent_id: &str) -> Vec<DeliveryEvent> {
        self.delivery.peek_delivery(agent_id)
    }

    /// Removes events returned by [`Self::peek_delivery`] and emits their read receipts.
    pub fn consume_delivery(
        &mut self,
        host: &dyn Host,
        agent_id: &str,
        consumed: &[DeliveryEvent],
    ) -> Vec<MeshEffect> {
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let dfx = self
            .delivery
            .consume_delivery(agent_id, consumed, &env, host.now_ms());
        let mut effects = Vec::new();
        Self::push_delivery_effects(dfx, &mut effects);
        effects
    }

    /// Drains queued delivery events for `agent_id` and emits read receipts.
    pub fn drain_delivery(
        &mut self,
        host: &dyn Host,
        agent_id: &str,
    ) -> (Vec<DeliveryEvent>, Vec<MeshEffect>) {
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let (events, dfx) = self.delivery.drain_delivery(agent_id, &env, host.now_ms());
        let mut effects = Vec::new();
        Self::push_delivery_effects(dfx, &mut effects);
        (events, effects)
    }

    /// Fires a previously scheduled mark-read timer.
    pub fn on_mark_read_timer_fired(&mut self, host: &dyn Host, timer_id: u64) -> Vec<MeshEffect> {
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let mut effects = Vec::new();
        Self::push_delivery_effects(
            self.delivery
                .fire_mark_read_timer(timer_id, &env, host.now_ms()),
            &mut effects,
        );
        effects
    }

    /// Returns the number of `SerialisedState` sync snapshots applied by this node.
    #[must_use]
    pub const fn state_sync_applied_count(&self) -> u64 {
        self.state_sync_applied_count
    }

    /// Merges a peer's `SerialisedState` snapshot into local state and returns replay effects.
    pub fn apply_state_sync(&mut self, state: &SerialisedState) -> Vec<MeshEffect> {
        self.state_sync_applied_count = self.state_sync_applied_count.saturating_add(1);
        let mut effects = Vec::new();
        Self::push_delivery_effects(self.delivery.apply_state_sync(state), &mut effects);
        effects
    }

    /// Applies an incoming `MeshStatePatch` to local state and returns replay/patch effects.
    pub fn apply_patch(&mut self, patch: MeshStatePatch) -> Vec<MeshEffect> {
        let mut effects = Vec::new();
        Self::push_delivery_effects(self.delivery.apply_patch(patch), &mut effects);
        effects
    }

    /// Records a sent room/DM message ID read by `reader_id` from an incoming `room.read`.
    pub fn apply_room_read(
        &mut self,
        host: &dyn Host,
        reader_id: &str,
        room_path: &str,
        raw_message_ids: &[Vec<u8>],
    ) -> Vec<MeshEffect> {
        let mut ids = Vec::new();
        for raw in raw_message_ids {
            ids.push(bytes_to_hex(raw));
        }
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let room_opt = match crate::room_path::parse_room_path(room_path) {
            Ok(crate::room_path::ParsedRoomPath::OwnerNamed { .. }) => Some(room_path),
            _ => None,
        };
        let mut effects = Vec::new();
        for msg_id in ids {
            if let Some(r_id) = room_opt {
                if let Some(list) = self.delivery.messages.get_mut(r_id)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                    && !msg.read_by.iter().any(|r| r == reader_id)
                {
                    msg.read_by.push(reader_id.to_owned());
                }
            } else if let Some(list) = self.delivery.dms.get_mut(room_path)
                && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                && !msg.read_by.iter().any(|r| r == reader_id)
            {
                msg.read_by.push(reader_id.to_owned());
            }
            Self::push_delivery_effects(
                self.delivery.emit_delivery_status(
                    &msg_id,
                    reader_id,
                    agent_comms_types::MessageDelivery::Read,
                    room_opt,
                    &env,
                ),
                &mut effects,
            );
        }
        effects
    }

    /// Saves a room capability token into the node's `SlotStore` / `host` storage.
    ///
    /// # Errors
    ///
    /// Propagates slot storage or lock errors as [`IdentityStoreError`].
    pub fn store_room_token_detailed(
        &mut self,
        host: &dyn Host,
        room_path: &str,
        token: &CapabilityTokenData,
        holder: TokenHolder,
    ) -> Result<(), IdentityStoreError> {
        let slot = self.effective_slot().clone();
        let serialized = serialize_token(token);
        save_room_token_sync(
            &mut self.slot_store,
            host,
            &slot,
            room_path,
            &serialized,
            holder,
        )
    }

    /// Saves the token of a room this node is in into its `SlotStore` / `host` storage.
    ///
    /// # Errors
    ///
    /// Propagates slot storage errors.
    pub fn store_room_token(
        &mut self,
        host: &dyn Host,
        room_path: &str,
        token: &CapabilityTokenData,
    ) -> Result<(), String> {
        self.store_room_token_detailed(host, room_path, token, TokenHolder::Member)
            .map_err(|e| e.to_string())
    }

    /// What this node is to the room at `room_path` by the token it holds, if it holds one.
    #[must_use]
    pub fn room_token_holder(&self, host: &dyn Host, room_path: &str) -> Option<TokenHolder> {
        room_token_holder(&self.slot_store, host, self.effective_slot(), room_path)
            .ok()
            .flatten()
    }

    /// Notes that this node has joined the room at `room_path`, so that the token its invitation brought, if it was invited, is a member's.
    ///
    /// # Errors
    ///
    /// Propagates slot storage errors.
    pub fn answer_room_invite(&mut self, host: &dyn Host, room_path: &str) -> Result<(), String> {
        let slot = self.effective_slot().clone();
        answer_room_invite_sync(&mut self.slot_store, host, &slot, room_path)
            .map_err(|e| e.to_string())
    }

    /// Loads and deserialises the stored `room:member` capability token for `room_path`, if any.
    #[must_use]
    pub fn load_room_token(&self, host: &dyn Host, room_path: &str) -> Option<CapabilityTokenData> {
        let slot = self.effective_slot();
        let entries = load_room_tokens(&self.slot_store, host, slot).ok()?;
        let (_, serialized) = entries.into_iter().find(|(path, _)| path == room_path)?;
        Some(deserialize_token(&serialized))
    }

    /// Removes a stored `room:member` capability token for `room_path`.
    ///
    /// # Errors
    ///
    /// Propagates slot storage errors.
    pub fn delete_room_token(&mut self, host: &dyn Host, room_path: &str) -> Result<(), String> {
        let slot = self.effective_slot().clone();
        delete_room_token_sync(&mut self.slot_store, host, &slot, room_path)
            .map_err(|e| e.to_string())
    }

    /// The `token-id` to issue `member_hex` a `room:member` token under: that of the grant on record, or a new one, which is on record before anything is signed with it.
    ///
    /// # Errors
    ///
    /// Propagates slot storage and random source errors.
    pub fn reserve_issued_room_grant(
        &mut self,
        host: &dyn Host,
        room_path: &str,
        member_hex: &str,
    ) -> Result<Vec<u8>, IdentityStoreError> {
        let on_record = self
            .load_issued_room_grant(host, room_path, member_hex)
            .map_err(IdentityStoreError::Other)?;
        if let Some(token_id) = on_record {
            return Ok(token_id);
        }
        let mut token_id = vec![0u8; 16];
        host.fill_random(&mut token_id)?;
        self.save_issued_room_grant(host, room_path, member_hex, &token_id)?;
        Ok(token_id)
    }

    /// Loads the recorded `token-id` of an owner-issued `room:member` grant for `member_hex`.
    ///
    /// # Errors
    ///
    /// Propagates slot path validation errors.
    pub fn load_issued_room_grant(
        &self,
        host: &dyn Host,
        room_path: &str,
        member_hex: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        let slot = self.effective_slot();
        load_slot_issued_room_grant(&self.slot_store, host, slot, room_path, member_hex)
    }

    /// Records an owner-issued `room:member` grant `token_id` for `member_hex` under the slot lock.
    ///
    /// # Errors
    ///
    /// Propagates slot storage or write-lock errors.
    pub fn save_issued_room_grant(
        &mut self,
        host: &dyn Host,
        room_path: &str,
        member_hex: &str,
        token_id: &[u8],
    ) -> Result<(), IdentityStoreError> {
        let slot = self.effective_slot().clone();
        save_issued_room_grant_sync(
            &mut self.slot_store,
            host,
            &slot,
            room_path,
            member_hex,
            token_id,
        )
    }

    /// Removes the recorded `token-id` of an owner-issued `room:member` grant for `member_hex`.
    ///
    /// # Errors
    ///
    /// Propagates slot storage or write-lock errors.
    pub fn delete_issued_room_grant(
        &mut self,
        host: &dyn Host,
        room_path: &str,
        member_hex: &str,
    ) -> Result<(), IdentityStoreError> {
        let slot = self.effective_slot().clone();
        delete_issued_room_grant_sync(&mut self.slot_store, host, &slot, room_path, member_hex)
    }

    // -----------------------------------------------------------------------
    // Gateway Trust, Connection Codes, Petnames, LAN Web UIs, & Capability Asks
    // -----------------------------------------------------------------------

    /// Trusts a remote device hex, persists via `host`, and re-evaluates hub + pending retries.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn add_trusted_gateway(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.add(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
            device_hex,
        )?;
        Ok(vec![
            MeshEffect::ReconsiderHub,
            MeshEffect::FlushPendingRoomRequests {
                device_hex: device_hex.to_owned(),
            },
        ])
    }

    /// Withdraws trust from a remote device hex and re-evaluates hub connectivity.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn remove_trusted_gateway(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.remove(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
            device_hex,
        )?;
        Ok(vec![MeshEffect::ReconsiderHub])
    }

    /// Lists all directly trusted device hex IDs.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn list_trusted_gateways(&mut self, host: &dyn Host) -> Result<Vec<String>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.list(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
        )
    }

    /// Trusts a remote user principal ID and re-evaluates hub connectivity.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn add_trusted_gateway_principal(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.add_principal(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
            device_hex,
        )?;
        Ok(vec![MeshEffect::ReconsiderHub])
    }

    /// Withdraws trust from a remote user principal ID and re-evaluates hub connectivity.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn remove_trusted_gateway_principal(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.remove_principal(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
            device_hex,
        )?;
        Ok(vec![MeshEffect::ReconsiderHub])
    }

    /// Lists trusted remote user principal IDs.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn list_trusted_gateway_principals(
        &mut self,
        host: &dyn Host,
    ) -> Result<Vec<String>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.list_principals(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
        )
    }

    /// Trusts a remote machine ID and re-evaluates hub connectivity.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn add_trusted_gateway_machine(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.add_machine(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
            device_hex,
        )?;
        Ok(vec![MeshEffect::ReconsiderHub])
    }

    /// Withdraws trust from a remote machine ID and re-evaluates hub connectivity.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn remove_trusted_gateway_machine(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.remove_machine(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
            device_hex,
        )?;
        Ok(vec![MeshEffect::ReconsiderHub])
    }

    /// Lists trusted remote machine IDs.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn list_trusted_gateway_machines(
        &mut self,
        host: &dyn Host,
    ) -> Result<Vec<String>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.list_machines(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
        )
    }

    /// Lists verified remote members whose vouching principal or machine remains trusted.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn list_verified_members(
        &mut self,
        host: &dyn Host,
    ) -> Result<Vec<VerifiedMember>, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.list_verified_members(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
        )
    }

    /// Whether at least one device, principal, or machine is trusted.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence errors.
    pub fn has_any_trusted_gateway(&mut self, host: &dyn Host) -> Result<bool, String> {
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        self.gateway_trust.has_any(
            host.now_ms(),
            backend
                .as_ref()
                .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend),
        )
    }

    /// Generates a fresh single-use connection code vouching for this node's `peer_id`.
    ///
    /// # Errors
    ///
    /// Propagates RNG, signing, or persistence errors.
    pub fn generate_connection_code(
        &mut self,
        host: &dyn Host,
        signer: Option<&dyn crate::connection_code::OpenPgpSigner>,
        options: &GenerateConnectionCodeOptions<'_>,
    ) -> Result<ConnectionCode, String> {
        self.connection_codes
            .generate(host, signer, &self.peer_id, options)
    }

    /// Redeems an unsigned or signed connection code and trusts the vouched device when valid.
    ///
    /// # Errors
    ///
    /// Propagates validation errors (leaving trust untouched) or storage failures.
    pub fn redeem_connection_code_finish(
        &mut self,
        host: &dyn Host,
        candidate: &ConnectionCode,
        public_key_armored: Option<&str>,
        expected_fingerprint: Option<&str>,
        verification: Option<PgpVerifyResult>,
        now_ms: Option<i64>,
    ) -> Result<(RedeemConnectionCodeResult, Vec<MeshEffect>), ConnectionCodeOpError> {
        let result = match self.connection_codes.begin_redeem(
            host,
            candidate,
            public_key_armored,
            expected_fingerprint,
            now_ms,
        )? {
            RedeemStep::Done(res) => res,
            RedeemStep::NeedVerify { .. } => {
                let verdict = verification.ok_or_else(|| {
                    ConnectionCodeOpError::Host(
                        "OpenPGP verification result required for signed connection code"
                            .to_owned(),
                    )
                })?;
                self.connection_codes.finish_redeem_verified(
                    host,
                    candidate,
                    expected_fingerprint,
                    verdict,
                )?
            }
        };
        let fx = self
            .add_trusted_gateway(host, &result.device_id)
            .map_err(ConnectionCodeOpError::Host)?;
        Ok((result, fx))
    }

    /// Lists all viewer-local petname pairs.
    ///
    /// # Errors
    ///
    /// Propagates host read or validation errors.
    pub fn list_petnames(&self, host: &dyn Host) -> Result<Vec<(String, String)>, PetnamesError> {
        self.petnames.list(host)
    }

    /// Sets a viewer-local petname label for `device_hex`.
    ///
    /// # Errors
    ///
    /// Propagates validation or persistence errors.
    pub fn set_petname(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
        name: &str,
    ) -> Result<String, PetnamesError> {
        self.petnames.set(host, device_hex, name)
    }

    /// Clears a viewer-local petname label for `device_hex`.
    ///
    /// # Errors
    ///
    /// Propagates persistence errors.
    pub fn clear_petname(
        &mut self,
        host: &dyn Host,
        device_hex: &str,
    ) -> Result<bool, PetnamesError> {
        self.petnames.clear(host, device_hex)
    }

    /// Records or refreshes a LAN web UI beacon and returns the stored entry.
    pub fn record_web_beacon(
        &mut self,
        host: &dyn Host,
        peer_id: impl Into<String>,
        web_host: impl Into<String>,
        web_port: f64,
    ) -> LanWebUiEntry {
        self.lan_web_uis
            .record(peer_id, web_host, web_port, host.now_ms() as f64)
    }

    /// Lists live LAN web UI beacons as of `host.now_ms()`.
    pub fn list_lan_web_uis(&mut self, host: &dyn Host) -> Vec<LanWebUiEntry> {
        self.lan_web_uis.list(host.now_ms() as f64)
    }

    /// Registers an awaiting capability request and queues/delivers its `capability_request` event.
    ///
    /// # Errors
    ///
    /// Propagates host RNG errors.
    pub fn register_capability_ask(
        &mut self,
        host: &dyn Host,
        capability: &str,
        scope_kind: &str,
        scope_path: Option<String>,
        requester_device_hex: &str,
    ) -> Result<(String, Vec<MeshEffect>), String> {
        let (request_id, event) = self
            .capability_ask
            .register(
                host,
                capability,
                scope_kind,
                scope_path,
                requester_device_hex,
            )
            .map_err(|e| e.message)?;
        let peer_id = self.peer_id.clone();
        let fx = self.deliver(host, &peer_id, event);
        Ok((request_id, fx))
    }

    /// Lists all pending capability asks awaiting human decision.
    #[must_use]
    pub fn list_pending_capability_requests(&self) -> Vec<PendingCapabilityRequestInfo> {
        self.capability_ask.list_pending()
    }

    /// Resolves a pending capability ask with acceptance.
    ///
    /// # Errors
    ///
    /// Returns `NOT_PENDING` if no request matches `request_id`.
    pub fn accept_capability_request(
        &mut self,
        request_id: &str,
        options: AcceptCapabilityOptions,
    ) -> Result<CapabilityDecisionPlan, CommsError> {
        self.capability_ask.take_accept(request_id, options)
    }

    /// Resolves a pending capability ask with rejection.
    ///
    /// # Errors
    ///
    /// Returns `NOT_PENDING` if no request matches `request_id`.
    pub fn reject_capability_request(
        &mut self,
        request_id: &str,
        reason: Option<String>,
    ) -> Result<CapabilityDecisionPlan, CommsError> {
        self.capability_ask.take_reject(request_id, reason)
    }

    /// Retires stale active local-PID agents and purges old offline records as coordinator holder.
    pub fn on_stale_agent_probe(&mut self, host: &dyn Host) -> Vec<MeshEffect> {
        if !self.stale_agent_checker.is_running() || self.shut_down {
            return Vec::new();
        }
        let snapshot: Vec<AgentIdentity> = self.delivery.agents.values().cloned().collect();
        let probe_effects = self.stale_agent_checker.probe_tick(host, &snapshot);
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        let now_ms = host.now_ms();
        let mut effects = Vec::new();
        for effect in probe_effects {
            match effect {
                StaleAgentEffect::MarkOfflineAndBump(agent_id) => {
                    if let Some(mut agent) = self.delivery.agents.get(&agent_id).cloned() {
                        agent.status = AgentStatus::Offline;
                        agent.version += 1.0;
                        self.delivery.agents.set(&agent_id, agent);
                    }
                }
                StaleAgentEffect::NotifyRoomsOfStatus { agent_id, status } => {
                    Self::push_delivery_effects(
                        self.delivery
                            .notify_rooms_of_status(&agent_id, status, &env, now_ms),
                        &mut effects,
                    );
                }
                StaleAgentEffect::BroadcastPatch(patch) => {
                    Self::push_delivery_effects(
                        self.delivery.broadcast_patch(*patch),
                        &mut effects,
                    );
                }
                StaleAgentEffect::DropPeerInfo(peer_id) => {
                    let _ = self.peer_info.remove(&peer_id);
                }
                StaleAgentEffect::ForgetAgent(agent_id) => {
                    let _ = self.delivery.agents.delete(&agent_id);
                    let _ = self.delivery.delivery_queues.remove(&agent_id);
                    self.peer_lifecycle.on_agent_deleted(&agent_id);
                }
            }
        }
        effects
    }

    /// Queues a transient room request for retry once `member_id` becomes reachable again.
    pub fn queue_pending_room_request(
        &mut self,
        member_id: &str,
        entry: PendingRoomRequestEntry<Value>,
    ) -> Vec<DeliveryEvent> {
        self.pending_room_requests
            .enqueue(member_id, entry)
            .into_iter()
            .filter_map(|ev| ev.delivery_event)
            .collect()
    }

    /// Expires queued pending room requests older than TTL and delivers expiry statuses locally.
    pub fn expire_pending_room_requests(&mut self, host: &dyn Host) -> Vec<MeshEffect> {
        let evicted = self.pending_room_requests.expire(host.now_ms());
        let mut effects = Vec::new();
        let self_id = self.peer_id.clone();
        for item in evicted {
            if let Some(event) = item.delivery_event {
                effects.extend(self.deliver(host, &self_id, event));
            }
        }
        effects
    }

    /// Assembles direct-peer and privacy-filtered hub gossip extensions from current node state.
    ///
    /// # Errors
    ///
    /// Propagates trust persistence or relay-offer validation errors.
    pub fn build_gossip_payloads(
        &mut self,
        host: &dyn Host,
        agent_comms_version: String,
        cc_peer_version: Option<String>,
        relay_offer: Option<Vec<String>>,
    ) -> Result<ReadvertiseGossipPayloads, String> {
        let has_any = self.has_any_trusted_gateway(host)?;
        let status = self.self_status();
        let self_advert = self
            .self_agent_advert()
            .and_then(|adv| serde_json::to_value(adv).ok())
            .and_then(|v| v.as_object().cloned());
        let hosted = self.hosted_rooms();
        let input = ReadvertiseGossipInput {
            has_any_trusted_gateway: has_any,
            status,
            self_agent_advert: self_advert,
            hosted_rooms: (!hosted.is_empty()).then_some(hosted),
            agent_comms_version,
            cc_peer_version,
            relay_offer,
        };
        build_readvertise_gossip_payloads(&input)
    }

    /// Returns currently tracked gossip device IDs + decoded adverts.
    #[must_use]
    pub fn list_known_devices(&self) -> Vec<(String, Value)> {
        self.known_device_adverts
            .iter()
            .map(|(id, (_, raw))| (id.clone(), raw.clone()))
            .collect()
    }
}
