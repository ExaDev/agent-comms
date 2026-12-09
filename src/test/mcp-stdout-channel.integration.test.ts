/**
 * stdout is the MCP channel (agent-comms#348): with stdin piped, the bridge must write nothing to it that is not a JSON-RPC message, or a strictly framed client rejects the stream. Diagnostics, including the web UI banner, belong on stderr.
 */

import { afterEach, expect, it } from "vitest";
import * as child_process from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import * as readline from "node:readline";
import { fileURLToPath } from "node:url";
import { z } from "zod";
import { MCP_LATEST_PROTOCOL_VERSION } from "../bridges/mcp/stdio.js";
import { getOwnPackageVersion } from "../core/package-version.js";
import {
  freeLocalPort,
  TeardownStack,
  testBridgePortBase,
  unreachableHubUrl,
} from "./hub-helpers.js";
import { scratchDirectory } from "./scratch-directory.helper.js";

const cleanups = new TeardownStack();

afterEach(async () => {
  await cleanups.run();
});

const RUNNER = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "bridge-stdout.runner.ts",
);

/** The entry points the runner can start; each can put a banner on stdout if it is mishandled. */
type Entry = "mcp" | "codex" | "claude-code" | "bare-command";

const INITIALIZE_ID = 1;
const TOOLS_LIST_ID = 2;

/** Startup includes a real store init and web server start in a fresh process, so the wait is generous; the test's own timeout is the backstop. */
const RESPONSE_TIMEOUT_MS = 25_000;

const initializeResponseSchema = z.object({
  jsonrpc: z.literal("2.0"),
  id: z.literal(INITIALIZE_ID),
  result: z.object({
    protocolVersion: z.string(),
    serverInfo: z.object({
      name: z.string(),
      version: z.string(),
    }),
    capabilities: z.object({
      experimental: z.record(z.string(), z.unknown()).optional(),
    }),
  }),
});

const toolsListResponseSchema = z.object({
  jsonrpc: z.literal("2.0"),
  id: z.literal(TOOLS_LIST_ID),
  result: z.object({
    tools: z.array(
      z.object({
        name: z.string(),
        inputSchema: z.record(z.string(), z.unknown()),
      }),
    ),
  }),
});

function jsonRpcLine(message: Record<string, unknown>): string {
  return `${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`;
}

function isJsonRpcMessage(value: unknown): boolean {
  return (
    typeof value === "object" &&
    value !== null &&
    "jsonrpc" in value &&
    value.jsonrpc === "2.0"
  );
}

const ENTRIES: readonly Entry[] = [
  "mcp",
  "codex",
  "claude-code",
  "bare-command",
];

it.each(ENTRIES)(
  "writes only JSON-RPC messages to stdout and puts the web UI banner on stderr (%s)",
  async (entry) => {
    const slotDir = scratchDirectory("agent-comms-mcp-test-");
    cleanups.push(async () => {
      fs.rmSync(slotDir, { recursive: true, force: true });
    });
    const child = child_process.spawn(
      process.execPath,
      [
        "--import",
        "tsx",
        RUNNER,
        JSON.stringify({
          entry,
          coordinatorPort: await freeLocalPort(),
          firstContactPort: await freeLocalPort(),
          hubUrl: await unreachableHubUrl(),
          slotDir,
          webPortBase: testBridgePortBase(),
        }),
      ],
      {
        stdio: ["pipe", "pipe", "pipe"],
        // The claude-code bridge keeps its pending-message files under the home directory, and every bridge keeps its user and machine identities there.
        env: { ...process.env, HOME: slotDir },
      },
    );
    const exited = new Promise<void>((resolve) => {
      child.once("exit", () => {
        resolve();
      });
    });
    cleanups.push(async () => {
      child.kill("SIGTERM");
      await exited;
    });

    const stdoutLines: string[] = [];
    let stderr = "";
    child.stderr.on("data", (chunk: Buffer) => {
      stderr += chunk.toString();
    });
    const responsesById = new Map<number, unknown>();
    const BANNER = "Agent Comms web UI: http://127.0.0.1:";
    let notifyStderr: () => void = () => undefined;
    child.stderr.on("data", () => {
      notifyStderr();
    });
    const bothAnsweredWithBanner = new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => {
        reject(
          new Error(
            `no JSON-RPC responses and stderr banner within the timeout; stdout=${JSON.stringify(stdoutLines)} stderr=${stderr}`,
          ),
        );
      }, RESPONSE_TIMEOUT_MS);
      // stdout and stderr are separate pipes, so the parent can see the responses before the banner written earlier: completion needs both.
      const settleIfComplete = (): void => {
        if (
          responsesById.has(INITIALIZE_ID) &&
          responsesById.has(TOOLS_LIST_ID) &&
          stderr.includes(BANNER)
        ) {
          clearTimeout(timer);
          resolve();
        }
      };
      notifyStderr = settleIfComplete;
      readline.createInterface({ input: child.stdout }).on("line", (line) => {
        stdoutLines.push(line);
        try {
          const parsed: unknown = JSON.parse(line);
          if (
            typeof parsed === "object" &&
            parsed !== null &&
            "id" in parsed &&
            typeof parsed.id === "number"
          ) {
            responsesById.set(parsed.id, parsed);
          }
        } catch {
          // A non-JSON line is recorded above and fails the assertion below; the wait then ends at the timeout or the next response.
        }
        settleIfComplete();
      });
    });

    child.stdin.write(
      jsonRpcLine({
        id: INITIALIZE_ID,
        method: "initialize",
        params: {
          protocolVersion: MCP_LATEST_PROTOCOL_VERSION,
          capabilities: {},
          clientInfo: { name: "stdout-channel-test", version: "0.0.0" },
        },
      }),
    );
    child.stdin.write(jsonRpcLine({ method: "notifications/initialized" }));
    child.stdin.write(jsonRpcLine({ id: TOOLS_LIST_ID, method: "tools/list" }));
    await bothAnsweredWithBanner;

    expect(stdoutLines.length).toBeGreaterThanOrEqual(2);
    for (const line of stdoutLines) {
      expect(isJsonRpcMessage(JSON.parse(line))).toBe(true);
    }

    const initReply = initializeResponseSchema.parse(
      responsesById.get(INITIALIZE_ID),
    );
    expect(initReply.result.protocolVersion).toBe(MCP_LATEST_PROTOCOL_VERSION);
    expect(initReply.result.serverInfo).toEqual({
      name: "agent-comms",
      version: getOwnPackageVersion(),
    });
    if (entry === "claude-code") {
      expect(initReply.result.capabilities.experimental).toEqual({
        "claude/channel": {},
      });
    }

    const listReply = toolsListResponseSchema.parse(
      responsesById.get(TOOLS_LIST_ID),
    );
    expect(listReply.result.tools[0]?.name).toBe("agent_comms");
    expect(listReply.result.tools[0]?.inputSchema.type).toBe("object");

    expect(stderr).toContain(BANNER);
  },
);
