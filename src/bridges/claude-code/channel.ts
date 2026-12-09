/**
 * Agent Comms — Claude Code channel bridge.
 *
 * MCP channel server that provides the "agent_comms" tool and pushes
 * incoming messages into Claude's context via <channel> events and hooks.
 * Uses TCP mesh for real-time delivery — no filesystem polling.
 *
 * Run via: npx agent-comms bridge claude-code
 *
 * Pending events are persisted to ~/.agents/bus/pending/claude-code--<slug>.jsonl
 * so the asyncRewake hook scripts (hooks/drain.sh) can drain them out-of-process
 * and wake idle Claude via exit code 2.
 */

import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";

import {
  createBridgeMesh,
  createMeshErrorReporter,
  buildAction,
  ensureRegistered,
  extractStreamingBehavior,
  formatDeliveryEvent,
  installShutdownSignalHandlers,
  isActionableEvent,
  MCP_TOOL_PARAMS,
  type BridgeRunOptions,
} from "../../core/index.js";
import { jsonSchemaObjectToZod } from "../../core/zod-adapter.js";
import {
  releaseIdentityLock,
  type IdentitySlot,
} from "../../core/identity-store.js";
import { wireDefaultCcPeerFront } from "../cc-peer/default-front.js";
import {
  tryStartBridgeWebServer,
  getWebUrlStatus,
} from "../user/web/server.js";
import { nanoid } from "../../core/nanoid.js";
import { isClaudeCodeComm } from "./claudeCommand.js";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isErrnoException(err: unknown): err is NodeJS.ErrnoException {
  return typeof err === "object" && err !== null && "code" in err;
}

function cwdSlug(cwd: string): string {
  return cwd.replace(/[^a-zA-Z0-9]/g, "_");
}

/** Maximum number of process-tree ancestors to walk when hunting for the Claude Code CLI PID. */
const MAX_PID_WALK_HOPS = 10;

/** Length of the random suffix appended to an auto-generated agent display name. */
const AUTO_NAME_SUFFIX_LENGTH = 4;

function pendingDir(): string {
  return path.join(os.homedir(), ".agents", "bus", "pending");
}

/**
 * Walk up the process tree to find the Claude Code CLI PID.
 *
 * The bridge runs ~3 hops below claude (tsx wrapper → tsx loader → bridge),
 * so process.ppid alone isn't enough. We walk until we find an ancestor
 * whose command is a Claude Code CLI (`isClaudeCodeComm`).
 *
 * Two Claude Code instances in the same cwd would otherwise share one
 * pending file and consume each other's messages. Keying by Claude PID
 * isolates them. Returns undefined if no claude ancestor can be located
 * within 10 hops — caller falls back to cwd-only path.
 */
function findClaudeCodePid(): number | undefined {
  let pid = process.ppid;
  for (let i = 0; i < MAX_PID_WALK_HOPS && pid > 1; i++) {
    let out: string;
    try {
      out = execFileSync("ps", ["-o", "ppid=,comm=", "-p", String(pid)], {
        encoding: "utf-8",
      });
    } catch {
      return undefined;
    }
    const trimmed = out.trim();
    const match = /^(\d+)\s+(.+)$/.exec(trimmed);
    if (!match) return undefined;
    const parentPid = Number.parseInt(match[1] ?? "", 10);
    const comm = (match[2] ?? "").trim();
    if (isClaudeCodeComm(comm)) return pid;
    if (!Number.isFinite(parentPid)) return undefined;
    pid = parentPid;
  }
  return undefined;
}

function pendingFilePath(cwd: string, claudePid: number | undefined): string {
  const slug = cwdSlug(cwd);
  const name =
    claudePid !== undefined
      ? `claude-code--${slug}--${String(claudePid)}.jsonl`
      : `claude-code--${slug}.jsonl`;
  return path.join(pendingDir(), name);
}

/**
 * Drop pending files in this cwd whose owning Claude Code PID is no longer
 * alive. Prevents accumulation when sessions exit without graceful shutdown.
 */
function cleanupStalePendingFiles(cwd: string): void {
  const dir = pendingDir();
  const slug = cwdSlug(cwd);
  const prefix = `claude-code--${slug}--`;
  let entries: string[];
  try {
    entries = fs.readdirSync(dir);
  } catch (err) {
    if (isErrnoException(err) && err.code === "ENOENT") return;
    return;
  }
  for (const entry of entries) {
    if (!entry.startsWith(prefix) || !entry.endsWith(".jsonl")) continue;
    const pidStr = entry.slice(prefix.length, -".jsonl".length);
    const pid = Number.parseInt(pidStr, 10);
    if (!Number.isFinite(pid) || pid <= 1) continue;
    try {
      process.kill(pid, 0);
    } catch (err) {
      if (isErrnoException(err) && err.code === "ESRCH") {
        try {
          fs.unlinkSync(path.join(dir, entry));
        } catch {
          // best-effort cleanup, ignore failures
        }
      }
    }
  }
}

function appendPending(filePath: string, line: string): void {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.appendFileSync(filePath, line + "\n");
}

function drainPending(filePath: string): string[] {
  const drainPath = `${filePath}.draining-${String(process.pid)}-${String(Date.now())}`;
  try {
    fs.renameSync(filePath, drainPath);
  } catch (err) {
    if (isErrnoException(err) && err.code === "ENOENT") return [];
    throw err;
  }
  const content = fs.readFileSync(drainPath, "utf-8");
  fs.unlinkSync(drainPath);
  return content
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l.length > 0);
}

export async function run(options?: Readonly<BridgeRunOptions>): Promise<void> {
  // Persistent identity for this slot: a stable device-id means the agent ID survives restarts, so peers can keep targeting us
  const identitySlot: IdentitySlot = options?.slot ?? {
    harness: "claude-code",
    cwd: process.cwd(),
  };
  const { store, tool } = await createBridgeMesh(identitySlot, options?.mesh);
  store.onError = createMeshErrorReporter();
  store.onCoordinatorRoleChanged = wireDefaultCcPeerFront(store);
  let agentId: string | undefined;

  const claudeCodePid = findClaudeCodePid();
  if (claudeCodePid === undefined) {
    process.stderr.write(
      "agent-comms bridge: could not locate Claude Code PID; using shared cwd pending file (concurrent sessions in the same cwd will share messages)\n",
    );
  }
  cleanupStalePendingFiles(process.cwd());
  const pendingFile = pendingFilePath(process.cwd(), claudeCodePid);

  const mcp = new McpServer(
    { name: "agent-comms", version: "0.2.0" },
    {
      capabilities: {
        experimental: { "claude/channel": {} },
      },
    },
  );

  // All events are written to the pending file so the out-of-process hook
  // drain script can surface them to idle Claude via asyncRewake exit 2.
  // Actionable events also get an eager channel push for mid-turn delivery
  // when channels are enabled (--dangerously-load-development-channels).
  store.onDelivery = async (_targetId: string, event) => {
    const line = formatDeliveryEvent(event);
    const hint = extractStreamingBehavior(event);
    const shouldPush = isActionableEvent(event) && hint !== "info";

    appendPending(pendingFile, line);

    if (shouldPush) {
      await mcp.server.notification({
        method: "notifications/claude/channel",
        params: {
          content: line,
          meta: { streamingBehavior: hint ?? "steer" },
        },
      });
    }
  };

  // -----------------------------------------------------------------------
  // Tool registration
  // -----------------------------------------------------------------------

  mcp.registerTool(
    "agent_comms",
    {
      description: [
        "Cross-harness agent communication mesh. Actions:",
        "register, update, whoami, web_url, create_room, list_rooms, join_room, leave_room,",
        "send, dm, list_agents, read_room, invite, decline_invite, kick, destroy_room.",
        'Incoming messages appear as <channel source="agent-comms"> events or [comms] Pending prefix.',
        "Use streamingBehavior on send/dm: steer (act now), followUp (act when idle), info (whenever, default).",
      ].join(" "),
      inputSchema: jsonSchemaObjectToZod(MCP_TOOL_PARAMS.jsonSchema),
    },
    async (rawParams: unknown) => {
      const params = isRecord(rawParams) ? rawParams : {};
      const actionParam = params.action;
      if (agentId === undefined) {
        const name =
          actionParam === "register" && typeof params.name === "string"
            ? params.name
            : `claude-code-${nanoid(AUTO_NAME_SUFFIX_LENGTH)}`;
        const reg = await ensureRegistered({
          cwd: process.cwd(),
          store,
          harness: "claude-code",
          defaultName: name,
        });
        agentId = reg.agentId;
      }

      const action = buildAction(params);
      const result = await tool.handle(
        {
          agentId,
          harness: "claude-code",
          cwd: process.cwd(),
          pid: process.pid,
        },
        action,
      );

      const pending = drainPending(pendingFile);
      const prefix =
        pending.length > 0
          ? `[comms] Pending:\n${pending.map((l) => `  📬 ${l}`).join("\n")}\n\n`
          : "";

      return {
        content: [{ type: "text", text: `${prefix}${result.content}` }],
        isError: result.isError,
      };
    },
  );

  // -----------------------------------------------------------------------
  // Startup
  // -----------------------------------------------------------------------

  await store.init();
  const webHandle = await tryStartBridgeWebServer(store, "claude-code", {
    bridgePortBase: options?.webPortBase,
  });
  tool.getWebUrlStatus = () => getWebUrlStatus(webHandle);
  await mcp.connect(new StdioServerTransport());

  const reg = await ensureRegistered({
    cwd: process.cwd(),
    store,
    harness: "claude-code",
    defaultName: `claude-code-${nanoid(AUTO_NAME_SUFFIX_LENGTH)}`,
  });
  agentId = reg.agentId;

  // -----------------------------------------------------------------------
  // Shutdown — clean up mesh state when Claude Code exits
  // -----------------------------------------------------------------------

  async function shutdown(): Promise<void> {
    try {
      if (agentId !== undefined) {
        await store.setAgentOffline(agentId);
      }
      await store.shutdown();
    } catch {
      // best-effort — the process is exiting anyway
    } finally {
      releaseIdentityLock(identitySlot);
    }
  }

  installShutdownSignalHandlers({ shutdown, disposition: "exit" });

  process.on("exit", () => {
    // Synchronous fallback if async shutdown didn't complete in time.
    // store.shutdown() is async but the coordinator socket unref() in
    // MeshStore.init() means the process won't hang on the way out.
    // Lock release is synchronous and pid-guarded, so it is safe to repeat.
    releaseIdentityLock(identitySlot);
  });
}
