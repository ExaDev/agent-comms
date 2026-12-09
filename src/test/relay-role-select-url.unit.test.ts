import { describe, expect, it } from "vitest";
import { buildRelayOfferExtension } from "wire-mesh-core/domain/relay-advert";
import type { PeerAdvert } from "wire-mesh-core/generated/protocol";
import { RelayRole } from "../core/relay-role.js";

const DEVICE_ID_HEX_LENGTH = 64;
const DEVICE_ID_BYTES = 32;
const SIGNATURE_BYTES = 64;

const OWN_DEVICE_HEX = "0".repeat(DEVICE_ID_HEX_LENGTH);
const PEER_DEVICE_HEX = "1".repeat(DEVICE_ID_HEX_LENGTH);
const PUBLIC_HUB = "wss://mesh.example.com/";

function makeAdvert(addresses: readonly string[]): PeerAdvert {
  return {
    device: new Uint8Array(DEVICE_ID_BYTES),
    addresses: [],
    "snapshot-seconds": 1,
    "identity-key": { alg: 1, "public-key": new Uint8Array(DEVICE_ID_BYTES) },
    signature: new Uint8Array(SIGNATURE_BYTES),
    ...buildRelayOfferExtension(addresses),
  };
}

function makeRole(
  offersByPeer: ReadonlyMap<string, readonly string[]>,
  localNetworks: readonly string[],
): RelayRole {
  const adverts = new Map<string, PeerAdvert>();
  for (const [deviceHex, addresses] of offersByPeer) {
    adverts.set(deviceHex, makeAdvert(addresses));
  }
  return new RelayRole({
    listenHost: "127.0.0.1",
    ownDeviceHex: OWN_DEVICE_HEX,
    knownDevices: { current: () => adverts },
    machineLocalPeers: { hasPeer: () => false },
    gatewayTrust: { isReachable: () => true },
    readvertise: () => undefined,
    events: {},
    localNetworks: () => localNetworks,
  });
}

describe("RelayRole.selectUrl", () => {
  it("excludes only the failed address on a multi-address offer instead of dropping the whole offer", () => {
    const role = makeRole(
      new Map([
        [
          PEER_DEVICE_HEX,
          [
            "ws://192.168.1.39:36937/",
            "ws://172.18.0.1:36937/",
            "ws://100.123.240.67:36937/",
          ],
        ],
      ]),
      ["10.34.16.10/23"],
    );

    expect(role.selectUrl(PUBLIC_HUB, new Set())).toBe(
      "ws://100.123.240.67:36937/",
    );
    expect(
      role.selectUrl(PUBLIC_HUB, new Set(["ws://100.123.240.67:36937/"])),
    ).toBe("ws://192.168.1.39:36937/");
  });

  it("falls back to the public hub once every offered address is excluded", () => {
    const role = makeRole(
      new Map([
        [
          PEER_DEVICE_HEX,
          ["ws://192.168.1.39:36937/", "ws://100.123.240.67:36937/"],
        ],
      ]),
      ["10.34.16.10/23"],
    );

    expect(
      role.selectUrl(
        PUBLIC_HUB,
        new Set(["ws://100.123.240.67:36937/", "ws://192.168.1.39:36937/"]),
      ),
    ).toBe(PUBLIC_HUB);
  });

  it("keeps a routed off-subnet private address selectable until it fails", () => {
    const role = makeRole(
      new Map([[PEER_DEVICE_HEX, ["ws://10.20.0.3:36937/"]]]),
      ["10.20.0.2/32"],
    );

    expect(role.selectUrl(PUBLIC_HUB, new Set())).toBe("ws://10.20.0.3:36937/");
    expect(role.selectUrl(PUBLIC_HUB, new Set(["ws://10.20.0.3:36937/"]))).toBe(
      PUBLIC_HUB,
    );
  });
});
