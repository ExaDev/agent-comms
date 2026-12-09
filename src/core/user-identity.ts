/**
 * Persistent user-principal identity: a single keypair scoped to this machine account, stored at ~/.agent-comms/user-identity.json.
 */

import * as generatedCore from "../../generated/core.js";
import type { AccountContents } from "./account-bundle.js";
import type { PeerIdentity } from "./identity.js";
import { nodeHost } from "./node-host.js";

export interface UserIdentityOptions {
  /** Directory override for tests; defaults to ~/.agent-comms. */
  dir?: string;
}

/** The directory the user identity and every other per-account file on this machine live in. */
export function userIdentityDir(
  options?: Readonly<UserIdentityOptions>,
): string {
  return generatedCore.userIdentityDir(nodeHost, options);
}

/** Loads the persisted user-principal identity, creating it on first use. */
export function loadOrCreateUserIdentity(
  options?: Readonly<UserIdentityOptions>,
): PeerIdentity {
  return generatedCore.loadOrCreateUserIdentity(nodeHost, options);
}

/** This machine's writer nonce for the account ledger, generated and persisted on first use. */
export async function loadOrCreateLedgerWriterNonce(
  options: Readonly<UserIdentityOptions> | undefined,
  generate: () => Uint8Array,
): Promise<Uint8Array<ArrayBuffer>> {
  return generatedCore.loadOrCreateLedgerWriterNonce(
    nodeHost,
    options,
    generate,
  );
}

/** One grant a build before the replicated ledger recorded in user-identity.json. */
export interface LegacyIssuedGrant {
  kind: "device" | "dm";
  subject: string;
  tokenId: Uint8Array<ArrayBuffer>;
}

/** Every issued grant a pre-ledger build left in user-identity.json, still waiting to be migrated into the replicated ledger. */
export function readLegacyIssuedGrants(
  options: Readonly<UserIdentityOptions> | undefined,
): LegacyIssuedGrant[] {
  return generatedCore.readLegacyIssuedGrants(nodeHost, options);
}

/** Removes exactly the given legacy grants from user-identity.json once they are in the ledger. */
export async function clearLegacyIssuedGrants(
  options: Readonly<UserIdentityOptions> | undefined,
  migrated: readonly Readonly<LegacyIssuedGrant>[],
): Promise<void> {
  await generatedCore.clearLegacyIssuedGrants(nodeHost, options, migrated);
}

/** The name this account asserts for itself, or undefined when it has none or the account has not been created yet. */
export function loadUserDisplayName(
  options?: Readonly<UserIdentityOptions>,
): string | undefined {
  return generatedCore.loadUserDisplayName(nodeHost, options);
}

/** Sets (or, given undefined, clears) the name this account asserts for itself. */
export async function saveUserDisplayName(
  options: Readonly<UserIdentityOptions> | undefined,
  displayName: string | undefined,
): Promise<void> {
  await generatedCore.saveUserDisplayName(nodeHost, options, displayName);
}

/** What an export or a join carries of the account: its PEM private key and the name it asserts for itself, if any. */
export function readAccountContents(
  options: Readonly<UserIdentityOptions> | undefined,
): AccountContents {
  return generatedCore.readAccountContents(nodeHost, options);
}

/** Where a replaced account's record is kept when a different account is imported over it. */
export function replacedUserIdentityFile(
  options: Readonly<UserIdentityOptions> | undefined,
  replaced: Readonly<PeerIdentity>,
): string {
  return generatedCore.replacedUserIdentityFile(nodeHost, options, replaced);
}

/** Makes this machine hold the account whose contents are given, setting aside any replaced account cleanly. */
export async function importAccountKey(
  options: Readonly<UserIdentityOptions> | undefined,
  contents: Readonly<AccountContents>,
): Promise<{ identity: PeerIdentity; replacedFile?: string }> {
  return generatedCore.importAccountKey(nodeHost, options, contents);
}
