/**
 * Deadlines for manage-requests sent to another device, delegated to the
 * Rust/Wasm core module (`generated/`).
 */

import type { ManageCommand } from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";

export const APPROVAL_RESPONSE_GRACE_MS =
  generatedCore.APPROVAL_RESPONSE_GRACE_MS;
export const ROOM_JOIN_APPROVAL_TIMEOUT_MS =
  generatedCore.ROOM_JOIN_APPROVAL_TIMEOUT_MS;
export const ROOM_REQUEST_TIMEOUT_MS = generatedCore.ROOM_REQUEST_TIMEOUT_MS;

/** The deadline the sender should give this request. */
export function manageRequestTimeoutMs(
  command: Readonly<ManageCommand>,
  approvalWindowMs: number,
): number {
  const verb =
    typeof command.params.verb === "string" ? command.params.verb : undefined;
  return generatedCore.manageRequestTimeoutMs(verb, approvalWindowMs);
}
