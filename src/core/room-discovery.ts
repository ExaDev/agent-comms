/**
 * Reads the rooms other devices advertise as hosted from the transport's gossip
 * aggregation; validation of each entry delegates to `generated/core.js`.
 */

import { isHostedRoomAdvert as wasmIsHostedRoomAdvert } from "../../generated/core.js";
import { HOSTED_ROOMS_GOSSIP_KEY } from "./gossip-extensions.js";
import type { ReceivedHostedRoomAdvert } from "./gossip-extensions.js";
import type { MeshTransport } from "./transport.js";

/** A hosted room together with the device that advertised it. */
export type DiscoveredRoom = ReceivedHostedRoomAdvert & {
  ownerDeviceId: string;
};

/** Narrows an untrusted gossiped value into a ReceivedHostedRoomAdvert. */
export function isHostedRoomAdvert(
  value: unknown,
): value is ReceivedHostedRoomAdvert {
  return wasmIsHostedRoomAdvert(value);
}

/**
 * Every public/private room another device has gossiped as hosted, each tagged
 * with the advertising device.
 */
export function listDiscoveredRooms(
  transport: Readonly<MeshTransport>,
): readonly DiscoveredRoom[] {
  if (transport.listKnownDevices === undefined) return [];
  const result: DiscoveredRoom[] = [];
  for (const { deviceId, advert } of transport.listKnownDevices()) {
    const hosted = advert[HOSTED_ROOMS_GOSSIP_KEY];
    if (!Array.isArray(hosted)) continue;
    for (const candidate of hosted) {
      if (!isHostedRoomAdvert(candidate)) continue;
      result.push({ ...candidate, ownerDeviceId: deviceId });
    }
  }
  return result;
}
