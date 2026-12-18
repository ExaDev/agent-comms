/**
 * Node.js edge adapter implementing `generated/core`'s `HostAdapter` port.
 *
 * Every `fs.*Sync` call resolves dynamically from the `node:fs` namespace at call time so Vitest
 * `vi.mock("node:fs")` hooks intercept every read and link identically to pure-TS callers.
 */

import { randomFillSync } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import type { HostAdapter, HostStat } from "../../generated/core.js";
import { processStartMarker } from "./process-start.js";

const INT32_BYTE_LENGTH = 4;
const OWN_HOST = os.hostname();
let ownStartMarker: { value: string | undefined } | undefined;

function ownMarker(): string | undefined {
  ownStartMarker ??= { value: processStartMarker(process.pid) };
  return ownStartMarker.value;
}

function hasErrnoCode(err: unknown, code: string): boolean {
  return err instanceof Error && "code" in err && err.code === code;
}

export const nodeHost: HostAdapter = {
  pathStyle: () => (process.platform === "win32" ? "windows" : "posix"),
  homeDir: () => os.homedir(),
  envVar: (name: string) => process.env[name],
  hostname: () => OWN_HOST,
  pid: () => process.pid,
  isPidAlive: (pid: number): boolean => {
    try {
      process.kill(pid, 0);
      return true;
    } catch (err) {
      return hasErrnoCode(err, "EPERM");
    }
  },
  processStartMarker: (pid: number): string | undefined =>
    pid === process.pid ? ownMarker() : processStartMarker(pid),
  nowMs: () => Date.now(),
  fillRandom: (dest: Uint8Array): void => {
    randomFillSync(dest);
  },
  sleepMs: (ms: number): void => {
    Atomics.wait(
      new Int32Array(new SharedArrayBuffer(INT32_BYTE_LENGTH)),
      0,
      0,
      ms,
    );
  },
  logStderr: (message: string): void => {
    console.error(message);
  },
  writeStderr: (chunk: string): void => {
    process.stderr.write(chunk);
  },
  exists: (filePath: string): boolean => fs.existsSync(filePath),
  readText: (filePath: string): string => fs.readFileSync(filePath, "utf-8"),
  readDir: (dir: string): string[] => fs.readdirSync(dir),
  writeText: (
    filePath: string,
    content: string,
    mode: number | undefined,
  ): void => {
    if (mode === undefined) {
      fs.writeFileSync(filePath, content, "utf-8");
    } else {
      fs.writeFileSync(filePath, content, { encoding: "utf-8", mode });
    }
  },
  rename: (from: string, to: string): void => {
    fs.renameSync(from, to);
  },
  link: (src: string, dst: string): void => {
    fs.linkSync(src, dst);
  },
  unlink: (filePath: string): void => {
    fs.unlinkSync(filePath);
  },
  rmForce: (filePath: string): void => {
    fs.rmSync(filePath, { force: true });
  },
  rmRecursive: (filePath: string): void => {
    fs.rmSync(filePath, { recursive: true, force: true });
  },
  mkdirP: (dir: string, mode: number | undefined): void => {
    if (mode === undefined) {
      fs.mkdirSync(dir, { recursive: true });
    } else {
      fs.mkdirSync(dir, { recursive: true, mode });
    }
  },
  stat: (filePath: string): HostStat => {
    const s = fs.statSync(filePath);
    return {
      ino: s.ino,
      mtimeMs: s.mtimeMs,
      size: s.size,
      isDir: s.isDirectory(),
    };
  },
};
