/**
 * Relay selection (agent-comms#342), delegated to the Rust/Wasm core module
 * (`generated/`).
 */

import { selectRelay as wasmSelectRelay } from "../../generated/core.js";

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
}

/** Picks the relay to hold this store's hub session over. */
export function selectRelay(
  input: Readonly<RelaySelectionInput>,
): SelectedRelay {
  const trusted = Array.from(
    new Set(
      input.offers
        .map((offer) => offer.deviceHex)
        .filter((hex) => input.isTrusted(hex)),
    ),
  );
  const selected = wasmSelectRelay({
    offers: input.offers,
    own: input.ownDeviceHex,
    publicHub: input.publicHubUrl,
    trusted,
  });
  return {
    url: selected.url,
    tier: selected.tier,
    ...(selected.deviceHex !== undefined && { deviceHex: selected.deviceHex }),
  };
}
