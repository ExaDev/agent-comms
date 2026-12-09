/**
 * Agent Comms — shared bridge helpers.
 *
 * Pure action parsing, delivery event formatting, and classification are
 * delegated to the Rust/Wasm core module (`generated/`). Side-effecting store
 * registration, project-room setup, and queue draining stay here.
 */

import * as path from "node:path";
import type { CommsStore } from "./comms-store.js";
import type { Visibility } from "./types.js";
import { ownerNamedRoomPath, slugRoomName } from "./room-path.js";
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

// ---------------------------------------------------------------------------
// ensureRegistered — recover or create an agent identity
// ---------------------------------------------------------------------------

export interface RegistrationResult {
  agentId: string;
  store: CommsStore;
  isNew: boolean;
}

/**
 * Recover an existing identity (from `identity.json`) or register a new agent.
 * Returns the agent ID and whether this was a fresh registration.
 */
export async function ensureRegistered(opts: {
  store: CommsStore;
  harness: string;
  cwd: string;
  defaultName: string;
  visibility?: Visibility;
  tags?: string[];
}): Promise<RegistrationResult> {
  await opts.store.init();

  const identity = await opts.store.readIdentity(opts.harness, opts.cwd);
  if (identity) {
    await opts.store.updateAgent(identity.id, {
      status: "active",
      pid: process.pid,
    });
    await ensureProjectRoom(opts.store, identity.id, opts.cwd);
    return { agentId: identity.id, store: opts.store, isNew: false };
  }

  const agent = await opts.store.registerAgent({
    name: opts.defaultName,
    harness: opts.harness,
    cwd: opts.cwd,
    pid: process.pid,
    visibility: opts.visibility ?? "visible",
    tags: opts.tags ?? [],
  });
  await ensureProjectRoom(opts.store, agent.id, opts.cwd);
  return { agentId: agent.id, store: opts.store, isNew: true };
}

// ---------------------------------------------------------------------------
// ensureProjectRoom — auto-create a room for the agent's working directory
// ---------------------------------------------------------------------------

/**
 * Ensure a project room exists for the given cwd and the agent is a member. Creates the room if needed and joins the agent. No-op if already a member. Returns the room ID.
 *
 * Every agent computes an owner-rooted path with itself as owner, so two agents in the same cwd do not currently converge on one shared room -- a real, deliberately deferred regression from the pre-core/room behaviour (see the design doc's OQ-2: deterministic lowest-device-id ownership is P3.4's own responsibility, once gossiped presence data is wired up here).
 */
export async function ensureProjectRoom(
  store: Readonly<CommsStore>,
  agentId: string,
  cwd: string,
): Promise<string> {
  const localName = slugRoomName(path.basename(cwd));
  const id = ownerNamedRoomPath(agentId, localName);

  // Check if the room already exists
  const existing = await store.getRoom(id);
  if (existing) {
    // Room exists — verify it's a project room (description matches pattern)
    if (!existing.members.includes(agentId)) {
      await store.joinRoom(id, agentId);
    }
    return id;
  }

  // Create — createRoom auto-joins the owner
  await store.createRoom({
    name: localName,
    type: "public",
    owner: agentId,
    description: `Project room for ${cwd}`,
  });

  return id;
}

// ---------------------------------------------------------------------------
// drainAndFormat — drain delivery queue, return formatted lines
// ---------------------------------------------------------------------------

export async function drainAndFormat(
  store: Readonly<CommsStore>,
  agentId: string,
): Promise<string[]> {
  const events = await store.drainDelivery(agentId);
  return events.map(formatDeliveryEvent);
}
