//! Native `agent-comms` CLI crate (`setup`, `status`, `remove`, `bridge`, `account`,
//! `gateway`, `drain`, `chat`, `send`/`dm`/`rooms`/`agents`/`read`, `pairing rotate`, and the
//! native peer mesh runtime).

pub mod account;
pub mod account_join_cli;
pub mod args;
pub mod bridge_inbox;
pub mod bridge_mesh;
pub mod bridges;
pub mod cc_peer;
pub mod chat_controller;
pub mod codex_delivery;
pub mod drain;
pub mod gateway_cli;
pub mod https_client;
pub mod mesh;
pub mod pgp_cli;
pub mod session_archive;
pub mod setup;
pub mod shutdown_signals;
pub mod std_host;
pub mod user_cli;
pub mod user_tui;
pub mod version_check;
pub mod web;

use std::io::{IsTerminal as _, Write};
use std::path::Path;
use std::process::ExitCode;

/// Root package version read at compile time from `package.json` (`AGENT_COMMS_PACKAGE_VERSION`).
pub const OWN_PACKAGE_VERSION: &str = env!("AGENT_COMMS_PACKAGE_VERSION");

const PAIRING_ROTATED_MESSAGE: &str = "The pairing secret has been replaced. A running bridge ends the hosted dashboard's open connections within a second, and every browser paired with the hosted dashboard must pair again, from each running bridge's /pair page.";

use crate::account::{read_hidden_line_tty, run_account_export, run_account_import};
use crate::args::{ACCOUNT_USAGE, CLI_USAGE_LINES, CliCommand, PAIRING_USAGE, parse_cli_args};
use crate::chat_controller::ChatControllerOptions;
use crate::setup::{SetupEnv, resolve_pkg_dir, run_remove, run_setup, run_status};
use crate::std_host::{StdHost, write_file_exclusive_0600};

fn build_cli_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to start async runtime: {err}"))
}

fn run_chat_command(user_name: String) -> ExitCode {
    let options = match ChatControllerOptions::for_cli(user_name) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let rt = match build_cli_runtime() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(crate::user_tui::run_chat_tui(options))
}

/// Executes the native CLI entrypoint against explicit streams and arguments.
pub fn run_cli(
    raw_args: &[String],
    stdin_is_terminal: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let command = parse_cli_args(raw_args, stdin_is_terminal);
    match command {
        CliCommand::Setup | CliCommand::Status | CliCommand::Remove => {
            let Ok(home) = agent_comms_core::host::Host::home_dir(&StdHost::new()) else {
                let _ = writeln!(stderr, "cannot determine home directory");
                return ExitCode::FAILURE;
            };
            let Ok(cwd) = std::env::current_dir() else {
                let _ = writeln!(stderr, "cannot determine current working directory");
                return ExitCode::FAILURE;
            };
            let env = SetupEnv {
                home: home.into(),
                cwd,
                pkg_dir: resolve_pkg_dir(),
                path_env: std::env::var_os("PATH"),
                codex_home: std::env::var_os("CODEX_HOME")
                    .filter(|value| !value.is_empty())
                    .map(Into::into),
            };
            match command {
                CliCommand::Setup => match run_setup(&env, stdout) {
                    Ok(true) => ExitCode::SUCCESS,
                    Ok(false) => ExitCode::FAILURE,
                    Err(err) => {
                        let _ = writeln!(stderr, "{err}");
                        ExitCode::FAILURE
                    }
                },
                CliCommand::Status => match run_status(&env, stdout) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        let _ = writeln!(stderr, "{err}");
                        ExitCode::FAILURE
                    }
                },
                CliCommand::Remove => match run_remove(&env, stdout) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        let _ = writeln!(stderr, "{err}");
                        ExitCode::FAILURE
                    }
                },
                _ => unreachable!(),
            }
        }
        CliCommand::Bridge { id, args } => {
            let rt = match build_cli_runtime() {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return ExitCode::FAILURE;
                }
            };
            match rt.block_on(crate::bridges::run_bridge_cli(&id, &args)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliCommand::BridgeUsageError => {
            let _ = writeln!(stderr, "{}", crate::bridges::BRIDGE_USAGE);
            ExitCode::FAILURE
        }
        CliCommand::Chat { user_name } => run_chat_command(user_name),
        CliCommand::UserCli {
            command,
            args,
            user_name,
        } => {
            if let Err(usage) = crate::user_cli::validate_user_cli_args(command, &args) {
                let _ = writeln!(stderr, "{usage}");
                return ExitCode::FAILURE;
            }
            let rt = match build_cli_runtime() {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return ExitCode::FAILURE;
                }
            };
            rt.block_on(crate::user_cli::run_user_cli(
                command, &args, user_name, stdout, stderr,
            ))
        }
        CliCommand::PairingRotate => match crate::web::rotate_pairing_secret(None) {
            Ok(()) => {
                let _ = writeln!(stdout, "{PAIRING_ROTATED_MESSAGE}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                let _ = writeln!(stderr, "{err}");
                ExitCode::FAILURE
            }
        },
        CliCommand::PairingUsageError => {
            let _ = writeln!(stderr, "{PAIRING_USAGE}");
            ExitCode::FAILURE
        }
        CliCommand::AccountExport { file } => {
            let host = StdHost::new();
            let mut prompt = read_hidden_line_tty;
            let mut write_excl = write_file_exclusive_0600;
            match run_account_export(&host, &file, &mut prompt, &mut write_excl, stdout) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliCommand::AccountImport { file } => {
            let host = StdHost::new();
            let mut prompt = read_hidden_line_tty;
            match run_account_import(&host, &file, &mut prompt, stdout) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliCommand::AccountInvite { args } => {
            let rt = match build_cli_runtime() {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return ExitCode::FAILURE;
                }
            };
            match rt.block_on(crate::account_join_cli::run_account_invite(&args, stdout)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliCommand::AccountJoin { args } => {
            let rt = match build_cli_runtime() {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return ExitCode::FAILURE;
                }
            };
            match rt.block_on(crate::account_join_cli::run_account_join(&args, stdout)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliCommand::Gateway { args } => {
            let code = crate::gateway_cli::run_gateway_cli(&args);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        CliCommand::Drain { wait } => {
            let Ok(home) = agent_comms_core::host::Host::home_dir(&StdHost::new()) else {
                let _ = writeln!(stderr, "cannot determine home directory");
                return ExitCode::FAILURE;
            };
            let Ok(cwd) = std::env::current_dir() else {
                let _ = writeln!(stderr, "cannot determine current working directory");
                return ExitCode::FAILURE;
            };
            let cwd_str = cwd.to_string_lossy();
            let claude_pid = crate::drain::find_claude_pid();
            let code =
                crate::drain::run_drain(wait, &cwd_str, claude_pid, Path::new(&home), stderr);
            ExitCode::from(code)
        }
        CliCommand::InternalCcPeerAliasWorker => {
            crate::cc_peer::alias_worker::run_alias_worker_stdio()
        }
        CliCommand::AccountUsageError => {
            let _ = writeln!(stderr, "{ACCOUNT_USAGE}");
            ExitCode::FAILURE
        }
        CliCommand::UsageError => {
            for line in CLI_USAGE_LINES {
                let _ = writeln!(stdout, "{line}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Runs using the current process's arguments, stdin TTY check, stdout, and stderr.
pub fn run_process() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let stdin_is_terminal = std::io::stdin().is_terminal();
    match parse_cli_args(&raw_args, stdin_is_terminal) {
        CliCommand::InternalCcPeerAliasWorker => {
            crate::cc_peer::alias_worker::run_alias_worker_stdio()
        }
        CliCommand::Chat { user_name } => run_chat_command(user_name),
        _ => {
            let mut stdout = std::io::stdout();
            let mut stderr = std::io::stderr();
            run_cli(&raw_args, stdin_is_terminal, &mut stdout, &mut stderr)
        }
    }
}
