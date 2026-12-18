/**
 * Unit tests for SSE wire framing, parsing, probe identity matching, and openEventStream handshake checks.
 */

import { describe, expect, it } from "vitest";
import type { MeshEvent } from "../contract.js";
import {
  EventStreamFormatError,
  EventStreamRefusedError,
  type FetchLike,
  PROBE_IDENTITY,
  SESSION_HEADER,
  TICKET_HEADER,
  formatEventStreamEvent,
  isProbeIdentity,
  openEventStream,
  parseEventStream,
} from "../event-stream.js";

const encoder = new TextEncoder();

function streamFromChunks(
  chunks: readonly string[],
): ReadableStream<Uint8Array> {
  return new ReadableStream({
    start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(encoder.encode(chunk));
      }
      controller.close();
    },
  });
}

async function collect<T>(iterable: Readonly<AsyncIterable<T>>): Promise<T[]> {
  const items: T[] = [];
  for await (const item of iterable) items.push(item);
  return items;
}

const SAMPLE_PATCH: MeshEvent = {
  kind: "state_patch",
  patch: { type: "agent_offline", agentId: "agent-1" },
};

const SAMPLE_SYNC: MeshEvent = {
  kind: "state_sync",
  state: { agents: {}, rooms: {}, messages: {}, dms: {} },
};

describe("formatEventStreamEvent", () => {
  it("formats events with an id line when present and without one for snapshots", () => {
    expect(
      formatEventStreamEvent({ id: "abcd1234.1", event: SAMPLE_PATCH }),
    ).toBe(`id: abcd1234.1\ndata: ${JSON.stringify(SAMPLE_PATCH)}\n\n`);
    expect(formatEventStreamEvent({ event: SAMPLE_SYNC })).toBe(
      `data: ${JSON.stringify(SAMPLE_SYNC)}\n\n`,
    );
  });
});

describe("parseEventStream", () => {
  it("parses events across \\n, \\r\\n (including split chunks), and bare \\r endings", async () => {
    const json1 = JSON.stringify(SAMPLE_SYNC);
    const json2 = JSON.stringify(SAMPLE_PATCH);
    const body = streamFromChunks([
      `: keepalive\n\n`,
      `data: ${json1}\r`,
      `\n\r`,
      `\n`,
      `id: 0123456789abcdef.2\rdata: ${json2}\r\r`,
    ]);

    const events = await collect(parseEventStream(body));

    expect(events).toEqual([
      { event: SAMPLE_SYNC },
      { id: "0123456789abcdef.2", event: SAMPLE_PATCH },
    ]);
  });

  it("joins multiline data fields, resets per-event ids, and ignores ids containing NUL", async () => {
    const raw = JSON.stringify(SAMPLE_PATCH);
    const mid = Math.floor(raw.length / 2);
    const partA = raw.slice(0, mid);
    const partB = raw.slice(mid);

    const body = streamFromChunks([
      `event: ignored\n\n` + // no data -> not dispatched
        `id: bad\0id\n` +
        `data: ${partA}\n` +
        `data:${partB}\n\n` +
        `data: ${JSON.stringify(SAMPLE_SYNC)}\n\n`,
    ]);

    const events = await collect(parseEventStream(body));

    expect(events).toEqual([{ event: SAMPLE_PATCH }, { event: SAMPLE_SYNC }]);
  });

  it("throws EventStreamFormatError on malformed JSON or non-MeshEvent JSON", async () => {
    await expect(
      collect(parseEventStream(streamFromChunks(["data: {not json\n\n"]))),
    ).rejects.toBeInstanceOf(EventStreamFormatError);

    await expect(
      collect(
        parseEventStream(streamFromChunks(['data: {"kind":"other"}\n\n'])),
      ),
    ).rejects.toBeInstanceOf(EventStreamFormatError);
  });
});

describe("isProbeIdentity", () => {
  it("accepts only the bridge probe identity object", () => {
    expect(isProbeIdentity(PROBE_IDENTITY)).toBe(true);
    expect(isProbeIdentity({ service: "agent-comms", api: "wrong" })).toBe(
      false,
    );
    expect(isProbeIdentity({ service: "other", api: PROBE_IDENTITY.api })).toBe(
      false,
    );
    expect(isProbeIdentity(null)).toBe(false);
    expect(isProbeIdentity("agent-comms")).toBe(false);
  });
});

describe("openEventStream", () => {
  const HTTP_FORBIDDEN = 403;
  const HTTP_OK = 200;

  it("sends accept, Last-Event-ID and caller headers, and returns the server session and parsed events", async () => {
    let capturedHeaders: Headers | undefined;
    const mockFetch: FetchLike = async (_input, init) => {
      capturedHeaders = new Headers(init?.headers);
      return new Response(
        streamFromChunks([
          formatEventStreamEvent({
            id: "0123456789abcdef.1",
            event: SAMPLE_PATCH,
          }),
        ]),
        {
          status: HTTP_OK,
          headers: {
            "Content-Type": "text/event-stream; charset=utf-8",
            [SESSION_HEADER]: "session-token-123",
          },
        },
      );
    };

    const opened = await openEventStream({
      url: "http://127.0.0.1:19877/api/events",
      lastEventId: "0123456789abcdef.0",
      headers: { [TICKET_HEADER]: "ticket-abc" },
      signal: new AbortController().signal,
      fetch: mockFetch,
    });

    expect(capturedHeaders?.get("accept")).toBe("text/event-stream");
    expect(capturedHeaders?.get("last-event-id")).toBe("0123456789abcdef.0");
    expect(capturedHeaders?.get(TICKET_HEADER)).toBe("ticket-abc");
    expect(opened.session).toBe("session-token-123");
    expect(await collect(opened.events)).toEqual([
      { id: "0123456789abcdef.1", event: SAMPLE_PATCH },
    ]);
  });

  it("rejects non-OK responses or non-event-stream content types with EventStreamRefusedError", async () => {
    const deniedFetch: FetchLike = async () =>
      new Response("Forbidden origin", { status: HTTP_FORBIDDEN });

    await expect(
      openEventStream({
        url: "http://127.0.0.1:19877/api/events",
        signal: new AbortController().signal,
        fetch: deniedFetch,
      }),
    ).rejects.toMatchObject({
      name: "EventStreamRefusedError",
      status: HTTP_FORBIDDEN,
    });

    const wrongTypeFetch: FetchLike = async () =>
      new Response("{}", {
        status: HTTP_OK,
        headers: { "Content-Type": "application/json" },
      });

    await expect(
      openEventStream({
        url: "http://127.0.0.1:19877/api/events",
        signal: new AbortController().signal,
        fetch: wrongTypeFetch,
      }),
    ).rejects.toBeInstanceOf(EventStreamRefusedError);
  });
});
