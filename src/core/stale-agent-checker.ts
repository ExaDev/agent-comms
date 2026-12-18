/**
 * StaleAgentChecker: periodic liveness probe, run only by the elected coordinator (agent-comms#341), over every registered agent's own PID, marking a dead process's agent offline and, separately, purging agent records that have sat offline past a fixed threshold. Split out of MeshStore purely to keep mesh-store.ts under the repo's max-lines cap; owns its own probe-interval timer exclusively (nothing outside this class ever reads or writes it).
 */

import {
  PROBE_INTERVAL_MS,
  findDeadActiveAgents,
  findPurgeableOfflineAgents,
} from "../../generated/core.js";
import type { AgentIdentity, AgentStatus, DeliveryEvent } from "./types.js";
import type { MeshStatePatch, PeerInfo } from "./wire-protocol.js";

/** The state and collaborators StaleAgentChecker needs from MeshStore -- the core agent/delivery/peer/identity Maps it reads and mutates directly (shared references into MeshStore's own fields), plus the two DeliveryEngine operations a status change and an offline patch need to broadcast. */
export interface StaleAgentCheckerDeps {
  agents: Map<string, AgentIdentity>;
  deliveryQueues: Map<string, DeliveryEvent[]>;
  peerInfo: Map<string, PeerInfo>;
  notifyRoomsOfStatus: (agentId: string, status: AgentStatus) => Promise<void>;
  broadcastPatch: (patch: MeshStatePatch) => Promise<void>;
  /** Raises an agent's sync revision, so the offline record outranks every snapshot taken while the agent was running. */
  bump: (agent: AgentIdentity) => void;
}

export class StaleAgentChecker {
  private timer: ReturnType<typeof setInterval> | undefined;

  constructor(private readonly deps: StaleAgentCheckerDeps) {}

  /** Starts the periodic probe (while this store holds the elected coordinator role). No-op if already running. */
  start(): void {
    if (this.timer) return;
    this.timer = setInterval(() => {
      void this.probeStaleAgents();
    }, PROBE_INTERVAL_MS);
  }

  /** Stops the periodic probe, if running. */
  stop(): void {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = undefined;
    }
  }

  private async probeStaleAgents(): Promise<void> {
    const { agents, peerInfo, notifyRoomsOfStatus, broadcastPatch, bump } =
      this.deps;
    const deadIds = findDeadActiveAgents([...agents.values()], (pid) =>
      this.isProcessAlive(pid),
    );

    for (const id of deadIds) {
      const agent = agents.get(id);
      if (agent) {
        agent.status = "offline";
        bump(agent);
        agents.set(id, agent);
        await notifyRoomsOfStatus(id, "offline");
      }
      await broadcastPatch({ type: "agent_offline", agentId: id });
      peerInfo.delete(id);
    }

    // Also purge long-offline agents to prevent indefinite accumulation.
    const purgeIds = findPurgeableOfflineAgents(
      [...agents.values()],
      Date.now(),
    );
    for (const id of purgeIds) this.forget(id);
  }

  /** Forgets everything the store holds for an agent: its record, its peer entry and its queued deliveries. */
  forget(agentId: string): void {
    this.deps.agents.delete(agentId);
    this.deps.peerInfo.delete(agentId);
    this.deps.deliveryQueues.delete(agentId);
  }

  private isProcessAlive(pid: number): boolean {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  }
}
