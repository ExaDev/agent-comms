/**
 * Cryptography for replicated account issued-grant logs (agent-comms#344), delegated to the sans-IO Rust core (`#509`).
 */

import * as generatedCore from "../../generated/core.js";
import { nodeHost } from "./node-host.js";

/** Byte length of a derived writer log id — a 32-byte DeviceId, indistinguishable from a random peer id to any relay or store without the account key. */
export const WRITER_LOG_ID_BYTES = generatedCore.WRITER_LOG_ID_BYTES;
/** Length of each machine's per-machine writer nonce. */
export const WRITER_NONCE_BYTES = generatedCore.WRITER_NONCE_BYTES;

/** Key material derived from one account's private key: entryKey seals each ledger entry under AES-256-GCM, and writerKey authenticates which writer log ids belong to this account via HMAC-SHA256. */
export type AccountLedgerKeys = generatedCore.CoreAccountLedgerKeys;

/** Derives this account's AES-256-GCM entry key and HMAC-SHA256 writer-log key from its ECDSA private key PEM. */
export function deriveAccountLedgerKeys(
  accountPrivateKeyPem: string,
): AccountLedgerKeys {
  return generatedCore.deriveAccountLedgerKeys(accountPrivateKeyPem);
}

/** Fresh 16-byte random writer nonce generated once per machine on first use. */
export function generateWriterNonce(): Uint8Array<ArrayBuffer> {
  return generatedCore.generateLedgerWriterNonce(nodeHost);
}

/** Derives a writer log id from `keys.writerKey` and a 16-byte `nonce`: 16-byte nonce concatenated with its 16-byte truncated HMAC-SHA256 tag. */
export function writerLogId(
  keys: Readonly<AccountLedgerKeys>,
  nonce: Uint8Array,
): Uint8Array<ArrayBuffer> {
  return generatedCore.writerLogId(keys.entryKey, keys.writerKey, nonce);
}

/** True when `logId` is a valid writer log id authenticated under `keys.writerKey`, checked in constant time. */
export function isWriterLogId(
  keys: Readonly<AccountLedgerKeys>,
  logId: Uint8Array,
): boolean {
  return generatedCore.isWriterLogId(keys.entryKey, keys.writerKey, logId);
}

/** Encrypts `plaintext` with a fresh 12-byte IV using `keys.entryKey`, bound via AAD to `(logId, seq)` so no entry can be moved across logs or sequence positions. */
export function sealLedgerEntry(
  keys: Readonly<AccountLedgerKeys>,
  logId: Uint8Array,
  seq: number,
  plaintext: Uint8Array,
): Uint8Array<ArrayBuffer> {
  return generatedCore.sealLedgerEntry(
    nodeHost,
    keys.entryKey,
    keys.writerKey,
    logId,
    seq,
    plaintext,
  );
}

/** Opens an entry sealed for `(logId, seq)` under `keys.entryKey`, or returns `undefined` if framing, AAD, or authentication fails. */
export function openLedgerEntry(
  keys: Readonly<AccountLedgerKeys>,
  logId: Uint8Array,
  seq: number,
  sealed: Uint8Array,
): Uint8Array<ArrayBuffer> | undefined {
  return generatedCore.openLedgerEntry(
    keys.entryKey,
    keys.writerKey,
    logId,
    seq,
    sealed,
  );
}
