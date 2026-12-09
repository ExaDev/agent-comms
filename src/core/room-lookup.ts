/**
 * Resolves a caller-supplied room identifier against known rooms, delegated to
 * the Rust/Wasm core module (`generated/`).
 */

import { resolveRoomId as wasmResolveRoomId } from "../../generated/core.js";

/** The two fields of a room that name resolution needs. */
export interface RoomRef {
  id: string;
  name: string;
}

/**
 * Resolves `roomIdOrName` against every known room, throwing AMBIGUOUS_ROOM_NAME
 * when multiple distinct rooms share that local name.
 */
export function resolveRoomId(
  candidates: Readonly<Iterable<RoomRef>>,
  roomIdOrName: string,
): string {
  return wasmResolveRoomId(Array.from(candidates), roomIdOrName);
}
