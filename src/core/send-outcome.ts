/**
 * send-outcome -- classifies directed room-domain manage outcomes and formats
 * refusals and delivery status summaries (delegated to `generated/core.js`).
 */

import type { ManageOutcome } from "wire-mesh-core/domain/mesh-session";
import {
  classifyManageOutcome as wasmClassifyManageOutcome,
  describeMessageDeliveryFor as wasmDescribeMessageDeliveryFor,
  describeRefusal as wasmDescribeRefusal,
} from "../../generated/core.js";
import type { MessageDelivery, TransientSendFailure } from "./types.js";

export type RoomRequestOutcome =
  | { kind: "delivered" }
  | { kind: "undelivered"; reason: TransientSendFailure }
  | { kind: "refused"; code: string; message?: string };

/** Classifies a wire manage-outcome into delivered, undelivered, or refused. */
export function classifyManageOutcome(
  outcome: Readonly<ManageOutcome>,
): RoomRequestOutcome {
  const classified =
    outcome.result === "ok"
      ? wasmClassifyManageOutcome("ok")
      : wasmClassifyManageOutcome("error", outcome.code, outcome.message);
  if (classified.kind === "refused") {
    return {
      kind: "refused",
      code: classified.code,
      ...(classified.message !== undefined && { message: classified.message }),
    };
  }
  return classified;
}

/** Formats a permanent refusal code and optional peer message. */
export function describeRefusal(
  outcome: Readonly<{ code: string; message?: string }>,
): string {
  return wasmDescribeRefusal(outcome.code, outcome.message);
}

/** Formats a one-line, human-readable rendering of a MessageDelivery for one recipient. */
export function describeDeliveryFor(
  delivery: Readonly<MessageDelivery>,
  agent: string,
): string {
  return wasmDescribeMessageDeliveryFor(delivery, agent);
}
