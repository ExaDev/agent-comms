//! Sans-IO `CommsTool` command dispatcher over [`AsyncCommsStore`] and optional
//! [`MeshOnlyFeatures`] (`tool.ts`, `#511`, `#541`).

use agent_comms_types::{
    AgentIdentity, CommsAction, CommsError, ConnectionCode, MeshVisibility, NetworkInterface,
    OrderedMap,
};
use trilean_json_shape::{Shape, Value as ShapeValue};

use crate::agent_list_format::{CachedAgentDetailsInput, RenderAgentListInput, render_agent_list};
use crate::comms_store::{
    AgentPatch, AsyncCommsStore, CreateRoomOptions, RegisterAgentOptions, SendRoomMessageOptions,
    StoreError,
};
use crate::connection_code::RedeemConnectionCodeResult;
use crate::dm_grant_actions::{
    dm_admit_delegation_depth, format_dm_admit_result, format_dm_revoke_result,
    format_dm_use_grant_result, grants_unavailable, parse_dm_use_grant,
};
use crate::gateway_trust::VerifiedMember;
use crate::identity_store::CapabilityTokenData;
use crate::lan_web_uis::{LanWebUiEntry, format_lan_web_uis_action};
use crate::ledger_gaps::StalledLedgerLog;
use crate::mesh_graph::MeshGraph;
use crate::message_limits::require_message_within_limit;
use crate::naming::{NameOptions, ResolvedNamer, plain_namer};
use crate::naming_actions::{
    format_machine_name, format_petname_clear, format_petname_list, format_petname_set,
    format_principal_name, naming_unavailable,
};
use crate::tool_format::{
    CommsResult, DEFAULT_MESH_COORDINATOR_PORT, DiscoveredMeshInput, GatewayTrustTarget,
    ListenerInfoInput, MeshTraceResultInput, PendingCapabilityInput, PendingConnectionInput,
    PendingRoomJoinInput, WebUrlStatus, connection_codes_unavailable, discovery_unavailable,
    format_capability_accept_result, format_capability_pending_result,
    format_capability_reject_result, format_comms_error, format_create_room_result,
    format_decline_invite_result, format_destroy_room_result, format_dm_result,
    format_gateway_list_trusted_with_namer, format_gateway_trust_result,
    format_gateway_untrust_result, format_generate_connection_code_result, format_internal_error,
    format_invite_result, format_join_room_result, format_kick_result, format_leave_room_result,
    format_list_rooms_result, format_mesh_accept_result, format_mesh_action_error,
    format_mesh_advertise_result, format_mesh_connect_result, format_mesh_discover_result,
    format_mesh_get_visibility_result, format_mesh_graph_with_namer, format_mesh_interfaces_result,
    format_mesh_listen_result, format_mesh_listeners_result, format_mesh_pending_result,
    format_mesh_reject_result, format_mesh_set_visibility_result, format_mesh_trace_result,
    format_mesh_unadvertise_result, format_mesh_unlisten_result, format_pgp_fetch_error,
    format_read_room_result, format_redeem_connection_code_result, format_redeem_refusal,
    format_register_result, format_room_accept_result, format_room_pending_result,
    format_room_reject_result, format_send_room_result, format_unknown_action_error,
    format_update_result, format_web_url_status, format_whoami_result, gateway_trust_unavailable,
    not_mesh_backed, validate_gateway_trust_input, validate_gateway_untrust_input,
    validate_listener_policy, visibility_unavailable, whoami_not_registered,
};
use crate::version_report::{PeerVersions, handle_query_version};

/// Calling agent identity and host context supplied on each [`CommsTool::handle`] call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommsContext {
    pub agent_id: String,
    pub harness: String,
    pub cwd: String,
    pub pid: u32,
}

/// Abstracts formatting an entity/issuer id into a display label.
pub trait ToolNamer {
    fn format(&self, id: &str, options: &NameOptions) -> String;
}

/// Default namer when no [`ToolNaming`] collaborator is wired.
pub struct PlainToolNamer;

impl ToolNamer for PlainToolNamer {
    fn format(&self, id: &str, options: &NameOptions) -> String {
        plain_namer(id, options)
    }
}

impl ToolNamer for ResolvedNamer {
    fn format(&self, id: &str, options: &NameOptions) -> String {
        ResolvedNamer::format(self, id, options)
    }
}

/// Discovery manager port backing `mesh_discover`, `mesh_advertise`, and `mesh_unadvertise`.
#[async_trait::async_trait(?Send)]
pub trait ToolDiscovery {
    async fn discover(
        &self,
        backend_name: Option<&str>,
    ) -> Result<Vec<DiscoveredMeshInput>, StoreError>;

    async fn advertise(
        &self,
        method: &str,
        name: &str,
        port: f64,
        adapter: Option<&str>,
    ) -> Result<String, StoreError>;

    async fn stop_advertising(&self, id: &str) -> Result<(), StoreError>;
}

/// Naming collaborator port backing petnames, machine/principal names, and viewer-scoped namers.
#[async_trait::async_trait(?Send)]
pub trait ToolNaming {
    /// Sets a viewer petname; returns the stored normalised label.
    ///
    /// # Errors
    ///
    /// Propagates [`StoreError`] (e.g. `INVALID_NAME`).
    fn set_petname(&self, device: &str, name: &str) -> Result<String, StoreError>;

    /// Clears a viewer petname; returns whether an entry existed.
    ///
    /// # Errors
    ///
    /// Propagates [`StoreError`].
    fn clear_petname(&self, device: &str) -> Result<bool, StoreError>;

    fn list_petnames(&self) -> Vec<(String, String)>;

    async fn set_machine_name(&self, name: Option<&str>) -> Result<Option<String>, StoreError>;

    async fn set_principal_name(&self, name: Option<&str>) -> Result<Option<String>, StoreError>;

    async fn namer(&self, requester_id: &str) -> Result<Box<dyn ToolNamer>, StoreError>;
}

/// Environment/runtime facts needed by [`CommsTool`] without touching OS APIs inside core.
#[async_trait::async_trait(?Send)]
pub trait ToolHost {
    fn own_package_version(&self) -> String;

    fn wire_mesh_core_version(&self) -> String;

    fn home_dir_env(&self) -> String;

    async fn fetch_pgp_public_key_by_fingerprint(
        &self,
        fingerprint: &str,
    ) -> Result<String, String>;
}

/// Transport, gateway, capability, and peer-inspection features available only on mesh-backed
/// stores (absent on `FileStore`). Every method defaults to unavailable (`None` / `false`).
#[async_trait::async_trait(?Send)]
pub trait MeshOnlyFeatures {
    async fn add_listener(
        &self,
        _host: &str,
        _port: f64,
        _policy: &str,
    ) -> Option<Result<String, StoreError>> {
        None
    }

    async fn remove_listener(&self, _id: &str) -> Option<Result<(), StoreError>> {
        None
    }

    fn list_listeners(&self) -> Option<Vec<ListenerInfoInput>> {
        None
    }

    fn get_network_interfaces(&self) -> Option<Vec<NetworkInterface>> {
        None
    }

    async fn accept_connection(&self, _connection_id: &str) -> Option<Result<(), StoreError>> {
        None
    }

    async fn reject_connection(
        &self,
        _connection_id: &str,
        _reason: &str,
    ) -> Option<Result<(), StoreError>> {
        None
    }

    fn list_pending_connections(&self) -> Option<Vec<PendingConnectionInput>> {
        None
    }

    fn accept_room_join(
        &self,
        _room_path: &str,
        _requester_id: &str,
    ) -> Option<Result<(), StoreError>> {
        None
    }

    fn reject_room_join(
        &self,
        _room_path: &str,
        _requester_id: &str,
        _reason: Option<&str>,
    ) -> Option<Result<(), StoreError>> {
        None
    }

    fn list_pending_room_joins(&self) -> Option<Vec<PendingRoomJoinInput>> {
        None
    }

    async fn accept_capability_request(
        &self,
        _request_id: &str,
        _expires: f64,
        _delegations_remaining: Option<f64>,
        _capability: Option<&str>,
    ) -> Option<Result<(), StoreError>> {
        None
    }

    async fn reject_capability_request(
        &self,
        _request_id: &str,
        _reason: Option<&str>,
    ) -> Option<Result<(), StoreError>> {
        None
    }

    fn list_pending_capability_requests(&self) -> Option<Vec<PendingCapabilityInput>> {
        None
    }

    async fn connect_to_remote(&self, _host: &str, _port: f64) -> Option<Result<(), StoreError>> {
        None
    }

    async fn set_visibility(
        &self,
        _level: MeshVisibility,
        _adapter: Option<&str>,
    ) -> Option<Result<(), StoreError>> {
        None
    }

    fn get_visibility(&self) -> Option<MeshVisibility> {
        None
    }

    fn add_trusted_gateway(&self, _device_hex: &str) -> Option<()> {
        None
    }

    fn remove_trusted_gateway(&self, _device_hex: &str) -> Option<()> {
        None
    }

    fn list_trusted_gateways(&self) -> Option<Vec<String>> {
        None
    }

    fn add_trusted_gateway_principal(&self, _device_hex: &str) -> Option<()> {
        None
    }

    fn remove_trusted_gateway_principal(&self, _device_hex: &str) -> Option<()> {
        None
    }

    fn list_trusted_gateway_principals(&self) -> Option<Vec<String>> {
        None
    }

    fn add_trusted_gateway_machine(&self, _device_hex: &str) -> Option<()> {
        None
    }

    fn remove_trusted_gateway_machine(&self, _device_hex: &str) -> Option<()> {
        None
    }

    fn list_trusted_gateway_machines(&self) -> Option<Vec<String>> {
        None
    }

    fn list_verified_members(&self) -> Option<Vec<VerifiedMember>> {
        None
    }

    async fn generate_connection_code(
        &self,
        _ttl_ms: Option<f64>,
        _private_key_armored: Option<&str>,
        _passphrase: Option<&str>,
    ) -> Option<Result<ConnectionCode, StoreError>> {
        None
    }

    fn has_redeem_connection_code(&self) -> bool {
        false
    }

    async fn redeem_connection_code(
        &self,
        _candidate: &ConnectionCode,
        _public_key_armored: Option<&str>,
        _expected_fingerprint: Option<&str>,
    ) -> Option<Result<RedeemConnectionCodeResult, StoreError>> {
        None
    }

    async fn admit_agent_for_dm(
        &self,
        _bearer_id: &str,
        _delegations_remaining: Option<u64>,
    ) -> Option<Result<CapabilityTokenData, StoreError>> {
        None
    }

    fn has_present_dm_grant(&self) -> bool {
        false
    }

    async fn present_dm_grant(
        &self,
        _counterpart: &str,
        _grant: &CapabilityTokenData,
    ) -> Option<Result<(), StoreError>> {
        None
    }

    async fn revoke_agent_dm_access(&self, _bearer_id: &str) -> Option<Result<usize, StoreError>> {
        None
    }

    fn get_user_principal_id(&self) -> Option<String> {
        None
    }

    fn get_machine_id(&self) -> Option<String> {
        None
    }

    async fn list_agent_machines(&self) -> Option<OrderedMap<String>> {
        None
    }

    fn get_peer_agent_comms_version(&self, _device_id: &str) -> Option<String> {
        None
    }

    fn get_peer_cc_peer_version(&self, _device_id: &str) -> Option<String> {
        None
    }

    fn get_peer_wire_mesh_core_version(&self, _device_id: &str) -> Option<String> {
        None
    }

    fn get_cc_peer_version(&self) -> Option<String> {
        None
    }

    async fn query_version(&self, _device_id: &str) -> Option<Result<String, String>> {
        None
    }

    fn list_lan_web_uis(&self) -> Option<Vec<LanWebUiEntry>> {
        None
    }

    fn refresh_agent_details(&self, _agents: &[AgentIdentity], _self_id: &str) {}

    fn cached_agent_details(&self, _agent_id: &str) -> Option<CachedAgentDetailsInput> {
        None
    }

    fn mesh_graph(&self) -> Option<Result<MeshGraph, StoreError>> {
        None
    }

    async fn mesh_trace(
        &self,
        _target: &str,
        _timeout_ms: Option<f64>,
    ) -> Option<Result<MeshTraceResultInput, StoreError>> {
        None
    }
}

/// Marker implementation for non-mesh stores such as `FileStore`.
pub struct NoMeshFeatures;

#[async_trait::async_trait(?Send)]
impl MeshOnlyFeatures for NoMeshFeatures {}

/// Optional collaborators and hooks wired into [`CommsTool`].
#[derive(Default)]
pub struct CommsToolOptions<'a> {
    pub discovery: Option<&'a dyn ToolDiscovery>,
    pub naming: Option<&'a dyn ToolNaming>,
    pub get_web_url_status: Option<Box<dyn Fn() -> WebUrlStatus + 'a>>,
    pub get_newer_version_if_any: Option<Box<dyn Fn() -> Option<String> + 'a>>,
    pub get_unreadable_ledger_entries: Option<Box<dyn Fn() -> usize + 'a>>,
    pub get_stalled_ledger_logs: Option<Box<dyn Fn() -> Vec<StalledLedgerLog> + 'a>>,
}

/// Stateless command dispatcher backing every agent-comms harness tool surface.
pub struct CommsTool<'a, S: AsyncCommsStore + ?Sized> {
    store: &'a S,
    features: &'a dyn MeshOnlyFeatures,
    host: &'a dyn ToolHost,
    options: CommsToolOptions<'a>,
}

const fn mesh_visibility_str(vis: MeshVisibility) -> &'static str {
    match vis {
        MeshVisibility::Discoverable => "discoverable",
        MeshVisibility::Quiet => "quiet",
        MeshVisibility::Dark => "dark",
    }
}

impl<'a, S: AsyncCommsStore + ?Sized> CommsTool<'a, S> {
    #[must_use]
    pub fn new(
        store: &'a S,
        features: &'a dyn MeshOnlyFeatures,
        host: &'a dyn ToolHost,
        options: CommsToolOptions<'a>,
    ) -> Self {
        Self {
            store,
            features,
            host,
            options,
        }
    }

    /// Executes one strongly-typed [`CommsAction`] and maps any raised error to a [`CommsResult`].
    pub async fn handle(&self, ctx: &CommsContext, action: CommsAction) -> CommsResult {
        match self.dispatch(ctx, action).await {
            Ok(result) => result,
            Err(StoreError::Comms(err)) => format_comms_error(&err),
            Err(err) => format_internal_error(&err.to_string()),
        }
    }

    /// Parses an arbitrary JSON action object and runs [`Self::handle`], returning
    /// `"Unknown action: ..."` when it does not match any `CommsAction` variant.
    pub async fn handle_json(
        &self,
        ctx: &CommsContext,
        raw_action: &serde_json::Value,
    ) -> CommsResult {
        let json_str = serde_json::to_string(raw_action).unwrap_or_else(|_| "{}".to_owned());
        let Ok(shape) = serde_json::from_str::<ShapeValue>(&json_str) else {
            return format_unknown_action_error(&json_str);
        };
        let Ok(action) = CommsAction::from_json(&shape) else {
            return format_unknown_action_error(&json_str);
        };
        self.handle(ctx, action).await
    }

    async fn namer_for(&self, ctx: &CommsContext) -> Result<Box<dyn ToolNamer>, StoreError> {
        match self.options.naming {
            Some(naming) => naming.namer(&ctx.agent_id).await,
            None => Ok(Box::new(PlainToolNamer)),
        }
    }

    fn stalled_ledger_logs(&self) -> Vec<StalledLedgerLog> {
        self.options
            .get_stalled_ledger_logs
            .as_ref()
            .map_or_else(Vec::new, |f| f())
    }

    fn newer_version(&self) -> Option<String> {
        self.options
            .get_newer_version_if_any
            .as_ref()
            .and_then(|f| f())
    }

    #[allow(clippy::too_many_lines)]
    async fn dispatch(
        &self,
        ctx: &CommsContext,
        action: CommsAction,
    ) -> Result<CommsResult, StoreError> {
        match action {
            CommsAction::Register {
                name,
                visibility,
                tags,
            } => {
                let agent = self
                    .store
                    .register_agent(RegisterAgentOptions {
                        name,
                        harness: ctx.harness.clone(),
                        cwd: ctx.cwd.clone(),
                        pid: ctx.pid,
                        visibility,
                        tags,
                    })
                    .await?;
                Ok(format_register_result(&agent))
            }
            CommsAction::Update {
                visibility,
                status,
                name,
                tags,
            } => {
                let agent = self
                    .store
                    .update_agent(
                        &ctx.agent_id,
                        AgentPatch {
                            name,
                            visibility,
                            status,
                            tags,
                            pid: None,
                        },
                    )
                    .await?;
                let unreadable = self
                    .options
                    .get_unreadable_ledger_entries
                    .as_ref()
                    .map_or(0, |f| f());
                let stalled = self.stalled_ledger_logs();
                let newer = self.newer_version();
                Ok(format_update_result(
                    &agent,
                    &self.host.own_package_version(),
                    &self.host.wire_mesh_core_version(),
                    self.features.get_cc_peer_version().as_deref(),
                    unreadable,
                    &stalled,
                    newer.as_deref(),
                ))
            }
            CommsAction::Whoami => {
                let Some(agent) = self.store.get_agent(&ctx.agent_id).await? else {
                    return Ok(whoami_not_registered());
                };
                let principal = self.features.get_user_principal_id();
                let machine = self.features.get_machine_id();
                let namer = self.namer_for(ctx).await?;
                let default_opts = NameOptions::default();
                let principal_named = principal
                    .as_deref()
                    .map(|id| namer.format(id, &default_opts));
                let machine_named = machine.as_deref().map(|id| namer.format(id, &default_opts));
                let stalled = self.stalled_ledger_logs();
                let newer = self.newer_version();
                Ok(format_whoami_result(
                    &agent,
                    principal.as_deref(),
                    principal_named.as_deref(),
                    machine.as_deref(),
                    machine_named.as_deref(),
                    &self.host.own_package_version(),
                    &self.host.wire_mesh_core_version(),
                    self.features.get_cc_peer_version().as_deref(),
                    &stalled,
                    newer.as_deref(),
                ))
            }
            CommsAction::WebUrl => {
                let status = self
                    .options
                    .get_web_url_status
                    .as_ref()
                    .map_or(WebUrlStatus::NotRunning, |f| f());
                Ok(format_web_url_status(&status))
            }
            CommsAction::CreateRoom {
                name,
                r#type,
                description,
            } => {
                let room = self
                    .store
                    .create_room(CreateRoomOptions {
                        name,
                        r#type,
                        owner: ctx.agent_id.clone(),
                        description,
                    })
                    .await?;
                let _ = self.store.join_room(&room.id, &ctx.agent_id).await?;
                Ok(format_create_room_result(&room))
            }
            CommsAction::ListRooms => {
                let rooms = self.store.list_rooms(&ctx.agent_id).await?;
                Ok(format_list_rooms_result(&rooms, &ctx.agent_id))
            }
            CommsAction::JoinRoom { room } => {
                let joined = self.store.join_room(&room, &ctx.agent_id).await?;
                Ok(format_join_room_result(&joined))
            }
            CommsAction::LeaveRoom { room } => {
                self.store.leave_room(&room, &ctx.agent_id).await?;
                Ok(format_leave_room_result(&room))
            }
            CommsAction::Send {
                target,
                content,
                reply_to,
                streaming_behavior,
            } => {
                require_message_within_limit(&content)?;
                let sent = self
                    .store
                    .send_room_message(
                        &target,
                        &ctx.agent_id,
                        &content,
                        Some(&SendRoomMessageOptions {
                            reply_to,
                            streaming_behavior,
                            durable: None,
                        }),
                    )
                    .await?;
                Ok(format_send_room_result(
                    &target,
                    &sent.message.id,
                    &sent.deliveries,
                ))
            }
            CommsAction::Dm {
                target,
                content,
                streaming_behavior,
            } => {
                require_message_within_limit(&content)?;
                let sent = self
                    .store
                    .send_dm(&ctx.agent_id, &target, &content, streaming_behavior)
                    .await?;
                Ok(format_dm_result(&target, &sent.message.id, &sent.delivery))
            }
            CommsAction::ListAgents => {
                let agents = self.store.list_agents(&ctx.agent_id).await?;
                if agents.is_empty() {
                    return Ok(CommsResult::ok("No other agents online."));
                }
                self.features.refresh_agent_details(&agents, &ctx.agent_id);
                let namer = self.namer_for(ctx).await?;
                let own_version = self.host.own_package_version();
                let wmc_version = self.host.wire_mesh_core_version();
                let cc_version = self.features.get_cc_peer_version();

                let mut agent_names_beside_id = OrderedMap::default();
                let mut cached_details = OrderedMap::default();
                let mut versions = OrderedMap::default();

                for agent in &agents {
                    let label = namer.format(
                        &agent.id,
                        &NameOptions {
                            self_name: Some(agent.name.clone()),
                            beside_full_id: true,
                        },
                    );
                    agent_names_beside_id.set(agent.id.clone(), label);
                    if let Some(asked) = self.features.cached_agent_details(&agent.id) {
                        cached_details.set(agent.id.clone(), asked);
                    }
                    let is_self = agent.id == ctx.agent_id;
                    let ver = if is_self {
                        PeerVersions {
                            agent_comms: Some(own_version.clone()),
                            wire_mesh_core: Some(wmc_version.clone()),
                            cc_peer: cc_version.clone(),
                        }
                    } else {
                        PeerVersions {
                            agent_comms: self.features.get_peer_agent_comms_version(&agent.id),
                            wire_mesh_core: self
                                .features
                                .get_peer_wire_mesh_core_version(&agent.id),
                            cc_peer: self.features.get_peer_cc_peer_version(&agent.id),
                        }
                    };
                    versions.set(agent.id.clone(), ver);
                }

                let machines = self.features.list_agent_machines().await;
                let own_machine = self.features.get_machine_id();
                let mut machine_labels = OrderedMap::default();
                let default_opts = NameOptions::default();
                if let Some(map) = &machines {
                    for (_, machine_id) in map.iter() {
                        if machine_labels.get(machine_id).is_none() {
                            machine_labels
                                .set(machine_id.clone(), namer.format(machine_id, &default_opts));
                        }
                    }
                }
                if let Some(own_id) = &own_machine
                    && machine_labels.get(own_id).is_none()
                {
                    machine_labels.set(own_id.clone(), namer.format(own_id, &default_opts));
                }

                Ok(render_agent_list(&RenderAgentListInput {
                    agents,
                    self_id: ctx.agent_id.clone(),
                    home_dir: self.host.home_dir_env(),
                    agent_names_beside_id,
                    cached_details,
                    versions,
                    machines,
                    own_machine,
                    machine_labels,
                })
                .into())
            }
            CommsAction::ReadRoom { room, since } => {
                let messages = self
                    .store
                    .read_room_messages(&room, since.as_deref())
                    .await?;
                Ok(format_read_room_result(&messages))
            }
            CommsAction::Invite { room, agent } => {
                self.store
                    .invite_to_room(&room, &agent, &ctx.agent_id)
                    .await?;
                Ok(format_invite_result(&agent, &room))
            }
            CommsAction::DeclineInvite { room, reason } => {
                self.store
                    .decline_invite(&room, &ctx.agent_id, &reason)
                    .await?;
                Ok(format_decline_invite_result(&room))
            }
            CommsAction::Kick { room, agent } => {
                self.store
                    .kick_from_room(&room, &agent, &ctx.agent_id)
                    .await?;
                Ok(format_kick_result(&agent, &room))
            }
            CommsAction::DestroyRoom { room } => {
                self.store.destroy_room(&room, &ctx.agent_id).await?;
                Ok(format_destroy_room_result(&room))
            }
            CommsAction::MeshConnect { host, port, .. } => {
                match self.features.connect_to_remote(&host, port).await {
                    None => Ok(not_mesh_backed("mesh_connect")),
                    Some(Ok(())) => Ok(CommsResult::ok(format_mesh_connect_result(&host, port))),
                    Some(Err(err)) => Ok(format_mesh_action_error("connect", &err.to_string())),
                }
            }
            CommsAction::MeshAccept { connection_id } => {
                match self.features.accept_connection(&connection_id).await {
                    None => Ok(not_mesh_backed("mesh_accept")),
                    Some(Ok(())) => Ok(CommsResult::ok(format_mesh_accept_result(&connection_id))),
                    Some(Err(err)) => Ok(format_mesh_action_error("accept", &err.to_string())),
                }
            }
            CommsAction::MeshReject {
                connection_id,
                reason,
            } => match self
                .features
                .reject_connection(&connection_id, &reason)
                .await
            {
                None => Ok(not_mesh_backed("mesh_reject")),
                Some(Ok(())) => Ok(CommsResult::ok(format_mesh_reject_result(
                    &connection_id,
                    &reason,
                ))),
                Some(Err(err)) => Ok(format_mesh_action_error("reject", &err.to_string())),
            },
            CommsAction::MeshPending => match self.features.list_pending_connections() {
                None => Ok(not_mesh_backed("mesh_pending")),
                Some(list) => Ok(format_mesh_pending_result(&list)),
            },
            CommsAction::RoomAccept { room, requester_id } => {
                match self.features.accept_room_join(&room, &requester_id) {
                    None => Ok(not_mesh_backed("room_accept")),
                    Some(Ok(())) => Ok(CommsResult::ok(format_room_accept_result(
                        &room,
                        &requester_id,
                    ))),
                    Some(Err(err)) => Ok(format_mesh_action_error("accept", &err.to_string())),
                }
            }
            CommsAction::RoomReject {
                room,
                requester_id,
                reason,
            } => match self
                .features
                .reject_room_join(&room, &requester_id, reason.as_deref())
            {
                None => Ok(not_mesh_backed("room_reject")),
                Some(Ok(())) => Ok(CommsResult::ok(format_room_reject_result(
                    &room,
                    &requester_id,
                ))),
                Some(Err(err)) => Ok(format_mesh_action_error("reject", &err.to_string())),
            },
            CommsAction::RoomPending => match self.features.list_pending_room_joins() {
                None => Ok(not_mesh_backed("room_pending")),
                Some(list) => Ok(format_room_pending_result(&list)),
            },
            CommsAction::CapabilityAccept {
                request_id,
                expires,
                delegations_remaining,
                capability,
            } => match self
                .features
                .accept_capability_request(
                    &request_id,
                    expires,
                    delegations_remaining,
                    capability.as_deref(),
                )
                .await
            {
                None => Ok(not_mesh_backed("capability_accept")),
                Some(Ok(())) => Ok(CommsResult::ok(format_capability_accept_result(
                    &request_id,
                ))),
                Some(Err(err)) => Ok(format_mesh_action_error("accept", &err.to_string())),
            },
            CommsAction::CapabilityReject { request_id, reason } => {
                match self
                    .features
                    .reject_capability_request(&request_id, reason.as_deref())
                    .await
                {
                    None => Ok(not_mesh_backed("capability_reject")),
                    Some(Ok(())) => Ok(CommsResult::ok(format_capability_reject_result(
                        &request_id,
                    ))),
                    Some(Err(err)) => Ok(format_mesh_action_error("reject", &err.to_string())),
                }
            }
            CommsAction::CapabilityPending => {
                match self.features.list_pending_capability_requests() {
                    None => Ok(not_mesh_backed("capability_pending")),
                    Some(list) => Ok(format_capability_pending_result(&list)),
                }
            }
            CommsAction::MeshDiscover { method } => {
                let Some(discovery) = self.options.discovery else {
                    return Ok(discovery_unavailable());
                };
                let meshes = discovery.discover(method.as_deref()).await?;
                Ok(format_mesh_discover_result(&meshes))
            }
            CommsAction::MeshAdvertise {
                method,
                name,
                port,
                adapter,
            } => {
                let Some(discovery) = self.options.discovery else {
                    return Ok(discovery_unavailable());
                };
                let resolved_port = port.unwrap_or(DEFAULT_MESH_COORDINATOR_PORT);
                let id = discovery
                    .advertise(&method, &name, resolved_port, adapter.as_deref())
                    .await?;
                Ok(format_mesh_advertise_result(
                    &name,
                    &method,
                    resolved_port,
                    &id,
                ))
            }
            CommsAction::MeshUnadvertise { id } => {
                let Some(discovery) = self.options.discovery else {
                    return Ok(discovery_unavailable());
                };
                discovery.stop_advertising(&id).await?;
                Ok(format_mesh_unadvertise_result(&id))
            }
            CommsAction::MeshInterfaces => match self.features.get_network_interfaces() {
                None => Ok(not_mesh_backed("mesh_interfaces")),
                Some(interfaces) => Ok(format_mesh_interfaces_result(&interfaces)),
            },
            CommsAction::LanWebUis => match self.features.list_lan_web_uis() {
                None => Ok(format_lan_web_uis_action(None).into()),
                Some(entries) => {
                    let namer = self.namer_for(ctx).await?;
                    let beside = NameOptions {
                        self_name: None,
                        beside_full_id: true,
                    };
                    let pairs: Vec<(LanWebUiEntry, String)> = entries
                        .into_iter()
                        .map(|entry| {
                            let label = namer.format(&entry.peer_id, &beside);
                            (entry, label)
                        })
                        .collect();
                    Ok(format_lan_web_uis_action(Some(&pairs)).into())
                }
            },
            CommsAction::MeshListen { host, port, policy } => {
                let valid_policy = match validate_listener_policy(policy.as_deref()) {
                    Ok(p) => p,
                    Err(res) => return Ok(res),
                };
                match self
                    .features
                    .add_listener(&host, port.unwrap_or(0.0), valid_policy)
                    .await
                {
                    None => Ok(not_mesh_backed("mesh_listen")),
                    Some(Ok(id)) => Ok(CommsResult::ok(format_mesh_listen_result(
                        &id,
                        &host,
                        port,
                        valid_policy,
                    ))),
                    Some(Err(err)) => {
                        Ok(format_mesh_action_error("add listener", &err.to_string()))
                    }
                }
            }
            CommsAction::MeshUnlisten { id } => match self.features.remove_listener(&id).await {
                None => Ok(not_mesh_backed("mesh_unlisten")),
                Some(Ok(())) => Ok(CommsResult::ok(format_mesh_unlisten_result(&id))),
                Some(Err(err)) => Ok(format_mesh_action_error(
                    "remove listener",
                    &err.to_string(),
                )),
            },
            CommsAction::MeshListeners => match self.features.list_listeners() {
                None => Ok(not_mesh_backed("mesh_listeners")),
                Some(list) => Ok(format_mesh_listeners_result(&list)),
            },
            CommsAction::MeshSetVisibility {
                visibility,
                adapter,
            } => match self
                .features
                .set_visibility(visibility, adapter.as_deref())
                .await
            {
                None => Ok(visibility_unavailable()),
                Some(res) => {
                    res?;
                    Ok(format_mesh_set_visibility_result(
                        mesh_visibility_str(visibility),
                        adapter.as_deref(),
                    ))
                }
            },
            CommsAction::MeshGetVisibility => match self.features.get_visibility() {
                None => Ok(visibility_unavailable()),
                Some(vis) => Ok(format_mesh_get_visibility_result(mesh_visibility_str(vis))),
            },
            CommsAction::MeshGraph => match self.features.mesh_graph() {
                None => Ok(not_mesh_backed("mesh_graph")),
                Some(res) => {
                    let graph = res?;
                    let namer = self.namer_for(ctx).await?;
                    Ok(format_mesh_graph_with_namer(&graph, |id, opts| {
                        namer.format(id, opts)
                    }))
                }
            },
            CommsAction::MeshTrace { target, timeout_ms } => {
                match self.features.mesh_trace(&target, timeout_ms).await {
                    None => Ok(not_mesh_backed("mesh_trace")),
                    Some(Ok(trace)) => match format_mesh_trace_result(&target, &trace) {
                        Ok(msg) => Ok(CommsResult::ok(msg)),
                        Err(err) => Ok(format_mesh_action_error(&format!("trace {target}"), &err)),
                    },
                    Some(Err(err)) => Ok(format_mesh_action_error(
                        &format!("trace {target}"),
                        &err.to_string(),
                    )),
                }
            }
            CommsAction::GatewayTrust {
                device,
                principal,
                machine,
            } => {
                let target = match validate_gateway_trust_input(&device, principal, machine) {
                    Ok(t) => t,
                    Err(res) => return Ok(res),
                };
                let applied = match target {
                    GatewayTrustTarget::Machine => {
                        self.features.add_trusted_gateway_machine(&device)
                    }
                    GatewayTrustTarget::Principal => {
                        self.features.add_trusted_gateway_principal(&device)
                    }
                    GatewayTrustTarget::Device => self.features.add_trusted_gateway(&device),
                };
                if applied.is_none() {
                    return Ok(gateway_trust_unavailable());
                }
                Ok(format_gateway_trust_result(target, &device))
            }
            CommsAction::GatewayUntrust {
                device,
                principal,
                machine,
            } => {
                let listed = if machine == Some(true) {
                    self.features.list_trusted_gateway_machines()
                } else if principal == Some(true) {
                    self.features.list_trusted_gateway_principals()
                } else {
                    self.features.list_trusted_gateways()
                }
                .unwrap_or_default();
                let target =
                    match validate_gateway_untrust_input(&device, principal, machine, &listed) {
                        Ok(t) => t,
                        Err(res) => return Ok(res),
                    };
                let applied = match target {
                    GatewayTrustTarget::Machine => {
                        self.features.remove_trusted_gateway_machine(&device)
                    }
                    GatewayTrustTarget::Principal => {
                        self.features.remove_trusted_gateway_principal(&device)
                    }
                    GatewayTrustTarget::Device => self.features.remove_trusted_gateway(&device),
                };
                if applied.is_none() {
                    return Ok(gateway_trust_unavailable());
                }
                Ok(format_gateway_untrust_result(target, &device))
            }
            CommsAction::GatewayListTrusted => {
                let Some(devices) = self.features.list_trusted_gateways() else {
                    return Ok(gateway_trust_unavailable());
                };
                let principals = self
                    .features
                    .list_trusted_gateway_principals()
                    .unwrap_or_default();
                let machines = self
                    .features
                    .list_trusted_gateway_machines()
                    .unwrap_or_default();
                let members = self.features.list_verified_members().unwrap_or_default();
                let namer = self.namer_for(ctx).await?;
                Ok(format_gateway_list_trusted_with_namer(
                    &devices,
                    &principals,
                    &machines,
                    &members,
                    |id, opts| namer.format(id, opts),
                ))
            }
            CommsAction::PetnameSet { device, name } => {
                let Some(naming) = self.options.naming else {
                    return Ok(naming_unavailable().into());
                };
                let label = naming.set_petname(&device, &name)?;
                Ok(format_petname_set(&device, &label).into())
            }
            CommsAction::PetnameClear { device } => {
                let Some(naming) = self.options.naming else {
                    return Ok(naming_unavailable().into());
                };
                let cleared = naming.clear_petname(&device)?;
                Ok(format_petname_clear(&device, cleared).into())
            }
            CommsAction::PetnameList => {
                let Some(naming) = self.options.naming else {
                    return Ok(naming_unavailable().into());
                };
                let namer = self.namer_for(ctx).await?;
                let beside = NameOptions {
                    self_name: None,
                    beside_full_id: true,
                };
                let entries: Vec<(String, String)> = naming
                    .list_petnames()
                    .into_iter()
                    .map(|(id, _)| {
                        let formatted = namer.format(&id, &beside);
                        (id, formatted)
                    })
                    .collect();
                Ok(format_petname_list(&entries).into())
            }
            CommsAction::MachineName { name } => {
                let Some(naming) = self.options.naming else {
                    return Ok(naming_unavailable().into());
                };
                let stored = naming.set_machine_name(name.as_deref()).await?;
                Ok(format_machine_name(stored.as_deref()).into())
            }
            CommsAction::PrincipalName { name } => {
                let Some(naming) = self.options.naming else {
                    return Ok(naming_unavailable().into());
                };
                let stored = naming.set_principal_name(name.as_deref()).await?;
                Ok(format_principal_name(stored.as_deref()).into())
            }
            CommsAction::DmAdmit { target, principal } => {
                let is_principal = principal == Some(true);
                let Some(res) = self
                    .features
                    .admit_agent_for_dm(&target, Some(dm_admit_delegation_depth(is_principal)))
                    .await
                else {
                    return Ok(grants_unavailable().into());
                };
                let grant = res?;
                Ok(format_dm_admit_result(&target, is_principal, &ctx.agent_id, &grant).into())
            }
            CommsAction::DmUseGrant { target, grant } => {
                if !self.features.has_present_dm_grant() {
                    return Ok(grants_unavailable().into());
                }
                let parsed = parse_dm_use_grant(&grant)?;
                match self.features.present_dm_grant(&target, &parsed).await {
                    None => Ok(grants_unavailable().into()),
                    Some(res) => {
                        res?;
                        Ok(format_dm_use_grant_result(&target).into())
                    }
                }
            }
            CommsAction::DmRevoke { target } => {
                let Some(res) = self.features.revoke_agent_dm_access(&target).await else {
                    return Ok(grants_unavailable().into());
                };
                let unreadable = res?;
                Ok(format_dm_revoke_result(&target, unreadable).into())
            }
            CommsAction::GatewayGenerateConnectionCode {
                ttl_ms,
                private_key,
                passphrase,
            } => match self
                .features
                .generate_connection_code(ttl_ms, private_key.as_deref(), passphrase.as_deref())
                .await
            {
                None => Ok(connection_codes_unavailable()),
                Some(Ok(code)) => match format_generate_connection_code_result(&code) {
                    Ok(content) => Ok(CommsResult::ok(content)),
                    Err(err) => Ok(format_mesh_action_error("generate connection code", &err)),
                },
                Some(Err(err)) => Ok(format_mesh_action_error(
                    "generate connection code",
                    &err.to_string(),
                )),
            },
            CommsAction::GatewayRedeemConnectionCode {
                code,
                expires_at,
                device,
                signature,
                public_key,
                fingerprint,
            } => {
                if !self.features.has_redeem_connection_code() {
                    return Ok(connection_codes_unavailable());
                }
                if signature.is_none() {
                    return Ok(format_redeem_refusal(
                        "This connection code is not signed. An unsigned code names whatever device its text says, whoever wrote it, so this tool does not redeem one.",
                    ));
                }
                if public_key.is_none() && fingerprint.is_none() {
                    return Ok(format_redeem_refusal(
                        "This connection code is signed, but no publicKey or fingerprint was supplied to say whose signature to accept, and a signature checked against no one proves nothing.",
                    ));
                }
                let candidate = ConnectionCode {
                    code,
                    expires_at,
                    device_id: device,
                    signature,
                };
                let mut resolved_key = public_key;
                if candidate.signature.is_some()
                    && resolved_key.is_none()
                    && let Some(fp) = fingerprint.as_deref()
                {
                    match self.host.fetch_pgp_public_key_by_fingerprint(fp).await {
                        Ok(armored) => resolved_key = Some(armored),
                        Err(msg) => return Ok(format_pgp_fetch_error(fp, &msg)),
                    }
                }
                match self
                    .features
                    .redeem_connection_code(
                        &candidate,
                        resolved_key.as_deref(),
                        fingerprint.as_deref(),
                    )
                    .await
                {
                    None => Ok(connection_codes_unavailable()),
                    Some(Ok(res)) => {
                        Ok(CommsResult::ok(format_redeem_connection_code_result(&res)))
                    }
                    Some(Err(err)) => Ok(format_mesh_action_error(
                        "redeem connection code",
                        &err.to_string(),
                    )),
                }
            }
            CommsAction::QueryVersion { device } => {
                let outcome = self.features.query_version(&device).await;
                let res = match outcome {
                    None => handle_query_version(None, &device),
                    Some(Ok(ref v)) => handle_query_version(Some(Ok(v.as_str())), &device),
                    Some(Err(ref e)) => handle_query_version(Some(Err(e.as_str())), &device),
                };
                Ok(res.into())
            }
        }
    }
}

/// Ensures unused imports check does not fail if `CommsError` is referenced by docs/types only.
const _: fn(&CommsError) -> &str = |err| &err.code;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use agent_comms_types::{CODE_MESSAGE_TOO_LARGE, Room, RoomType, Visibility};

    use super::*;
    use crate::comms_store::{CommsStore, SyncCommsStore};
    use crate::file_store::FileStore;
    use crate::host::MemoryHost;
    use crate::message_limits::MAX_MESSAGE_BYTES;
    use crate::wire_mesh_bridge::block_on_ready;

    struct TestToolHost {
        fetched_fp: RefCell<Vec<String>>,
        pgp_result: Result<String, String>,
    }

    impl Default for TestToolHost {
        fn default() -> Self {
            Self {
                fetched_fp: RefCell::new(Vec::new()),
                pgp_result: Ok("ARMORED-KEY".to_owned()),
            }
        }
    }

    #[async_trait::async_trait(?Send)]
    impl ToolHost for TestToolHost {
        fn own_package_version(&self) -> String {
            "0.25.0".to_owned()
        }

        fn wire_mesh_core_version(&self) -> String {
            "0.9.0".to_owned()
        }

        fn home_dir_env(&self) -> String {
            "/home/test".to_owned()
        }

        async fn fetch_pgp_public_key_by_fingerprint(
            &self,
            fingerprint: &str,
        ) -> Result<String, String> {
            self.fetched_fp.borrow_mut().push(fingerprint.to_owned());
            self.pgp_result.clone()
        }
    }

    struct FakeMeshFeatures {
        trace_result: Option<Result<MeshTraceResultInput, StoreError>>,
        redeem_result: Option<Result<RedeemConnectionCodeResult, StoreError>>,
        redeemed_key: RefCell<Option<String>>,
        add_listener_err: Option<StoreError>,
    }

    impl Default for FakeMeshFeatures {
        fn default() -> Self {
            Self {
                trace_result: None,
                redeem_result: None,
                redeemed_key: RefCell::new(None),
                add_listener_err: None,
            }
        }
    }

    #[async_trait::async_trait(?Send)]
    impl MeshOnlyFeatures for FakeMeshFeatures {
        async fn add_listener(
            &self,
            _host: &str,
            _port: f64,
            _policy: &str,
        ) -> Option<Result<String, StoreError>> {
            if let Some(err) = &self.add_listener_err {
                return Some(Err(err.clone()));
            }
            Some(Ok("l-1".to_owned()))
        }

        fn has_redeem_connection_code(&self) -> bool {
            self.redeem_result.is_some()
        }

        async fn redeem_connection_code(
            &self,
            _candidate: &ConnectionCode,
            public_key_armored: Option<&str>,
            _expected_fingerprint: Option<&str>,
        ) -> Option<Result<RedeemConnectionCodeResult, StoreError>> {
            *self.redeemed_key.borrow_mut() = public_key_armored.map(str::to_owned);
            self.redeem_result.clone()
        }

        async fn mesh_trace(
            &self,
            _target: &str,
            _timeout_ms: Option<f64>,
        ) -> Option<Result<MeshTraceResultInput, StoreError>> {
            self.trace_result.clone()
        }
    }

    #[test]
    fn handles_core_actions_message_limit_and_unknown_json() {
        let host = MemoryHost::new("/home/test", "box", 11);
        let file_store = FileStore::new(&host, None).expect("file store");
        file_store.init().expect("init");
        let async_store = SyncCommsStore(&file_store);
        let tool_host = TestToolHost::default();
        let tool = CommsTool::new(
            &async_store,
            &NoMeshFeatures,
            &tool_host,
            CommsToolOptions::default(),
        );

        let reg = file_store
            .register_agent(RegisterAgentOptions {
                name: "alpha".to_owned(),
                harness: "pi".to_owned(),
                cwd: "/home/test/repo".to_owned(),
                pid: 11,
                visibility: Visibility::Visible,
                tags: vec!["one".to_owned()],
            })
            .expect("register");
        let ctx = CommsContext {
            agent_id: reg.id.clone(),
            harness: "pi".to_owned(),
            cwd: "/home/test/repo".to_owned(),
            pid: 11,
        };

        let room: Room = file_store
            .create_room(CreateRoomOptions {
                name: "dev".to_owned(),
                r#type: RoomType::Public,
                owner: reg.id.clone(),
                description: "Dev chat".to_owned(),
            })
            .expect("create room");

        // Enforces 1 MiB limit before calling store.send_room_message
        let too_big = "x".repeat(MAX_MESSAGE_BYTES + 1);
        let limit_res = block_on_ready(tool.handle(
            &ctx,
            CommsAction::Send {
                target: room.id.clone(),
                content: too_big,
                reply_to: None,
                streaming_behavior: None,
            },
        ))
        .expect("ready");
        assert!(limit_res.is_error);
        assert!(limit_res.content.contains(CODE_MESSAGE_TOO_LARGE));
        assert!(
            file_store
                .read_room_messages(&room.id, None)
                .expect("read")
                .is_empty()
        );

        // `web_url` default is not_running
        let web_res = block_on_ready(tool.handle(&ctx, CommsAction::WebUrl)).expect("ready");
        assert_eq!(web_res, CommsResult::err("Web UI is not running."));

        // Unknown JSON action truncates preview to 100 UTF-16 code units
        let long_unknown = serde_json::json!({ "action": "x".repeat(150) });
        let unknown_res = block_on_ready(tool.handle_json(&ctx, &long_unknown)).expect("ready");
        assert!(unknown_res.is_error);
        assert!(
            unknown_res
                .content
                .starts_with("Unknown action: {\"action\":\"")
        );
        assert_eq!(
            unknown_res.content.encode_utf16().count(),
            "Unknown action: ".len() + 100
        );

        // Mesh-only action returns uniform notMeshBacked error
        let mesh_res = block_on_ready(tool.handle(&ctx, CommsAction::MeshPending)).expect("ready");
        assert_eq!(
            mesh_res,
            CommsResult::err(
                "mesh_pending requires a mesh-backed store (this session is running on FileStore)"
            )
        );
    }

    #[test]
    fn mesh_actions_wrap_comms_errors_as_failed_to_and_fetch_pgp_on_fingerprint() {
        let host = MemoryHost::new("/home/test", "box", 12);
        let file_store = FileStore::new(&host, None).expect("file store");
        let async_store = SyncCommsStore(&file_store);
        let tool_host = TestToolHost::default();
        let features = FakeMeshFeatures {
            add_listener_err: Some(StoreError::Comms(CommsError::new(
                "only coordinator can add listeners",
                "NOT_COORDINATOR",
            ))),
            redeem_result: Some(Ok(RedeemConnectionCodeResult {
                device_id: "aa".repeat(32),
                fingerprint: Some("ABCD1234".to_owned()),
            })),
            ..FakeMeshFeatures::default()
        };
        let tool = CommsTool::new(
            &async_store,
            &features,
            &tool_host,
            CommsToolOptions::default(),
        );
        let ctx = CommsContext {
            agent_id: "agent-1".to_owned(),
            harness: "pi".to_owned(),
            cwd: "/home/test/repo".to_owned(),
            pid: 12,
        };

        // Even a CommsError inside mesh_listen becomes "Failed to add listener: ..."
        let listen_res = block_on_ready(tool.handle(
            &ctx,
            CommsAction::MeshListen {
                host: "127.0.0.1".to_owned(),
                port: None,
                policy: Some("full".to_owned()),
            },
        ))
        .expect("ready");
        assert_eq!(
            listen_res,
            CommsResult::err("Failed to add listener: only coordinator can add listeners")
        );

        // Unsigned code is refused without fetching keyserver or redeeming
        let unsigned_res = block_on_ready(tool.handle(
            &ctx,
            CommsAction::GatewayRedeemConnectionCode {
                code: "code-1".to_owned(),
                expires_at: "2026-02-02T01:00:00.000Z".to_owned(),
                device: "aa".repeat(32),
                signature: None,
                public_key: None,
                fingerprint: Some("ABCD1234".to_owned()),
            },
        ))
        .expect("ready");
        assert!(unsigned_res.is_error);
        assert!(unsigned_res.content.contains("agent-comms gateway redeem"));
        assert!(tool_host.fetched_fp.borrow().is_empty());

        // Signed code without publicKey or fingerprint is refused without redeeming
        let unpinned_res = block_on_ready(tool.handle(
            &ctx,
            CommsAction::GatewayRedeemConnectionCode {
                code: "code-1b".to_owned(),
                expires_at: "2026-02-02T01:00:00.000Z".to_owned(),
                device: "aa".repeat(32),
                signature: Some("SIG".to_owned()),
                public_key: None,
                fingerprint: None,
            },
        ))
        .expect("ready");
        assert!(unpinned_res.is_error);
        assert!(unpinned_res.content.contains("agent-comms gateway redeem"));
        assert!(tool_host.fetched_fp.borrow().is_empty());

        // Signed code with fingerprint and no public_key fetches PGP key first
        let signed_res = block_on_ready(tool.handle(
            &ctx,
            CommsAction::GatewayRedeemConnectionCode {
                code: "code-2".to_owned(),
                expires_at: "2026-02-02T01:00:00.000Z".to_owned(),
                device: "aa".repeat(32),
                signature: Some("SIG".to_owned()),
                public_key: None,
                fingerprint: Some("ABCD1234".to_owned()),
            },
        ))
        .expect("ready");
        assert!(!signed_res.is_error);
        assert_eq!(*tool_host.fetched_fp.borrow(), vec!["ABCD1234".to_owned()]);
        assert_eq!(
            features.redeemed_key.borrow().as_deref(),
            Some("ARMORED-KEY")
        );
    }

    #[test]
    fn update_and_whoami_render_versions_names_and_capped_stalled_logs() {
        let host = MemoryHost::new("/home/test", "box", 13);
        let file_store = FileStore::new(&host, None).expect("file store");
        file_store.init().expect("init");
        let async_store = SyncCommsStore(&file_store);
        let tool_host = TestToolHost::default();
        let logs: Vec<StalledLedgerLog> = (0..10)
            .map(|i| StalledLedgerLog {
                log: format!("l-{i}"),
                local_head: i,
                announced_head: i + 1,
                rounds: 3,
            })
            .collect();
        let tool = CommsTool::new(
            &async_store,
            &NoMeshFeatures,
            &tool_host,
            CommsToolOptions {
                get_newer_version_if_any: Some(Box::new(|| Some("0.26.0".to_owned()))),
                get_unreadable_ledger_entries: Some(Box::new(|| 2)),
                get_stalled_ledger_logs: Some(Box::new(move || logs.clone())),
                ..CommsToolOptions::default()
            },
        );
        let reg = file_store
            .register_agent(RegisterAgentOptions {
                name: "alpha".to_owned(),
                harness: "pi".to_owned(),
                cwd: "/home/test/repo".to_owned(),
                pid: 13,
                visibility: Visibility::Visible,
                tags: vec![],
            })
            .expect("register");
        let ctx = CommsContext {
            agent_id: reg.id.clone(),
            harness: "pi".to_owned(),
            cwd: "/home/test/repo".to_owned(),
            pid: 13,
        };

        let updated = block_on_ready(tool.handle(
            &ctx,
            CommsAction::Update {
                visibility: Some(Visibility::Hidden),
                status: None,
                name: None,
                tags: None,
            },
        ))
        .expect("ready");
        assert!(!updated.is_error);
        assert!(
            updated
                .content
                .contains("version=0.25.0, wireMeshCore=0.9.0")
        );
        assert!(
            updated
                .content
                .contains("Account ledger: 2 unreadable entries")
        );
        assert!(
            updated
                .content
                .contains("Account ledger: 2 more logs are behind")
        );
        assert!(
            updated
                .content
                .contains("Update available: 0.26.0 (running 0.25.0)")
        );

        let whoami = block_on_ready(tool.handle(&ctx, CommsAction::Whoami)).expect("ready");
        assert!(!whoami.is_error);
        assert!(whoami.content.contains("Wire-mesh-core: 0.9.0"));
        assert!(!whoami.content.contains("Cc-peer:"));
        assert!(whoami.content.contains("Tags: (none)"));
        assert!(!whoami.content.contains("unreadable entries"));
    }
}
