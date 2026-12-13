/**
 * In-memory, resumable event publisher for the web UI's event stream: the bridge's `GET /api/events` server-sent event stream, and the shared worker's own stream to its tabs.
 *
 * Every published event is stored with an id `<instance>.<seq>`: the instance is drawn at random when the publisher starts, so an id from before a restart, or from another publisher, can never be mistaken for one of this publisher's events. A subscriber gets each event paired with its id, and the transport carries the id however it carries events (an SSE `id:` field, say); the snapshot a subscriber starts from carries none, so a client's last event id never moves past an event it was not sent.
 *
 * One instance per WebServerHandle -- not a module-level singleton -- so multiple concurrent web server instances (multiple bridges each starting their own web UI) never share replay buffers.
 */

import type { MeshEvent } from "./contract.js";
import {
  ID_SEPARATOR,
  INSTANCE_BYTES,
  MAX_EVENT_ID_LENGTH,
} from "./event-id.js";

/** A plain function call is opaque to TS's control-flow narrowing, unlike a direct `signal?.aborted` comparison -- narrowing that across an `await` (the abort can genuinely flip mid-wait) produces a false "these types have no overlap" error at the re-check below the await. */
function isAborted(signal: AbortSignal | undefined): boolean {
  return signal?.aborted === true;
}

export interface MeshEventPublisherOptions {
  /** How long a published event stays available for replay by a resuming subscriber. */
  retentionMs?: number;
  /** The most events kept for replay. Defaults to {@link DEFAULT_MAX_BUFFERED_EVENTS}. */
  maxBufferedEvents?: number;
}

const DEFAULT_RETENTION_MS = 60_000;

/** The most events a publisher keeps for replay, whatever their age. An event can carry a whole mesh snapshot, so a burst of resynchronisations must not hold sixty seconds of them: past this a subscriber whose id fell off the end starts from a snapshot, as one whose id aged out does. */
const DEFAULT_MAX_BUFFERED_EVENTS = 1_000;

/** Radix of the hex form of the instance. */
const HEX_RADIX = 16;

interface BufferedEvent {
  seq: number;
  id: string;
  event: MeshEvent;
  publishedAt: number;
}

/** One event as a subscriber receives it: with the id it was published under, or with none for the snapshot a subscriber starts from. */
export interface PublishedEvent {
  id?: string | undefined;
  event: MeshEvent;
}

export interface MeshEventSubscribeOptions {
  signal?: AbortSignal;
  lastEventId?: string;
  /** Builds the snapshot a subscriber starts from when it has no usable id. The snapshot is built after the subscriber is listening, so no event published meanwhile is lost. */
  snapshot: () => MeshEvent;
}

function drawInstance(): string {
  return Array.from(
    globalThis.crypto.getRandomValues(new Uint8Array(INSTANCE_BYTES)),
    (byte) => byte.toString(HEX_RADIX).padStart(2, "0"),
  ).join("");
}

export class MeshEventPublisher {
  private seq = 0;
  private readonly instance = drawInstance();
  private readonly buffer: BufferedEvent[] = [];
  private readonly listeners = new Set<(event: PublishedEvent) => void>();
  private readonly retentionMs: number;
  private readonly maxBufferedEvents: number;

  constructor(options: Readonly<MeshEventPublisherOptions> = {}) {
    this.retentionMs = options.retentionMs ?? DEFAULT_RETENTION_MS;
    this.maxBufferedEvents =
      options.maxBufferedEvents ?? DEFAULT_MAX_BUFFERED_EVENTS;
  }

  /** Publishes `event` to every subscriber and keeps it for replay. Returns the id it was published under. */
  publish(event: MeshEvent): string {
    this.prune();
    const seq = ++this.seq;
    const id = `${this.instance}${ID_SEPARATOR}${String(seq)}`;
    this.buffer.push({ seq, id, event, publishedAt: Date.now() });
    // Sequence numbers stay contiguous, so dropping from the head leaves "older than the oldest retained" exact.
    while (this.buffer.length > this.maxBufferedEvents) this.buffer.shift();
    const published: PublishedEvent = { id, event };
    for (const listener of this.listeners) listener(published);
    return id;
  }

  private prune(): void {
    const cutoff = Date.now() - this.retentionMs;
    while (
      this.buffer.length > 0 &&
      (this.buffer[0]?.publishedAt ?? Infinity) < cutoff
    ) {
      this.buffer.shift();
    }
  }

  /**
   * The events a subscriber holding `lastEventId` is missing, or undefined when they cannot be known: the id is not this publisher's, is malformed, or is older than the oldest retained event, so events between it and the retained ones are gone.
   */
  private missedSince(lastEventId: string): BufferedEvent[] | undefined {
    // Refused before any split: no id of any publisher is this long.
    if (lastEventId.length > MAX_EVENT_ID_LENGTH) return undefined;
    const [instance, rawSeq, ...rest] = lastEventId.split(ID_SEPARATOR);
    if (instance !== this.instance || rawSeq === undefined || rest.length > 0) {
      return undefined;
    }
    if (!/^[0-9]+$/u.test(rawSeq)) return undefined;
    const seq = Number(rawSeq);
    if (seq > this.seq) return undefined;
    const oldest = this.buffer[0];
    // With nothing retained the only id that is not missing anything is the latest one.
    if (oldest === undefined) return seq === this.seq ? [] : undefined;
    if (seq < oldest.seq - 1) return undefined;
    return this.buffer.filter((buffered) => buffered.seq > seq);
  }

  /**
   * Starts a subscriber and yields to it until `signal` aborts. A subscriber with a usable `lastEventId` first gets exactly the events it missed. Any other subscriber, with no id or with one that cannot be resumed from (see {@link MeshEventPublisher.missedSince}), first gets `snapshot()`. Live events follow in both cases, and none published while the replay or snapshot is being delivered is lost.
   */
  async *subscribe(
    options: Readonly<MeshEventSubscribeOptions>,
  ): AsyncGenerator<PublishedEvent, void, void> {
    const { signal, lastEventId, snapshot } = options;
    this.prune();

    const queue: PublishedEvent[] = [];
    let wake: (() => void) | undefined;
    const listener = (event: PublishedEvent): void => {
      queue.push(event);
      wake?.();
    };
    this.listeners.add(listener);

    try {
      const missed =
        lastEventId === undefined ? undefined : this.missedSince(lastEventId);
      if (missed === undefined) {
        yield { event: snapshot() };
      } else {
        for (const buffered of missed) {
          if (isAborted(signal)) return;
          yield { id: buffered.id, event: buffered.event };
        }
      }
      for (;;) {
        if (isAborted(signal)) return;
        if (queue.length === 0) {
          await new Promise<void>((resolve) => {
            wake = resolve;
            signal?.addEventListener(
              "abort",
              () => {
                resolve();
              },
              { once: true },
            );
          });
          wake = undefined;
          if (isAborted(signal)) return;
        }
        const next = queue.shift();
        if (next !== undefined) yield next;
      }
    } finally {
      this.listeners.delete(listener);
    }
  }
}
