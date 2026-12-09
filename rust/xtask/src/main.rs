//! The `npm agent-comms` task builds the WebAssembly bindings via `wasm-npm` and generates
//! `generated/schemas.{js,d.ts}` and `generated/core.{js,d.ts}`, run via `sh scripts/rust.sh xtask npm agent-comms`.

mod companion;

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
    match arguments {
        [command, name] if command == "npm" && name == AGENT_COMMS_PACKAGE.name => {
            let rust = rust_directory();
            let root = rust.parent().ok_or("the rust directory has no parent")?;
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
        _ => Err("usage: sh scripts/rust.sh xtask npm agent-comms".to_owned()),
    }
}

fn rust_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}
