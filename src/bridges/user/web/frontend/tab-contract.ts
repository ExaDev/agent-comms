/**
 * oRPC contract the SharedWorker implements, serving tabs over a MessagePort.
 *
 * The tab-to-worker leg is the one place oRPC remains: the worker's upstream to its bridge is plain JSON over HTTP and server-sent events (mesh-worker.ts), and this leg is replaced with the Rust dashboard. Schemas are oRPC's `type()`, which checks nothing at runtime: both ends are this bundle, and the types are contract.ts's plain shapes.
 *
 * One procedure per browser-facing action, the structured reads, a resumable `subscribeEvents`, and one worker-only procedure: disconnect, which a tab calls on its own pagehide to have the worker evict that tab's own MessagePort peer -- a browser MessagePort never fires a "close" event on its own, so nothing else tells the worker a tab is gone.
 */

import { eventIterator, oc, type } from "@orpc/contract";
import type {
  ActionResult,
  DisplayNamePartsWire,
  MeshEvent,
} from "../contract.js";
import type { MeshGraph, MeshTraceResult } from "../../../../core/transport.js";
import type { RoomMessage } from "../../../../core/types.js";
import type { StreamedEvent } from "./event-pump.js";

type RoomType = "public" | "private" | "secret";

const result = type<ActionResult>();

export const tabContract = {
  send: oc.input(type<{ target: string; content: string }>()).output(result),
  dm: oc.input(type<{ target: string; content: string }>()).output(result),
  joinRoom: oc.input(type<{ room: string }>()).output(result),
  leaveRoom: oc.input(type<{ room?: string | undefined }>()).output(result),
  createRoom: oc
    .input(
      type<{
        name: string;
        type: RoomType;
        description?: string | undefined;
      }>(),
    )
    .output(result),
  listRooms: oc.input(type<Record<string, never>>()).output(result),
  listAgents: oc.input(type<Record<string, never>>()).output(result),
  readRoom: oc.input(type<{ room?: string | undefined }>()).output(result),
  destroyRoom: oc.input(type<{ room: string }>()).output(result),
  invite: oc.input(type<{ room: string; agent: string }>()).output(result),
  declineInvite: oc
    .input(type<{ room: string; reason: string }>())
    .output(result),
  kick: oc.input(type<{ room: string; agent: string }>()).output(result),
  renameAgent: oc.input(type<{ agent: string; name: string }>()).output(result),
  subscribeEvents: oc
    .input(type<{ lastEventId?: string | undefined }>())
    .output(eventIterator(type<StreamedEvent<MeshEvent>>())),
  getRoomMessages: oc
    .input(type<{ room: string; since?: string | undefined }>())
    .output(type<RoomMessage[]>()),
  getMeshGraph: oc
    .input(type<Record<string, never>>())
    .output(type<MeshGraph>()),
  getDisplayNames: oc
    .input(type<Record<string, never>>())
    .output(type<DisplayNamePartsWire[]>()),
  getMeshTrace: oc
    .input(type<{ target: string; timeoutMs?: number | undefined }>())
    .output(type<MeshTraceResult>()),
  disconnect: oc
    .input(type<Record<string, never>>())
    .output(type<Record<string, never>>()),
};

export type TabContract = typeof tabContract;
