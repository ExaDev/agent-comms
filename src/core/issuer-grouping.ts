/**
 * Which grouping issuer each known device belongs to, for one kind of issuer: the machine (agent-comms#343, list_agents' machine-grouped output) or the user principal (agent-comms#266), backed by `WasmIssuerGrouping` (`#503`).
 */

import * as generatedCore from "../../generated/core.js";
import {
  readMembershipProof,
  type MembershipProofField,
} from "./gossip-directory.js";
import type { IdentifiedMembershipProof } from "./membership-proof.js";
import type { NameClaimVerdict } from "./name-claim.js";

export interface IssuerGroupingDeps {
  /** Which agent/self field carries the proofs of the issuer kind this grouping places devices under. */
  field: MembershipProofField;
  /** The name claim a peer gossiped for this kind of issuer, read from its advert. */
  readNameClaim: (
    advert: Readonly<Record<string, unknown>>,
  ) => string | undefined;
  /** Every device this side has heard gossip from, with its latest advert. */
  listKnownDevices: () => readonly {
    deviceId: string;
    advert: Readonly<Record<string, unknown>>;
  }[];
  /** Identifies which issuer a proof shows vouching for a device (MembershipProofs.identify). */
  identify: (
    claim: Readonly<{ proof: string; deviceHex: string }>,
  ) => Promise<IdentifiedMembershipProof>;
  /** This device's own id (hex). */
  getPeerId: () => string;
  /** This device's own issuer's id (hex), undefined before the store's identity is attached. */
  getOwnIssuerId: () => string | undefined;
  /** Where a proof that could not be identified at all (identify rejected) is reported. */
  onError: (error: Error) => void;
  /** Verifies a gossiped name claim about subject (name-claim.ts's verifyNameClaim, as this node sees it). */
  verifyName: (
    claim: Readonly<{ claim: string; subject: string }>,
  ) => Promise<NameClaimVerdict>;
  /** This device's own issuer's name, read locally. */
  getOwnName: () => string | undefined;
}

export class IssuerGrouping {
  private readonly core: generatedCore.WasmIssuerGrouping;

  constructor(private readonly deps: Readonly<IssuerGroupingDeps>) {
    this.core = new generatedCore.WasmIssuerGrouping(deps.field);
  }

  /** The issuer (hex) of each device this side can place under one, keyed by device id. */
  async issuersByDevice(): Promise<Map<string, string>> {
    const issuers = new Map<string, string>();
    const own = this.deps.getOwnIssuerId();
    if (own === undefined) return issuers;
    issuers.set(this.deps.getPeerId(), own);
    for (const { deviceId, advert } of this.deps.listKnownDevices()) {
      if (issuers.has(deviceId)) continue;
      const proof = readMembershipProof(advert, this.deps.field);
      if (proof === undefined) continue;
      const issuer = await this.issuerFor(proof, deviceId);
      if (issuer !== undefined) issuers.set(deviceId, issuer);
    }
    return issuers;
  }

  /** The self display name of each issuer this side can place a device under, keyed by issuer id. */
  async issuerNames(): Promise<Map<string, string>> {
    const names = new Map<string, string>();
    const issuers = await this.issuersByDevice();
    const own = this.deps.getOwnIssuerId();
    const ownName = this.deps.getOwnName();
    if (own !== undefined && ownName !== undefined) names.set(own, ownName);
    for (const { deviceId, advert } of this.deps.listKnownDevices()) {
      const issuer = issuers.get(deviceId);
      if (issuer === undefined || names.has(issuer)) continue;
      const claim = this.deps.readNameClaim(advert);
      if (claim === undefined) continue;
      const name = await this.nameFor(claim, issuer);
      if (name !== undefined) names.set(issuer, name);
    }
    return names;
  }

  private async nameFor(
    claim: string,
    subject: string,
  ): Promise<string | undefined> {
    const cached = this.core.lookupName(claim, subject, Date.now());
    if (cached.hit) {
      return cached.name;
    }
    const verdict = await this.deps.verifyName({ claim, subject });
    this.core.rememberName(
      claim,
      subject,
      verdict.ok ? verdict.name : undefined,
      verdict.ok ? verdict.expires : Number.POSITIVE_INFINITY,
    );
    return verdict.ok ? verdict.name : undefined;
  }

  private async issuerFor(
    proof: string,
    deviceHex: string,
  ): Promise<string | undefined> {
    const cached = this.core.lookupVerdict(proof, deviceHex, Date.now());
    if (cached.hit) {
      return cached.issuer;
    }
    let verdict: IdentifiedMembershipProof;
    try {
      verdict = await this.deps.identify({ proof, deviceHex });
    } catch (err) {
      this.deps.onError(
        new Error(this.core.errorMessageFor(deviceHex), {
          cause: err,
        }),
      );
      return undefined;
    }
    this.core.rememberVerdict(
      proof,
      deviceHex,
      verdict.ok ? verdict.issuerHex : undefined,
      verdict.ok ? verdict.expires : Number.POSITIVE_INFINITY,
    );
    return verdict.ok ? verdict.issuerHex : undefined;
  }
}
