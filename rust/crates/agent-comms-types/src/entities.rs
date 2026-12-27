//! Core entity, enum, delivery event, and connection code types.

use serde::{Deserialize, Serialize};
use trilean_json_shape::Shape;

use crate::map::OrderedMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum MeshVisibility {
    Discoverable,
    Quiet,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Visible,
    Hidden,
    Ghost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Active,
    Idle,
    Busy,
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum RoomType {
    Public,
    Private,
    Secret,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub enum StreamingBehavior {
    Steer,
    FollowUp,
    Info,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct AgentIdentity {
    pub id: String,
    pub version: f64,
    pub name: String,
    pub harness: String,
    pub cwd: String,
    pub pid: f64,
    pub started_at: String,
    pub visibility: Visibility,
    pub status: AgentStatus,
    pub tags: Vec<String>,
    pub subscribed_rooms: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct Room {
    pub id: String,
    pub version: f64,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: RoomType,
    pub owner: String,
    pub created_at: String,
    pub description: String,
    pub members: Vec<String>,
    pub invited: Vec<String>,
    pub member_joins: OrderedMap<f64>,
    pub member_leaves: OrderedMap<f64>,
    pub invited_joins: OrderedMap<f64>,
    pub invited_leaves: OrderedMap<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct RoomMessage {
    pub id: String,
    pub from: String,
    pub room: String,
    pub content: String,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub read_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming_behavior: Option<StreamingBehavior>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct DmMessage {
    pub id: String,
    pub from: String,
    pub to: String,
    pub content: String,
    pub timestamp: String,
    pub read_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming_behavior: Option<StreamingBehavior>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "snake_case")]
pub enum TransientSendFailure {
    Timeout,
    NotConnected,
    ConnectionLost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MessageDelivery {
    Delivered,
    Read,
    Queued { reason: TransientSendFailure },
    Refused { code: String },
    Dropped,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct RoomMember {
    pub id: String,
    pub name: String,
    pub status: AgentStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeliveryEvent {
    RoomMessage {
        message: RoomMessage,
    },
    Dm {
        message: DmMessage,
    },
    RoomInvite {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        room: String,
        #[serde(rename = "roomDescription")]
        room_description: String,
        from: String,
        #[serde(rename = "fromName")]
        from_name: String,
        #[serde(rename = "fromCwd")]
        from_cwd: String,
    },
    MemberJoined {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        room: String,
        agent: String,
    },
    MemberLeft {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        room: String,
        agent: String,
    },
    RoomMembers {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        room: String,
        members: Vec<RoomMember>,
    },
    MemberStatus {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        room: String,
        agent: String,
        status: AgentStatus,
    },
    DeliveryStatus {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(rename = "messageId")]
        message_id: String,
        agent: String,
        delivery: MessageDelivery,
        #[serde(skip_serializing_if = "Option::is_none")]
        room: Option<String>,
    },
    InviteDeclined {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        room: String,
        agent: String,
        #[serde(rename = "agentName")]
        agent_name: String,
        reason: String,
    },
    NameChanged {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        agent: String,
        #[serde(rename = "oldName")]
        old_name: String,
        #[serde(rename = "newName")]
        new_name: String,
    },
    ConnectionRequest {
        #[serde(rename = "connectionId")]
        connection_id: String,
        #[serde(rename = "peerId")]
        peer_id: String,
        #[serde(rename = "dataPort")]
        data_port: f64,
        name: String,
        fingerprint: String,
    },
    RoomJoinRequest {
        room: String,
        #[serde(rename = "requesterId")]
        requester_id: String,
    },
    CapabilityRequest {
        #[serde(rename = "requestId")]
        request_id: String,
        capability: String,
        #[serde(rename = "scopeKind")]
        scope_kind: String,
        #[serde(rename = "scopePath", skip_serializing_if = "Option::is_none")]
        scope_path: Option<String>,
        #[serde(rename = "requesterDevice")]
        requester_device: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkInterfaceFamily {
    IPv4,
    IPv6,
}

/// Plain host network interface description (no schema object exported).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkInterface {
    pub name: String,
    pub address: String,
    pub family: NetworkInterfaceFamily,
    pub internal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionCode {
    pub code: String,
    pub expires_at: String,
    pub device_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}
