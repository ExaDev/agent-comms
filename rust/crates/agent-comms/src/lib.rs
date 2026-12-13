//! Native `agent-comms` CLI crate (`setup`, `status`, `remove`, `account export`/`import`,
//! and the native peer mesh runtime).

pub mod account;
pub mod args;
pub mod cc_peer;
pub mod chat_controller;
pub mod https_client;
pub mod mesh;
pub mod setup;
pub mod std_host;
pub mod version_check;
pub mod web;

use std::io::{IsTerminal as _, Write};
use std::process::ExitCode;

use crate::account::{read_hidden_line_tty, run_account_export, run_account_import};
use crate::args::{ACCOUNT_USAGE, CLI_USAGE_LINES, CliCommand, parse_cli_args};
use crate::setup::{SetupEnv, resolve_pkg_dir, run_remove, run_setup, run_status};
use crate::std_host::{StdHost, write_file_exclusive_0600};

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
    if parse_cli_args(&raw_args, stdin_is_terminal) == CliCommand::InternalCcPeerAliasWorker {
        return crate::cc_peer::alias_worker::run_alias_worker_stdio();
    }
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    run_cli(&raw_args, stdin_is_terminal, &mut stdout, &mut stderr)
}
