//! Native peer mesh runtime wrapping `agent_comms_core::mesh_node::MeshNode`
//! with Tokio timers, `wire-mesh-core` mutual-TLS sessions, listener registry,
//! quarantine gating, coordinator election, WebSocket hub links, coordinator relay serving,
//! UDP first contact, LAN discovery, and web UI beacons.

pub mod cbor_json;
pub mod discovery;
pub mod first_contact;
pub mod hub_link;
pub mod hub_session;
pub mod listener_registry;
pub mod pending_connection;
pub mod relay_role;
pub mod relay_server;
pub mod relay_uplink;
pub mod room_wire;
pub mod runtime;
pub mod udp_shared;
pub mod web_beacon;
pub mod ws_dial;

use wire_mesh_kernel::wire::tokens::CapabilityScope;

/// Namespaced domain advertised during the `wire-mesh` capability handshake.
pub const DOMAIN: &str = "exadev.io/agent-comms-v1";

/// Flat capability scope carrying approved and quarantined `agent-comms` frames.
pub const FRAME_SCOPE_KIND: &str = "agent-comms-mesh";

/// Returns the canonical `CapabilityScope` (`{ kind: "agent-comms-mesh" }`) used
/// by `FRAME_VERB` commands.
#[must_use]
pub fn frame_scope() -> CapabilityScope {
    CapabilityScope {
        kind: FRAME_SCOPE_KIND.to_owned(),
        path: None,
    }
}

pub use discovery::{
    AdvertiseOptions, AdvertisePolicy, DiscoveredMesh, DiscoveryBackend, DiscoveryManager,
    MdnsDiscoveryBackend, MdnsDiscoveryBackendOptions, TailscaleDiscoveryBackend,
    TailscaleDiscoveryOptions, create_default_discovery, parse_mdns_beacon,
};
pub use first_contact::{
    BROADCAST_ADDRESS, DiscoveredPeer, FIRST_CONTACT_GROUP, FIRST_CONTACT_INTERVAL_MS,
    FIRST_CONTACT_PORT, FirstContact, FirstContactOptions, ReceivedWebBeacon, beacon_name_for_peer,
};
pub use hub_link::{
    HUB_LINK_POLL_INTERVAL_MS, HUB_RECONNECT_INITIAL_DELAY_MS, HUB_RECONNECT_MAX_DELAY_MS,
};
pub use listener_registry::ListenerInfo;
pub use relay_server::{
    ALL_INTERFACES_HOST, MAX_RELAY_FRAME_BYTES, RELAY_ADMISSION_TIMEOUT_MS,
    RELAY_REQUEST_TIMEOUT_MS, RelayServer, RelayServerOptions,
};
pub use runtime::{
    AccountInviteHandle, AccountInviteOutcome, AccountJoinOptions, AccountJoinResult,
    CoordinatorRoleCallback, DeliveryCallback, ErrorCallback, NativeMeshCallbacks,
    NativeMeshConfig, NativeMeshNode, NativeRoomVerbHandler, PatchCallback, RoomRequestOrigin,
    SessionRequestContext,
};
pub use web_beacon::{
    WEB_BEACON_TYPE, WebBeacon, WebBeaconOptions, WebBeaconPayload, encode_web_beacon_payload,
    parse_web_beacon_payload,
};
pub use ws_dial::WS_CONNECT_TIMEOUT_MS;
