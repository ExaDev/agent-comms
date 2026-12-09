/**
 * Replication gap tracking for the account grant ledger (agent-comms#344), delegated to the sans-IO Rust core (`#509`).
 */

import type { DataRequestFrame } from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";

/** How many consecutive replication rounds a log may stay behind an announced head, without a new entry arriving, before it is reported as stalled. */
export const LEDGER_STALL_ROUNDS = generatedCore.LEDGER_STALL_ROUNDS;

/** How many stalled rounds pass between repeats of the same stall report, so a persistent gap is not forgotten silently and does not flood the error sink every round. */
export const LEDGER_REPORT_REPEAT_ROUNDS =
  generatedCore.LEDGER_REPORT_REPEAT_ROUNDS;

/** The most logs the tracker watches at once, in addition to this machine's own held logs. */
export const MAX_TRACKED_LEDGER_LOGS = generatedCore.MAX_TRACKED_LEDGER_LOGS;

/** The most entries ahead of this side's own head an announced head can sit. */
export const MAX_ANNOUNCED_HEAD_DISTANCE =
  generatedCore.MAX_ANNOUNCED_HEAD_DISTANCE;

/** One writer log whose local head is behind what a live peer announced, and that did not catch up after LEDGER_STALL_ROUNDS replication rounds. */
export type StalledLedgerLog = generatedCore.CoreStalledLedgerLog;

/** What the tracker needs from its owner. */
export interface LedgerGapDeps {
  /** Sends a request for the entries after `frame["from-seq"]` of a log to one source, directly or through the hub. A rejection is reported and does not stop the others. */
  request: (source: string, frame: Readonly<DataRequestFrame>) => Promise<void>;
  /** Whether a source is still reachable: its announced heads are forgotten when it is not. */
  isLive: (source: string) => boolean;
  /** Where a stall is reported, and a failed request. */
  onError: (error: Error) => void;
}

/** Per-round context passed to `LedgerGapTracker.round`. */
export interface LedgerRoundOptions {
  /** True when this machine reached no peer of the account this round: no offer went out, so nothing was asked of anyone. */
  offline?: boolean;
}

/** Tracks announced account-ledger heads, retries lagging logs against live sources, and reports stalls. */
export class LedgerGapTracker {
  private readonly inner = new generatedCore.WasmLedgerGapTracker();

  constructor(private readonly deps: Readonly<LedgerGapDeps>) {}

  /** Records `head` as what `source` reports for `log` (a writer log id). */
  noteHave(source: string, log: Uint8Array, head: number): void {
    for (const message of this.inner.noteHave(source, log, head)) {
      this.deps.onError(new Error(message));
    }
  }

  /** Runs one catch-up and stall check against the heads this side now holds, and asks every live source ahead of us for what we miss. */
  async round(
    localHeads: ReadonlyMap<string, number>,
    options?: Readonly<LedgerRoundOptions>,
  ): Promise<void> {
    const plan = this.inner.round(
      [...localHeads.entries()],
      options?.offline ?? false,
      this.deps.isLive,
    );
    for (const message of plan.errors) {
      this.deps.onError(new Error(message));
    }
    await Promise.all(
      plan.requests.map(async (req) => {
        try {
          await this.deps.request(req.source, {
            type: "data-request",
            peer: req.peer,
            "from-seq": req.fromSeq,
          });
        } catch (error) {
          this.deps.onError(
            error instanceof Error ? error : new Error(String(error)),
          );
        }
      }),
    );
  }

  /** Every log currently reported as stalled, oldest-stalled first. */
  stalled(): StalledLedgerLog[] {
    return this.inner.stalled();
  }
}
