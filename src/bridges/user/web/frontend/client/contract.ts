/**
 * The shapes the dashboard and its bridge exchange over plain JSON: the events of the `GET /api/events` server-sent event stream, the result of `POST /api/action`, and the structured reads.
 *
 * Types only. Entity and delivery-event shapes are core/types.ts's own, so the browser and the server never hold two definitions of one record; nothing here is validated at runtime, because both ends are this package and the Rust dashboard that replaces the frontend speaks the same JSON.
 */

import type {
  AgentIdentity,
  DeliveryEvent,
  DmMessage,
  MeshStatePatch,
  Room,
  RoomMessage,
} from "../../../../../../generated/schemas.js";

/** What an action returns: the tool's text and whether it is an error. */
export interface ActionResult {
  content: string;
  isError: boolean;
}

/** One id's names, as display-name.ts's DisplayNameParts: the parts the dashboard formats with formatDisplayName. */
export interface DisplayNamePartsWire {
  id: string;
  petname?: string | undefined;
  selfName?: string | undefined;
}

export interface SerialisedState {
  agents: Record<string, AgentIdentity>;
  rooms: Record<string, Room>;
  messages: Record<string, RoomMessage[]>;
  dms: Record<string, DmMessage[]>;
}

/**
 * One event of the stream every tab reads. A `state_sync` is a full snapshot, sent first on a stream opened without an id and on one whose id cannot be resumed from (another publisher's, older than the retained events, or malformed); a `state_patch` is an incremental change; a `delivery` is a delivery event for the bridge's agent.
 */
export type MeshEvent =
  | { kind: "state_sync"; state: SerialisedState }
  | { kind: "state_patch"; patch: MeshStatePatch }
  | { kind: "delivery"; event: DeliveryEvent };
