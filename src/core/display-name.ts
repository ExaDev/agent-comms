/**
 * Display naming convention for anything identified by a device-id
 * (agent-comms#345): petname first, then quoted self-asserted name, then short
 * id — delegated to the Rust/Wasm core module (`generated/`).
 */

import * as generatedCore from "../../generated/core.js";

export const formatDisplayName = generatedCore.formatDisplayName;
export const formatNames = generatedCore.formatNames;
export const MAX_DISPLAY_NAME_LENGTH = generatedCore.MAX_DISPLAY_NAME_LENGTH;
export const SHORT_ID_LENGTH = generatedCore.SHORT_ID_LENGTH;
export const shortId = generatedCore.shortId;

/** Everything a display name is built from. Both names are optional; the id never is. */
export interface DisplayNameParts {
  /** The full device-id (hex). */
  id: string;
  /** The viewer's own label for this id, if they set one. */
  petname?: string | undefined;
  /** The name the subject asserts for itself, if it has one. */
  selfName?: string | undefined;
}

/**
 * raw trimmed, when it is usable as a display name: not empty, at most
 * MAX_DISPLAY_NAME_LENGTH characters, and free of control characters.
 */
export function parseDisplayName(raw: string): string | undefined {
  return generatedCore.parseDisplayName(raw);
}
