/**
 * Gossip directory merge/prune, extension readers, and periodic re-advertisement,
 * delegating pure logic and privacy filtering to `generated/core.js`.
 */

import type {
  AcceptedMeshSession,
  DirectoryEntry,
} from "wire-mesh-core/domain/mesh-session";
import type { PeerAdvert } from "wire-mesh-core/generated/protocol";
import {
  WasmKnownDevicesIndex,
  buildReadvertiseGossipPayloads,
  deviceIdToHex,
  findPresenceAdvert as wasmFindPresenceAdvert,
  mergeKnownDevicesDecisions,
  readMembershipProof as wasmReadMembershipProof,
  readNameClaim as wasmReadNameClaim,
  shouldStartGossipInterval,
} from "../../generated/core.js";
import type { AgentSelfAdvert, HostedRoomAdvert } from "./gossip-extensions.js";
import type { HubSession } from "./hub-session.js";
import { getOwnPackageVersion } from "./package-version.js";
import type { TransportEvents } from "./transport.js";
import type { AgentStatus } from "./types.js";

/** Merges one directory snapshot into `knownDevices` keeping fresher (`>=`) adverts. */
export function mergeKnownDevices(
  knownDevices: Map<string, PeerAdvert>,
  directory: readonly DirectoryEntry[],
): void {
  const existing: [string, number][] = [];
  for (const [hex, advert] of knownDevices) {
    existing.push([hex, advert["snapshot-seconds"]]);
  }
  const { deviceHexes, acceptedIndices } = mergeKnownDevicesDecisions(
    existing,
    directory,
  );
  for (const idx of acceptedIndices) {
    const hex = deviceHexes[idx];
    const entry = directory[idx];
    if (hex !== undefined && entry !== undefined) {
      knownDevices.set(hex, entry.advert);
    }
  }
}

/**
 * Mesh-wide gossip directory retaining local peers permanently and pruning hub-only
 * devices whenever the gateway trust boundary stops admitting them.
 */
export class KnownDevices {
  private readonly adverts = new Map<string, PeerAdvert>();
  private readonly index = new WasmKnownDevicesIndex();

  constructor(private readonly admitted: (deviceHex: string) => boolean) {}

  mergeLocal(directory: readonly DirectoryEntry[]): void {
    const { deviceHexes, acceptedIndices } = this.index.mergeDirectory(
      directory,
      true,
    );
    this.applyAccepted(directory, deviceHexes, acceptedIndices);
  }

  mergeHub(directory: readonly DirectoryEntry[]): void {
    const { deviceHexes, acceptedIndices } = this.index.mergeDirectory(
      directory,
      false,
    );
    this.applyAccepted(directory, deviceHexes, acceptedIndices);
  }

  current(): ReadonlyMap<string, Readonly<PeerAdvert>> {
    const dropped = this.index.pruneUnadmitted((hex) => this.admitted(hex));
    for (const hex of dropped) {
      this.adverts.delete(hex);
    }
    return this.adverts;
  }

  private applyAccepted(
    directory: readonly DirectoryEntry[],
    deviceHexes: readonly string[],
    acceptedIndices: readonly number[],
  ): void {
    for (const idx of acceptedIndices) {
      const hex = deviceHexes[idx];
      const entry = directory[idx];
      if (hex !== undefined && entry !== undefined) {
        this.adverts.set(hex, entry.advert);
      }
    }
  }
}

/** Merges an admitted hub directory into `knownDevices` and announces each device as reachable. */
export function mergeAndAnnounceReachable(
  knownDevices: KnownDevices,
  directory: readonly DirectoryEntry[],
  events: Readonly<Pick<TransportEvents, "onDeviceReachable">>,
): void {
  knownDevices.mergeHub(directory);
  for (const entry of directory) {
    events.onDeviceReachable(deviceIdToHex(entry.device));
  }
}

/** Lists every known device together with its latest full advert. */
export function listKnownDevicesEntries(
  knownDevices: ReadonlyMap<string, Readonly<PeerAdvert>>,
): readonly { deviceId: string; advert: Readonly<PeerAdvert> }[] {
  return Array.from(knownDevices, ([deviceId, advert]) => ({
    deviceId,
    advert,
  }));
}

/** Reads `presence/status` from the matching entry in `directory`. */
export function findPresenceAdvert(
  deviceIdHex: string,
  directory: readonly DirectoryEntry[],
): AgentStatus | undefined {
  return wasmFindPresenceAdvert(deviceIdHex, directory);
}

/** Which issuer proof field to inspect under `agent/self`. */
export type MembershipProofField = "membership" | "machine";

/** Reads an unverified membership proof string from `advert["agent/self"]`. */
export function readMembershipProof(
  advert: Readonly<Record<string, unknown>>,
  field: MembershipProofField,
): string | undefined {
  return wasmReadMembershipProof(advert, field);
}

/** Which issuer name claim field to inspect under `agent/self`. */
export type NameClaimField = "machineName" | "principalName";

/** Reads an unverified name claim string from `advert["agent/self"]`. */
export function readNameClaim(
  advert: Readonly<Record<string, unknown>>,
  field: NameClaimField,
): string | undefined {
  return wasmReadNameClaim(advert, field);
}

/** Subset of session API needed for gossip re-advertisement. */
export type GossipSession = Pick<AcceptedMeshSession, "sendGossipUpdate">;

/** Identifies whether a gossip session belongs to the relay hub. */
export interface HubOwnership {
  ownsSession: (session: Readonly<GossipSession>) => boolean;
}

/** Sends updated presence, rooms, agent/self, versions, and relay-offer extensions across all sessions. */
export function readvertiseGossip(options: {
  allSessions: ReadonlySet<GossipSession>;
  hub: Readonly<HubOwnership>;
  hasAnyTrustedGateway: () => boolean;
  onError: ((error: Error) => void) | undefined;
  getCurrentPresence: (() => AgentStatus | undefined) | undefined;
  getHostedRooms: (() => readonly HostedRoomAdvert[]) | undefined;
  getSelfAgentAdvert: (() => AgentSelfAdvert | undefined) | undefined;
  getCcPeerVersion: (() => string | undefined) | undefined;
  getRelayOffer: () => readonly string[] | undefined;
}): void {
  const status = options.getCurrentPresence?.();
  const selfAgentAdvert = options.getSelfAgentAdvert?.();
  const hostedRooms = options.getHostedRooms?.();
  const ccPeerVersion = options.getCcPeerVersion?.();
  const relayOffer = options.getRelayOffer();
  const { hubExtensions, peerExtensions } = buildReadvertiseGossipPayloads({
    hasAnyTrustedGateway: options.hasAnyTrustedGateway(),
    agentCommsVersion: getOwnPackageVersion(),
    ...(status !== undefined ? { status } : {}),
    ...(selfAgentAdvert !== undefined ? { selfAgentAdvert } : {}),
    ...(hostedRooms !== undefined ? { hostedRooms } : {}),
    ...(ccPeerVersion !== undefined ? { ccPeerVersion } : {}),
    ...(relayOffer !== undefined ? { relayOffer } : {}),
  });
  for (const session of options.allSessions) {
    const viaHub = options.hub.ownsSession(session);
    if (viaHub && hubExtensions === undefined) continue;
    const payload =
      viaHub && hubExtensions !== undefined ? hubExtensions : peerExtensions;
    session.sendGossipUpdate(payload).catch((error: unknown) => {
      options.onError?.(
        error instanceof Error ? error : new Error(String(error)),
      );
    });
  }
}

/** Starts the periodic gossip re-advertisement interval when any source is active. */
export function startGossipInterval(options: {
  allSessions: ReadonlySet<GossipSession>;
  hub: Readonly<Pick<HubSession, "ownsSession">>;
  hasAnyTrustedGateway: () => boolean;
  onError: ((error: Error) => void) | undefined;
  getCurrentPresence: (() => AgentStatus | undefined) | undefined;
  getHostedRooms: (() => readonly HostedRoomAdvert[]) | undefined;
  getSelfAgentAdvert: (() => AgentSelfAdvert | undefined) | undefined;
  getCcPeerVersion: (() => string | undefined) | undefined;
  getRelayOffer: () => readonly string[] | undefined;
  intervalMs: number;
}): ReturnType<typeof setInterval> | undefined {
  if (
    !shouldStartGossipInterval(
      options.getCurrentPresence !== undefined,
      options.getHostedRooms !== undefined,
      options.getSelfAgentAdvert !== undefined,
    )
  ) {
    return undefined;
  }
  const interval = setInterval(() => {
    readvertiseGossip(options);
  }, options.intervalMs);
  interval.unref();
  return interval;
}
