/**
 * CoordinatorRole: thin TypeScript wrapper delegating election state, pending claim buffering,
 * reply deduplication, backoff, and holding transitions to `generated/core.js`.
 */

import type { CoordinatorFrame } from "wire-mesh-core/generated/protocol";
import {
  WasmCoordinatorRole,
  type CoreCoordinatorClaimView,
} from "../../generated/core.js";
import type { ConnectionHandle, MeshTransport } from "./transport.js";

/** Currently accepted coordinator claim in lowercase hex form. */
export type CoordinatorClaimView = CoreCoordinatorClaimView;

/** Runtime dependencies supplied by MeshStore to `CoordinatorRole`. */
export interface CoordinatorRoleDeps {
  getPeerId: () => string;
  requireTransport: () => Pick<
    MeshTransport,
    "broadcastCoordinatorClaim" | "sendCoordinatorClaim" | "electionPeerIds"
  >;
  claimWaitMs: number;
  onGained: () => Promise<void>;
  onLost: () => Promise<void>;
  onError: (error: unknown) => void;
}

export class CoordinatorRole {
  private readonly inner: WasmCoordinatorRole;
  private holding = false;
  private transitions: Promise<void> = Promise.resolve();
  private claimWait: ReturnType<typeof setTimeout> | undefined;
  private readonly pendingTimers = new Map<
    number,
    ReturnType<typeof setTimeout>
  >();

  onHolderAccepted: ((holderId: string) => void) | undefined;

  constructor(private readonly deps: Readonly<CoordinatorRoleDeps>) {
    this.inner = new WasmCoordinatorRole(deps.claimWaitMs);
  }

  isHolder(): boolean {
    return this.holding;
  }

  current(): CoordinatorClaimView | undefined {
    return this.inner.current();
  }

  async claimIfVacant(): Promise<void> {
    const frame = this.inner.claimIfVacant(this.deps.getPeerId());
    if (frame === undefined) return;
    await this.deps.requireTransport().broadcastCoordinatorClaim(frame);
    await this.syncHolding();
  }

  claimIfVacantAfterWait(): void {
    const schedule = this.inner.claimIfVacantAfterWait(this.deps.getPeerId());
    if (schedule === undefined) return;
    this.startClaimWaitTimer(schedule.generation, schedule.waitMs);
  }

  async announceTo(handle: Readonly<ConnectionHandle>): Promise<void> {
    const plan = this.inner.announceToBegin(handle.id, [
      ...this.deps.requireTransport().electionPeerIds(),
    ]);
    for (const id of plan.cancelledPendingIds) {
      this.clearPendingTimer(id);
    }
    try {
      if (plan.currentFrame !== undefined) {
        await this.deps
          .requireTransport()
          .sendCoordinatorClaim(handle, plan.currentFrame);
      }
    } catch (error) {
      this.deps.onError(error);
    }
    for (const waiting of plan.released) {
      try {
        await this.handleClaim({ id: waiting.senderId }, waiting.frame);
      } catch (error) {
        this.deps.onError(error);
      }
    }
  }

  async handleClaim(
    handle: Readonly<ConnectionHandle>,
    frame: Readonly<CoordinatorFrame>,
  ): Promise<void> {
    const plan = this.inner.handleClaim(
      this.deps.getPeerId(),
      handle.id,
      frame,
      [...this.deps.requireTransport().electionPeerIds()],
    );
    if (plan.kind === "setAside") {
      for (const cancelledId of plan.cancelledPendingIds) {
        this.clearPendingTimer(cancelledId);
      }
      if (plan.schedulePendingId !== undefined) {
        const pendingId = plan.schedulePendingId;
        const timer = setTimeout(() => {
          this.pendingTimers.delete(pendingId);
          this.inner.expirePending(pendingId);
        }, plan.waitMs);
        timer.unref();
        this.pendingTimers.set(pendingId, timer);
      }
      return;
    }
    if (plan.kind === "accepted") {
      this.cancelClaimWait();
      this.onHolderAccepted?.(plan.holderHex);
      await this.deps
        .requireTransport()
        .broadcastCoordinatorClaim(plan.broadcastFrame);
    } else if (plan.kind === "retainedReply") {
      await this.deps
        .requireTransport()
        .sendCoordinatorClaim(handle, plan.replyFrame);
    }
    await this.syncHolding();
  }

  async handleDeparture(
    peerId: string,
    onDelayedTakeover: () => Promise<void>,
  ): Promise<void> {
    const plan = this.inner.handleDeparture(this.deps.getPeerId(), peerId, [
      ...this.deps.requireTransport().electionPeerIds(),
    ]);
    if (plan.kind === "ignore") return;
    if (plan.kind === "claimNow") {
      await this.deps.requireTransport().broadcastCoordinatorClaim(plan.frame);
      await this.syncHolding();
      return;
    }
    this.startClaimWaitTimer(plan.generation, plan.waitMs, onDelayedTakeover);
  }

  async stop(): Promise<void> {
    this.cancelClaimWait();
    const { cancelledPendingIds } = this.inner.stop();
    for (const id of cancelledPendingIds) {
      this.clearPendingTimer(id);
    }
    await this.syncHolding();
  }

  private clearPendingTimer(pendingId: number): void {
    const existing = this.pendingTimers.get(pendingId);
    if (existing !== undefined) {
      clearTimeout(existing);
      this.pendingTimers.delete(pendingId);
    }
  }

  private startClaimWaitTimer(
    generation: number,
    waitMs: number,
    onTakeover?: () => Promise<void>,
  ): void {
    this.cancelClaimWait();
    this.claimWait = setTimeout(() => {
      this.claimWait = undefined;
      const frame = this.inner.onClaimWaitFired(
        this.deps.getPeerId(),
        generation,
        [...this.deps.requireTransport().electionPeerIds()],
      );
      if (frame === undefined) return;
      void this.deps
        .requireTransport()
        .broadcastCoordinatorClaim(frame)
        .then(async () => this.syncHolding())
        .then(async () => onTakeover?.())
        .catch(this.deps.onError);
    }, waitMs);
    this.claimWait.unref();
  }

  private cancelClaimWait(): void {
    if (this.claimWait === undefined) return;
    clearTimeout(this.claimWait);
    this.claimWait = undefined;
  }

  private async syncHolding(): Promise<void> {
    const next = this.transitions.then(async () => this.applyHolding());
    this.transitions = next.catch(() => undefined);
    await next;
  }

  private async applyHolding(): Promise<void> {
    const transition = this.inner.applyHoldingTransition();
    if (transition === undefined) return;
    this.holding = transition === "gained";
    await (this.holding ? this.deps.onGained() : this.deps.onLost());
  }
}
