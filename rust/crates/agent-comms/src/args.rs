//! Hand-written CLI argument parser matching `cli-main.ts` and `account-cli.ts`.

use agent_comms_core::default_command::resolve_default_command;

use crate::cc_peer::alias_worker::ALIAS_WORKER_ARG;
use crate::user_cli::{UserCliCommand, parse_name_arg};

/// Top-level usage lines printed to stdout when an unknown command is given.
pub const CLI_USAGE_LINES: [&str; 2] = [
    "Usage: agent-comms [setup|status|remove|bridge <id>|chat|send|dm|rooms|agents|read|account <export|import|invite|join>|pairing rotate]",
    "With no subcommand: setup when stdin is a terminal, the MCP server when it is not.",
];

/// Pairing subcommand usage printed to stderr on invalid `pairing` invocations.
pub const PAIRING_USAGE: &str = "Usage: agent-comms pairing rotate";

/// Account subcommand usage printed to stderr on invalid `account` invocations.
pub const ACCOUNT_USAGE: &str = concat!(
    "Usage: agent-comms account export <file>\n",
    "       agent-comms account import <file>\n",
    "       agent-comms account invite [--ttl-minutes <n>] [--sign-key <file>]\n",
    "       agent-comms account join [--public-key <file>] [--fingerprint <hex>] [--label <name>]\n",
    "\n",
    "An invite without --sign-key is a bearer hint, not authentication: the machine that joins with it trusts whatever device the invite names, whoever wrote it, so carry it only over a channel you trust.\n",
    "--public-key and --fingerprint on join require a signed invite and refuse an unsigned one."
);

/// Parsed CLI command handled (or rejected) by the native binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    Setup,
    Status,
    Remove,
    Chat {
        user_name: String,
    },
    UserCli {
        command: UserCliCommand,
        args: Vec<String>,
        user_name: String,
    },
    PairingRotate,
    PairingUsageError,
    AccountExport {
        file: String,
    },
    AccountImport {
        file: String,
    },
    AccountUsageError,
    InternalCcPeerAliasWorker,
    UsageError,
}

/// Parses command-line arguments after `argv[0]`, resolving bare invocations via
/// [`resolve_default_command`].
#[must_use]
pub fn parse_cli_args(raw_args: &[String], stdin_is_terminal: bool) -> CliCommand {
    if raw_args.len() == 1 && raw_args[0] == ALIAS_WORKER_ARG {
        return CliCommand::InternalCcPeerAliasWorker;
    }
    let resolved = resolve_default_command(raw_args, stdin_is_terminal);
    match resolved.first().map(String::as_str) {
        None | Some("setup") => CliCommand::Setup,
        Some("status") => CliCommand::Status,
        Some("remove") => CliCommand::Remove,
        Some("chat") => {
            let (user_name, _) = parse_name_arg(&resolved[1..]);
            CliCommand::Chat { user_name }
        }
        Some(cmd) if UserCliCommand::from_command_name(cmd).is_some() => {
            let command = UserCliCommand::from_command_name(cmd).expect("checked is_some");
            let (user_name, args) = parse_name_arg(&resolved[1..]);
            CliCommand::UserCli {
                command,
                args,
                user_name,
            }
        }
        Some("pairing") => {
            if resolved.len() == 2 && resolved[1] == "rotate" {
                CliCommand::PairingRotate
            } else {
                CliCommand::PairingUsageError
            }
        }
        Some("account") => parse_account_subcommand(&resolved[1..]),
        _ => CliCommand::UsageError,
    }
}

fn parse_account_subcommand(args: &[String]) -> CliCommand {
    match args {
        [sub, file] if sub == "export" => CliCommand::AccountExport { file: file.clone() },
        [sub, file] if sub == "import" => CliCommand::AccountImport { file: file.clone() },
        _ => CliCommand::AccountUsageError,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vecs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn defaults_and_subcommands() {
        assert_eq!(parse_cli_args(&[], true), CliCommand::Setup);
        assert_eq!(parse_cli_args(&[], false), CliCommand::UsageError);
        assert_eq!(parse_cli_args(&vecs(&["setup"]), false), CliCommand::Setup);
        assert_eq!(
            parse_cli_args(&vecs(&["status"]), false),
            CliCommand::Status
        );
        assert_eq!(
            parse_cli_args(&vecs(&["remove"]), false),
            CliCommand::Remove
        );
        assert_eq!(
            parse_cli_args(&vecs(&["chat"]), true),
            CliCommand::Chat {
                user_name: "Joe".to_owned()
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["chat", "--name", "Alice"]), true),
            CliCommand::Chat {
                user_name: "Alice".to_owned()
            }
        );
        assert_eq!(
            parse_cli_args(
                &vecs(&["send", "--name", "Bob", "lobby", "hello", "world"]),
                false
            ),
            CliCommand::UserCli {
                command: UserCliCommand::Send,
                args: vecs(&["lobby", "hello", "world"]),
                user_name: "Bob".to_owned(),
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["dm", "agent-1", "hi"]), false),
            CliCommand::UserCli {
                command: UserCliCommand::Dm,
                args: vecs(&["agent-1", "hi"]),
                user_name: "Joe".to_owned(),
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["rooms"]), false),
            CliCommand::UserCli {
                command: UserCliCommand::Rooms,
                args: vec![],
                user_name: "Joe".to_owned(),
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["agents"]), false),
            CliCommand::UserCli {
                command: UserCliCommand::Agents,
                args: vec![],
                user_name: "Joe".to_owned(),
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["read", "lobby", "--since", "2026-01-01"]), false),
            CliCommand::UserCli {
                command: UserCliCommand::Read,
                args: vecs(&["lobby", "--since", "2026-01-01"]),
                user_name: "Joe".to_owned(),
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["pairing", "rotate"]), false),
            CliCommand::PairingRotate
        );
        assert_eq!(
            parse_cli_args(&vecs(&["pairing"]), false),
            CliCommand::PairingUsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&["pairing", "rotate", "extra"]), false),
            CliCommand::PairingUsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&["pairing", "bogus"]), false),
            CliCommand::PairingUsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&["account", "export", "/tmp/a.bundle"]), false),
            CliCommand::AccountExport {
                file: "/tmp/a.bundle".to_owned()
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["account", "import", "/tmp/a.bundle"]), false),
            CliCommand::AccountImport {
                file: "/tmp/a.bundle".to_owned()
            }
        );
        assert_eq!(
            parse_cli_args(&vecs(&["account", "export"]), false),
            CliCommand::AccountUsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&["account", "export", "a", "b"]), false),
            CliCommand::AccountUsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&["account"]), false),
            CliCommand::AccountUsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&["account", "unknown"]), false),
            CliCommand::AccountUsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&[ALIAS_WORKER_ARG]), false),
            CliCommand::InternalCcPeerAliasWorker
        );
        assert_eq!(
            parse_cli_args(&vecs(&[ALIAS_WORKER_ARG]), true),
            CliCommand::InternalCcPeerAliasWorker
        );
        assert_eq!(
            parse_cli_args(&vecs(&[ALIAS_WORKER_ARG, "extra"]), false),
            CliCommand::UsageError
        );
        assert_eq!(
            parse_cli_args(&vecs(&["bogus"]), true),
            CliCommand::UsageError
        );
    }
}
