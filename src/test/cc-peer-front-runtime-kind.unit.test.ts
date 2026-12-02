/**
 * Unit test for the registry kind of the peer createDefaultCcPeerFront creates for itself: the front is infrastructure, so it must not register as an interactive session, which session-listing tools would take for a user's own.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as CcPeerModule from "cc-peer";

const created = vi.hoisted(() => ({
  options: [] as Readonly<Record<string, unknown>>[],
}));

vi.mock("cc-peer", async (importOriginal) => {
  const original = await importOriginal<typeof CcPeerModule>();
  return {
    ...original,
    CcPeer: {
      create: vi.fn(async (options: Readonly<Record<string, unknown>>) => {
        created.options.push(options);
        return Promise.resolve({
          roster: async () => Promise.resolve([]),
          on: vi.fn(),
          send: vi.fn(),
          stop: async () => Promise.resolve(),
        });
      }),
    },
  };
});

import {
  createDefaultCcPeerFront,
  INFRASTRUCTURE_PEER_KIND,
} from "../bridges/cc-peer/front-runtime.js";

const POLL_INTERVAL_MS = 1000;

describe("createDefaultCcPeerFront's own peer", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    created.options.length = 0;
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("registers under the infrastructure kind, never interactive", async () => {
    const front = createDefaultCcPeerFront({
      pollIntervalMs: POLL_INTERVAL_MS,
    });
    front.start();
    await vi.advanceTimersByTimeAsync(POLL_INTERVAL_MS);
    await front.stop();

    expect(created.options).toHaveLength(1);
    expect(created.options[0]?.kind).toBe(INFRASTRUCTURE_PEER_KIND);
    expect(INFRASTRUCTURE_PEER_KIND).not.toBe("interactive");
  });
});
