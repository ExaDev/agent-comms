/**
 * Sub-delegation of a received dm:send grant to one of the recipient principal's own devices (agent-comms#187), delegated to the sans-IO Rust core (`#502`).
 */

import type { MintVerdict } from "wire-mesh-core/domain/tokens";
import type { Clock } from "wire-mesh-core/ports/clock";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import type {
  CapabilityToken,
  DeviceId,
} from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";
import type { AccountLedger } from "./account-ledger.js";

export interface DelegateDmSendToDeviceOptions {
  /** The principal doing the sub-delegating -- must be the same identity the parent grant's own bearer names. */
  userIdentity: IdentityPort;
  /** The account's replicated grant ledger, which records the delegation so any machine holding the account key can revoke it. */
  accountLedger: AccountLedger;
  clock: Clock;
  tokenId: Uint8Array<ArrayBuffer>;
  /** The grant this principal itself was admitted with. */
  parent: CapabilityToken;
  /** The device being delegated to -- one of this principal's own devices. */
  deviceId: DeviceId;
  /** The remote user principal that originally admitted this identity. */
  remoteUserPrincipalDeviceId: DeviceId;
  expires: number;
  /** How many further hops the delegated token itself permits below it -- defaults to 0. */
  delegationsRemaining?: number;
}

/**
 * Mints deviceId's own dm:send delegation from a received grant and records its token-id in the account ledger.
 */
export async function delegateDmSendToDevice(
  options: Readonly<DelegateDmSendToDeviceOptions>,
): Promise<MintVerdict> {
  return await generatedCore.delegateDmSendToDevice(options);
}
