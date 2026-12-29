//! Transport event dispatch, quarantine gating, coordinator claim handling,
//! state-sync intake, and gossip directory admission for [`MeshNode`].

use std::collections::{HashMap, HashSet};

use agent_comms_types::{
    AgentStatus, MeshMessage, MeshStatePatch, PeerInfo, SerialisedState, format_iso_timestamp_ms,
};
use serde_json::{Map, Value};
use wire_mesh_kernel::wire::transport::CoordinatorFrame;

use crate::agent_registry::KnownDeviceAdvert;
use crate::connection_approval::InboundConnectionRequest;
use crate::coordinator_role::{DeparturePlan, HandleClaimPlan};
use crate::delivery_engine::DeliveryTokenEnv;
use crate::directory_admission::{MAX_VERIFICATIONS_PER_BATCH, ProofCheckDecision, stays_admitted};
use crate::gateway_trust::{FileGatewayTrustBackend, GroupKind, Voucher};
use crate::gossip_directory::find_presence_advert;
use crate::host::Host;
use crate::ordered_json::OrderedJsonObject;
use crate::peer_lifecycle::{
    HandleDataMessagePlan, build_introduced_peer, plan_peer_list_dials, should_dial_joined_peer,
    should_retire_departed_agent, state_to_share,
};
use crate::state_intake::{AgentSlotsBackend, StateSender};

use super::{
    ManageResponseOutcome, MeshEffect, MeshNode, QuarantineDecision, TransportEvent,
    decide_quarantined_frame, normalise_error_message,
};

struct NodeSlotsBackend<'a> {
    own_id: String,
    delivery: &'a mut crate::delivery_engine::DeliveryEngineCore,
}

impl AgentSlotsBackend for NodeSlotsBackend<'_> {
    fn has_agent(&self, agent_id: &str) -> bool {
        self.delivery.agents.contains_key(agent_id)
    }

    fn agent_count(&self) -> usize {
        self.delivery.agents.len()
    }

    fn is_offline_agent(&self, agent_id: &str) -> bool {
        self.delivery
            .agents
            .get(agent_id)
            .is_some_and(|a| a.status == AgentStatus::Offline)
    }

    fn own_id(&self) -> String {
        self.own_id.clone()
    }

    fn evict_first_matching(
        &mut self,
        keep: &HashSet<String>,
        own_id: &str,
        source_filter: Option<&HashMap<String, String>>,
        source: Option<&str>,
    ) -> Option<String> {
        let candidate = self
            .delivery
            .agents
            .offline_oldest_first()
            .iter()
            .find(|id| {
                id.as_str() != own_id
                    && !keep.contains(id.as_str())
                    && match (source_filter, source) {
                        (Some(map), Some(src)) => {
                            map.get(id.as_str()).map(String::as_str) == Some(src)
                        }
                        _ => true,
                    }
            })
            .cloned()?;
        let _ = self.delivery.agents.delete(&candidate);
        let _ = self.delivery.delivery_queues.remove(&candidate);
        Some(candidate)
    }
}

/// Candidate gossip directory entry presented to [`MeshNode::admit_gossip_entries`].
#[derive(Clone, Debug)]
pub struct GossipDirectoryEntry {
    pub device_id: String,
    pub snapshot_seconds: i64,
    pub advert: Map<String, Value>,
    pub raw_advert: Value,
}

/// Verification proof candidate awaiting cryptographic check before batch admission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingProofVerification {
    pub cache_key: String,
    pub device_id: String,
    pub kind: GroupKind,
    pub proof: String,
}

/// Result of admitting local or hub-relayed gossip directory entries into [`MeshNode`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GossipAdmissionResult {
    pub accepted_devices: Vec<String>,
    pub pruned_devices: Vec<String>,
    pub pending_verifications: Vec<PendingProofVerification>,
    pub presence_effects_emitted: usize,
}

impl MeshNode {
    /// Registers a newly accepted peer session in quarantine (before `introduce` or `connect_request`).
    pub fn note_unapproved_session(&mut self, connection_id: impl Into<String>) {
        self.unapproved_sessions.insert(connection_id.into());
    }

    /// Evaluates one incoming manage request against quarantine state, updating quarantine tracking
    /// and emitting concrete effects (`RespondManageRequest`, `PromoteSession`, `SchedulePendingConnectionTimeout`, `CloseSession`, etc.).
    pub fn handle_quarantined_frame(
        &mut self,
        host: &dyn Host,
        connection_id: &str,
        request_id: u64,
        command: &Value,
        machine_local: bool,
    ) -> (QuarantineDecision, Vec<MeshEffect>) {
        let approved = !self.unapproved_sessions.contains(connection_id);
        let decision = decide_quarantined_frame(
            self.shut_down,
            approved,
            command,
            self.options.pending_connection_timeout_ms,
        )
        .on_session(machine_local);
        let mut effects = Vec::new();
        match &decision {
            QuarantineDecision::Stop | QuarantineDecision::RouteLocalRequest => {}
            QuarantineDecision::RespondOkAndContinue => {
                effects.push(MeshEffect::RespondManageRequest {
                    request_id,
                    outcome: ManageResponseOutcome {
                        result: "ok".to_owned(),
                        code: None,
                        message: None,
                    },
                });
            }
            QuarantineDecision::PromoteAndIntroduce { data_port } => {
                self.unapproved_sessions.remove(connection_id);
                effects.push(MeshEffect::PromoteSession {
                    connection_id: connection_id.to_owned(),
                    machine_local,
                });
                effects.extend(self.handle_transport_event(
                    host,
                    TransportEvent::Introduction {
                        connection_id: connection_id.to_owned(),
                        peer_id: connection_id.to_owned(),
                        data_port: *data_port,
                    },
                ));
                effects.push(MeshEffect::RespondManageRequest {
                    request_id,
                    outcome: ManageResponseOutcome {
                        result: "ok".to_owned(),
                        code: None,
                        message: None,
                    },
                });
            }
            QuarantineDecision::HoldForApproval {
                data_port,
                name,
                fingerprint,
                timeout_ms,
            } => {
                effects.push(MeshEffect::SchedulePendingConnectionTimeout {
                    connection_id: connection_id.to_owned(),
                    timeout_ms: *timeout_ms,
                });
                effects.extend(self.handle_transport_event(
                    host,
                    TransportEvent::ConnectionRequest {
                        connection_id: connection_id.to_owned(),
                        request: InboundConnectionRequest {
                            peer_id: connection_id.to_owned(),
                            data_port: *data_port,
                            name: name.clone(),
                            fingerprint: fingerprint.clone(),
                        },
                    },
                ));
            }
            QuarantineDecision::RefuseNotApprovedAndClose => {
                effects.push(MeshEffect::RespondManageRequest {
                    request_id,
                    outcome: ManageResponseOutcome {
                        result: "error".to_owned(),
                        code: Some("not_approved".to_owned()),
                        message: None,
                    },
                });
                self.unapproved_sessions.remove(connection_id);
                effects.push(MeshEffect::CloseSession {
                    connection_id: connection_id.to_owned(),
                });
            }
        }
        (decision, effects)
    }

    /// Dispatches a transport event into the owning collaborator and returns resulting [`MeshEffect`]s.
    pub fn handle_transport_event(
        &mut self,
        host: &dyn Host,
        event: TransportEvent,
    ) -> Vec<MeshEffect> {
        let mut effects = Vec::new();
        match event {
            TransportEvent::Message {
                connection_id,
                message,
            } => self.on_data_message(host, &connection_id, &message, &mut effects),
            TransportEvent::PeerConnected {
                connection_id,
                info,
            } => self.on_peer_connected(&connection_id, &info, &mut effects),
            TransportEvent::PeerDisconnected { connection_id } => {
                self.on_peer_disconnected(host, &connection_id, &mut effects);
            }
            TransportEvent::Introduction {
                connection_id,
                peer_id,
                data_port,
            } => self.on_introduction(host, &connection_id, &peer_id, data_port, &mut effects),
            TransportEvent::PeerList { peers } => self.on_peer_list(&peers, &mut effects),
            TransportEvent::PeerJoined { peer } => self.on_peer_joined(&peer, &mut effects),
            TransportEvent::BecomeCoordinator { peer_list } => {
                self.on_become_coordinator(&peer_list, &mut effects);
            }
            TransportEvent::ConnectionRequest {
                connection_id,
                request,
            } => {
                let delivery_event = self
                    .connection_approval
                    .handle_connection_request(connection_id, request);
                let target = self.peer_id.clone();
                effects.extend(self.deliver(host, &target, delivery_event));
            }
            TransportEvent::Error { message } => {
                effects.push(MeshEffect::ReportError(normalise_error_message(&message)));
            }
            TransportEvent::RevocationAnnounce {
                token_id,
                issuer,
                revoked_at,
            } => {
                effects.push(MeshEffect::RecordRevocation {
                    token_id,
                    issuer,
                    revoked_at,
                });
            }
            TransportEvent::CoordinatorClaim {
                connection_id,
                frame,
            } => self.on_coordinator_claim(host, &connection_id, frame, &mut effects),
            TransportEvent::ElectionSessionEnrolled { connection_id } => {
                self.on_election_session_enrolled(host, &connection_id, &mut effects);
            }
            TransportEvent::ElectionSessionLost { connection_id } => {
                self.on_election_session_lost(&connection_id, &mut effects);
            }
            TransportEvent::PresenceAdvert {
                connection_id,
                status,
            } => {
                let slot = self.effective_slot().clone();
                let env = DeliveryTokenEnv {
                    slot_store: &self.slot_store,
                    host,
                    slot: &slot,
                };
                Self::push_delivery_effects(
                    self.delivery.handle_presence_advert(
                        &connection_id,
                        status,
                        &env,
                        host.now_ms(),
                    ),
                    &mut effects,
                );
            }
            TransportEvent::PeerUnreachable { peer } => {
                if self.peer_info.get(&peer.id).is_some() {
                    let _ = self.peer_info.remove(&peer.id);
                    if self.transport_coordinator_peer_id.as_deref() == Some(peer.id.as_str()) {
                        self.transport_coordinator_peer_id = None;
                    }
                    let backend = NodeSlotsBackend {
                        own_id: self.peer_id.clone(),
                        delivery: &mut self.delivery,
                    };
                    self.peer_lifecycle.forget_source(&peer.id, &backend);
                }
            }
            TransportEvent::DeviceReachable { device_hex } => {
                effects.push(MeshEffect::FlushPendingRoomRequests { device_hex });
            }
            TransportEvent::WebBeacon {
                peer_id,
                host: web_host,
                web_port,
            } => {
                let _ = self.record_web_beacon(host, peer_id, web_host, web_port);
            }
        }
        effects
    }

    fn on_peer_connected(
        &mut self,
        connection_id: &str,
        _info: &PeerInfo,
        effects: &mut Vec<MeshEffect>,
    ) {
        if !self.delivery.agents.is_empty()
            && let Ok(val) = serde_json::to_value(self.serialise())
            && let Ok(snap_obj) = serde_json::from_value::<OrderedJsonObject>(val)
        {
            let shared = state_to_share(
                snap_obj,
                &self.peer_id,
                self.transport_is_coordinator || self.coordinator_role.is_holder(),
            );
            if let Ok(state) =
                serde_json::to_value(&shared).and_then(serde_json::from_value::<SerialisedState>)
            {
                effects.push(MeshEffect::SendMeshMessage {
                    peer_id: connection_id.to_owned(),
                    message: MeshMessage::StateSync { state },
                });
            }
        }
        let peers: Vec<PeerInfo> = self.peer_info.iter().map(|(_, p)| p.clone()).collect();
        effects.push(MeshEffect::SendMeshMessage {
            peer_id: connection_id.to_owned(),
            message: MeshMessage::PeerList { peers },
        });
        effects.push(MeshEffect::FlushPendingRoomRequests {
            device_hex: connection_id.to_owned(),
        });
    }

    fn on_peer_disconnected(
        &mut self,
        host: &dyn Host,
        connection_id: &str,
        effects: &mut Vec<MeshEffect>,
    ) {
        let was_pending = self
            .connection_approval
            .reject_connection(connection_id)
            .is_ok();
        if was_pending {
            effects.push(MeshEffect::CancelPendingConnectionTimeout {
                connection_id: connection_id.to_owned(),
            });
            effects.push(MeshEffect::CloseSession {
                connection_id: connection_id.to_owned(),
            });
        }
        self.unapproved_sessions.remove(connection_id);
        self.election_peers.remove(connection_id);
        let _ = self.peer_info.remove(connection_id);
        if self.transport_coordinator_peer_id.as_deref() == Some(connection_id) {
            self.transport_coordinator_peer_id = None;
        }
        let departed_id = connection_id.to_owned();
        {
            let backend = NodeSlotsBackend {
                own_id: self.peer_id.clone(),
                delivery: &mut self.delivery,
            };
            self.peer_lifecycle.forget_source(&departed_id, &backend);
        }

        if self.coordinator_role.is_holder()
            && let Some(status) = self
                .delivery
                .agents
                .get(&departed_id)
                .map(|a| match a.status {
                    AgentStatus::Active => "active",
                    AgentStatus::Idle => "idle",
                    AgentStatus::Busy => "busy",
                    AgentStatus::Offline => "offline",
                })
            && should_retire_departed_agent(true, Some(status))
        {
            effects.extend(self.set_agent_offline(host, &departed_id));
        }

        let peer_id = self.peer_id.clone();
        match self
            .coordinator_role
            .handle_departure(&peer_id, &departed_id, &self.election_peers)
        {
            Ok(DeparturePlan::Ignore) => {}
            Ok(DeparturePlan::ClaimNow { frame }) => {
                effects.push(MeshEffect::BroadcastCoordinatorClaim(frame));
                self.sync_holding_transition(effects);
            }
            Ok(DeparturePlan::WaitForTakeover(schedule)) => {
                self.claim_wait_timer_gen = Some(schedule.generation);
                effects.push(MeshEffect::ScheduleClaimWaitTimer {
                    generation: schedule.generation,
                    wait_ms: schedule.wait_ms,
                });
            }
            Err(err) => effects.push(MeshEffect::ReportError(err)),
        }
    }

    fn on_introduction(
        &mut self,
        host: &dyn Host,
        connection_id: &str,
        peer_id: &str,
        data_port: f64,
        effects: &mut Vec<MeshEffect>,
    ) {
        let new_peer = build_introduced_peer(
            peer_id,
            data_port,
            &format_iso_timestamp_ms(host.now_ms() as i64),
        );
        self.peer_info.set(peer_id.to_owned(), new_peer.clone());
        let peers: Vec<PeerInfo> = self.peer_info.iter().map(|(_, p)| p.clone()).collect();
        effects.push(MeshEffect::SendMeshMessage {
            peer_id: connection_id.to_owned(),
            message: MeshMessage::PeerList { peers },
        });
        effects.push(MeshEffect::BroadcastMeshMessage {
            message: MeshMessage::PeerJoined {
                peer: new_peer.clone(),
            },
            await_after_transport_shutdown: false,
        });
        effects.push(MeshEffect::ConnectToPeer {
            peer: new_peer,
            self_peer_id: self.peer_id.clone(),
        });
    }

    fn on_peer_list(&mut self, peers: &[PeerInfo], effects: &mut Vec<MeshEffect>) {
        for peer in peers {
            self.peer_info.set(peer.id.clone(), peer.clone());
        }
        for planned in plan_peer_list_dials(&self.peer_id, peers) {
            let stored = self.peer_info.get(&planned.id).cloned().unwrap_or(planned);
            effects.push(MeshEffect::ConnectToPeer {
                peer: stored,
                self_peer_id: self.peer_id.clone(),
            });
        }
    }

    fn on_peer_joined(&mut self, peer: &PeerInfo, effects: &mut Vec<MeshEffect>) {
        self.peer_info.set(peer.id.clone(), peer.clone());
        if should_dial_joined_peer(&self.peer_id, &peer.id) {
            effects.push(MeshEffect::ConnectToPeer {
                peer: peer.clone(),
                self_peer_id: self.peer_id.clone(),
            });
        }
    }

    fn on_become_coordinator(&mut self, peer_list: &[PeerInfo], effects: &mut Vec<MeshEffect>) {
        self.transport_is_coordinator = true;
        self.transport_has_coordinator_connection = false;
        self.transport_coordinator_peer_id = None;
        for peer in peer_list {
            self.peer_info.set(peer.id.clone(), peer.clone());
        }
        effects.push(MeshEffect::BecomeCoordinator {
            port: self.options.coordinator_port,
        });
    }

    fn on_data_message(
        &mut self,
        host: &dyn Host,
        connection_id: &str,
        raw_message: &Value,
        effects: &mut Vec<MeshEffect>,
    ) {
        let Ok(msg_obj) = serde_json::from_value::<OrderedJsonObject>(raw_message.clone()) else {
            return;
        };
        let is_coord = self.transport_coordinator_peer_id.as_deref() == Some(connection_id)
            || self
                .coordinator_role
                .current()
                .is_some_and(|c| c.holder == connection_id);
        let sender = StateSender {
            id: connection_id.to_owned(),
            is_coordinator: is_coord,
        };
        let now_ms = host.now_ms() as i64;
        let own_id = self.peer_id.clone();

        let versions: HashMap<String, f64> = self
            .delivery
            .agents
            .iter()
            .map(|(k, v)| (k.to_owned(), v.version))
            .collect();
        let mut backend = NodeSlotsBackend {
            own_id: own_id.clone(),
            delivery: &mut self.delivery,
        };
        let plan = self.peer_lifecycle.handle_data_message_json(
            now_ms,
            &sender,
            &own_id,
            &msg_obj,
            &mut backend,
            |agent_id| versions.get(agent_id).copied(),
        );

        match plan {
            HandleDataMessagePlan::Noop => {}
            HandleDataMessagePlan::ApplyStateSync {
                value,
                refusal_warning,
            } => {
                if let Some(warning) = refusal_warning {
                    effects.push(MeshEffect::ReportError(warning));
                }
                if let Ok(state) =
                    serde_json::to_value(&value).and_then(serde_json::from_value::<SerialisedState>)
                {
                    effects.extend(self.apply_state_sync(&state));
                }
            }
            HandleDataMessagePlan::RefusedPatch { refusal_warning } => {
                if let Some(warning) = refusal_warning {
                    effects.push(MeshEffect::ReportError(warning));
                }
            }
            HandleDataMessagePlan::ApplyPatch => {
                if let Some(raw_patch) = raw_message.get("patch")
                    && let Ok(patch) = serde_json::from_value::<MeshStatePatch>(raw_patch.clone())
                {
                    effects.extend(self.apply_patch(patch));
                }
            }
        }
    }

    fn on_coordinator_claim(
        &mut self,
        host: &dyn Host,
        connection_id: &str,
        frame: CoordinatorFrame,
        effects: &mut Vec<MeshEffect>,
    ) {
        self.election_peers.insert(connection_id.to_owned());
        let peer_id = self.peer_id.clone();
        match self.coordinator_role.handle_claim(
            &peer_id,
            connection_id,
            frame,
            &self.election_peers,
        ) {
            Ok(HandleClaimPlan::Noop) => {}
            Ok(HandleClaimPlan::SetAside {
                schedule_pending_id,
                cancelled_pending_ids,
                wait_ms,
            }) => {
                for id in cancelled_pending_ids {
                    self.pending_claim_timers.remove(&id);
                    effects.push(MeshEffect::CancelPendingClaimTimer { pending_id: id });
                }
                if let Some(pending_id) = schedule_pending_id {
                    self.pending_claim_timers.insert(pending_id);
                    effects.push(MeshEffect::SchedulePendingClaimTimer {
                        pending_id,
                        wait_ms,
                    });
                }
            }
            Ok(HandleClaimPlan::Accepted {
                holder_hex,
                broadcast_frame,
            }) => {
                if self.claim_wait_timer_gen.take().is_some() {
                    effects.push(MeshEffect::CancelClaimWaitTimer);
                }
                self.release_deferred_for_holder(host, &holder_hex, effects);
                effects.push(MeshEffect::BroadcastCoordinatorClaim(broadcast_frame));
                self.sync_holding_transition(effects);
            }
            Ok(HandleClaimPlan::RetainedReply { reply_frame }) => {
                effects.push(MeshEffect::SendCoordinatorClaim {
                    peer_id: connection_id.to_owned(),
                    frame: reply_frame,
                });
                self.sync_holding_transition(effects);
            }
            Err(err) => effects.push(MeshEffect::ReportError(err)),
        }
    }

    /// Stops counting on a peer whose session failed. The peer itself may be well, so its role is not claimed at once as after a departure, but only if no session to it is made in the time a takeover is waited for.
    fn on_election_session_lost(&mut self, connection_id: &str, effects: &mut Vec<MeshEffect>) {
        self.election_peers.remove(connection_id);
        if let Some(schedule) = self.coordinator_role.wait_for_takeover_from(connection_id) {
            self.claim_wait_timer_gen = Some(schedule.generation);
            effects.push(MeshEffect::ScheduleClaimWaitTimer {
                generation: schedule.generation,
                wait_ms: schedule.wait_ms,
            });
        }
    }

    fn on_election_session_enrolled(
        &mut self,
        host: &dyn Host,
        connection_id: &str,
        effects: &mut Vec<MeshEffect>,
    ) {
        self.election_peers.insert(connection_id.to_owned());
        let plan = self
            .coordinator_role
            .announce_to_begin(connection_id, &self.election_peers);
        for id in plan.cancelled_pending_ids {
            self.pending_claim_timers.remove(&id);
            effects.push(MeshEffect::CancelPendingClaimTimer { pending_id: id });
        }
        if let Some(frame) = plan.current_frame {
            effects.push(MeshEffect::SendCoordinatorClaim {
                peer_id: connection_id.to_owned(),
                frame,
            });
        }
        for released in plan.released {
            self.on_coordinator_claim(host, &released.sender_id, released.frame, effects);
        }
    }

    fn release_deferred_for_holder(
        &mut self,
        host: &dyn Host,
        holder_hex: &str,
        effects: &mut Vec<MeshEffect>,
    ) {
        let now_ms = host.now_ms() as i64;
        let own_id = self.peer_id.clone();
        let versions: HashMap<String, f64> = self
            .delivery
            .agents
            .iter()
            .map(|(k, v)| (k.to_owned(), v.version))
            .collect();
        let mut backend = NodeSlotsBackend {
            own_id: own_id.clone(),
            delivery: &mut self.delivery,
        };
        let released = self.peer_lifecycle.handle_holder_accepted_json(
            now_ms,
            holder_hex,
            &own_id,
            &mut backend,
            |id| versions.get(id).copied(),
        );
        if let Some(snapshot) = released.state_sync
            && let Ok(state) =
                serde_json::to_value(&snapshot).and_then(serde_json::from_value::<SerialisedState>)
        {
            effects.extend(self.apply_state_sync(&state));
        }
        for agent_id in released.departures {
            let patch = MeshStatePatch::AgentOffline { agent_id };
            effects.extend(self.apply_patch(patch));
        }
    }

    /// Handles expiry of a scheduled coordinator claim-wait timer.
    pub fn on_claim_wait_timer(&mut self, generation: u64) -> Vec<MeshEffect> {
        let mut effects = Vec::new();
        if self.claim_wait_timer_gen == Some(generation) {
            self.claim_wait_timer_gen = None;
        }
        match self.coordinator_role.on_claim_wait_fired(
            &self.peer_id,
            generation,
            &self.election_peers,
        ) {
            Ok(Some(frame)) => {
                effects.push(MeshEffect::BroadcastCoordinatorClaim(frame));
                self.sync_holding_transition(&mut effects);
            }
            Ok(None) => {}
            Err(err) => effects.push(MeshEffect::ReportError(err)),
        }
        effects
    }

    /// Handles expiry of a pending aside-claim timer.
    pub fn on_pending_claim_timer(&mut self, pending_id: u64) {
        self.pending_claim_timers.remove(&pending_id);
        self.coordinator_role.expire_pending(pending_id);
    }

    /// Lists all pending inbound connections awaiting human decision.
    #[must_use]
    pub fn list_pending_connections(
        &self,
    ) -> Vec<crate::connection_approval::PendingInboundConnection> {
        self.connection_approval.list_pending_connections().to_vec()
    }

    /// Accepts a pending inbound connection request and returns promotion/introduction effects.
    ///
    /// # Errors
    ///
    /// Returns `"No pending connection <id>"` if absent.
    pub fn accept_connection(
        &mut self,
        host: &dyn Host,
        connection_id: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let conn = self.connection_approval.accept_connection(connection_id)?;
        self.unapproved_sessions.remove(connection_id);
        let mut effects = vec![
            MeshEffect::CancelPendingConnectionTimeout {
                connection_id: conn.connection_id.clone(),
            },
            MeshEffect::AcceptPendingConnection {
                connection_id: conn.connection_id.clone(),
                peer_id: conn.peer_id.clone(),
                data_port: conn.data_port,
            },
        ];
        self.on_introduction(
            host,
            &conn.connection_id,
            &conn.peer_id,
            conn.data_port,
            &mut effects,
        );
        Ok(effects)
    }

    /// Rejects a pending inbound connection request and closes its session.
    ///
    /// # Errors
    ///
    /// Returns `"No pending connection <id>"` if absent.
    pub fn reject_connection(
        &mut self,
        connection_id: &str,
        reason: &str,
    ) -> Result<Vec<MeshEffect>, String> {
        let conn = self.connection_approval.reject_connection(connection_id)?;
        self.unapproved_sessions.remove(connection_id);
        Ok(vec![
            MeshEffect::CancelPendingConnectionTimeout {
                connection_id: conn.connection_id.clone(),
            },
            MeshEffect::RejectPendingConnection {
                connection_id: conn.connection_id.clone(),
                code: "rejected".to_owned(),
                reason: reason.to_owned(),
            },
            MeshEffect::CloseSession {
                connection_id: conn.connection_id,
            },
        ])
    }

    /// Auto-rejects an unanswered inbound connection request on timeout.
    pub fn expire_pending_connection(&mut self, connection_id: &str) -> Vec<MeshEffect> {
        if self
            .connection_approval
            .reject_connection(connection_id)
            .is_err()
        {
            return Vec::new();
        }
        self.unapproved_sessions.remove(connection_id);
        vec![
            MeshEffect::RejectPendingConnection {
                connection_id: connection_id.to_owned(),
                code: "timeout".to_owned(),
                reason: "no human decision within the pending-connection timeout".to_owned(),
            },
            MeshEffect::CloseSession {
                connection_id: connection_id.to_owned(),
            },
        ]
    }

    // -----------------------------------------------------------------------
    // Gossip Directory Admission & Proof Verdict Caching (#542)
    // -----------------------------------------------------------------------

    /// Merges gossiped directory entries (`local` direct or `hub`), enforcing snapshot freshness,
    /// trust/proof admission with batch budget (`8`) and negative verdict cache, and pruning
    /// unadmitted hub-learned entries.
    pub fn admit_gossip_entries(
        &mut self,
        host: &dyn Host,
        entries: Vec<GossipDirectoryEntry>,
        is_local: bool,
    ) -> GossipAdmissionResult {
        let now_ms = host.now_ms();
        let now_f64 = now_ms as f64;
        let backend = self
            .trust_location
            .as_ref()
            .map(|loc| FileGatewayTrustBackend::new(host, loc));
        let backend_ref = backend
            .as_ref()
            .map(|b| b as &dyn crate::gateway_trust::GatewayTrustBackend);

        let mut incoming_pairs = Vec::with_capacity(entries.len());
        let mut admitted_indices = HashSet::new();
        let mut pending_verifications = Vec::new();
        let mut budget = MAX_VERIFICATIONS_PER_BATCH;

        for (idx, entry) in entries.iter().enumerate() {
            let admitted = if is_local {
                true
            } else {
                let trusted = self
                    .gateway_trust
                    .is_trusted(now_ms, backend_ref, &entry.device_id)
                    .unwrap_or(false);
                if trusted {
                    true
                } else {
                    // A device an earlier proof admits still has its current one checked: that renews
                    // the admission before the earlier proof lapses.
                    let mut source_admitted = self
                        .gateway_trust
                        .is_reachable(now_ms, backend_ref, &entry.device_id)
                        .unwrap_or(false);
                    for (field, kind) in crate::directory_admission::PROOF_SOURCES {
                        if let Some(proof) =
                            crate::gossip_directory::read_membership_proof(&entry.advert, field)
                        {
                            let vouched = self
                                .gateway_trust
                                .is_vouched_by(now_ms, backend_ref, &entry.device_id, kind)
                                .unwrap_or(false);
                            match self.directory_admission.check_proof(
                                kind,
                                &entry.device_id,
                                &proof,
                                vouched,
                                now_f64,
                                &mut budget,
                            ) {
                                ProofCheckDecision::CachedAdmitted => {
                                    source_admitted = true;
                                    break;
                                }
                                ProofCheckDecision::CachedRefused
                                | ProofCheckDecision::BudgetExhausted => {}
                                ProofCheckDecision::Verify { key } => {
                                    pending_verifications.push(PendingProofVerification {
                                        cache_key: key,
                                        device_id: entry.device_id.clone(),
                                        kind,
                                        proof,
                                    });
                                }
                            }
                        }
                    }
                    source_admitted
                }
            };

            if admitted {
                admitted_indices.insert(idx);
                incoming_pairs.push((entry.device_id.clone(), entry.snapshot_seconds));
            }
        }

        let winning = self
            .known_devices_index
            .merge_decisions(&incoming_pairs, is_local);
        let admitted_entries: Vec<&GossipDirectoryEntry> = entries
            .iter()
            .enumerate()
            .filter(|(idx, _)| admitted_indices.contains(idx))
            .map(|(_, entry)| entry)
            .collect();

        let mut accepted_devices = Vec::new();
        let mut presence_updates = Vec::new();
        for win_idx in winning {
            if let Some(entry) = admitted_entries.get(win_idx) {
                accepted_devices.push(entry.device_id.clone());
                let known_adv = KnownDeviceAdvert {
                    device_id: entry.device_id.clone(),
                    advert: entry.advert.clone(),
                };
                self.known_device_adverts.set(
                    entry.device_id.clone(),
                    (known_adv, entry.raw_advert.clone()),
                );
                let advert_pair = [(entry.device_id.clone(), entry.advert.clone())];
                if let Some(status) = find_presence_advert(&entry.device_id, &advert_pair) {
                    presence_updates.push((entry.device_id.clone(), status));
                }
            }
        }

        let mut effects_emitted = 0usize;
        let slot = self.effective_slot().clone();
        let env = DeliveryTokenEnv {
            slot_store: &self.slot_store,
            host,
            slot: &slot,
        };
        for (device_id, status) in presence_updates {
            effects_emitted += self
                .delivery
                .handle_presence_advert(&device_id, status, &env, now_ms)
                .len();
        }

        let trusted_principals: HashSet<String> = self
            .gateway_trust
            .list_principals(now_ms, backend_ref)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let pruned_devices = self.known_devices_index.prune_unadmitted(|dev| {
            let reachable = self
                .gateway_trust
                .is_reachable(now_ms, backend_ref, dev)
                .unwrap_or(false);
            let verified_principal = self
                .gateway_trust
                .list_verified_members(now_ms, backend_ref)
                .unwrap_or_default()
                .into_iter()
                .any(|m| {
                    m.device == dev
                        && m.kind == GroupKind::Principal
                        && trusted_principals.contains(&m.issuer)
                });
            stays_admitted(reachable, verified_principal)
        });
        for dropped in &pruned_devices {
            let _ = self.known_device_adverts.remove(dropped);
        }

        GossipAdmissionResult {
            accepted_devices,
            pruned_devices,
            pending_verifications,
            presence_effects_emitted: effects_emitted,
        }
    }

    /// Records the cryptographic verdict of verifying a gossip membership proof and optionally
    /// marks the device as a verified member under `voucher` when valid.
    pub fn record_gossip_proof_verdict(
        &mut self,
        host: &dyn Host,
        cache_key: String,
        device_hex: &str,
        voucher: Option<(&Voucher, f64)>,
    ) {
        let now_ms = host.now_ms();
        let ok = voucher.is_some();
        self.directory_admission
            .record_verdict(cache_key, ok, now_ms as f64);
        if let Some((v, expires_at)) = voucher {
            self.gateway_trust
                .note_verified_member(now_ms, device_hex, v, expires_at);
        }
    }

    /// Merges one local peer gossip advert into `known_devices_index` and
    /// `known_device_adverts` without firing presence change events (presence
    /// change deduplication is owned per-session by the transport watcher).
    pub fn merge_local_gossip_advert(&mut self, entry: GossipDirectoryEntry) -> bool {
        let pair = [(entry.device_id.clone(), entry.snapshot_seconds)];
        let winning = self.known_devices_index.merge_decisions(&pair, true);
        if winning.is_empty() {
            return false;
        }
        let known_adv = KnownDeviceAdvert {
            device_id: entry.device_id.clone(),
            advert: entry.advert,
        };
        self.known_device_adverts
            .set(entry.device_id, (known_adv, entry.raw_advert));
        true
    }

    /// Drops an awaiting `connect_request` entry when an unapproved requester
    /// disconnects before an accept/reject decision arrives, without emitting
    /// a `PeerDisconnected` event.
    pub fn clear_pending_connection_on_disconnect(&mut self, connection_id: &str) -> bool {
        let removed = self
            .connection_approval
            .reject_connection(connection_id)
            .is_ok();
        self.unapproved_sessions.remove(connection_id);
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;
    use crate::mesh_node::MeshNodeOptions;
    use serde_json::json;

    #[test]
    fn merge_local_gossip_advert_keeps_freshest_snapshot_without_presence_side_effects() {
        let host = MemoryHost::new("/home/tester", "test-host", 1001);
        host.set_now_ms(1_700_000_000_000);
        let mut node = MeshNode::new(&host, MeshNodeOptions::default()).expect("node");
        let older = GossipDirectoryEntry {
            device_id: "peer-1".to_owned(),
            snapshot_seconds: 100,
            advert: serde_json::from_value(json!({ "presence/status": "active" })).expect("map"),
            raw_advert: json!({ "snapshot-seconds": 100 }),
        };
        assert!(node.merge_local_gossip_advert(older));
        let stale = GossipDirectoryEntry {
            device_id: "peer-1".to_owned(),
            snapshot_seconds: 99,
            advert: serde_json::from_value(json!({ "presence/status": "idle" })).expect("map"),
            raw_advert: json!({ "snapshot-seconds": 99 }),
        };
        assert!(!node.merge_local_gossip_advert(stale));
        let newer = GossipDirectoryEntry {
            device_id: "peer-1".to_owned(),
            snapshot_seconds: 101,
            advert: serde_json::from_value(json!({ "presence/status": "busy" })).expect("map"),
            raw_advert: json!({ "snapshot-seconds": 101 }),
        };
        assert!(node.merge_local_gossip_advert(newer));
        assert_eq!(node.list_known_devices().len(), 1);
    }

    #[test]
    fn clear_pending_connection_on_disconnect_removes_pending_entry() {
        let host = MemoryHost::new("/home/tester", "test-host", 1001);
        host.set_now_ms(1_700_000_000_000);
        let mut node = MeshNode::new(&host, MeshNodeOptions::default()).expect("node");
        node.note_unapproved_session("pending-peer");
        let _ = node.handle_quarantined_frame(
            &host,
            "pending-peer",
            1,
            &json!({
                "verb": crate::room_router::FRAME_VERB,
                "params": {
                    "message": {
                        "method": "connect_request",
                        "peerId": "pending-peer",
                        "dataPort": 0,
                        "name": "bob",
                        "fingerprint": ""
                    }
                }
            }),
            true,
        );
        assert_eq!(node.list_pending_connections().len(), 1);
        assert!(node.clear_pending_connection_on_disconnect("pending-peer"));
        assert!(node.list_pending_connections().is_empty());
        assert!(!node.clear_pending_connection_on_disconnect("pending-peer"));
    }

    #[test]
    fn peer_connected_does_not_clobber_existing_peer_info_port() {
        let host = MemoryHost::new("/home/tester", "test-host", 1001);
        host.set_now_ms(1_700_000_000_000);
        let mut node = MeshNode::new(&host, MeshNodeOptions::default()).expect("node");
        node.peer_info.set(
            "peer-1".to_owned(),
            PeerInfo {
                id: "peer-1".to_owned(),
                port: 4123.0,
                started_at: "2026-01-01T00:00:00.000Z".to_owned(),
                host: None,
            },
        );
        let _ = node.handle_transport_event(
            &host,
            TransportEvent::PeerConnected {
                connection_id: "peer-1".to_owned(),
                info: PeerInfo {
                    id: "peer-1".to_owned(),
                    port: 0.0,
                    started_at: "2026-01-01T00:00:01.000Z".to_owned(),
                    host: None,
                },
            },
        );
        assert_eq!(node.peer_info.get("peer-1").map(|p| p.port), Some(4123.0));
    }
}
