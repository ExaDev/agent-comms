/**
 * Agent Comms — shared bridge helpers.
 *
 * All pure logic and orchestration run inside the Rust/Wasm core module
 * (`generated/`), leaving this file as a thin Node-host wrapper supplying
 * `process.pid` and `process.platform`.
 */

import type { CommsStore } from "./comms-store.js";
import type { Visibility } from "./types.js";
import * as generatedCore from "../../generated/core.js";
import * as generatedSchemas from "../../generated/schemas.js";

export const MCP_TOOL_PARAMS = generatedSchemas.MCP_TOOL_PARAMS;
export type ToolParams = generatedSchemas.ToolParams;

const InvalidToolParamsErrorClass = generatedCore.InvalidToolParamsError;
export type InvalidToolParamsError = generatedCore.InvalidToolParamsError;
export { InvalidToolParamsErrorClass as InvalidToolParamsError };

export const buildAction = generatedCore.buildAction;
export const extractStreamingBehavior = generatedCore.extractStreamingBehavior;
export const formatDeliveryEvent = generatedCore.formatDeliveryEvent;
export const isActionableEvent = generatedCore.isActionableEvent;

export interface RegistrationResult {
  agentId: string;
  store: CommsStore;
  isNew: boolean;
}

function hostPathStyle(): "posix" | "windows" {
  return process.platform === "win32" ? "windows" : "posix";
}

/**
 * Recover an existing identity (from `identity.json`) or register a new agent.
 * Returns the agent ID and whether this was a fresh registration.
 */
export async function ensureRegistered(
  opts: Readonly<{
    store: CommsStore;
    harness: string;
    cwd: string;
    defaultName: string;
    visibility?: Visibility;
    tags?: string[];
  }>,
): Promise<RegistrationResult> {
  return generatedCore.ensureRegistered({
    ...opts,
    pid: process.pid,
    pathStyle: hostPathStyle(),
  });
}

/**
 * Ensure a project room exists for the given cwd and the agent is a member. Creates the room if needed and joins the agent. No-op if already a member. Returns the room ID.
 */
export async function ensureProjectRoom(
  store: Readonly<CommsStore>,
  agentId: string,
  cwd: string,
): Promise<string> {
  return generatedCore.ensureProjectRoom(store, agentId, cwd, hostPathStyle());
}

/** Drain agent's delivery queue and format each event into a notification line. */
export async function drainAndFormat(
  store: Readonly<CommsStore>,
  agentId: string,
): Promise<string[]> {
  return generatedCore.drainAndFormat(store, agentId);
}
