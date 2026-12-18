/**
 * E2e test fixture — starts the web server on a dynamic port.
 *
 * Each test file gets its own isolated server instance.
 * Imports from source (tsx resolves at runtime).
 */

import { test as base } from "@playwright/test";
import { createWebServer, type WebServerHandle } from "../server.js";
import {
  freeLocalPort,
  unreachableHubUrl,
} from "../../../../test/hub-helpers.js";

interface Fixtures {
  server: WebServerHandle;
  port: number;
}

export const test = base.extend<Fixtures>({
  server: async ({}, use: (handle: WebServerHandle) => Promise<void>) => {
    // Each test gets its own coordinator port to avoid EADDRINUSE races
    // when the previous test's TLS transport hasn't released 19876 yet.
    const coordinatorPort = await freeLocalPort();
    const hubUrl = await unreachableHubUrl();
    // First contact defaults to one machine-wide UDP port, which would let the dashboards of parallel workers discover each other and list each other's agents.
    const firstContactPort = await freeLocalPort();
    const handle = await createWebServer({
      port: 0,
      coordinatorPort,
      firstContactPort,
      hubUrl,
    });

    // Wait for server to be listening
    await new Promise<void>((resolve) => {
      if (handle.server.listening) {
        resolve();
      } else {
        handle.server.on("listening", resolve);
      }
    });

    await use(handle);

    await handle.close();
    await handle.controller.shutdown();
  },
  port: async ({ server }, use: (port: number) => Promise<void>) => {
    const addr = server.server.address();
    const port = typeof addr === "object" && addr ? addr.port : 0;
    await use(port);
  },
});
