//! Sans-IO client for Claude Code's local cross-session peer messaging protocol (`#521`).

pub mod alias_ipc;
pub mod alias_pool;
pub mod client;
pub mod dedup;
pub mod envelope;
pub mod error;
pub mod framing;
pub mod hop_chain;
pub mod keyfile;
pub mod pacer;
pub mod paths;
pub mod registry;
pub mod roster;
pub mod wire;

pub use alias_ipc::{
    AliasAddressTarget, AliasCommand, AliasEvent, AliasMessage, AliasNameTarget, AliasPidTarget,
    AliasSendTarget, decode_alias_command, decode_alias_event, encode_alias_command,
    encode_alias_event,
};
pub use alias_pool::{AliasPoolEffect, AliasPoolState};
pub use client::{CcPeerState, FromModeOption, PreparedExchange, SendOptions, format_uuid_v4};
pub use dedup::{DedupCache, DedupConfig, DedupVerdict};
pub use envelope::{
    ENVELOPE_TAG, EnvelopeAttributes, FromMode, ParsedEnvelope, build_envelope, escape_body,
    is_valid_envelope_address, is_valid_from_name, is_valid_from_session, is_valid_hop_id,
    parse_envelope,
};
pub use error::{
    CC_PEER_VERSION, CcPeerError, DEFAULT_BUCKET_CAPACITY, DEFAULT_DEDUP_WINDOW_MS,
    DEFAULT_HEARTBEAT_MS, DEFAULT_LINGER_MS, DEFAULT_MAX_CHAIN_LENGTH, DEFAULT_MAX_SELF_HOPS,
    DEFAULT_MAX_TRACKED_SENDERS, DEFAULT_REFILL_PER_SECOND, HOP_ID_HEX_LENGTH, MAX_FRAME_CHARS,
    MAX_HOP_CHAIN_GRAMMAR, MAX_SAFE_INTEGER, PEER_PROTOCOL_VERSION, PEER_TOKEN_BYTES,
    PEER_TOKEN_HEX_LENGTH,
};
pub use framing::{
    DEFAULT_MAX_LINE_BUFFER_BYTES, InboundConnectionState, InboundEvent, InboundMessage,
    LineDecodeError, LineDecoder,
};
pub use hop_chain::{
    HopChainVerdict, HopGuardConfig, InboundGuard, append_hop_token, build_drop_receipt,
    check_hop_chain, compute_hop_token,
};
pub use keyfile::{
    PeerKeyFile, generate_peer_token_hex, is_valid_peer_token, parse_key_file, serialize_key_file,
    validate_key_file, verify_peer_token,
};
pub use pacer::{Pacer, PacerConfig};
pub use paths::{
    PIPE_NAMESPACE_HEX_LENGTH, PathConfig, Platform, WINDOWS_PIPE_PREFIX, is_registry_filename,
    key_file_path, pid_from_socket_path, pipe_namespace, registry_file_path, sessions_dir,
    socket_dir_candidates, socket_path_for_pid,
};
pub use registry::{
    NameSource, NewRegistryEntryInput, PeerFeature, PeerStatus, RegistryEntry, SessionKind,
    build_registry_entry, parse_registry_entry, serialize_registry_entry, touch_registry_entry,
    validate_registry_entry,
};
pub use roster::{
    PeerRef, RosterProbe, RosterRejectionReason, RosterVerdict, check_roster_entry, filter_roster,
    resolve_peer_ref,
};
pub use wire::{
    ArtifactRepliesYielded, AuthLine, ControlFrame, DropReason, FileAttachment, NotifyWhenIdle,
    PeerIdleNotice, PeerIdleState, PeerMessageStatus, PeerMessageStatusKind, Priority,
    UnyieldArtifactReplies, UserFrame, UserMessage, WireFrame, YieldArtifactReplies, YieldReason,
    YieldRequester, decode_auth_line, decode_wire_frame, encode_auth_line, encode_exchange_lines,
    encode_wire_frame, format_wire_payload, validate_wire_frame,
};
