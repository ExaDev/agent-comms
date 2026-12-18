//! Incremental newline-delimited stream decoder and inbound connection state machine.

use std::fmt;

use crate::envelope::{FromMode, parse_envelope};
use crate::error::MAX_FRAME_CHARS;
use crate::keyfile::verify_peer_token;
use crate::paths::Platform;
use crate::wire::{
    ControlFrame, PeerIdleNotice, PeerMessageStatus, WireFrame, decode_auth_line, decode_wire_frame,
};

/// Default byte capacity limit for [`LineDecoder`] (4x `MAX_FRAME_CHARS` = 480 KiB).
pub const DEFAULT_MAX_LINE_BUFFER_BYTES: usize = MAX_FRAME_CHARS * 4;

/// Failure returned by [`LineDecoder::push_bytes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineDecodeError {
    BufferOverflow { max_bytes: usize },
    InvalidUtf8,
}

impl fmt::Display for LineDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BufferOverflow { max_bytes } => {
                write!(f, "inbound line buffer exceeded {max_bytes} bytes")
            }
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in inbound cc-peer line"),
        }
    }
}

impl std::error::Error for LineDecodeError {}

/// Sans-IO newline-delimited UTF-8 line splitter matching `NodeInboundConnection`.
#[derive(Clone, Debug)]
pub struct LineDecoder {
    buf: Vec<u8>,
    max_bytes: usize,
}

impl Default for LineDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl LineDecoder {
    /// Creates a decoder capped at [`DEFAULT_MAX_LINE_BUFFER_BYTES`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            max_bytes: DEFAULT_MAX_LINE_BUFFER_BYTES,
        }
    }

    /// Creates a decoder with an explicit buffer limit.
    #[must_use]
    pub const fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
        }
    }

    /// Appends `chunk` and returns every complete `\n`-terminated line extracted.
    ///
    /// # Errors
    ///
    /// Returns [`LineDecodeError::BufferOverflow`] after clearing the buffer if the buffered line
    /// would exceed `max_bytes`, or [`LineDecodeError::InvalidUtf8`] after discarding an invalid
    /// UTF-8 line.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Result<Vec<String>, LineDecodeError> {
        if self.buf.len().saturating_add(chunk.len()) > self.max_bytes {
            self.buf.clear();
            return Err(LineDecodeError::BufferOverflow {
                max_bytes: self.max_bytes,
            });
        }
        self.buf.extend_from_slice(chunk);

        let mut lines = Vec::new();
        let mut cursor = 0usize;
        while let Some(rel_nl) = self.buf[cursor..].iter().position(|&b| b == b'\n') {
            let nl = cursor + rel_nl;
            let raw = &self.buf[cursor..nl];
            let stripped = raw.strip_suffix(b"\r").unwrap_or(raw);
            cursor = nl + 1;
            let Ok(text) = std::str::from_utf8(stripped) else {
                self.buf.drain(..cursor);
                return Err(LineDecodeError::InvalidUtf8);
            };
            lines.push(text.to_owned());
        }
        if cursor > 0 {
            self.buf.drain(..cursor);
        }
        Ok(lines)
    }
}

/// Decoded inbound user message matching `cc-peer`'s `InboundMessage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundMessage {
    pub from: Option<String>,
    pub from_session: Option<String>,
    pub from_name: Option<String>,
    pub from_mode: Option<FromMode>,
    pub hop_chain: Option<Vec<String>>,
    pub body: String,
    pub msg_id: String,
}

/// Event yielded as lines arrive on an accepted inbound connection.
#[derive(Clone, Debug, PartialEq)]
pub enum InboundEvent {
    Message(InboundMessage),
    Receipt(PeerMessageStatus),
    Idle(PeerIdleNotice),
    Control(ControlFrame),
    /// Non-Windows host noticed missing/wrong auth token but continues reading per `cc-peer`.
    AuthMismatch,
    /// Windows host enforces mandatory auth token and closes the connection immediately.
    CloseUnauthorized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthPhase {
    AwaitingAuthLine,
    Open,
    Closed,
}

/// Sans-IO state machine for one accepted connection (`CcPeer::handleConnection`).
#[derive(Clone, Debug)]
pub struct InboundConnectionState {
    own_token: String,
    platform: Platform,
    phase: AuthPhase,
    authenticated: bool,
}

impl InboundConnectionState {
    /// Starts an inbound connection expecting `own_token` on line 1.
    #[must_use]
    pub const fn new(own_token: String, platform: Platform) -> Self {
        Self {
            own_token,
            platform,
            phase: AuthPhase::AwaitingAuthLine,
            authenticated: false,
        }
    }

    /// Returns `true` when line 1 presented a constant-time matching `peerToken`.
    #[must_use]
    pub const fn is_authenticated(&self) -> bool {
        self.authenticated
    }

    /// Returns `true` when strict auth refusal (`Platform::Windows`) closed the connection.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        matches!(self.phase, AuthPhase::Closed)
    }

    /// Processes a single complete line from the peer socket.
    pub fn feed_line(&mut self, line: &str) -> Option<InboundEvent> {
        match self.phase {
            AuthPhase::Closed => None,
            AuthPhase::AwaitingAuthLine => {
                let auth_ok = decode_auth_line(line)
                    .is_ok_and(|auth| verify_peer_token(&self.own_token, &auth.token));
                self.authenticated = auth_ok;
                if auth_ok {
                    self.phase = AuthPhase::Open;
                    None
                } else if matches!(self.platform, Platform::Windows) {
                    self.phase = AuthPhase::Closed;
                    Some(InboundEvent::CloseUnauthorized)
                } else {
                    self.phase = AuthPhase::Open;
                    Some(InboundEvent::AuthMismatch)
                }
            }
            AuthPhase::Open => {
                let Ok(frame) = decode_wire_frame(line) else {
                    return None;
                };
                match frame {
                    WireFrame::User(u) => {
                        let env = parse_envelope(&u.message.content);
                        let msg = match env {
                            Some(e) => InboundMessage {
                                from: e.from,
                                from_session: e.from_session,
                                from_name: e.from_name,
                                from_mode: e.from_mode,
                                hop_chain: e.hop_chain,
                                body: e.body,
                                msg_id: u.msg_id,
                            },
                            None => InboundMessage {
                                from: None,
                                from_session: None,
                                from_name: None,
                                from_mode: None,
                                hop_chain: None,
                                body: u.message.content,
                                msg_id: u.msg_id,
                            },
                        };
                        Some(InboundEvent::Message(msg))
                    }
                    WireFrame::Control(ControlFrame::PeerMessageStatus(r)) => {
                        Some(InboundEvent::Receipt(r))
                    }
                    WireFrame::Control(ControlFrame::PeerIdleNotice(idle)) => {
                        Some(InboundEvent::Idle(idle))
                    }
                    WireFrame::Control(other) => Some(InboundEvent::Control(other)),
                }
            }
        }
    }
}
