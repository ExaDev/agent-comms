//! Bridge port-range TCP binding with fallback to `:0` when all range ports are occupied.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};

use agent_comms_core::web_access::resolve_web_bind_host;
use agent_comms_core::web_pairing::bridge_port_range;
use agent_comms_types::CommsError;
use tokio::net::TcpListener;

/// Error returned when binding the bridge web server TCP socket fails.
#[derive(Debug)]
pub struct WebBindError {
    pub message: String,
    pub code: Option<String>,
}

impl fmt::Display for WebBindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WebBindError {}

impl From<CommsError> for WebBindError {
    fn from(err: CommsError) -> Self {
        Self {
            message: err.message,
            code: Some(err.code),
        }
    }
}

/// Active TCP listener bound by [`bind_web_listener`], along with resolved host/port metadata.
#[derive(Debug)]
pub struct BoundWebListener {
    pub listener: TcpListener,
    pub bind_host: String,
    pub port: u16,
    /// When the default bridge range was saturated and `:0` was bound, holds the requested base port.
    pub fallback_from: Option<u16>,
    /// Preserved env error if fallback resolution was needed (currently propagated as `Err`).
    pub local_addr: SocketAddr,
}

async fn resolve_bind_addrs(bind_host: &str, port: u16) -> Result<Vec<SocketAddr>, WebBindError> {
    if let Ok(ip) = bind_host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((bind_host, port))
        .await
        .map_err(|err| WebBindError {
            message: format!("Failed to resolve web bind host \"{bind_host}\": {err}"),
            code: None,
        })?
        .collect();
    if addrs.is_empty() {
        return Err(WebBindError {
            message: format!("No addresses resolved for web bind host \"{bind_host}\""),
            code: None,
        });
    }
    // Prefer IPv4 first when localhost resolves to both ::1 and 127.0.0.1 for parity with Node 127.0.0.1.
    let mut ipv4 = Vec::new();
    let mut other = Vec::new();
    for addr in addrs {
        if addr.is_ipv4() {
            ipv4.push(addr);
        } else {
            other.push(addr);
        }
    }
    ipv4.extend(other);
    Ok(ipv4)
}

async fn try_bind_port(bind_host: &str, port: u16) -> Result<TcpListener, io::Error> {
    let addrs = resolve_bind_addrs(bind_host, port)
        .await
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.message))?;

    let mut last_err = None;
    for addr in addrs {
        match TcpListener::bind(addr).await {
            Ok(listener) => return Ok(listener),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "No bind address")))
}

/// Binds the web server listener according to `port`, `port_base`, and `host` / `env`.
///
/// - When `port` is `None`: probes `bridge_port_range(port_base)` in order; if every port in the
///   range returns `AddrInUse`, falls back to `:0` (ephemeral OS port) and sets `fallback_from`.
/// - When `port` is `Some(0)`: binds an ephemeral OS port with `fallback_from = None`.
/// - When `port` is `Some(p)` (`p > 0`): binds `{bind_host}:{p}` directly without falling back.
/// - Non-`AddrInUse` bind errors fail immediately without falling back.
///
/// # Errors
///
/// Returns [`WebBindError`] if host resolution fails, `port_base` is outside the unprivileged range,
/// or socket binding fails cleanly.
pub async fn bind_web_listener(
    port: Option<u16>,
    port_base: Option<u16>,
    host: Option<&str>,
    env: &HashMap<String, String>,
) -> Result<BoundWebListener, WebBindError> {
    let bind_host = resolve_web_bind_host(host, env)?;

    if let Some(explicit_port) = port {
        let listener = try_bind_port(&bind_host, explicit_port)
            .await
            .map_err(|err| WebBindError {
                message: format!(
                    "Failed to bind web listener on {bind_host}:{explicit_port}: {err}"
                ),
                code: None,
            })?;
        let local_addr = listener.local_addr().map_err(|err| WebBindError {
            message: format!("Failed to inspect bound address: {err}"),
            code: None,
        })?;
        return Ok(BoundWebListener {
            listener,
            bind_host,
            port: local_addr.port(),
            fallback_from: None,
            local_addr,
        });
    }

    let range = bridge_port_range(port_base)?;
    let first_port = range[0];

    for candidate in range {
        match try_bind_port(&bind_host, candidate).await {
            Ok(listener) => {
                let local_addr = listener.local_addr().map_err(|err| WebBindError {
                    message: format!("Failed to inspect bound address: {err}"),
                    code: None,
                })?;
                return Ok(BoundWebListener {
                    listener,
                    bind_host,
                    port: local_addr.port(),
                    fallback_from: None,
                    local_addr,
                });
            }
            Err(err) if err.kind() == io::ErrorKind::AddrInUse => continue,
            Err(err) => {
                return Err(WebBindError {
                    message: format!(
                        "Failed to bind web listener on {bind_host}:{candidate}: {err}"
                    ),
                    code: None,
                });
            }
        }
    }

    let listener = try_bind_port(&bind_host, 0)
        .await
        .map_err(|err| WebBindError {
            message: format!(
                "Failed to bind ephemeral fallback web listener on {bind_host}:0: {err}"
            ),
            code: None,
        })?;
    let local_addr = listener.local_addr().map_err(|err| WebBindError {
        message: format!("Failed to inspect bound address: {err}"),
        code: None,
    })?;
    Ok(BoundWebListener {
        listener,
        bind_host,
        port: local_addr.port(),
        fallback_from: Some(first_port),
        local_addr,
    })
}
