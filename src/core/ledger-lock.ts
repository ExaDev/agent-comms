/**
 * Mutual exclusion for appending to one machine's writer log of the account ledger (agent-comms#344). Appends are serialised both within this process (a promise chain per lock) and across processes (a PID lock file, pid-lock-file.ts).
 */

import * as generatedCore from "../../generated/core.js";
import { nodeHost } from "./node-host.js";

/** Runs `critical` with exclusive access to whatever this lock guards. */
export interface LedgerLock {
  run: <T>(critical: () => Promise<T>) => Promise<T>;
}

/** The tail of each lock's queue in this process, keyed by what the lock guards. */
const tails = new Map<string, Promise<unknown>>();

async function serialised<T>(
  key: string,
  critical: () => Promise<T>,
): Promise<T> {
  const previous = tails.get(key) ?? Promise.resolve();
  const next = previous.then(critical, critical);
  const tail = next.then(
    () => undefined,
    () => undefined,
  );
  tails.set(key, tail);
  try {
    return await next;
  } finally {
    if (tails.get(key) === tail) tails.delete(key);
  }
}

/** A lock shared by every process on this machine that names the same lock file. */
export function createFileLedgerLock(lockFile: string): LedgerLock {
  return {
    run: async (critical) =>
      serialised(lockFile, async () => {
        await generatedCore.claimLedgerLock(nodeHost, lockFile);
        try {
          return await critical();
        } finally {
          generatedCore.releaseLockFile(nodeHost, lockFile);
        }
      }),
  };
}

let nextInProcessLock = 0;

/** A lock with no file behind it, for a ledger whose storage lives only in this process's memory. */
export function createInProcessLedgerLock(): LedgerLock {
  nextInProcessLock += 1;
  const key = `in-process:${String(nextInProcessLock)}`;
  return { run: async (critical) => serialised(key, critical) };
}
