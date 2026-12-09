/**
 * Bounded, expiring buffer for coordinator state arriving ahead of claim acceptance,
 * delegating storage, caps, TTL, and version filtering to `generated/core.js`.
 */

import * as generatedCore from "../../generated/core.js";
import type { AgentIdentity } from "./types.js";

export const MAX_HELD_SENDERS = generatedCore.MAX_HELD_SENDERS;
export const MAX_HELD_AGENTS_PER_SENDER =
  generatedCore.MAX_HELD_AGENTS_PER_SENDER;
export const MAX_HELD_DEPARTURES_PER_SENDER =
  generatedCore.MAX_HELD_DEPARTURES_PER_SENDER;

/** Released state once a claim naming the sender is accepted. */
export interface Released {
  readonly agents: readonly AgentIdentity[];
  readonly departures: readonly string[];
}

export class DeferredIntake {
  private readonly inner: generatedCore.WasmDeferredIntake;

  constructor(
    private readonly now: () => number,
    ttlMs: number,
    private readonly versionOf: (agentId: string) => number | undefined,
  ) {
    this.inner = new generatedCore.WasmDeferredIntake(ttlMs);
  }

  holdAgent(senderId: string, agent: Readonly<AgentIdentity>): void {
    this.inner.holdAgent(this.now(), senderId, agent);
  }

  holdDeparture(senderId: string, agentId: string): void {
    this.inner.holdDeparture(
      this.now(),
      senderId,
      agentId,
      this.versionOf(agentId),
    );
  }

  release(holderId: string): Released {
    return this.inner.release(this.now(), holderId, this.versionOf);
  }

  drop(senderId: string): void {
    this.inner.drop(senderId);
  }
}
