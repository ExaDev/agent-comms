/**
 * Wire-boundary state intake validation and per-source/global agent slot bounds,
 * delegating admission and eviction rules to `generated/core.js`.
 */

import * as generatedCore from "../../generated/core.js";
import type { KnownAgents } from "./known-agents.js";
import type { AgentIdentity } from "./types.js";
import type { MeshStatePatch, SerialisedState } from "./wire-protocol.js";

export const MAX_SNAPSHOT_ENTRIES = generatedCore.MAX_SNAPSHOT_ENTRIES;
export const MAX_KNOWN_AGENTS = generatedCore.MAX_KNOWN_AGENTS;
export const MAX_AGENTS_PER_SOURCE = generatedCore.MAX_AGENTS_PER_SOURCE;

/** Sender identity and whether this store treats that peer as coordinator. */
export interface StateSender {
  readonly id: string;
  readonly isCoordinator: boolean;
}

/** Result of admitting a snapshot or patch. */
export interface Admitted<T> {
  readonly value: T;
  readonly refused: number;
}

/** Result of admitting a snapshot together with authority-awaiting agent records. */
export interface AdmittedSnapshot extends Admitted<SerialisedState> {
  readonly awaitingAuthority: readonly AgentIdentity[];
}

/** Validates that `agent` matches its map key and holds a canonical display name. */
export function isWellFormedAgent(
  key: string,
  agent: Readonly<AgentIdentity>,
): boolean {
  return generatedCore.isWellFormedAgent(key, agent);
}

/** Agent-slot claim handle scoped to a single incoming message from `source`. */
export class AgentClaims {
  readonly claimed = new Set<string>();

  constructor(
    readonly innerSlots: generatedCore.WasmAgentSlots,
    readonly slotsBackend: Readonly<generatedCore.CoreAgentSlotsBackend>,
    readonly source: string,
  ) {}

  has(agentId: string): boolean {
    return this.slotsBackend.has(agentId);
  }

  claim(agentId: string): boolean {
    const res = this.innerSlots.claim(
      this.source,
      [...this.claimed],
      agentId,
      this.slotsBackend,
    );
    if (res.added) this.claimed.add(agentId);
    return res.admitted;
  }
}

/** Store collaborators consumed by `AgentSlots`. */
export interface AgentSlotsStore {
  readonly agents: KnownAgents;
  forget: (agentId: string) => void;
  ownId: () => string;
}

/** Connection attribution and bounded offline eviction across known agents. */
export class AgentSlots {
  private readonly inner = new generatedCore.WasmAgentSlots();
  private readonly backend: generatedCore.CoreAgentSlotsBackend;

  constructor(store: AgentSlotsStore) {
    this.backend = {
      has: (agentId) => store.agents.has(agentId),
      size: () => store.agents.size,
      statusOf: (agentId) => store.agents.get(agentId)?.status,
      ownId: () => store.ownId(),
      offlineOldestFirst: () => store.agents.offlineOldestFirst(),
      forget: (agentId) => {
        store.forget(agentId);
      },
    };
    store.agents.onDeleted((agentId) => {
      this.inner.onAgentDeleted(agentId);
    });
  }

  open(source: string): AgentClaims {
    return new AgentClaims(this.inner, this.backend, source);
  }

  release(source: string): void {
    this.inner.release(source, this.backend);
  }

  has(agentId: string): boolean {
    return this.backend.has(agentId);
  }

  get size(): number {
    return this.backend.size();
  }

  heldFrom(source: string, keep: ReadonlySet<string>): number {
    return this.inner.heldFrom(source, [...keep], this.backend);
  }

  tag(agentId: string, source: string): void {
    this.inner.tag(agentId, source);
  }

  evictOne(keep: ReadonlySet<string>, source?: string): boolean {
    return this.inner.evictOne([...keep], source, this.backend);
  }
}

/** Filters and caps an incoming state snapshot against sender authority and slot limits. */
export function admitSnapshot(
  state: Readonly<SerialisedState>,
  sender: Readonly<StateSender>,
  ownId: string,
  claims: AgentClaims,
): AdmittedSnapshot {
  const res = claims.innerSlots.admitSnapshot(
    state,
    sender,
    ownId,
    claims.source,
    [...claims.claimed],
    claims.slotsBackend,
  );
  for (const id of res.addedClaims) {
    claims.claimed.add(id);
  }
  return {
    value: res.value,
    refused: res.refused,
    awaitingAuthority: res.awaitingAuthority,
  };
}

/** Returns whether an incoming patch is admitted under sender authority and slot limits. */
export function admitPatch(
  patch: Readonly<MeshStatePatch>,
  sender: Readonly<StateSender>,
  ownId: string,
  claims: AgentClaims,
): boolean {
  const res = claims.innerSlots.admitPatch(
    patch,
    sender,
    ownId,
    claims.source,
    [...claims.claimed],
    claims.slotsBackend,
  );
  if (res.addedId !== undefined) {
    claims.claimed.add(res.addedId);
  }
  return res.admitted;
}

/** Returns whether a refused patch lacks only coordinator authority. */
export function isAwaitingAuthority(
  patch: Readonly<MeshStatePatch>,
  sender: Readonly<StateSender>,
): boolean {
  return generatedCore.isAwaitingAuthority(patch, sender);
}
