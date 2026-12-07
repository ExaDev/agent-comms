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
import { Type } from "typebox";
import { StringEnum } from "@earendil-works/pi-ai";

import {
  createBridgeMeshSync,
  createMeshErrorReporter,
  buildAction,
  ensureProjectRoom,
  ensureRegistered,
  extractStreamingBehavior,
  formatDeliveryEvent,
  isActionableEvent,
} from "../../core/index.js";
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

  pi.registerTool({
    name: "agent_comms",
    label: "Agent Comms",
    description: [
      "Cross-harness agent communication mesh. Send messages to rooms and DM other agents.",
      "Actions: register, update, whoami, create_room, list_rooms, join_room, leave_room,",
      "send, dm, list_agents, read_room, invite, decline_invite, kick, destroy_room, web_url,",
      "mesh_connect, mesh_accept, mesh_reject, mesh_pending, room_accept, room_reject, room_pending,",
      "capability_accept, capability_reject, capability_pending, mesh_discover, mesh_advertise,",
      "mesh_unadvertise, mesh_interfaces, lan_web_uis, mesh_listen, mesh_unlisten, mesh_listeners,",
      "mesh_set_visibility, mesh_get_visibility, gateway_trust, gateway_untrust, gateway_list_trusted,",
      "petname_set, petname_clear, petname_list, machine_name, principal_name, dm_admit, dm_use_grant,",
      "dm_revoke, gateway_generate_connection_code, gateway_redeem_connection_code, query_version,",
      "mesh_graph, mesh_trace.",
      "Register first, then join or create rooms to communicate. The action set and parameters match",
      "the core tool schema (MCP_TOOL_PARAMS in src/core/bridge.ts).",
    ].join(" "),
    promptSnippet: "Communicate with other LLM agents via rooms and DMs",
    promptGuidelines: [
      "Use agent_comms to coordinate with other running agents. Register on session start, join rooms for collaboration.",
    ],
    parameters: Type.Object({
      action: StringEnum(
        [
          "register",
          "update",
          "whoami",
          "create_room",
          "list_rooms",
          "join_room",
          "leave_room",
          "send",
          "dm",
          "list_agents",
          "read_room",
          "invite",
          "decline_invite",
          "kick",
          "destroy_room",
          "web_url",
          "mesh_connect",
          "mesh_accept",
          "mesh_reject",
          "mesh_pending",
          "room_accept",
          "room_reject",
          "room_pending",
          "capability_accept",
          "capability_reject",
          "capability_pending",
          "mesh_discover",
          "mesh_advertise",
          "mesh_unadvertise",
          "mesh_interfaces",
          "lan_web_uis",
          "mesh_listen",
          "mesh_unlisten",
          "mesh_listeners",
          "mesh_set_visibility",
          "mesh_get_visibility",
          "gateway_trust",
          "gateway_untrust",
          "gateway_list_trusted",
          "petname_set",
          "petname_clear",
          "petname_list",
          "machine_name",
          "principal_name",
          "dm_admit",
          "dm_use_grant",
          "dm_revoke",
          "gateway_generate_connection_code",
          "gateway_redeem_connection_code",
          "query_version",
          "mesh_graph",
          "mesh_trace",
        ],
        { description: "Action to perform" },
      ),
      name: Type.Optional(
        Type.String({
          description: "Agent display name (for register/update)",
        }),
      ),
      visibility: Type.Optional(
        StringEnum(["visible", "hidden", "ghost"], {
          description: "Visibility to other agents",
        }),
      ),
      tags: Type.Optional(
        Type.Array(Type.String(), { description: "Agent capability tags" }),
      ),
      status: Type.Optional(
        StringEnum(["active", "idle", "busy"], {
          description: "Agent status (for update)",
        }),
      ),
      room: Type.Optional(Type.String({ description: "Room name/ID" })),
      type: Type.Optional(
        StringEnum(["public", "private", "secret"], {
          description: "Room type (for create_room)",
        }),
      ),
      description: Type.Optional(
        Type.String({ description: "Room description (for create_room)" }),
      ),
      target: Type.Optional(
        Type.String({ description: "Target room name or agent ID" }),
      ),
      content: Type.Optional(Type.String({ description: "Message content" })),
      replyTo: Type.Optional(
        Type.String({ description: "Message ID to reply to" }),
      ),
      agent: Type.Optional(
        Type.String({ description: "Target agent ID (for invite/kick)" }),
      ),
      since: Type.Optional(
        Type.String({
          description: "ISO timestamp to read messages since",
        }),
      ),
      reason: Type.Optional(
        Type.String({
          description: "Reason for declining an invite (for decline_invite)",
        }),
      ),
      method: Type.Optional(
        Type.String({
          description:
            "Discovery backend name (for mesh_discover and mesh_advertise)",
        }),
      ),
      host: Type.Optional(
        Type.String({
          description:
            "Host to connect to (mesh_connect) or bind (mesh_listen)",
        }),
      ),
      port: Type.Optional(
        Type.Number({
          description:
            "Port to connect to (mesh_connect) or advertise/listen on (mesh_advertise/mesh_listen)",
        }),
      ),
      policy: Type.Optional(
        Type.String({
          description: "Connection policy (for mesh_connect/mesh_listen)",
        }),
      ),
      adapter: Type.Optional(
        Type.String({
          description:
            "Discovery adapter name (for mesh_advertise/mesh_set_visibility)",
        }),
      ),
      id: Type.Optional(
        Type.String({
          description:
            "Advertisement or listener id (for mesh_unadvertise/mesh_unlisten)",
        }),
      ),
      meshVisibility: Type.Optional(
        StringEnum(["discoverable", "quiet", "dark"], {
          description: "Mesh visibility (for mesh_set_visibility)",
        }),
      ),
      connectionId: Type.Optional(
        Type.String({
          description: "Pending connection id (for mesh_accept/mesh_reject)",
        }),
      ),
      requesterId: Type.Optional(
        Type.String({
          description:
            "Device/agent id of the requester (for room_accept/room_reject)",
        }),
      ),
      requestId: Type.Optional(
        Type.String({
          description:
            "Capability request id (for capability_accept/capability_reject)",
        }),
      ),
      capability: Type.Optional(
        Type.String({ description: "Capability name (for capability_accept)" }),
      ),
      expires: Type.Optional(
        Type.Number({
          description: "Delegation expiry epoch ms (for capability_accept)",
        }),
      ),
      delegationsRemaining: Type.Optional(
        Type.Number({
          description: "Allowed further delegations (for capability_accept)",
        }),
      ),
      device: Type.Optional(
        Type.String({
          description:
            "A remote gateway's own device-id (hex), for gateway_trust/gateway_untrust, gateway_redeem_connection_code (the code's own embedded deviceId field), query_version, and the device-id petname_set/petname_clear labels",
        }),
      ),
      code: Type.Optional(
        Type.String({
          description:
            "gateway_redeem_connection_code: the code's nonce. An unsigned connection code is a bearer hint, not authentication: redeeming it trusts whatever device-id its text names, whoever wrote it, so it is not a way to establish trust in a stranger. Supply publicKey or fingerprint to require a signature from a key you already trust.",
        }),
      ),
      expiresAt: Type.Optional(
        Type.String({
          description:
            "ISO-8601 expiry for gateway_generate_connection_code's ttlMs override, or the redeemed code's own expiresAt field for gateway_redeem_connection_code",
        }),
      ),
      ttlMs: Type.Optional(
        Type.Number({
          description: "ttlMs override for gateway_generate_connection_code",
        }),
      ),
      privateKey: Type.Optional(
        Type.String({
          description:
            "Armored PGP private key to sign a generated code with (gateway_generate_connection_code); supplied per call -- agent-comms never generates, stores, or manages PGP key material itself",
        }),
      ),
      publicKey: Type.Optional(
        Type.String({
          description:
            "gateway_redeem_connection_code: armored PGP public key to verify the code's signature against. Supplying it makes an unsigned code refused.",
        }),
      ),
      passphrase: Type.Optional(
        Type.String({
          description:
            "Passphrase for privateKey, if it is passphrase-protected (gateway_generate_connection_code)",
        }),
      ),
      signature: Type.Optional(
        Type.String({
          description:
            "gateway_redeem_connection_code: the code's detached PGP signature, when it has one.",
        }),
      ),
      fingerprint: Type.Optional(
        Type.String({
          description:
            "gateway_redeem_connection_code: a PGP fingerprint you already trust. Supplying it makes an unsigned code refused, and the signing key must match it.",
        }),
      ),
      principal: Type.Optional(
        Type.Boolean({
          description:
            "For gateway_trust/gateway_untrust (and dm_admit, where target names it): when true, the id names a user principal rather than a bare remote device-id",
        }),
      ),
      machine: Type.Optional(
        Type.Boolean({
          description:
            "For gateway_trust/gateway_untrust: when true, the id names a machine, whose devices are trusted or revoked at once",
        }),
      ),
      grant: Type.Optional(
        Type.String({
          description:
            "The dm:send grant text dm_admit returned, presented by dm_use_grant",
        }),
      ),
      timeoutMs: Type.Optional(
        Type.Number({
          description:
            "How long mesh_trace waits for a path.trace response before giving up",
        }),
      ),
      streamingBehavior: Type.Optional(
        StringEnum(["steer", "followUp", "info"], {
          description:
            "Delivery timing hint: steer (act now), followUp (act when idle), info (whenever convenient)",
        }),
      ),
    }),

    async execute(_toolCallId, params) {
      if (agentId === undefined) {
        return {
          content: [{ type: "text", text: "Error: not registered" }],
          details: { action: params.action },
          isError: true,
        };
      }

      const action = buildAction(params);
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
        details: { action: params.action },
        isError: result.isError,
      };
    },
  });
}
