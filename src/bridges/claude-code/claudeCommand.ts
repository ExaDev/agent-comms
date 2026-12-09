/**
 * The `ps -o comm=` forms a Claude Code CLI process takes, delegated to the
 * Rust/Wasm core module (`generated/`).
 */

import { isClaudeCodeComm as wasmIsClaudeCodeComm } from "../../../generated/core.js";

/** Whether a `ps -o comm=` value names a Claude Code CLI process. */
export function isClaudeCodeComm(comm: string): boolean {
  return wasmIsClaudeCodeComm(comm);
}

/** The same set as `CLAUDE_COMM`, as the `case` patterns `hooks/drain.sh` uses; a test holds the two in step. */
export const CLAUDE_COMM_SHELL_PATTERNS =
  "*/claude|claude|*/claude/versions/[0-9]*";
