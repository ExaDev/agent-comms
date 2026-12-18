/**
 * Device-to-user membership admission and removal (agent-comms#161), delegated to the sans-IO Rust core (`#502`).
 */

import type { MintVerdict } from "wire-mesh-core/domain/tokens";
import type { RevocationView } from "wire-mesh-core/domain/revocation-view";
import type { Clock } from "wire-mesh-core/ports/clock";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import type {
  DeviceId,
  RevocationEntry,
} from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";
import type { AccountLedger } from "./account-ledger.js";

export interface AdmitDeviceOptions {
  /** The user principal's own identity -- signs the membership grant. */
  userIdentity: IdentityPort;
  /** The account's replicated grant ledger, which records the admission so any machine holding the account key can revoke it. */
  accountLedger: AccountLedger;
  clock: Clock;
  tokenId: Uint8Array<ArrayBuffer>;
  /** The device being admitted. */
  deviceId: DeviceId;
  expires: number;
}

export interface MintGroupMembershipOptions {
  /** The grouping issuer signing the grant: a user principal or a machine. */
  issuer: IdentityPort;
  clock: Clock;
  tokenId: Uint8Array<ArrayBuffer>;
  /** The device being admitted: the grant's bearer. */
  deviceId: DeviceId;
  expires: number;
}

/** The group:member token itself, with no record kept of having issued it. */
export async function mintGroupMembership(
  options: Readonly<MintGroupMembershipOptions>,
): Promise<MintVerdict> {
  return await generatedCore.mintGroupMembership(options);
}

/**
 * Mints deviceId's own group:member grant from the user principal and records the grant's token-id in the account ledger.
 */
export async function admitDevice(
  options: Readonly<AdmitDeviceOptions>,
): Promise<MintVerdict> {
  return await generatedCore.admitDevice(options);
}

/** What removeDevice did: the revocation entries it minted, to broadcast, and how many ledger entries could not be read. */
export interface RemoveDeviceResult {
  entries: RevocationEntry[];
  unreadable: number;
}

export interface RemoveDeviceOptions {
  /** The user principal's own identity -- only the principal that issued a device's membership may revoke it. */
  userIdentity: IdentityPort;
  accountLedger: AccountLedger;
  clock: Clock;
  /** Recorded locally immediately, so this principal's own future verifications see the removal without waiting on gossip. */
  revocation: RevocationView;
  deviceId: DeviceId;
}

/**
 * Revokes every group:member grant for deviceId that the account's ledger holds as outstanding.
 */
export async function removeDevice(
  options: Readonly<RemoveDeviceOptions>,
): Promise<RemoveDeviceResult> {
  return await generatedCore.removeDevice(options);
}
