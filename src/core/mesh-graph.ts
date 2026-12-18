/**
 * Mesh topology graph assembly and `path.trace` request/routing delegation
 * backed by `generated/core.js`.
 */

import { tracePath } from "wire-mesh-core/domain/path-trace";
import type {
  AcceptedMeshSession,
  IncomingManageRequest,
  ManageOutcome,
} from "wire-mesh-core/domain/mesh-session";
import type { PeerAdvert } from "wire-mesh-core/generated/protocol";
import {
  computeMeshGraph as wasmComputeMeshGraph,
  handlePathTraceRequest as wasmHandlePathTraceRequest,
  notConnectedTraceResult,
  planTraceMeshPath,
} from "../../generated/core.js";
import type { HubSession } from "./hub-session.js";
import type { RoomRequestOrigin } from "./room-router.js";
import type {
  ConnectionHandle,
  MeshGraph,
  MeshTraceResult,
} from "./transport.js";

/** Assembles a best-effort mesh connection graph from all known gossip adverts. */
export function computeMeshGraph(
  knownDevices: ReadonlyMap<string, Readonly<PeerAdvert>>,
): MeshGraph {
  return wasmComputeMeshGraph([...knownDevices.values()]);
}

/** Sends `path.trace` to `targetDeviceHex` direct when connected, via hub otherwise, or returns `not_connected`. */
export async function traceMeshPath(
  peerSessions: ReadonlyMap<string, AcceptedMeshSession>,
  hub: Readonly<Pick<HubSession, "isConnected" | "tracePath">>,
  targetDeviceHex: string,
  timeoutMs?: number,
): Promise<MeshTraceResult> {
  const directSession = peerSessions.get(targetDeviceHex);
  const route = planTraceMeshPath(directSession !== undefined, hub.isConnected);
  if (route === "direct" && directSession !== undefined) {
    return await tracePath({
      session: directSession,
      clock: { now: () => Date.now() },
      ...(timeoutMs !== undefined ? { timeoutMs } : {}),
    });
  }
  if (route === "hub") {
    return await hub.tracePath(targetDeviceHex, timeoutMs);
  }
  return notConnectedTraceResult();
}

/** Answers an incoming `path.trace` request using the authenticated relay metadata. */
export async function handlePathTraceRequest(
  request: Readonly<IncomingManageRequest>,
  _handle: Readonly<ConnectionHandle>,
  origin?: Readonly<RoomRequestOrigin>,
): Promise<ManageOutcome> {
  await Promise.resolve();
  return wasmHandlePathTraceRequest(
    request.fromDevice !== undefined,
    origin?.relayHubAddress,
  );
}
