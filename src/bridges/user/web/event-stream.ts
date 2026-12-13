/**
 * The bridge's server-sent event stream (`GET /api/events`), both ends: the framing the server writes and the reader the dashboard's shared worker opens the stream with.
 *
 * Shared by the Node server and the browser bundle, so it imports nothing from either. The reader uses `fetch` rather than `EventSource`, because the hosted dashboard has to send its pairing ticket in a header and read the session the stream hands back, and `EventSource` can do neither; it sends `Last-Event-ID` itself, exactly as `EventSource` does on a reconnect.
 */

import type { MeshEvent } from "./contract.js";

/** One event carried by the stream, paired with its replay id when it has one (snapshots carry none). */
export interface StreamedMeshEvent {
  id?: string | undefined;
  event: MeshEvent;
}

/** Where the event stream is served. */
export const EVENTS_PATH = "/api/events";

/** Where the probe the hosted dashboard walks the bridge port range with is served. */
export const PROBE_PATH = "/api/probe";

/** The request header that admits a hosted dashboard's event stream: a single-use ticket from the pairing exchange. */
export const TICKET_HEADER = "x-agent-comms-ticket";

/** The header carrying the session a ticketed hosted stream issues: sent back on the stream's response, and presented by the hosted dashboard on every other API request while that stream is open. */
export const SESSION_HEADER = "x-agent-comms-session";

/** The standard header a resuming client names the last event it applied in. */
export const LAST_EVENT_ID_HEADER = "last-event-id";

/** How often the server writes a comment line on an idle stream, so a proxy or the browser does not count it dead. */
export const EVENT_STREAM_KEEPALIVE_MS = 15_000;

/** The fixed answer of the probe: it names the service and nothing about the mesh. */
export const PROBE_IDENTITY = {
  service: "agent-comms",
  api: "dashboard-events/1",
} as const;

/** Whether a parsed probe answer is the bridge's identity. */
export function isProbeIdentity(value: unknown): boolean {
  return (
    typeof value === "object" &&
    value !== null &&
    "service" in value &&
    "api" in value &&
    value.service === PROBE_IDENTITY.service &&
    value.api === PROBE_IDENTITY.api
  );
}

/** One event as the server writes it: an `id:` line when the event has an id, then the event as one JSON `data:` line. JSON text never holds a raw newline, so one line always suffices. */
export function formatEventStreamEvent(
  published: Readonly<StreamedMeshEvent>,
): string {
  const idLine = published.id === undefined ? "" : `id: ${published.id}\n`;
  return `${idLine}data: ${JSON.stringify(published.event)}\n\n`;
}

/** The keepalive line: a comment, which a reader ignores. */
export const EVENT_STREAM_KEEPALIVE = ": keepalive\n\n";

/** Thrown when the server answers the stream request with anything but an event stream. */
export class EventStreamRefusedError extends Error {
  readonly status: number;

  constructor(status: number) {
    super(`the bridge refused the event stream (HTTP ${String(status)})`);
    this.name = "EventStreamRefusedError";
    this.status = status;
  }
}

/** A stream the server accepted: the session it issued, if any, and its events. */
export interface OpenedEventStream {
  /** The session a ticketed hosted stream is given, presented on every other API request while the stream is open. */
  session: string | undefined;
  events: AsyncIterable<StreamedMeshEvent>;
}

export type FetchLike = (
  input: string,
  init?: Readonly<RequestInit>,
) => Promise<Response>;

export interface OpenEventStreamOptions {
  /** The stream's absolute address. */
  url: string;
  /** The last event the client applied; the server replays what followed it or starts the stream with a snapshot. */
  lastEventId?: string | undefined;
  /** Further request headers, such as the hosted dashboard's ticket. */
  headers?: Readonly<Record<string, string>> | undefined;
  /** Ends the request, and so the stream. */
  signal: AbortSignal;
  /** The fetch to use; tests pass their own. */
  fetch?: FetchLike | undefined;
}

function isMeshEvent(value: unknown): value is MeshEvent {
  if (typeof value !== "object" || value === null || !("kind" in value)) {
    return false;
  }
  return (
    value.kind === "state_sync" ||
    value.kind === "state_patch" ||
    value.kind === "delivery"
  );
}

/** Thrown for a stream that carries something other than a mesh event: the client cannot trust what follows, so the stream counts as failed. */
export class EventStreamFormatError extends Error {
  constructor(detail: string) {
    super(`the event stream sent an unreadable event: ${detail}`);
    this.name = "EventStreamFormatError";
  }
}

/**
 * Parses server-sent event text into events, as the HTML standard's event stream interpretation does for the fields the bridge writes: `data` lines are joined, `id` sets the event's id, comments and other fields are ignored, and a blank line dispatches. An event with no data is not dispatched.
 */
export async function* parseEventStream(
  body: Readonly<ReadableStream<Uint8Array>>,
): AsyncGenerator<StreamedMeshEvent, void, void> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let data: string[] = [];
  let id: string | undefined;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      buffer += done
        ? decoder.decode()
        : decoder.decode(value, { stream: true });
      for (;;) {
        const match = /\r\n|\r|\n/u.exec(buffer);
        if (match === null) break;
        // While more bytes may arrive, a lone \r at the end of the buffer could be the first half of \r\n.
        if (!done && match[0] === "\r" && match.index === buffer.length - 1) {
          break;
        }
        const line = buffer.slice(0, match.index);
        buffer = buffer.slice(match.index + match[0].length);
        if (line === "") {
          if (data.length > 0) {
            const text = data.join("\n");
            let parsed: unknown;
            try {
              parsed = JSON.parse(text);
            } catch {
              throw new EventStreamFormatError("not JSON");
            }
            if (!isMeshEvent(parsed)) {
              throw new EventStreamFormatError("not a mesh event");
            }
            yield id === undefined ? { event: parsed } : { id, event: parsed };
          }
          data = [];
          id = undefined;
          continue;
        }
        if (line.startsWith(":")) continue;
        const colon = line.indexOf(":");
        const field = colon === -1 ? line : line.slice(0, colon);
        let fieldValue = colon === -1 ? "" : line.slice(colon + 1);
        if (fieldValue.startsWith(" ")) fieldValue = fieldValue.slice(1);
        if (field === "data") data.push(fieldValue);
        else if (field === "id" && !fieldValue.includes("\0")) id = fieldValue;
      }
      if (done) return;
    }
  } finally {
    reader.releaseLock();
    await body.cancel().catch(() => undefined);
  }
}

/**
 * Opens the event stream. Rejects when the request fails or the server answers with anything but an event stream, so the caller retries; resolves with the session the server issued and the stream's events otherwise.
 */
export async function openEventStream(
  options: Readonly<OpenEventStreamOptions>,
): Promise<OpenedEventStream> {
  const doFetch = options.fetch ?? globalThis.fetch.bind(globalThis);
  const headers: Record<string, string> = {
    accept: "text/event-stream",
    ...options.headers,
  };
  if (options.lastEventId !== undefined) {
    headers[LAST_EVENT_ID_HEADER] = options.lastEventId;
  }
  const response = await doFetch(options.url, {
    headers,
    signal: options.signal,
    cache: "no-store",
  });
  const contentType = response.headers.get("content-type") ?? "";
  if (
    !response.ok ||
    response.body === null ||
    !contentType.startsWith("text/event-stream")
  ) {
    await response.body?.cancel().catch(() => undefined);
    throw new EventStreamRefusedError(response.status);
  }
  return {
    session: response.headers.get(SESSION_HEADER) ?? undefined,
    events: parseEventStream(response.body),
  };
}
