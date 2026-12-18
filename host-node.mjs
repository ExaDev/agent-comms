#!/usr/bin/env node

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

const PKG_DIR = dirname(fileURLToPath(import.meta.url));
const PLATFORM = `${process.platform}-${process.arch}`;
const BINARY_NAME =
  process.platform === "win32" ? "agent-comms.exe" : "agent-comms";

const rawArgs = process.argv.slice(2);
const stdinIsTerminal = process.stdin.isTTY;

function resolveCommand() {
  const [command, subcommand] = rawArgs;
  const usesNative =
    rawArgs.length === 0
      ? stdinIsTerminal
      : command === "setup" ||
        command === "status" ||
        command === "remove" ||
        (command === "account" &&
          (subcommand === "export" || subcommand === "import"));

  if (usesNative) {
    if (!SUPPORTED_PLATFORMS.has(PLATFORM)) {
      console.error(
        `Unsupported platform ${PLATFORM} for native agent-comms binary.`,
      );
      process.exit(1);
    }
    const binaryPath = join(PKG_DIR, "bin", PLATFORM, BINARY_NAME);
    if (!existsSync(binaryPath)) {
      console.error(
        `Missing native agent-comms binary at ${binaryPath}. Run "pnpm run build:bin" or reinstall agent-comms.`,
      );
      process.exit(1);
    }
    return {
      executable: binaryPath,
      execArgs: rawArgs,
      env: {
        AGENT_COMMS_PACKAGE_DIR: PKG_DIR,
        ...process.env,
      },
    };
  }

  return {
    executable: process.execPath,
    execArgs: [join(PKG_DIR, "dist", "cli.js"), ...rawArgs],
    env: process.env,
  };
}

const { executable, execArgs, env } = resolveCommand();

const child = spawn(executable, execArgs, {
  stdio: "inherit",
  env,
});

const forwardSigint = () => {
  if (!child.killed) {
    child.kill("SIGINT");
  }
};

const forwardSigterm = () => {
  if (!child.killed) {
    child.kill("SIGTERM");
  }
};

process.on("SIGINT", forwardSigint);
process.on("SIGTERM", forwardSigterm);

child.on("error", (err) => {
  process.off("SIGINT", forwardSigint);
  process.off("SIGTERM", forwardSigterm);
  console.error(`Failed to launch ${executable}: ${err.message}`);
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
