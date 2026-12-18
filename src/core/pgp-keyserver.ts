/**
 * Fetches an armored OpenPGP public key from keys.openpgp.org's Verifying Key Server (VKS) HTTPS API by exact fingerprint (agent-comms#188), delegated to Rust/Wasm (`#498`).
 */

import * as generatedCore from "../../generated/core.js";

/** The minimal fetch shape this module calls — a single URL argument returning a Response. */
export type FetchLike = generatedCore.CoreFetchLike;

/**
 * Fetches the armored public key for `fingerprint` from keys.openpgp.org. Throws if the lookup fails (not found, network error, non-2xx response).
 */
export async function fetchPgpPublicKeyByFingerprint(
  fingerprint: string,
  fetchImpl: FetchLike = fetch,
): Promise<string> {
  return await generatedCore.fetchPgpPublicKeyByFingerprint(
    fingerprint,
    fetchImpl,
  );
}
