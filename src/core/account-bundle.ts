/**
 * The account key in transit (agent-comms#344), delegated to the sans-IO Rust core (`#498`).
 */

import * as generatedCore from "../../generated/core.js";
import { nodeHost } from "./node-host.js";

/** The text an exported bundle starts with, so a file can be recognised for what it is before any decryption is attempted. */
export const ACCOUNT_BUNDLE_PREFIX = generatedCore.ACCOUNT_BUNDLE_PREFIX;

/** The shortest passphrase an export accepts, counted in UTF-16 code units. */
export const MIN_ACCOUNT_PASSPHRASE_LENGTH =
  generatedCore.MIN_ACCOUNT_PASSPHRASE_LENGTH;

/** What an account export or a join carries: the PEM private key and the name the account asserts for itself, if it has one. */
export type AccountContents = generatedCore.CoreAccountContents;

/** The fields of an account invite both ends know: the invite's own single-use nonce is the secret, and the expiry and issuing device are bound in so a sealed key cannot be replayed under a different invite. */
export type AccountInviteSecret = generatedCore.CoreAccountInviteSecret;

/** Seals the account's contents under a passphrase, as one line of text. Throws WEAK_PASSPHRASE for a passphrase shorter than MIN_ACCOUNT_PASSPHRASE_LENGTH. */
export function sealAccountBundle(
  contents: Readonly<AccountContents>,
  passphrase: string,
): string {
  return generatedCore.sealAccountBundle(nodeHost, contents, passphrase);
}

/** The account contents a bundle holds. Throws INVALID_BUNDLE for text that is not a bundle this build can read and WRONG_PASSPHRASE when the passphrase does not open it. */
export function openAccountBundle(
  bundle: string,
  passphrase: string,
): AccountContents {
  return generatedCore.openAccountBundle(bundle, passphrase);
}

/** Seals the account's contents for the machine redeeming `invite`. */
export function sealAccountKeyForInvite(
  contents: Readonly<AccountContents>,
  invite: Readonly<AccountInviteSecret>,
): string {
  return generatedCore.sealAccountKeyForInvite(nodeHost, contents, invite);
}

/** The account contents sealed for `invite`. Throws INVALID_BUNDLE when the text does not open under that invite. */
export function openAccountKeyFromInvite(
  sealed: string,
  invite: Readonly<AccountInviteSecret>,
): AccountContents {
  return generatedCore.openAccountKeyFromInvite(sealed, invite);
}
