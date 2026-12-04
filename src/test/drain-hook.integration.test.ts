// Runs hooks/drain.sh for real, the way Claude Code does: launched through `/bin/sh -c` by a long-lived stand-in Claude Code process, a bash reached through a link named `claude`, which is what the script's process walk looks for. HOME points at a scratch directory, so the pending files are the test's own.
import { spawn, type ChildProcess } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";

import {
  pendingFilePath,
  recordPendingEvent,
  wakeMarkerPath,
} from "../bridges/claude-code/pending.js";
import type { DeliveryEvent } from "../core/types.js";
import { scratchDirectory } from "./scratch-directory.helper.js";

/** How often a test looks again for what it is waiting on. */
const POLL_MS = 50;
/** Longer than any hook run a test waits for to the end: the waiter looks for its wake marker once a second. */
const HOOK_RUN_LIMIT_MS = 25_000;
/** Long enough for a waiter to have looked for its wake marker at least once more. */
const ONE_LOOK_MS = 1500;
/** Long enough for a waiter to have looked twice more, so a wake it ignored is not a near miss. */
const TWO_LOOKS_MS = 2500;

const DRAIN = fileURLToPath(new URL("../../hooks/drain.sh", import.meta.url));

// Reads "<id> <args>" lines and runs each as a hook in the background, writing its stderr and exit code beside <id>.
const CONTROLLER = `
while IFS=' ' read -r id args; do
  /bin/sh -c '"$1" $2 </dev/null 2>"$3.err"; echo $? >"$3.code"' sh "$DRAIN" "$args" "$OUT/$id" &
done
wait
`;

interface HookRun {
  readonly id: string;
  readonly result: Promise<{ code: number; stderr: string }>;
}

interface StandInClaude {
  readonly pid: number;
  readonly file: string;
  readonly runHook: (args?: string) => HookRun;
  readonly exit: () => void;
}

interface Workspace {
  readonly home: string;
  readonly cwd: string;
  readonly bin: string;
}

const processes: ChildProcess[] = [];
const waiterPids: number[] = [];

afterEach(() => {
  for (const child of processes) child.kill("SIGKILL");
  for (const pid of waiterPids) killQuietly(pid);
  processes.length = 0;
  waiterPids.length = 0;
});

function killQuietly(pid: number): void {
  try {
    process.kill(pid, "SIGKILL");
  } catch {
    // already gone
  }
}

function aWorkspace(): Workspace {
  // The physical path, as the hook sees $PWD: the temporary directory is reached through a link on macOS.
  const root = fs.realpathSync(scratchDirectory("drain-hook-"));
  const workspace = {
    home: path.join(root, "home"),
    cwd: path.join(root, "project"),
    bin: path.join(root, "bin"),
  };
  for (const dir of Object.values(workspace)) fs.mkdirSync(dir);
  fs.symlinkSync("/bin/bash", path.join(workspace.bin, "claude"));
  return workspace;
}

async function until(
  condition: () => boolean,
  timeoutMs = 10_000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error("condition not met in time");
    await new Promise((resolve) => {
      setTimeout(resolve, POLL_MS);
    });
  }
}

function startClaude(workspace: Workspace): StandInClaude {
  const out = fs.mkdtempSync(path.join(workspace.bin, "runs-"));
  const child = spawn(path.join(workspace.bin, "claude"), ["-c", CONTROLLER], {
    cwd: workspace.cwd,
    env: {
      PATH: process.env.PATH ?? "/usr/bin:/bin",
      HOME: workspace.home,
      DRAIN,
      OUT: out,
    },
    stdio: ["pipe", "ignore", "ignore"],
  });
  processes.push(child);
  const pid = child.pid;
  if (pid === undefined)
    throw new Error("the stand-in Claude Code did not start");
  let runs = 0;
  return {
    pid,
    file: pendingFilePath({
      home: workspace.home,
      cwd: workspace.cwd,
      claudePid: pid,
    }),
    runHook: (args = "") => {
      runs += 1;
      const id = String(runs);
      child.stdin?.write(`${id} ${args}\n`);
      const base = path.join(out, id);
      const result = until(
        () => fs.existsSync(`${base}.code`),
        HOOK_RUN_LIMIT_MS,
      ).then(() => ({
        code: Number(fs.readFileSync(`${base}.code`, "utf8").trim()),
        stderr: fs.readFileSync(`${base}.err`, "utf8"),
      }));
      return { id, result };
    },
    exit: () => {
      child.kill("SIGKILL");
    },
  };
}

function waiterFile(file: string): string {
  return `${file}.waiter`;
}

function currentWaiter(file: string): number | undefined {
  try {
    return Number(fs.readFileSync(waiterFile(file), "utf8").trim());
  } catch {
    return undefined;
  }
}

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function stillWaitingAfter(run: HookRun, ms: number): Promise<boolean> {
  const outcome = await Promise.race([
    run.result.then(() => "exited" as const),
    new Promise<"waiting">((resolve) => {
      setTimeout(() => {
        resolve("waiting");
      }, ms);
    }),
  ]);
  return outcome === "waiting";
}

/** Starts the Stop hook and returns once it has registered itself as the session's waiter. */
async function armWaiter(
  claude: StandInClaude,
): Promise<HookRun & { pid: number }> {
  const before = currentWaiter(claude.file);
  const run = claude.runHook("--wait");
  await until(() => {
    const now = currentWaiter(claude.file);
    return now !== undefined && now !== before;
  });
  const pid = currentWaiter(claude.file) ?? 0;
  waiterPids.push(pid);
  return { ...run, pid };
}

const aSteer: DeliveryEvent = {
  type: "room_message",
  message: {
    id: "m1",
    from: "alice",
    room: "general",
    content: "stop and rebase",
    timestamp: "2026-12-04T10:00:00.000Z",
    readBy: [],
    streamingBehavior: "steer",
  },
};

const aStatusChange: DeliveryEvent = {
  type: "member_status",
  room: "general",
  agent: "alice",
  status: "idle",
};

describe("hooks/drain.sh --wait (the Stop hook)", () => {
  it("waits while the session is idle and wakes it with exit 2 when an actionable event arrives", async () => {
    const claude = startClaude(aWorkspace());
    const waiter = await armWaiter(claude);
    expect(await stillWaitingAfter(waiter, ONE_LOOK_MS)).toBe(true);

    recordPendingEvent({ file: claude.file, event: aSteer });

    const { code, stderr } = await waiter.result;
    expect(code).toBe(2);
    expect(stderr).toContain("[STEER] [general] alice: stop and rebase");
    expect(fs.existsSync(claude.file)).toBe(false);
    expect(fs.existsSync(wakeMarkerPath(claude.file))).toBe(false);
    expect(fs.existsSync(waiterFile(claude.file))).toBe(false);
  });

  it("never wakes for status noise, and delivers it with the next actionable event", async () => {
    const claude = startClaude(aWorkspace());
    const waiter = await armWaiter(claude);

    recordPendingEvent({ file: claude.file, event: aStatusChange });
    expect(await stillWaitingAfter(waiter, TWO_LOOKS_MS)).toBe(true);

    recordPendingEvent({ file: claude.file, event: aSteer });
    const { code, stderr } = await waiter.result;
    expect(code).toBe(2);
    expect(stderr).toContain("alice is now idle in general");
    expect(stderr).toContain("stop and rebase");
  });

  it("wakes at once when an actionable event is already pending as the turn ends", async () => {
    const claude = startClaude(aWorkspace());
    recordPendingEvent({ file: claude.file, event: aSteer });
    const { code, stderr } = await claude.runHook("--wait").result;
    expect(code).toBe(2);
    expect(stderr).toContain("stop and rebase");
  });

  it("keeps waiting when the events it was woken for were already drained in-process", async () => {
    const claude = startClaude(aWorkspace());
    const waiter = await armWaiter(claude);
    fs.writeFileSync(wakeMarkerPath(claude.file), "");

    expect(await stillWaitingAfter(waiter, TWO_LOOKS_MS)).toBe(true);
    expect(fs.existsSync(wakeMarkerPath(claude.file))).toBe(false);
  });

  it("ends the earlier waiter when the next turn's waiter starts, so a session has only one", async () => {
    const claude = startClaude(aWorkspace());
    const first = await armWaiter(claude);
    const second = await armWaiter(claude);

    expect((await first.result).code).toBe(0);
    expect(isAlive(first.pid)).toBe(false);
    expect(await stillWaitingAfter(second, ONE_LOOK_MS)).toBe(true);

    recordPendingEvent({ file: claude.file, event: aSteer });
    expect((await second.result).code).toBe(2);
  });

  it("does not wake on another session's events in the same directory", async () => {
    const workspace = aWorkspace();
    const mine = startClaude(workspace);
    const theirs = startClaude(workspace);
    const myWaiter = await armWaiter(mine);
    const theirWaiter = await armWaiter(theirs);

    recordPendingEvent({ file: theirs.file, event: aSteer });

    expect((await theirWaiter.result).code).toBe(2);
    expect(await stillWaitingAfter(myWaiter, ONE_LOOK_MS)).toBe(true);
  });

  it("stops waiting once Claude Code has exited", async () => {
    const claude = startClaude(aWorkspace());
    const waiter = await armWaiter(claude);

    claude.exit();

    await until(() => !isAlive(waiter.pid));
    expect(fs.existsSync(waiterFile(claude.file))).toBe(false);
  });

  it("does not wait at all when it cannot find the Claude Code process it belongs to", async () => {
    // Run orphaned, so no Claude Code is among its ancestors, whatever runs this test: the subshell waits for the shell that started it to exit, and pid 1 adopts it.
    const workspace = aWorkspace();
    const out = path.join(workspace.bin, "orphan");
    spawn(
      "/bin/bash",
      [
        "-c",
        '( sleep 1; "$DRAIN" --wait </dev/null 2>/dev/null; echo $? >"$OUT.code" ) >/dev/null 2>&1 &',
      ],
      {
        cwd: workspace.cwd,
        env: {
          PATH: process.env.PATH ?? "/usr/bin:/bin",
          HOME: workspace.home,
          DRAIN,
          OUT: out,
        },
        stdio: "ignore",
      },
    );
    await until(() => fs.existsSync(`${out}.code`));
    expect(fs.readFileSync(`${out}.code`, "utf8").trim()).toBe("0");
  });
});

describe("hooks/drain.sh without --wait (PostToolUse, UserPromptSubmit)", () => {
  it("surfaces every pending event, noise included, with exit 2 and clears the wake marker", async () => {
    const claude = startClaude(aWorkspace());
    recordPendingEvent({ file: claude.file, event: aStatusChange });
    recordPendingEvent({ file: claude.file, event: aSteer });

    const { code, stderr } = await claude.runHook().result;
    expect(code).toBe(2);
    expect(stderr).toContain("alice is now idle in general");
    expect(stderr).toContain("stop and rebase");
    expect(fs.existsSync(claude.file)).toBe(false);
    expect(fs.existsSync(wakeMarkerPath(claude.file))).toBe(false);
  });

  it("exits 0 at once when nothing is pending", async () => {
    const claude = startClaude(aWorkspace());
    expect((await claude.runHook().result).code).toBe(0);
  });
});
