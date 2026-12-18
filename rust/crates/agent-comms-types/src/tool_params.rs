//! Flat MCP tool parameter shape (`ToolParams`, 41 fields).

use serde::Serialize;
use trilean_json_shape::Shape;

use crate::entities::{MeshVisibility, RoomType, StreamingBehavior, Visibility};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum ToolAction {
    Register,
    Update,
    Whoami,
    WebUrl,
    CreateRoom,
    ListRooms,
    JoinRoom,
    LeaveRoom,
    Send,
    Dm,
    ListAgents,
    ReadRoom,
    Invite,
    DeclineInvite,
    Kick,
    DestroyRoom,
    MeshConnect,
    MeshAccept,
    MeshReject,
    MeshPending,
    RoomAccept,
    RoomReject,
    RoomPending,
    CapabilityAccept,
    CapabilityReject,
    CapabilityPending,
    MeshDiscover,
    MeshAdvertise,
    MeshUnadvertise,
    MeshInterfaces,
    LanWebUis,
    MeshListen,
    MeshUnlisten,
    MeshListeners,
    MeshSetVisibility,
    MeshGetVisibility,
    GatewayTrust,
    GatewayUntrust,
    GatewayListTrusted,
    PetnameSet,
    PetnameClear,
    PetnameList,
    MachineName,
    PrincipalName,
    DmAdmit,
    DmUseGrant,
    DmRevoke,
    GatewayGenerateConnectionCode,
    GatewayRedeemConnectionCode,
    QueryVersion,
    MeshGraph,
    MeshTrace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Active,
    Idle,
    Busy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct ToolParams {
    pub action: ToolAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub r#type: Option<RoomType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_visibility: Option<MeshVisibility>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requester_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming_behavior: Option<StreamingBehavior>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegations_remaining: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// gateway_redeem_connection_code: the code's nonce. An unsigned connection code is a bearer hint, not authentication: redeeming it trusts whatever device-id its text names, whoever wrote it, so it is not a way to establish trust in a stranger. Supply publicKey or fingerprint to require a signature from a key you already trust.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_key: Option<String>,
    /// gateway_redeem_connection_code: armored PGP public key to verify the code's signature against. Supplying it makes an unsigned code refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    /// gateway_redeem_connection_code: the code's detached PGP signature, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// gateway_redeem_connection_code: a PGP fingerprint you already trust. Supplying it makes an unsigned code refused, and the signing key must match it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<f64>,
}
