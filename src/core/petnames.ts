/**
 * Petnames (agent-comms#345): the viewer's own labels for device-ids, stored at ~/.agent-comms/petnames.json or in memory.
 */

import * as generatedCore from "../../generated/core.js";
import type { DataDirectoryLocation } from "./data-directory.js";
import { nodeHost } from "./node-host.js";

export interface PetnamesLocation extends DataDirectoryLocation {
  /** Directory override; defaults to ~/.agent-comms. */
  dir?: string | undefined;
}

export class Petnames {
  private readonly store: generatedCore.CorePetnamesStore;

  constructor(location?: Readonly<PetnamesLocation>) {
    this.store = generatedCore.createPetnames(nodeHost, location);
  }

  /** Every label the viewer has set, keyed by lowercase device-id. */
  list(): Map<string, string> {
    return this.store.list();
  }

  /** Labels deviceHex (a full device-id, hex, case-insensitive) as name, replacing any earlier label. */
  set(deviceHex: string, name: string): string {
    return this.store.set(deviceHex, name);
  }

  /** Removes deviceHex's label. Returns whether there was one. */
  clear(deviceHex: string): boolean {
    return this.store.clear(deviceHex);
  }
}
