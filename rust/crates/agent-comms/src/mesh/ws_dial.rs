//! WebSocket dial helper (`ws://` and `wss://` only) with a 10 s connect timeout
//! matching `src/core/ws-dial.ts`.

use std::time::Duration;

use wire_mesh_kernel::ports::{Connection, Transport};
use wire_mesh_tokio::adapters::{TlsTransport, WsTransport};

use super::cbor_json::format_host_port;

/// Maximum time to wait for a WebSocket TCP/TLS/HTTP-upgrade dial (10 seconds).
pub const WS_CONNECT_TIMEOUT_MS: u64 = 10_000;

/// Rejects addresses that are neither `ws://` nor `wss://` URLs with a non-empty host/path.
///
/// # Errors
///
/// Returns an explanatory error if the scheme is missing, unsupported, or empty after `://`.
pub fn assert_ws_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"));
    if rest.is_some_and(|tail| !tail.is_empty()) {
        Ok(())
    } else {
        Err(format!("expected a ws:// or wss:// URL, got \"{url}\""))
    }
}

/// Returns `true` if `host` begins with `ws://` or `wss://`.
#[must_use]
pub fn is_ws_scheme(host: &str) -> bool {
    host.starts_with("ws://") || host.starts_with("wss://")
}

/// Dials `url` (`ws://` or `wss://`) over `wire-mesh-core::adapters::WsTransport` with the
/// default 10 s connect timeout.
///
/// # Errors
///
/// Returns an error if the URL scheme is invalid, dialing times out, or the upgrade fails.
pub async fn connect_ws_url(url: &str) -> Result<Box<dyn Connection>, String> {
    connect_ws_url_with_timeout(url, Duration::from_millis(WS_CONNECT_TIMEOUT_MS)).await
}

/// Dials `url` (`ws://` or `wss://`) bounded by `timeout`.
///
/// # Errors
///
/// Returns an error if the URL scheme is invalid, `timeout` elapses, or the upgrade fails.
pub async fn connect_ws_url_with_timeout(
    url: &str,
    timeout: Duration,
) -> Result<Box<dyn Connection>, String> {
    assert_ws_url(url)?;
    let transport = WsTransport::new();
    match tokio::time::timeout(timeout, transport.connect(url)).await {
        Ok(Ok(conn)) => Ok(conn),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err(format!(
            "ws dial timed out after {}ms: {url}",
            timeout.as_millis()
        )),
    }
}

/// Dials a remote for `connect_to_remote`: a `ws://` or `wss://` URL via [`connect_ws_url`],
/// rejecting any other `://` URL scheme, and otherwise dialing `host:port` over `tls_transport`.
///
/// # Errors
///
/// Returns an error on unsupported URL schemes or dial failure.
pub async fn dial_remote(
    tls_transport: &TlsTransport,
    host: &str,
    port: u16,
) -> Result<Box<dyn Connection>, String> {
    if is_ws_scheme(host) {
        return connect_ws_url(host).await;
    }
    if host.contains("://") {
        return Err(format!(
            "expected a hostname or a ws:// / wss:// URL, got \"{host}\""
        ));
    }
    tls_transport
        .connect(&format_host_port(host, port))
        .await
        .map_err(|err| err.to_string())
}
