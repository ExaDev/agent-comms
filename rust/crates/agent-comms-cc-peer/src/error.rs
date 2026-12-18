//! Protocol constants and error types for `agent-comms-cc-peer`.

use std::fmt;

/// Protocol version marker reported in `ccPeerVersion` matching `cc-peer@1.7.0`.
pub const CC_PEER_VERSION: &str = "1.7.0";

/// Cross-session protocol version (`peerProtocol`) written to registry entries.
pub const PEER_PROTOCOL_VERSION: i64 = 1;

/// Default heartbeat interval for touching the session registry entry (15 seconds).
pub const DEFAULT_HEARTBEAT_MS: u64 = 15_000;

/// Default UDS linger delay before closing an outbound socket after flushing (150 ms).
pub const DEFAULT_LINGER_MS: u64 = 150;

/// Maximum serialized wire frame length in UTF-16 code units, matching `cc-peer`'s `MAX_FRAME_CHARS`.
pub const MAX_FRAME_CHARS: usize = 120_000;

/// Byte length of the random per-socket `peerToken` (16 random bytes = 32 lowercase hex chars).
pub const PEER_TOKEN_BYTES: usize = 16;

/// Lowercase hex string length of `peerToken`.
pub const PEER_TOKEN_HEX_LENGTH: usize = 32;

/// Lowercase hex string length of each ephemeral HMAC-SHA256 `hop-chain` id.
pub const HOP_ID_HEX_LENGTH: usize = 24;

/// Grammar-level cap on `hop-chain` entries accepted by envelope parsing.
pub const MAX_HOP_CHAIN_GRAMMAR: usize = 32;

/// Default self-token repetition threshold tripping `hop-loop`.
pub const DEFAULT_MAX_SELF_HOPS: usize = 10;

/// Default parsed `hop-chain` length limit tripping `hop-runaway`.
pub const DEFAULT_MAX_CHAIN_LENGTH: usize = 28;

/// Default inbound body-hash deduplication window (30 seconds).
pub const DEFAULT_DEDUP_WINDOW_MS: u64 = 30_000;

/// Default cap on simultaneously tracked distinct senders in the inbound guard.
pub const DEFAULT_MAX_TRACKED_SENDERS: usize = 256;

/// Default outbound token bucket capacity (30 messages).
pub const DEFAULT_BUCKET_CAPACITY: f64 = 30.0;

/// Default outbound token bucket refill rate (0.5 tokens/sec = 1 message every 2s).
pub const DEFAULT_REFILL_PER_SECOND: f64 = 0.5;

/// ECMAScript `Number.MAX_SAFE_INTEGER` upper bound enforced by `cc-peer` JSON schemas.
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Domain error returned by `agent-comms-cc-peer` protocol operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CcPeerError {
    NoLiveInbox(String),
    UnknownPeer(String),
    MessageTooLarge { chars: usize, cap: usize },
    NotStarted(String),
    AliasStartFailed(String),
    AliasSendFailed(String),
    InvalidEnvelope(String),
    InvalidFrame(String),
    InvalidKeyFile(String),
    InvalidRegistryEntry(String),
    InvalidAliasIpc(String),
}

impl CcPeerError {
    /// Machine-readable error code matching `cc-peer`'s `CcPeerError.code` contract.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NoLiveInbox(_) => "NO_LIVE_INBOX",
            Self::UnknownPeer(_) => "UNKNOWN_PEER",
            Self::MessageTooLarge { .. } => "MESSAGE_TOO_LARGE",
            Self::NotStarted(_) => "NOT_STARTED",
            Self::AliasStartFailed(_) => "ALIAS_START_FAILED",
            Self::AliasSendFailed(_) => "ALIAS_SEND_FAILED",
            Self::InvalidEnvelope(_) => "INVALID_ENVELOPE",
            Self::InvalidFrame(_) => "INVALID_FRAME",
            Self::InvalidKeyFile(_) => "INVALID_KEY_FILE",
            Self::InvalidRegistryEntry(_) => "INVALID_REGISTRY_ENTRY",
            Self::InvalidAliasIpc(_) => "INVALID_ALIAS_IPC",
        }
    }
}

impl fmt::Display for CcPeerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLiveInbox(msg)
            | Self::UnknownPeer(msg)
            | Self::NotStarted(msg)
            | Self::AliasStartFailed(msg)
            | Self::AliasSendFailed(msg)
            | Self::InvalidEnvelope(msg)
            | Self::InvalidFrame(msg)
            | Self::InvalidKeyFile(msg)
            | Self::InvalidRegistryEntry(msg)
            | Self::InvalidAliasIpc(msg) => f.write_str(msg),
            Self::MessageTooLarge { chars, cap } => {
                write!(f, "serialized frame is {chars} chars, cap {cap}")
            }
        }
    }
}

impl std::error::Error for CcPeerError {}

pub(crate) fn hex_encode_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[must_use]
pub(crate) const fn is_valid_safe_int(value: i64) -> bool {
    value >= -MAX_SAFE_INTEGER && value <= MAX_SAFE_INTEGER
}

#[must_use]
pub(crate) const fn is_valid_safe_u64(value: u64) -> bool {
    value <= MAX_SAFE_INTEGER as u64
}
