/**
 * A persisted grouping-issuer keypair: one locally generated key per file, shared by user-identity.ts, machine-identity.ts, and identity-store.ts.
 */

import * as generatedCore from "../../generated/core.js";
import type { PeerIdentity } from "./identity.js";
import { nodeHost } from "./node-host.js";

/** The key material every issuer identity file holds. */
export interface StoredIssuerKey {
  privateKey: string;
  certificate: string;
  expiresAt: string;
}

/** Whether value holds the key-material fields every issuer identity record carries. */
export function isStoredIssuerKey(value: unknown): value is StoredIssuerKey {
  return generatedCore.isStoredIssuerKey(value);
}

/** The `code` of the error thrown when an identity file exists but cannot be used. */
export const IDENTITY_RECORD_UNUSABLE = generatedCore.IDENTITY_RECORD_UNUSABLE;

const UnusableIdentityRecordErrorClass =
  generatedCore.UnusableIdentityRecordError;
/** Thrown when an identity file exists but does not hold a record this build can use. */
export type UnusableIdentityRecordError =
  generatedCore.UnusableIdentityRecordError;
export { UnusableIdentityRecordErrorClass as UnusableIdentityRecordError };

/** The file's parsed record, or undefined when the file does not exist. */
export function readIssuerRecord<T>(
  file: string,
  guard: (value: unknown) => value is T,
): T | undefined {
  return generatedCore.readIssuerRecord(nodeHost, file, guard);
}

/** Replaces the file with record in full, owner-only. */
export function writeIssuerRecord(
  file: string,
  record: Readonly<StoredIssuerKey>,
): void {
  generatedCore.writeIssuerRecord(nodeHost, file, record);
}

/** The identity a stored key record describes: the key, its certificate, and the fingerprint and device-id derived from them. */
export function issuerPeerIdentity(
  stored: Readonly<StoredIssuerKey>,
): PeerIdentity {
  return generatedCore.issuerPeerIdentity(stored);
}

/** The key record that persists identity, with a fresh expiry stamp. */
export function issuerKeyRecord(
  identity: Readonly<PeerIdentity>,
): StoredIssuerKey {
  return generatedCore.issuerKeyRecord(nodeHost, identity);
}

/**
 * Loads the issuer identity persisted at file, creating it on first use or renewing in place.
 */
export function loadOrCreateIssuerIdentity(
  file: string,
  guard: (value: unknown) => value is StoredIssuerKey,
): PeerIdentity {
  return generatedCore.loadOrCreateIssuerIdentity(nodeHost, file, guard);
}
