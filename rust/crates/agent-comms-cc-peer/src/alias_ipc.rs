//! Parent/worker IPC contract for reply-alias child processes (`alias-ipc`).

use serde::{Deserialize, Serialize};

use crate::envelope::FromMode;
use crate::error::CcPeerError;
use crate::framing::InboundMessage;
use crate::roster::PeerRef;

/// Strict single-key target selector matching `AliasSendTargetSchema`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AliasSendTarget {
    Pid(AliasPidTarget),
    Name(AliasNameTarget),
    Address(AliasAddressTarget),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasPidTarget {
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasNameTarget {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasAddressTarget {
    pub address: String,
}

impl From<&PeerRef> for AliasSendTarget {
    fn from(value: &PeerRef) -> Self {
        match value {
            PeerRef::Pid(pid) => Self::Pid(AliasPidTarget { pid: *pid }),
            PeerRef::Name(name) => Self::Name(AliasNameTarget { name: name.clone() }),
            PeerRef::Address(address) => Self::Address(AliasAddressTarget {
                address: address.clone(),
            }),
        }
    }
}

impl From<AliasSendTarget> for PeerRef {
    fn from(value: AliasSendTarget) -> Self {
        match value {
            AliasSendTarget::Pid(t) => Self::Pid(t.pid),
            AliasSendTarget::Name(t) => Self::Name(t.name),
            AliasSendTarget::Address(t) => Self::Address(t.address),
        }
    }
}

/// Command sent from an alias pool supervisor to one alias worker process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AliasCommand {
    Start {
        name: String,
        #[serde(rename = "homeDir", skip_serializing_if = "Option::is_none")]
        home_dir: Option<String>,
        #[serde(rename = "socketDir", skip_serializing_if = "Option::is_none")]
        socket_dir: Option<String>,
        #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    Stop,
    Send {
        #[serde(rename = "requestId")]
        request_id: String,
        target: AliasSendTarget,
        body: String,
    },
}

/// Event emitted from an alias worker process back to the alias pool supervisor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AliasEvent {
    Started,
    Message {
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(rename = "fromSession", skip_serializing_if = "Option::is_none")]
        from_session: Option<String>,
        #[serde(rename = "fromName", skip_serializing_if = "Option::is_none")]
        from_name: Option<String>,
        #[serde(rename = "fromMode", skip_serializing_if = "Option::is_none")]
        from_mode: Option<FromMode>,
        #[serde(rename = "hopChain", skip_serializing_if = "Option::is_none")]
        hop_chain: Option<Vec<String>>,
        body: String,
        #[serde(rename = "msgId")]
        msg_id: String,
    },
    Sent {
        #[serde(rename = "requestId")]
        request_id: String,
        #[serde(rename = "msgId")]
        msg_id: String,
    },
    SendFailed {
        #[serde(rename = "requestId")]
        request_id: String,
        code: String,
        message: String,
    },
}

impl AliasEvent {
    /// Converts a `Message` event into its corresponding [`InboundMessage`], if applicable.
    #[must_use]
    pub fn into_inbound_message(self) -> Option<InboundMessage> {
        match self {
            Self::Message {
                from,
                from_session,
                from_name,
                from_mode,
                hop_chain,
                body,
                msg_id,
            } => Some(InboundMessage {
                from,
                from_session,
                from_name,
                from_mode,
                hop_chain,
                body,
                msg_id,
            }),
            Self::Started | Self::Sent { .. } | Self::SendFailed { .. } => None,
        }
    }
}

/// Reply message tagged with the alias identity name that received it (`AliasMessage`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AliasMessage {
    pub alias: String,
    pub message: InboundMessage,
}

/// Validates and serializes an [`AliasCommand`] JSON line.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidAliasIpc`] on validation or JSON encoding failure.
pub fn encode_alias_command(cmd: &AliasCommand) -> Result<String, CcPeerError> {
    validate_alias_command(cmd)?;
    serde_json::to_string(cmd)
        .map_err(|e| CcPeerError::InvalidAliasIpc(format!("serialize alias command: {e}")))
}

/// Parses and validates an [`AliasCommand`] JSON line.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidAliasIpc`] on invalid JSON or constraint violations.
pub fn decode_alias_command(line: &str) -> Result<AliasCommand, CcPeerError> {
    let cmd: AliasCommand = serde_json::from_str(line)
        .map_err(|e| CcPeerError::InvalidAliasIpc(format!("invalid alias command: {e}")))?;
    validate_alias_command(&cmd)?;
    Ok(cmd)
}

/// Validates and serializes an [`AliasEvent`] JSON line.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidAliasIpc`] on validation or JSON encoding failure.
pub fn encode_alias_event(ev: &AliasEvent) -> Result<String, CcPeerError> {
    validate_alias_event(ev)?;
    serde_json::to_string(ev)
        .map_err(|e| CcPeerError::InvalidAliasIpc(format!("serialize alias event: {e}")))
}

/// Parses and validates an [`AliasEvent`] JSON line.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidAliasIpc`] on invalid JSON or constraint violations.
pub fn decode_alias_event(line: &str) -> Result<AliasEvent, CcPeerError> {
    let ev: AliasEvent = serde_json::from_str(line)
        .map_err(|e| CcPeerError::InvalidAliasIpc(format!("invalid alias event: {e}")))?;
    validate_alias_event(&ev)?;
    Ok(ev)
}

fn validate_alias_command(cmd: &AliasCommand) -> Result<(), CcPeerError> {
    match cmd {
        AliasCommand::Start { name, .. } => {
            if name.is_empty() {
                return Err(CcPeerError::InvalidAliasIpc(
                    "alias start name must not be empty".to_owned(),
                ));
            }
        }
        AliasCommand::Stop => {}
        AliasCommand::Send {
            request_id, target, ..
        } => {
            if request_id.is_empty() {
                return Err(CcPeerError::InvalidAliasIpc(
                    "alias send requestId must not be empty".to_owned(),
                ));
            }
            match target {
                AliasSendTarget::Pid(_) => {}
                AliasSendTarget::Name(t) => {
                    if t.name.is_empty() {
                        return Err(CcPeerError::InvalidAliasIpc(
                            "alias target name must not be empty".to_owned(),
                        ));
                    }
                }
                AliasSendTarget::Address(t) => {
                    if t.address.is_empty() {
                        return Err(CcPeerError::InvalidAliasIpc(
                            "alias target address must not be empty".to_owned(),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_alias_event(ev: &AliasEvent) -> Result<(), CcPeerError> {
    match ev {
        AliasEvent::Started | AliasEvent::Message { .. } => Ok(()),
        AliasEvent::Sent { request_id, msg_id } => {
            if request_id.is_empty() || msg_id.is_empty() {
                return Err(CcPeerError::InvalidAliasIpc(
                    "alias sent requestId and msgId must not be empty".to_owned(),
                ));
            }
            Ok(())
        }
        AliasEvent::SendFailed {
            request_id, code, ..
        } => {
            if request_id.is_empty() || code.is_empty() {
                return Err(CcPeerError::InvalidAliasIpc(
                    "alias send_failed requestId and code must not be empty".to_owned(),
                ));
            }
            Ok(())
        }
    }
}
