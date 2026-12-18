/**
 * GatewayTrust -- the cross-machine trust boundary (agent-comms#156, #186, #187, #266, #343), delegated to the sans-IO Rust core (`#498`).
 */

import type { Clock } from "wire-mesh-core/ports/clock";
import * as generatedCore from "../../generated/core.js";
import type { IdentitySlot } from "./identity-store.js";
import {
  gatewayTrustStamp,
  loadGatewayTrust,
  saveGatewayTrust,
} from "./identity-store.js";

/** How long a read decision may rest on the last look at the trust file before the file is looked at again. */
export const TRUST_FILE_RECHECK_INTERVAL_MS =
  generatedCore.TRUST_FILE_RECHECK_INTERVAL_MS;

/** The read-only slice of GatewayTrust every consumer of the trust boundary needs. */
export type GatewayTrustReader = Pick<
  GatewayTrust,
  | "isTrusted"
  | "isReachable"
  | "isVouchedBy"
  | "hasAny"
  | "isTrustedPrincipal"
  | "isTrustedFor"
  | "listPrincipals"
  | "listMachines"
  | "noteVerifiedMember"
>;

/** Which kind of grouping issuer vouches for a device: its user principal or its machine. */
export type GroupKind = generatedCore.CoreGroupKind;

/** A grouping issuer that vouched for a device: its kind and its device-id (lowercase hex). */
export type Voucher = generatedCore.CoreVoucher;

/** A device reachable only because a trusted issuer vouches for it, and that issuer. */
export type VerifiedMember = generatedCore.CoreVerifiedMember;

/** What a GatewayTrust is built from: where to persist (none for an in-memory boundary) and the clock its trust-file rechecks are paced by. */
export interface GatewayTrustOptions {
  location?: Readonly<Pick<IdentitySlot, "dir" | "dataDir">> | undefined;
  clock?: Clock | undefined;
}

export class GatewayTrust {
  private readonly inner: generatedCore.GatewayTrust;

  /** Constructs the trust boundary, optionally bound to an identity location for persistence (agent-comms#186). */
  constructor(options: Readonly<GatewayTrustOptions> = {}) {
    const location = options.location;
    this.inner = new generatedCore.GatewayTrust({
      clock: options.clock,
      ...(location === undefined
        ? {}
        : {
            backend: {
              stamp: () => gatewayTrustStamp(location),
              load: () => loadGatewayTrust(location),
              save: (trust) => {
                saveGatewayTrust(location, trust);
              },
            },
          }),
    });
  }

  /** Marks a remote device-id (hex, case-insensitive) as trusted. */
  add(deviceHex: string): void {
    this.inner.add(deviceHex);
  }

  /** Withdraws a previously trusted device-id (hex, case-insensitive). */
  remove(deviceHex: string): void {
    this.inner.remove(deviceHex);
  }

  /** Every currently trusted device-id, lowercase hex, in insertion order. */
  list(): string[] {
    return this.inner.list();
  }

  /** Whether the given device-id (hex, case-insensitive) is trusted by id: on the bare-device allowlist. */
  isTrusted(deviceHex: string): boolean {
    return this.inner.isTrusted(deviceHex);
  }

  /** Whether this side may merge the device's gossiped directory entry and route requests to it. */
  isReachable(deviceHex: string): boolean {
    return this.inner.isReachable(deviceHex);
  }

  /** Whether the device (hex, case-insensitive) is currently a verified member through a trusted issuer of the given kind. */
  isVouchedBy(deviceHex: string, kind: GroupKind): boolean {
    return this.inner.isVouchedBy(deviceHex, kind);
  }

  /** Records that deviceHex presented a caller-verified membership proof valid until expiresAt (epoch ms). */
  noteVerifiedMember(
    deviceHex: string,
    voucher: Readonly<Voucher>,
    expiresAt: number,
  ): void {
    this.inner.noteVerifiedMember(deviceHex, voucher, expiresAt);
  }

  /** Every device currently reachable because a trusted principal or machine vouches for it. */
  listVerifiedMembers(): VerifiedMember[] {
    return this.inner.listVerifiedMembers();
  }

  /** Marks a remote user-principal device-id (hex, case-insensitive) as trusted. */
  addPrincipal(deviceHex: string): void {
    this.inner.addPrincipal(deviceHex);
  }

  /** Withdraws a previously trusted principal (hex, case-insensitive), and every device reachable only through it. */
  removePrincipal(deviceHex: string): void {
    this.inner.removePrincipal(deviceHex);
  }

  /** Every currently trusted principal device-id, lowercase hex, in insertion order. */
  listPrincipals(): string[] {
    return this.inner.listPrincipals();
  }

  /** Whether the given device-id (hex, case-insensitive) is currently trusted as a user principal. */
  isTrustedPrincipal(deviceHex: string): boolean {
    return this.inner.isTrustedPrincipal(deviceHex);
  }

  /** Marks a remote machine device-id (hex, case-insensitive) as trusted. */
  addMachine(deviceHex: string): void {
    this.inner.addMachine(deviceHex);
  }

  /** Withdraws a previously trusted machine (hex, case-insensitive), and every device reachable only through it. */
  removeMachine(deviceHex: string): void {
    this.inner.removeMachine(deviceHex);
  }

  /** Every currently trusted machine device-id, lowercase hex, in insertion order. */
  listMachines(): string[] {
    return this.inner.listMachines();
  }

  /** Whether a peer is trusted given a verified token's bearer and chain-root device-ids. */
  isTrustedFor(bearerHex: string, rootIssuerHex: string): boolean {
    return this.inner.isTrustedFor(bearerHex, rootIssuerHex);
  }

  /** Whether at least one remote device, principal or machine is currently trusted. */
  hasAny(): boolean {
    return this.inner.hasAny();
  }
}
