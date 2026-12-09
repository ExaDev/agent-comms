/**
 * Room paths — naming and parsing convention for core/room device-keyed
 * membership, delegated to the Rust/Wasm core module (`generated/`).
 */

import * as generatedCore from "../../generated/core.js";

export const dmRoomPath = generatedCore.dmRoomPath;
export const ownerNamedRoomPath = generatedCore.ownerNamedRoomPath;
export const slugRoomName = generatedCore.slugRoomName;

/** Whether value is a full device-id in its canonical text form: 64 lowercase hex characters. */
export function isDeviceIdHex(value: string): boolean {
  return generatedCore.isDeviceId(value);
}

export type ParsedRoomPath =
  | { kind: "owner-named"; owner: string; localName: string }
  | { kind: "dm"; participants: [string, string] };

/** Parses a room-path back into its owner-named or DM shape. */
export function parseRoomPath(path: string): ParsedRoomPath {
  const parsed = generatedCore.parseRoomPath(path);
  return parsed.kind === "owner-named"
    ? parsed
    : {
        kind: "dm",
        participants: [parsed.participants[0], parsed.participants[1]],
      };
}
