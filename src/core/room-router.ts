/**
 * The room verb router: one drain loop per session, dispatching each incoming manage-request by verb. A legacy FRAME_VERB command (P2's opaque-payload carriage, still the only path for anything core/room doesn't yet have real semantics for) decodes and routes to the matching TransportEvents callback exactly as WireMeshTransport used to do inline; a registered room verb (room.send, room.join, ...) goes to its own handler; anything else -- an unrecognised verb, or a room verb this phase hasn't registered a handler for yet -- gets unsupported_verb rather than silence.
 *
 * core/room's own manage-command shape puts the specific action in params.verb (room.send, room.join, ...), not in the outer command.verb, which is instead the single room:member capability every ordinary membership verb shares (room.join/room.invite are ungated and carry no token at all, but still ride command.verb === "room:member" -- see spec/room.cddl and its own conformance vectors). Dispatch is therefore keyed on params.verb, not command.verb.
 *
 * Deliberately empty of real room-verb handlers in this phase (P3.3): the router itself, and the unsupported_verb fallback, are the whole deliverable here. Each later phase (P3.4 admission, P3.5 fan-out, P3.6 state-sync, P3.7 kick) registers the handlers for the verbs it implements.
 */

import type {
  AcceptedMeshSession,
  IncomingManageRequest,
  ManageOutcome,
} from "wire-mesh-core/domain/mesh-session";
import * as generatedCore from "../../generated/core.js";
import { consumeEach, type ConsumeStep } from "./detached-work.js";
import type { MeshMessage } from "./wire-protocol.js";
import type { ConnectionHandle, TransportEvents } from "./transport.js";

/** Extracts and validates the carried MeshMessage from an incoming FRAME_VERB command. Returns undefined for anything that isn't a well-formed frame -- an unrecognised or malformed payload is dropped, not thrown. Exported for WireMeshTransport's own quarantine-gate pre-approval check (introduce/connect_request detection), the one place outside this router that still needs to decode a legacy frame directly. */
export function extractMessage(
  command: IncomingManageRequest["command"],
): MeshMessage | undefined {
  return generatedCore.extractRouterMessage(command);
}

/** Extra facts about a request's own transport-level origin that a room-verb handler may need beyond its resolved ConnectionHandle -- currently just the hub-relay address, since RoomVerbHandler's own (request, handle) shape has no way to reach "which raw session/connection this arrived on" (agent-comms#216). Every field is optional, and every call site with nothing to report supplies an empty object rather than omitting origin altogether -- only the hub-relayed dispatch path (dispatchHubRequest, hub-session.ts) has ever anything to report here. */
export interface RoomRequestOrigin {
  /** This side's own dialled address for the hub this request was relayed through, when relayed and known -- the answering side's equivalent of wire-mesh-core's own TracePathOptions.localHubAddress/PathTraceLocal.hubAddress on the sending side. Read directly off HubSession's own currently-dialled URL by dispatchHubRequest's caller (HubSession.consume), the one place that both receives the raw hub session and knows this fact -- never rederived here. */
  relayHubAddress?: string;
}

/** Handles one already-verified-and-approved incoming request, given its authenticated connection handle and this request's own transport-level origin. Registered per params.verb (room.send, room.join, ...), never per command.verb (the shared room:member capability every ordinary membership verb rides under) -- see this file's own header comment. origin is optional here (mirroring handleRequest's own optionality below) rather than required, since most existing handlers never look at it and a good number of tests call a handler value straight out of roomVerbHandlers with just (request, handle) -- only path.trace's own handler (mesh-graph.ts) actually reads it, and does so via an optional-chained read rather than assuming it is always supplied. */
export type RoomVerbHandler = (
  request: IncomingManageRequest,
  handle: Readonly<ConnectionHandle>,
  origin?: Readonly<RoomRequestOrigin>,
) => Promise<ManageOutcome>;

export interface RoomRouterOptions {
  /** The legacy TransportEvents callbacks, still the only path for anything core/room doesn't yet have real semantics for. */
  events: TransportEvents;
  /** Room-verb handlers, keyed by params.verb. Empty in P3.3 -- each later phase registers the verbs it implements. */
  handlers?: Partial<Record<string, RoomVerbHandler>>;
}

export interface RoomRouter {
  /** Handles one request that arrived over an ordinary local peer session: a legacy FRAME_VERB frame goes to the matching TransportEvents callback, and anything else is dispatched as a room verb. Exported for direct unit testing; drainSession below is the thin per-session loop wrapper real callers use. origin defaults to an empty object (nothing to report) when omitted, since an ordinary local peer session has no relay-hub address of its own to report. */
  handleLocalRequest: (
    request: IncomingManageRequest,
    handle: Readonly<ConnectionHandle>,
    origin?: Readonly<RoomRequestOrigin>,
  ) => Promise<void>;
  /** Handles one request that arrived relayed through a hub. Only a room verb is ever dispatched: a legacy FRAME_VERB frame is answered with unsupported_verb and never decoded, so a relayed sender cannot reach the TransportEvents callbacks (mesh-state gossip such as state_sync and state_update) however it is routed here. Separate from handleLocalRequest so that the distinction is structural rather than a check each caller must remember to make first. */
  handleRelayedRequest: (
    request: IncomingManageRequest,
    handle: Readonly<ConnectionHandle>,
    origin?: Readonly<RoomRequestOrigin>,
  ) => Promise<void>;
  /** Consumes one session's incomingManageRequests until it ends, dispatching each request via handleLocalRequest. Becomes the single consumer of that iterable from this point on -- the caller must not also iterate the same session's incomingManageRequests itself once this is called. */
  drainSession: (
    session: AcceptedMeshSession,
    handle: Readonly<ConnectionHandle>,
  ) => void;
}

export function createRoomRouter(options: RoomRouterOptions): RoomRouter {
  async function handleCommand(
    isRelayed: boolean,
    request: IncomingManageRequest,
    handle: Readonly<ConnectionHandle>,
    origin: Readonly<RoomRequestOrigin>,
  ): Promise<void> {
    const handlers = options.handlers;
    // The verb is what a peer sent: look it up among the handlers' own defined names only, never Object.prototype members (`constructor`, `toString`).
    const registeredVerbs =
      handlers === undefined
        ? []
        : Object.keys(handlers).filter(
            (verb) =>
              Object.hasOwn(handlers, verb) && handlers[verb] !== undefined,
          );
    const decision = generatedCore.planIncomingRouterRequest(
      isRelayed,
      handle.id,
      request.command,
      registeredVerbs,
    );
    switch (decision.kind) {
      case "legacyNoopOk": {
        await request.respond({ result: "ok" }).catch(() => undefined);
        return;
      }
      case "legacyRoute": {
        try {
          const action = decision.action;
          switch (action.kind) {
            case "onIntroduction":
              options.events.onIntroduction(handle, {
                peerId: action.peerId,
                dataPort: action.dataPort,
              });
              break;
            case "onPeerList":
              options.events.onPeerList(action.peers);
              break;
            case "onPeerJoined":
              options.events.onPeerJoined(action.peer);
              break;
            case "onBecomeCoordinator":
              options.events.onBecomeCoordinator(action.peerList);
              break;
            case "ignoreConnectRequest":
              break;
            case "onMessage":
              options.events.onMessage(handle, action.message);
              break;
          }
        } catch (err) {
          options.events.onError?.(
            err instanceof Error ? err : new Error(String(err)),
          );
          await request
            .respond({ result: "error", code: "internal_error" })
            .catch(() => undefined);
          return;
        }
        await request.respond({ result: "ok" }).catch(() => undefined);
        return;
      }
      case "dispatchRoomVerb": {
        const handler = handlers?.[decision.verb];
        if (handler === undefined) {
          await request
            .respond({ result: "error", code: "unsupported_verb" })
            .catch(() => undefined);
          return;
        }
        // A handler that throws on what a peer sent answers that request with an error and is reported; it must not end the loop that reads this session's requests, or the process.
        let outcome: ManageOutcome;
        try {
          outcome = await handler(request, handle, origin);
        } catch (err) {
          options.events.onError?.(
            err instanceof Error ? err : new Error(String(err)),
          );
          outcome = { result: "error", code: "internal_error" };
        }
        await request.respond(outcome).catch(() => undefined);
        return;
      }
      case "unsupportedVerb": {
        await request
          .respond({ result: "error", code: "unsupported_verb" })
          .catch(() => undefined);
        return;
      }
    }
  }

  async function handleLocalRequest(
    request: IncomingManageRequest,
    handle: Readonly<ConnectionHandle>,
    origin: Readonly<RoomRequestOrigin> = {},
  ): Promise<void> {
    await handleCommand(false, request, handle, origin);
  }

  async function handleRelayedRequest(
    request: IncomingManageRequest,
    handle: Readonly<ConnectionHandle>,
    origin: Readonly<RoomRequestOrigin> = {},
  ): Promise<void> {
    await handleCommand(true, request, handle, origin);
  }

  return {
    handleLocalRequest,
    handleRelayedRequest,
    drainSession(session, handle) {
      void consumeEach(
        session.incomingManageRequests,
        async (request): Promise<ConsumeStep> => {
          await handleLocalRequest(request, handle);
          return "continue";
        },
        () => options.events.onError,
      );
    },
  };
}
