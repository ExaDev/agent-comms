/**
 * HTTP handler for the bridge's `GET /api/events` server-sent event stream.
 *
 * Kept separate from server.ts so stream lifecycle, keepalives, resume ids, and hosted session binding stay cohesive and server.ts stays focused on HTTP routing and lifecycle.
 */

import type * as http from "node:http";
import type { ChatController } from "../controller.js";
import type { SerialisedState } from "./contract.js";
import { MAX_EVENT_ID_LENGTH } from "./event-id.js";
import type { MeshEventPublisher } from "./event-publisher.js";
import {
  EVENT_STREAM_KEEPALIVE,
  EVENT_STREAM_KEEPALIVE_MS,
  LAST_EVENT_ID_HEADER,
  SESSION_HEADER,
  formatEventStreamEvent,
} from "./event-stream.js";
import type {
  HostedSession,
  HostedSessionBook,
} from "./web-pairing-exchange.js";

const HTTP_OK = 200;

export interface ServeEventStreamOptions {
  req: http.IncomingMessage;
  res: http.ServerResponse;
  url: Readonly<URL>;
  controller: ChatController;
  hosted: boolean;
  publisher: MeshEventPublisher;
  sessions: HostedSessionBook;
  streams: Set<() => void>;
}

/** Drops deliveryQueues -- mesh-internal replay state for offline agents, not something a browser tab needs to see -- from a MeshStore snapshot before it goes out as a state_sync event. */
function toBrowserState(state: Readonly<SerialisedState>): SerialisedState {
  return {
    agents: state.agents,
    rooms: state.rooms,
    messages: state.messages,
    dms: state.dms,
  };
}

/** The id a client resumes from: the `Last-Event-ID` header, as a browser sends it, or a `lastEventId` query parameter for a client that opens the stream cold. An id longer than any publisher issues is no id. */
function resumeIdOf(
  req: Readonly<http.IncomingMessage>,
  url: Readonly<URL>,
): string | undefined {
  const header = req.headers[LAST_EVENT_ID_HEADER];
  const candidate =
    typeof header === "string"
      ? header.trim()
      : (url.searchParams.get("lastEventId") ?? undefined);
  if (candidate === undefined || candidate === "") return undefined;
  return candidate.length > MAX_EVENT_ID_LENGTH ? undefined : candidate;
}

/**
 * Serves one subscriber of the event stream until it goes away. The publisher decides between replaying what the id's holder missed and starting from a snapshot: an id from before a restart, or older than the retained events, cannot be resumed from, and gets a fresh state_sync first, never a replay presented as a continuation. A stream of the hosted dashboard, admitted with a ticket, opens a session for the dashboard's actions and reads, sent back in a response header; the session ends with the stream, and the stream ends with the secret it was admitted under.
 */
export function serveEventStream(
  options: Readonly<ServeEventStreamOptions>,
): void {
  const { req, res, url, controller, hosted, publisher, sessions, streams } =
    options;
  const abort = new AbortController();
  let ended = false;
  const sessionRef: { current: HostedSession | undefined } = {
    current: undefined,
  };
  const keepalive = setInterval(() => {
    if (!abort.signal.aborted && !res.writableEnded) {
      res.write(EVENT_STREAM_KEEPALIVE);
    }
  }, EVENT_STREAM_KEEPALIVE_MS);
  keepalive.unref();
  const end = (): void => {
    if (ended) return;
    ended = true;
    clearInterval(keepalive);
    abort.abort();
    sessionRef.current?.close();
    streams.delete(end);
    if (!res.writableEnded) res.end();
  };
  const session = hosted ? sessions.open(end) : undefined;
  sessionRef.current = session;
  streams.add(end);
  req.on("aborted", end);
  res.on("close", end);
  res.on("error", end);

  res.writeHead(HTTP_OK, {
    "Content-Type": "text/event-stream; charset=utf-8",
    "Cache-Control": "no-store",
    Connection: "keep-alive",
    "X-Accel-Buffering": "no",
    ...(session !== undefined && { [SESSION_HEADER]: session.token }),
  });
  res.flushHeaders();
  req.socket.setNoDelay(true);

  const lastEventId = resumeIdOf(req, url);
  void (async () => {
    try {
      for await (const published of publisher.subscribe({
        signal: abort.signal,
        ...(lastEventId !== undefined && { lastEventId }),
        snapshot: () => ({
          kind: "state_sync" as const,
          state: toBrowserState(controller.meshStore.serialise()),
        }),
      })) {
        if (abort.signal.aborted) break;
        if (!res.write(formatEventStreamEvent(published))) {
          await new Promise<void>((resolve) => {
            const done = (): void => {
              res.off("drain", done);
              abort.signal.removeEventListener("abort", done);
              resolve();
            };
            res.once("drain", done);
            abort.signal.addEventListener("abort", done, { once: true });
          });
        }
      }
    } catch (err) {
      process.stderr.write(
        `agent-comms web UI: event stream failed: ${err instanceof Error ? err.message : String(err)}\n`,
      );
    } finally {
      end();
    }
  })();
}
