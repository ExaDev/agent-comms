//! LAN advertisement and parsing of web UI UDP beacons (`#346`, `#353`, `#517`).
//!
//! Send-only beacons announce `{ type: "agent-comms-web-beacon", peerId, webPort }`
//! on the shared first-contact UDP port every 30 s. Access tokens are never broadcast;
//! receivers learn the web host from the datagram source IP.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use super::first_contact::{
    BROADCAST_ADDRESS, FIRST_CONTACT_GROUP, FIRST_CONTACT_INTERVAL_MS, FIRST_CONTACT_PORT,
};
use super::udp_shared::bind_ephemeral_udp_v4_multicast;

/// Beacon type discriminator distinct from `agent-comms-beacon`.
pub const WEB_BEACON_TYPE: &str = "agent-comms-web-beacon";

/// Error callback invoked on non-fatal UDP bind/send failures.
pub type WebBeaconErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Parsed payload carried by a LAN web UI beacon datagram.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebBeaconPayload {
    pub peer_id: String,
    pub web_port: u16,
}

/// Narrowing validator matching TypeScript `isWebBeaconPayload`.
///
/// Rejects non-objects, wrong `type`, non-string `peerId`, non-integer `webPort`,
/// and ports outside `1..=65535`.
#[must_use]
pub fn parse_web_beacon_payload(value: &Value) -> Option<WebBeaconPayload> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != WEB_BEACON_TYPE {
        return None;
    }
    let peer_id = obj.get("peerId")?.as_str()?;
    let port_val = obj.get("webPort")?;
    let port = if let Some(n) = port_val.as_u64() {
        u16::try_from(n).ok()?
    } else {
        let f = port_val.as_f64()?;
        if !f.is_finite() || f.fract() != 0.0 || f <= 0.0 || f > f64::from(u16::MAX) {
            return None;
        }
        f as u16
    };
    if port == 0 {
        return None;
    }
    Some(WebBeaconPayload {
        peer_id: peer_id.to_owned(),
        web_port: port,
    })
}

/// Serialises a canonical web beacon datagram payload.
#[must_use]
pub fn encode_web_beacon_payload(peer_id: &str, web_port: u16) -> String {
    json!({
        "type": WEB_BEACON_TYPE,
        "peerId": peer_id,
        "webPort": web_port,
    })
    .to_string()
}

/// Configuration for [`WebBeacon::start`].
#[derive(Clone)]
pub struct WebBeaconOptions {
    pub peer_id: String,
    pub web_port: u16,
    pub port: u16,
    pub address: Ipv4Addr,
    pub interval_ms: u64,
    pub on_error: Option<WebBeaconErrorCallback>,
}

impl WebBeaconOptions {
    /// Creates options defaulting to limited broadcast on `FIRST_CONTACT_PORT` every 30 s.
    #[must_use]
    pub fn new(peer_id: impl Into<String>, web_port: u16) -> Self {
        Self {
            peer_id: peer_id.into(),
            web_port,
            port: FIRST_CONTACT_PORT,
            address: BROADCAST_ADDRESS,
            interval_ms: FIRST_CONTACT_INTERVAL_MS,
            on_error: None,
        }
    }
}

/// Handle owning a periodic send-only web UI UDP beacon task.
pub struct WebBeacon {
    task: Option<JoinHandle<()>>,
}

impl WebBeacon {
    /// Starts beaconing immediately and on `options.interval_ms`.
    ///
    /// Never fails fatally: socket bind or send errors are surfaced via `options.on_error`.
    #[must_use]
    pub fn start(options: WebBeaconOptions) -> Self {
        let enable_broadcast = options.address == BROADCAST_ADDRESS;
        let enable_loopback_multicast = enable_broadcast || options.address.is_multicast();
        let socket =
            match bind_ephemeral_udp_v4_multicast(enable_broadcast, enable_loopback_multicast) {
                Ok(sock) => sock,
                Err(err) => {
                    if let Some(cb) = &options.on_error {
                        cb(&err.to_string());
                    }
                    return Self { task: None };
                }
            };

        let message = encode_web_beacon_payload(&options.peer_id, options.web_port).into_bytes();
        let mut targets = Vec::with_capacity(2);
        if enable_broadcast {
            targets.push(SocketAddrV4::new(FIRST_CONTACT_GROUP, options.port));
        }
        targets.push(SocketAddrV4::new(options.address, options.port));
        let interval_ms = options.interval_ms.max(1);
        let on_error = options.on_error;

        let task = tokio::spawn(async move {
            let send_once = || async {
                for &target in &targets {
                    if let Err(err) = socket.send_to(&message, target).await
                        && let Some(cb) = &on_error
                    {
                        cb(&err.to_string());
                    }
                }
            };

            send_once().await;

            let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                send_once().await;
            }
        });

        Self { task: Some(task) }
    }

    /// Stops beaconing and waits for the background task and UDP socket to close. Idempotent.
    pub async fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for WebBeacon {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
