//! Peer dial and send error context carried on mesh failure notifications.

use std::fmt;

/// Operation that failed on a peer TCP/mesh link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerLinkAction {
    Dial,
    Send,
}

/// Structured link error preserving the target peer ID, optional dial port, and underlying cause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerLinkError {
    pub action: PeerLinkAction,
    pub peer_id: String,
    pub port: Option<u16>,
    pub errno_code: Option<String>,
    pub cause_message: String,
}

impl PeerLinkError {
    /// Creates a `dial` error naming the target peer and port.
    #[must_use]
    pub fn dial(
        peer_id: impl Into<String>,
        port: u16,
        errno_code: Option<String>,
        cause_message: impl Into<String>,
    ) -> Self {
        Self {
            action: PeerLinkAction::Dial,
            peer_id: peer_id.into(),
            port: Some(port),
            errno_code,
            cause_message: cause_message.into(),
        }
    }

    /// Creates a `send` error naming the target peer.
    #[must_use]
    pub fn send(
        peer_id: impl Into<String>,
        errno_code: Option<String>,
        cause_message: impl Into<String>,
    ) -> Self {
        Self {
            action: PeerLinkAction::Send,
            peer_id: peer_id.into(),
            port: None,
            errno_code,
            cause_message: cause_message.into(),
        }
    }
}

impl fmt::Display for PeerLinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.action {
            PeerLinkAction::Dial => write!(
                f,
                "connectToPeer({}, port {}): {}",
                self.peer_id,
                self.port.unwrap_or(0),
                self.cause_message
            ),
            PeerLinkAction::Send => {
                write!(f, "send({}) failed: {}", self.peer_id, self.cause_message)
            }
        }
    }
}

impl std::error::Error for PeerLinkError {}
