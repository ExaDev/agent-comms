/**
 * agent-comms — cross-harness LLM agent communication mesh.
 *
 * Usage:
 *   npx agent-comms              # in a terminal: setup (auto-detect and configure); with a piped stdin: serve MCP, as `bridge mcp`
 *   npx agent-comms setup        # same as above
 *   npx agent-comms status       # check current configuration
 *   npx agent-comms remove       # undo configuration
 *   npx agent-comms bridge <id>  # run a bridge (used by harness configs)
 *   npx agent-comms chat         # interactive TUI (web UI auto-starts)
 *   npx agent-comms send <room> <message>   # one-shot send
 *   npx agent-comms dm <agent> <message>     # one-shot DM
 *   npx agent-comms rooms                     # list rooms
 *   npx agent-comms agents                    # list agents
 *   npx agent-comms read <room>               # read room messages
 *   npx agent-comms account export <file>     # write this machine's account key, passphrase-sealed
 *   npx agent-comms account import <file>     # make this machine hold an exported account
 *   npx agent-comms account invite            # print a one-use invite that joins another machine to this account
 *   npx agent-comms account join              # join this machine to an account with an invite
 *
 * The bridge subcommand lets harnesses invoke the bridge via npx:
 *   .mcp.json:  \{ "command": "npx", "args": ["agent-comms", "bridge", "claude-code"] \}
 *   config.toml: command = "npx", args = ["agent-comms", "bridge", "codex"]
 */

import { bridges } from "./bridges/registry.js";
import { resolveDefaultCommand } from "./core/default-command.js";
import type { BridgeRunOptions } from "./core/index.js";
import { runTui } from "./bridges/user/tui.js";
import { runCli } from "./bridges/user/cli.js";
import { readHiddenLine, runAccountCommand } from "./account-cli.js";
import { openMachineAccountStore } from "./account-join-cli.js";
import { runGatewayCommand } from "./gateway-cli.js";
import * as readline from "node:readline/promises";
import { UnusableIdentityRecordError } from "./core/issuer-identity-file.js";
import { rotatePairingSecret } from "./bridges/user/web/web-pairing.js";

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

// Within the resolved arguments, index 0 is the subcommand and everything after it is the subcommand's own args.
const SUBCOMMAND_ARGS_START_INDEX = 1;

/** What the command line was started with, apart from the process itself, so a test can run the real dispatch against an isolated mesh. */
export interface CliOptions {
  /** The subcommand and its own arguments, without the node binary and the script path. */
  args: readonly string[];
  /** Whether stdin is a terminal: a bare command is the setup tool on one and the MCP server when stdin is piped. Undefined, which Node reports for a stream that is not a terminal, reads as piped. */
  stdinIsTerminal: boolean | undefined;
  /** Passed to a bridge the command starts; see BridgeRunOptions. Only a test sets it. */
  bridge?: Readonly<BridgeRunOptions> | undefined;
}

/** Runs the subcommand the arguments name, or the default one for a bare command (see resolveDefaultCommand). */
export function main(options: Readonly<CliOptions>): void {
  const resolvedArgs = resolveDefaultCommand(
    options.args,
    options.stdinIsTerminal ?? false,
  );
  const command = resolvedArgs[0] ?? "setup";

  switch (command) {
    case "setup":
    case "status":
    case "remove":
      console.error(
        `Command "${command}" runs via the native binary entrypoint (host-node.mjs).`,
      );
      process.exit(1);
      break;
    case "bridge": {
      const bridgeId = resolvedArgs[1];
      if (bridgeId === undefined) {
        console.error("Usage: agent-comms bridge <id>");
        process.exit(1);
      }
      runBridge(bridgeId, options.bridge);
      break;
    }
    case "chat": {
      const chatArgs = resolvedArgs.slice(SUBCOMMAND_ARGS_START_INDEX);
      runChat(chatArgs);
      break;
    }
    case "send":
    case "dm":
    case "rooms":
    case "agents":
    case "read": {
      const cliArgs = resolvedArgs.slice(SUBCOMMAND_ARGS_START_INDEX);
      runUserCli(command, cliArgs);
      break;
    }
    case "account": {
      runAccountCommand(resolvedArgs.slice(SUBCOMMAND_ARGS_START_INDEX), {
        readSecret: readHiddenLine,
        log: (line) => {
          console.log(line);
        },
        env: process.env,
        openStore: openMachineAccountStore,
      }).then(
        () => {
          // The store an invite or join ran leaves timers and sockets behind it, so the command ends the process itself once it is done.
          process.exit(0);
        },
        (err: unknown) => {
          console.error(err instanceof Error ? err.message : String(err));
          process.exit(1);
        },
      );
      break;
    }
    case "pairing": {
      if (resolvedArgs[1] !== "rotate" || resolvedArgs.length > 2) {
        console.error("Usage: agent-comms pairing rotate");
        process.exit(1);
      }
      rotatePairingSecret();
      console.log(
        "The pairing secret has been replaced. A running bridge ends the hosted dashboard's open connections within a second, and every browser paired with the hosted dashboard must pair again, from each running bridge's /pair page.",
      );
      process.exit(0);
      break;
    }
    case "gateway": {
      runGatewayCommand(resolvedArgs.slice(SUBCOMMAND_ARGS_START_INDEX), {
        stdinIsTerminal: options.stdinIsTerminal ?? false,
        readSecret: readHiddenLine,
        ask: askOnTerminal,
        log: (line) => {
          console.log(line);
        },
      }).then(
        () => {
          process.exit(0);
        },
        (err: unknown) => {
          console.error(err instanceof Error ? err.message : String(err));
          process.exit(1);
        },
      );
      break;
    }
    default:
      console.log(
        "Usage: agent-comms [setup|status|remove|bridge <id>|chat|send|dm|rooms|agents|read|account <export|import|invite|join>|pairing rotate|gateway redeem]",
      );
      console.log(
        "With no subcommand: setup when stdin is a terminal, the MCP server when it is not.",
      );
      process.exit(1);
  }
}

// ---------------------------------------------------------------------------
// Bridge runner
// ---------------------------------------------------------------------------

/** Asks one question on the terminal and returns the answer as typed. */
async function askOnTerminal(question: string): Promise<string> {
  const rl = readline.createInterface({
    input: process.stdin,
    output: process.stderr,
  });
  try {
    return await rl.question(question);
  } finally {
    rl.close();
  }
}

function runBridge(
  id: string,
  options: Readonly<BridgeRunOptions> | undefined,
): void {
  const bridge = bridges[id];
  if (!bridge) {
    console.error(
      `Unknown bridge: ${id}. Available: ${Object.keys(bridges).join(", ")}`,
    );
    process.exit(1);
  }
  Promise.resolve(bridge.run(options)).catch(exitWithError);
}

/** Prints why a command could not start and exits non-zero. An unusable identity file's message already says what to do about it, so it is printed without the stack trace that would bury it. */
function exitWithError(err: unknown): never {
  console.error(err instanceof UnusableIdentityRecordError ? err.message : err);
  process.exit(1);
}

function parseNameArg(args: readonly string[]): {
  name: string;
  rest: readonly string[];
} {
  const nameIdx = args.indexOf("--name");
  if (nameIdx !== -1) {
    const val = args[nameIdx + 1];
    if (val !== undefined) {
      return {
        name: val,
        rest: [...args.slice(0, nameIdx), ...args.slice(nameIdx + 2)],
      };
    }
  }
  return { name: "Joe", rest: args };
}

function runChat(args: readonly string[]): void {
  const { name } = parseNameArg(args);
  runTui(name).catch(exitWithError);
}

function runUserCli(cliCommand: string, args: readonly string[]): void {
  const { name, rest } = parseNameArg(args);
  runCli(cliCommand, rest, name).catch(exitWithError);
}
