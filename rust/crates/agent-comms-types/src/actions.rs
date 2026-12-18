//! Dispatched tool action union (`CommsAction`).

use serde::Serialize;
use trilean_json_shape::Shape;

use crate::entities::{AgentStatus, MeshVisibility, RoomType, StreamingBehavior, Visibility};

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CommsAction {
    Register {
        name: String,
        visibility: Visibility,
        tags: Vec<String>,
    },
    Update {
        #[serde(skip_serializing_if = "Option::is_none")]
        visibility: Option<Visibility>,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<AgentStatus>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tags: Option<Vec<String>>,
    },
    Whoami,
    WebUrl,
    CreateRoom {
        name: String,
        #[serde(rename = "type")]
        r#type: RoomType,
        description: String,
    },
    ListRooms,
    JoinRoom {
        room: String,
    },
    LeaveRoom {
        room: String,
    },
    Send {
        target: String,
        content: String,
        #[serde(rename = "replyTo", skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
        #[serde(rename = "streamingBehavior", skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<StreamingBehavior>,
    },
    Dm {
        target: String,
        content: String,
        #[serde(rename = "streamingBehavior", skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<StreamingBehavior>,
    },
    ListAgents,
    ReadRoom {
        room: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    Invite {
        room: String,
        agent: String,
    },
    Kick {
        room: String,
        agent: String,
    },
    DeclineInvite {
        room: String,
        reason: String,
    },
    DestroyRoom {
        room: String,
    },
    MeshConnect {
        host: String,
        port: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        policy: Option<String>,
    },
    MeshAccept {
        #[serde(rename = "connectionId")]
        connection_id: String,
    },
    MeshReject {
        #[serde(rename = "connectionId")]
        connection_id: String,
        reason: String,
    },
    MeshPending,
    RoomAccept {
        room: String,
        #[serde(rename = "requesterId")]
        requester_id: String,
    },
    RoomReject {
        room: String,
        #[serde(rename = "requesterId")]
        requester_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    RoomPending,
    CapabilityAccept {
        #[serde(rename = "requestId")]
        request_id: String,
        expires: f64,
        #[serde(
            rename = "delegationsRemaining",
            skip_serializing_if = "Option::is_none"
        )]
        delegations_remaining: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        capability: Option<String>,
    },
    CapabilityReject {
        #[serde(rename = "requestId")]
        request_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    CapabilityPending,
    MeshDiscover {
        #[serde(skip_serializing_if = "Option::is_none")]
        method: Option<String>,
    },
    MeshAdvertise {
        method: String,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        port: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        adapter: Option<String>,
    },
    MeshUnadvertise {
        id: String,
    },
    MeshInterfaces,
    LanWebUis,
    MeshListen {
        host: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        port: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        policy: Option<String>,
    },
    MeshUnlisten {
        id: String,
    },
    MeshListeners,
    MeshSetVisibility {
        visibility: MeshVisibility,
        #[serde(skip_serializing_if = "Option::is_none")]
        adapter: Option<String>,
    },
    MeshGetVisibility,
    GatewayTrust {
        device: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        principal: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        machine: Option<bool>,
    },
    GatewayUntrust {
        device: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        principal: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        machine: Option<bool>,
    },
    GatewayListTrusted,
    PetnameSet {
        device: String,
        name: String,
    },
    PetnameClear {
        device: String,
    },
    PetnameList,
    MachineName {
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    PrincipalName {
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    DmAdmit {
        target: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        principal: Option<bool>,
    },
    DmUseGrant {
        target: String,
        grant: String,
    },
    DmRevoke {
        target: String,
    },
    GatewayGenerateConnectionCode {
        #[serde(rename = "ttlMs", skip_serializing_if = "Option::is_none")]
        ttl_ms: Option<f64>,
        #[serde(rename = "privateKey", skip_serializing_if = "Option::is_none")]
        private_key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        passphrase: Option<String>,
    },
    GatewayRedeemConnectionCode {
        code: String,
        #[serde(rename = "expiresAt")]
        expires_at: String,
        device: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        #[serde(rename = "publicKey", skip_serializing_if = "Option::is_none")]
        public_key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fingerprint: Option<String>,
    },
    QueryVersion {
        device: String,
    },
    MeshGraph,
    MeshTrace {
        target: String,
        #[serde(rename = "timeoutMs", skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<f64>,
    },
}
