//! Sans-IO domain helpers shared by the `cc-peer` bridge and the coordinator's
//! default `cc-peer` front (`#522`).

use std::collections::HashMap;

use agent_comms_types::{CommsAction, DeliveryEvent, parse_display_name};

use crate::bridge_pure::format_delivery_event;
use crate::display_name::short_id;
use crate::identity_store::IdentitySlot;

/// Harness identifier registered by `agent-comms bridge cc-peer`.
pub const CC_PEER_BRIDGE_HARNESS: &str = "cc-peer";
/// Harness identifier shared by `claude-code` bridges and the default `cc-peer` front.
pub const CC_PEER_FRONT_HARNESS: &str = "claude-code";
/// Harnesses a Claude Code session can run its own bridge as, each holding the session's `(harness, cwd)` slot lock while it lives: the channel bridge (`claude-code`) and the generic stdio MCP server that a bare `agent-comms` starts (`mcp`).
pub const CLAUDE_SESSION_BRIDGE_HARNESSES: [&str; 2] = [CC_PEER_FRONT_HARNESS, "mcp"];
/// Default agent display name registered by `agent-comms bridge cc-peer`.
pub const CC_PEER_BRIDGE_AGENT_NAME: &str = "cc-peer-bridge";
/// Local `cc-peer` peer name registered by the one-shot `bridge cc-peer` process.
pub const CC_PEER_BRIDGE_PEER_NAME: &str = "agent-comms-bridge";
/// Local `cc-peer` peer name registered by the coordinator's default front.
pub const CC_PEER_FRONT_PEER_NAME: &str = "agent-comms-front";
/// Version marker reported by peers created through the `cc-peer` library itself.
pub const CC_PEER_LIBRARY_VERSION_MARKER: &str = "cc-peer";
/// Default polling interval (ms) for scanning local Claude Code sessions on the coordinator.
pub const DEFAULT_CC_PEER_FRONT_POLL_INTERVAL_MS: u64 = 5_000;

const ALIAS_NAME_PREFIX: &str = "mesh-";
const DEVICE_ID_HEX_LEN: usize = 64;

/// Target selector passed to `agent-comms bridge cc-peer` or peer send calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CcPeerTargetRef {
    Pid(u32),
    Name(String),
    Address(String),
}

/// Summary fields from a `cc-peer` registry entry needed by sans-IO bridge/front routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CcPeerRosterEntrySummary {
    pub pid: u32,
    pub cwd: String,
    pub name: Option<String>,
    pub version: Option<String>,
    pub messaging_socket_path: String,
}

/// Parses the target CLI arguments passed after `agent-comms bridge cc-peer`.
///
/// Accepts:
/// - `<local-session-name>`
/// - `--pid=<pid>` or `--pid <pid>`
/// - `--address=<uds:...>` or `--address <uds:...>`
///
/// # Errors
///
/// Returns a human-readable usage error when no target is provided, extra arguments remain, or
/// a flag value is malformed.
pub fn parse_bridge_cc_peer_target_args(args: &[String]) -> Result<CcPeerTargetRef, String> {
    match args {
        [] => Err("Usage: agent-comms bridge cc-peer <target-name> | --pid=<pid>".to_owned()),
        [single] => parse_single_target_arg(single),
        [flag, value] if flag == "--pid" => parse_pid_str(value).map(CcPeerTargetRef::Pid),
        [flag, value] if flag == "--address" => {
            if value.is_empty() {
                Err("Invalid --address value: must not be empty".to_owned())
            } else {
                Ok(CcPeerTargetRef::Address(value.clone()))
            }
        }
        _ => Err("Usage: agent-comms bridge cc-peer <target-name> | --pid=<pid>".to_owned()),
    }
}

/// Parses a single `cc-peer` target token (`<name>`, `--pid=<pid>`, or `--address=<addr>`).
///
/// # Errors
///
/// Returns a usage/validation error when empty or syntactically invalid.
pub fn parse_single_target_arg(raw: &str) -> Result<CcPeerTargetRef, String> {
    if let Some(pid_raw) = raw.strip_prefix("--pid=") {
        return parse_pid_str(pid_raw).map(CcPeerTargetRef::Pid);
    }
    if let Some(addr_raw) = raw.strip_prefix("--address=") {
        if addr_raw.is_empty() {
            return Err("Invalid --address value: must not be empty".to_owned());
        }
        return Ok(CcPeerTargetRef::Address(addr_raw.to_owned()));
    }
    if raw == "--pid" {
        return Err("Missing value after --pid".to_owned());
    }
    if raw == "--address" {
        return Err("Missing value after --address".to_owned());
    }
    if raw.starts_with('-') {
        return Err(format!("Unknown option for bridge cc-peer: {raw}"));
    }
    if raw.trim().is_empty() {
        return Err("Usage: agent-comms bridge cc-peer <target-name> | --pid=<pid>".to_owned());
    }
    Ok(CcPeerTargetRef::Name(raw.to_owned()))
}

fn parse_pid_str(raw: &str) -> Result<u32, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid --pid value: --pid={raw}"));
    }
    let pid: u32 = raw
        .parse()
        .map_err(|_| format!("Invalid --pid value: --pid={raw}"))?;
    if pid == 0 {
        return Err("Invalid --pid value: --pid=0".to_owned());
    }
    Ok(pid)
}

/// Returns `true` when `entry` matches `target`.
#[must_use]
pub fn target_matches_entry(target: &CcPeerTargetRef, entry: &CcPeerRosterEntrySummary) -> bool {
    match target {
        CcPeerTargetRef::Pid(pid) => entry.pid == *pid,
        CcPeerTargetRef::Name(name) => entry.name.as_deref() == Some(name.as_str()),
        CcPeerTargetRef::Address(addr) => {
            !entry.messaging_socket_path.is_empty()
                && format!("uds:{}", entry.messaging_socket_path) == *addr
        }
    }
}

/// Returns `true` when `entry` was published by a `cc-peer` library peer rather than a real
/// Claude Code session.
#[must_use]
pub fn is_cc_peer_library_peer(entry: &CcPeerRosterEntrySummary) -> bool {
    entry.version.as_deref() == Some(CC_PEER_LIBRARY_VERSION_MARKER)
}

/// Computes the `(claude-code, cwd)` identity slot used for fronting a local Claude Code session.
#[must_use]
pub fn compute_front_slot(cwd: &str, data_dir: Option<&str>) -> IdentitySlot {
    IdentitySlot {
        harness: CC_PEER_FRONT_HARNESS.to_owned(),
        cwd: cwd.to_owned(),
        dir: None,
        data_dir: data_dir.map(str::to_owned),
        agent_session_id: None,
        stream_id: None,
    }
}

/// Resolves the agent-comms display name for a fronted Claude Code session, preferring its parsed
/// `cc-peer` display name and falling back to `"claude-code-<pid>"`.
#[must_use]
pub fn default_session_name(name: Option<&str>, pid: u32) -> String {
    name.and_then(parse_display_name)
        .unwrap_or_else(|| format!("claude-code-{pid}"))
}

/// Filters `roster` down to live local Claude Code sessions that are not `cc-peer` library peers
/// and do not already have a live bridge of any flavour a Claude Code session runs (see
/// [`CLAUDE_SESSION_BRIDGE_HARNESSES`]) holding their `(harness, cwd)` slot lock.
#[must_use]
pub fn select_sessions_to_front<F>(
    roster: &[CcPeerRosterEntrySummary],
    mut probe_slot_owner: F,
) -> Vec<&CcPeerRosterEntrySummary>
where
    F: FnMut(&IdentitySlot) -> Option<u32>,
{
    let mut selected = Vec::new();
    for entry in roster {
        if is_cc_peer_library_peer(entry) {
            continue;
        }
        if entry.cwd.is_empty() || entry.messaging_socket_path.is_empty() {
            continue;
        }
        let served = CLAUDE_SESSION_BRIDGE_HARNESSES.iter().any(|harness| {
            let slot = IdentitySlot {
                harness: (*harness).to_owned(),
                ..compute_front_slot(&entry.cwd, None)
            };
            probe_slot_owner(&slot).is_some()
        });
        if served {
            continue;
        }
        selected.push(entry);
    }
    selected
}

/// Matches an inbound `cc-peer` `from` field (`uds:<socketPath>`) to one fronted session socket.
///
/// Never matches a `from` value lacking the `uds:` prefix.
#[must_use]
pub fn match_inbound_session_index(sockets: &[&str], from: Option<&str>) -> Option<usize> {
    let path = from?.strip_prefix("uds:")?;
    sockets.iter().position(|sock| *sock == path)
}

/// Parsed approval decision sent back from a `cc-peer` session without an `agent_comms` tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalCommand {
    Accept {
        room: String,
        requester_id: String,
    },
    Reject {
        room: String,
        requester_id: String,
        reason: Option<String>,
    },
}

/// Parses `accept <room> <requester>` or `reject <room> <requester> [reason]` from an inbound
/// `cc-peer` message sent by the fronted/bridged session itself (`approval-commands.ts`).
#[must_use]
pub fn parse_approval_command(body: &str) -> Option<ApprovalCommand> {
    let trimmed = body.trim();
    let (verb, after_verb) = split_first_ws_token(trimmed)?;
    let is_accept = if verb.eq_ignore_ascii_case("accept") {
        true
    } else if verb.eq_ignore_ascii_case("reject") {
        false
    } else {
        return None;
    };

    let (room, after_room) = split_first_ws_token(after_verb)?;
    if room.is_empty() {
        return None;
    }

    let (requester_raw, rest) = split_first_ws_token(after_room)?;
    if requester_raw.len() != DEVICE_ID_HEX_LEN
        || !requester_raw.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let requester_id = requester_raw.to_ascii_lowercase();

    let trailing = rest.trim();
    if is_accept {
        if !trailing.is_empty() {
            return None;
        }
        Some(ApprovalCommand::Accept {
            room: room.to_owned(),
            requester_id,
        })
    } else {
        let reason = (!trailing.is_empty()).then(|| trailing.to_owned());
        Some(ApprovalCommand::Reject {
            room: room.to_owned(),
            requester_id,
            reason,
        })
    }
}

fn split_first_ws_token(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    match s.find(char::is_whitespace) {
        Some(idx) => Some((&s[..idx], s[idx..].trim_start())),
        None => Some((s, "")),
    }
}

/// Converts a parsed [`ApprovalCommand`] into the corresponding [`CommsAction`].
#[must_use]
pub fn approval_command_to_action(cmd: ApprovalCommand) -> CommsAction {
    match cmd {
        ApprovalCommand::Accept { room, requester_id } => {
            CommsAction::RoomAccept { room, requester_id }
        }
        ApprovalCommand::Reject {
            room,
            requester_id,
            reason,
        } => CommsAction::RoomReject {
            room,
            requester_id,
            reason,
        },
    }
}

/// Formats an inbound `cc-peer` message into a project-room post body (`<sender>: <body>`),
/// preferring `from_name`, then `from`, and falling back to `"unknown"`.
#[must_use]
pub fn format_cc_peer_inbound_message(
    from_name: Option<&str>,
    from: Option<&str>,
    body: &str,
) -> String {
    let sender = from_name
        .filter(|s| !s.is_empty())
        .or(from.filter(|s| !s.is_empty()))
        .unwrap_or("unknown");
    format!("{sender}: {body}")
}

/// Formats a mesh [`DeliveryEvent`] for delivery to a `cc-peer` session (`approval-commands.ts`),
/// including join-request instructions naming `peer_name` when applicable.
#[must_use]
pub fn format_cc_peer_delivery(event: &DeliveryEvent, peer_name: &str) -> String {
    match event {
        DeliveryEvent::RoomJoinRequest { room, requester_id } => format!(
            "{requester_id} is asking to join {room}.\nTo answer, send the peer \"{peer_name}\" one of these messages:\naccept {room} {requester_id}\nreject {room} {requester_id} <optional reason>"
        ),
        _ => format_delivery_event(event),
    }
}

/// Context describing where an aliased message originated so a reply routes back cleanly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyContext {
    Dm,
    Room { room: String },
}

/// Single originating mesh correspondent + reply routing context for a [`DeliveryEvent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyTarget {
    pub correspondent_id: String,
    pub context: ReplyContext,
}

/// Returns the reply target for events that originate from a single mesh correspondent (`dm` or
/// `room_message`), or `None` for events without a single reply target.
#[must_use]
pub fn reply_target_for_event(event: &DeliveryEvent) -> Option<ReplyTarget> {
    match event {
        DeliveryEvent::Dm { message } => Some(ReplyTarget {
            correspondent_id: message.from.clone(),
            context: ReplyContext::Dm,
        }),
        DeliveryEvent::RoomMessage { message } => Some(ReplyTarget {
            correspondent_id: message.from.clone(),
            context: ReplyContext::Room {
                room: message.room.clone(),
            },
        }),
        DeliveryEvent::RoomInvite { .. }
        | DeliveryEvent::MemberJoined { .. }
        | DeliveryEvent::MemberLeft { .. }
        | DeliveryEvent::RoomMembers { .. }
        | DeliveryEvent::MemberStatus { .. }
        | DeliveryEvent::DeliveryStatus { .. }
        | DeliveryEvent::InviteDeclined { .. }
        | DeliveryEvent::NameChanged { .. }
        | DeliveryEvent::ConnectionRequest { .. }
        | DeliveryEvent::RoomJoinRequest { .. }
        | DeliveryEvent::CapabilityRequest { .. } => None,
    }
}

/// Derives the deterministic `cc-peer` alias peer name for `correspondent_id` (`reply-aliases.ts`):
/// `"mesh-"` followed by the first 12 UTF-16 code units of `correspondent_id`.
#[must_use]
pub fn derive_alias_name(correspondent_id: &str) -> String {
    format!("{ALIAS_NAME_PREFIX}{}", short_id(correspondent_id))
}

/// Tracks the in-memory mapping between mesh correspondents, their local `cc-peer` reply alias
/// names, and the most recent originating [`ReplyContext`] for each alias (`ReplyAliasDirectory`).
#[derive(Clone, Debug, Default)]
pub struct ReplyAliasDirectory {
    correspondent_to_alias: HashMap<String, String>,
    alias_to_correspondent: HashMap<String, String>,
    alias_to_context: HashMap<String, ReplyContext>,
}

impl ReplyAliasDirectory {
    /// Creates an empty directory.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensures a reply alias exists for `correspondent_id`, updates its latest [`ReplyContext`],
    /// and returns its alias name.
    pub fn ensure(&mut self, correspondent_id: &str, context: ReplyContext) -> String {
        let alias = if let Some(existing) = self.correspondent_to_alias.get(correspondent_id) {
            existing.clone()
        } else {
            let name = derive_alias_name(correspondent_id);
            self.correspondent_to_alias
                .insert(correspondent_id.to_owned(), name.clone());
            self.alias_to_correspondent
                .insert(name.clone(), correspondent_id.to_owned());
            name
        };
        self.alias_to_context.insert(alias.clone(), context);
        alias
    }

    /// Resolves a previously minted `alias` back to its mesh `correspondent_id`.
    #[must_use]
    pub fn correspondent_for(&self, alias: &str) -> Option<&str> {
        self.alias_to_correspondent.get(alias).map(String::as_str)
    }

    /// Resolves a previously minted `alias` back to the most recent [`ReplyContext`].
    #[must_use]
    pub fn context_for(&self, alias: &str) -> Option<&ReplyContext> {
        self.alias_to_context.get(alias)
    }
}

/// Formats the fallback message sent via the front peer when a reply alias fails to start
/// (`front-relay.ts`).
#[must_use]
pub fn format_alias_start_fallback_body(formatted_event: &str, correspondent_id: &str) -> String {
    format!(
        "{formatted_event}\n(Cannot reply: {correspondent_id}'s reply peer could not be started, so a reply to this message goes to this session's project room instead.)"
    )
}

/// Formats the error sent back to a session when a reply lands on an unrecognised/stale alias
/// (`front-relay.ts`).
#[must_use]
pub fn format_stale_alias_notice(alias: &str) -> String {
    format!(
        "Reply not delivered: peer \"{alias}\" is no longer a known correspondent (reply aliases don't survive a front restart). Wait for a new message from them and reply to that instead."
    )
}

/// Formats the error sent back to a session when posting an inbound session message into the
/// session's project room fails (`front-relay.ts`).
#[must_use]
pub fn format_project_room_refusal(room_id: &str, error_text: &str) -> String {
    format!("Not posted to {room_id}: {error_text}")
}

/// Formats the error sent back to a session when delivering an alias reply through the mesh fails
/// (`front-relay.ts`).
#[must_use]
pub fn format_alias_reply_error_notice(
    context: &ReplyContext,
    correspondent_id: &str,
    error_text: &str,
) -> String {
    let target = match context {
        ReplyContext::Dm => correspondent_id,
        ReplyContext::Room { room } => room.as_str(),
    };
    format!("Reply to {target} not delivered: {error_text}")
}

#[cfg(test)]
mod tests {
    use agent_comms_types::{DmMessage, RoomMessage};

    use super::*;

    const DEV_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const DEV_A_UPPER: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const DEV_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn target_arg_parsing_covers_name_pid_and_address() {
        assert_eq!(
            parse_bridge_cc_peer_target_args(&["local-session".to_owned()]).unwrap(),
            CcPeerTargetRef::Name("local-session".to_owned())
        );
        assert_eq!(
            parse_bridge_cc_peer_target_args(&["--pid=4242".to_owned()]).unwrap(),
            CcPeerTargetRef::Pid(4242)
        );
        assert_eq!(
            parse_bridge_cc_peer_target_args(&["--pid".to_owned(), "4242".to_owned()]).unwrap(),
            CcPeerTargetRef::Pid(4242)
        );
        assert_eq!(
            parse_bridge_cc_peer_target_args(&["--address=uds:/tmp/1.sock".to_owned()]).unwrap(),
            CcPeerTargetRef::Address("uds:/tmp/1.sock".to_owned())
        );
        assert!(parse_bridge_cc_peer_target_args(&[]).is_err());
        assert!(parse_bridge_cc_peer_target_args(&["--pid=0".to_owned()]).is_err());
        assert!(parse_bridge_cc_peer_target_args(&["--pid=abc".to_owned()]).is_err());
        assert!(parse_bridge_cc_peer_target_args(&["--bogus".to_owned()]).is_err());
        assert!(parse_bridge_cc_peer_target_args(&["a".to_owned(), "b".to_owned()]).is_err());
    }

    #[test]
    fn target_matching_selection_and_default_session_name() {
        let entry = CcPeerRosterEntrySummary {
            pid: 4242,
            cwd: "/tmp/proj".to_owned(),
            name: Some("local-session".to_owned()),
            version: Some("2.1.278".to_owned()),
            messaging_socket_path: "/tmp/cc-socks/4242.sock".to_owned(),
        };
        assert!(target_matches_entry(&CcPeerTargetRef::Pid(4242), &entry));
        assert!(!target_matches_entry(&CcPeerTargetRef::Pid(1), &entry));
        assert!(target_matches_entry(
            &CcPeerTargetRef::Name("local-session".to_owned()),
            &entry
        ));
        assert!(target_matches_entry(
            &CcPeerTargetRef::Address("uds:/tmp/cc-socks/4242.sock".to_owned()),
            &entry
        ));

        let lib = CcPeerRosterEntrySummary {
            pid: 1,
            cwd: "/tmp/lib".to_owned(),
            name: Some("agent-comms-front".to_owned()),
            version: Some("cc-peer".to_owned()),
            messaging_socket_path: "/tmp/cc-socks/1.sock".to_owned(),
        };
        let held = CcPeerRosterEntrySummary {
            pid: 2,
            cwd: "/tmp/held".to_owned(),
            name: None,
            version: Some("2.1.278".to_owned()),
            messaging_socket_path: "/tmp/cc-socks/2.sock".to_owned(),
        };
        assert!(is_cc_peer_library_peer(&lib));
        assert!(!is_cc_peer_library_peer(&entry));

        let roster = [lib, held, entry.clone()];
        let selected = select_sessions_to_front(&roster, |slot| {
            (slot.harness == "claude-code" && slot.cwd == "/tmp/held").then_some(9999)
        });
        assert_eq!(selected, vec![&entry]);

        assert_eq!(default_session_name(Some("my-session"), 4242), "my-session");
        assert_eq!(default_session_name(None, 4242), "claude-code-4242");
        assert_eq!(default_session_name(Some("   "), 4242), "claude-code-4242");
        assert_eq!(default_session_name(Some("alice@host"), 4242), "alice@host");

        assert_eq!(
            match_inbound_session_index(&["/tmp/a.sock", "/tmp/b.sock"], Some("uds:/tmp/b.sock")),
            Some(1)
        );
        assert_eq!(
            match_inbound_session_index(&["/tmp/a.sock"], Some("/tmp/a.sock")),
            None
        );
        assert_eq!(match_inbound_session_index(&["/tmp/a.sock"], None), None);
    }

    fn session_at(pid: u32, cwd: &str) -> CcPeerRosterEntrySummary {
        CcPeerRosterEntrySummary {
            pid,
            cwd: cwd.to_owned(),
            name: None,
            version: Some("2.1.278".to_owned()),
            messaging_socket_path: format!("/tmp/cc-socks/{pid}.sock"),
        }
    }

    /// Every live bridge that serves a Claude Code session holds that session's slot under its own harness name: `claude-code` for the channel bridge and `mcp` for the generic stdio server a bare `agent-comms` starts. A session served by either must not also be fronted, or the coordinator builds a second full mesh node for it, and the nodes of N such sessions dial each other (about 2 * N * N loopback sessions).
    #[test]
    fn a_session_served_by_any_claude_bridge_flavour_is_not_fronted() {
        let channel = session_at(1, "/tmp/channel");
        let generic = session_at(2, "/tmp/generic");
        let other_harness = session_at(3, "/tmp/other-harness");
        let unserved = session_at(4, "/tmp/unserved");
        let roster = [
            channel.clone(),
            generic.clone(),
            other_harness.clone(),
            unserved.clone(),
        ];

        let mut probes = 0_usize;
        let selected = select_sessions_to_front(&roster, |slot| {
            probes += 1;
            match (slot.harness.as_str(), slot.cwd.as_str()) {
                ("claude-code", "/tmp/channel") => Some(101),
                ("mcp", "/tmp/generic") => Some(102),
                // A codex bridge in the same directory serves a Codex session, not this Claude Code one.
                ("codex", "/tmp/other-harness") => Some(103),
                _ => None,
            }
        });

        assert_eq!(selected, vec![&other_harness, &unserved]);
        // A session is probed under every harness a Claude Code session can run a bridge as, and no more, so the probe count is bounded by the roster size times that list.
        assert!(probes <= roster.len() * CLAUDE_SESSION_BRIDGE_HARNESSES.len());
    }

    /// The work unit behind the CPU report: the number of mesh nodes the coordinator would build for a machine on which every one of N sessions already runs its own bridge.
    #[test]
    fn a_machine_whose_sessions_all_run_their_own_bridge_fronts_none() {
        let roster: Vec<CcPeerRosterEntrySummary> = (1..=27_u32)
            .map(|pid| session_at(pid, &format!("/tmp/session-{pid}")))
            .collect();
        let fronted =
            select_sessions_to_front(&roster, |slot| (slot.harness == "mcp").then_some(9000));
        assert_eq!(fronted.len(), 0);
    }

    #[test]
    fn approval_command_parsing_and_exact_delivery_formatting() {
        let room = format!("{DEV_B}+{DEV_A}");
        let accept_cmd =
            parse_approval_command(&format!("  ACCEPT   {room}   {DEV_A_UPPER}  \n")).unwrap();
        assert_eq!(
            accept_cmd,
            ApprovalCommand::Accept {
                room: room.clone(),
                requester_id: DEV_A.to_owned(),
            }
        );
        assert_eq!(
            approval_command_to_action(accept_cmd),
            CommsAction::RoomAccept {
                room: room.clone(),
                requester_id: DEV_A.to_owned(),
            }
        );

        let reject_cmd =
            parse_approval_command(&format!("Reject {room} {DEV_A_UPPER}   not now  ")).unwrap();
        assert_eq!(
            reject_cmd,
            ApprovalCommand::Reject {
                room: room.clone(),
                requester_id: DEV_A.to_owned(),
                reason: Some("not now".to_owned()),
            }
        );
        assert_eq!(
            approval_command_to_action(reject_cmd),
            CommsAction::RoomReject {
                room: room.clone(),
                requester_id: DEV_A.to_owned(),
                reason: Some("not now".to_owned()),
            }
        );

        let reject_no_reason = parse_approval_command(&format!("reject {room} {DEV_A}")).unwrap();
        assert_eq!(
            reject_no_reason,
            ApprovalCommand::Reject {
                room: room.clone(),
                requester_id: DEV_A.to_owned(),
                reason: None,
            }
        );

        assert!(parse_approval_command("accept the invitation").is_none());
        assert!(parse_approval_command("acceptance aaaa aaaa").is_none());
        assert!(parse_approval_command(&format!("accept {room} {DEV_A} extra")).is_none());
        assert!(parse_approval_command(&format!("accept {room} short-id")).is_none());

        assert_eq!(
            format_cc_peer_delivery(
                &DeliveryEvent::RoomJoinRequest {
                    room: room.clone(),
                    requester_id: DEV_A.to_owned(),
                },
                CC_PEER_FRONT_PEER_NAME,
            ),
            format!(
                "{DEV_A} is asking to join {room}.\nTo answer, send the peer \"agent-comms-front\" one of these messages:\naccept {room} {DEV_A}\nreject {room} {DEV_A} <optional reason>"
            )
        );
        assert_eq!(
            format_cc_peer_delivery(
                &DeliveryEvent::MemberJoined {
                    id: None,
                    room: "owner/room".to_owned(),
                    agent: "someone".to_owned(),
                },
                CC_PEER_FRONT_PEER_NAME,
            ),
            "someone joined owner/room"
        );
        assert_eq!(
            format_cc_peer_inbound_message(Some("my-session"), Some("uds:/tmp/s"), "hi"),
            "my-session: hi"
        );
        assert_eq!(
            format_cc_peer_inbound_message(None, Some("uds:/tmp/s"), "hi"),
            "uds:/tmp/s: hi"
        );
        assert_eq!(
            format_cc_peer_inbound_message(None, None, "hi"),
            "unknown: hi"
        );
    }

    #[test]
    fn reply_aliases_and_exact_error_formatting() {
        assert_eq!(
            derive_alias_name("a1b2c3d4e5f6789012345678"),
            "mesh-a1b2c3d4e5f6"
        );
        assert_eq!(derive_alias_name("ab"), "mesh-ab");
        assert_ne!(
            derive_alias_name(&"a".repeat(24)),
            derive_alias_name(&"b".repeat(24))
        );

        let mut dir = ReplyAliasDirectory::new();
        let a1 = dir.ensure(DEV_A, ReplyContext::Dm);
        let a2 = dir.ensure(
            DEV_A,
            ReplyContext::Room {
                room: "owner/project".to_owned(),
            },
        );
        assert_eq!(a1, "mesh-aaaaaaaaaaaa");
        assert_eq!(a1, a2);
        assert_eq!(dir.correspondent_for(&a1), Some(DEV_A));
        assert_eq!(
            dir.context_for(&a1),
            Some(&ReplyContext::Room {
                room: "owner/project".to_owned()
            })
        );
        assert_eq!(dir.correspondent_for("never-seen"), None);
        assert_eq!(dir.context_for("never-seen"), None);

        let dm_event = DeliveryEvent::Dm {
            message: DmMessage {
                id: "m1".to_owned(),
                from: DEV_A.to_owned(),
                to: DEV_B.to_owned(),
                content: "hi".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                read_by: Vec::new(),
                streaming_behavior: None,
            },
        };
        assert_eq!(
            reply_target_for_event(&dm_event),
            Some(ReplyTarget {
                correspondent_id: DEV_A.to_owned(),
                context: ReplyContext::Dm,
            })
        );

        let room_event = DeliveryEvent::RoomMessage {
            message: RoomMessage {
                id: "m2".to_owned(),
                from: DEV_B.to_owned(),
                room: "owner/other".to_owned(),
                content: "hello".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                reply_to: None,
                read_by: Vec::new(),
                streaming_behavior: None,
            },
        };
        assert_eq!(
            reply_target_for_event(&room_event),
            Some(ReplyTarget {
                correspondent_id: DEV_B.to_owned(),
                context: ReplyContext::Room {
                    room: "owner/other".to_owned(),
                },
            })
        );
        assert_eq!(
            reply_target_for_event(&DeliveryEvent::MemberJoined {
                id: None,
                room: "owner/other".to_owned(),
                agent: DEV_A.to_owned(),
            }),
            None
        );

        assert_eq!(
            format_alias_start_fallback_body("[DM from x]: hi", "correspondent-1"),
            "[DM from x]: hi\n(Cannot reply: correspondent-1's reply peer could not be started, so a reply to this message goes to this session's project room instead.)"
        );
        assert_eq!(
            format_stale_alias_notice("mesh-stale"),
            "Reply not delivered: peer \"mesh-stale\" is no longer a known correspondent (reply aliases don't survive a front restart). Wait for a new message from them and reply to that instead."
        );
        assert_eq!(
            format_project_room_refusal("owner/project", "Not a member."),
            "Not posted to owner/project: Not a member."
        );
        assert_eq!(
            format_alias_reply_error_notice(&ReplyContext::Dm, "correspondent-1", "No grant."),
            "Reply to correspondent-1 not delivered: No grant."
        );
        assert_eq!(
            format_alias_reply_error_notice(
                &ReplyContext::Room {
                    room: "owner/some-room".to_owned()
                },
                "correspondent-1",
                "Not a member."
            ),
            "Reply to owner/some-room not delivered: Not a member."
        );
    }
}
