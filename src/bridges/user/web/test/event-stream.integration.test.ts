/**
 * Integration tests for the HTTP JSON + server-sent events web server protocol:
 * - GET /api/probe identity & CORS admission
 * - OPTIONS CORS preflights for hosted dashboard
 * - POST /api/action mutations, rename_agent, validation and unknown action
 * - GET /api/events state_sync, live state_patch, Last-Event-ID offset resume, and foreign/pruned snapshot fallback
 * - Structured REST reads including percent-encoded composite room IDs
 */

import * as fs from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  freeLocalPort,
  unreachableHubUrl,
} from "../../../../test/hub-helpers.js";
import { scratchDirectory } from "../../../../test/scratch-directory.helper.js";
import {
  EVENTS_PATH,
  LAST_EVENT_ID_HEADER,
  PROBE_IDENTITY,
  PROBE_PATH,
  SESSION_HEADER,
  TICKET_HEADER,
  openEventStream,
  type StreamedMeshEvent,
} from "../event-stream.js";
import { HOSTED_DASHBOARD_ORIGIN } from "../hosted-dashboard.js";
import { createWebServer, type WebServerHandle } from "../server.js";

const HTTP_OK = 200;
const HTTP_NO_CONTENT = 204;
const HTTP_FORBIDDEN = 403;
const DEVICE_ID_HEX_LENGTH = 64;
const FOREIGN_EVENT_ID = "0000000000000000.1";
const DRAIN_IDLE_MS = 250;
const READ_TIMEOUT_MS = 5000;

let handle: WebServerHandle | undefined;
let isolatedHome: string | undefined;

beforeEach(() => {
  isolatedHome = scratchDirectory("agent-comms-sse-home-");
  vi.stubEnv("HOME", isolatedHome);
});

afterEach(async () => {
  vi.unstubAllEnvs();
  if (isolatedHome !== undefined) {
    fs.rmSync(isolatedHome, { recursive: true, force: true });
    isolatedHome = undefined;
  }
  if (handle) {
    await handle.close();
    await handle.controller.shutdown();
    handle = undefined;
  }
});

async function startServer(): Promise<number> {
  handle = await createWebServer({
    port: 0,
    coordinatorPort: await freeLocalPort(),
    firstContactPort: await freeLocalPort(),
    hubUrl: await unreachableHubUrl(),
  });
  const addr = handle.server.address();
  return typeof addr === "object" && addr ? addr.port : 0;
}

async function postAction(
  port: number,
  action: Readonly<Record<string, unknown>>,
): Promise<{ content: string; isError: boolean }> {
  const response = await fetch(`http://127.0.0.1:${String(port)}/api/action`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(action),
  });
  expect(response.status).toBe(HTTP_OK);
  return (await response.json()) as { content: string; isError: boolean };
}

async function nextStreamEvent(
  iterator: Readonly<AsyncIterator<StreamedMeshEvent>>,
): Promise<StreamedMeshEvent | undefined> {
  const result = await Promise.race([
    iterator.next(),
    new Promise<never>((_resolve, reject) => {
      setTimeout(
        () => reject(new Error("timed out reading event")),
        READ_TIMEOUT_MS,
      );
    }),
  ]);
  return result.done === true ? undefined : result.value;
}

async function drainSettled(
  iterator: Readonly<AsyncIterator<StreamedMeshEvent>>,
): Promise<StreamedMeshEvent[]> {
  const drained: StreamedMeshEvent[] = [];
  for (;;) {
    const idle = Symbol("idle");
    const next = await Promise.race([
      iterator.next(),
      new Promise<typeof idle>((resolve) => {
        setTimeout(() => resolve(idle), DRAIN_IDLE_MS);
      }),
    ]);
    if (next === idle || next.done === true) return drained;
    drained.push(next.value);
  }
}

function extractRoomId(createRoomContent: string): string {
  const match = /\(([^)]+)\)\.$/.exec(createRoomContent);
  const id = match?.[1];
  if (id === undefined || id === "") {
    throw new Error(`could not extract room id from: ${createRoomContent}`);
  }
  return id;
}

describe("HTTP JSON + SSE bridge web protocol", () => {
  it("serves GET /api/probe with fixed identity and hosted CORS headers, denying foreign origins", async () => {
    const port = await startServer();

    const hostedRes = await fetch(
      `http://127.0.0.1:${String(port)}${PROBE_PATH}`,
      {
        headers: { origin: HOSTED_DASHBOARD_ORIGIN },
      },
    );
    expect(hostedRes.status).toBe(HTTP_OK);
    expect(hostedRes.headers.get("access-control-allow-origin")).toBe(
      HOSTED_DASHBOARD_ORIGIN,
    );
    expect(hostedRes.headers.get("vary")).toBe("Origin");
    expect(await hostedRes.json()).toEqual(PROBE_IDENTITY);

    const foreignRes = await fetch(
      `http://127.0.0.1:${String(port)}${PROBE_PATH}`,
      {
        headers: { origin: "https://other.example" },
      },
    );
    expect(foreignRes.status).toBe(HTTP_FORBIDDEN);
    expect(foreignRes.headers.get("access-control-allow-origin")).toBeNull();
  });

  it("answers OPTIONS CORS preflights on hosted API routes and refuses other origins", async () => {
    const port = await startServer();

    for (const route of ["/api/action", EVENTS_PATH]) {
      const preflight = await fetch(
        `http://127.0.0.1:${String(port)}${route}`,
        {
          method: "OPTIONS",
          headers: {
            origin: HOSTED_DASHBOARD_ORIGIN,
            "access-control-request-method":
              route === "/api/action" ? "POST" : "GET",
            "access-control-request-headers": `content-type, ${SESSION_HEADER}, ${TICKET_HEADER}, ${LAST_EVENT_ID_HEADER}`,
          },
        },
      );
      expect(preflight.status).toBe(HTTP_NO_CONTENT);
      expect(preflight.headers.get("access-control-allow-origin")).toBe(
        HOSTED_DASHBOARD_ORIGIN,
      );
      expect(preflight.headers.get("access-control-allow-methods")).toBe(
        "GET, POST",
      );
      const allowHeaders =
        preflight.headers.get("access-control-allow-headers")?.toLowerCase() ??
        "";
      expect(allowHeaders).toContain("content-type");
      expect(allowHeaders).toContain(LAST_EVENT_ID_HEADER);
      expect(allowHeaders).toContain(TICKET_HEADER);
      expect(allowHeaders).toContain(SESSION_HEADER);
      expect(preflight.headers.get("access-control-expose-headers")).toBe(
        SESSION_HEADER,
      );
      expect(
        preflight.headers.get("access-control-allow-private-network"),
      ).toBe("true");
    }

    const foreignPreflight = await fetch(
      `http://127.0.0.1:${String(port)}/api/action`,
      {
        method: "OPTIONS",
        headers: { origin: "https://evil.example" },
      },
    );
    expect(foreignPreflight.status).toBe(HTTP_FORBIDDEN);
  });

  it("executes mutations via POST /api/action including rename_agent, validation and unknown actions", async () => {
    const port = await startServer();

    const created = await postAction(port, {
      action: "create_room",
      name: "sse-test-room",
      type: "public",
    });
    expect(created.isError).toBe(false);

    const joined = await postAction(port, {
      action: "join_room",
      room: "sse-test-room",
    });
    expect(joined.isError).toBe(false);

    const listed = await postAction(port, { action: "list_rooms" });
    expect(listed.content).toContain("sse-test-room");

    const invalidSend = await postAction(port, {
      action: "send",
      target: "",
      content: "",
    });
    expect(invalidSend).toEqual({
      content: "Missing target or content",
      isError: true,
    });

    const renamed = await postAction(port, {
      action: "rename_agent",
      agent: handle!.controller.agentId,
      name: "renamed-dashboard",
    });
    expect(renamed.isError).toBe(false);
    expect(renamed.content).toContain("renamed-dashboard");

    const unknown = await postAction(port, { action: "no_such_action" });
    expect(unknown).toEqual({
      content: "Unknown action: no_such_action",
      isError: true,
    });
  });

  it("streams initial state_sync without an id, then live state_patch events with ids", async () => {
    const port = await startServer();
    const abort = new AbortController();
    const opened = await openEventStream({
      url: `http://127.0.0.1:${String(port)}${EVENTS_PATH}`,
      signal: abort.signal,
    });
    const iter = opened.events[Symbol.asyncIterator]();

    const first = await nextStreamEvent(iter);
    expect(first?.id).toBeUndefined();
    expect(first?.event.kind).toBe("state_sync");

    await postAction(port, {
      action: "create_room",
      name: "live-sse-room",
      type: "public",
    });

    const settled = await drainSettled(iter);
    const roomPatch = settled.find(
      (item) =>
        item.event.kind === "state_patch" &&
        item.event.patch.type === "room_upsert" &&
        item.event.patch.room.name === "live-sse-room",
    );
    expect(roomPatch).toBeDefined();
    expect(roomPatch?.id).toMatch(/^[0-9a-f]{16}\.\d+$/u);

    abort.abort();
    await iter.return?.(undefined);
  });

  it("resumes GET /api/events via Last-Event-ID without duplicating earlier patches or sending state_sync", async () => {
    const port = await startServer();
    const abort1 = new AbortController();
    const firstStream = await openEventStream({
      url: `http://127.0.0.1:${String(port)}${EVENTS_PATH}`,
      signal: abort1.signal,
    });
    const iter1 = firstStream.events[Symbol.asyncIterator]();
    expect((await nextStreamEvent(iter1))?.event.kind).toBe("state_sync");

    await postAction(port, {
      action: "create_room",
      name: "before-disconnect-sse",
      type: "public",
    });
    const beforeEvents = await drainSettled(iter1);
    const lastId = beforeEvents.at(-1)?.id;
    expect(lastId).toBeDefined();

    abort1.abort();
    await iter1.return?.(undefined);

    await postAction(port, {
      action: "create_room",
      name: "while-disconnected-sse",
      type: "public",
    });

    const abort2 = new AbortController();
    const resumedStream = await openEventStream({
      url: `http://127.0.0.1:${String(port)}${EVENTS_PATH}`,
      lastEventId: lastId,
      signal: abort2.signal,
    });
    const iter2 = resumedStream.events[Symbol.asyncIterator]();
    const replayed = await drainSettled(iter2);

    expect(replayed.some((e) => e.event.kind === "state_sync")).toBe(false);
    const roomNames = replayed.flatMap((e) =>
      e.event.kind === "state_patch" && e.event.patch.type === "room_upsert"
        ? [e.event.patch.room.name]
        : [],
    );
    expect(roomNames).toContain("while-disconnected-sse");
    expect(roomNames).not.toContain("before-disconnect-sse");

    abort2.abort();
    await iter2.return?.(undefined);
  });

  it("starts from a fresh state_sync when Last-Event-ID belongs to another instance", async () => {
    const port = await startServer();
    await postAction(port, {
      action: "create_room",
      name: "preexisting-sse-room",
      type: "public",
    });

    const abort = new AbortController();
    const opened = await openEventStream({
      url: `http://127.0.0.1:${String(port)}${EVENTS_PATH}`,
      lastEventId: FOREIGN_EVENT_ID,
      signal: abort.signal,
    });
    const iter = opened.events[Symbol.asyncIterator]();

    const first = await nextStreamEvent(iter);
    expect(first?.id).toBeUndefined();
    expect(first?.event.kind).toBe("state_sync");

    abort.abort();
    await iter.return?.(undefined);
  });

  it("serves structured REST reads including percent-encoded composite room IDs", async () => {
    const port = await startServer();

    const created = await postAction(port, {
      action: "create_room",
      name: "encoded-id-room",
      type: "public",
    });
    const roomId = extractRoomId(created.content);
    expect(roomId).toContain("/");

    await postAction(port, {
      action: "send",
      target: roomId,
      content: "hello encoded room",
    });

    const messagesRes = await fetch(
      `http://127.0.0.1:${String(port)}/api/rooms/${encodeURIComponent(roomId)}/messages`,
    );
    expect(messagesRes.status).toBe(HTTP_OK);
    const messages = (await messagesRes.json()) as { content: string }[];
    expect(messages.some((m) => m.content === "hello encoded room")).toBe(true);

    const namesRes = await fetch(
      `http://127.0.0.1:${String(port)}/api/display-names`,
    );
    expect(namesRes.status).toBe(HTTP_OK);
    const names = (await namesRes.json()) as { selfName?: string }[];
    expect(names.some((parts) => parts.selfName !== undefined)).toBe(true);

    const graphRes = await fetch(
      `http://127.0.0.1:${String(port)}/api/mesh/graph`,
    );
    expect(graphRes.status).toBe(HTTP_OK);
    const graph = (await graphRes.json()) as {
      nodes: unknown[];
      edges: unknown[];
    };
    expect(Array.isArray(graph.nodes)).toBe(true);
    expect(Array.isArray(graph.edges)).toBe(true);

    const traceRes = await fetch(
      `http://127.0.0.1:${String(port)}/api/mesh/trace?target=${"0".repeat(DEVICE_ID_HEX_LENGTH)}`,
    );
    expect(traceRes.status).toBe(HTTP_OK);
    const trace = (await traceRes.json()) as {
      outcome: { result: string; code?: string };
    };
    expect(trace.outcome.result).toBe("error");
    expect(trace.outcome.code).toBe("not_connected");
  });
});
