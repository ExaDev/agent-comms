/**
 * The text form of a capability token: one line of base64url-encoded JSON, so a token can be handed from one person to another in a message and pasted back into a tool call. Delegated to the sans-IO Rust core (`#502`).
 */

import type { CapabilityToken } from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";

/** The token as a single whitespace-free line. */
export function encodeTokenText(token: CapabilityToken): string {
  return generatedCore.encodeTokenText(token);
}

/** The token a piece of text encodes. Throws INVALID_TOKEN when the text is not one, rather than returning something half-formed. */
export function decodeTokenText(text: string): CapabilityToken {
  return generatedCore.decodeTokenText(text);
}
