//! Cooked line-oriented terminal chat UI (`agent-comms chat`) matching
//! `src/bridges/user/tui.ts` (`#523`).

use std::io::Write;
use std::process::ExitCode;
use std::sync::{Arc, Mutex as StdMutex};

use agent_comms_core::send_outcome::describe_message_delivery_for;
use agent_comms_core::tool_format::CommsResult;
use agent_comms_types::{AgentStatus, DeliveryEvent, RoomType};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, BufReader};
use tokio::sync::oneshot;

use crate::chat_controller::{ChatController, ChatControllerOptions};
use crate::shutdown_signals::{
    ShutdownDisposition, ShutdownSignalOptions, install_shutdown_signal_handlers,
};

pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[2m";
pub const CYAN: &str = "\x1b[36m";
pub const GREEN: &str = "\x1b[32m";
pub const YELLOW: &str = "\x1b[33m";
pub const RED: &str = "\x1b[31m";
pub const MAGENTA: &str = "\x1b[35m";
pub const RESET: &str = "\x1b[0m";
pub const CLEAR_LINE: &str = "\r\x1b[2K";

/// Renders the interactive terminal prompt for `active_room`.
#[must_use]
pub fn tui_prompt(active_room: Option<&str>) -> String {
    match active_room {
        Some(room) => format!("{GREEN}{room}{RESET} > "),
        None => format!("{DIM}>{RESET} "),
    }
}

/// Returns the lowercase status label matching TS `AgentStatus`.
#[must_use]
pub const fn agent_status_str(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Active => "active",
        AgentStatus::Idle => "idle",
        AgentStatus::Busy => "busy",
        AgentStatus::Offline => "offline",
    }
}

/// Formats one [`DeliveryEvent`] for terminal output matching `src/bridges/user/tui.ts`.
#[must_use]
pub fn format_for_terminal(event: &DeliveryEvent) -> String {
    match event {
        DeliveryEvent::RoomMessage { message } => {
            format!(
                "{BOLD}[{}] {}:{RESET} {}",
                message.room, message.from, message.content
            )
        }
        DeliveryEvent::Dm { message } => {
            format!(
                "{MAGENTA}DM from {}:{RESET} {}",
                message.from, message.content
            )
        }
        DeliveryEvent::MemberJoined { room, agent, .. } => {
            format!("{GREEN}→ {agent} joined {room}{RESET}")
        }
        DeliveryEvent::MemberLeft { room, agent, .. } => {
            format!("{YELLOW}← {agent} left {room}{RESET}")
        }
        DeliveryEvent::MemberStatus {
            room,
            agent,
            status,
            ..
        } => {
            format!(
                "{CYAN}● {agent} is now {} in {room}{RESET}",
                agent_status_str(*status)
            )
        }
        DeliveryEvent::DeliveryStatus {
            message_id,
            agent,
            delivery,
            ..
        } => {
            format!(
                "{DIM}✓ Message {message_id} {}{RESET}",
                describe_message_delivery_for(delivery, agent)
            )
        }
        DeliveryEvent::RoomInvite {
            room,
            room_description,
            from_name,
            ..
        } => {
            let desc = if room_description.is_empty() {
                String::new()
            } else {
                format!(" — {room_description}")
            };
            format!("{CYAN}✉ {from_name} invited you to \"{room}\"{desc}{RESET}")
        }
        DeliveryEvent::InviteDeclined {
            room,
            agent_name,
            reason,
            ..
        } => {
            format!("{YELLOW}✗ {agent_name} declined invite to {room}: \"{reason}\"{RESET}")
        }
        DeliveryEvent::RoomMembers { room, members, .. } => {
            let names: Vec<String> = members
                .iter()
                .map(|m| format!("{} ({})", m.name, agent_status_str(m.status)))
                .collect();
            format!("{DIM}Members of {room}: {}{RESET}", names.join(", "))
        }
        DeliveryEvent::NameChanged {
            old_name, new_name, ..
        } => {
            format!("{CYAN}✎ {old_name} is now {new_name}{RESET}")
        }
        DeliveryEvent::ConnectionRequest { peer_id, name, .. } => {
            format!("{CYAN}🔗 Connection request from {peer_id} ({name}){RESET}")
        }
        DeliveryEvent::CapabilityRequest {
            request_id,
            capability,
            requester_device,
            ..
        } => {
            format!(
                "{CYAN}🔑 {requester_device} is asking for \"{capability}\" ({request_id}){RESET}"
            )
        }
        DeliveryEvent::RoomJoinRequest { room, requester_id } => {
            format!("{CYAN}🚪 {requester_id} is asking to join {room}{RESET}")
        }
    }
}

/// Returns the `/help` command summary printed to the chat terminal.
#[must_use]
pub fn format_help_text() -> String {
    format!(
        "{CYAN}Commands:{RESET}\n\
  {GREEN}/join{RESET} <room>         Join or switch to a room\n\
  {GREEN}/leave{RESET} [room]        Leave current (or specified) room\n\
  {GREEN}/rooms{RESET}               List all rooms\n\
  {GREEN}/agents{RESET}              List all agents\n\
  {GREEN}/read{RESET} [room]         Read messages in room\n\
  {GREEN}/dm{RESET} <agent> <msg>    Send a direct message\n\
  {GREEN}/create{RESET} <name>       Create a public room\n\
  {GREEN}/invite{RESET} <room> <id>  Invite agent to room\n\
  {GREEN}/decline{RESET} <room> <reason> Decline a room invite\n\
  {GREEN}/kick{RESET} <room> <id>    Kick agent from room\n\
  {GREEN}/destroy{RESET} <room>      Destroy a room\n\
  {GREEN}/help{RESET}                Show this help\n\
  {GREEN}/quit{RESET}                Exit\n\n\
{DIM}Anything without / is sent to the current room.{RESET}\n"
    )
}

fn write_and_flush<W: Write>(writer: &Arc<StdMutex<W>>, text: &str) {
    let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
    let _ = guard.write_all(text.as_bytes());
    let _ = guard.flush();
}

fn print_result<W: Write>(writer: &Arc<StdMutex<W>>, result: &CommsResult) {
    if result.is_error {
        write_and_flush(writer, &format!("{RED}{}{RESET}\n", result.content));
    } else {
        write_and_flush(writer, &format!("{}\n", result.content));
    }
}

async fn handle_command<W: Write>(
    input: &str,
    controller: &ChatController,
    writer: &Arc<StdMutex<W>>,
) -> bool {
    let parts: Vec<&str> = input[1..].split_whitespace().collect();
    let cmd = parts
        .first()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let arg1 = parts.get(1).copied();
    let arg2 = if parts.len() > 2 {
        parts[2..].join(" ")
    } else {
        String::new()
    };

    match cmd.as_str() {
        "join" => {
            let Some(room) = arg1 else {
                write_and_flush(writer, &format!("{YELLOW}Usage: /join <room>{RESET}\n"));
                return false;
            };
            let result = controller.switch_room(room).await;
            print_result(writer, &result);
            if !result.is_error {
                let read = controller.read_room(None, None).await;
                if !read.is_error && read.content != "No messages." {
                    write_and_flush(writer, &format!("{DIM}{}{RESET}\n", read.content));
                }
            }
        }
        "leave" => {
            let result = controller.leave_room(arg1).await;
            print_result(writer, &result);
        }
        "rooms" => {
            let result = controller.list_rooms().await;
            print_result(writer, &result);
        }
        "agents" => {
            let result = controller.list_agents().await;
            print_result(writer, &result);
        }
        "read" => {
            let result = controller.read_room(arg1, None).await;
            print_result(writer, &result);
        }
        "dm" => {
            let Some(agent) = arg1 else {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /dm <agent> <message>{RESET}\n"),
                );
                return false;
            };
            if arg2.is_empty() {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /dm <agent> <message>{RESET}\n"),
                );
                return false;
            }
            let result = controller.dm(agent, &arg2).await;
            print_result(writer, &result);
        }
        "create" => {
            let Some(name) = arg1 else {
                write_and_flush(writer, &format!("{YELLOW}Usage: /create <name>{RESET}\n"));
                return false;
            };
            let result = controller
                .create_room(name, RoomType::Public, Some(&arg2))
                .await;
            print_result(writer, &result);
        }
        "invite" => {
            let Some(room) = arg1 else {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /invite <room> <agent>{RESET}\n"),
                );
                return false;
            };
            let Some(agent_id) = parts.get(2).copied() else {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /invite <room> <agent>{RESET}\n"),
                );
                return false;
            };
            let result = controller.invite(room, agent_id).await;
            print_result(writer, &result);
        }
        "decline" => {
            let Some(room) = arg1 else {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /decline <room> <reason>{RESET}\n"),
                );
                return false;
            };
            if arg2.is_empty() {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /decline <room> <reason>{RESET}\n"),
                );
                return false;
            }
            let result = controller.decline_invite(room, &arg2).await;
            print_result(writer, &result);
        }
        "kick" => {
            let Some(room) = arg1 else {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /kick <room> <agent>{RESET}\n"),
                );
                return false;
            };
            let Some(agent_id) = parts.get(2).copied() else {
                write_and_flush(
                    writer,
                    &format!("{YELLOW}Usage: /kick <room> <agent>{RESET}\n"),
                );
                return false;
            };
            let result = controller.kick(room, agent_id).await;
            print_result(writer, &result);
        }
        "destroy" => {
            let Some(room) = arg1 else {
                write_and_flush(writer, &format!("{YELLOW}Usage: /destroy <room>{RESET}\n"));
                return false;
            };
            let result = controller.destroy_room(room).await;
            print_result(writer, &result);
        }
        "help" => {
            write_and_flush(writer, &format_help_text());
        }
        "quit" => {
            write_and_flush(writer, &format!("{DIM}Goodbye!{RESET}\n"));
            return true;
        }
        _ => {
            write_and_flush(
                writer,
                &format!("{YELLOW}Unknown command: /{cmd}. Type /help for commands.{RESET}\n"),
            );
        }
    }
    false
}

/// Runs the cooked line-oriented chat TUI over arbitrary async input and synchronized output
/// streams until `/quit`, EOF, or `external_shutdown`. Always detaches listeners and calls
/// [`ChatController::shutdown`] before returning.
pub async fn run_chat_tui_io<R, W>(
    controller: ChatController,
    user_name: &str,
    mut reader: R,
    writer: Arc<StdMutex<W>>,
    mut external_shutdown: Option<oneshot::Receiver<()>>,
) -> ExitCode
where
    R: AsyncBufRead + Unpin,
    W: Write + Send + 'static,
{
    write_and_flush(
        &writer,
        &format!(
            "{CYAN}Connected as {BOLD}{user_name} (user){RESET} [{}]\n\
             {DIM}Type /help for commands. Anything else goes to the current room.{RESET}\n\n",
            controller.agent_id()
        ),
    );

    let msg_writer = Arc::clone(&writer);
    let msg_ctrl = controller.clone();
    let msg_token = controller.add_message_listener(Arc::new(move |event| {
        let line = format_for_terminal(event);
        let prompt = tui_prompt(msg_ctrl.active_room().as_deref());
        write_and_flush(&msg_writer, &format!("{CLEAR_LINE}{line}\n{prompt}"));
    }));

    let err_writer = Arc::clone(&writer);
    let err_ctrl = controller.clone();
    let err_token = controller.add_error_listener(Arc::new(move |msg| {
        let prompt = tui_prompt(err_ctrl.active_room().as_deref());
        write_and_flush(
            &err_writer,
            &format!("{CLEAR_LINE}{RED}Error: {msg}{RESET}\n{prompt}"),
        );
    }));

    let mut line = String::new();
    loop {
        let prompt = tui_prompt(controller.active_room().as_deref());
        write_and_flush(&writer, &prompt);

        line.clear();
        let read_res = match &mut external_shutdown {
            Some(shutdown_rx) => {
                tokio::select! {
                    biased;
                    _ = shutdown_rx => break,
                    res = reader.read_line(&mut line) => res,
                }
            }
            None => reader.read_line(&mut line).await,
        };

        match read_res {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('/') {
            if handle_command(trimmed, &controller, &writer).await {
                break;
            }
        } else if controller.active_room().is_some() {
            let result = controller.send_to_current_room(trimmed).await;
            if result.is_error {
                write_and_flush(&writer, &format!("{RED}{}{RESET}\n", result.content));
            }
        } else {
            write_and_flush(
                &writer,
                &format!("{YELLOW}No active room. /join a room first or use /dm.{RESET}\n"),
            );
        }
    }

    let _ = controller.remove_message_listener(msg_token);
    let _ = controller.remove_error_listener(err_token);
    controller.shutdown().await;
    ExitCode::SUCCESS
}

/// Starts `ChatController::init`, installs termination-signal handlers with `Exit` disposition,
/// and runs the cooked line-oriented chat TUI on standard input and standard output.
pub async fn run_chat_tui(options: ChatControllerOptions) -> ExitCode {
    let user_name = options.user_name.clone();
    let controller = match ChatController::init(options).await {
        Ok(ctrl) => ctrl,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let shutdown_ctrl = controller.clone();
    let signal_guard = install_shutdown_signal_handlers(ShutdownSignalOptions {
        shutdown: Arc::new(move || {
            let ctrl = shutdown_ctrl.clone();
            Box::pin(async move {
                ctrl.shutdown().await;
                Ok(())
            })
        }),
        disposition: ShutdownDisposition::Exit,
        on_error: Some(Arc::new(|err| {
            eprintln!("agent-comms: {err}");
        })),
    });

    let mut guard = match signal_guard {
        Ok(g) => Some(g),
        Err(err) => {
            eprintln!("agent-comms: {err}");
            controller.shutdown().await;
            return ExitCode::FAILURE;
        }
    };

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let rt_handle = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        use std::io::BufRead as _;
        use tokio::io::AsyncWriteExt as _;

        let stdin = std::io::stdin();
        for line_res in stdin.lock().lines() {
            match line_res {
                Ok(mut line) => {
                    line.push('\n');
                    if rt_handle
                        .block_on(stdin_tx.write_all(line.as_bytes()))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let reader = BufReader::new(stdin_rx);
    let writer = Arc::new(StdMutex::new(std::io::stdout()));
    let code = run_chat_tui_io(controller, &user_name, reader, writer, None).await;

    if let Some(ref mut g) = guard {
        g.disarm();
    }
    code
}

#[cfg(test)]
mod tests {
    use agent_comms_types::{
        DmMessage, MessageDelivery, RoomMember, RoomMessage, TransientSendFailure,
    };

    use super::*;

    #[test]
    fn format_for_terminal_matches_all_13_delivery_events() {
        let room_msg = DeliveryEvent::RoomMessage {
            message: RoomMessage {
                id: "m1".to_owned(),
                from: "alice".to_owned(),
                room: "lobby".to_owned(),
                content: "hi".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                reply_to: None,
                read_by: vec![],
                streaming_behavior: None,
            },
        };
        assert_eq!(
            format_for_terminal(&room_msg),
            "\x1b[1m[lobby] alice:\x1b[0m hi"
        );

        let dm = DeliveryEvent::Dm {
            message: DmMessage {
                id: "m2".to_owned(),
                from: "bob".to_owned(),
                to: "joe".to_owned(),
                content: "secret".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                read_by: vec![],
                streaming_behavior: None,
            },
        };
        assert_eq!(
            format_for_terminal(&dm),
            "\x1b[35mDM from bob:\x1b[0m secret"
        );

        assert_eq!(
            format_for_terminal(&DeliveryEvent::MemberJoined {
                id: None,
                room: "lobby".to_owned(),
                agent: "alice".to_owned(),
            }),
            "\x1b[32m→ alice joined lobby\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::MemberLeft {
                id: None,
                room: "lobby".to_owned(),
                agent: "alice".to_owned(),
            }),
            "\x1b[33m← alice left lobby\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::MemberStatus {
                id: None,
                room: "lobby".to_owned(),
                agent: "alice".to_owned(),
                status: AgentStatus::Busy,
            }),
            "\x1b[36m● alice is now busy in lobby\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::DeliveryStatus {
                id: None,
                message_id: "m3".to_owned(),
                agent: "bob".to_owned(),
                delivery: MessageDelivery::Queued {
                    reason: TransientSendFailure::NotConnected,
                },
                room: None,
            }),
            "\x1b[2m✓ Message m3 queued for bob (not_connected), not yet delivered\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::RoomInvite {
                id: None,
                room: "priv".to_owned(),
                room_description: "Private team".to_owned(),
                from: "a1".to_owned(),
                from_name: "Alice".to_owned(),
                from_cwd: "/tmp".to_owned(),
            }),
            "\x1b[36m✉ Alice invited you to \"priv\" — Private team\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::RoomInvite {
                id: None,
                room: "priv".to_owned(),
                room_description: String::new(),
                from: "a1".to_owned(),
                from_name: "Alice".to_owned(),
                from_cwd: "/tmp".to_owned(),
            }),
            "\x1b[36m✉ Alice invited you to \"priv\"\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::InviteDeclined {
                id: None,
                room: "priv".to_owned(),
                agent: "b1".to_owned(),
                agent_name: "Bob".to_owned(),
                reason: "busy".to_owned(),
            }),
            "\x1b[33m✗ Bob declined invite to priv: \"busy\"\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::RoomMembers {
                id: None,
                room: "lobby".to_owned(),
                members: vec![
                    RoomMember {
                        id: "a1".to_owned(),
                        name: "Alice".to_owned(),
                        status: AgentStatus::Active,
                    },
                    RoomMember {
                        id: "b1".to_owned(),
                        name: "Bob".to_owned(),
                        status: AgentStatus::Idle,
                    },
                ],
            }),
            "\x1b[2mMembers of lobby: Alice (active), Bob (idle)\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::NameChanged {
                id: None,
                agent: "a1".to_owned(),
                old_name: "Old".to_owned(),
                new_name: "New".to_owned(),
            }),
            "\x1b[36m✎ Old is now New\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::ConnectionRequest {
                connection_id: "c1".to_owned(),
                peer_id: "peer-1".to_owned(),
                data_port: 1234.0,
                name: "Remote".to_owned(),
                fingerprint: "fp".to_owned(),
            }),
            "\x1b[36m🔗 Connection request from peer-1 (Remote)\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::CapabilityRequest {
                request_id: "r1".to_owned(),
                capability: "read:logs".to_owned(),
                scope_kind: "room".to_owned(),
                scope_path: Some("lobby".to_owned()),
                requester_device: "dev-9".to_owned(),
            }),
            "\x1b[36m🔑 dev-9 is asking for \"read:logs\" (r1)\x1b[0m"
        );
        assert_eq!(
            format_for_terminal(&DeliveryEvent::RoomJoinRequest {
                room: "priv".to_owned(),
                requester_id: "req-1".to_owned(),
            }),
            "\x1b[36m🚪 req-1 is asking to join priv\x1b[0m"
        );
    }
}
