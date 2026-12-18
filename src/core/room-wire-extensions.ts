/**
 * Room-state and inviter-agent wire extensions riding room.join / room.members /
 * room.invite open extension tails, delegated to the Rust/Wasm core module (`generated/`).
 */

import {
  inviterAgentExtension as wasmInviterAgentExtension,
  parseInviterAgentExtension as wasmParseInviterAgentExtension,
  parseRoomStateExtension as wasmParseRoomStateExtension,
  roomStateExtension as wasmRoomStateExtension,
} from "../../generated/core.js";
import type { AgentIdentity, Room, RoomType } from "./types.js";

/** Room metadata riding room-join-ok/room-members-ok open extension tail. */
export function roomStateExtension(room: Readonly<Room> | undefined): {
  "room-state"?: { name: string; description: string; type: RoomType };
} {
  return wasmRoomStateExtension(
    room === undefined
      ? undefined
      : {
          name: room.name,
          description: room.description,
          type: room.type,
        },
  );
}

/** Receiving-side counterpart of roomStateExtension. */
export function parseRoomStateExtension(
  value: unknown,
): { name: string; description: string; type: RoomType } | undefined {
  return wasmParseRoomStateExtension(value);
}

/** The inviter's own display name and cwd, riding room-invite open extension tail. */
export function inviterAgentExtension(inviter: Readonly<AgentIdentity>): {
  "inviter-agent": { name: string; cwd: string };
} {
  return wasmInviterAgentExtension({
    name: inviter.name,
    cwd: inviter.cwd,
  });
}

/** Receiving-side counterpart of inviterAgentExtension. */
export function parseInviterAgentExtension(
  value: unknown,
): { name: string; cwd: string } | undefined {
  return wasmParseInviterAgentExtension(value);
}
