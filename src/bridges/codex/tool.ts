/**
 * Agent Comms — Codex MCP tool server.
 *
 * Provides the "agent_comms" tool for Codex to call.
 * Uses TCP mesh for state sync. Pending messages are drained and
 * appended to every tool response so Codex sees them mid-turn.
 *
 * Run via: npx agent-comms bridge codex
 */

import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";

import {
  createBridgeMesh,
  type BridgeRunOptions,
  createMeshErrorReporter,
  buildAction,
  ensureRegistered,
  drainAndFormat,
  installShutdownSignalHandlers,
  MCP_TOOL_PARAMS,
} from "../../core/index.js";
import { jsonSchemaObjectToZod } from "../../core/zod-adapter.js";
import type { IdentitySlot } from "../../core/identity-store.js";
import { releaseIdentityLock } from "../../core/identity-store.js";
import { wireDefaultCcPeerFront } from "../cc-peer/default-front.js";
import {
  tryStartBridgeWebServer,
  getWebUrlStatus,
} from "../user/web/server.js";
import { nanoid } from "../../core/nanoid.js";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Length of the random suffix appended to an auto-generated `codex-<suffix>` agent name. */
const CODEX_AGENT_NAME_SUFFIX_LENGTH = 4;

export async function run(options?: Readonly<BridgeRunOptions>): Promise<void> {
  // Persistent identity for this slot: a stable device-id means the agent ID survives restarts, so peers can keep targeting us.
  const identitySlot: IdentitySlot = { harness: "codex", cwd: process.cwd() };
  const { store, tool } = await createBridgeMesh(identitySlot);
  store.onError = createMeshErrorReporter();
  store.onCoordinatorRoleChanged = wireDefaultCcPeerFront(store);
  let agentId: string | undefined;

  const mcp = new McpServer(
    { name: "agent-comms", version: "0.2.0" },
    { capabilities: {} },
  );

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
        "Pending incoming messages are included in every response.",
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
            : `codex-${nanoid(CODEX_AGENT_NAME_SUFFIX_LENGTH)}`;
        const reg = await ensureRegistered({
          cwd: process.cwd(),
          store,
          harness: "codex",
          defaultName: name,
        });
        agentId = reg.agentId;
      }

      const action = buildAction(params);
      const result = await tool.handle(
        { agentId, harness: "codex", cwd: process.cwd(), pid: process.pid },
        action,
      );

      // Drain pending delivery messages and append to response
      const deliveryLines = await drainAndFormat(store, agentId);
      const content: { type: "text"; text: string }[] = [
        { type: "text", text: result.content },
      ];

      if (deliveryLines.length > 0) {
        content.push({
          type: "text",
          text: "📬 Incoming messages:\n" + deliveryLines.join("\n"),
        });
      }

      return { content, isError: result.isError };
    },
  );

  // -----------------------------------------------------------------------
  // Startup
  // -----------------------------------------------------------------------

  await store.init();
  const webHandle = await tryStartBridgeWebServer(store, "codex", {
    bridgePortBase: options?.webPortBase,
  });
  tool.getWebUrlStatus = () => getWebUrlStatus(webHandle);
  await mcp.connect(new StdioServerTransport());

  const reg = await ensureRegistered({
    cwd: process.cwd(),
    store,
    harness: "codex",
    defaultName: `codex-${nanoid(CODEX_AGENT_NAME_SUFFIX_LENGTH)}`,
  });
  agentId = reg.agentId;

  installShutdownSignalHandlers({
    shutdown: async () => {
      if (agentId !== undefined) await store.setAgentOffline(agentId);
      await store.shutdown();
      releaseIdentityLock(identitySlot);
    },
    disposition: "exit",
  });
}
