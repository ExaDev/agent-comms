/**
 * ConnectionCode generation and redemption (agent-comms#188), delegated to Rust/Wasm (`#498`)
 * with OpenPGP signing and verification supplied by this TypeScript shell until `#526`.
 */

import * as openpgp from "openpgp";
import * as generatedCore from "../../generated/core.js";
import type { IdentitySlot } from "./identity-store.js";
import { nodeHost } from "./node-host.js";
import type { ConnectionCode } from "./types.js";

/** Default validity window for a generated code absent an explicit ttlMs. */
export const DEFAULT_CONNECTION_CODE_TTL_MS =
  generatedCore.DEFAULT_CONNECTION_CODE_TTL_MS;

/** Every reason ConnectionCodeLedger.redeem can reject a candidate code. */
export type ConnectionCodeInvalidReason =
  generatedCore.CoreConnectionCodeInvalidReason;

const ConnectionCodeErrorClass = generatedCore.ConnectionCodeError;
export type ConnectionCodeError = generatedCore.ConnectionCodeError;
export { ConnectionCodeErrorClass as ConnectionCodeError };

export type GenerateConnectionCodeOptions =
  generatedCore.CoreGenerateConnectionCodeOptions;
export type RedeemConnectionCodeOptions =
  generatedCore.CoreRedeemConnectionCodeOptions;
export type RedeemConnectionCodeResult =
  generatedCore.CoreRedeemConnectionCodeResult;

const openPgpSigner: generatedCore.CoreOpenPgpSigner = {
  signDetached: async (message, privateKeyArmored, passphrase) => {
    let privateKey = await openpgp.readPrivateKey({
      armoredKey: privateKeyArmored,
    });
    if (!privateKey.isDecrypted()) {
      privateKey = await openpgp.decryptKey(
        passphrase === undefined ? { privateKey } : { privateKey, passphrase },
      );
    }
    const unsignedMessage = await openpgp.createMessage({ text: message });
    // openpgp.d.ts's own sign() overloads return a conditional type keyed off T extends WebStream<Data>/NodeWebStream<Data>, which ESLint's type-aware checking can't resolve concretely here even though tsc itself has no trouble with it.
    const signResult: unknown = await openpgp.sign({
      message: unsignedMessage,
      signingKeys: privateKey,
      detached: true,
    });
    if (typeof signResult !== "string") {
      throw new TypeError(
        "openpgp.sign returned a stream rather than an armored string -- unexpected for a non-streaming Message input",
      );
    }
    return signResult;
  },

  verifyDetached: async (message, signatureArmored, publicKeyArmored) => {
    const publicKey = await openpgp.readKey({ armoredKey: publicKeyArmored });
    const fingerprint = publicKey.getFingerprint();
    const pgpMessage = await openpgp.createMessage({ text: message });
    const signature = await openpgp.readSignature({
      armoredSignature: signatureArmored,
    });
    const verificationResult = await openpgp.verify({
      message: pgpMessage,
      signature,
      verificationKeys: publicKey,
    });
    const [sigResult] = verificationResult.signatures;
    if (sigResult === undefined) return { valid: false, fingerprint };
    try {
      await sigResult.verified;
      return { valid: true, fingerprint };
    } catch {
      return { valid: false, fingerprint };
    }
  },
};

/**
 * Generates and redeems ConnectionCode artifacts, enforcing expiry, single-use, and optional OpenPGP signatures.
 */
export class ConnectionCodeLedger {
  private readonly inner: generatedCore.ConnectionCodeLedger;

  constructor(slot?: Readonly<IdentitySlot>) {
    this.inner = new generatedCore.ConnectionCodeLedger(
      nodeHost,
      slot,
      openPgpSigner,
    );
  }

  /** Generates a fresh ConnectionCode vouching for deviceId, optionally signed. */
  async generate(
    deviceId: string,
    options: Readonly<GenerateConnectionCodeOptions> = {},
  ): Promise<ConnectionCode> {
    return await this.inner.generate(deviceId, options);
  }

  /** Validates a candidate ConnectionCode and returns the device-id it vouches for. */
  async redeem(
    candidate: Readonly<ConnectionCode>,
    options: Readonly<RedeemConnectionCodeOptions> = {},
  ): Promise<RedeemConnectionCodeResult> {
    return await this.inner.redeem(candidate, options);
  }
}
