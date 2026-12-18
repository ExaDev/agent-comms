/**
 * Trusted-peer `agent.details` verb handler, parser, cache, and background refresh,
 * delegating pure logic to `generated/core.js`.
 */

import type { ManageOutcome } from "wire-mesh-core/domain/mesh-session";
import * as generatedCore from "../../generated/core.js";
import type { HostedRoomAdvert } from "./gossip-extensions.js";
import type { RoomVerbHandler } from "./room-router.js";
import type { MeshTransport } from "./transport.js";
import type { AgentIdentity } from "./types.js";

export const AGENT_DETAILS_VERB = generatedCore.AGENT_DETAILS_VERB;
export const AGENT_DETAILS_CAPABILITY_VERB =
  generatedCore.AGENT_DETAILS_CAPABILITY_VERB;

/** One room entry carried inside an `agent.details` response. */
export interface AgentDetailsRoom {
  path: string;
  name: string;
  description: string;
}

/** Private agent details withheld from untrusted hub listings. */
export interface AgentDetails {
  cwd: string;
  tags: readonly string[];
  rooms: readonly AgentDetailsRoom[];
}

/** Collaborators required by `agentDetailsVerbHandler`. */
export interface AgentDetailsDeps {
  details: () => AgentDetails | undefined;
  isTrusted: (deviceHex: string) => boolean;
}

/** Answers incoming `agent.details` requests after verifying requester device trust. */
export function agentDetailsVerbHandler(
  deps: Readonly<AgentDetailsDeps>,
): RoomVerbHandler {
  return async (request, handle) => {
    await Promise.resolve();
    const requesterHex =
      request.fromDevice !== undefined
        ? generatedCore.bytesToHex(request.fromDevice)
        : handle.id;
    const trusted = deps.isTrusted(requesterHex);
    return generatedCore.handleAgentDetailsRequest(
      trusted,
      trusted ? deps.details() : undefined,
    );
  };
}

/** Narrows a manage outcome into `AgentDetails`, or `undefined` when refused/malformed. */
export function parseAgentDetails(
  outcome: Readonly<ManageOutcome>,
): AgentDetails | undefined {
  return generatedCore.parseAgentDetails(outcome);
}

/** Retains fetched details for trusted remote peers across listings. */
export class AgentDetailsCache {
  private readonly inner = new generatedCore.WasmAgentDetailsCache();

  set(agentId: string, details: Readonly<AgentDetails>): void {
    this.inner.set(agentId, details);
  }

  get(agentId: string): Readonly<AgentDetails> | undefined {
    return this.inner.get(agentId);
  }

  retain(agentIds: ReadonlySet<string>): void {
    this.inner.retain([...agentIds]);
  }
}

/** Builds this bridge's own `AgentDetails` payload. */
export function ownAgentDetailsOf(
  agent: Readonly<Pick<AgentIdentity, "cwd" | "tags">>,
  hostedRooms: readonly Readonly<HostedRoomAdvert>[],
): AgentDetails {
  return generatedCore.ownAgentDetailsOf(agent.cwd, agent.tags, hostedRooms);
}

/** Collaborators required by `AgentDetailsExchange`. */
export interface AgentDetailsExchangeDeps {
  selfAgent: () => Readonly<Pick<AgentIdentity, "cwd" | "tags">> | undefined;
  hostedRooms: () => readonly Readonly<HostedRoomAdvert>[];
  isTrusted: (deviceHex: string) => boolean;
  requireTransport: () => Readonly<Pick<MeshTransport, "sendRoomRequest">>;
}

/** Combines the inbound `agent.details` handler with outbound background fetching. */
export class AgentDetailsExchange {
  private readonly cache = new AgentDetailsCache();
  readonly handler: RoomVerbHandler;

  constructor(private readonly deps: Readonly<AgentDetailsExchangeDeps>) {
    this.handler = agentDetailsVerbHandler({
      details: () => {
        const agent = deps.selfAgent();
        return agent === undefined
          ? undefined
          : ownAgentDetailsOf(agent, deps.hostedRooms());
      },
      isTrusted: deps.isTrusted,
    });
  }

  refresh(
    agents: readonly Readonly<AgentIdentity>[],
    selfPeerId: string,
  ): void {
    const { shown, toFetch } = generatedCore.planAgentDetailsRefresh(
      agents,
      selfPeerId,
      (id) => this.deps.isTrusted(id),
    );
    for (const agentId of toFetch) {
      void this.fetch(agentId);
    }
    this.cache.retain(new Set(shown));
  }

  cached(agentId: string): Readonly<AgentDetails> | undefined {
    return this.cache.get(agentId);
  }

  private async fetch(agentId: string): Promise<void> {
    const deadline = Date.now() + generatedCore.DETAILS_ROUTE_WAIT_MS;
    for (;;) {
      let outcome: ManageOutcome;
      try {
        outcome = await this.deps.requireTransport().sendRoomRequest(
          agentId,
          {
            verb: AGENT_DETAILS_CAPABILITY_VERB,
            params: { verb: AGENT_DETAILS_VERB },
          },
          { kind: "node" },
        );
      } catch {
        return;
      }
      const details = parseAgentDetails(outcome);
      if (details !== undefined) {
        this.cache.set(agentId, details);
        return;
      }
      if (
        !generatedCore.isTransientDetailsOutcome(outcome) ||
        Date.now() >= deadline
      ) {
        return;
      }
      await new Promise<void>((resolve) => {
        setTimeout(resolve, generatedCore.DETAILS_ROUTE_RETRY_MS);
      });
    }
  }
}
