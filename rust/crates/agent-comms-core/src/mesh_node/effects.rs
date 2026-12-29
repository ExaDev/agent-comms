//! Transport events, quarantine gate decisions, and typed sans-IO [`MeshEffect`] outputs for [`MeshNode`](super::MeshNode).

use agent_comms_types::{AgentStatus, DeliveryEvent, MeshMessage, MeshStatePatch, PeerInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wire_mesh_kernel::wire::transport::CoordinatorFrame;

use crate::connection_approval::InboundConnectionRequest;
use crate::delivery_engine::DirectedRoomPayload;
use crate::group_proofs::GroupAdvertFields;
use crate::identity_store::CapabilityTokenData;
use crate::room_router::{FRAME_VERB, extract_router_message};

/// Quarantined session decision returned by [`decide_quarantined_frame`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum QuarantineDecision {
    Stop,
    RouteLocalRequest,
    RespondOkAndContinue,
    PromoteAndIntroduce {
        data_port: f64,
    },
    HoldForApproval {
        data_port: f64,
        name: String,
        fingerprint: String,
        timeout_ms: u64,
    },
    RefuseNotApprovedAndClose,
}

impl QuarantineDecision {
    /// The decision for a session that is `machine_local` or not. Introducing itself is how an agent
    /// of this machine joins its mesh. Anyone may dial a listener that other machines reach, so there
    /// it approves nothing, and a peer asks with `connect_request` and waits for a person.
    #[must_use]
    pub fn on_session(self, machine_local: bool) -> Self {
        match self {
            Self::PromoteAndIntroduce { .. } if !machine_local => Self::RefuseNotApprovedAndClose,
            decision => decision,
        }
    }
}

/// Evaluates an incoming `manage` command received on an inbound peer session during/after quarantine.
///
/// - When `shut_down` is true, stops consuming the session immediately.
/// - When `approved` is true, forwards cleanly to the normal `RoomRouter`.
/// - When unapproved, accepts `introduce` (promotes) or `connect_request` (holds open), answers
///   unknown/non-frame commands `{ result: "ok" }`, and refuses any other `MeshMessage` with
///   `not_approved` + session close.
#[must_use]
pub fn decide_quarantined_frame(
    shut_down: bool,
    approved: bool,
    command: &Value,
    timeout_ms: u64,
) -> QuarantineDecision {
    if shut_down {
        return QuarantineDecision::Stop;
    }
    if approved {
        return QuarantineDecision::RouteLocalRequest;
    }
    let obj = command.as_object();
    let command_verb = obj
        .and_then(|map| map.get("verb"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if command_verb != FRAME_VERB {
        return QuarantineDecision::RespondOkAndContinue;
    }
    let Some(message) = extract_router_message(command_verb, obj.and_then(|map| map.get("params")))
    else {
        return QuarantineDecision::RespondOkAndContinue;
    };
    let Some(msg_obj) = message.as_object() else {
        return QuarantineDecision::RespondOkAndContinue;
    };
    let Some(method) = msg_obj.get("method").and_then(Value::as_str) else {
        return QuarantineDecision::RespondOkAndContinue;
    };
    match method {
        "introduce" => {
            let Some(data_port) = msg_obj.get("dataPort").and_then(Value::as_f64) else {
                return QuarantineDecision::RefuseNotApprovedAndClose;
            };
            QuarantineDecision::PromoteAndIntroduce { data_port }
        }
        "connect_request" => {
            let Some(data_port) = msg_obj.get("dataPort").and_then(Value::as_f64) else {
                return QuarantineDecision::RefuseNotApprovedAndClose;
            };
            let Some(name) = msg_obj.get("name").and_then(Value::as_str) else {
                return QuarantineDecision::RefuseNotApprovedAndClose;
            };
            let Some(fingerprint) = msg_obj.get("fingerprint").and_then(Value::as_str) else {
                return QuarantineDecision::RefuseNotApprovedAndClose;
            };
            QuarantineDecision::HoldForApproval {
                data_port,
                name: name.to_owned(),
                fingerprint: fingerprint.to_owned(),
                timeout_ms,
            }
        }
        _ => QuarantineDecision::RefuseNotApprovedAndClose,
    }
}

/// Maps each `TransportEvents` callback name to its owning collaborator target.
#[must_use]
pub fn transport_event_target(event_name: &str) -> Option<&'static str> {
    match event_name {
        "onMessage"
        | "onPeerConnected"
        | "onPeerDisconnected"
        | "onIntroduction"
        | "onPeerList"
        | "onPeerJoined"
        | "onBecomeCoordinator"
        | "onPeerUnreachable" => Some("peerLifecycle"),
        "onConnectionRequest" => Some("connectionApproval"),
        "onRevocationAnnounce" | "onPresenceAdvert" => Some("deliveryEngine"),
        "onDeviceReachable" => Some("roomProtocol"),
        "onCoordinatorClaim" | "onElectionSessionEnrolled" => Some("coordinatorRole"),
        "onError" => Some("reportError"),
        _ => None,
    }
}

/// Self metadata advert payload exposed under `agent/self` gossip extension.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSelfAdvertPayload {
    pub name: String,
    pub harness: String,
    pub cwd: String,
    pub pid: f64,
    pub started_at: String,
    pub tags: Vec<String>,
    pub subscribed_rooms: Vec<String>,
    #[serde(flatten)]
    pub group_fields: GroupAdvertFields,
}

/// Result returned by [`MeshNode::begin_init`](super::MeshNode::begin_init) when coordinating TS/async startup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitStartPlan {
    pub run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
}

/// Result returned by [`MeshNode::begin_shutdown`](super::MeshNode::begin_shutdown) when coordinating TS/async teardown.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShutdownStartPlan {
    pub run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub farewell_patch: Option<MeshStatePatch>,
}

/// Transport-layer event delivered into [`MeshNode::handle_transport_event`](super::MeshNode::handle_transport_event).
#[derive(Clone, Debug, PartialEq)]
pub enum TransportEvent {
    Message {
        connection_id: String,
        message: Value,
    },
    PeerConnected {
        connection_id: String,
        info: PeerInfo,
    },
    PeerDisconnected {
        connection_id: String,
    },
    Introduction {
        connection_id: String,
        peer_id: String,
        data_port: f64,
    },
    PeerList {
        peers: Vec<PeerInfo>,
    },
    PeerJoined {
        peer: PeerInfo,
    },
    BecomeCoordinator {
        peer_list: Vec<PeerInfo>,
    },
    ConnectionRequest {
        connection_id: String,
        request: InboundConnectionRequest,
    },
    Error {
        message: String,
    },
    RevocationAnnounce {
        token_id: Vec<u8>,
        issuer: Vec<u8>,
        revoked_at: u64,
    },
    CoordinatorClaim {
        connection_id: String,
        frame: CoordinatorFrame,
    },
    ElectionSessionEnrolled {
        connection_id: String,
    },
    /// The only session to a peer has ended before the peer was known to be connected.
    ElectionSessionLost {
        connection_id: String,
    },
    PresenceAdvert {
        connection_id: String,
        status: AgentStatus,
    },
    PeerUnreachable {
        peer: PeerInfo,
    },
    DeviceReachable {
        device_hex: String,
    },
    WebBeacon {
        peer_id: String,
        host: String,
        web_port: f64,
    },
}

/// Outcome of an asynchronous manage request returned to an edge session responder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManageResponseOutcome {
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Side effect emitted by [`MeshNode`](super::MeshNode) for execution by an edge runtime (Tokio or Wasm/Node).
#[derive(Clone, Debug, PartialEq)]
pub enum MeshEffect {
    StartDataServer,
    JoinHub {
        url: String,
    },
    ReconsiderHub,
    SetRelayEligible(bool),
    ConnectToCoordinator {
        host: String,
        port: u16,
        peer_id: String,
        data_port: u16,
    },
    BecomeCoordinator {
        port: u16,
    },
    UnrefListeners,
    StartFirstContact {
        port: u16,
    },
    StopFirstContact,
    StopDiscovery,
    StopMembershipProofs,
    StopLedgerRevocations,
    BeginCloseListeners,
    CloseAllSessions,
    AwaitCloseListeners,
    ConnectToPeer {
        peer: PeerInfo,
        self_peer_id: String,
    },
    SendMeshMessage {
        peer_id: String,
        message: MeshMessage,
    },
    BroadcastMeshMessage {
        message: MeshMessage,
        await_after_transport_shutdown: bool,
    },
    SendRoomRequest {
        member_id: String,
        room_path: String,
        token: CapabilityTokenData,
        payload: DirectedRoomPayload,
    },
    RespondManageRequest {
        request_id: u64,
        outcome: ManageResponseOutcome,
    },
    PromoteSession {
        connection_id: String,
        machine_local: bool,
    },
    CloseSession {
        connection_id: String,
    },
    AcceptPendingConnection {
        connection_id: String,
        peer_id: String,
        data_port: f64,
    },
    RejectPendingConnection {
        connection_id: String,
        code: String,
        reason: String,
    },
    SchedulePendingConnectionTimeout {
        connection_id: String,
        timeout_ms: u64,
    },
    CancelPendingConnectionTimeout {
        connection_id: String,
    },
    BroadcastCoordinatorClaim(CoordinatorFrame),
    SendCoordinatorClaim {
        peer_id: String,
        frame: CoordinatorFrame,
    },
    ScheduleClaimWaitTimer {
        generation: u64,
        wait_ms: u64,
    },
    CancelClaimWaitTimer,
    SchedulePendingClaimTimer {
        pending_id: u64,
        wait_ms: u64,
    },
    CancelPendingClaimTimer {
        pending_id: u64,
    },
    CoordinatorRoleChanged(bool),
    StartStaleAgentProbe {
        interval_ms: u64,
    },
    StopStaleAgentProbe,
    DeliverLocally {
        agent_id: String,
        event: DeliveryEvent,
    },
    ObserveDelivery {
        agent_id: String,
        event: DeliveryEvent,
    },
    NotifyPatch(MeshStatePatch),
    ScheduleMarkReadTimer {
        timer_id: u64,
        message_id: String,
        read_by: String,
        room: Option<String>,
    },
    CancelMarkReadTimers(Vec<u64>),
    FlushPendingRoomRequests {
        device_hex: String,
    },
    RecordRevocation {
        token_id: Vec<u8>,
        issuer: Vec<u8>,
        revoked_at: u64,
    },
    ReportError(String),
}
