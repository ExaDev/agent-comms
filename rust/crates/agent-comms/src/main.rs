//! Entrypoint for the native `agent-comms` binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    agent_comms::run_process()
}
