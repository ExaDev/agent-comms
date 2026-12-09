/**
 * Receiver-side verification of a `dm:send` capability token (agent-comms#162), delegated to the sans-IO Rust core (`#502`).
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

/** The one capability a user principal issues to admit a device into its own DM-communication scope (agent-comms#162). */
export const DM_SEND_CAPABILITY = generatedCore.DM_SEND_CAPABILITY;

/** The scope kind a dm:send grant's own scope always carries. */
export const DM_SEND_SCOPE_KIND = generatedCore.DM_SEND_SCOPE_KIND;

export type DmSendTokenVerdictReason =
  | TokenVerdictReason
  | "wrong_capability"
  | "wrong_scope_kind"
  | "wrong_scope_path"
  | "wrong_chain_root";

export type DmSendTokenVerdict =
  | { ok: true; claims: TokenClaims }
  | { ok: false; reason: DmSendTokenVerdictReason };

export interface VerifyDmSendTokenOptions extends Omit<
  VerifyCapabilityTokenOptions,
  "expectedBearer"
> {
  /** The peer identity actually authenticated on the arriving connection. */
  expectedBearer: DeviceId;
  /** This receiving node's own user-principal device-id. */
  userPrincipalDeviceId: DeviceId;
}

/**
 * Verifies a `dm:send` capability token against the receiver's own user-principal identity.
 */
export async function verifyDmSendToken(
  token: CapabilityToken,
  options: Readonly<VerifyDmSendTokenOptions>,
): Promise<DmSendTokenVerdict> {
  return await generatedCore.verifyDmSendToken(token, options);
}
