/**
 * Wire protocol — framing, encoding, and message types for the TCP mesh.
 *
 * Pure encoding, type guards, and state normalisation delegate to the Rust/Wasm
 * core module (`generated/`); MessageBuffer keeps its stateful NDJSON buffer here.
 */

import {
  encodeMessage,
  isMeshMessage as wasmIsMeshMessage,
  normaliseWireState as wasmNormaliseWireState,
} from "../../generated/core.js";
import type {
  AgentIdentity,
  MeshMessage as CoreMeshMessage,
  MeshStatePatch as CoreMeshStatePatch,
  PeerInfo as CorePeerInfo,
  Room,
  SerialisedState as CoreSerialisedState,
} from "./types.js";

export type MeshMessage = CoreMeshMessage;
export type MeshStatePatch = CoreMeshStatePatch;
export type PeerInfo = CorePeerInfo;
export type SerialisedState = CoreSerialisedState;

// ---------------------------------------------------------------------------
// Framing — newline-delimited JSON
// ---------------------------------------------------------------------------

export function encode(msg: MeshMessage): string {
  return encodeMessage(msg);
}

export class MessageBuffer {
  private buffer = "";

  append(data: string): unknown[] {
    this.buffer += data;
    const results: unknown[] = [];
    let idx = this.buffer.indexOf("\n");
    while (idx !== -1) {
      const line = this.buffer.slice(0, idx);
      this.buffer = this.buffer.slice(idx + 1);
      if (line.length > 0) {
        try {
          results.push(JSON.parse(line));
        } catch {
          /* skip malformed lines */
        }
      }
      idx = this.buffer.indexOf("\n");
    }
    return results;
  }
}

// ---------------------------------------------------------------------------
// Type guard & wire evolution tolerance
// ---------------------------------------------------------------------------

/** Type guard checking whether an unknown value is a valid wire MeshMessage. */
export function isMeshMessage(value: unknown): value is MeshMessage {
  return wasmIsMeshMessage(value);
}

export interface WireStateInput {
  agents?: Record<
    string,
    Omit<AgentIdentity, "version"> & { version?: number }
  >;
  rooms?: Record<string, Omit<Room, "version"> & { version?: number }>;
  messages?: SerialisedState["messages"];
  dms?: SerialisedState["dms"];
  deliveryQueues?: SerialisedState["deliveryQueues"];
}

export function normaliseWireState(state: WireStateInput): SerialisedState {
  return wasmNormaliseWireState(state);
}
