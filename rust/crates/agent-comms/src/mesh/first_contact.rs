//! Default-on UDP first-contact presence for coordinator-free mesh formation (`#341`, `#353`, `#517`).
//!
//! Binds shared UDP port 19877 (`SO_REUSEADDR` / `SO_REUSEPORT`), joins multicast group
//! `239.255.19.77` on `127.0.0.1` for same-host discovery, enables broadcast on `255.255.255.255`
//! for LAN discovery, sends an immediate beacon + probe, answers probes to both multi-receiver
//! destinations (never unicast), deduplicates discovered peers per instance, and forwards web
//! beacons without deduplication.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use super::udp_shared::bind_first_contact_udp_v4;
use super::web_beacon::parse_web_beacon_payload;

/// Shared UDP port used by both `FirstContact` and `MdnsDiscoveryBackend`.
pub const FIRST_CONTACT_PORT: u16 = 19877;

/// Administratively scoped multicast group joined on loopback (`127.0.0.1`).
pub const FIRST_CONTACT_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 19, 77);

/// Loopback interface used for multicast membership and sending.
pub const LOOPBACK_INTERFACE: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// Limited-broadcast address for LAN beacons and probes.
pub const BROADCAST_ADDRESS: Ipv4Addr = Ipv4Addr::BROADCAST;

/// Default periodic beacon interval in milliseconds.
pub const FIRST_CONTACT_INTERVAL_MS: u64 = 30_000;

/// Peer ID prefix length placed into human-readable beacon `name` fields.
pub const BEACON_NAME_PEER_ID_CHARS: usize = 8;

const BEACON_TYPE: &str = "agent-comms-beacon";
const PROBE_TYPE: &str = "agent-comms-probe";
const UDP_RECV_BUF_BYTES: usize = 65_535;

/// A peer discovered over UDP first contact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredPeer {
    pub peer_id: String,
    pub host: String,
    pub port: u16,
}

/// A web UI beacon heard on the first-contact port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedWebBeacon {
    pub peer_id: String,
    pub host: String,
    pub web_port: u16,
}

pub type PeerDiscoveredCallback = Arc<dyn Fn(DiscoveredPeer) + Send + Sync>;
pub type WebBeaconCallback = Arc<dyn Fn(ReceivedWebBeacon) + Send + Sync>;
pub type FirstContactErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Construction settings for [`FirstContact`].
#[derive(Clone)]
pub struct FirstContactOptions {
    pub peer_id: String,
    pub data_port: u16,
    pub name: String,
    pub port: u16,
    pub interval_ms: u64,
    pub on_peer_discovered: PeerDiscoveredCallback,
    pub on_web_beacon: Option<WebBeaconCallback>,
    pub on_error: Option<FirstContactErrorCallback>,
}

/// Generates the standard `agent-comms-<8chars>` beacon label matching TypeScript `startFirstContact`.
#[must_use]
pub fn beacon_name_for_peer(peer_id: &str) -> String {
    let prefix: String = peer_id.chars().take(BEACON_NAME_PEER_ID_CHARS).collect();
    format!("agent-comms-{prefix}")
}

/// Live UDP first-contact socket owner and background beacon/probe loop.
pub struct FirstContact {
    local_port: Option<u16>,
    stop_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl FirstContact {
    /// Starts UDP first contact on `options.port` (`19877` or `0` for tests).
    ///
    /// Never fails fatally: bind errors or loopback multicast errors are emitted through
    /// `options.on_error` (degrading cleanly to broadcast if multicast join fails).
    #[must_use]
    pub fn start(options: FirstContactOptions) -> Self {
        let (udp, multicast_err) =
            match bind_first_contact_udp_v4(options.port, FIRST_CONTACT_GROUP) {
                Ok(res) => res,
                Err(err) => {
                    emit_fc_error(&options.on_error, &err.to_string());
                    return Self {
                        local_port: None,
                        stop_tx: None,
                        task: None,
                    };
                }
            };

        if let Some(err) = multicast_err {
            emit_fc_error(&options.on_error, &err.to_string());
        }

        let bound_port = udp.local_addr().map(|a| a.port()).unwrap_or(options.port);
        let dest_port = if options.port == 0 {
            bound_port
        } else {
            options.port
        };

        let (stop_tx, mut stop_rx) = oneshot::channel();
        let beacon_bytes = json!({
            "type": BEACON_TYPE,
            "peerId": options.peer_id,
            "port": options.data_port,
            "name": options.name,
        })
        .to_string()
        .into_bytes();
        let probe_bytes = json!({ "type": PROBE_TYPE }).to_string().into_bytes();
        let group_dest = SocketAddrV4::new(FIRST_CONTACT_GROUP, dest_port);
        let bcast_dest = SocketAddrV4::new(BROADCAST_ADDRESS, dest_port);
        let interval_ms = options.interval_ms.max(1);

        let task = tokio::spawn(async move {
            let mut seen_peer_ids = HashSet::new();
            let mut buf = vec![0u8; UDP_RECV_BUF_BYTES];

            send_to_both(
                &udp,
                &beacon_bytes,
                group_dest,
                bcast_dest,
                &options.on_error,
            )
            .await;
            send_to_both(
                &udp,
                &probe_bytes,
                group_dest,
                bcast_dest,
                &options.on_error,
            )
            .await;

            let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            ticker.tick().await;

            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = ticker.tick() => {
                        send_to_both(&udp, &beacon_bytes, group_dest, bcast_dest, &options.on_error).await;
                    }
                    recv_res = udp.recv_from(&mut buf) => {
                        match recv_res {
                            Ok((len, src)) => {
                                let should_answer_probe = handle_datagram(
                                    &buf[..len],
                                    src,
                                    &options,
                                    &mut seen_peer_ids,
                                );
                                if should_answer_probe {
                                    send_to_both(
                                        &udp,
                                        &beacon_bytes,
                                        group_dest,
                                        bcast_dest,
                                        &options.on_error,
                                    )
                                    .await;
                                }
                            }
                            Err(err) => {
                                emit_fc_error(&options.on_error, &err.to_string());
                            }
                        }
                    }
                }
            }
        });

        Self {
            local_port: Some(bound_port),
            stop_tx: Some(stop_tx),
            task: Some(task),
        }
    }

    /// Returns the actual bound local UDP port (`None` if initial bind failed).
    #[must_use]
    pub const fn local_port(&self) -> Option<u16> {
        self.local_port
    }

    /// Stops the presence loop and releases the underlying UDP socket. Idempotent.
    pub async fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        self.local_port = None;
    }
}

impl Drop for FirstContact {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn send_to_both(
    udp: &UdpSocket,
    bytes: &[u8],
    group_dest: SocketAddrV4,
    bcast_dest: SocketAddrV4,
    on_error: &Option<FirstContactErrorCallback>,
) {
    for dest in [group_dest, bcast_dest] {
        if let Err(err) = udp.send_to(bytes, dest).await {
            emit_fc_error(on_error, &err.to_string());
        }
    }
}

fn emit_fc_error(cb: &Option<FirstContactErrorCallback>, msg: &str) {
    if let Some(cb) = cb {
        cb(msg);
    }
}

/// Processes a single incoming UDP datagram; returns `true` if a probe needs a fresh beacon reply.
fn handle_datagram(
    bytes: &[u8],
    src: SocketAddr,
    options: &FirstContactOptions,
    seen_peer_ids: &mut HashSet<String>,
) -> bool {
    let Ok(val) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };

    if let Some(wb) = parse_web_beacon_payload(&val) {
        if wb.peer_id == options.peer_id {
            return false;
        }
        if let Some(cb) = &options.on_web_beacon {
            cb(ReceivedWebBeacon {
                peer_id: wb.peer_id,
                host: src.ip().to_string(),
                web_port: wb.web_port,
            });
        }
        return false;
    }

    if let Some((peer_id, port)) = parse_first_contact_beacon(&val) {
        if peer_id == options.peer_id || !seen_peer_ids.insert(peer_id.clone()) {
            return false;
        }
        (options.on_peer_discovered)(DiscoveredPeer {
            peer_id,
            host: src.ip().to_string(),
            port,
        });
        return false;
    }

    is_probe_payload(&val)
}

fn parse_first_contact_beacon(value: &Value) -> Option<(String, u16)> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != BEACON_TYPE {
        return None;
    }
    let peer_id = obj.get("peerId")?.as_str()?;
    let port = parse_valid_port(obj.get("port")?)?;
    let _name = obj.get("name")?.as_str()?;
    Some((peer_id.to_owned(), port))
}

fn is_probe_payload(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|obj| obj.get("type"))
        .and_then(Value::as_str)
        == Some(PROBE_TYPE)
}

fn parse_valid_port(value: &Value) -> Option<u16> {
    let port = if let Some(n) = value.as_u64() {
        u16::try_from(n).ok()?
    } else {
        let f = value.as_f64()?;
        if !f.is_finite() || f.fract() != 0.0 || f <= 0.0 || f > f64::from(u16::MAX) {
            return None;
        }
        f as u16
    };
    (port > 0).then_some(port)
}
