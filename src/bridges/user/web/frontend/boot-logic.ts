/**
 * Boot logic helpers, delegated to the Rust/Wasm core module (`generated/`).
 */

import {
  hasConnectedBefore as wasmHasConnectedBefore,
  shouldAutoConnect as wasmShouldAutoConnect,
} from "../../../../../generated/core.js";

/** Check whether the user has previously connected to a mesh. */
export function hasConnectedBefore(storage: Storage): boolean {
  return wasmHasConnectedBefore(storage.getItem("agent-comms-connected"));
}

/** Whether to connect on load without waiting for the user. */
export function shouldAutoConnect(
  location: { readonly host: string; readonly protocol: string },
  storage: Storage,
): boolean {
  return wasmShouldAutoConnect(
    location,
    storage.getItem("agent-comms-connected"),
  );
}
