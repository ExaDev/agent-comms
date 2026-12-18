/**
 * ElectionSessions: thin wrapper delegating enrolled machine-local session bookkeeping and
 * single-slot coalescing outbound claim queues to `generated/core.js`.
 */

import type { AcceptedMeshSession } from "wire-mesh-core/domain/mesh-session";
import type { CoordinatorFrame } from "wire-mesh-core/generated/protocol";
import { WasmElectionSessions } from "../../generated/core.js";
import { consumeEach } from "./detached-work.js";
import type { ConnectionHandle, TransportEvents } from "./transport.js";

interface EnrolledEntry {
  readonly session: AcceptedMeshSession;
  readonly handle: Readonly<ConnectionHandle>;
}

export class ElectionSessions {
  private readonly inner = new WasmElectionSessions();
  private readonly sessionIds = new Map<AcceptedMeshSession, number>();
  private readonly byId = new Map<number, EnrolledEntry>();
  private nextId = 1;

  constructor(
    private readonly events: Readonly<
      Pick<
        TransportEvents,
        "onCoordinatorClaim" | "onElectionSessionEnrolled" | "onError"
      >
    >,
  ) {}

  watch(
    session: AcceptedMeshSession,
    handle: Readonly<ConnectionHandle>,
  ): void {
    const id = this.idFor(session);
    void consumeEach(
      session.coordinatorFrames,
      (frame) => {
        if (this.inner.isEnrolled(id)) {
          this.events.onCoordinatorClaim(handle, frame);
        }
        return "continue";
      },
      () => this.events.onError,
    );
  }

  enrol(
    session: AcceptedMeshSession,
    handle: Readonly<ConnectionHandle>,
  ): void {
    const id = this.idFor(session);
    this.byId.set(id, { session, handle });
    this.inner.enrol(id, handle.id);
    this.events.onElectionSessionEnrolled(handle);
  }

  delete(session: AcceptedMeshSession): void {
    const id = this.sessionIds.get(session);
    if (id === undefined) return;
    this.sessionIds.delete(session);
    this.byId.delete(id);
    this.inner.delete(id);
  }

  clear(): void {
    this.sessionIds.clear();
    this.byId.clear();
    this.inner.clear();
  }

  hasPeer(deviceHex: string): boolean {
    return this.inner.hasPeer(deviceHex);
  }

  peerIds(): ReadonlySet<string> {
    return new Set(this.inner.peerIds());
  }

  async broadcast(frame: Readonly<CoordinatorFrame>): Promise<void> {
    const startIds = this.inner.beginBroadcast(frame);
    await Promise.all(
      startIds.map(async (sessionId) => this.runSendLoop(sessionId, frame)),
    );
  }

  async sendTo(
    peerId: string,
    frame: Readonly<CoordinatorFrame>,
  ): Promise<void> {
    const startIds = this.inner.beginSendTo(peerId, frame);
    await Promise.all(
      startIds.map(async (sessionId) => this.runSendLoop(sessionId, frame)),
    );
  }

  private idFor(session: AcceptedMeshSession): number {
    const existing = this.sessionIds.get(session);
    if (existing !== undefined) return existing;
    const allocated = this.nextId;
    this.nextId += 1;
    this.sessionIds.set(session, allocated);
    return allocated;
  }

  private async runSendLoop(
    sessionId: number,
    initial: Readonly<CoordinatorFrame>,
  ): Promise<void> {
    let next: Readonly<CoordinatorFrame> | undefined = initial;
    while (next !== undefined) {
      const entry = this.byId.get(sessionId);
      if (entry === undefined) return;
      await entry.session.sendCoordinatorClaim(next).catch((error: unknown) => {
        this.events.onError?.(
          error instanceof Error
            ? error
            : new Error(
                `sendCoordinatorClaim(${entry.handle.id}): ${String(error)}`,
              ),
        );
      });
      next = this.inner.finishSend(sessionId);
    }
  }
}
