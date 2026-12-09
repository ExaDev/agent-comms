/**
 * Resolves what a bare `agent-comms` (no subcommand) should do from how it was
 * started (agent-comms#339), delegated to the Rust/Wasm core module (`generated/`).
 */

import * as generatedCore from "../../generated/core.js";

/** Resolves what a bare `agent-comms` invocation should run based on flags and TTY state. */
export const resolveDefaultCommand = generatedCore.resolveDefaultCommand;
