//! Wire message and serialised state types (migrated from wire-protocol.ts).

use serde::Serialize;
use trilean_json_shape::Shape;

use crate::entities::{AgentIdentity, DeliveryEvent, DmMessage, Room, RoomMessage};
use crate::map::OrderedMap;

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct PeerInfo {
    pub id: String,
    pub port: f64,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(rename_all = "camelCase")]
pub struct SerialisedState {
    pub agents: OrderedMap<AgentIdentity>,
    pub rooms: OrderedMap<Room>,
    pub messages: OrderedMap<Vec<RoomMessage>>,
    pub dms: OrderedMap<Vec<DmMessage>>,
    pub delivery_queues: OrderedMap<Vec<DeliveryEvent>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MeshStatePatch {
    AgentUpsert {
        agent: AgentIdentity,
    },
    AgentOffline {
        #[serde(rename = "agentId")]
        agent_id: String,
    },
    RoomUpsert {
        room: Room,
    },
    RoomDelete {
        #[serde(rename = "roomId")]
        room_id: String,
    },
    MessageAdd {
        #[serde(rename = "roomId")]
        room_id: String,
        message: RoomMessage,
    },
    DmAdd {
        key: String,
        message: DmMessage,
    },
    Delivery {
        #[serde(rename = "agentId")]
        agent_id: String,
        event: DeliveryEvent,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Shape)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum MeshMessage {
    StateSync {
        state: SerialisedState,
    },
    StateUpdate {
        patch: MeshStatePatch,
    },
    Introduce {
        #[serde(rename = "peerId")]
        peer_id: String,
        #[serde(rename = "dataPort")]
        data_port: f64,
    },
    ConnectRequest {
        #[serde(rename = "peerId")]
        peer_id: String,
        #[serde(rename = "dataPort")]
        data_port: f64,
        name: String,
        fingerprint: String,
    },
    PeerList {
        peers: Vec<PeerInfo>,
    },
    PeerJoined {
        peer: PeerInfo,
    },
    PeerLeft {
        #[serde(rename = "peerId")]
        peer_id: String,
    },
    BecomeCoordinator {
        #[serde(rename = "peerList")]
        peer_list: Vec<PeerInfo>,
    },
}
