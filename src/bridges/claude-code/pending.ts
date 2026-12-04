/**
 * The Claude Code bridge's pending file: every delivery event is appended to it as one line, and `hooks/drain.sh` and the bridge's own tool handler drain it.
 *
 * An event that should wake an idle session (an actionable one the sender did not mark `info`) also creates a wake marker beside the file. The Stop hook (`drain.sh --wait`) waits for that marker, so status and membership noise is held for the next drain and never wakes a session on its own.
 *
 * Draining removes the wake marker before it renames the pending file away. An event recorded in between then leaves a marker behind with its line already drained, which costs the waiter one look at an empty file; the other order could drain the marker of an event whose line it missed, which would leave that event pending with nothing to wake the session.
 */

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

import {
  extractStreamingBehavior,
  formatDeliveryEvent,
  isActionableEvent,
} from "../../core/bridge.js";
import type { DeliveryEvent } from "../../core/types.js";

function isErrnoException(err: unknown): err is NodeJS.ErrnoException {
  return typeof err === "object" && err !== null && "code" in err;
}

/** The directory the pending files live in, under `home`. */
export function pendingDir(home: string = os.homedir()): string {
  return path.join(home, ".agents", "bus", "pending");
}

/** The pending file for a Claude Code session: keyed by working directory and, when it is known, the Claude Code pid, exactly as `hooks/drain.sh` computes it. */
export function pendingFilePath({
  cwd,
  claudePid,
  home = os.homedir(),
}: {
  readonly cwd: string;
  readonly claudePid?: number;
  readonly home?: string;
}): string {
  const slug = cwd.replace(/[^a-zA-Z0-9]/g, "_");
  const name =
    claudePid !== undefined
      ? `claude-code--${slug}--${String(claudePid)}.jsonl`
      : `claude-code--${slug}.jsonl`;
  return path.join(pendingDir(home), name);
}

/** The marker whose presence tells the waiting Stop hook there is something worth waking the session for. */
export function wakeMarkerPath(pendingFile: string): string {
  return `${pendingFile}.wake`;
}

/** True when an event should wake an idle session: the same test that decides whether it is pushed as a channel notification. */
export function wakesSession(event: DeliveryEvent): boolean {
  return isActionableEvent(event) && extractStreamingBehavior(event) !== "info";
}

/** Appends an event to the pending file and, when it should wake the session, creates the wake marker after the line is written. */
export function recordPendingEvent({
  file,
  event,
}: {
  readonly file: string;
  readonly event: DeliveryEvent;
}): { readonly wakes: boolean } {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.appendFileSync(file, `${formatDeliveryEvent(event)}\n`);
  const wakes = wakesSession(event);
  if (wakes) fs.writeFileSync(wakeMarkerPath(file), "");
  return { wakes };
}

/** Takes every pending line, atomically with respect to the hooks, and clears the wake marker. */
export function drainPendingEvents(file: string): readonly string[] {
  fs.rmSync(wakeMarkerPath(file), { force: true });
  const drainPath = `${file}.draining-${String(process.pid)}-${String(Date.now())}`;
  try {
    fs.renameSync(file, drainPath);
  } catch (err) {
    if (isErrnoException(err) && err.code === "ENOENT") return [];
    throw err;
  }
  const content = fs.readFileSync(drainPath, "utf-8");
  fs.unlinkSync(drainPath);
  return content
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

function isDead(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return false;
  } catch (err) {
    return isErrnoException(err) && err.code === "ESRCH";
  }
}

const SESSION_FILE = /^--(\d+)\.jsonl(\.wake|\.waiter)?$/;

/** Removes the pending files, wake markers and waiter records of this directory's sessions whose Claude Code process has exited, so sessions that ended without a graceful shutdown leave nothing behind. Best effort: a file that cannot be read or removed is left. */
export function cleanupStalePendingFiles({
  cwd,
  home = os.homedir(),
}: {
  readonly cwd: string;
  readonly home?: string;
}): void {
  const dir = pendingDir(home);
  const prefix = `claude-code--${cwd.replace(/[^a-zA-Z0-9]/g, "_")}`;
  let entries: readonly string[];
  try {
    entries = fs.readdirSync(dir);
  } catch {
    return;
  }
  for (const entry of entries) {
    if (!entry.startsWith(prefix)) continue;
    const pid = Number(SESSION_FILE.exec(entry.slice(prefix.length))?.[1]);
    if (!Number.isSafeInteger(pid) || pid <= 1 || !isDead(pid)) continue;
    try {
      fs.rmSync(path.join(dir, entry), { force: true });
    } catch {
      // best effort: a file that cannot be removed is left for a later start
    }
  }
}
