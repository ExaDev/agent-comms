/**
 * Cryptographic identity generation for mesh peers.
 */

import * as generatedCore from "../../generated/core.js";
import { nodeHost } from "./node-host.js";

/** Self-signed certificate validity. Exported so identity persistence can derive its renewal margin. */
export const CERTIFICATE_VALIDITY_MS = generatedCore.CERTIFICATE_VALIDITY_MS;

export interface PeerIdentity {
  /** PEM-encoded PKCS#8 private key. */
  privateKey: string;
  /** PEM-encoded self-signed X.509 certificate. */
  certificate: string;
  /** SHA-256 fingerprint of the certificate (DER), hex-encoded with colons. */
  fingerprint: string;
  /** SHA-256 of the raw, uncompressed SEC1 public-key point. */
  deviceId: Uint8Array;
}

/**
 * Generate a fresh cryptographic identity: ECDSA P-256 keypair and self-signed X.509 certificate.
 */
export function generateIdentity(): PeerIdentity {
  return generatedCore.generateIdentity(nodeHost);
}

/**
 * Issue a fresh self-signed X.509 certificate for an already-existing EC private key, rather than generating a new key pair.
 */
export function certifyKeyPair(privateKeyPem: string): PeerIdentity {
  return generatedCore.certifyKeyPair(nodeHost, privateKeyPem);
}

/**
 * Compute the SHA-256 fingerprint of a PEM-encoded certificate ("AB:CD:EF:...").
 */
export function getCertificateFingerprint(certificate: string): string {
  return generatedCore.getCertificateFingerprint(certificate);
}

/**
 * Compute the SHA-256 fingerprint of a certificate already presented as raw DER bytes.
 */
export function fingerprintDer(der: Uint8Array): string {
  return generatedCore.fingerprintDer(der);
}

/** The raw, uncompressed SEC1 public-key point (0x04 || X || Y) for a PEM-encoded EC private key. */
export function rawPublicKeyFromPrivateKey(
  privateKeyPem: string,
): Uint8Array<ArrayBuffer> {
  return generatedCore.rawPublicKeyFromPrivateKey(privateKeyPem);
}

/** Canonical PKCS#8 DER bytes for a PEM-encoded EC P-256 private key. */
export function pkcs8DerFromPrivateKey(
  privateKeyPem: string,
): Uint8Array<ArrayBuffer> {
  return generatedCore.pkcs8DerFromPrivateKey(privateKeyPem);
}

/** Derives wire-mesh's own device-id (SHA-256 of the raw, uncompressed SEC1 public-key point) from a PEM-encoded EC private key. */
export function deriveDeviceId(privateKeyPem: string): Uint8Array<ArrayBuffer> {
  return generatedCore.deriveDeviceId(privateKeyPem);
}
