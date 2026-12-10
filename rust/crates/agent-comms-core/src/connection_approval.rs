//! Inbound mesh connection approval state machine (`#500`).

use agent_comms_types::{DeliveryEvent, PeerInfo};
use serde::{Deserialize, Serialize};

/// Inbound peer metadata received with an approval-required connection request.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundConnectionRequest {
    pub peer_id: String,
    pub data_port: f64,
    pub name: String,
    pub fingerprint: String,
}

/// Pending inbound connection awaiting the owning agent's accept or reject decision.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInboundConnection {
    pub connection_id: String,
    pub peer_id: String,
    pub data_port: f64,
    pub name: String,
    pub fingerprint: String,
}

/// Outbound dial descriptor built by `connectToRemote`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectToRemoteParams {
    pub host: String,
    pub port: f64,
    pub peer_id: String,
    pub data_port: f64,
    pub name: String,
    pub fingerprint: String,
}

/// Sans-IO inbound connection admission manager preserving insertion order.
#[derive(Clone, Debug, Default)]
pub struct ConnectionApprovalCore {
    pending: Vec<PendingInboundConnection>,
}

impl ConnectionApprovalCore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a pending inbound connection request and returns its `connection_request` event.
    pub fn handle_connection_request(
        &mut self,
        connection_id: impl Into<String>,
        req: InboundConnectionRequest,
    ) -> DeliveryEvent {
        let connection_id = connection_id.into();
        let entry = PendingInboundConnection {
            connection_id: connection_id.clone(),
            peer_id: req.peer_id.clone(),
            data_port: req.data_port,
            name: req.name.clone(),
            fingerprint: req.fingerprint.clone(),
        };
        if let Some(slot) = self
            .pending
            .iter_mut()
            .find(|item| item.connection_id == connection_id)
        {
            *slot = entry;
        } else {
            self.pending.push(entry);
        }

        DeliveryEvent::ConnectionRequest {
            connection_id,
            peer_id: req.peer_id,
            data_port: req.data_port,
            name: req.name,
            fingerprint: req.fingerprint,
        }
    }

    /// Removes and returns a pending inbound connection for acceptance.
    ///
    /// # Errors
    ///
    /// Returns `"No pending connection <id>"` when unknown.
    pub fn accept_connection(
        &mut self,
        connection_id: &str,
    ) -> Result<PendingInboundConnection, String> {
        let Some(pos) = self
            .pending
            .iter()
            .position(|item| item.connection_id == connection_id)
        else {
            return Err(format!("No pending connection {connection_id}"));
        };
        Ok(self.pending.remove(pos))
    }

    /// Removes and returns a pending inbound connection for rejection.
    ///
    /// # Errors
    ///
    /// Returns `"No pending connection <id>"` when unknown.
    pub fn reject_connection(
        &mut self,
        connection_id: &str,
    ) -> Result<PendingInboundConnection, String> {
        let Some(pos) = self
            .pending
            .iter()
            .position(|item| item.connection_id == connection_id)
        else {
            return Err(format!("No pending connection {connection_id}"));
        };
        Ok(self.pending.remove(pos))
    }

    /// Lists all pending inbound connections in insertion order.
    #[must_use]
    pub fn list_pending_connections(&self) -> &[PendingInboundConnection] {
        &self.pending
    }

    /// Removes and returns all pending inbound connections (used during shutdown).
    pub fn drain_all(&mut self) -> Vec<PendingInboundConnection> {
        std::mem::take(&mut self.pending)
    }
}

/// Builds the remote dial request parameters, matching TS defaults (`name: ""`, `fingerprint: ""`).
#[must_use]
pub fn build_connect_to_remote(
    host: &str,
    port: f64,
    peer_id: &str,
    data_port: f64,
    local_agent_name: Option<&str>,
) -> ConnectToRemoteParams {
    ConnectToRemoteParams {
        host: host.to_owned(),
        port,
        peer_id: peer_id.to_owned(),
        data_port,
        name: local_agent_name.unwrap_or("").to_owned(),
        fingerprint: String::new(),
    }
}

/// Builds this peer's [`PeerInfo`] record when starting the data server only.
#[must_use]
pub fn build_self_peer_info(peer_id: &str, data_port: f64, started_at: &str) -> PeerInfo {
    PeerInfo {
        id: peer_id.to_owned(),
        port: data_port,
        started_at: started_at.to_owned(),
        host: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_list_accept_reject_and_missing_errors() {
        let mut core = ConnectionApprovalCore::new();
        let ev1 = core.handle_connection_request(
            "conn-1",
            InboundConnectionRequest {
                peer_id: "p1".to_owned(),
                data_port: 1001.0,
                name: "one".to_owned(),
                fingerprint: "fp1".to_owned(),
            },
        );
        assert!(matches!(ev1, DeliveryEvent::ConnectionRequest { .. }));
        core.handle_connection_request(
            "conn-2",
            InboundConnectionRequest {
                peer_id: "p2".to_owned(),
                data_port: 1002.0,
                name: "two".to_owned(),
                fingerprint: "fp2".to_owned(),
            },
        );
        assert_eq!(core.list_pending_connections().len(), 2);

        assert_eq!(core.accept_connection("conn-1").unwrap().peer_id, "p1");
        assert_eq!(
            core.accept_connection("conn-1").unwrap_err(),
            "No pending connection conn-1"
        );
        assert_eq!(core.reject_connection("conn-2").unwrap().peer_id, "p2");
        assert_eq!(
            core.reject_connection("conn-2").unwrap_err(),
            "No pending connection conn-2"
        );
    }

    #[test]
    fn builds_remote_params_and_peer_info() {
        let params = build_connect_to_remote("h", 4242.0, "owner", 5150.0, None);
        assert_eq!(params.name, "");
        assert_eq!(params.fingerprint, "");

        let info = build_self_peer_info("owner", 5150.0, "2026-01-01T00:00:00.000Z");
        assert_eq!(info.id, "owner");
        assert_eq!(info.port, 5150.0);
        assert_eq!(info.host, None);
    }
}
