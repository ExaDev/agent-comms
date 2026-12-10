//! Native peer mesh runtime wrapping `agent_comms_core::mesh_node::MeshNode`
//! with Tokio timers, `wire-mesh-core` mutual-TLS sessions, listener registry,
//! quarantine gating, coordinator election, and local gossip synchronization.

pub mod cbor_json;
pub mod listener_registry;
pub mod pending_connection;
pub mod runtime;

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

pub use listener_registry::ListenerInfo;
pub use runtime::{
    NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode, NativeRoomVerbHandler,
    RoomRequestOrigin, SessionRequestContext,
};
