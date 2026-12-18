/**
 * Unit tests for the account key's export and import (agent-comms#344): the passphrase-sealed bundle, the `account export`/`account import` commands built on it, and what importing does to the machine it lands on.
 */

import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { createSystemClock } from "wire-mesh-core/adapters/system-clock";
import { deviceIdToHex } from "wire-mesh-core/domain/device-id";
import {
  MIN_ACCOUNT_PASSPHRASE_LENGTH,
  openAccountBundle,
  openAccountKeyFromInvite,
  sealAccountBundle,
  sealAccountKeyForInvite,
} from "../core/account-bundle.js";
import { openAccountLedger } from "../core/account-ledger-store.js";
import { generateIdentity } from "../core/identity.js";
import { randomId } from "../core/random-id.js";
import {
  importAccountKey,
  loadUserDisplayName,
  readAccountContents,
  saveUserDisplayName,
  loadOrCreateLedgerWriterNonce,
  loadOrCreateUserIdentity,
} from "../core/user-identity.js";
import { generateWriterNonce } from "../core/account-ledger-crypto.js";
import { ACCOUNT_PASSPHRASE_ENV } from "../account-cli.js";
import { scratchDirectory } from "./scratch-directory.helper.js";

const PASSPHRASE = "correct horse battery staple";
const HOST_NODE = fileURLToPath(
  new URL("../../host-node.mjs", import.meta.url),
);

function tempDir(): string {
  return scratchDirectory("agent-comms-account-transfer-");
}

function principalIn(dir: string): string {
  return deviceIdToHex(
    Uint8Array.from(loadOrCreateUserIdentity({ dir }).deviceId),
  );
}

function runNativeAccountCli(
  args: readonly string[],
  options: Readonly<{ dir: string; passphrase?: string }>,
): { lines: string[]; stderr: string } {
  const baseEnv = Object.fromEntries(
    Object.entries(process.env).filter(
      ([key]) => key !== ACCOUNT_PASSPHRASE_ENV,
    ),
  );
  const env: Record<string, string | undefined> =
    options.passphrase === undefined
      ? { ...baseEnv, AGENT_COMMS_DATA_DIR: options.dir }
      : {
          ...baseEnv,
          AGENT_COMMS_DATA_DIR: options.dir,
          [ACCOUNT_PASSPHRASE_ENV]: options.passphrase,
        };
  const result = spawnSync(process.execPath, [HOST_NODE, "account", ...args], {
    encoding: "utf-8",
    env,
  });
  if (result.status !== 0) {
    throw new Error(result.stderr || result.stdout || "account CLI failed");
  }
  return {
    lines: result.stdout.split("\n").filter((line) => line !== ""),
    stderr: result.stderr,
  };
}

describe("account bundle", () => {
  const privateKey = generateIdentity().privateKey;
  const contents = { privateKey, displayName: "work account" };

  it("round-trips the key under the right passphrase", () => {
    const bundle = sealAccountBundle(contents, PASSPHRASE);

    expect(openAccountBundle(bundle, PASSPHRASE)).toEqual(contents);
  });

  it("round-trips an account that has no name", () => {
    const bundle = sealAccountBundle({ privateKey }, PASSPHRASE);

    expect(openAccountBundle(bundle, PASSPHRASE)).toEqual({ privateKey });
  });

  it("never holds the key in the clear", () => {
    const bundle = sealAccountBundle(contents, PASSPHRASE);

    expect(bundle).not.toContain("PRIVATE KEY");
    expect(Buffer.from(bundle, "base64url").toString("utf-8")).not.toContain(
      "PRIVATE KEY",
    );
  });

  it("refuses the wrong passphrase", () => {
    const bundle = sealAccountBundle(contents, PASSPHRASE);

    expect(() => openAccountBundle(bundle, `${PASSPHRASE}!`)).toThrow(
      expect.objectContaining({ code: "WRONG_PASSPHRASE" }),
    );
  });

  it("refuses a passphrase shorter than the minimum", () => {
    expect(() =>
      sealAccountBundle(
        contents,
        "x".repeat(MIN_ACCOUNT_PASSPHRASE_LENGTH - 1),
      ),
    ).toThrow(expect.objectContaining({ code: "WEAK_PASSPHRASE" }));
  });

  it("refuses text that is not a bundle", () => {
    expect(() => openAccountBundle("hello", PASSPHRASE)).toThrow(
      expect.objectContaining({ code: "INVALID_BUNDLE" }),
    );
  });

  it("opens a key sealed for an invite only under that same invite", () => {
    const invite = {
      code: "abc",
      expiresAt: "2030-01-01T00:00:00.000Z",
      deviceId: "aa",
    };
    const sealed = sealAccountKeyForInvite(contents, invite);

    expect(openAccountKeyFromInvite(sealed, invite)).toEqual(contents);
    expect(() =>
      openAccountKeyFromInvite(sealed, { ...invite, code: "abd" }),
    ).toThrow(expect.objectContaining({ code: "INVALID_BUNDLE" }));
  });
});

describe("account export and import", () => {
  it("round-trips the account from one machine to another", () => {
    const machineA = tempDir();
    const machineB = tempDir();
    const file = path.join(tempDir(), "account.bundle");
    const principal = principalIn(machineA);

    runNativeAccountCli(["export", file], {
      dir: machineA,
      passphrase: PASSPHRASE,
    });
    runNativeAccountCli(["import", file], {
      dir: machineB,
      passphrase: PASSPHRASE,
    });

    expect(principalIn(machineB)).toBe(principal);
    expect(fs.readFileSync(file, "utf-8")).not.toContain("PRIVATE KEY");
  });

  it("carries the account's name to the importing machine, and keeps it when a later import names none", async () => {
    const machineA = tempDir();
    const machineB = tempDir();
    const file = path.join(tempDir(), "account.bundle");
    loadOrCreateUserIdentity({ dir: machineA });
    await saveUserDisplayName({ dir: machineA }, "work account");

    runNativeAccountCli(["export", file], {
      dir: machineA,
      passphrase: PASSPHRASE,
    });
    runNativeAccountCli(["import", file], {
      dir: machineB,
      passphrase: PASSPHRASE,
    });

    expect(loadUserDisplayName({ dir: machineB })).toBe("work account");
    await importAccountKey(
      { dir: machineB },
      { privateKey: readAccountContents({ dir: machineB }).privateKey },
    );
    expect(loadUserDisplayName({ dir: machineB })).toBe("work account");
  });

  it("refuses a bundle whose name breaks the display-name rules", () => {
    const bundle = sealAccountBundle(
      {
        privateKey: generateIdentity().privateKey,
        displayName: "bad\u001b[2J",
      },
      PASSPHRASE,
    );

    expect(() => openAccountBundle(bundle, PASSPHRASE)).toThrow(
      expect.objectContaining({ code: "INVALID_BUNDLE" }),
    );
  });

  it("gives the importing machine its own ledger writer, never the exporting machine's", async () => {
    const machineA = tempDir();
    const machineB = tempDir();
    const file = path.join(tempDir(), "account.bundle");
    loadOrCreateUserIdentity({ dir: machineA });
    const nonceA = await loadOrCreateLedgerWriterNonce(
      { dir: machineA },
      generateWriterNonce,
    );

    runNativeAccountCli(["export", file], {
      dir: machineA,
      passphrase: PASSPHRASE,
    });
    runNativeAccountCli(["import", file], {
      dir: machineB,
      passphrase: PASSPHRASE,
    });

    const nonceB = await loadOrCreateLedgerWriterNonce(
      { dir: machineB },
      generateWriterNonce,
    );
    expect(nonceB).not.toEqual(nonceA);
  });

  it("lets the imported machine read the ledger it replicates from the exporting one", async () => {
    const machineA = tempDir();
    const machineB = tempDir();
    const file = path.join(tempDir(), "account.bundle");
    const clock = createSystemClock();
    const ledgerA = await openAccountLedger({
      userIdentityOptions: { dir: machineA },
      userIdentity: loadOrCreateUserIdentity({ dir: machineA }),
      clock,
    });
    const tokenId = randomId();
    await ledgerA.recordGrant("device", "device-a", tokenId);

    runNativeAccountCli(["export", file], {
      dir: machineA,
      passphrase: PASSPHRASE,
    });
    runNativeAccountCli(["import", file], {
      dir: machineB,
      passphrase: PASSPHRASE,
    });
    const ledgerB = await openAccountLedger({
      userIdentityOptions: { dir: machineB },
      userIdentity: loadOrCreateUserIdentity({ dir: machineB }),
      clock,
    });
    for (const have of await ledgerA.announcements()) {
      const request = await ledgerB.handleDataFrame(have);
      if (request?.type !== "data-request") continue;
      const entries = await ledgerA.handleDataFrame(request);
      if (entries !== null) await ledgerB.handleDataFrame(entries);
    }

    const grants = await ledgerB.outstandingGrants("device", "device-a");
    expect(grants.map((grant) => grant.tokenId)).toEqual([tokenId]);
  });

  it("sets aside a different account the importing machine already held", () => {
    const machineA = tempDir();
    const machineB = tempDir();
    const file = path.join(tempDir(), "account.bundle");
    const previous = principalIn(machineB);

    runNativeAccountCli(["export", file], {
      dir: machineA,
      passphrase: PASSPHRASE,
    });
    const output = runNativeAccountCli(["import", file], {
      dir: machineB,
      passphrase: PASSPHRASE,
    });

    const replaced = path.join(
      machineB,
      `user-identity.replaced-${previous}.json`,
    );
    expect(fs.existsSync(replaced)).toBe(true);
    expect(principalIn(machineB)).toBe(principalIn(machineA));
    expect(output.lines.join("\n")).toContain(replaced);
  });

  it("does not overwrite an existing file on export", () => {
    const machineA = tempDir();
    const file = path.join(tempDir(), "account.bundle");
    fs.writeFileSync(file, "keep me");

    expect(() =>
      runNativeAccountCli(["export", file], {
        dir: machineA,
        passphrase: PASSPHRASE,
      }),
    ).toThrow(/EEXIST/);
    expect(fs.readFileSync(file, "utf-8")).toBe("keep me");
  });

  it("takes the passphrase from the environment and refuses a non-TTY prompt when unset", () => {
    const machineA = tempDir();
    const machineB = tempDir();
    const file = path.join(tempDir(), "account.bundle");

    expect(() =>
      runNativeAccountCli(["export", file], { dir: machineA }),
    ).toThrow(new RegExp(ACCOUNT_PASSPHRASE_ENV));

    runNativeAccountCli(["export", file], {
      dir: machineA,
      passphrase: PASSPHRASE,
    });
    runNativeAccountCli(["import", file], {
      dir: machineB,
      passphrase: PASSPHRASE,
    });

    expect(principalIn(machineB)).toBe(principalIn(machineA));
  });

  it("imports back and forth between two accounts, keeping each replaced one set aside", async () => {
    const machine = tempDir();
    const first = loadOrCreateUserIdentity({ dir: machine });
    const second = generateIdentity();
    const firstHex = deviceIdToHex(Uint8Array.from(first.deviceId));
    const secondHex = deviceIdToHex(Uint8Array.from(second.deviceId));

    await importAccountKey({ dir: machine }, { privateKey: second.privateKey });
    await importAccountKey({ dir: machine }, { privateKey: first.privateKey });
    const result = await importAccountKey(
      { dir: machine },
      { privateKey: second.privateKey },
    );

    expect(principalIn(machine)).toBe(secondHex);
    expect(result.replacedFile).toBe(
      path.join(machine, `user-identity.replaced-${firstHex}.json`),
    );
    expect(fs.readdirSync(machine).sort()).toEqual(
      [
        "user-identity.json",
        `user-identity.replaced-${firstHex}.json`,
        `user-identity.replaced-${secondHex}.json`,
      ].sort(),
    );
  });

  it("refuses to set an account aside over a file holding a different key", async () => {
    const machine = tempDir();
    const held = loadOrCreateUserIdentity({ dir: machine });
    const heldHex = deviceIdToHex(Uint8Array.from(held.deviceId));
    const setAsideFile = path.join(
      machine,
      `user-identity.replaced-${heldHex}.json`,
    );
    const damaged = `${JSON.stringify({ privateKey: generateIdentity().privateKey, certificate: "x", expiresAt: new Date().toISOString() })}\n`;
    fs.writeFileSync(setAsideFile, damaged);

    await expect(
      importAccountKey(
        { dir: machine },
        { privateKey: generateIdentity().privateKey },
      ),
    ).rejects.toThrow(
      expect.objectContaining({ code: "ACCOUNT_SET_ASIDE_CONFLICT" }),
    );
    expect(fs.readFileSync(setAsideFile, "utf-8")).toBe(damaged);
    expect(principalIn(machine)).toBe(heldHex);
  });

  it("changes nothing when the machine already holds the imported account", async () => {
    const machineA = tempDir();
    const identity = loadOrCreateUserIdentity({ dir: machineA });

    const result = await importAccountKey(
      { dir: machineA },
      { privateKey: identity.privateKey },
    );

    expect(result.replacedFile).toBeUndefined();
    expect(fs.readdirSync(machineA)).toEqual(["user-identity.json"]);
  });
});
