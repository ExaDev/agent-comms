/**
 * Adapts agent-comms' own PeerIdentity into wire-mesh-core's IdentityPort.
 */

import { webcrypto } from "node:crypto";
import { createNodeIdentity } from "wire-mesh-core/adapters/node-identity";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import type { PeerIdentity } from "./identity.js";
import {
  pkcs8DerFromPrivateKey,
  rawPublicKeyFromPrivateKey,
} from "./identity.js";

/** COSE algorithm identifier for ES256 (P-256 + SHA-256). */
const ES256 = -7;

export async function toIdentityPort(
  identity: Readonly<PeerIdentity>,
): Promise<IdentityPort> {
  const privateKeyDer = pkcs8DerFromPrivateKey(identity.privateKey);
  const privateKey = await webcrypto.subtle.importKey(
    "pkcs8",
    privateKeyDer,
    { name: "ECDSA", namedCurve: "P-256" },
    true,
    ["sign"],
  );
  const publicKeyBytes = rawPublicKeyFromPrivateKey(identity.privateKey);
  return createNodeIdentity(privateKey, publicKeyBytes, ES256);
}
