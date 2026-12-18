/**
 * Locale-independent string orderings (UTF-16 code units and ASCII case-folded
 * display names), delegated to the Rust/Wasm core module (`generated/`).
 */

import {
  compareCodeUnits as wasmCompareCodeUnits,
  compareDisplayNames as wasmCompareDisplayNames,
} from "../../generated/core.js";

/** Orders two strings by UTF-16 code units, independent of locale. */
export function compareCodeUnits(a: string, b: string): number {
  return wasmCompareCodeUnits(a, b);
}

/** Orders two display names using ASCII case-folded comparison, falling back to code units. */
export function compareDisplayNames(a: string, b: string): number {
  return wasmCompareDisplayNames(a, b);
}
