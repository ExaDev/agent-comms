/**
 * Reconnect-specific tests for mesh-worker.ts's new oRPC upstream half.
 *
 * Drives connect() against a real running server (not a mock) and forcibly severs the underlying WebSocket connection from the server side to prove RPCLink's `reconnect` option actually re-establishes the connection and the worker keeps receiving state after that -- the exact thing the migration plan flagged as needing real empirical verification rather than assumed from either option's name.
 */
import { afterEach, describe, expect, it } from "vitest";
import net from "node:net";
import { createWebServer, type WebServerHandle } from "../../server.js";
import { connect, disconnect, ports, agents, rooms } from "../mesh-worker.js";
import {
  freeLocalPort,
  unreachableHubUrl,
} from "../../../../../test/hub-helpers.js";

let handle: WebServerHandle | undefined;

async function startServer(): Promise<number> {
  const coordinatorPort = await freeLocalPort();
  const hubUrl = await unreachableHubUrl();
  handle = await createWebServer({
    port: 0,
    coordinatorPort,
    firstContactPort: await freeLocalPort(),
    hubUrl,
  });
  await new Promise<void>((resolve) => {
    if (handle?.server.listening === true) {
      resolve();
      return;
    }
    handle?.server.once("listening", () => {
      resolve();
    });
  });
  const addr = handle.server.address();
  return typeof addr === "object" && addr ? addr.port : 0;
}

afterEach(async () => {
  ports.clear();
  agents.clear();
  rooms.clear();
  disconnect();
  if (handle) {
    await handle.close();
    await handle.controller.shutdown();
    handle = undefined;
  }
});

const POLL_INTERVAL_MS = 20;
const POLL_TIMEOUT_MS = 5000;

async function waitFor(predicate: () => boolean): Promise<void> {
  const deadline = Date.now() + POLL_TIMEOUT_MS;
  while (!predicate()) {
    if (Date.now() > deadline) {
      throw new Error("timed out waiting for condition");
    }
    await new Promise((resolve) => {
      setTimeout(resolve, POLL_INTERVAL_MS);
    });
  }
}

function countBroadcastsOfType(
  messages: readonly unknown[],
  type: string,
): number {
  return messages.filter(
    (m) =>
      typeof m === "object" && m !== null && "type" in m && m.type === type,
  ).length;
}

describe("mesh-worker upstream reconnect", () => {
  it("reconnects and keeps receiving state after the server-side event stream is severed", async () => {
    const port = await startServer();

    const received: unknown[] = [];
    ports.add({
      postMessage: (message: unknown) => {
        received.push(
          typeof message === "string" ? JSON.parse(message) : message,
        );
      },
      close: () => {
        /* no-op fake port */
      },
      onmessage: null,
    });

    connect(`http://127.0.0.1:${String(port)}`);

    // Baseline: a real SSE stream produces "connected" then a "state" broadcast.
    await waitFor(
      () =>
        countBroadcastsOfType(received, "connected") > 0 &&
        countBroadcastsOfType(received, "state") > 0,
    );
    const connectedCountBefore = countBroadcastsOfType(received, "connected");
    expect(handle?.openEventStreams()).toBe(1);

    // Sever the live SSE stream from the server side.
    handle?.dropEventStreams();

    await waitFor(() => countBroadcastsOfType(received, "disconnected") > 0);

    // While disconnected, mutate server state so reconnect replay can be observed.
    await fetch(`http://127.0.0.1:${String(port)}/api/action`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        action: "create_room",
        name: "after-sse-drop-room",
        type: "public",
      }),
    });

    // The worker's event pump must re-open GET /api/events and replay missed state.
    await waitFor(
      () => countBroadcastsOfType(received, "connected") > connectedCountBefore,
    );

    await waitFor(() =>
      [...rooms.values()].some((r) => r.name === "after-sse-drop-room"),
    );
  });
});
