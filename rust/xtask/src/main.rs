//! Build, packaging, and governance tasks (`npm agent-comms`, `npm build`, `hygiene`,
//! `check-workspace`, `check-deny-allowlist`, `build-bin`, `sync-release-metadata`, `package-size`).

mod companion;
mod guards;
mod hygiene;
mod npm_pkg;
mod package_size;
mod release_metadata;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use wasm_npm::build::{Layout, build_npm_package};
use wasm_npm::{Kind, Package};

const AGENT_COMMS_PACKAGE: Package<'static> = Package {
    name: "agent-comms",
    binding: "agent-comms-wasm",
    glue: "agent_comms_wasm",
    out_dir: "generated",
    kind: Kind::Companion,
    measure_cfg: None,
    errors_js: "",
    errors_declarations: "",
};

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[String]) -> Result<(), String> {
    let rust = rust_directory();
    let root = rust.parent().ok_or("the rust directory has no parent")?;

    match arguments {
        [command, name] if command == "npm" && name == AGENT_COMMS_PACKAGE.name => {
            let layout = Layout {
                rust: &rust,
                package_directory: root,
                install_command: "cargo install --locked --version 0.2.130 wasm-bindgen-cli",
            };
            build_npm_package(
                &AGENT_COMMS_PACKAGE,
                None,
                &layout,
                Some(&companion::AgentCommsCompanion),
            )?;
            npm_pkg::assert_zero_node_builtins(&root.join(AGENT_COMMS_PACKAGE.out_dir))
        }
        [command, sub, rest @ ..] if command == "npm" && sub == "build" => {
            let mut skip_native = false;
            let mut skip_bin = false;
            for flag in rest {
                match flag.as_str() {
                    "--skip-native" => skip_native = true,
                    "--skip-bin" => skip_bin = true,
                    other => {
                        return Err(format!("unknown flag for xtask npm build: {other}"));
                    }
                }
            }
            npm_pkg::build_unified_package(
                &rust,
                root,
                &AGENT_COMMS_PACKAGE,
                &companion::AgentCommsCompanion,
                skip_native,
                skip_bin,
            )
        }
        [command, rest @ ..] if command == "hygiene" => hygiene::run(rest),
        [command] if command == "check-workspace" => guards::check_workspace(&rust),
        [command, rest @ ..] if command == "check-deny-allowlist" => {
            guards::check_deny_allowlist(&rust, rest)
        }
        [command, rest @ ..] if command == "build-bin" => {
            guards::build_bin(&rust, root, rest).map(|_| ())
        }
        [command] if command == "sync-release-metadata" => {
            release_metadata::sync_release_metadata(root)
        }
        [command] if command == "package-size" => npm_package_size(root, package_size::MAX_PACKED_TARBALL_BYTES),
        [command, flag, raw_budget] if command == "package-size" && flag == "--max-bytes" => {
            let max_bytes: u64 = raw_budget
                .parse()
                .map_err(|_| format!("invalid --max-bytes value: {raw_budget}"))?;
            npm_package_size(root, max_bytes)
        }
        _ => Err(
            "usage: cargo run --manifest-path rust/Cargo.toml -p xtask -- <npm agent-comms | npm build [--skip-native] [--skip-bin] | hygiene | check-workspace | check-deny-allowlist | build-bin [target] | sync-release-metadata | package-size [--max-bytes <bytes>]>"
                .to_owned(),
        ),
    }
}

fn npm_package_size(root: &Path, max_bytes: u64) -> Result<(), String> {
    let staged = root.join("dist").join("npm").join("agent-comms");
    let target = if staged.is_dir() {
        staged
    } else {
        root.to_path_buf()
    };
    package_size::check_package_size(&target, max_bytes)
}

fn rust_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}
