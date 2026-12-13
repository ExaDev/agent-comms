//! Native peer mesh runtime wrapping `agent_comms_core::mesh_node::MeshNode`
//! with Tokio timers, `wire-mesh-core` mutual-TLS sessions, listener registry,
//! quarantine gating, coordinator election, WebSocket hub links, and coordinator relay serving.

pub mod cbor_json;
pub mod hub_link;
pub mod hub_session;
pub mod listener_registry;
pub mod pending_connection;
pub mod relay_role;
pub mod relay_server;
pub mod relay_uplink;
pub mod runtime;
pub mod ws_dial;

use wire_mesh_wire::tokens::CapabilityScope;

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

pub use hub_link::{
    HUB_LINK_POLL_INTERVAL_MS, HUB_RECONNECT_INITIAL_DELAY_MS, HUB_RECONNECT_MAX_DELAY_MS,
};
pub use listener_registry::ListenerInfo;
pub use relay_server::{
    ALL_INTERFACES_HOST, MAX_RELAY_FRAME_BYTES, RELAY_ADMISSION_TIMEOUT_MS,
    RELAY_REQUEST_TIMEOUT_MS, RelayServer, RelayServerOptions,
};
pub use runtime::{
    NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode, NativeRoomVerbHandler,
    RoomRequestOrigin, SessionRequestContext,
};
pub use ws_dial::WS_CONNECT_TIMEOUT_MS;
