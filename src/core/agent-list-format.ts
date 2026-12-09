/**
 * The list_agents listing's formatting, split out of tool.ts to keep that file under the repo's max-lines cap: the table, the per-agent describe block with rooms and versions, and the machine grouping.
 */

import { renderAgentList as wasmRenderAgentList } from "../../generated/core.js";
import type { Namer } from "./naming.js";
import type { VersionReportStore } from "./version-report-actions.js";
import { getOwnPackageVersion } from "./package-version.js";
import { getWireMeshCoreVersion } from "./wire-mesh-core-version.js";
import type { CommsResult } from "./tool.js";
import type { AgentIdentity } from "./types.js";
import type { AgentDetailsExchange } from "./agent-details.js";

/** What the renderer needs beyond the agents themselves: who is asking, their namer, and the store's optional reads (versions, machines, and the agent-details exchange's cache). */
export interface AgentListFormatStore extends Readonly<
  Pick<
    VersionReportStore,
    | "getPeerAgentCommsVersion"
    | "getPeerWireMeshCoreVersion"
    | "getPeerCcPeerVersion"
  >
> {
  getCcPeerVersion?: (() => string | undefined) | undefined;
  getMachineId?: (() => string | undefined) | undefined;
  listAgentMachines?: (() => Promise<Map<string, string>>) | undefined;
  agentDetailsExchange?: Readonly<Pick<AgentDetailsExchange, "cached">>;
}

/** Renders the whole listing. A trusted remote agent's fetched details (agent-comms#323) stand in for the ones a hub session withholds; a fetch that has not come back yet keeps its not-shared listing until the next call. */
export async function renderAgentList(
  agents: readonly Readonly<AgentIdentity>[],
  opts: Readonly<{
    selfId: string;
    namer: Namer;
    store: Readonly<AgentListFormatStore>;
  }>,
): Promise<CommsResult> {
  const homeDir = process.env.HOME ?? "";
  const agentNamesBesideId: Record<string, string> = {};
  const cachedDetails: Record<
    string,
    { cwd: string; roomPaths: readonly string[] }
  > = {};
  const versions: Record<
    string,
    {
      agentComms?: string | undefined;
      wireMeshCore?: string | undefined;
      ccPeer?: string | undefined;
    }
  > = {};

  for (const a of agents) {
    agentNamesBesideId[a.id] = opts.namer(a.id, {
      selfName: a.name,
      besideFullId: true,
    });
    const asked = opts.store.agentDetailsExchange?.cached(a.id);
    if (asked !== undefined) {
      cachedDetails[a.id] = {
        cwd: asked.cwd,
        roomPaths: asked.rooms.map((r) => r.path),
      };
    }
    const isSelf = a.id === opts.selfId;
    versions[a.id] = {
      agentComms: isSelf
        ? getOwnPackageVersion()
        : opts.store.getPeerAgentCommsVersion?.(a.id),
      wireMeshCore: isSelf
        ? getWireMeshCoreVersion()
        : opts.store.getPeerWireMeshCoreVersion?.(a.id),
      ccPeer: isSelf
        ? opts.store.getCcPeerVersion?.()
        : opts.store.getPeerCcPeerVersion?.(a.id),
    };
  }

  const machinesMap = await opts.store.listAgentMachines?.();
  const ownMachine = opts.store.getMachineId?.();
  const machines =
    machinesMap !== undefined ? Object.fromEntries(machinesMap) : undefined;
  const machineLabels: Record<string, string> = {};
  if (machinesMap !== undefined) {
    for (const machineId of machinesMap.values()) {
      if (!(machineId in machineLabels)) {
        machineLabels[machineId] = opts.namer(machineId);
      }
    }
  }
  if (ownMachine !== undefined && !(ownMachine in machineLabels)) {
    machineLabels[ownMachine] = opts.namer(ownMachine);
  }

  return wasmRenderAgentList({
    agents,
    selfId: opts.selfId,
    homeDir,
    agentNamesBesideId,
    cachedDetails,
    versions,
    machines,
    ownMachine,
    machineLabels,
  });
}
