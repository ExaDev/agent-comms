/**
 * Integration tests for the web server — HTTP routes and WebSocket.
 *
 * Tests the server layer without a browser, using raw HTTP and WS clients.
 */

import { describe, it, expect } from "vitest";
import http from "node:http";
import net from "node:net";
import {
  EVENTS_PATH,
  PROBE_IDENTITY,
  PROBE_PATH,
  openEventStream,
} from "../event-stream.js";
import {
  createWebServer,
  getWebPort,
  getWebUrlStatus,
  type WebServerHandle,
} from "../server.js";
import WS from "ws";
import {
  freeLocalPort,
  unreachableHubUrl,
} from "../../../../test/hub-helpers.js";

/** HTTP 200 OK. */
const HTTP_OK = 200;
/** HTTP 400 Bad Request. */
const HTTP_BAD_REQUEST = 400;
/** HTTP 404 Not Found. */
const HTTP_NOT_FOUND = 404;
/** A device-id is a hex-encoded SHA-256 hash: 32 bytes, 64 hex characters. */
const DEVICE_ID_HEX_LENGTH = 64;

async function setup(): Promise<{
  port: number;
  handle: WebServerHandle;
  cleanup: () => Promise<void>;
}> {
  const coordinatorPort = await freeLocalPort();
  const hubUrl = await unreachableHubUrl();
  // A local const each call owns and closes -- a shared module-level `let` would mean cleanup's closure reads whatever the module-level variable happens to hold when it actually runs, not the handle this specific setup() call created. Any interleaving between one test's async teardown and the next test's setup() could let one test's cleanup close a DIFFERENT test's server, leaking the first server's socket and tearing the second down mid-request. A per-call local eliminates the shared state entirely.
  const handle = await createWebServer({
    port: 0,
    coordinatorPort,
    firstContactPort: await freeLocalPort(),
    hubUrl,
  });

  // Wait for the server to actually be listening
  await new Promise<void>((resolve) => {
    if (handle.server.listening) {
      resolve();
      return;
    }
    handle.server.once("listening", () => resolve());
  });

  const addr = handle.server.address();
  const port = typeof addr === "object" && addr ? addr.port : 0;
  return {
    port,
    handle,
    cleanup: async () => {
      await handle.close();
      await handle.controller.shutdown();
    },
  };
}

async function fetchJson(
  port: number,
  path: string,
): Promise<{ status: number; body: unknown }> {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { hostname: "127.0.0.1", port, path, method: "GET" },
      (res) => {
        let data = "";
        res.on("data", (chunk: Buffer) => {
          data += chunk.toString();
        });
        res.on("end", () => {
          let body: unknown;
          try {
            body = JSON.parse(data);
          } catch {
            body = data;
          }
          resolve({ status: res.statusCode ?? 0, body });
        });
      },
    );
    req.on("error", reject);
    req.end();
  });
}

async function postAction(
  port: number,
  action: Readonly<Record<string, string>>,
): Promise<{ status: number; body: unknown }> {
  return new Promise((resolve, reject) => {
    const body = JSON.stringify(action);
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port,
        path: "/api/action",
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "Content-Length": String(body.length),
        },
      },
      (res) => {
        let data = "";
        res.on("data", (chunk: Buffer) => {
          data += chunk.toString();
        });
        res.on("end", () => {
          let parsed: unknown;
          try {
            parsed = JSON.parse(data);
          } catch {
            parsed = data;
          }
          resolve({ status: res.statusCode ?? 0, body: parsed });
        });
      },
    );
    req.on("error", reject);
    req.write(body);
    req.end();
  });
}

describe("Web server integration", () => {
  it("serves the HTML page at /", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status, body } = await fetchJson(port, "/");
      expect(status).toBe(HTTP_OK);
      expect(
        typeof body === "string" && body.includes("Agent Comms"),
        "HTML should contain 'Agent Comms'",
      ).toBeTruthy();
    } finally {
      await cleanup();
    }
  });

  it("lists agents via GET /api/agents", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status, body } = await fetchJson(port, "/api/agents");
      expect(status).toBe(HTTP_OK);
      expect(Array.isArray(body)).toBeTruthy();
    } finally {
      await cleanup();
    }
  });

  it("lists rooms via GET /api/rooms", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status, body } = await fetchJson(port, "/api/rooms");
      expect(status).toBe(HTTP_OK);
      expect(Array.isArray(body)).toBeTruthy();
    } finally {
      await cleanup();
    }
  });

  it("creates a room via POST /api/action", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status, body } = await postAction(port, {
        action: "create_room",
        name: "integration-test-room",
        type: "public",
      });
      expect(status).toBe(HTTP_OK);
      expect(
        typeof body === "object" && body !== null && "content" in body,
        "should return a result object",
      ).toBeTruthy();
    } finally {
      await cleanup();
    }
  });

  it("rejects WebSocket upgrades at / and the removed /ws/mesh path", async () => {
    const { port, cleanup } = await setup();
    try {
      for (const path of ["", "/ws/mesh"]) {
        await new Promise<void>((resolve, reject) => {
          const ws = new WS(`ws://127.0.0.1:${String(port)}${path}`);
          ws.on("open", () => {
            reject(
              new Error(
                `expected the upgrade at ${path || "/"} to be rejected`,
              ),
            );
          });
          ws.on("error", () => {
            resolve();
          });
        });
      }
    } finally {
      await cleanup();
    }
  });

  it("serves GET /api/probe and streams an initial state_sync on GET /api/events", async () => {
    const { port, cleanup } = await setup();
    try {
      const probe = await fetchJson(port, PROBE_PATH);
      expect(probe.status).toBe(HTTP_OK);
      expect(probe.body).toEqual(PROBE_IDENTITY);

      const abort = new AbortController();
      const opened = await openEventStream({
        url: `http://127.0.0.1:${String(port)}${EVENTS_PATH}`,
        signal: abort.signal,
      });
      const iter = opened.events[Symbol.asyncIterator]();
      const first = await iter.next();
      expect(first.done).toBe(false);
      expect(first.value?.event.kind).toBe("state_sync");
      abort.abort();
      await iter.return?.(undefined);
    } finally {
      await cleanup();
    }
  });

  it("returns the mesh graph via GET /api/mesh/graph", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status, body } = await fetchJson(port, "/api/mesh/graph");
      expect(status).toBe(HTTP_OK);
      expect(
        typeof body === "object" &&
          body !== null &&
          Array.isArray((body as { nodes?: unknown }).nodes) &&
          Array.isArray((body as { edges?: unknown }).edges),
        "should return a {nodes, edges} graph",
      ).toBeTruthy();
    } finally {
      await cleanup();
    }
  });

  it("returns 400 from GET /api/mesh/trace with no target", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status, body } = await fetchJson(port, "/api/mesh/trace");
      expect(status).toBe(HTTP_BAD_REQUEST);
      expect(
        typeof body === "object" && body !== null && "error" in body,
        "should return an error body",
      ).toBeTruthy();
    } finally {
      await cleanup();
    }
  });

  it("returns a not_connected trace result for an unreachable target via GET /api/mesh/trace", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status, body } = await fetchJson(
        port,
        `/api/mesh/trace?target=${"0".repeat(DEVICE_ID_HEX_LENGTH)}`,
      );
      expect(status).toBe(HTTP_OK);
      const typed = body as {
        outcome?: { result?: string; code?: string };
      };
      expect(typed.outcome?.result).toBe("error");
      expect(typed.outcome?.code).toBe("not_connected");
    } finally {
      await cleanup();
    }
  });

  it("returns 404 for unknown routes", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status } = await fetchJson(port, "/nonexistent");
      expect(status).toBe(HTTP_NOT_FOUND);
    } finally {
      await cleanup();
    }
  });

  it("serves no web push route", async () => {
    const { port, cleanup } = await setup();
    try {
      const { status } = await fetchJson(port, "/api/push/vapid-key");
      expect(status).toBe(HTTP_NOT_FOUND);
    } finally {
      await cleanup();
    }
  });

  it("getWebUrlStatus reports ready with the actual listening port once the server is up", async () => {
    const { port, handle, cleanup } = await setup();
    try {
      expect(getWebPort(handle)).toBe(port);
      expect(getWebUrlStatus(handle)).toEqual({
        kind: "ready",
        url: `http://127.0.0.1:${String(port)}`,
      });
    } finally {
      await cleanup();
    }
  });

  it("getWebUrlStatus reports not_running for an undefined handle", () => {
    expect(getWebUrlStatus(undefined)).toEqual({ kind: "not_running" });
  });
});
