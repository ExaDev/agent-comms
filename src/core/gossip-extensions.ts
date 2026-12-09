/**
 * Domain-qualified gossip extension keys, cadence constants, and advert
 * summarisation helpers, delegated to the Rust/Wasm core module (`generated/`).
 */

import * as generatedCore from "../../generated/core.js";
import type { Room } from "./types.js";

export const AGENT_SELF_GOSSIP_KEY = generatedCore.AGENT_SELF_GOSSIP_KEY;
export const DEFAULT_PRESENCE_STALE_AFTER_MS =
  generatedCore.DEFAULT_PRESENCE_STALE_AFTER_MS;
export const HOSTED_ROOMS_GOSSIP_KEY = generatedCore.HOSTED_ROOMS_GOSSIP_KEY;
export const PRESENCE_GOSSIP_KEY = generatedCore.PRESENCE_GOSSIP_KEY;
export const PRESENCE_READVERTISE_INTERVAL_MS =
  generatedCore.PRESENCE_READVERTISE_INTERVAL_MS;

/** The lightweight, gossip-safe shape a room advertises itself under. */
export interface HostedRoomAdvert {
  path: string;
  name: string;
  type: "public" | "private";
  description: string;
}

/** The rooms ownerId itself owns that are worth advertising. */
export function hostedRoomAdverts(
  rooms: ReadonlyMap<string, Room>,
  ownerId: string,
): HostedRoomAdvert[] {
  return generatedCore.hostedRoomAdverts(Array.from(rooms.values()), ownerId);
}

/** What a hub is told about a room: public rooms reduced to their summary. */
export type HostedRoomSummary = Pick<
  HostedRoomAdvert,
  "path" | "name" | "type"
>;

/** A hosted-room advert as read off the wire. */
export type ReceivedHostedRoomAdvert = HostedRoomSummary &
  Partial<Pick<HostedRoomAdvert, "description">>;

/** The rooms that may be advertised through a hub: public ones, reduced to their summary. */
export function summariseHostedRooms(
  rooms: readonly HostedRoomAdvert[],
): HostedRoomSummary[] {
  return generatedCore.summariseHostedRooms([...rooms]);
}

/** What an agent advertises about itself to any peer, a hub included. */
export interface AgentSelfSummary {
  name: string;
  harness: string;
  membership?: string;
  machine?: string;
  machineName?: string;
  principalName?: string;
}

/** What a bridge knows about itself beyond its summary. */
export interface AgentSelfDetails {
  cwd: string;
  pid: number;
  startedAt: string;
  tags: string[];
  subscribedRooms: string[];
}

/** The lightweight, gossip-safe shape an agent advertises itself under. */
export interface AgentSelfAdvert extends AgentSelfSummary, AgentSelfDetails {}

/** An agent advert as read off the wire. */
export type ReceivedAgentSelfAdvert = AgentSelfSummary &
  Partial<AgentSelfDetails>;

/** The part of an advert that is safe to publish through a hub. */
export function summariseAgentSelfAdvert(
  advert: Readonly<AgentSelfAdvert>,
): AgentSelfSummary {
  const raw = generatedCore.summariseAgentSelfAdvert(advert);
  if (raw === undefined) {
    return { name: advert.name, harness: advert.harness };
  }
  const strProp = (key: string): string | undefined => {
    const val = raw[key];
    return typeof val === "string" ? val : undefined;
  };
  const membership = strProp("membership");
  const machine = strProp("machine");
  const machineName = strProp("machineName");
  const principalName = strProp("principalName");
  return {
    name: strProp("name") ?? advert.name,
    harness: strProp("harness") ?? advert.harness,
    ...(membership !== undefined && { membership }),
    ...(machine !== undefined && { machine }),
    ...(machineName !== undefined && { machineName }),
    ...(principalName !== undefined && { principalName }),
  };
}
