/**
 * Gossip version extraction and live `version.get` query parsing, delegating to `generated/core.js`.
 */

import * as generatedCore from "../../generated/core.js";
import type { MeshTransport } from "./transport.js";

/** Domain-qualified gossip extension key carrying agent-comms and optional cc-peer versions. */
export const AGENT_COMMS_VERSION_GOSSIP_KEY =
  generatedCore.AGENT_COMMS_VERSION_GOSSIP_KEY;

/** Gossiped version facts advertised under `AGENT_COMMS_VERSION_GOSSIP_KEY`. */
export interface AgentCommsVersionsAdvert {
  agentComms: string;
  ccPeer?: string;
}

/** Reads `deviceId`'s gossiped `wire-mesh-core` version, if known and well-formed. */
export function getPeerWireMeshCoreVersion(
  transport: Readonly<Pick<MeshTransport, "listKnownDevices">>,
  deviceId: string,
): string | undefined {
  if (transport.listKnownDevices === undefined) return undefined;
  return generatedCore.extractPeerWireMeshCoreVersion(
    transport.listKnownDevices(),
    deviceId,
  );
}

/** Reads `deviceId`'s gossiped agent-comms/cc-peer versions, if known and well-formed. */
export function getPeerAgentCommsVersions(
  transport: Readonly<Pick<MeshTransport, "listKnownDevices">>,
  deviceId: string,
): AgentCommsVersionsAdvert | undefined {
  if (transport.listKnownDevices === undefined) return undefined;
  return generatedCore.extractPeerAgentCommsVersions(
    transport.listKnownDevices(),
    deviceId,
  );
}

/** Queries `deviceId` live for its running `wire-mesh-core` version. */
export async function queryPeerVersion(
  transport: Readonly<MeshTransport>,
  deviceId: string,
): Promise<{ version: string } | { error: string }> {
  if (transport.queryVersion === undefined) {
    return {
      error: "this transport does not support querying a peer's version",
    };
  }
  const outcome = await transport.queryVersion(deviceId);
  return generatedCore.parseQueryVersionOutcome(outcome);
}

/** Version readers bound lazily to a transport accessor. */
export function peerVersionReaders(
  requireTransport: () => Readonly<MeshTransport>,
): {
  agentComms: (deviceId: string) => string | undefined;
  ccPeer: (deviceId: string) => string | undefined;
  wireMeshCore: (deviceId: string) => string | undefined;
  query: (deviceId: string) => Promise<{ version: string } | { error: string }>;
} {
  return {
    agentComms: (deviceId) =>
      getPeerAgentCommsVersions(requireTransport(), deviceId)?.agentComms,
    ccPeer: (deviceId) =>
      getPeerAgentCommsVersions(requireTransport(), deviceId)?.ccPeer,
    wireMeshCore: (deviceId) =>
      getPeerWireMeshCoreVersion(requireTransport(), deviceId),
    query: async (deviceId) => queryPeerVersion(requireTransport(), deviceId),
  };
}
