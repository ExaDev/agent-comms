/**
 * Joining a machine to an account (agent-comms#344), delegated to the sans-IO Rust core (`#510`).
 */

import { deviceIdToHex } from "wire-mesh-core/domain/device-id";
import type {
  IncomingManageRequest,
  ManageOutcome,
} from "wire-mesh-core/domain/mesh-session";
import * as generatedCore from "../../generated/core.js";
import { openAccountKeyFromInvite } from "./account-bundle.js";
import { openAccountLedger } from "./account-ledger-store.js";
import {
  type ConnectionCodeLedger,
  type GenerateConnectionCodeOptions,
  type RedeemConnectionCodeOptions,
} from "./connection-code.js";
import type { GatewayTrust } from "./gateway-trust.js";
import type { MeshStoreIdentity } from "./mesh-store-shared.js";
import { nodeHost } from "./node-host.js";
import type { MeshTransport } from "./transport.js";
import type { ConnectionCode } from "./types.js";
import { importAccountKey, readAccountContents } from "./user-identity.js";
import { toIdentityPort } from "./wire-mesh-identity.js";

/** The request verb an invite's redeemer sends its issuer (params.verb). */
export const ACCOUNT_JOIN_VERB = generatedCore.ACCOUNT_JOIN_VERB;

/** The outcomes sendRoomRequest gives when this side has no route to the device yet. */
export const NO_ROUTE_CODES: ReadonlySet<string> = new Set(
  generatedCore.NO_ROUTE_CODES,
);

/** How long a join waits for a route to the issuing device to come up. */
export const JOIN_ROUTE_WAIT_MS = generatedCore.JOIN_ROUTE_WAIT_MS;

/** Between attempts to reach the issuing device. */
export const JOIN_ROUTE_RETRY_MS = generatedCore.JOIN_ROUTE_RETRY_MS;

/** What became of an invite: answered with the account key, or expired unanswered. */
export type AccountInviteOutcome = "redeemed" | "expired";

export interface AccountInvite {
  code: ConnectionCode;
  /** Settles once the invite has been answered or has expired, whichever comes first. */
  settled: Promise<AccountInviteOutcome>;
}

export interface AccountJoinDeps {
  requireIdentity: () => MeshStoreIdentity;
  requireTransport: () => MeshTransport;
  getPeerId: () => string;
  connectionCodes: ConnectionCodeLedger;
  gatewayTrust: GatewayTrust;
  /** Re-evaluates whether the store should hold a hub session, after trust changes. */
  reconsiderHub: () => void;
  /** Redeems a connection code the ordinary way and trusts the device it vouches for. */
  redeemConnectionCode: (
    candidate: Readonly<ConnectionCode>,
    options: Readonly<RedeemConnectionCodeOptions>,
  ) => Promise<unknown>;
  /** Labels deviceHex as name in the viewer's own petnames. */
  setPetname: (deviceHex: string, name: string) => string;
  /** Re-attaches the store to the account it now holds. */
  setIdentity: (identity: MeshStoreIdentity) => void;
}

export interface AccountJoinOptions extends RedeemConnectionCodeOptions {
  /** What the issuing person calls this machine. Must satisfy the display-name rules. */
  label?: string;
}

export interface AccountJoinResult {
  /** The account's principal id (hex) this machine now holds. */
  principal: string;
  /** Where the account this machine held before was set aside, when it held a different one. */
  replacedFile?: string;
}

/** Coordinates issuing single-use account invites and redeeming them on a joining machine. */
export class AccountJoin {
  private readonly invites = new generatedCore.AccountInviteTable();
  private readonly settlers = new Map<
    string,
    (outcome: AccountInviteOutcome) => void
  >();

  constructor(private readonly deps: Readonly<AccountJoinDeps>) {}

  /** Issues an account invite vouching for this store's own device, valid for options.ttlMs. */
  async invite(
    options: Readonly<Omit<GenerateConnectionCodeOptions, "now">> = {},
  ): Promise<AccountInvite> {
    const ttlMs = generatedCore.validateInviteTtl(options.ttlMs);
    const { clock } = this.deps.requireIdentity();
    this.pruneExpired();
    const code = await this.deps.connectionCodes.generate(
      this.deps.getPeerId(),
      { ...options, ttlMs, now: clock.now() },
    );
    const settled = new Promise<AccountInviteOutcome>((resolve) => {
      this.invites.register(code.code, code.expiresAt, code.deviceId);
      this.settlers.set(code.code, resolve);
    });
    setTimeout(() => {
      this.pruneExpired();
    }, ttlMs).unref();
    this.trustOwnAccount();
    return { code, settled };
  }

  /** Answers an account.join request with the sealed account key, at most once before expiry. */
  readonly handleJoinRequest = async (
    request: Readonly<IncomingManageRequest>,
  ): Promise<ManageOutcome> => {
    this.pruneExpired();
    const { params } = request.command;
    const step = this.invites.beginRedeem({
      code: "code" in params ? params.code : undefined,
      label: "label" in params ? params.label : undefined,
      machine: "machine" in params ? params.machine : undefined,
    });
    if (step.kind === "error") {
      return Promise.resolve({ result: "error", code: step.code });
    }
    if (step.petname !== undefined) {
      this.deps.setPetname(step.petname.machine, step.petname.label);
    }
    const { userIdentityOptions } = this.deps.requireIdentity();
    const contents = readAccountContents(userIdentityOptions);
    const sealed = this.invites.commitRedeem(
      nodeHost,
      step.code,
      contents.privateKey,
      contents.displayName,
    );
    const settle = this.settlers.get(step.code);
    this.settlers.delete(step.code);
    settle?.("redeemed");
    return Promise.resolve({ result: "ok", sealed });
  };

  /** Drops every invite whose expiry has passed by this store's clock, settling each as expired. */
  private pruneExpired(): void {
    const now = this.deps.requireIdentity().clock.now();
    for (const code of this.invites.pruneExpired(now)) {
      const settle = this.settlers.get(code);
      this.settlers.delete(code);
      settle?.("expired");
    }
  }

  /** Redeems an account invite and makes this machine hold the account it names. */
  async join(
    candidate: Readonly<ConnectionCode>,
    options: Readonly<AccountJoinOptions> = {},
  ): Promise<AccountJoinResult> {
    const { label, ...redeemOptions } = options;
    const named = generatedCore.validateJoinLabel(label);
    const trustedBefore = this.deps.gatewayTrust.isTrusted(candidate.deviceId);
    await this.deps.redeemConnectionCode(candidate, redeemOptions);
    try {
      return await this.takeAccount(candidate, named);
    } catch (error) {
      if (!trustedBefore) {
        this.deps.gatewayTrust.remove(candidate.deviceId);
        this.deps.reconsiderHub();
      }
      throw error;
    }
  }

  /** Fetches the sealed account key from the issuing device and switches this machine to that account. */
  private async takeAccount(
    candidate: Readonly<ConnectionCode>,
    label: string | undefined,
  ): Promise<AccountJoinResult> {
    const outcome = await this.requestAccountKey(candidate, label);
    const sealed = generatedCore.extractSealedInviteReply(
      outcome.result,
      outcome.result === "ok" && typeof outcome.sealed === "string"
        ? outcome.sealed
        : undefined,
      outcome.result === "error" ? outcome.code : undefined,
      outcome.result === "error" ? outcome.message : undefined,
    );
    const contents = openAccountKeyFromInvite(sealed, candidate);
    const current = this.deps.requireIdentity();
    const { identity, replacedFile } = await importAccountKey(
      current.userIdentityOptions,
      contents,
    );
    this.deps.setIdentity({
      ...current,
      userIdentity: await toIdentityPort(identity),
      accountLedger: await openAccountLedger({
        userIdentityOptions: current.userIdentityOptions,
        userIdentity: identity,
        clock: current.clock,
        onDamagedEntry: current.accountLedger.reportDamagedEntry,
      }),
    });
    this.trustOwnAccount();
    const principal = deviceIdToHex(Uint8Array.from(identity.deviceId));
    return replacedFile === undefined
      ? { principal }
      : { principal, replacedFile };
  }

  /** Asks the invite's issuing device for the account key, retrying while no route exists yet. */
  private async requestAccountKey(
    invite: Readonly<ConnectionCode>,
    label: string | undefined,
  ): Promise<ManageOutcome> {
    const { clock, machineIdentity } = this.deps.requireIdentity();
    const labelling =
      label === undefined
        ? {}
        : { label, machine: deviceIdToHex(machineIdentity.deviceId) };
    const deadline = clock.now() + JOIN_ROUTE_WAIT_MS;
    for (;;) {
      const outcome = await this.deps.requireTransport().sendRoomRequest(
        invite.deviceId,
        {
          verb: generatedCore.ACCOUNT_JOIN_CAPABILITY_VERB,
          params: { verb: ACCOUNT_JOIN_VERB, code: invite.code, ...labelling },
        },
        { kind: "node" },
      );
      if (
        !generatedCore.shouldRetryJoinRoute(
          outcome.result,
          outcome.result === "error" ? outcome.code : undefined,
          clock.now(),
          deadline,
        )
      ) {
        return outcome;
      }
      await new Promise<void>((resolve) => {
        setTimeout(resolve, JOIN_ROUTE_RETRY_MS);
      });
    }
  }

  private trustOwnAccount(): void {
    const { userIdentity } = this.deps.requireIdentity();
    this.deps.gatewayTrust.addPrincipal(deviceIdToHex(userIdentity.deviceId));
    this.deps.reconsiderHub();
  }
}
