/**
 * The proof a device gossips to show that a grouping issuer vouches for it (agent-comms#266 for the user principal, agent-comms#343 for the machine), delegated to the sans-IO Rust core (`#503`).
 */

import type { Clock } from "wire-mesh-core/ports/clock";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import type { RevocationView } from "wire-mesh-core/domain/revocation-view";
import type { DeviceId } from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";
import { randomId } from "./random-id.js";

/** The longest proof text a receiver will look at. */
export const MAX_MEMBERSHIP_PROOF_LENGTH =
  generatedCore.MAX_MEMBERSHIP_PROOF_LENGTH;

/** How long a minted proof stays valid (15 minutes). */
export const MEMBERSHIP_PROOF_LIFETIME_MS =
  generatedCore.MEMBERSHIP_PROOF_LIFETIME_MS;

export interface MintMembershipProofOptions {
  /** The grouping issuer vouching for the device: the user principal or the machine. */
  issuer: IdentityPort;
  clock: Clock;
  /** The device the proof is for, and the only device it will verify for. */
  deviceId: DeviceId;
}

/** A fresh proof that options.issuer vouches for options.deviceId, as one line of text. Throws MINT_FAILED if the token cannot be minted. */
export async function mintMembershipProof(
  options: Readonly<MintMembershipProofOptions>,
): Promise<string> {
  return await generatedCore.mintMembershipProof({
    ...options,
    tokenId: randomId(),
  });
}

export interface VerifyMembershipProofOptions {
  proof: string;
  /** The device the proof is claimed for: the gossiping device the directory entry names. */
  deviceId: DeviceId;
  /** The issuer (principal or machine) the proof must have been minted by. */
  issuerId: DeviceId;
  /** The verifying node's own identity, clock and revocation view. */
  identity: IdentityPort;
  clock: Clock;
  revocation: RevocationView;
}

export type MembershipProofVerdict =
  { ok: true; expires: number } | { ok: false; reason: string };

/** Whether options.proof shows that options.issuerId vouches for options.deviceId right now. */
export async function verifyMembershipProof(
  options: Readonly<VerifyMembershipProofOptions>,
): Promise<MembershipProofVerdict> {
  return await generatedCore.verifyMembershipProof(options);
}

export type IdentifyMembershipProofOptions = Omit<
  VerifyMembershipProofOptions,
  "issuerId"
>;

export type IdentifiedMembershipProof =
  | { ok: true; issuerHex: string; expires: number }
  | { ok: false; reason: string };

/** Which issuer options.proof shows vouching for options.deviceId right now, learned from the proof itself rather than checked against one already known. */
export async function identifyMembershipProofIssuer(
  options: Readonly<IdentifyMembershipProofOptions>,
): Promise<IdentifiedMembershipProof> {
  return await generatedCore.identifyMembershipProofIssuer(options);
}
