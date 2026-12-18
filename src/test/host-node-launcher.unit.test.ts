/**
 * Unit tests for `host-node.mjs`: routes `setup`, `status`, `remove`, and `account export|import`
 * to the platform binary under `bin/<platform>/`, routes remaining commands to `dist/cli.js`,
 * propagates exit codes, and fails cleanly when the native binary is missing.
 */

import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { scratchDirectory } from "./scratch-directory.helper.js";

const REPO_HOST_NODE = fileURLToPath(
  new URL("../../host-node.mjs", import.meta.url),
);

function stageFakeTree(): { root: string; hostNode: string } {
  const root = scratchDirectory("agent-comms-host-node-");
  const hostNode = path.join(root, "host-node.mjs");
  fs.copyFileSync(REPO_HOST_NODE, hostNode);
  fs.mkdirSync(path.join(root, "dist"), { recursive: true });
  fs.writeFileSync(
    path.join(root, "dist", "cli.js"),
    [
      "const code = process.argv.includes('--exit-7') ? 7 : 0;",
      "console.log(JSON.stringify({ routedTo: 'dist', args: process.argv.slice(2) }));",
      "process.exit(code);",
      "",
    ].join("\n"),
  );
  return { root, hostNode };
}

describe("host-node.mjs launcher", () => {
  it("routes status and remove through the real native binary", () => {
    const home = scratchDirectory("agent-comms-host-home-");
    const status = spawnSync(process.execPath, [REPO_HOST_NODE, "status"], {
      encoding: "utf-8",
      env: { ...process.env, HOME: home, USERPROFILE: home },
    });
    expect(status.status).toBe(0);
    expect(status.stdout).toContain("Agent Comms status");

    const remove = spawnSync(process.execPath, [REPO_HOST_NODE, "remove"], {
      encoding: "utf-8",
      env: { ...process.env, HOME: home, USERPROFILE: home },
    });
    expect(remove.status).toBe(0);
    expect(remove.stdout).toContain("Agent Comms removal");
  });

  it("propagates exit 1 when native setup finds no harnesses", () => {
    const home = scratchDirectory("agent-comms-host-none-");
    const emptyBin = scratchDirectory("agent-comms-host-emptybin-");
    const res = spawnSync(process.execPath, [REPO_HOST_NODE, "setup"], {
      encoding: "utf-8",
      env: {
        ...process.env,
        HOME: home,
        USERPROFILE: home,
        PATH: emptyBin,
      },
    });
    expect(res.status).toBe(1);
    expect(res.stdout).toContain("No supported harnesses found");
  });

  it("routes non-native commands and piped default to dist/cli.js with exit codes preserved", () => {
    const { hostNode } = stageFakeTree();
    for (const args of [
      [],
      ["bridge", "mcp"],
      ["chat", "--name", "alice"],
      ["send", "general", "hi"],
      ["dm", "bob", "hi"],
      ["rooms"],
      ["agents"],
      ["read", "general"],
      ["account", "invite"],
      ["account", "join"],
      ["account"],
      ["pairing", "rotate"],
      ["unknown"],
    ]) {
      const res = spawnSync(process.execPath, [hostNode, ...args], {
        encoding: "utf-8",
        input: "",
      });
      expect(res.status, `args=${JSON.stringify(args)}: ${res.stderr}`).toBe(0);
      expect(JSON.parse(res.stdout)).toEqual({ routedTo: "dist", args });
    }

    const expectedExitCode = 7;
    const exitSeven = spawnSync(
      process.execPath,
      [hostNode, "bridge", "mcp", "--exit-7"],
      { encoding: "utf-8" },
    );
    expect(exitSeven.status).toBe(expectedExitCode);
  });

  it("fails clearly when the native binary for this platform is missing", () => {
    const { hostNode } = stageFakeTree();
    const res = spawnSync(process.execPath, [hostNode, "status"], {
      encoding: "utf-8",
    });
    expect(res.status).toBe(1);
    expect(res.stderr).toContain("Missing native agent-comms binary");
  });
});
