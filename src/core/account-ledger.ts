/**
 * Replicated ledger of grants issued by this account (agent-comms#344), delegated to the sans-IO Rust core (`#509`).
 */

import {
  handleDataEntries,
  handleDataHave,
  handleDataRequest,
  headSeqFor,
  readEntries,
} from "wire-mesh-core/domain/data-sync";
import type { RevocationView } from "wire-mesh-core/domain/revocation-view";
import type {
  DataEntriesFrame,
  DataHaveFrame,
  DataRequestFrame,
  DeviceId,
  RevocationEntry,
} from "wire-mesh-core/generated/protocol";
import type { Clock } from "wire-mesh-core/ports/clock";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import type { KeyValueStorage } from "wire-mesh-core/ports/storage";
import * as generatedCore from "../../generated/core.js";
import type { LedgerLock } from "./ledger-lock.js";
import { nodeHost } from "./node-host.js";

/** Which of the principal's grant kinds an entry is about: a device's own group:member admission (device-membership.ts), or a dm:send grant (room-lifecycle.ts, dm-send-delegation.ts). Each kind is keyed by the grant's bearer, so the two never share a namespace. */
export type IssuedGrantKind = "device" | "dm";

/** An outstanding grant held in the readable part of the account ledger. */
export interface OutstandingGrant {
  tokenId: Uint8Array<ArrayBuffer>;
  at: number;
}

/** Collaborators needed to open one account grant ledger instance. */
export interface AccountLedgerDeps {
  /** The account's PEM private key: every ledger key is derived from it. */
  accountPrivateKey: string;
  /** This machine's writer nonce, persisted once per machine (user-identity.ts). */
  writerNonce: Uint8Array;
  /** Holds every account writer log this machine has, its own included. Shared by every bridge on the machine. */
  storage: KeyValueStorage;
  /** Serialises every read and write of `storage` across every bridge sharing it. */
  lock: LedgerLock;
  clock: Clock;
  /** Called once for each ledger entry that could not be read. Defaults to a line on stderr. */
  onDamagedEntry?: (error: LedgerEntryDamagedError) => void;
}

/** The report reason when an entry opens under the account's key but its plaintext is not a record this build can decode. */
export const UNDECODABLE_REASON = generatedCore.UNDECODABLE_REASON;

/** One entry in the account ledger could not be read on this machine and was skipped. */
export class LedgerEntryDamagedError extends Error {
  constructor(
    readonly log: string,
    readonly seq: number,
    readonly reason: string,
  ) {
    super(generatedCore.formatDamagedEntryMessage(log, seq, reason));
    this.name = "LedgerEntryDamagedError";
  }
}

/** The default place an unreadable ledger entry is reported: one line on stderr. */
export function reportDamagedEntryToStderr(
  error: Readonly<LedgerEntryDamagedError>,
): void {
  process.stderr.write(`${error.message}\n`);
}

/** What the transport's data-frame router asks of the account ledger. */
export interface AccountLedgerReplica {
  /** Whether `peer` names one of this account's writer logs. */
  ownsLog: (peer: DeviceId) => boolean;
  /** Answers a have or request for an account log, or stores entries for one after checking every entry was sealed for exactly that log and position. Returns the frame to send back, or null for none. */
  handleDataFrame: (
    frame: Readonly<DataHaveFrame | DataRequestFrame | DataEntriesFrame>,
  ) => Promise<DataHaveFrame | DataRequestFrame | DataEntriesFrame | null>;
  /** A data-have for every account log this machine holds, to offer peers. */
  announcements: () => Promise<DataHaveFrame[]>;
  /** The stored entries that could not be read, as far as reads so far have found. */
  unreadableEntries: () => readonly LedgerEntryDamagedError[];
}

/** How many ledger entries a read could not open or decode, and so skipped. */
export interface LedgerGaps {
  unreadable: number;
}

/** Where a store's unreadable ledger entries are reported: its own error handler once it has one, otherwise stderr. `getOnError` is read on every report. */
export function damagedEntryReporter(
  getOnError: () => ((error: Error) => void) | undefined,
): (error: LedgerEntryDamagedError) => void {
  return (error) => {
    (getOnError() ?? reportDamagedEntryToStderr)(error);
  };
}

/** Replicated account grant ledger storing grants and revocations across an account's machines. */
export class AccountLedger implements AccountLedgerReplica {
  readonly writerLog: DeviceId;
  readonly reportDamagedEntry: (error: LedgerEntryDamagedError) => void;
  private readonly state: generatedCore.WasmAccountLedgerState;
  private readonly revocationListeners = new Set<
    (entry: RevocationEntry) => void
  >();
  /** Unreadable entries already met and reported, keyed by `log:seq`, so one entry is reported once and readable for later diagnostics. */
  private readonly damaged = new Map<string, LedgerEntryDamagedError>();

  constructor(private readonly deps: Readonly<AccountLedgerDeps>) {
    this.state = new generatedCore.WasmAccountLedgerState(
      deps.accountPrivateKey,
      deps.writerNonce,
    );
    this.writerLog = this.state.writerLog();
    this.reportDamagedEntry = deps.onDamagedEntry ?? reportDamagedEntryToStderr;
  }

  /** Records one issued grant under `(kind, subjectHex)` in this machine's writer log. */
  async recordGrant(
    kind: IssuedGrantKind,
    subjectHex: string,
    tokenId: Uint8Array<ArrayBuffer>,
  ): Promise<void> {
    await this.append([
      {
        op: "grant",
        kind,
        subject: subjectHex,
        tokenId,
        at: this.deps.clock.now(),
      },
    ]);
  }

  /** Records grants migrated from a pre-ledger user-identity.json in one append. */
  async recordGrants(
    grants: readonly Readonly<{
      kind: IssuedGrantKind;
      subject: string;
      tokenId: Uint8Array<ArrayBuffer>;
    }>[],
  ): Promise<void> {
    if (grants.length === 0) return;
    const at = this.deps.clock.now();
    await this.append(
      grants.map((grant) => ({
        op: "grant",
        kind: grant.kind,
        subject: grant.subject,
        tokenId: grant.tokenId,
        at,
      })),
    );
  }

  /** Appends a revocation for `(kind, subjectHex, tokenId)` and its signed revocation entry. */
  async recordRevocation(
    kind: IssuedGrantKind,
    subjectHex: string,
    tokenId: Uint8Array<ArrayBuffer>,
    revocation: RevocationEntry,
  ): Promise<void> {
    await this.append([
      {
        op: "revoke",
        kind,
        subject: subjectHex,
        tokenId,
        at: this.deps.clock.now(),
        revocation,
      },
    ]);
  }

  /** Every grant of `kind` for `subjectHex` that some machine of the account recorded and none has revoked, oldest first, among the entries that can be read. */
  async outstandingGrants(
    kind: IssuedGrantKind,
    subjectHex: string,
  ): Promise<OutstandingGrant[]> {
    return (await this.outstandingGrantsChecked(kind, subjectHex)).grants;
  }

  /** `outstandingGrants` with the number of entries the read had to skip. */
  async outstandingGrantsChecked(
    kind: IssuedGrantKind,
    subjectHex: string,
  ): Promise<{ grants: OutstandingGrant[] } & LedgerGaps> {
    const held = await this.readHeldLogs();
    const res = this.state.scanHeldLogsForOutstanding(held, kind, subjectHex);
    this.reportNewlyDamaged(res.newlyDamaged);
    return {
      grants: res.grants,
      unreadable: res.unreadable,
    };
  }

  /** Every revocation entry the readable part of the ledger holds, from every machine, and how many entries were skipped. */
  async revocations(): Promise<{ entries: RevocationEntry[] } & LedgerGaps> {
    const held = await this.readHeldLogs();
    const res = this.state.scanHeldLogsForRevocations(held);
    this.reportNewlyDamaged(res.newlyDamaged);
    return {
      entries: res.entries,
      unreadable: res.unreadable,
    };
  }

  /** Previously discovered damaged entries on this ledger instance. */
  unreadableEntries(): readonly LedgerEntryDamagedError[] {
    return [...this.damaged.values()];
  }

  /** Whether `peer` names one of this account's writer logs. */
  ownsLog(peer: DeviceId): boolean {
    return this.state.ownsLog(peer);
  }

  /** Calls `listener` with each revocation entry another machine's replicated log brings in. Returns the unsubscribe. */
  onReplicatedRevocation(
    listener: (entry: RevocationEntry) => void,
  ): () => void {
    this.revocationListeners.add(listener);
    return () => {
      this.revocationListeners.delete(listener);
    };
  }

  /** Builds a `data-have` frame for every account writer log currently held in storage. */
  async announcements(): Promise<DataHaveFrame[]> {
    return this.deps.lock.run(async () => {
      const frames: DataHaveFrame[] = [];
      for (const log of await this.heldLogs()) {
        frames.push({
          type: "data-have",
          peer: log,
          "head-seq": await headSeqFor(this.deps.storage, log),
        });
      }
      return frames;
    });
  }

  /** Answers a `data-have` or `data-request`, or verifies and stores incoming `data-entries` for this account's logs. */
  async handleDataFrame(
    frame: Readonly<DataHaveFrame | DataRequestFrame | DataEntriesFrame>,
  ): Promise<DataHaveFrame | DataRequestFrame | DataEntriesFrame | null> {
    const { storage, lock } = this.deps;
    if (frame.type === "data-have") {
      return lock.run(async () => handleDataHave(storage, frame));
    }
    if (frame.type === "data-request") {
      return lock.run(async () =>
        handleDataRequest(
          storage,
          frame,
          generatedCore.DATA_ENTRIES_RESPONSE_LIMIT,
        ),
      );
    }
    const plaintexts = this.state.verifyDataEntries(
      frame.peer,
      frame["from-seq"],
      frame.entries,
    );
    if (plaintexts === undefined) return null;
    const stored = await lock.run(async () =>
      handleDataEntries(storage, frame),
    );
    if (!stored.ok) return null;
    const decoded = this.state.decodeReplicatedPlaintexts(
      frame.peer,
      frame["from-seq"],
      plaintexts,
    );
    this.reportNewlyDamaged(decoded.newlyDamaged);
    for (const revocation of decoded.revocations) {
      for (const listener of this.revocationListeners) {
        listener(revocation);
      }
    }
    return null;
  }

  private async append(
    records: readonly Readonly<generatedCore.CoreLedgerAppendRecord>[],
  ): Promise<void> {
    await this.deps.lock.run(async () => {
      const head = await headSeqFor(this.deps.storage, this.writerLog);
      const entries = this.state.sealAppendRecords(nodeHost, head, records);
      await handleDataEntries(this.deps.storage, {
        type: "data-entries",
        peer: this.writerLog,
        "from-seq": head,
        entries,
      });
    });
  }

  private async heldLogs(): Promise<DeviceId[]> {
    const keys = await this.deps.storage.keys("data/");
    return this.state.filterHeldLogKeys(keys);
  }

  private async readHeldLogs(): Promise<generatedCore.CoreHeldLogSlots[]> {
    return this.deps.lock.run(async () =>
      Promise.all(
        (await this.heldLogs()).map(async (log) => ({
          log,
          entries: await readEntries(this.deps.storage, log, 0),
        })),
      ),
    );
  }

  private reportNewlyDamaged(
    newlyDamaged: readonly generatedCore.CoreDamagedLedgerEntry[],
  ): void {
    for (const item of newlyDamaged) {
      const key = `${item.log}:${String(item.seq)}`;
      if (this.damaged.has(key)) continue;
      const error = new LedgerEntryDamagedError(
        item.log,
        item.seq,
        item.reason,
      );
      this.damaged.set(key, error);
      this.reportDamagedEntry(error);
    }
  }
}

/** Feeds every revocation the account ledger holds, and each one another machine's log brings in later, into a store's RevocationView. Returns the unsubscribe. */
export function followLedgerRevocations(
  identity: Readonly<{
    accountLedger: AccountLedger;
    revocation: RevocationView;
    identity: IdentityPort;
  }>,
  onError: (error: Error) => void,
): () => void {
  const report = (error: unknown): void => {
    onError(error instanceof Error ? error : new Error(String(error)));
  };
  const learn = (entry: RevocationEntry): void => {
    identity.revocation
      .record(entry, { identity: identity.identity })
      .then((verdict) => {
        if (!verdict.ok) {
          report(
            new Error(
              generatedCore.formatUnverifiedRevocationMessage(verdict.reason),
            ),
          );
        }
      }, report);
  };
  const unsubscribe = identity.accountLedger.onReplicatedRevocation(learn);
  identity.accountLedger.revocations().then(({ entries, unreadable }) => {
    entries.forEach(learn);
    if (unreadable > 0) {
      report(
        new Error(generatedCore.formatUnreadableRevocationsMessage(unreadable)),
      );
    }
  }, report);
  return unsubscribe;
}
