//! Generates the unified, publishable `agent-comms` npm package into gitignored
//! `<repo_root>/dist/npm/agent-comms/`:
//!
//! - `"."`, `"./pi"`, `"./opencode"`: Pure-Rust `napi-rs` host-plugin entrypoints (`agent_comms_napi.node`)
//!   with dual ESM (`.mjs` / `.d.mts`) and CJS (`.cjs` / `.d.cts`) wrappers normalizing
//!   `AGENT_COMMS_ERROR::` into typed `AgentCommsError` instances, zero signal handlers, and
//!   isolated Tokio runtime teardown on `dispose()`.
//! - `"./protocol"`: 100% isomorphic WASM bundle (`wasm-npm` `#init` for `workerd`, synchronous
//!   base64 `atob`/`initSync` `node`, and `import.meta.url` `default`) verified to contain zero
//!   `node:` imports.
//! - `"./bin/agent-comms.mjs"` + `"bin/<platform>/agent-comms[.exe]"`: thin launcher invoking the
//!   native Rust binary for all CLI/bridge commands.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use wasm_npm::build::{Layout, build_npm_package};
use wasm_npm::{Companion, Package};

use crate::guards;

/// Builds `generated/` (isomorphic WASM + Standard Schemas + core helpers + `./protocol`) and
/// stages the complete publishable `dist/npm/agent-comms/` package directory.
///
/// # Errors
///
/// Returns an error if WASM generation, `node:` import check, `napi-rs` compilation, native
/// binary compilation/staging, or manifest generation fails.
pub fn build_unified_package(
    rust: &Path,
    root: &Path,
    package: &Package<'static>,
    companion: &dyn Companion,
    skip_native: bool,
    skip_bin: bool,
) -> Result<(), String> {
    let layout = Layout {
        rust,
        package_directory: root,
        install_command: "cargo install --locked --version 0.2.130 wasm-bindgen-cli",
    };
    build_npm_package(package, None, &layout, Some(companion))?;

    let generated_dir = root.join(package.out_dir);
    assert_zero_node_builtins(&generated_dir)?;

    let pkg_dir = root.join("dist").join("npm").join("agent-comms");
    if pkg_dir.exists() {
        fs::remove_dir_all(&pkg_dir).map_err(|e| format!("{}: {e}", pkg_dir.display()))?;
    }
    fs::create_dir_all(&pkg_dir).map_err(|e| format!("{}: {e}", pkg_dir.display()))?;

    let protocol_dir = pkg_dir.join("protocol");
    copy_dir_recursive(&generated_dir, &protocol_dir)?;
    assert_zero_node_builtins(&protocol_dir)?;

    let native_dir = pkg_dir.join("native");
    fs::create_dir_all(&native_dir).map_err(|e| format!("{}: {e}", native_dir.display()))?;
    if !skip_native {
        build_and_stage_napi(rust, &native_dir)?;
    }
    write_native_wrappers(&native_dir)?;

    let bin_dir = pkg_dir.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| format!("{}: {e}", bin_dir.display()))?;
    if !skip_bin {
        let _ = guards::build_bin(rust, root, &[])?;
    }
    let root_bin_dir = root.join("bin");
    if root_bin_dir.is_dir() {
        copy_dir_recursive(&root_bin_dir, &bin_dir)?;
    }
    let bin_launcher = bin_dir.join("agent-comms.mjs");
    fs::write(&bin_launcher, BIN_LAUNCHER_MJS)
        .map_err(|e| format!("failed writing {}: {e}", bin_launcher.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = fs::metadata(&bin_launcher)
            .map_err(|e| format!("stat {}: {e}", bin_launcher.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin_launcher, perms)
            .map_err(|e| format!("chmod {}: {e}", bin_launcher.display()))?;
    }

    for rel in ["schemas", ".claude-plugin", "hooks", "commands"] {
        let src = root.join(rel);
        if src.is_dir() {
            copy_dir_recursive(&src, &pkg_dir.join(rel))?;
        }
    }
    for rel in ["README.md", "LICENSE", ".mcp.json"] {
        let src = root.join(rel);
        if src.is_file() {
            fs::copy(&src, pkg_dir.join(rel)).map_err(|e| format!("failed copying {rel}: {e}"))?;
        }
    }

    let (version, mcp_name) = read_root_pkg_meta(&root.join("package.json"))?;
    let rendered_pkg = render_npm_package_json(&version, &mcp_name)?;
    fs::write(pkg_dir.join("package.json"), rendered_pkg)
        .map_err(|e| format!("failed writing dist package.json: {e}"))?;

    println!(
        "staged unified agent-comms npm package at {}",
        pkg_dir.display()
    );
    Ok(())
}

/// Checks every `.js`/`.mjs` file inside `dir` for any `node:*` built-in imports.
///
/// # Errors
///
/// Returns an error naming the offending file if any `node:` import specifier is present.
pub fn assert_zero_node_builtins(dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext == "js" || ext == "mjs")
        {
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if text.contains("\"node:") || text.contains("'node:") {
                return Err(format!(
                    "isomorphic WASM artifact {} illegally imports node:* built-in",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

fn target_dir(rust: &Path) -> PathBuf {
    env::var_os("CARGO_TARGET_DIR").map_or_else(|| rust.join("target"), PathBuf::from)
}

fn build_and_stage_napi(rust: &Path, native_dir: &Path) -> Result<(), String> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .current_dir(rust)
        .args(["build", "--locked", "--release", "-p", "agent-comms-napi"])
        .status()
        .map_err(|e| format!("failed launching cargo build -p agent-comms-napi: {e}"))?;
    if !status.success() {
        return Err(format!(
            "cargo build -p agent-comms-napi failed with {status}"
        ));
    }

    let release_dir = target_dir(rust).join("release");
    let lib_filename = if cfg!(target_os = "macos") {
        "libagent_comms_napi.dylib"
    } else if cfg!(target_os = "windows") {
        "agent_comms_napi.dll"
    } else {
        "libagent_comms_napi.so"
    };
    let built_lib = release_dir.join(lib_filename);
    if !built_lib.is_file() {
        return Err(format!(
            "expected native N-API addon at {}, not found",
            built_lib.display()
        ));
    }

    fs::copy(&built_lib, native_dir.join("agent_comms_napi.node"))
        .map_err(|e| format!("failed copying {}: {e}", built_lib.display()))?;
    Ok(())
}

fn copy_dir_recursive(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let entries = fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let ft = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", src.display()))?;
        if ft.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        } else if ft.is_file() {
            fs::copy(&src, &dst).map_err(|e| {
                format!("failed copying {} -> {}: {e}", src.display(), dst.display())
            })?;
        }
    }
    Ok(())
}

fn read_root_pkg_meta(pkg_json: &Path) -> Result<(String, String), String> {
    let raw = fs::read_to_string(pkg_json)
        .map_err(|e| format!("failed reading {}: {e}", pkg_json.display()))?;
    let parsed: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("failed parsing {}: {e}", pkg_json.display()))?;
    let version = parsed
        .get("version")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "root package.json missing version string".to_owned())?
        .to_owned();
    let mcp_name = parsed
        .get("mcpName")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("io.github.ExaDev/agent-comms")
        .to_owned();
    Ok((version, mcp_name))
}

fn render_npm_package_json(version: &str, mcp_name: &str) -> Result<String, String> {
    let ver_json = serde_json::to_string(version).map_err(|e| e.to_string())?;
    let mcp_json = serde_json::to_string(mcp_name).map_err(|e| e.to_string())?;
    let rendered = format!(
        r##"{{
  "name": "agent-comms",
  "version": {ver_json},
  "description": "Cross-harness communication mesh for LLM agents — native CLI, in-process Pi/OpenCode N-API plugins, and isomorphic protocol WASM.",
  "license": "MIT",
  "repository": {{
    "type": "git",
    "url": "git+https://github.com/ExaDev/agent-comms.git"
  }},
  "homepage": "https://github.com/ExaDev/agent-comms#readme",
  "bugs": "https://github.com/ExaDev/agent-comms/issues",
  "mcpName": {mcp_json},
  "type": "module",
  "bin": {{
    "agent-comms": "./bin/agent-comms.mjs"
  }},
  "pi": {{
    "extensions": [
      "./native/pi.mjs"
    ]
  }},
  "exports": {{
    ".": {{
      "import": {{
        "types": "./native/index.d.mts",
        "default": "./native/index.mjs"
      }},
      "require": {{
        "types": "./native/index.d.cts",
        "default": "./native/index.cjs"
      }}
    }},
    "./pi": {{
      "import": {{
        "types": "./native/pi.d.mts",
        "default": "./native/pi.mjs"
      }},
      "require": {{
        "types": "./native/pi.d.cts",
        "default": "./native/pi.cjs"
      }}
    }},
    "./opencode": {{
      "import": {{
        "types": "./native/opencode.d.mts",
        "default": "./native/opencode.mjs"
      }},
      "require": {{
        "types": "./native/opencode.d.cts",
        "default": "./native/opencode.cjs"
      }}
    }},
    "./protocol": {{
      "types": "./protocol/protocol.d.ts",
      "default": "./protocol/protocol.js"
    }},
    "./schemas/*.json": "./schemas/*.json",
    "./package.json": "./package.json"
  }},
  "imports": {{
    "#init": {{
      "workerd": "./protocol/init.workerd.js",
      "node": "./protocol/init.node.js",
      "default": "./protocol/init.browser.js"
    }}
  }},
  "files": [
    "bin",
    "native",
    "protocol",
    "schemas",
    ".claude-plugin",
    ".mcp.json",
    "hooks",
    "commands",
    "README.md",
    "LICENSE"
  ],
  "engines": {{
    "node": ">=22"
  }},
  "publishConfig": {{
    "provenance": true,
    "access": "public"
  }}
}}
"##
    );
    serde_json::from_str::<serde_json::Value>(&rendered)
        .map_err(|e| format!("internal npm package.json error: {e}"))?;
    Ok(rendered)
}

fn write_native_wrappers(native_dir: &Path) -> Result<(), String> {
    let pi_dmts = PI_DTS.replace(".js\"", ".mjs\"");
    let opencode_dmts = OPENCODE_DTS.replace(".js\"", ".mjs\"");
    let opencode_dcts = OPENCODE_DTS.replace(".js\"", ".cjs\"");
    let index_dmts = INDEX_DTS.replace(".js\"", ".mjs\"");
    let files: [(&str, &str); 18] = [
        ("loader.cjs", LOADER_CJS),
        ("loader.mjs", LOADER_MJS),
        ("errors.cjs", ERRORS_CJS),
        ("errors.mjs", ERRORS_MJS),
        ("errors.d.cts", ERRORS_DTS),
        ("errors.d.mts", ERRORS_DTS),
        ("pi.mjs", PI_MJS),
        ("pi.cjs", PI_CJS),
        ("pi.d.mts", &pi_dmts),
        ("pi.d.cts", PI_DCTS),
        ("opencode.mjs", OPENCODE_MJS),
        ("opencode.cjs", OPENCODE_CJS),
        ("opencode.d.mts", &opencode_dmts),
        ("opencode.d.cts", &opencode_dcts),
        ("index.mjs", INDEX_MJS),
        ("index.cjs", INDEX_CJS),
        ("index.d.mts", &index_dmts),
        ("index.d.cts", INDEX_DCTS),
    ];
    for (name, body) in files {
        fs::write(native_dir.join(name), body)
            .map_err(|e| format!("failed writing native/{name}: {e}"))?;
    }
    Ok(())
}

const BIN_LAUNCHER_MJS: &str = r#"#!/usr/bin/env node

import { spawn } from "node:child_process";
import console from "node:console";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const SUPPORTED_PLATFORMS = new Set([
  "linux-x64",
  "linux-arm64",
  "darwin-arm64",
  "darwin-x64",
  "win32-x64",
  "win32-arm64",
]);

const PKG_DIR = dirname(dirname(fileURLToPath(import.meta.url)));
const PLATFORM = `${process.platform}-${process.arch}`;
const BINARY_NAME =
  process.platform === "win32" ? "agent-comms.exe" : "agent-comms";

if (!SUPPORTED_PLATFORMS.has(PLATFORM)) {
  console.error(
    `Unsupported platform ${PLATFORM} for native agent-comms binary.`,
  );
  process.exit(1);
}

const binaryPath = join(PKG_DIR, "bin", PLATFORM, BINARY_NAME);
if (!existsSync(binaryPath)) {
  console.error(
    `Missing native agent-comms binary at ${binaryPath}. Reinstall agent-comms or run "cargo run -p xtask -- build-bin".`,
  );
  process.exit(1);
}

const child = spawn(binaryPath, process.argv.slice(2), {
  stdio: "inherit",
  env: {
    AGENT_COMMS_PACKAGE_DIR: PKG_DIR,
    ...process.env,
  },
});

const forwardSigint = () => {
  if (!child.killed) child.kill("SIGINT");
};
const forwardSigterm = () => {
  if (!child.killed) child.kill("SIGTERM");
};

process.on("SIGINT", forwardSigint);
process.on("SIGTERM", forwardSigterm);

child.on("error", (err) => {
  process.off("SIGINT", forwardSigint);
  process.off("SIGTERM", forwardSigterm);
  console.error(`Failed to launch ${binaryPath}: ${err.message}`);
  process.exit(1);
});

child.on("exit", (code, signal) => {
  process.off("SIGINT", forwardSigint);
  process.off("SIGTERM", forwardSigterm);
  if (signal !== null) {
    try {
      process.kill(process.pid, signal);
    } catch {
      process.exit(1);
    }
    return;
  }
  process.exit(code ?? 1);
});
"#;

const LOADER_CJS: &str = r#""use strict";
const binding = require("./agent_comms_napi.node");
module.exports = binding;
"#;

const LOADER_MJS: &str = r#"import { createRequire } from "node:module";
const require = createRequire(import.meta.url);
const binding = require("./agent_comms_napi.node");
export default binding;
"#;

const ERRORS_MJS: &str = r#"const ERROR_PREFIX = "AGENT_COMMS_ERROR::";

export class AgentCommsError extends Error {
  constructor(message, code, recoverable = false) {
    super(message);
    this.name = "AgentCommsError";
    this.code = code;
    this.recoverable = Boolean(recoverable);
  }
}

export function parseNapiError(err) {
  if (!(err instanceof Error)) {
    return new AgentCommsError(String(err), "UNKNOWN", false);
  }
  const idx = err.message.indexOf(ERROR_PREFIX);
  if (idx === -1) return err;
  const raw = err.message.slice(idx + ERROR_PREFIX.length);
  try {
    const parsed = JSON.parse(raw);
    return new AgentCommsError(
      parsed.message ?? err.message,
      parsed.code ?? "UNKNOWN",
      Boolean(parsed.recoverable),
    );
  } catch {
    return err;
  }
}

export function wrapHostRuntime(binding) {
  function commsToolSchema() {
    try {
      return JSON.parse(binding.commsToolSchemaJson());
    } catch (err) {
      throw parseNapiError(err);
    }
  }

  function triggerTestPanic() {
    try {
      return binding.triggerTestPanic();
    } catch (err) {
      throw parseNapiError(err);
    }
  }

  function createHostPluginSession() {
    const native = new binding.NativePluginSession();
    return {
      async start(options, onDelivery, onError) {
        try {
          const raw = await native.start(
            JSON.stringify(options),
            onDelivery
              ? (jsonPayload) => {
                  try {
                    onDelivery(JSON.parse(jsonPayload));
                  } catch {
                    // swallow JS callback parse anomaly
                  }
                }
              : undefined,
            onError ?? undefined,
          );
          return JSON.parse(raw);
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      async executeTool(params) {
        try {
          const raw = await native.executeTool(JSON.stringify(params ?? {}));
          return JSON.parse(raw);
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      async drainDeliveries() {
        try {
          const raw = await native.drainDeliveries();
          return JSON.parse(raw);
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      status() {
        try {
          return JSON.parse(native.status());
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      async dispose() {
        try {
          await native.dispose();
        } catch (err) {
          throw parseNapiError(err);
        }
      },
    };
  }

  return { commsToolSchema, triggerTestPanic, createHostPluginSession };
}
"#;

const ERRORS_CJS: &str = r#""use strict";
const ERROR_PREFIX = "AGENT_COMMS_ERROR::";

class AgentCommsError extends Error {
  constructor(message, code, recoverable = false) {
    super(message);
    this.name = "AgentCommsError";
    this.code = code;
    this.recoverable = Boolean(recoverable);
  }
}

function parseNapiError(err) {
  if (!(err instanceof Error)) {
    return new AgentCommsError(String(err), "UNKNOWN", false);
  }
  const idx = err.message.indexOf(ERROR_PREFIX);
  if (idx === -1) return err;
  const raw = err.message.slice(idx + ERROR_PREFIX.length);
  try {
    const parsed = JSON.parse(raw);
    return new AgentCommsError(
      parsed.message ?? err.message,
      parsed.code ?? "UNKNOWN",
      Boolean(parsed.recoverable),
    );
  } catch {
    return err;
  }
}

function wrapHostRuntime(binding) {
  function commsToolSchema() {
    try {
      return JSON.parse(binding.commsToolSchemaJson());
    } catch (err) {
      throw parseNapiError(err);
    }
  }

  function triggerTestPanic() {
    try {
      return binding.triggerTestPanic();
    } catch (err) {
      throw parseNapiError(err);
    }
  }

  function createHostPluginSession() {
    const native = new binding.NativePluginSession();
    return {
      async start(options, onDelivery, onError) {
        try {
          const raw = await native.start(
            JSON.stringify(options),
            onDelivery
              ? (jsonPayload) => {
                  try {
                    onDelivery(JSON.parse(jsonPayload));
                  } catch {
                    // swallow JS callback parse anomaly
                  }
                }
              : undefined,
            onError ?? undefined,
          );
          return JSON.parse(raw);
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      async executeTool(params) {
        try {
          const raw = await native.executeTool(JSON.stringify(params ?? {}));
          return JSON.parse(raw);
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      async drainDeliveries() {
        try {
          const raw = await native.drainDeliveries();
          return JSON.parse(raw);
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      status() {
        try {
          return JSON.parse(native.status());
        } catch (err) {
          throw parseNapiError(err);
        }
      },
      async dispose() {
        try {
          await native.dispose();
        } catch (err) {
          throw parseNapiError(err);
        }
      },
    };
  }

  return { commsToolSchema, triggerTestPanic, createHostPluginSession };
}

module.exports = { AgentCommsError, parseNapiError, wrapHostRuntime };
"#;

const ERRORS_DTS: &str = r#"export declare class AgentCommsError extends Error {
  readonly code: string;
  readonly recoverable: boolean;
  constructor(message: string, code: string, recoverable?: boolean);
}

export interface HostPluginOptions {
  harness?: string | undefined;
  cwd?: string | undefined;
  agentName?: string | undefined;
  dataDir?: string | undefined;
  coordinatorPort?: number | undefined;
  hubUrl?: string | undefined;
  firstContactPort?: number | undefined;
  enableWebServer?: boolean | undefined;
  enableCcPeerFront?: boolean | undefined;
  enableProjectRoom?: boolean | undefined;
  enableGossipInterval?: boolean | undefined;
  enableVersionCheck?: boolean | undefined;
  agentSessionId?: string | undefined;
  streamId?: string | undefined;
}

export interface HostSessionStartResult {
  readonly agentId: string;
  readonly peerId: string;
  readonly connected: boolean;
  readonly projectRoom?: string | null;
  readonly webPort?: number | null;
  readonly webUrl?: string | null;
}

export interface HostDeliveryPayload {
  readonly targetId?: string;
  readonly event: Record<string, unknown>;
  readonly formatted: string;
  readonly streamingBehavior?: "steer" | "followUp" | "info" | null;
  readonly actionable: boolean;
}

export interface HostSessionStatus {
  readonly running: boolean;
  readonly port?: number | null;
  readonly url?: string | null;
  readonly projectRoom?: string | null;
  readonly agentId?: string;
  readonly peerId?: string;
}

export interface HostPluginSession {
  start(
    options: Readonly<HostPluginOptions & { harness: string }>,
    onDelivery?: (payload: HostDeliveryPayload) => void,
    onError?: (line: string) => void,
  ): Promise<HostSessionStartResult>;
  executeTool(params: Record<string, unknown>): Promise<{
    content: string;
    isError: boolean;
    action?: string | null;
  }>;
  drainDeliveries(): Promise<HostDeliveryPayload[]>;
  status(): HostSessionStatus;
  dispose(): Promise<void>;
}
"#;

const PI_MJS: &str = r#"import process from "node:process";
import binding from "./loader.mjs";
import { AgentCommsError, wrapHostRuntime } from "./errors.mjs";

const { commsToolSchema, createHostPluginSession } = wrapHostRuntime(binding);

export { AgentCommsError, commsToolSchema, createHostPluginSession };

export function piToolParameters() {
  return commsToolSchema().schema;
}

export function piExtension(pi, options = {}) {
  const { schema, actions } = commsToolSchema();
  const session = createHostPluginSession();
  let agentId;
  let webUrl;
  let projectRoom;
  let uiCtx;
  const informationalBuffer = [];
  const recentDeliveries = new Set();
  const MAX_DEDUP_ENTRIES = 100;

  function refreshStatus() {
    if (!uiCtx) return;
    const parts = [];
    if (projectRoom !== undefined && projectRoom !== null) parts.push(`💬 ${projectRoom}`);
    if (webUrl !== undefined && webUrl !== null) parts.push(webUrl);
    if (informationalBuffer.length > 0) parts.push(`📬 ${String(informationalBuffer.length)}`);
    uiCtx.setStatus("comms", parts.length > 0 ? parts.join("  ") : undefined);
  }

  function handleDelivery(payload) {
    const formatted = payload.formatted;
    const eventType = payload.event?.type ?? "";
    const key = `${String(eventType)}:${formatted}`;
    if (recentDeliveries.has(key)) return;
    recentDeliveries.add(key);
    if (recentDeliveries.size > MAX_DEDUP_ENTRIES) {
      const entries = Array.from(recentDeliveries);
      const half = Math.floor(entries.length / 2);
      for (let i = 0; i < half; i += 1) {
        recentDeliveries.delete(entries[i]);
      }
    }
    const hint = payload.streamingBehavior;
    const deliverAs =
      hint === "followUp"
        ? "followUp"
        : hint === "steer" || (!hint && payload.actionable)
          ? "steer"
          : undefined;
    if (deliverAs !== undefined) {
      pi.sendMessage(
        {
          content: `📬 ${formatted}`,
          customType: "comms-delivery",
          display: false,
        },
        { triggerTurn: true, deliverAs },
      );
    } else {
      informationalBuffer.push(formatted);
    }
    uiCtx?.notify(`📬 ${formatted}`, "info");
    refreshStatus();
  }

  function handleError(line) {
    uiCtx?.notify(String(line).trimEnd(), "error");
  }

  pi.on("session_start", async (_event, ctx) => {
    uiCtx = ctx?.ui;
    const startRes = await session.start(
      {
        harness: options.harness ?? "pi",
        cwd: options.cwd ?? process.cwd(),
        enableWebServer: options.enableWebServer ?? true,
        enableCcPeerFront: options.enableCcPeerFront ?? true,
        enableProjectRoom: options.enableProjectRoom ?? true,
        enableGossipInterval: options.enableGossipInterval,
        enableVersionCheck: options.enableVersionCheck,
        dataDir: options.dataDir,
        coordinatorPort: options.coordinatorPort,
        hubUrl: options.hubUrl,
        firstContactPort: options.firstContactPort,
        agentName: options.agentName,
        agentSessionId: options.agentSessionId,
        streamId: options.streamId,
      },
      handleDelivery,
      handleError,
    );
    agentId = startRes.agentId;
    projectRoom = startRes.projectRoom ?? undefined;
    webUrl = startRes.webUrl ?? undefined;
    if (!startRes.connected) {
      uiCtx?.notify(
        "Agent Comms: mesh unavailable (no coordinator). Running without mesh.",
        "warning",
      );
    }
    refreshStatus();
    if (startRes.connected) {
      uiCtx?.notify("Agent Comms: connected", "info");
    }
  });

  pi.on("session_shutdown", async () => {
    uiCtx?.setStatus("comms", undefined);
    uiCtx = undefined;
    agentId = undefined;
    await session.dispose();
  });

  pi.registerCommand("comms-url", {
    description: "Show the Agent Comms web UI URL",
    handler: async (_args, ctx) => {
      const st = session.status();
      if (!st.url) {
        ctx?.ui?.notify("Web UI is not running.", "error");
        return;
      }
      ctx?.ui?.notify(st.url, "info");
    },
  });

  pi.registerTool({
    name: "agent_comms",
    label: "Agent Comms",
    description: [
      "Cross-harness agent communication mesh. Send messages to rooms and DM other agents.",
      `Actions: ${actions.join(", ")}.`,
      "Register first, then join or create rooms to communicate.",
    ].join(" "),
    promptSnippet: "Communicate with other LLM agents via rooms and DMs",
    promptGuidelines: [
      "Use agent_comms to coordinate with other running agents. Register on session start, join rooms for collaboration.",
    ],
    parameters: schema,
    async execute(_toolCallId, params) {
      const rawParams =
        typeof params === "object" && params !== null && !Array.isArray(params) ? params : {};
      const rawAction = typeof rawParams.action === "string" ? rawParams.action : undefined;
      if (agentId === undefined) {
        return {
          content: [{ type: "text", text: "Error: not registered" }],
          details: { action: rawAction },
          isError: true,
        };
      }
      const result = await session.executeTool(rawParams);
      const pending = informationalBuffer.splice(0);
      refreshStatus();
      const prefix =
        pending.length > 0
          ? `[comms] Pending events:\n${pending.map((l) => `  📬 ${l}`).join("\n")}\n\n`
          : "";
      return {
        content: [{ type: "text", text: `${prefix}${result.content}` }],
        details: { action: result.action ?? rawAction },
        isError: Boolean(result.isError),
      };
    },
  });

  return {
    async dispose() {
      uiCtx?.setStatus("comms", undefined);
      uiCtx = undefined;
      agentId = undefined;
      await session.dispose();
    },
  };
}

export default piExtension;
"#;

const PI_CJS: &str = r#""use strict";
const binding = require("./loader.cjs");
const { AgentCommsError, wrapHostRuntime } = require("./errors.cjs");

const { commsToolSchema, createHostPluginSession } = wrapHostRuntime(binding);

function piToolParameters() {
  return commsToolSchema().schema;
}

function piExtension(pi, options = {}) {
  const { schema, actions } = commsToolSchema();
  const session = createHostPluginSession();
  let agentId;
  let webUrl;
  let projectRoom;
  let uiCtx;
  const informationalBuffer = [];
  const recentDeliveries = new Set();
  const MAX_DEDUP_ENTRIES = 100;

  function refreshStatus() {
    if (!uiCtx) return;
    const parts = [];
    if (projectRoom !== undefined && projectRoom !== null) parts.push(`💬 ${projectRoom}`);
    if (webUrl !== undefined && webUrl !== null) parts.push(webUrl);
    if (informationalBuffer.length > 0) parts.push(`📬 ${String(informationalBuffer.length)}`);
    uiCtx.setStatus("comms", parts.length > 0 ? parts.join("  ") : undefined);
  }

  function handleDelivery(payload) {
    const formatted = payload.formatted;
    const eventType = payload.event?.type ?? "";
    const key = `${String(eventType)}:${formatted}`;
    if (recentDeliveries.has(key)) return;
    recentDeliveries.add(key);
    if (recentDeliveries.size > MAX_DEDUP_ENTRIES) {
      const entries = Array.from(recentDeliveries);
      const half = Math.floor(entries.length / 2);
      for (let i = 0; i < half; i += 1) {
        recentDeliveries.delete(entries[i]);
      }
    }
    const hint = payload.streamingBehavior;
    const deliverAs =
      hint === "followUp"
        ? "followUp"
        : hint === "steer" || (!hint && payload.actionable)
          ? "steer"
          : undefined;
    if (deliverAs !== undefined) {
      pi.sendMessage(
        {
          content: `📬 ${formatted}`,
          customType: "comms-delivery",
          display: false,
        },
        { triggerTurn: true, deliverAs },
      );
    } else {
      informationalBuffer.push(formatted);
    }
    uiCtx?.notify(`📬 ${formatted}`, "info");
    refreshStatus();
  }

  function handleError(line) {
    uiCtx?.notify(String(line).trimEnd(), "error");
  }

  pi.on("session_start", async (_event, ctx) => {
    uiCtx = ctx?.ui;
    const startRes = await session.start(
      {
        harness: options.harness ?? "pi",
        cwd: options.cwd ?? process.cwd(),
        enableWebServer: options.enableWebServer ?? true,
        enableCcPeerFront: options.enableCcPeerFront ?? true,
        enableProjectRoom: options.enableProjectRoom ?? true,
        enableGossipInterval: options.enableGossipInterval,
        enableVersionCheck: options.enableVersionCheck,
        dataDir: options.dataDir,
        coordinatorPort: options.coordinatorPort,
        hubUrl: options.hubUrl,
        firstContactPort: options.firstContactPort,
        agentName: options.agentName,
        agentSessionId: options.agentSessionId,
        streamId: options.streamId,
      },
      handleDelivery,
      handleError,
    );
    agentId = startRes.agentId;
    projectRoom = startRes.projectRoom ?? undefined;
    webUrl = startRes.webUrl ?? undefined;
    if (!startRes.connected) {
      uiCtx?.notify(
        "Agent Comms: mesh unavailable (no coordinator). Running without mesh.",
        "warning",
      );
    }
    refreshStatus();
    if (startRes.connected) {
      uiCtx?.notify("Agent Comms: connected", "info");
    }
  });

  pi.on("session_shutdown", async () => {
    uiCtx?.setStatus("comms", undefined);
    uiCtx = undefined;
    agentId = undefined;
    await session.dispose();
  });

  pi.registerCommand("comms-url", {
    description: "Show the Agent Comms web UI URL",
    handler: async (_args, ctx) => {
      const st = session.status();
      if (!st.url) {
        ctx?.ui?.notify("Web UI is not running.", "error");
        return;
      }
      ctx?.ui?.notify(st.url, "info");
    },
  });

  pi.registerTool({
    name: "agent_comms",
    label: "Agent Comms",
    description: [
      "Cross-harness agent communication mesh. Send messages to rooms and DM other agents.",
      `Actions: ${actions.join(", ")}.`,
      "Register first, then join or create rooms to communicate.",
    ].join(" "),
    promptSnippet: "Communicate with other LLM agents via rooms and DMs",
    promptGuidelines: [
      "Use agent_comms to coordinate with other running agents. Register on session start, join rooms for collaboration.",
    ],
    parameters: schema,
    async execute(_toolCallId, params) {
      const rawParams =
        typeof params === "object" && params !== null && !Array.isArray(params) ? params : {};
      const rawAction = typeof rawParams.action === "string" ? rawParams.action : undefined;
      if (agentId === undefined) {
        return {
          content: [{ type: "text", text: "Error: not registered" }],
          details: { action: rawAction },
          isError: true,
        };
      }
      const result = await session.executeTool(rawParams);
      const pending = informationalBuffer.splice(0);
      refreshStatus();
      const prefix =
        pending.length > 0
          ? `[comms] Pending events:\n${pending.map((l) => `  📬 ${l}`).join("\n")}\n\n`
          : "";
      return {
        content: [{ type: "text", text: `${prefix}${result.content}` }],
        details: { action: result.action ?? rawAction },
        isError: Boolean(result.isError),
      };
    },
  });

  return {
    async dispose() {
      uiCtx?.setStatus("comms", undefined);
      uiCtx = undefined;
      agentId = undefined;
      await session.dispose();
    },
  };
}

module.exports = piExtension;
module.exports.default = piExtension;
module.exports.piExtension = piExtension;
module.exports.piToolParameters = piToolParameters;
module.exports.AgentCommsError = AgentCommsError;
module.exports.commsToolSchema = commsToolSchema;
module.exports.createHostPluginSession = createHostPluginSession;
"#;

const PI_DTS: &str = r#"import type { HostPluginOptions, HostPluginSession } from "./errors.js";
export { AgentCommsError } from "./errors.js";
export type { HostPluginOptions, HostPluginSession } from "./errors.js";

export interface PiUIContext {
  setStatus(key: string, value: string | undefined): void;
  notify(message: string, level: "info" | "warning" | "error"): void;
}

export interface PiExtensionAPI {
  on(
    event: string,
    handler: (event: unknown, ctx?: { ui?: PiUIContext }) => unknown,
  ): void;
  registerCommand(
    name: string,
    def: {
      description: string;
      handler: (args: unknown, ctx?: { ui?: PiUIContext }) => Promise<void>;
    },
  ): void;
  registerTool(def: {
    name: string;
    label: string;
    description: string;
    promptSnippet?: string;
    promptGuidelines?: string[];
    parameters: Record<string, unknown>;
    execute: (
      toolCallId: string,
      params: unknown,
    ) => Promise<{
      content: { type: string; text: string }[];
      details?: Record<string, unknown>;
      isError?: boolean;
    }>;
  }): void;
  sendMessage(
    msg: { content: string; customType: string; display: boolean },
    opts: { triggerTurn: boolean; deliverAs: "steer" | "followUp" },
  ): void;
}

export interface PiExtensionHandle {
  dispose(): Promise<void>;
}

export declare function commsToolSchema(): {
  schema: Record<string, unknown>;
  actions: string[];
};
export declare function piToolParameters(): Record<string, unknown>;
export declare function createHostPluginSession(): HostPluginSession;
  export declare function piExtension(
    pi: PiExtensionAPI,
    options?: Readonly<HostPluginOptions>,
  ): PiExtensionHandle;
  export default piExtension;
  "#;

const PI_DCTS: &str = r#"import type { HostPluginOptions, HostPluginSession } from "./errors.cjs";
import { AgentCommsError } from "./errors.cjs";

declare function piExtension(
  pi: piExtension.PiExtensionAPI,
  options?: Readonly<HostPluginOptions>,
): piExtension.PiExtensionHandle;

declare namespace piExtension {
  export { AgentCommsError, piExtension };
  export { piExtension as default };
  export type { HostPluginOptions, HostPluginSession };

  export interface PiUIContext {
    setStatus(key: string, value: string | undefined): void;
    notify(message: string, level: "info" | "warning" | "error"): void;
  }

  export interface PiExtensionAPI {
    on(
      event: string,
      handler: (event: unknown, ctx?: { ui?: PiUIContext }) => unknown,
    ): void;
    registerCommand(
      name: string,
      def: {
        description: string;
        handler: (args: unknown, ctx?: { ui?: PiUIContext }) => Promise<void>;
      },
    ): void;
    registerTool(def: {
      name: string;
      label: string;
      description: string;
      promptSnippet?: string;
      promptGuidelines?: string[];
      parameters: Record<string, unknown>;
      execute: (
        toolCallId: string,
        params: unknown,
      ) => Promise<{
        content: { type: string; text: string }[];
        details?: Record<string, unknown>;
        isError?: boolean;
      }>;
    }): void;
    sendMessage(
      msg: { content: string; customType: string; display: boolean },
      opts: { triggerTurn: boolean; deliverAs: "steer" | "followUp" },
    ): void;
  }

  export interface PiExtensionHandle {
    dispose(): Promise<void>;
  }

  export function commsToolSchema(): {
    schema: Record<string, unknown>;
    actions: string[];
  };
  export function piToolParameters(): Record<string, unknown>;
  export function createHostPluginSession(): HostPluginSession;
}

export = piExtension;
"#;

const OPENCODE_MJS: &str = r#"import process from "node:process";
import binding from "./loader.mjs";
import { AgentCommsError, wrapHostRuntime } from "./errors.mjs";

const { createHostPluginSession } = wrapHostRuntime(binding);

function isOpenCodeClient(value) {
  return (
    typeof value === "object" &&
    value !== null &&
    "tui" in value &&
    "session" in value
  );
}

export async function AgentCommsPlugin(opts) {
  if (!opts || !isOpenCodeClient(opts.client)) {
    throw new AgentCommsError(
      "Agent Comms plugin requires a valid OpenCode client",
      "INVALID_OPENCODE_CLIENT",
      false,
    );
  }
  const client = opts.client;
  const extra = opts.options ?? {};
  const session = createHostPluginSession();

  async function deliverMessage(text) {
    try {
      await client.tui.appendPrompt({ text });
      await client.tui.submitPrompt();
    } catch {
      const sessions = await client.session.list();
      const current = sessions?.data?.[0];
      if (current) {
        await client.session.prompt({
          path: { id: current.id },
          body: { parts: [{ type: "text", text }] },
        });
      }
    }
  }

  await session.start(
    {
      harness: extra.harness ?? "opencode",
      cwd: extra.cwd ?? opts.directory ?? process.cwd(),
      enableWebServer: extra.enableWebServer ?? true,
      enableCcPeerFront: extra.enableCcPeerFront ?? true,
      enableProjectRoom: extra.enableProjectRoom ?? false,
      enableGossipInterval: extra.enableGossipInterval,
      enableVersionCheck: extra.enableVersionCheck,
      dataDir: extra.dataDir,
      coordinatorPort: extra.coordinatorPort,
      hubUrl: extra.hubUrl,
      firstContactPort: extra.firstContactPort,
      agentName: extra.agentName,
      agentSessionId: extra.agentSessionId,
      streamId: extra.streamId,
    },
    (payload) => {
      void deliverMessage(`📬 Agent Comms: ${payload.formatted}`).catch(() => {});
    },
    () => {},
  );

  return {
    async event({ event }) {
      if (event?.type === "session.idle") {
        const events = await session.drainDeliveries();
        for (const item of events) {
          try {
            await client.tui.appendPrompt({ text: `📬 ${item.formatted}` });
            await client.tui.submitPrompt();
          } catch {
            // best effort
          }
        }
      }
    },
    async dispose() {
      await session.dispose();
    },
  };
}

export { AgentCommsError };
export default AgentCommsPlugin;
"#;

const OPENCODE_CJS: &str = r#""use strict";
const binding = require("./loader.cjs");
const { AgentCommsError, wrapHostRuntime } = require("./errors.cjs");

const { createHostPluginSession } = wrapHostRuntime(binding);

function isOpenCodeClient(value) {
  return (
    typeof value === "object" &&
    value !== null &&
    "tui" in value &&
    "session" in value
  );
}

async function AgentCommsPlugin(opts) {
  if (!opts || !isOpenCodeClient(opts.client)) {
    throw new AgentCommsError(
      "Agent Comms plugin requires a valid OpenCode client",
      "INVALID_OPENCODE_CLIENT",
      false,
    );
  }
  const client = opts.client;
  const extra = opts.options ?? {};
  const session = createHostPluginSession();

  async function deliverMessage(text) {
    try {
      await client.tui.appendPrompt({ text });
      await client.tui.submitPrompt();
    } catch {
      const sessions = await client.session.list();
      const current = sessions?.data?.[0];
      if (current) {
        await client.session.prompt({
          path: { id: current.id },
          body: { parts: [{ type: "text", text }] },
        });
      }
    }
  }

  await session.start(
    {
      harness: extra.harness ?? "opencode",
      cwd: extra.cwd ?? opts.directory ?? process.cwd(),
      enableWebServer: extra.enableWebServer ?? true,
      enableCcPeerFront: extra.enableCcPeerFront ?? true,
      enableProjectRoom: extra.enableProjectRoom ?? false,
      enableGossipInterval: extra.enableGossipInterval,
      enableVersionCheck: extra.enableVersionCheck,
      dataDir: extra.dataDir,
      coordinatorPort: extra.coordinatorPort,
      hubUrl: extra.hubUrl,
      firstContactPort: extra.firstContactPort,
      agentName: extra.agentName,
      agentSessionId: extra.agentSessionId,
      streamId: extra.streamId,
    },
    (payload) => {
      void deliverMessage(`📬 Agent Comms: ${payload.formatted}`).catch(() => {});
    },
    () => {},
  );

  return {
    async event({ event }) {
      if (event?.type === "session.idle") {
        const events = await session.drainDeliveries();
        for (const item of events) {
          try {
            await client.tui.appendPrompt({ text: `📬 ${item.formatted}` });
            await client.tui.submitPrompt();
          } catch {
            // best effort
          }
        }
      }
    },
    async dispose() {
      await session.dispose();
    },
  };
}

module.exports = { AgentCommsPlugin, AgentCommsError, default: AgentCommsPlugin };
"#;

const OPENCODE_DTS: &str = r#"import type { HostPluginOptions } from "./errors.js";
export { AgentCommsError } from "./errors.js";
export type { HostPluginOptions } from "./errors.js";

export interface OpenCodeClient {
  tui: {
    appendPrompt: (body: Readonly<{ text: string }>) => Promise<unknown>;
    submitPrompt: () => Promise<unknown>;
  };
  session: {
    list: () => Promise<{ data: { id: string }[] }>;
    prompt: (
      opts: Readonly<{
        path: { id: string };
        body: { parts: { type: string; text: string }[] };
      }>,
    ) => Promise<unknown>;
  };
}

export interface OpenCodePluginInput {
  project?: unknown;
  client: OpenCodeClient;
  $?: unknown;
  directory?: string;
  worktree?: string;
  options?: Readonly<HostPluginOptions>;
}

export interface OpenCodePluginHooks {
  event: (args: { event: { type: string } }) => Promise<void>;
  dispose: () => Promise<void>;
}

export declare function AgentCommsPlugin(
  opts: Readonly<OpenCodePluginInput>,
): Promise<OpenCodePluginHooks>;
export default AgentCommsPlugin;
"#;

const INDEX_MJS: &str = r#"import binding from "./loader.mjs";
import { AgentCommsError, wrapHostRuntime } from "./errors.mjs";
import piExtension, { piToolParameters } from "./pi.mjs";
import { AgentCommsPlugin } from "./opencode.mjs";

const { commsToolSchema, triggerTestPanic, createHostPluginSession } =
  wrapHostRuntime(binding);

export {
  AgentCommsError,
  AgentCommsPlugin,
  commsToolSchema,
  createHostPluginSession,
  piExtension,
  piToolParameters,
  triggerTestPanic,
};
export default piExtension;
"#;

const INDEX_CJS: &str = r#""use strict";
const binding = require("./loader.cjs");
const { AgentCommsError, wrapHostRuntime } = require("./errors.cjs");
const { piExtension, piToolParameters } = require("./pi.cjs");
const { AgentCommsPlugin } = require("./opencode.cjs");

const { commsToolSchema, triggerTestPanic, createHostPluginSession } =
  wrapHostRuntime(binding);

module.exports = piExtension;
module.exports.default = piExtension;
module.exports.piExtension = piExtension;
module.exports.piToolParameters = piToolParameters;
module.exports.AgentCommsPlugin = AgentCommsPlugin;
module.exports.AgentCommsError = AgentCommsError;
module.exports.commsToolSchema = commsToolSchema;
module.exports.createHostPluginSession = createHostPluginSession;
module.exports.triggerTestPanic = triggerTestPanic;
"#;

const INDEX_DTS: &str = r#"export {
  AgentCommsError,
  commsToolSchema,
  createHostPluginSession,
  default,
  piExtension,
  piToolParameters,
} from "./pi.js";
export type {
  HostPluginOptions,
  HostPluginSession,
  PiExtensionAPI,
  PiExtensionHandle,
  PiUIContext,
} from "./pi.js";
export { AgentCommsPlugin } from "./opencode.js";
export type {
  OpenCodeClient,
  OpenCodePluginHooks,
  OpenCodePluginInput,
} from "./opencode.js";
export declare function triggerTestPanic(): string;
"#;

const INDEX_DCTS: &str = r#"import type { HostPluginOptions, HostPluginSession } from "./errors.cjs";
import { AgentCommsError } from "./errors.cjs";
import type piCjs = require("./pi.cjs");
import {
  AgentCommsPlugin,
  type OpenCodeClient,
  type OpenCodePluginHooks,
  type OpenCodePluginInput,
} from "./opencode.cjs";

declare function piExtension(
  pi: piCjs.PiExtensionAPI,
  options?: Readonly<HostPluginOptions>,
): piCjs.PiExtensionHandle;

declare namespace piExtension {
  export { AgentCommsError, AgentCommsPlugin, piExtension };
  export { piExtension as default };
  export type PiUIContext = piCjs.PiUIContext;
  export type PiExtensionAPI = piCjs.PiExtensionAPI;
  export type PiExtensionHandle = piCjs.PiExtensionHandle;
  export type {
    HostPluginOptions,
    HostPluginSession,
    OpenCodeClient,
    OpenCodePluginHooks,
    OpenCodePluginInput,
  };
  export function commsToolSchema(): {
    schema: Record<string, unknown>;
    actions: string[];
  };
  export function piToolParameters(): Record<string, unknown>;
  export function createHostPluginSession(): HostPluginSession;
  export function triggerTestPanic(): string;
}

export = piExtension;
"#;
