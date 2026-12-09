/**
 * Timestamps that arrive as text and decide whether something has expired,
 * delegated to the Rust/Wasm core module (`generated/`).
 */

import {
  isIsoTimestamp as wasmIsIsoTimestamp,
  parseIsoTimestampMs as wasmParseIsoTimestampMs,
} from "../../generated/core.js";

/** Whether `value` parses as a valid ISO 8601 timestamp string. */
export function isIsoTimestamp(value: string): boolean {
  return wasmIsIsoTimestamp(value);
}

/** Parses an ISO 8601 timestamp string into epoch milliseconds, or `undefined` when invalid. */
export function parseIsoTimestampMs(value: string): number | undefined {
  return wasmParseIsoTimestampMs(value);
}
