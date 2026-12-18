//! Sans-IO outbound send/subscribe state machine matching `CcPeer`.

use crate::envelope::{EnvelopeAttributes, FromMode, build_envelope};
use crate::error::{CcPeerError, PEER_PROTOCOL_VERSION};
use crate::keyfile::{PeerKeyFile, validate_key_file};
use crate::pacer::{Pacer, PacerConfig};
use crate::wire::{
    ControlFrame, FileAttachment, NotifyWhenIdle, Priority, UserFrame, UserMessage, WireFrame,
    encode_exchange_lines,
};

/// Controls `from-mode` attestation attached to an outbound `send()` (`SendOptions.fromMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FromModeOption {
    /// Attaches `"bypass"` when `options.fromMode` is omitted (`undefined` in TypeScript).
    #[default]
    DefaultBypass,
    /// Explicitly attests the caller's permission mode.
    Attested(FromMode),
    /// Deliberately omits `from-mode` (`fromMode: false` in TypeScript -> receiver holds message).
    Unattested,
}

impl FromModeOption {
    #[must_use]
    pub const fn resolve(self) -> Option<FromMode> {
        match self {
            Self::DefaultBypass => Some(FromMode::Bypass),
            Self::Attested(mode) => Some(mode),
            Self::Unattested => None,
        }
    }
}

/// Outbound delivery options matching `cc-peer`'s `SendOptions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendOptions {
    pub priority: Priority,
    pub from_mode: FromModeOption,
    pub session_id: Option<String>,
    pub hop_chain: Option<Vec<String>>,
    pub file_attachments: Option<Vec<FileAttachment>>,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            priority: Priority::Next,
            from_mode: FromModeOption::DefaultBypass,
            session_id: None,
            hop_chain: None,
            file_attachments: None,
        }
    }
}

/// Ready-to-write auth + wire frame exchange prepared by [`CcPeerState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedExchange {
    pub socket_path: String,
    pub msg_id: String,
    pub lines: [String; 2],
    /// Milliseconds the runtime must sleep before dispatching if `> 0`.
    pub wait_ms: u64,
}

/// Formats 16 random bytes into a canonical hyphenated lowercase RFC 4122 UUID v4 string.
#[must_use]
pub fn format_uuid_v4(random_bytes: &[u8; 16]) -> String {
    let mut b = *random_bytes;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Sans-IO local peer session state backing `send()`, `subscribeIdle()`, and inbound auth.
#[derive(Clone, Debug)]
pub struct CcPeerState {
    own_socket_path: String,
    own_name: Option<String>,
    own_session_id: Option<String>,
    own_key: PeerKeyFile,
    pacer: Pacer,
    started: bool,
    stopped: bool,
}

impl CcPeerState {
    /// Creates an already-started peer state once socket, keyfile, and registry have been bound.
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError::InvalidKeyFile`] when `own_key` fails validation.
    pub fn started(
        own_socket_path: String,
        own_name: Option<String>,
        own_session_id: Option<String>,
        own_key: PeerKeyFile,
        now_ms: u64,
    ) -> Result<Self, CcPeerError> {
        validate_key_file(&own_key)?;
        Ok(Self {
            own_socket_path,
            own_name,
            own_session_id,
            own_key,
            pacer: Pacer::new(now_ms, PacerConfig::default()),
            started: true,
            stopped: false,
        })
    }

    /// Creates an unstarted peer state that rejects `prepare_send`/`prepare_subscribe_idle` with
    /// [`CcPeerError::NotStarted`] until started.
    #[must_use]
    pub fn unstarted(
        own_socket_path: String,
        own_name: Option<String>,
        own_session_id: Option<String>,
        own_key: PeerKeyFile,
        now_ms: u64,
    ) -> Self {
        Self {
            own_socket_path,
            own_name,
            own_session_id,
            own_key,
            pacer: Pacer::new(now_ms, PacerConfig::default()),
            started: false,
            stopped: false,
        }
    }

    /// Marks this peer stopped idempotently.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.started && !self.stopped
    }

    #[must_use]
    pub fn own_socket_path(&self) -> &str {
        &self.own_socket_path
    }

    #[must_use]
    pub fn own_key(&self) -> &PeerKeyFile {
        &self.own_key
    }

    /// Consumes a pacer token after the runtime finishes waiting `wait_ms`.
    pub fn consume_pacer_token(&mut self, now_ms: u64) -> bool {
        self.pacer.try_reserve(now_ms)
    }

    /// Encodes a `<cross-session-message>` user frame and target auth line (`CcPeer::send`).
    ///
    /// If `wait_ms == 0`, reserves one pacer token immediately; otherwise `wait_ms > 0` indicates how
    /// long the caller must wait before writing and calling [`Self::consume_pacer_token`].
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError::NotStarted`], [`CcPeerError::InvalidKeyFile`],
    /// [`CcPeerError::InvalidEnvelope`], [`CcPeerError::InvalidFrame`], or
    /// [`CcPeerError::MessageTooLarge`].
    pub fn prepare_send(
        &mut self,
        target_socket_path: &str,
        target_key: &PeerKeyFile,
        body: &str,
        options: &SendOptions,
        msg_id: String,
        now_ms: u64,
    ) -> Result<PreparedExchange, CcPeerError> {
        if !self.is_running() {
            return Err(CcPeerError::NotStarted("peer is not running".to_owned()));
        }
        validate_key_file(target_key)?;
        let from = format!("uds:{}", self.own_socket_path);
        let session = options
            .session_id
            .as_deref()
            .or(self.own_session_id.as_deref())
            .map(str::to_owned);
        let envelope = build_envelope(
            &EnvelopeAttributes {
                from: from.clone(),
                from_session: session,
                hop_chain: options.hop_chain.clone(),
                from_name: self.own_name.clone(),
                from_mode: options.from_mode.resolve(),
            },
            body,
        )?;
        let frame = WireFrame::User(UserFrame {
            msg_v: PEER_PROTOCOL_VERSION,
            msg_id: msg_id.clone(),
            msg_type: "user".to_owned(),
            message: UserMessage {
                role: "user".to_owned(),
                content: envelope,
            },
            priority: options.priority,
            from,
            session_id: options.session_id.clone(),
            file_attachments: options.file_attachments.clone(),
        });
        let lines = encode_exchange_lines(&target_key.peer_token, &frame)?;
        let wait_ms = self.pacer.ms_until_next_token(now_ms);
        if wait_ms == 0 {
            let _ = self.pacer.try_reserve(now_ms);
        }
        Ok(PreparedExchange {
            socket_path: target_socket_path.to_owned(),
            msg_id,
            lines,
            wait_ms,
        })
    }

    /// Encodes a `notify_when_idle` control exchange (`CcPeer::subscribeIdle`).
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError::NotStarted`], [`CcPeerError::InvalidKeyFile`], or
    /// [`CcPeerError::InvalidFrame`].
    pub fn prepare_subscribe_idle(
        &self,
        target_socket_path: &str,
        target_key: &PeerKeyFile,
        msg_id: String,
    ) -> Result<PreparedExchange, CcPeerError> {
        if !self.is_running() {
            return Err(CcPeerError::NotStarted("peer is not running".to_owned()));
        }
        validate_key_file(target_key)?;
        let frame = WireFrame::Control(ControlFrame::NotifyWhenIdle(NotifyWhenIdle {
            from: format!("uds:{}", self.own_socket_path),
            from_mode: Some(FromMode::Bypass),
            msg_v: PEER_PROTOCOL_VERSION,
            msg_id: msg_id.clone(),
        }));
        let lines = encode_exchange_lines(&target_key.peer_token, &frame)?;
        Ok(PreparedExchange {
            socket_path: target_socket_path.to_owned(),
            msg_id,
            lines,
            wait_ms: 0,
        })
    }
}
