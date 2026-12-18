/**
 * list_agents' machine grouping (agent-comms#343), delegated to the Rust/Wasm
 * core module (`generated/`).
 */

import { groupAgentsByMachine as wasmGroupAgentsByMachine } from "../../generated/core.js";
import type { AgentIdentity } from "./types.js";
import type { Namer } from "./naming.js";

/** One run of listed agents and the heading above it; no heading when nothing is grouped at all. */
export interface AgentGroup {
  heading: string | undefined;
  agents: AgentIdentity[];
}

/**
 * agents grouped by machine, keeping the agents' listed order and naming each
 * machine heading via `namer`.
 */
export function groupAgentsByMachine(
  agents: readonly AgentIdentity[],
  machines: ReadonlyMap<string, string> | undefined,
  ownMachine: string | undefined,
  namer: Namer,
): AgentGroup[] {
  const byId = new Map<string, AgentIdentity[]>();
  for (const agent of agents) {
    const bucket = byId.get(agent.id);
    if (bucket === undefined) byId.set(agent.id, [agent]);
    else bucket.push(agent);
  }
  const grouped = wasmGroupAgentsByMachine(
    agents.map((agent) => agent.id),
    machines ?? null,
    ownMachine ?? null,
    namer,
  );
  return grouped.map((group) => ({
    heading: group.heading,
    agents: group.agents.flatMap((id) => {
      const next = byId.get(id)?.shift();
      return next === undefined ? [] : [next];
    }),
  }));
}
