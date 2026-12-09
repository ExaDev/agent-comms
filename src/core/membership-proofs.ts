/**
 * A device's own membership proof under one grouping issuer, kept fresh, and the checks for other devices' proofs (agent-comms#266, agent-comms#343), backed by `WasmMembershipProofs` (`#503`).
 */

import type { IdentityPort } from "wire-mesh-core/ports/identity";
import {
  deviceIdFromHex,
  deviceIdToHex,
} from "wire-mesh-core/domain/device-id";
import * as generatedCore from "../../generated/core.js";
import type { MeshStoreIdentity } from "./mesh-store-shared.js";
import {
  identifyMembershipProofIssuer,
  mintMembershipProof,
  verifyMembershipProof,
  type IdentifiedMembershipProof,
  type MembershipProofVerdict,
} from "./membership-proof.js";

/** How often an advertised proof, or a name claim riding beside it, is re-minted. */
export const PROOF_REFRESH_INTERVAL_MS =
  generatedCore.PROOF_REFRESH_INTERVAL_MS;

export interface MembershipProofsDeps {
  /** Throws if the store has no identity yet. */
  getIdentity: () => MeshStoreIdentity;
  /** The issuer this instance mints under, picked out of the store's identity: its user principal or its machine. */
  issuerOf: (identity: Readonly<MeshStoreIdentity>) => IdentityPort;
  /** This device's own id (hex). */
  getPeerId: () => string;
  onError: (error: Error) => void;
}

export class MembershipProofs {
  private readonly core = new generatedCore.WasmMembershipProofs();
  private timer: ReturnType<typeof setInterval> | undefined;

  constructor(private readonly deps: Readonly<MembershipProofsDeps>) {}

  /** This device's current proof, undefined until the first has been minted. */
  current(): string | undefined {
    return this.core.current();
  }

  /** Mints a proof now and again on an interval. A failed mint is reported and retried on the next tick; the previous proof stays until it lapses. */
  start(): void {
    this.stop();
    this.refresh();
    this.timer = setInterval(() => {
      this.refresh();
    }, PROOF_REFRESH_INTERVAL_MS);
    this.timer.unref();
  }

  stop(): void {
    clearInterval(this.timer);
    this.timer = undefined;
  }

  /** Whether a gossiped proof shows that issuerHex vouches for deviceHex, as this node sees it: its own identity, clock and revocation view. */
  async verify(
    claim: Readonly<{ proof: string; deviceHex: string; issuerHex: string }>,
  ): Promise<MembershipProofVerdict> {
    const { identity, clock, revocation } = this.deps.getIdentity();
    return await verifyMembershipProof({
      proof: claim.proof,
      deviceId: deviceIdFromHex(claim.deviceHex),
      issuerId: deviceIdFromHex(claim.issuerHex),
      identity,
      clock,
      revocation,
    });
  }

  /** Whether a gossiped proof shows that deviceHex belongs to the account this store holds. */
  async isAccountMember(
    claim: Readonly<{ proof: string; deviceHex: string }>,
  ): Promise<boolean> {
    const { userIdentity, clock } = this.deps.getIdentity();
    const principal = deviceIdToHex(userIdentity.deviceId);
    const cached = this.core.checkAccountMemberCache(
      claim.deviceHex,
      claim.proof,
      principal,
      clock.now(),
    );
    if (cached !== undefined) return cached;
    const verdict = await this.verify({
      proof: claim.proof,
      deviceHex: claim.deviceHex,
      issuerHex: principal,
    });
    this.core.recordAccountMemberVerdict(
      claim.deviceHex,
      claim.proof,
      principal,
      verdict.ok ? verdict.expires : undefined,
    );
    return verdict.ok;
  }

  /** Which issuer a gossiped proof shows vouching for deviceHex, as this node sees it. */
  async identify(
    claim: Readonly<{ proof: string; deviceHex: string }>,
  ): Promise<IdentifiedMembershipProof> {
    const { identity, clock, revocation } = this.deps.getIdentity();
    return await identifyMembershipProofIssuer({
      proof: claim.proof,
      deviceId: deviceIdFromHex(claim.deviceHex),
      identity,
      clock,
      revocation,
    });
  }

  private refresh(): void {
    if (!this.core.beginRefresh()) return;
    const storeIdentity = this.deps.getIdentity();
    mintMembershipProof({
      issuer: this.deps.issuerOf(storeIdentity),
      clock: storeIdentity.clock,
      deviceId: deviceIdFromHex(this.deps.getPeerId()),
    }).then(
      (proof) => {
        this.core.finishRefreshOk(proof);
      },
      (error: unknown) => {
        this.core.finishRefreshErr();
        this.deps.onError(
          error instanceof Error ? error : new Error(String(error)),
        );
      },
    );
  }
}
