/**
 * core/room's six verifier obligations (spec/room.cddl), layered on top of verifyCapabilityToken and delegated to the sans-IO Rust core (`#502`).
 */

import type {
  TokenVerdictReason,
  VerifyCapabilityTokenOptions,
} from "wire-mesh-core/domain/tokens";
import type {
  CapabilityToken,
  DeviceId,
  TokenClaims,
} from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";
import type { DelegationPolicy } from "./delegation-policy.js";

/** The one capability that authorises every ordinary room-membership verb (room.send/read/leave/members). */
export const ROOM_MEMBER_CAPABILITY = generatedCore.ROOM_MEMBER_CAPABILITY;

/** room:member's own issuer-side delegation policy (agent-comms#163): unconditionally non-delegable. */
export const ROOM_MEMBER_DELEGATION_POLICY: DelegationPolicy = {
  nonDelegable: new Set([ROOM_MEMBER_CAPABILITY]),
};

export type RoomTokenVerdictReason =
  | TokenVerdictReason
  | "wrong_capability"
  | "wrong_scope_kind"
  | "wrong_scope_path"
  | "wrong_chain_root";

export type RoomTokenVerdict =
  | { ok: true; claims: TokenClaims }
  | { ok: false; reason: RoomTokenVerdictReason };

export interface VerifyRoomTokenOptions extends Omit<
  VerifyCapabilityTokenOptions,
  "expectedBearer"
> {
  /** The peer identity actually authenticated on the arriving connection (obligation 2). */
  expectedBearer: DeviceId;
  /** The room path this request claims to act on (obligation 3). */
  roomPath: string;
}

/**
 * Verifies a `room:member` capability token against all six of core/room's verifier obligations.
 */
export async function verifyRoomToken(
  token: CapabilityToken,
  options: VerifyRoomTokenOptions,
): Promise<RoomTokenVerdict> {
  return await generatedCore.verifyRoomToken(token, options);
}
