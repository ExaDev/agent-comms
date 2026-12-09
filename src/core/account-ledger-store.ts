/**
 * Persistent storage and in-process/cross-process mutual exclusion for one machine's account ledger (agent-comms#344), delegated to the sans-IO Rust core (`#509`).
 */

import { createNodeFsStorage } from "wire-mesh-core/adapters/node-fs-storage";
import type { Clock } from "wire-mesh-core/ports/clock";
import * as generatedCore from "../../generated/core.js";
import { generateWriterNonce } from "./account-ledger-crypto.js";
import {
  AccountLedger,
  type LedgerEntryDamagedError,
} from "./account-ledger.js";
import type { PeerIdentity } from "./identity.js";
import { createFileLedgerLock } from "./ledger-lock.js";
import { nodeHost } from "./node-host.js";
import {
  clearLegacyIssuedGrants,
  loadOrCreateLedgerWriterNonce,
  readLegacyIssuedGrants,
  type UserIdentityOptions,
} from "./user-identity.js";

export interface OpenAccountLedgerOptions {
  /** Where user-identity.json lives; the ledger is kept beside it. */
  userIdentityOptions: Readonly<UserIdentityOptions>;
  /** The account's identity as loadOrCreateUserIdentity returned it. */
  userIdentity: Readonly<PeerIdentity>;
  clock: Clock;
  /** Where an unreadable ledger entry is reported; see AccountLedgerDeps.onDamagedEntry. */
  onDamagedEntry?: ((error: LedgerEntryDamagedError) => void) | undefined;
}

/** The directory an account's ledger is stored in on this machine. Named by the account's device-id, so a machine that imports a different account starts that account's ledger afresh instead of mixing two accounts' logs. */
export function accountLedgerDir(
  userIdentityOptions: Readonly<UserIdentityOptions>,
  principalDeviceId: Uint8Array,
): string {
  return generatedCore.accountLedgerDir(
    nodeHost,
    userIdentityOptions,
    principalDeviceId,
  );
}

/** Opens this machine's account grant ledger: file-backed core/data logs shared by every bridge of the same user on this host, each append serialised across processes so concurrent admits and revocations neither overwrite one another nor step on the sequence counter. Also migrates any grants a pre-ledger build recorded in user-identity.json, once, before the caller relies on listing or revoking. */
export async function openAccountLedger(
  options: Readonly<OpenAccountLedgerOptions>,
): Promise<AccountLedger> {
  const dir = accountLedgerDir(
    options.userIdentityOptions,
    options.userIdentity.deviceId,
  );
  const writerNonce = await loadOrCreateLedgerWriterNonce(
    options.userIdentityOptions,
    generateWriterNonce,
  );
  const ledger = new AccountLedger({
    accountPrivateKey: options.userIdentity.privateKey,
    writerNonce,
    storage: createNodeFsStorage({ dir }),
    lock: createFileLedgerLock(generatedCore.accountLedgerLockFile(dir)),
    clock: options.clock,
    ...(options.onDamagedEntry !== undefined
      ? { onDamagedEntry: options.onDamagedEntry }
      : {}),
  });
  const legacy = readLegacyIssuedGrants(options.userIdentityOptions);
  if (legacy.length > 0) {
    await ledger.recordGrants(legacy);
    await clearLegacyIssuedGrants(options.userIdentityOptions, legacy);
  }
  return ledger;
}
