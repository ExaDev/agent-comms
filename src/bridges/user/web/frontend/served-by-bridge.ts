/**
 * Whether the page was served by a bridge's own web server, delegated to the
 * Rust/Wasm core module (`generated/`).
 */

import { isServedByBridge as wasmIsServedByBridge } from "../../../../../generated/core.js";

/** Whether the dashboard is served from the bridge server rather than standalone static assets. */
export function isServedByBridge(loc: {
  readonly host: string;
  readonly protocol: string;
}): boolean {
  return wasmIsServedByBridge(loc);
}
