/**
 * Relay selection (agent-comms#342): which relay a store's one hub session is held over. The hub is a set rather than a single URL: every relay offer this store has heard (wire-mesh-core's relay-offer gossip extension) plus the configured public hub, ranked by a fixed policy.
 *
 * A direct connection always comes first, and needs nothing here: MeshTransport.sendRoomRequest reaches a device over its direct session whenever one exists and only falls back to the hub session for a device it has no session with. Among relays the order is: a relay served on this machine (offered by a peer this store holds a machine-local session with), then a relay on the local network (a trusted device offering a private or link-local address), then any trusted relay-offering device, then the configured public hub as the fallback.
 *
 * Trust stays deny-by-default: an offer from a device reached only through a hub is considered only when gateway trust admits that device (by id, or through a principal it proves membership of), exactly the check that already decides whether a hub-learned device is reachable at all. A machine-local peer's offer needs no separate trust decision, since that peer is already a full member of this store's local mesh. Relay payloads stay end-to-end encrypted between the two devices using it, so trusting a relay is a decision about availability and metadata, never content. A relay forwards between its own directly connected clients, one hop; nothing here routes through a chain of relays.
 */

import { BlockList, isIPv4, isIPv6 } from "node:net";
import * as os from "node:os";
import { compareCodeUnits } from "./ordering.js";

/** A relay offer this store has heard, with what it knows about the device making it. */
export interface RelayOffer {
  deviceHex: string;
  /** The ws:// or wss:// URLs the device offers relay service at. */
  addresses: readonly string[];
  /** Whether this store holds a machine-local session with the offering device. */
  machineLocal: boolean;
}

/** Which tier of the policy a selected relay came from, most preferred first. */
export type RelayTier = "machine" | "lan" | "trusted" | "public";

export interface SelectedRelay {
  url: string;
  tier: RelayTier;
  /** The offering device, absent for the configured public hub. */
  deviceHex?: string;
}

export interface RelaySelectionInput {
  offers: readonly RelayOffer[];
  /** Gateway trust's reachability check for a device learned only through a hub. */
  isTrusted: (deviceHex: string) => boolean;
  /** This store's own device-id: it never relays through its own offer. */
  ownDeviceHex: string;
  /** The configured public hub, the fallback when no offer qualifies. */
  publicHubUrl: string;
  /** The CIDRs of this host's own network interfaces (localNetworkCidrs). When given, a private or link-local address outside every one of them does not qualify for the `lan` tier and is placed behind non-private addresses in `trusted`, keeping routed private relays (such as a WireGuard peer) reachable as a fallback rather than dropping them straight to the public hub. When absent, every private address counts as local, as before. */
  localNetworks?: readonly string[] | undefined;
}

/** The CIDRs of this host's non-internal interfaces, as os.networkInterfaces reports them: the input selectRelay's localNetworks expects. */
export function localNetworkCidrs(
  interfaces: NodeJS.Dict<os.NetworkInterfaceInfo[]> = os.networkInterfaces(),
): string[] {
  const result: string[] = [];
  for (const addresses of Object.values(interfaces)) {
    for (const address of addresses ?? []) {
      if (!address.internal && address.cidr !== null) result.push(address.cidr);
    }
  }
  return result;
}

/** A BlockList of the given CIDRs, or undefined when none were given (selection then treats every private address as local). Malformed entries are ignored. */
function localNetworkList(
  cidrs: readonly string[] | undefined,
): BlockList | undefined {
  if (cidrs === undefined) return undefined;
  const list = new BlockList();
  for (const cidr of cidrs) {
    const [address, prefix] = cidr.split("/");
    if (address === undefined || prefix === undefined) continue;
    const family = isIPv4(address)
      ? "ipv4"
      : isIPv6(address)
        ? "ipv6"
        : undefined;
    if (family === undefined) continue;
    try {
      list.addSubnet(address, Number(prefix), family);
    } catch {
      // An out-of-range prefix: not a network this host can be judged to be on.
    }
  }
  return list;
}

/** Whether a private host sits on a network this host is on, judged against localNetworks; true when localNetworks was not given. */
function onLocalNetwork(host: string, local: BlockList | undefined): boolean {
  if (local === undefined) return true;
  if (isIPv4(host)) return local.check(host, "ipv4");
  if (isIPv6(host)) return local.check(host, "ipv6");
  return true;
}

/** The private (RFC 1918), IPv4 link-local (RFC 3927), IPv6 unique-local (RFC 4193) and IPv6 link-local ranges: addresses reachable on the local network and nowhere else. */
const LOCAL_NETWORK_RANGES = new BlockList();
LOCAL_NETWORK_RANGES.addRange("10.0.0.0", "10.255.255.255", "ipv4");
LOCAL_NETWORK_RANGES.addRange("172.16.0.0", "172.31.255.255", "ipv4");
LOCAL_NETWORK_RANGES.addRange("192.168.0.0", "192.168.255.255", "ipv4");
LOCAL_NETWORK_RANGES.addRange("169.254.0.0", "169.254.255.255", "ipv4");
LOCAL_NETWORK_RANGES.addRange(
  "fc00::",
  "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
  "ipv6",
);
LOCAL_NETWORK_RANGES.addRange(
  "fe80::",
  "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
  "ipv6",
);

/** Whether a host names a loopback address, which only reaches a relay on this machine. */
function isLoopbackHost(host: string): boolean {
  return host === "localhost" || host === "::1" || host.startsWith("127.");
}

/** Whether a host literal is a private or link-local address: reachable on the local network and nowhere else. A host name is neither, since what it resolves to is not known here. */
function isPrivateHost(host: string): boolean {
  if (isIPv4(host)) return LOCAL_NETWORK_RANGES.check(host, "ipv4");
  if (isIPv6(host)) return LOCAL_NETWORK_RANGES.check(host, "ipv6");
  return false;
}

/** The host a relay URL names, or undefined for an address that is not a ws:// or wss:// URL (which is never dialled). */
function relayHost(address: string): string | undefined {
  if (!/^wss?:\/\//.test(address)) return undefined;
  try {
    // URL keeps an IPv6 literal's brackets in hostname; strip them so isIP recognises it.
    return new URL(address).hostname.replace(/^\[(.*)\]$/, "$1");
  } catch {
    return undefined;
  }
}

interface SelectionPass {
  tier: Exclude<RelayTier, "public">;
  matches: (host: string, local: BlockList | undefined) => boolean;
}

const SELECTION_PASSES: readonly SelectionPass[] = [
  {
    tier: "machine",
    matches: (host) => isLoopbackHost(host),
  },
  {
    tier: "lan",
    matches: (host, local) =>
      isPrivateHost(host) && onLocalNetwork(host, local),
  },
  {
    tier: "trusted",
    matches: (host) => !isLoopbackHost(host) && !isPrivateHost(host),
  },
  {
    tier: "trusted",
    matches: (host) => isPrivateHost(host),
  },
];

/** The best address an offer has for a selection pass, or undefined when it has none that pass accepts. */
function addressFor(
  offer: Readonly<RelayOffer>,
  pass: Readonly<SelectionPass>,
  local: BlockList | undefined,
): string | undefined {
  for (const address of offer.addresses) {
    const host = relayHost(address);
    if (host === undefined) continue;
    if (pass.matches(host, local)) return address;
  }
  return undefined;
}

/** Picks the relay to hold this store's hub session over. Within a tier the lowest device-id wins, so every store that hears the same offers makes the same choice. */
export function selectRelay(
  input: Readonly<RelaySelectionInput>,
): SelectedRelay {
  const eligible = input.offers
    .filter((offer) => offer.deviceHex !== input.ownDeviceHex)
    .toSorted((a, b) => compareCodeUnits(a.deviceHex, b.deviceHex));
  const local = localNetworkList(input.localNetworks);
  for (const pass of SELECTION_PASSES) {
    for (const offer of eligible) {
      const admitted =
        pass.tier === "machine"
          ? offer.machineLocal
          : input.isTrusted(offer.deviceHex);
      if (!admitted) continue;
      const url = addressFor(offer, pass, local);
      if (url !== undefined) {
        return { url, tier: pass.tier, deviceHex: offer.deviceHex };
      }
    }
  }
  return { url: input.publicHubUrl, tier: "public" };
}
