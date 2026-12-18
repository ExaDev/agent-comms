/**
 * Persistent machine identity (agent-comms#343): one keypair per OS account per host, stored at ~/.agent-comms/machine-identity.json.
 */

import * as generatedCore from "../../generated/core.js";
import type { PeerIdentity } from "./identity.js";
import { nodeHost } from "./node-host.js";

export interface MachineIdentityOptions {
  /** Directory override for tests; defaults to ~/.agent-comms. */
  dir?: string;
}

/** The machine identity file for options. */
export function machineIdentityFile(
  options?: Readonly<MachineIdentityOptions>,
): string {
  return generatedCore.machineIdentityFile(nodeHost, options);
}

/** Loads this account's machine identity for this host, creating it on first use. */
export function loadOrCreateMachineIdentity(
  options?: Readonly<MachineIdentityOptions>,
): PeerIdentity {
  return generatedCore.loadOrCreateMachineIdentity(nodeHost, options);
}

/** The name this machine asserts for itself, or undefined when it has none or the machine identity has not been created yet. */
export function loadMachineDisplayName(
  options?: Readonly<MachineIdentityOptions>,
): string | undefined {
  return generatedCore.loadMachineDisplayName(nodeHost, options);
}

/** Sets (or, given undefined, clears) the name this machine asserts for itself. */
export async function saveMachineDisplayName(
  options: Readonly<MachineIdentityOptions> | undefined,
  displayName: string | undefined,
): Promise<void> {
  await generatedCore.saveMachineDisplayName(nodeHost, options, displayName);
}
