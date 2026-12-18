//! Native `cc-peer` Unix domain socket transport, re-exec alias pool, one-shot bridge,
//! and coordinator-owned default front (`#522`).

pub mod alias_pool;
pub mod alias_worker;
pub mod bridge;
pub mod front;
pub mod transport;

pub use alias_pool::{ReExecAliasPool, ReExecAliasPoolOptions};
pub use alias_worker::{ALIAS_WORKER_ARG, run_alias_worker_stdio};
pub use bridge::{
    BridgeCcPeerOptions, CcPeerBridgeHandle, WireCcPeerBridgeOptions, is_message_from_target,
    run_cc_peer_bridge, target_matches_registry_entry, to_cc_peer_ref, wire_cc_peer_bridge,
};
pub use front::{
    DefaultCcPeerFront, DefaultCcPeerFrontHandle, DefaultCcPeerFrontOptions, FrontErrorCallback,
    SessionExcludeFn, wire_default_cc_peer_front,
};
pub use transport::{
    AliasMessageCallback, AliasPoolPort, CcPeerClientPort, CcPeerMessageCallback, NativeCcPeer,
    NativeCcPeerOptions, SharedPeer, default_send_options,
};
