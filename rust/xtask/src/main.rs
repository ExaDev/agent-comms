//! Build and release tasks (`npm agent-comms`, `sync-release-metadata`, `package-size`),
//! run via `sh scripts/rust.sh xtask <subcommand>`.

mod companion;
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
                install_command: "sh scripts/rust.sh install-wasm-bindgen",
            };
            build_npm_package(
                &AGENT_COMMS_PACKAGE,
                None,
                &layout,
                Some(&companion::AgentCommsCompanion),
            )?;
            let init_node = root.join(AGENT_COMMS_PACKAGE.out_dir).join("init.node.js");
            let fast_loader = concat!(
                "import { existsSync, readFileSync } from \"node:fs\";\n",
                "import { join } from \"node:path\";\n",
                "import { initSync } from \"./agent_comms_wasm.js\";\n\n",
                "function loadWasm() {\n",
                "  const url = new URL(\"./agent_comms_wasm_bg.wasm\", import.meta.url);\n",
                "  if (url.protocol === \"file:\") return readFileSync(url);\n",
                "  const raw = decodeURIComponent(url.pathname);\n",
                "  const fsPath = raw.startsWith(\"/@fs/\") ? raw.slice(4) : join(process.cwd(), raw.replace(/^\\/+/, \"\"));\n",
                "  if (existsSync(fsPath)) return readFileSync(fsPath);\n",
                "  return readFileSync(join(process.cwd(), \"generated\", \"agent_comms_wasm_bg.wasm\"));\n",
                "}\n\n",
                "initSync({ module: loadWasm() });\n",
            );
            std::fs::write(&init_node, fast_loader)
                .map_err(|err| format!("failed to write {}: {err}", init_node.display()))?;
            Ok(())
        }
        [command] if command == "sync-release-metadata" => {
            release_metadata::sync_release_metadata(root)
        }
        [command] if command == "package-size" => {
            package_size::check_package_size(root, package_size::MAX_PACKED_TARBALL_BYTES)
        }
        [command, flag, raw_budget] if command == "package-size" && flag == "--max-bytes" => {
            let max_bytes: u64 = raw_budget
                .parse()
                .map_err(|_| format!("invalid --max-bytes value: {raw_budget}"))?;
            package_size::check_package_size(root, max_bytes)
        }
        _ => Err(
            "usage: sh scripts/rust.sh xtask <npm agent-comms | sync-release-metadata | package-size [--max-bytes <bytes>]>"
                .to_owned(),
        ),
    }
}

fn rust_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}
