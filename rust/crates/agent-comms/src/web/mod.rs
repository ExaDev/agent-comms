//! Native HTTP/1.1 + WebSocket pairing web server (`#519`).
//!
//! Serves static dashboard assets, `/web-console`, the loopback `/pair` page,
//! `/ws/hello` hosted-dashboard pairing, `GET /api/probe`, and LAN discovery
//! beacons while enforcing the shared access policy from `agent-comms-core`.

pub mod access;
pub mod api;
pub mod assets;
pub mod console_static;
pub mod event_publisher;
pub mod hyper_rt;
pub mod listen;
pub mod pairing;
pub mod request_handling;
pub mod server;

pub use access::{
    WebAccessPolicy, authorise_request, headers_to_authorise_map, is_normalised_hosted_origin,
    own_interface_addresses, own_network_interfaces, single_header_value,
};
pub use api::{
    DashboardApiHandler, DashboardBackend, DashboardError, DashboardWebServerHandle,
    DashboardWebServerOptions, PublisherWiring, attach_controller_to_publisher,
    create_dashboard_web_server,
};
pub use assets::{AssetLoader, AssetLookup, AssetPayload, WebAssetsSource};
pub use console_static::{WEB_CONSOLE_MOUNT, resolve_web_console_dist, serve_web_console};
pub use event_publisher::{MeshEventPublisher, PublisherClock};
pub use listen::{BoundWebListener, WebBindError, bind_web_listener};
pub use pairing::{
    HostedSessions, PairingSecretError, PairingSecretStore, PairingTicketBook, ensure_secret_dir,
    pairing_secret_file, read_pairing_secret, rotate_pairing_secret,
};
pub use request_handling::{
    BodyReadError, DEFAULT_REQUEST_TIMEOUT_MS, SseBodyStream, WebBody, WebResponse,
    read_bounded_body,
};
pub use server::{
    PairingOptions, WebApiHandler, WebRequestContext, WebServerHandle, WebServerOptions,
    start_web_server,
};
