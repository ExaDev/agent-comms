/**
 * Device group membership (agent-comms#161, widened to machines by agent-comms#343), delegated to the sans-IO Rust core (`#502`).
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

/** The one capability a device presents to prove a grouping issuer admitted it. */
export const DEVICE_MEMBER_CAPABILITY = generatedCore.DEVICE_MEMBER_CAPABILITY;

/** A grouping issuer's own group scope path: the issuer's own device-id in hex. */
export function groupPath(issuerDeviceId: Readonly<DeviceId>): string {
  return generatedCore.groupPath(issuerDeviceId);
}

export type DeviceMembershipVerdictReason =
  | TokenVerdictReason
  | "wrong_capability"
  | "wrong_scope_kind"
  | "wrong_scope_path"
  | "wrong_chain_root";

export type DeviceMembershipVerdict =
  | { ok: true; claims: TokenClaims; depth: number }
  | { ok: false; reason: DeviceMembershipVerdictReason };

/** What identifyGroupIssuer reports: the verdict of verifyDeviceMembership, plus the issuer (hex) the token turned out to be rooted at. */
export type GroupIssuerVerdict =
  | { ok: true; issuerHex: string; claims: TokenClaims; depth: number }
  | { ok: false; reason: DeviceMembershipVerdictReason };

export interface VerifyGroupTokenOptions extends Omit<
  VerifyCapabilityTokenOptions,
  "expectedBearer"
> {
  /** The device actually authenticated on the arriving connection (or otherwise known out of band). */
  expectedBearer: DeviceId;
}

export interface VerifyDeviceMembershipOptions extends VerifyGroupTokenOptions {
  /** The grouping issuer (a user principal or a machine) this membership is claimed to belong to. */
  groupIssuerId: DeviceId;
}

/**
 * Verifies a `group:member` capability token against a known issuer.
 */
export async function verifyDeviceMembership(
  token: CapabilityToken,
  options: Readonly<VerifyDeviceMembershipOptions>,
): Promise<DeviceMembershipVerdict> {
  return await generatedCore.verifyDeviceMembership(token, options);
}

/** Verifies a `group:member` token without knowing its issuer beforehand, and reports which issuer it is rooted at. */
export async function identifyGroupIssuer(
  token: CapabilityToken,
  options: Readonly<VerifyGroupTokenOptions>,
): Promise<GroupIssuerVerdict> {
  return await generatedCore.identifyGroupIssuer(token, options);
}
