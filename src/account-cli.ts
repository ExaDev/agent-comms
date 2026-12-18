/**
 * `agent-comms account <export|import|invite|join>` (agent-comms#344): the deliberate, consented ways the account key that lets one user principal span machines leaves or reaches a machine. Export and import carry the key as a passphrase-sealed bundle (account-bundle.ts), written to a new owner-only file and never printed; the passphrase comes from AGENT_COMMS_ACCOUNT_PASSPHRASE when set, else from a prompt that does not echo. Invite and join carry it over the mesh (account-join-cli.ts). All four are commands a person runs, never agent_comms tool actions, so nothing an agent is told can move the account and no key or invite lands in an agent's transcript.
 */

import {
  inviteToAccount,
  joinAccount,
  type AccountCliStore,
} from "./account-join-cli.js";

/** Where a script supplies the passphrase instead of typing it. */
export const ACCOUNT_PASSPHRASE_ENV = "AGENT_COMMS_ACCOUNT_PASSPHRASE";

export const ACCOUNT_USAGE = [
  "Usage: agent-comms account export <file>",
  "       agent-comms account import <file>",
  "       agent-comms account invite [--ttl-minutes <n>] [--sign-key <file>]",
  "       agent-comms account join [--public-key <file>] [--fingerprint <hex>] [--label <name>]",
  "",
  "An invite without --sign-key is a bearer hint, not authentication: the machine that joins with it trusts whatever device the invite names, whoever wrote it, so carry it only over a channel you trust.",
  "--public-key and --fingerprint on join require a signed invite and refuse an unsigned one.",
].join("\n");

export interface AccountCliIo {
  /** Reads a secret (a passphrase, an invite) without echoing it. */
  readSecret: (prompt: string) => Promise<string>;
  log: (line: string) => void;
  env: Readonly<Record<string, string | undefined>>;
  /** Starts a store on this machine's mesh for invite and join, which need one to reach the other machine. */
  openStore: () => Promise<AccountCliStore>;
}

/** Runs one `account` subcommand (`invite`/`join`; `export`/`import` run natively via host-node.mjs). */
export async function runAccountCommand(
  args: readonly string[],
  io: Readonly<AccountCliIo>,
): Promise<void> {
  const [subcommand, ...rest] = args;
  if (subcommand === "invite") {
    await inviteToAccount(rest, io);
    return;
  }
  if (subcommand === "join") {
    await joinAccount(rest, io);
    return;
  }
  if (subcommand === "export" || subcommand === "import") {
    throw new Error(
      `Account ${subcommand} runs via the native binary entrypoint (host-node.mjs).`,
    );
  }
  throw new Error(ACCOUNT_USAGE);
}

/** What one keypress does to a hidden line being typed. */
export type HiddenLineStep =
  | { kind: "typing"; value: string }
  | { kind: "done"; value: string }
  | { kind: "failed"; message: string };

const END_OF_TEXT = "\u0003";
const END_OF_TRANSMISSION = "\u0004";
const BACKSPACE = "\b";
const DELETE = "\u007f";
/** Every character ordered before this one is a C0 control character, none of which a passphrase can hold. */
const FIRST_PRINTABLE = " ";

/** Applies one character typed at a hidden prompt to the line so far. Enter, or Ctrl-D on a line with something on it, ends the line; Ctrl-C, and Ctrl-D on an empty line, cancel it. Backspace and Delete remove the last character. An escape sequence (an arrow or function key) or any other control character is refused rather than kept, since it would end up in the value invisibly and could never be typed the same way again. */
export function hiddenLineStep(
  value: string,
  character: string,
): HiddenLineStep {
  if (character === "\r" || character === "\n") return { kind: "done", value };
  if (character === END_OF_TEXT)
    return { kind: "failed", message: "Cancelled" };
  if (character === END_OF_TRANSMISSION) {
    return value === ""
      ? { kind: "failed", message: "Cancelled: no input before end of input" }
      : { kind: "done", value };
  }
  if (character === BACKSPACE || character === DELETE) {
    // A terminal's backspace removes one visible character, which may be several code points.
    const graphemes = Array.from(
      new Intl.Segmenter().segment(value),
      ({ segment }) => segment,
    );
    return { kind: "typing", value: graphemes.slice(0, -1).join("") };
  }
  // Escape, which starts every arrow and function key's sequence, is one of these.
  if (character < FIRST_PRINTABLE) {
    return {
      kind: "failed",
      message:
        "Arrow keys, Escape and other control keys cannot be used at this prompt, since they would be kept in it invisibly; start again and type it plainly",
    };
  }
  return { kind: "typing", value: value + character };
}

/** Reads one line from a terminal with echo off, keystroke by keystroke as hiddenLineStep describes. Throws when stdin is not a terminal, since there is nowhere to prompt; a bundle passphrase can then come from ACCOUNT_PASSPHRASE_ENV instead. */
export async function readHiddenLine(prompt: string): Promise<string> {
  const { stdin, stderr } = process;
  if (!stdin.isTTY) {
    throw new Error(
      `No terminal to ask on (${prompt.trim()}); a bundle passphrase can be set in ${ACCOUNT_PASSPHRASE_ENV} instead`,
    );
  }
  stderr.write(prompt);
  stdin.setRawMode(true);
  stdin.setEncoding("utf-8");
  stdin.resume();
  return new Promise((resolve, reject) => {
    let value = "";
    // Replaced once the listener exists, so the listener can detach itself.
    let finish = (): void => undefined;
    const onData = (chunk: string): void => {
      for (const character of chunk) {
        const step = hiddenLineStep(value, character);
        if (step.kind === "typing") {
          value = step.value;
          continue;
        }
        finish();
        if (step.kind === "done") resolve(step.value);
        else reject(new Error(step.message));
        return;
      }
    };
    finish = (): void => {
      stdin.off("data", onData);
      stdin.setRawMode(false);
      stdin.pause();
      stderr.write("\n");
    };
    stdin.on("data", onData);
  });
}
