//! Non-interactive one-shot user CLI commands (`send`, `dm`, `rooms`, `agents`, `read`)
//! matching `src/bridges/user/cli.ts` (`#523`).

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use agent_comms_core::tool_format::CommsResult;

use crate::chat_controller::{ChatController, ChatControllerOptions};

/// One-shot CLI subcommands operating against a temporary `"user"` mesh peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserCliCommand {
    Send,
    Dm,
    Rooms,
    Agents,
    Read,
}

impl UserCliCommand {
    /// Parses a top-level CLI subcommand token.
    #[must_use]
    pub fn from_command_name(name: &str) -> Option<Self> {
        match name {
            "send" => Some(Self::Send),
            "dm" => Some(Self::Dm),
            "rooms" => Some(Self::Rooms),
            "agents" => Some(Self::Agents),
            "read" => Some(Self::Read),
            _ => None,
        }
    }

    /// Returns the subcommand name as invoked on the CLI.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Dm => "dm",
            Self::Rooms => "rooms",
            Self::Agents => "agents",
            Self::Read => "read",
        }
    }
}

/// Extracts `--name <val>` (default `"Joe"`) matching `src/cli-main.ts::parseNameArg`,
/// returning `(user_name, remaining_args)`.
#[must_use]
pub fn parse_name_arg(args: &[String]) -> (String, Vec<String>) {
    if let Some(name_idx) = args.iter().position(|arg| arg == "--name")
        && let Some(val) = args.get(name_idx + 1)
    {
        let mut rest = Vec::with_capacity(args.len().saturating_sub(2));
        rest.extend_from_slice(&args[..name_idx]);
        rest.extend_from_slice(&args[name_idx + 2..]);
        return (val.clone(), rest);
    }
    ("Joe".to_owned(), args.to_vec())
}

/// Validates required arguments for `command` before connecting to the mesh, returning the exact
/// TypeScript usage message on error.
///
/// # Errors
///
/// Returns the static CLI usage line for the failing command.
pub fn validate_user_cli_args(
    command: UserCliCommand,
    args: &[String],
) -> Result<(), &'static str> {
    match command {
        UserCliCommand::Send => {
            let room = args.first().map(String::as_str).unwrap_or("");
            let content = if args.len() > 1 {
                args[1..].join(" ")
            } else {
                String::new()
            };
            if room.is_empty() || content.is_empty() {
                Err("Usage: agent-comms send <room> <message>")
            } else {
                Ok(())
            }
        }
        UserCliCommand::Dm => {
            let agent = args.first().map(String::as_str).unwrap_or("");
            let content = if args.len() > 1 {
                args[1..].join(" ")
            } else {
                String::new()
            };
            if agent.is_empty() || content.is_empty() {
                Err("Usage: agent-comms dm <agent-id> <message>")
            } else {
                Ok(())
            }
        }
        UserCliCommand::Read => {
            let room = args.first().map(String::as_str).unwrap_or("");
            if room.is_empty() {
                Err("Usage: agent-comms read <room> [--since <iso>]")
            } else {
                Ok(())
            }
        }
        UserCliCommand::Rooms | UserCliCommand::Agents => Ok(()),
    }
}

/// Dispatches a one-shot command against an already-initialised [`ChatController`].
pub async fn dispatch_user_cli_command(
    controller: &ChatController,
    command: UserCliCommand,
    args: &[String],
) -> CommsResult {
    if let Err(usage) = validate_user_cli_args(command, args) {
        return CommsResult::err(usage);
    }
    match command {
        UserCliCommand::Send => {
            let room = &args[0];
            let content = args[1..].join(" ");
            let join_result = controller.switch_room(room).await;
            if join_result.is_error {
                return join_result;
            }
            controller.send(room, &content).await
        }
        UserCliCommand::Dm => {
            let agent = &args[0];
            let content = args[1..].join(" ");
            controller.dm(agent, &content).await
        }
        UserCliCommand::Rooms => controller.list_rooms().await,
        UserCliCommand::Agents => controller.list_agents().await,
        UserCliCommand::Read => {
            let room = &args[0];
            let since = args
                .iter()
                .position(|arg| arg == "--since")
                .and_then(|idx| args.get(idx + 1))
                .map(String::as_str);
            controller.read_room(Some(room), since).await
        }
    }
}

/// Executes one non-interactive command with explicit [`ChatControllerOptions`] (for isolated tests
/// and library callers) and explicit output writers. Always shuts down the controller once started.
pub async fn run_user_cli_with_options(
    command: UserCliCommand,
    args: &[String],
    options: ChatControllerOptions,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    if let Err(usage) = validate_user_cli_args(command, args) {
        let _ = writeln!(stderr, "{usage}");
        return ExitCode::FAILURE;
    }

    let controller = match ChatController::init(options).await {
        Ok(ctrl) => ctrl,
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return ExitCode::FAILURE;
        }
    };

    let _ = controller
        .mesh_node()
        .wait_for_initial_state_sync(Duration::from_secs(3))
        .await;
    let result = dispatch_user_cli_command(&controller, command, args).await;
    controller
        .mesh_node()
        .flush_outbound(Duration::from_secs(2))
        .await;
    controller.shutdown().await;

    if result.is_error {
        let _ = writeln!(stderr, "{}", result.content);
        ExitCode::FAILURE
    } else {
        let _ = writeln!(stdout, "{}", result.content);
        ExitCode::SUCCESS
    }
}

/// Executes one non-interactive CLI command using production defaults (`ChatControllerOptions::for_cli`).
pub async fn run_user_cli(
    command: UserCliCommand,
    args: &[String],
    user_name: String,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    if let Err(usage) = validate_user_cli_args(command, args) {
        let _ = writeln!(stderr, "{usage}");
        return ExitCode::FAILURE;
    }
    let options = match ChatControllerOptions::for_cli(user_name) {
        Ok(opts) => opts,
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return ExitCode::FAILURE;
        }
    };
    run_user_cli_with_options(command, args, options, stdout, stderr).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vecs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_name_arg_defaults_and_strips_flag_pair() {
        assert_eq!(parse_name_arg(&vecs(&[])), ("Joe".to_owned(), vec![]));
        assert_eq!(
            parse_name_arg(&vecs(&["--name", "Alice", "lobby", "hi"])),
            ("Alice".to_owned(), vecs(&["lobby", "hi"]))
        );
        assert_eq!(
            parse_name_arg(&vecs(&["lobby", "hi", "--name", "Bob"])),
            ("Bob".to_owned(), vecs(&["lobby", "hi"]))
        );
        // Trailing `--name` without a value falls back to default "Joe" verbatim.
        assert_eq!(
            parse_name_arg(&vecs(&["rooms", "--name"])),
            ("Joe".to_owned(), vecs(&["rooms", "--name"]))
        );
    }

    #[test]
    fn validate_user_cli_args_rejects_missing_parameters() {
        assert_eq!(
            validate_user_cli_args(UserCliCommand::Send, &vecs(&[])),
            Err("Usage: agent-comms send <room> <message>")
        );
        assert_eq!(
            validate_user_cli_args(UserCliCommand::Send, &vecs(&["lobby"])),
            Err("Usage: agent-comms send <room> <message>")
        );
        assert_eq!(
            validate_user_cli_args(UserCliCommand::Send, &vecs(&["", "hi"])),
            Err("Usage: agent-comms send <room> <message>")
        );
        assert_eq!(
            validate_user_cli_args(UserCliCommand::Send, &vecs(&["lobby", "hello", "world"])),
            Ok(())
        );
        assert_eq!(
            validate_user_cli_args(UserCliCommand::Dm, &vecs(&["agent-1"])),
            Err("Usage: agent-comms dm <agent-id> <message>")
        );
        assert_eq!(
            validate_user_cli_args(UserCliCommand::Read, &vecs(&[])),
            Err("Usage: agent-comms read <room> [--since <iso>]")
        );
        assert_eq!(
            validate_user_cli_args(UserCliCommand::Read, &vecs(&["lobby"])),
            Ok(())
        );
    }
}
