//! User-friendly explanations and per-condition deduplication for mesh transport errors.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::display_name::short_id;
use crate::peer_link_error::{PeerLinkAction, PeerLinkError};

/// Deduplication key and plain-language message produced by [`describe_mesh_error`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DescribedMeshError {
    pub key: String,
    pub message: String,
}

/// Abstract mesh error shapes classified by [`describe_mesh_error`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MeshErrorCause {
    Error {
        message: String,
    },
    Errno {
        code: String,
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    PeerLink {
        action: PeerLinkKind,
        peer_id: String,
        #[serde(default)]
        port: Option<u16>,
        cause: Box<MeshErrorCause>,
    },
    IdentityUnusable {
        path: String,
        message: String,
    },
}

/// Wire JSON tag for peer-link operation type in [`MeshErrorCause`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerLinkKind {
    Dial,
    Send,
}

impl MeshErrorCause {
    /// Converts from a concrete [`PeerLinkError`] raised by a transport.
    #[must_use]
    pub fn from_peer_link_error(err: &PeerLinkError) -> Self {
        let cause = match &err.errno_code {
            Some(code) => Self::Errno {
                code: code.clone(),
                message: err.cause_message.clone(),
            },
            None => Self::Error {
                message: err.cause_message.clone(),
            },
        };
        Self::PeerLink {
            action: match err.action {
                PeerLinkAction::Dial => PeerLinkKind::Dial,
                PeerLinkAction::Send => PeerLinkKind::Send,
            },
            peer_id: err.peer_id.clone(),
            port: err.port,
            cause: Box::new(cause),
        }
    }

    /// Returns the error message text if present directly on this error or its inner cause.
    #[must_use]
    pub fn display_message(&self) -> String {
        match self {
            Self::Error { message }
            | Self::Errno { message, .. }
            | Self::IdentityUnusable { message, .. } => message.clone(),
            Self::PeerLink { cause, .. } => cause.display_message(),
        }
    }

    fn errno_code(&self) -> Option<&str> {
        match self {
            Self::Errno { code, .. } => Some(code.as_str()),
            Self::PeerLink { cause, .. } => cause.errno_code(),
            _ => None,
        }
    }
}

/// Classifies known transient or fatal mesh error causes into a deduplication key and guidance text.
#[must_use]
pub fn describe_mesh_error(err: &MeshErrorCause) -> Option<DescribedMeshError> {
    match err {
        MeshErrorCause::PeerLink {
            action,
            peer_id,
            port,
            cause,
        } => {
            let short = short_id(peer_id);
            match action {
                PeerLinkKind::Send => Some(DescribedMeshError {
                    key: format!("peer-send:{peer_id}"),
                    message: format!(
                        "The connection to peer {short} dropped while a message was being sent ({}). The peer most likely exited or restarted.",
                        cause.display_message()
                    ),
                }),
                PeerLinkKind::Dial => {
                    let port_num = port.unwrap_or(0);
                    match cause.errno_code() {
                        Some(code @ ("ECONNREFUSED" | "ECONNRESET")) => Some(DescribedMeshError {
                            key: format!("peer-gone:{peer_id}"),
                            message: format!(
                                "Could not connect to peer {short} on port {port_num} ({code}). Its agent most likely exited or restarted, leaving a stale address behind, and no action is needed. If a peer that should be running stays unreachable, check that nothing is blocking connections to localhost."
                            ),
                        }),
                        _ => Some(DescribedMeshError {
                            key: format!("peer-dial:{peer_id}"),
                            message: format!(
                                "Could not connect to peer {short} on port {port_num}: {}",
                                cause.display_message()
                            ),
                        }),
                    }
                }
            }
        }
        MeshErrorCause::IdentityUnusable { path, message } => Some(DescribedMeshError {
            key: format!("identity-unusable:{path}"),
            message: message.clone(),
        }),
        MeshErrorCause::Errno { code, .. }
            if matches!(code.as_str(), "ENETUNREACH" | "EHOSTUNREACH" | "ENETDOWN") =>
        {
            Some(DescribedMeshError {
                key: format!("no-network:{code}"),
                message: format!(
                    "Could not reach the local network to look for agents on other machines ({code}). Check that the network is connected; agents on this machine still find each other, and discovery of other machines resumes once a network is available."
                ),
            })
        }
        _ => None,
    }
}

/// Formats one mesh error line with the standard `agent-comms: ` prefix and trailing newline.
#[must_use]
pub fn format_mesh_error(message: &str) -> String {
    format!("agent-comms: {message}\n")
}

/// Deduplicating reporter emitting recognised mesh error conditions at most once per key.
#[derive(Clone, Debug, Default)]
pub struct MeshErrorReporter {
    seen: HashSet<String>,
}

impl MeshErrorReporter {
    /// Creates a new reporter with an empty seen-key set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Formats a log line for `err`, suppressing duplicate recognised keys and returning `None` when suppressed.
    pub fn report(&mut self, err: &MeshErrorCause) -> Option<String> {
        if let Some(described) = describe_mesh_error(err) {
            if !self.seen.insert(described.key) {
                return None;
            }
            return Some(format_mesh_error(&described.message));
        }
        Some(format_mesh_error(&err.display_message()))
    }
}
