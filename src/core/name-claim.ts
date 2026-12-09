/**
 * A self display name claim (agent-comms#345), delegated to the sans-IO Rust core (`#503`).
 */

import type { Clock } from "wire-mesh-core/ports/clock";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import * as generatedCore from "../../generated/core.js";

/** The longest claim text a receiver will look at. */
export const MAX_NAME_CLAIM_LENGTH = generatedCore.MAX_NAME_CLAIM_LENGTH;

export interface MintNameClaimOptions {
  /** The key naming itself: the claim's subject is its device-id. */
  issuer: IdentityPort;
  clock: Clock;
  /** Must already satisfy parseDisplayName. */
  name: string;
  lifetimeMs: number;
}

/** A fresh claim, as one line of text, that options.issuer calls itself options.name. */
export async function mintNameClaim(
  options: Readonly<MintNameClaimOptions>,
): Promise<string> {
  return await generatedCore.mintNameClaim(options);
}

export interface VerifyNameClaimOptions {
  claim: string;
  /** The device-id (hex) the claim must be about: the machine a proof has already identified. */
  subject: string;
  /** The verifying node's own identity (for signature checks) and clock. */
  identity: IdentityPort;
  clock: Clock;
}

export type NameClaimVerdict =
  { ok: true; name: string; expires: number } | { ok: false; reason: string };

/** Whether options.claim is a current name claim signed by options.subject's own key, and the name it asserts. */
export async function verifyNameClaim(
  options: Readonly<VerifyNameClaimOptions>,
): Promise<NameClaimVerdict> {
  return await generatedCore.verifyNameClaim(options);
}
