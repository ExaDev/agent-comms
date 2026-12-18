/**
 * A lock file holding the PID of the process that claimed it: the exclusivity guard for a bridge's identity slot (identity-store.ts) and for appends to the machine's account ledger (ledger-lock.ts).
 */

import * as generatedCore from "../../generated/core.js";
import { nodeHost } from "./node-host.js";

/** Whether a process with this pid exists on this host. A process this one is not allowed to signal exists, so it counts as alive. */
export function isPidAlive(pid: number): boolean {
  return generatedCore.isPidAlive(nodeHost, pid);
}

/** The pid recorded by the lock at lockFile when its holder cannot be shown dead, including this process; undefined when there is no lock or its holder is shown dead. */
export function liveLockHolder(lockFile: string): number | undefined {
  return generatedCore.liveLockHolder(nodeHost, lockFile);
}

/**
 * Attempts to claim lockFile for this process. Returns the current holder when a different live process holds it.
 */
export function tryAcquireLock(
  lockFile: string,
): { acquired: true } | { acquired: false; heldBy: number | undefined } {
  return generatedCore.tryAcquireLock(nodeHost, lockFile);
}

/** Total time a writer waits for another process's write to the same file to finish. */
export const WRITE_LOCK_WAIT_MS = generatedCore.WRITE_LOCK_WAIT_MS;
/** The `code` of the error thrown when a write lock stays held beyond the wait budget. */
export const WRITE_LOCK_TIMEOUT = generatedCore.WRITE_LOCK_TIMEOUT;

const WriteLockTimeoutErrorClass = generatedCore.WriteLockTimeoutError;
/** Thrown when the write lock of a file stays held by a live process beyond WRITE_LOCK_WAIT_MS. Nothing was written. */
export type WriteLockTimeoutError = generatedCore.WriteLockTimeoutError;
export { WriteLockTimeoutErrorClass as WriteLockTimeoutError };

/** Blocks this thread for `ms` milliseconds. Only for callers that are themselves synchronous. */
export function sleepSync(ms: number): void {
  generatedCore.sleepSync(nodeHost, ms);
}

/** The lock file serialising writes to `file`. */
export function writeLockFor(file: string): string {
  return generatedCore.writeLockFor(file);
}

/**
 * Runs `action` holding the write lock of `file`, so the read-modify-write it performs cannot interleave with another process's.
 */
export function withWriteLock<T>(file: string, action: () => T): T {
  return generatedCore.withWriteLock(nodeHost, file, action);
}

/** withWriteLock for an asynchronous caller: waits on timers, so the event loop keeps running while another process holds the lock. */
export async function withWriteLockAsync<T>(
  file: string,
  action: () => T,
): Promise<T> {
  return generatedCore.withWriteLockAsync(nodeHost, file, action);
}

/** Removes lockFile if this process holds it; a lock another process has since taken over, on this host or another, is left alone. */
export function releaseLockFile(lockFile: string): void {
  generatedCore.releaseLockFile(nodeHost, lockFile);
}
