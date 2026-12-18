/**
 * Hub directory admission policy: batch verification cap, negative TTL, FIFO verdict
 * cache, and issuer-trust checks, delegating state and budgeting to `generated/core.js`.
 */

import type { DirectoryEntry } from "wire-mesh-core/domain/mesh-session";
import * as generatedCore from "../../generated/core.js";
import type { GatewayTrustReader, GroupKind } from "./gateway-trust.js";
import type { WireMeshTransportOptions } from "./wire-mesh-transport-options.js";

export const MAX_VERIFICATIONS_PER_BATCH =
  generatedCore.MAX_VERIFICATIONS_PER_BATCH;
export const NEGATIVE_VERDICT_TTL_MS = generatedCore.NEGATIVE_VERDICT_TTL_MS;

/** Dependencies required to evaluate a batch of hub directory entries. */
export interface DirectoryAdmissionDeps {
  gatewayTrust: Readonly<GatewayTrustReader>;
  verifyMembership: WireMeshTransportOptions["verifyMembership"];
}

/** Whether a hub-learned device remains admitted under the current gateway trust set. */
export function staysAdmitted(
  gatewayTrust: Readonly<
    Pick<GatewayTrustReader, "isReachable" | "isTrustedPrincipal">
  >,
  deviceHex: string,
): boolean {
  return generatedCore.staysAdmitted(
    gatewayTrust.isReachable(deviceHex),
    gatewayTrust.isTrustedPrincipal(deviceHex),
  );
}

/** Builds a batch admission filter over hub directory adverts. */
export function directoryAdmission(
  deps: Readonly<DirectoryAdmissionDeps>,
): (entries: readonly DirectoryEntry[]) => Promise<DirectoryEntry[]> {
  const { gatewayTrust, verifyMembership } = deps;
  const state = new generatedCore.WasmDirectoryAdmission();

  const trustedIssuers = (kind: GroupKind): string[] =>
    kind === "principal"
      ? gatewayTrust.listPrincipals()
      : gatewayTrust.listMachines();

  const vouchedFor = async (
    proof: string,
    deviceHex: string,
    kind: GroupKind,
  ): Promise<{ issuer: string; expires: number } | undefined> => {
    if (verifyMembership === undefined) return undefined;
    for (const issuer of trustedIssuers(kind)) {
      try {
        const verdict = await verifyMembership({
          proof,
          deviceHex,
          issuerHex: issuer,
        });
        if (verdict.ok) return { issuer, expires: verdict.expires };
      } catch {
        continue;
      }
    }
    return undefined;
  };

  return async (entries) => {
    const candidates = generatedCore.prepareDirectoryAdmissionEntries(entries);
    const admitted: DirectoryEntry[] = [];
    let budget = MAX_VERIFICATIONS_PER_BATCH;

    for (const [index, entry] of entries.entries()) {
      const candidate = candidates[index];
      if (candidate === undefined) continue;
      const { deviceHex } = candidate;
      if (
        gatewayTrust.isTrusted(deviceHex) ||
        gatewayTrust.isTrustedPrincipal(deviceHex)
      ) {
        admitted.push(entry);
        continue;
      }
      if (verifyMembership === undefined) continue;
      const proofs: readonly {
        kind: GroupKind;
        proof: string | undefined;
      }[] = [
        { kind: "principal", proof: candidate.membershipProof },
        { kind: "machine", proof: candidate.machineProof },
      ];
      let vouched = false;
      for (const { kind, proof } of proofs) {
        if (proof === undefined) continue;
        const decision = state.checkProof(
          kind,
          deviceHex,
          proof,
          gatewayTrust.isVouchedBy(deviceHex, kind),
          Date.now(),
          budget,
        );
        budget = decision.budget;
        if (decision.kind === "cachedAdmitted") {
          vouched = true;
          continue;
        }
        if (decision.kind !== "verify") continue;
        const vouch = await vouchedFor(proof, deviceHex, kind);
        state.recordVerdict(decision.key, vouch !== undefined, Date.now());
        if (vouch !== undefined) {
          gatewayTrust.noteVerifiedMember(
            deviceHex,
            { kind, issuer: vouch.issuer },
            vouch.expires,
          );
          vouched = true;
        }
      }
      if (vouched) admitted.push(entry);
    }
    return admitted;
  };
}
