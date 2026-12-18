/**
 * The pairing secret store and what the bridge and the dashboard agree on: how the secret is made and kept, read after a rotation, presented, and handed over.
 */

import * as fs from "node:fs";
import * as path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { scratchDirectory } from "../../../../test/scratch-directory.helper.js";
import { SESSION_HEADER, TICKET_HEADER } from "../event-stream.js";
import { PAIRING_SECRET_PATTERN } from "../pairing-protocol.js";
import {
  HOSTED_DASHBOARD_ORIGIN,
  HOSTED_DASHBOARD_URL,
} from "../hosted-dashboard.js";
import {
  PAIRING_PAGE_HEADERS,
  dashboardPairingUrl,
  openPairingSecret,
  pairingPageHtml,
  pairingSecretFile,
  presentedSession,
  presentedTicket,
  rotatePairingSecret,
  watchPairingSecret,
} from "../web-pairing.js";

const OWNER_ONLY_FILE = 0o600;
const OWNER_ONLY_DIR = 0o700;
const PERMISSION_MASK = 0o777;
const SECRET_HEX_LENGTH = 64;
const ROTATIONS = 3;
const WATCH_SETTLE_MS = 300;
const SHORT_SECRET_BYTES = 8;
const SECRET = "a".repeat(SECRET_HEX_LENGTH);
const OTHER_SECRET = "b".repeat(SECRET_HEX_LENGTH);

function freshDir(): string {
  return path.join(scratchDirectory("agent-comms-pairing-"), "state");
}

describe("the secret store", () => {
  it("creates a 256-bit hex secret in an owner-only file in an owner-only directory", () => {
    const dir = freshDir();

    const secret = openPairingSecret({ dir }).current();

    expect(secret).toMatch(PAIRING_SECRET_PATTERN);
    const file = pairingSecretFile(dir);
    expect(fs.statSync(file).mode & PERMISSION_MASK).toBe(OWNER_ONLY_FILE);
    expect(fs.statSync(dir).mode & PERMISSION_MASK).toBe(OWNER_ONLY_DIR);
    expect(fs.readFileSync(file, "utf-8").trim()).toBe(secret);
  });

  it("keeps the secret between opens and never makes two the same", () => {
    const first = openPairingSecret({ dir: freshDir() }).current();
    const second = openPairingSecret({ dir: freshDir() }).current();
    const dir = freshDir();

    expect(first).not.toBe(second);
    expect(openPairingSecret({ dir }).current()).toBe(
      openPairingSecret({ dir }).current(),
    );
  });

  it("reads a rotation made by another process without being restarted", () => {
    const dir = freshDir();
    const store = openPairingSecret({ dir });
    const before = store.current();

    rotatePairingSecret(dir);

    expect(store.current()).not.toBe(before);
    expect(store.current()).toMatch(PAIRING_SECRET_PATTERN);
  });

  it.each([
    ["an empty file", ""],
    ["text that is not a secret", "not a secret"],
    ["a secret of the wrong length", "ab".repeat(SHORT_SECRET_BYTES)],
    ["a secret in upper case", "A".repeat(SECRET_HEX_LENGTH)],
  ])("replaces %s with a fresh secret and says so", (_name, content) => {
    const dir = freshDir();
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(pairingSecretFile(dir), content);
    const replaced = vi.fn<(file: string) => void>();

    const secret = openPairingSecret({ dir, onReplaced: replaced }).current();

    expect(secret).toMatch(PAIRING_SECRET_PATTERN);
    expect(replaced).toHaveBeenCalledWith(pairingSecretFile(dir));
  });

  it("does not report a file it created itself as replaced", () => {
    const replaced = vi.fn<(file: string) => void>();

    openPairingSecret({ dir: freshDir(), onReplaced: replaced }).current();

    expect(replaced).not.toHaveBeenCalled();
  });
});

describe("what a request presents", () => {
  it("reads the ticket from x-agent-comms-ticket, trimmed", () => {
    expect(presentedTicket({ [TICKET_HEADER]: ` ${SECRET} ` })).toBe(SECRET);
    expect(presentedTicket({ [TICKET_HEADER]: [SECRET] })).toBe(SECRET);
  });

  it("ignores absent or repeated ticket headers", () => {
    expect(presentedTicket({})).toBeUndefined();
    expect(
      presentedTicket({ [TICKET_HEADER]: [SECRET, OTHER_SECRET] }),
    ).toBeUndefined();
  });

  it("reads the session from x-agent-comms-session, trimmed, and rejects repeated headers", () => {
    expect(presentedSession({ [SESSION_HEADER]: ` ${SECRET} ` })).toBe(SECRET);
    expect(presentedSession({ [SESSION_HEADER]: [SECRET] })).toBe(SECRET);
    expect(presentedSession({})).toBeUndefined();
    expect(
      presentedSession({ [SESSION_HEADER]: [SECRET, OTHER_SECRET] }),
    ).toBeUndefined();
  });
});

describe("handing the secret over", () => {
  it("opens the dashboard at its exact origin and path, with the secret only in the fragment", () => {
    const url = new URL(dashboardPairingUrl(SECRET));

    expect(url.origin).toBe(HOSTED_DASHBOARD_ORIGIN);
    expect(`${url.origin}${url.pathname}`).toBe(HOSTED_DASHBOARD_URL);
    expect(url.search).toBe("");
    expect(url.hash).toBe(`#pair=${SECRET}`);
  });

  it("puts the secret on the page only inside the link that opens the dashboard", () => {
    const html = pairingPageHtml(OTHER_SECRET);

    expect(html.split(OTHER_SECRET)).toHaveLength(2);
    expect(html).toContain(`href="${dashboardPairingUrl(OTHER_SECRET)}"`);
    expect(html).not.toContain("<script");
  });

  it("is sent so that it cannot be framed, cached or passed on as a referrer", () => {
    expect(PAIRING_PAGE_HEADERS["X-Frame-Options"]).toBe("DENY");
    expect(PAIRING_PAGE_HEADERS["Cache-Control"]).toBe("no-store");
    expect(PAIRING_PAGE_HEADERS["Referrer-Policy"]).toBe("no-referrer");
    expect(PAIRING_PAGE_HEADERS["Content-Security-Policy"]).toContain(
      "frame-ancestors 'none'",
    );
  });
});

describe("the secret file's protection", () => {
  const OPEN_FILE = 0o644;
  const OPEN_DIR = 0o755;

  it("replaces a secret file that is open to others, and says so", () => {
    const dir = freshDir();
    const first = openPairingSecret({ dir }).current();
    fs.chmodSync(pairingSecretFile(dir), OPEN_FILE);
    const replaced = vi.fn<(file: string) => void>();

    const second = openPairingSecret({ dir, onReplaced: replaced }).current();

    expect(second).not.toBe(first);
    expect(replaced).toHaveBeenCalledWith(pairingSecretFile(dir));
    expect(fs.statSync(pairingSecretFile(dir)).mode & PERMISSION_MASK).toBe(
      OWNER_ONLY_FILE,
    );
  });

  it("closes a directory of this user's that was left open to others when it writes the secret there", () => {
    const dir = freshDir();
    fs.mkdirSync(dir, { recursive: true });
    fs.chmodSync(dir, OPEN_DIR);

    openPairingSecret({ dir }).current();

    expect(fs.statSync(dir).mode & PERMISSION_MASK).toBe(OWNER_ONLY_DIR);
  });

  it("tells apart rotations made one straight after the other", () => {
    const dir = freshDir();
    const store = openPairingSecret({ dir });
    const seen = new Set([store.current()]);

    for (let rotation = 0; rotation < ROTATIONS; rotation += 1) {
      rotatePairingSecret(dir);
      seen.add(store.current());
    }

    expect(seen.size).toBe(ROTATIONS + 1);
    expect(store.generation()).toBe(ROTATIONS);
  });

  it("calls its watcher when the secret file is replaced, and not for another file in the directory", async () => {
    const dir = freshDir();
    openPairingSecret({ dir }).current();
    const changes: number[] = [];
    const stop = watchPairingSecret({
      dir,
      onChange: () => {
        changes.push(changes.length);
      },
      onError: () => undefined,
    });
    try {
      fs.writeFileSync(path.join(dir, "unrelated"), "x");
      await new Promise<void>((resolve) => {
        setTimeout(resolve, WATCH_SETTLE_MS);
      });
      const before = changes.length;
      rotatePairingSecret(dir);
      await new Promise<void>((resolve) => {
        setTimeout(resolve, WATCH_SETTLE_MS);
      });

      expect(before).toBe(0);
      expect(changes.length).toBeGreaterThan(0);
    } finally {
      stop();
    }
  });

  it("reports a watch that cannot be started and returns a stop that does nothing", () => {
    const errors: Error[] = [];

    const stop = watchPairingSecret({
      dir: path.join(freshDir(), "missing"),
      onChange: () => undefined,
      onError: (error) => {
        errors.push(error);
      },
    });

    expect(errors).toHaveLength(1);
    expect(() => {
      stop();
    }).not.toThrow();
  });

  it("changes its generation when a different secret is read, and only then", () => {
    const dir = freshDir();
    const store = openPairingSecret({ dir });
    store.current();
    const initial = store.generation();

    store.current();
    expect(store.generation()).toBe(initial);
    rotatePairingSecret(dir);
    store.current();

    expect(store.generation()).toBe(initial + 1);
    store.current();
    expect(store.generation()).toBe(initial + 1);
  });
});
