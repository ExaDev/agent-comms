/**
 * AgentRegistry — the agent-identity half of CommsStore: the per-(harness, cwd) identity cache readIdentity/writeIdentity uses to recognise a restarted bridge as the same agent, and the register/get/update/list/offline lifecycle around an AgentIdentity record itself. Split out of mesh-store.ts to reduce it under the repo's max-lines cap.
 */

import {
  detailsShared as wasmDetailsShared,
  identityCacheKey,
  planRegisterAgent,
  planSetAgentOffline,
  planUpdateAgent,
  selectAgent,
  selectVisibleAgents,
} from "../../generated/core.js";
import { requireAgentName } from "./store.js";
import type { DeliveryEngine } from "./delivery-engine.js";
import type { MeshTransport } from "./transport.js";
import type { AgentIdentity, Visibility } from "./types.js";

/** The state and collaborators AgentRegistry needs from MeshStore. agents/identityCache are direct references into MeshStore's own fields; startedAt is a readonly value copied once; deliveryEngine is the already-constructed instance, narrowed to what agent-lifecycle bookkeeping ever needs. */
export interface AgentRegistryDeps {
  agents: Map<string, AgentIdentity>;
  identityCache: Map<string, { id: string }>;
  startedAt: string;
  getPeerId: () => string;
  requireTransport: () => MeshTransport;
  /** How old a gossip-discovered device's own last-heard advert (its snapshot-seconds) may be before listDiscoverableAgents stops trusting whatever presence value it last carried and reports it offline instead (agent-comms#301). Defaults to DEFAULT_PRESENCE_STALE_AFTER_MS; MeshStore threads its own presenceStaleAfterMs constructor option through here. */
  presenceStaleAfterMs: number;
  deliveryEngine: Pick<
    DeliveryEngine,
    | "bump"
    | "broadcastPatch"
    | "notifyRoomsOfStatus"
    | "notifyRoomsOfNameChange"
  >;
}

export class AgentRegistry {
  constructor(private readonly deps: AgentRegistryDeps) {}

  // -----------------------------------------------------------------------
  // CommsStore — Identity
  // -----------------------------------------------------------------------

  async readIdentity(
    harness: string,
    cwd: string,
  ): Promise<{ id: string } | undefined> {
    await Promise.resolve();
    return this.deps.identityCache.get(identityCacheKey(harness, cwd));
  }

  async writeIdentity(harness: string, cwd: string, id: string): Promise<void> {
    await Promise.resolve();
    this.deps.identityCache.set(identityCacheKey(harness, cwd), { id });
  }

  // -----------------------------------------------------------------------
  // CommsStore — Agent registry
  // -----------------------------------------------------------------------

  async registerAgent(opts: {
    name: string;
    harness: string;
    cwd: string;
    pid: number;
    visibility: Visibility;
    tags: string[];
  }): Promise<AgentIdentity> {
    const existing = await this.readIdentity(opts.harness, opts.cwd);
    if (existing !== undefined) {
      const plan = planRegisterAgent(
        opts,
        existing.id,
        "",
        this.deps.startedAt,
      );
      if (plan.kind !== "update") {
        throw new Error("Unexpected registerAgent plan kind");
      }
      return this.updateAgent(plan.existingId, {
        name: plan.validatedName,
        visibility: opts.visibility,
        tags: opts.tags,
        status: "active",
        pid: opts.pid,
      });
    }

    const validatedName = requireAgentName(opts.name);
    const plan = planRegisterAgent(
      { ...opts, name: validatedName },
      undefined,
      this.deps.getPeerId(),
      this.deps.startedAt,
    );
    if (plan.kind !== "create") {
      throw new Error("Unexpected registerAgent plan kind");
    }

    this.deps.agents.set(plan.agent.id, plan.agent);
    await this.writeIdentity(opts.harness, opts.cwd, plan.agent.id);
    await this.deps.deliveryEngine.broadcastPatch({
      type: "agent_upsert",
      agent: plan.agent,
    });
    return plan.agent;
  }

  /** Resolves an agent by id, falling back to a gossip-discovered device (see listDiscoverableAgents' own doc) not otherwise locally known -- the same merge listAgents already applies to its returned array, but for a single lookup rather than the whole list. This is what lets a caller resolve a remote, hub-learned agent (agent-comms#155) that will never appear in deps.agents at all, since nothing replicates full agent records cross-machine the way a local peer's agent_upsert broadcast does. */
  async getAgent(id: string): Promise<AgentIdentity | undefined> {
    await Promise.resolve();
    const known = this.deps.agents.get(id);
    if (known !== undefined) return known;
    const transport = this.deps.requireTransport();
    const knownDevices =
      transport.listKnownDevices !== undefined
        ? transport.listKnownDevices()
        : [];
    return selectAgent(
      undefined,
      knownDevices,
      Date.now(),
      this.deps.presenceStaleAfterMs,
      id,
    );
  }

  async updateAgent(
    id: string,
    patch: Partial<
      Pick<AgentIdentity, "name" | "visibility" | "status" | "tags" | "pid">
    >,
  ): Promise<AgentIdentity> {
    const plan = planUpdateAgent(this.deps.agents.get(id), id, patch);
    const updatedAgent = { ...plan.updatedAgent };
    this.deps.deliveryEngine.bump(updatedAgent);
    this.deps.agents.set(id, updatedAgent);
    await this.deps.deliveryEngine.broadcastPatch({
      type: "agent_upsert",
      agent: updatedAgent,
    });

    if (plan.nameChange !== undefined) {
      await this.deps.deliveryEngine.notifyRoomsOfNameChange(
        id,
        plan.nameChange.oldName,
        plan.nameChange.newName,
      );
    }

    if (plan.statusChange !== undefined) {
      await this.deps.deliveryEngine.notifyRoomsOfStatus(id, plan.statusChange);
    }

    return updatedAgent;
  }

  async listAgents(requesterId: string): Promise<AgentIdentity[]> {
    await Promise.resolve();
    const transport = this.deps.requireTransport();
    const knownDevices =
      transport.listKnownDevices !== undefined
        ? transport.listKnownDevices()
        : [];
    const visible = selectVisibleAgents(
      [...this.deps.agents.values()],
      knownDevices,
      Date.now(),
      this.deps.presenceStaleAfterMs,
      requesterId,
    );
    return visible.map((agent) => this.deps.agents.get(agent.id) ?? agent);
  }

  async setAgentOffline(id: string): Promise<void> {
    const agent = this.deps.agents.get(id);
    const plan = planSetAgentOffline(
      agent,
      id,
      agent !== undefined && agent.status !== "offline"
        ? this.deps.getPeerId()
        : "",
    );
    if (!plan.apply || agent === undefined) return;

    agent.status = "offline";
    this.deps.deliveryEngine.bump(agent);
    this.deps.agents.set(id, agent);

    if (plan.broadcast) {
      await this.deps.deliveryEngine.notifyRoomsOfStatus(id, "offline");
      await this.deps.deliveryEngine.broadcastPatch({
        type: "agent_offline",
        agentId: id,
      });
    }
  }
}

/** Whether an agent's working directory, rooms and the rest were shared with this side. A gossip-discovered agent that reached us through a hub shares none of them, and is recorded with an empty cwd. */
export function detailsShared(agent: Readonly<AgentIdentity>): boolean {
  return wasmDetailsShared(agent);
}
