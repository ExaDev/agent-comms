/**
 * Agent Comms — pi bridge extension.
 *
 * Provides the `agent_comms` tool and receives incoming messages
 * via TCP mesh push. Actionable events (DMs, room messages, invites)
 * wake the model via sendMessage() with a custom type; informational
 * events are buffered and drained on the next tool call.
 *
 * Install: symlink into ~/.pi/agent/extensions/ with pi.extensions
 * pointing to this file.
 */

import type {
  ExtensionAPI,
  ExtensionUIContext,
} from "@earendil-works/pi-coding-agent";
import * as path from "node:path";

import {
  createBridgeMeshSync,
  createMeshErrorReporter,
  buildAction,
  ensureProjectRoom,
  ensureRegistered,
  extractStreamingBehavior,
  formatDeliveryEvent,
  isActionableEvent,
  MCP_TOOL_PARAMS,
} from "../../core/index.js";
import { piToolParameters } from "./tool-schema.js";
import {
  releaseIdentityLock,
  type IdentitySlot,
} from "../../core/identity-store.js";
import { wireDefaultCcPeerFront } from "../cc-peer/default-front.js";
import {
  tryStartBridgeWebServer,
  getWebPort,
  getWebUrlStatus,
  type WebServerHandle,
} from "../user/web/server.js";
import { nanoid } from "../../core/nanoid.js";

export default function (pi: ExtensionAPI) {
  // Persistent identity for this slot: a stable device-id means the agent ID survives restarts, so peers can keep targeting us
  const identitySlot: IdentitySlot = { harness: "pi", cwd: process.cwd() };
  const { store, tool, attachIdentity } = createBridgeMeshSync(identitySlot);
  store.onCoordinatorRoleChanged = wireDefaultCcPeerFront(store);

  let agentId: string | undefined;
  let webHandle: WebServerHandle | undefined;
  tool.getWebUrlStatus = () => getWebUrlStatus(webHandle);
  let uiCtx: ExtensionUIContext | undefined;
  // The extension runs inside pi's own terminal UI, so mesh errors surface as pi notifications rather than raw stderr writes that would corrupt its display.
  store.onError = createMeshErrorReporter((line) => {
    uiCtx?.notify(line.trimEnd(), "error");
  });
  let projectRoom: string | undefined;
  const informationalBuffer: string[] = [];

  // LRU-style dedup for delivery events
  const recentDeliveries = new Set<string>();
  const MAX_DEDUP_ENTRIES = 100;
  const AUTO_NAME_SUFFIX_LENGTH = 4;

  function refreshStatus(): void {
    if (!uiCtx) return;
    const parts: string[] = [];
    if (projectRoom !== undefined) parts.push(`💬 ${projectRoom}`);
    if (webHandle) {
      const port = getWebPort(webHandle);
      if (port !== undefined && port !== 0)
        parts.push(`http://127.0.0.1:${String(port)}`);
    }
    if (informationalBuffer.length > 0) {
      parts.push(`📬 ${String(informationalBuffer.length)}`);
    }
    uiCtx.setStatus("comms", parts.length > 0 ? parts.join("  ") : undefined);
  }

  store.onDelivery = (_targetId: string, event) => {
    const key = `${event.type}:${formatDeliveryEvent(event)}`;
    if (recentDeliveries.has(key)) return;
    recentDeliveries.add(key);
    if (recentDeliveries.size > MAX_DEDUP_ENTRIES) {
      // Evict oldest entries (simple approach: clear half)
      const entries = Array.from(recentDeliveries);
      const half = Math.floor(entries.length / 2);
      for (let i = 0; i < half; i++) {
        const entry = entries[i];
        if (entry !== undefined) recentDeliveries.delete(entry);
      }
    }

    const line = formatDeliveryEvent(event);
    const hint = extractStreamingBehavior(event);

    // Pick deliverAs from sender hint; fall back to event-type heuristic
    const deliverAs: "steer" | "followUp" | undefined =
      hint === "followUp"
        ? "followUp"
        : hint === "steer" || (!hint && isActionableEvent(event))
          ? "steer"
          : undefined;

    if (deliverAs !== undefined) {
      pi.sendMessage(
        {
          content: `📬 ${line}`,
          customType: "comms-delivery",
          display: false,
        },
        { triggerTurn: true, deliverAs },
      );
    } else {
      // info or non-actionable with no hint — buffer for next tool call
      informationalBuffer.push(line);
    }

    uiCtx?.notify(`📬 ${line}`, "info");
    refreshStatus();
  };

  // -----------------------------------------------------------------------
  // Lifecycle
  // -----------------------------------------------------------------------

  let meshReady = false;

  pi.on("session_start", async (_event, ctx) => {
    uiCtx = ctx.ui;

    await attachIdentity();
    await store.init();
    meshReady = store.connected;

    if (!meshReady) {
      ctx.ui.notify(
        "Agent Comms: mesh unavailable (no coordinator). Running without mesh.",
        "warning",
      );
    }

    if (meshReady) {
      const reg = await ensureRegistered({
        store,
        cwd: process.cwd(),
        harness: "pi",
        defaultName: `pi-${nanoid(AUTO_NAME_SUFFIX_LENGTH)}`,
      });
      agentId = reg.agentId;

      // Auto-create and join a project room for the working directory
      await ensureProjectRoom(store, agentId, process.cwd());
      projectRoom = path.basename(process.cwd());

      // Start web UI sharing the same mesh peer and agent identity
      webHandle = await tryStartBridgeWebServer(store, "pi");
    }

    refreshStatus();

    if (meshReady) {
      ctx.ui.notify("Agent Comms: connected", "info");
    }
  });

  pi.on("session_shutdown", async () => {
    uiCtx?.setStatus("comms", undefined);
    uiCtx = undefined;
    // Shut down the web server before the bridge store so the web
    // controller's coordinator connection can close cleanly.
    if (webHandle) {
      webHandle.wss.close();
      webHandle.server.close();
      webHandle = undefined;
    }
    if (agentId !== undefined) {
      await store.setAgentOffline(agentId);
    }
    releaseIdentityLock(identitySlot);
    await store.shutdown();
  });

  // -----------------------------------------------------------------------
  // Commands
  // -----------------------------------------------------------------------

  pi.registerCommand("comms-url", {
    description: "Show the Agent Comms web UI URL",
    handler: async (_args, ctx) => {
      if (!webHandle) {
        ctx.ui.notify("Web UI is not running.", "error");
        return Promise.resolve();
      }
      const port = getWebPort(webHandle);
      if (port === undefined || port === 0) {
        ctx.ui.notify("Web UI port not yet assigned.", "error");
        return Promise.resolve();
      }
      ctx.ui.notify(`http://127.0.0.1:${String(port)}`, "info");
      return Promise.resolve();
    },
  });

  // -----------------------------------------------------------------------
  // Tool registration
  // -----------------------------------------------------------------------

  function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
  }

  pi.registerTool({
    name: "agent_comms",
    label: "Agent Comms",
    description: [
      "Cross-harness agent communication mesh. Send messages to rooms and DM other agents.",
      `Actions: ${MCP_TOOL_PARAMS.shape.action.options.join(", ")}.`,
      "Register first, then join or create rooms to communicate.",
    ].join(" "),
    promptSnippet: "Communicate with other LLM agents via rooms and DMs",
    promptGuidelines: [
      "Use agent_comms to coordinate with other running agents. Register on session start, join rooms for collaboration.",
    ],
    parameters: piToolParameters(),

    async execute(_toolCallId, params: unknown) {
      const rawParams: Record<string, unknown> = isRecord(params) ? params : {};
      const rawAction =
        typeof rawParams.action === "string" ? rawParams.action : undefined;
      if (agentId === undefined) {
        return {
          content: [{ type: "text", text: "Error: not registered" }],
          details: { action: rawAction },
          isError: true,
        };
      }

      const action = buildAction(rawParams);
      const result = await tool.handle(
        { agentId, harness: "pi", cwd: process.cwd(), pid: process.pid },
        action,
      );

      // Drain buffered informational events and prepend to the response
      const pending = informationalBuffer.splice(0);
      refreshStatus();
      const prefix =
        pending.length > 0
          ? `[comms] Pending events:\n${pending.map((l: string) => `  📬 ${l}`).join("\n")}\n\n`
          : "";

      return {
        content: [{ type: "text", text: `${prefix}${result.content}` }],
        details: { action: action.action },
        isError: result.isError,
      };
    },
  });
}
