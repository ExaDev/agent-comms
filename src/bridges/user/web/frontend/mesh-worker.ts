/**
 * SharedWorker — browser mesh node.
 *
 * Runs a lightweight mesh state store fed by the bridge's `GET /api/events` server-sent event stream and talks to the bridge's REST routes (`POST /api/action`, `/api/rooms/:id/messages`, `/api/mesh/graph`, `/api/display-names`, `/api/mesh/trace`) over plain JSON. Exposes the worker's tab-facing oRPC protocol over MessagePort to connected tabs (which stays until the Rust dashboard wave).
 *
 * Built as a separate module bundle (mesh-worker.js) so the SharedWorker runs in its own global scope independent of the main app bundle.
 */

import { implement } from "@orpc/server";
import { RPCHandler } from "@orpc/server/message-port";
import { acquireTicket } from "./client/pairing-handshake.js";
import { MeshEventPublisher } from "./client/event-publisher.js";
import {
  EVENTS_PATH,
  SESSION_HEADER,
  TICKET_HEADER,
  openEventStream,
} from "./client/event-stream.js";
import type {
  ActionResult,
  DisplayNamePartsWire,
  MeshEvent,
  SerialisedState,
} from "./client/contract.js";
import { tabContract } from "./tab-contract.js";
import { pumpEvents, type StreamedEvent } from "./event-pump.js";
import type {
  MeshGraph,
  MeshGraphEdge,
  MeshTraceLocal,
  MeshTraceResult,
} from "./types.js";
import type {
  AgentIdentity as CoreAgentIdentity,
  DmMessage as CoreDmMessage,
  MeshStatePatch,
  Room as CoreRoom,
  RoomMessage as CoreRoomMessage,
  StreamingBehavior,
} from "../../../../../generated/schemas.js";

// ---------------------------------------------------------------------------
// SharedWorker environment types
// ---------------------------------------------------------------------------

interface SharedWorkerGlobalScope {
  addEventListener: (
    type: "connect",
    listener: (event: MessageEvent) => void,
  ) => void;
  close: () => void;
}

interface MessagePortLike {
  postMessage: (message: unknown) => void;
  close: () => void;
  onmessage: ((event: MessageEvent) => void) | null;
}

declare const self: SharedWorkerGlobalScope;

// ---------------------------------------------------------------------------
// Wire protocol types — aliases onto core/types.ts and contract.ts
// ---------------------------------------------------------------------------

export type AgentIdentity = CoreAgentIdentity;
export type Room = CoreRoom;
type RoomMessage = CoreRoomMessage;
type DmMessage = CoreDmMessage;

// ---------------------------------------------------------------------------
// Main-thread <-> Worker legacy postMessage types
// ---------------------------------------------------------------------------

type WorkerInbound =
  | { type: "init"; url: string; pairing?: string }
  | { type: "action"; id: string; action: Record<string, unknown> }
  | { type: "getState" };

interface StateSnapshot {
  agents: AgentIdentity[];
  rooms: Room[];
}

type WorkerOutbound =
  | { type: "state"; state: StateSnapshot }
  | { type: "patch"; patch: MeshStatePatch }
  | {
      type: "actionResult";
      id: string;
      result: ActionResult;
    }
  | { type: "actionError"; id: string; message: string }
  | { type: "connected" }
  | { type: "disconnected" };

// ---------------------------------------------------------------------------
// Lightweight mesh state
// ---------------------------------------------------------------------------

export const agents = new Map<string, AgentIdentity>();
export const rooms = new Map<string, Room>();
export const messages = new Map<string, RoomMessage[]>();
export const dms = new Map<string, DmMessage[]>();

export function applyStateSync(state: Readonly<SerialisedState>): void {
  agents.clear();
  rooms.clear();
  messages.clear();
  dms.clear();
  for (const [id, agent] of Object.entries(state.agents)) {
    agents.set(id, agent);
  }
  for (const [id, room] of Object.entries(state.rooms)) {
    rooms.set(id, room);
  }
  for (const [id, msgs] of Object.entries(state.messages)) {
    messages.set(id, msgs);
  }
  for (const [id, dmMsgs] of Object.entries(state.dms)) {
    dms.set(id, dmMsgs);
  }
}

/**
 * Applies one server-sent patch to local state. Never merges with the existing local copy -- the worker holds a single stream to one server, and the server has already computed the fully-merged, authoritative record (delivery-engine.ts's version-gated CRDT merge) before broadcasting it.
 */
export function applyPatch(patch: Readonly<MeshStatePatch>): void {
  switch (patch.type) {
    case "agent_upsert":
      agents.set(patch.agent.id, patch.agent);
      break;
    case "agent_offline": {
      const agent = agents.get(patch.agentId);
      if (agent) {
        agent.status = "offline";
        agents.set(patch.agentId, agent);
      }
      break;
    }
    case "room_upsert":
      rooms.set(patch.room.id, patch.room);
      break;
    case "room_delete":
      rooms.delete(patch.roomId);
      break;
    case "message_add": {
      const arr = messages.get(patch.roomId) ?? [];
      arr.push(patch.message);
      messages.set(patch.roomId, arr);
      break;
    }
    case "dm_add": {
      const arr = dms.get(patch.key) ?? [];
      arr.push(patch.message);
      dms.set(patch.key, arr);
      break;
    }
    case "delivery":
      // Delivery events are forwarded to the main thread via the tab stream.
      break;
  }
}

export function getStateSnapshot(): StateSnapshot {
  return {
    agents: [...agents.values()],
    rooms: [...rooms.values()],
  };
}

// ---------------------------------------------------------------------------
// Bridge upstream — plain JSON over HTTP + server-sent events
// ---------------------------------------------------------------------------

interface ReadyGate {
  promise: Promise<void>;
  resolve: () => void;
  reject: (error: Error) => void;
}

function createReadyGate(): ReadyGate {
  let resolveGate: () => void = () => undefined;
  let rejectGate: (error: Error) => void = () => undefined;
  const promise = new Promise<void>((resolve, reject) => {
    resolveGate = resolve;
    rejectGate = reject;
  });
  // A rejected gate before connect() finishes must never become an unhandled rejection if no request is waiting on it.
  promise.catch(() => undefined);
  return { promise, resolve: resolveGate, reject: rejectGate };
}

let upstreamBaseUrl: string | undefined;
let upstreamPairingSecret: string | undefined;
let upstreamSession: string | undefined;
let upstreamConnected = false;
let readyGate: ReadyGate | undefined;
let eventPump: AbortController | undefined;

/** Republishes every event this worker receives from the bridge to any tab subscribed via tab-contract.ts's subscribeEvents. */
export const localPublisher = new MeshEventPublisher();

function rejectReadyGate(message: string): void {
  const gate = readyGate;
  readyGate = undefined;
  gate?.reject(new Error(message));
}

export function connect(url: string, pairingSecret?: string): void {
  const baseUrl = url.replace(/\/+$/u, "");
  eventPump?.abort();
  rejectReadyGate("Reconnecting");
  upstreamSession = undefined;
  upstreamConnected = false;
  upstreamBaseUrl = baseUrl;
  upstreamPairingSecret = pairingSecret;
  readyGate = pairingSecret !== undefined ? createReadyGate() : undefined;

  const pump = new AbortController();
  eventPump = pump;
  void pumpUpstreamEvents(baseUrl, pairingSecret, pump.signal);
}

/**
 * Deliberately tears down the current upstream stream and resets all upstream connection state so subsequent requests fail with "Not connected to mesh yet".
 */
export function disconnect(): void {
  eventPump?.abort();
  eventPump = undefined;
  upstreamBaseUrl = undefined;
  upstreamPairingSecret = undefined;
  upstreamSession = undefined;
  if (upstreamConnected) {
    upstreamConnected = false;
    broadcastToPorts({ type: "disconnected" });
  }
  rejectReadyGate("Not connected to mesh yet");
}

function isAborted(signal: AbortSignal): boolean {
  return signal.aborted;
}

async function pumpUpstreamEvents(
  baseUrl: string,
  pairingSecret: string | undefined,
  signal: AbortSignal,
): Promise<void> {
  await pumpEvents(
    async (lastEventId) => {
      let headers: Record<string, string> | undefined;
      if (pairingSecret !== undefined) {
        const port = Number(new URL(baseUrl).port);
        const ticket = await acquireTicket(port, pairingSecret);
        if (ticket === undefined) {
          throw new Error("the listener did not prove it is the bridge");
        }
        headers = { [TICKET_HEADER]: ticket };
      }
      const opened = await openEventStream({
        url: `${baseUrl}${EVENTS_PATH}`,
        lastEventId,
        headers,
        signal,
      });
      if (isAborted(signal)) {
        await opened.events[Symbol.asyncIterator]().return?.(undefined);
        throw new Error("aborted");
      }
      upstreamSession = opened.session;
      upstreamConnected = true;
      const gate = readyGate;
      readyGate = undefined;
      gate?.resolve();
      broadcastToPorts({ type: "connected" });

      async function* streamWithLifecycle(): AsyncGenerator<
        StreamedEvent<MeshEvent>,
        void,
        void
      > {
        try {
          yield* opened.events;
          // The bridge's SSE stream is infinite; EOF means the server ended/restarted/revoked it.
          if (!isAborted(signal)) {
            throw new Error("event stream closed");
          }
        } finally {
          upstreamSession = undefined;
          if (upstreamConnected) {
            upstreamConnected = false;
            broadcastToPorts({ type: "disconnected" });
          }
          if (
            !isAborted(signal) &&
            pairingSecret !== undefined &&
            readyGate === undefined
          ) {
            readyGate = createReadyGate();
          }
        }
      }

      return streamWithLifecycle();
    },
    (event) => {
      localPublisher.publish(event);
      switch (event.kind) {
        case "state_sync":
          applyStateSync(event.state);
          broadcastToPorts({ type: "state", state: getStateSnapshot() });
          break;
        case "state_patch":
          applyPatch(event.patch);
          broadcastToPorts({ type: "patch", patch: event.patch });
          break;
        case "delivery":
          break;
      }
    },
    (error) => {
      console.error("Agent Comms worker: applying an event failed", error);
    },
    signal,
  );
}

// ---------------------------------------------------------------------------
// JSON parsers for upstream REST answers (no type assertions)
// ---------------------------------------------------------------------------

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStringArray(value: unknown): value is string[] {
  return (
    Array.isArray(value) && value.every((entry) => typeof entry === "string")
  );
}

function asStreamingBehavior(value: unknown): StreamingBehavior | undefined {
  return value === "steer" || value === "followUp" || value === "info"
    ? value
    : undefined;
}

function parseJsonBody(text: string): unknown {
  const parsed: unknown = JSON.parse(text);
  return parsed;
}

async function readHttpError(response: Readonly<Response>): Promise<string> {
  const fallback = `HTTP ${String(response.status)}`;
  const body = await response.text().catch(() => "");
  if (body === "") return fallback;
  try {
    const parsed = parseJsonBody(body);
    if (isRecord(parsed) && typeof parsed.error === "string") {
      return parsed.error;
    }
  } catch {
    // Plain text error body (e.g. Forbidden origin)
  }
  return body;
}

function parseActionResult(value: unknown): ActionResult {
  if (
    isRecord(value) &&
    typeof value.content === "string" &&
    typeof value.isError === "boolean"
  ) {
    return { content: value.content, isError: value.isError };
  }
  throw new Error("Unexpected response shape from /api/action");
}

function parseRoomMessages(value: unknown): RoomMessage[] {
  if (!Array.isArray(value)) {
    throw new Error("Unexpected response shape from room messages");
  }
  return value.map((item) => {
    if (
      !isRecord(item) ||
      typeof item.id !== "string" ||
      typeof item.from !== "string" ||
      typeof item.room !== "string" ||
      typeof item.content !== "string" ||
      typeof item.timestamp !== "string" ||
      !isStringArray(item.readBy)
    ) {
      throw new Error("Invalid room message in server response");
    }
    const streamingBehavior = asStreamingBehavior(item.streamingBehavior);
    return {
      id: item.id,
      from: item.from,
      room: item.room,
      content: item.content,
      timestamp: item.timestamp,
      readBy: item.readBy,
      ...(typeof item.replyTo === "string" ? { replyTo: item.replyTo } : {}),
      ...(streamingBehavior !== undefined ? { streamingBehavior } : {}),
    };
  });
}

function parseMeshGraphEdge(value: unknown): MeshGraphEdge {
  if (
    !isRecord(value) ||
    (value.kind !== "direct" && value.kind !== "relay") ||
    typeof value.from !== "string" ||
    typeof value.to !== "string"
  ) {
    throw new Error("Invalid edge in mesh graph response");
  }
  return {
    kind: value.kind,
    from: value.from,
    to: value.to,
    ...(typeof value.via === "string" ? { via: value.via } : {}),
  };
}

function parseMeshGraph(value: unknown): MeshGraph {
  if (
    !isRecord(value) ||
    !isStringArray(value.nodes) ||
    !Array.isArray(value.edges)
  ) {
    throw new Error("Invalid mesh graph response");
  }
  return {
    nodes: value.nodes,
    edges: value.edges.map(parseMeshGraphEdge),
  };
}

function parseDisplayNames(value: unknown): DisplayNamePartsWire[] {
  if (!Array.isArray(value)) {
    throw new Error("Invalid display names response");
  }
  return value.map((item) => {
    if (!isRecord(item) || typeof item.id !== "string") {
      throw new Error("Invalid display name entry in response");
    }
    return {
      id: item.id,
      ...(typeof item.petname === "string" ? { petname: item.petname } : {}),
      ...(typeof item.selfName === "string" ? { selfName: item.selfName } : {}),
    };
  });
}

function parseMeshTraceSide(value: unknown): MeshTraceLocal {
  if (!isRecord(value) || typeof value.relayed !== "boolean") {
    throw new Error("Invalid trace side in mesh trace response");
  }
  return {
    relayed: value.relayed,
    ...(typeof value.hubAddress === "string"
      ? { hubAddress: value.hubAddress }
      : {}),
  };
}

function parseMeshTraceOutcome(value: unknown): MeshTraceResult["outcome"] {
  if (!isRecord(value)) {
    throw new Error("Invalid outcome in mesh trace response");
  }
  if (value.result === "ok") {
    return {
      ...value,
      result: "ok",
    };
  }
  if (value.result === "error" && typeof value.code === "string") {
    return {
      result: "error",
      code: value.code,
      ...(typeof value.message === "string" ? { message: value.message } : {}),
    };
  }
  throw new Error("Invalid outcome in mesh trace response");
}

function parseMeshTraceResult(value: unknown): MeshTraceResult {
  if (!isRecord(value) || typeof value.rttMs !== "number") {
    throw new Error("Invalid mesh trace response");
  }
  return {
    rttMs: value.rttMs,
    local: parseMeshTraceSide(value.local),
    ...(value.remote !== undefined
      ? { remote: parseMeshTraceSide(value.remote) }
      : {}),
    outcome: parseMeshTraceOutcome(value.outcome),
  };
}

// ---------------------------------------------------------------------------
// Upstream HTTP helpers
// ---------------------------------------------------------------------------

async function requireUpstreamBaseUrl(): Promise<string> {
  const baseUrl = upstreamBaseUrl;
  if (baseUrl === undefined) {
    throw new Error("Not connected to mesh yet");
  }
  if (
    upstreamPairingSecret !== undefined &&
    !upstreamConnected &&
    readyGate !== undefined
  ) {
    await readyGate.promise;
    if (upstreamBaseUrl === undefined) {
      throw new Error("Not connected to mesh yet");
    }
    return upstreamBaseUrl;
  }
  return baseUrl;
}

function upstreamHeaders(
  extra?: Readonly<Record<string, string>>,
): Record<string, string> {
  return {
    ...extra,
    ...(upstreamSession !== undefined
      ? { [SESSION_HEADER]: upstreamSession }
      : {}),
  };
}

async function postUpstreamAction(
  action: Readonly<Record<string, unknown>>,
): Promise<ActionResult> {
  let baseUrl: string;
  try {
    baseUrl = await requireUpstreamBaseUrl();
  } catch (error) {
    return {
      content: error instanceof Error ? error.message : String(error),
      isError: true,
    };
  }
  const response = await fetch(`${baseUrl}/api/action`, {
    method: "POST",
    headers: upstreamHeaders({ "content-type": "application/json" }),
    body: JSON.stringify(action),
    cache: "no-store",
    ...(eventPump !== undefined ? { signal: eventPump.signal } : {}),
  });
  if (!response.ok) {
    return { content: await readHttpError(response), isError: true };
  }
  return parseActionResult(parseJsonBody(await response.text()));
}

async function fetchUpstreamJson<T>(
  pathAndQuery: string,
  parse: (value: unknown) => T,
): Promise<T> {
  const baseUrl = await requireUpstreamBaseUrl();
  const response = await fetch(`${baseUrl}${pathAndQuery}`, {
    method: "GET",
    headers: upstreamHeaders({ accept: "application/json" }),
    cache: "no-store",
    ...(eventPump !== undefined ? { signal: eventPump.signal } : {}),
  });
  if (!response.ok) {
    throw new Error(await readHttpError(response));
  }
  return parse(parseJsonBody(await response.text()));
}

// ---------------------------------------------------------------------------
// Port management — fan-out to all connected main-thread tabs
// ---------------------------------------------------------------------------

export const ports = new Set<MessagePortLike>();

function broadcastToPorts(msg: Readonly<WorkerOutbound>): void {
  const data = JSON.stringify(msg);
  for (const port of ports) {
    try {
      port.postMessage(data);
    } catch {
      // Port closed — cleaned up via port.onmessage error
    }
  }
}

function handlePortMessage(msg: Readonly<WorkerInbound>): void {
  switch (msg.type) {
    case "init":
      connect(msg.url, msg.pairing);
      break;
    case "action": {
      if (upstreamBaseUrl === undefined) break;
      const id = msg.id;
      postUpstreamAction(msg.action)
        .then((result) => {
          broadcastToPorts({ type: "actionResult", id, result });
        })
        .catch((err: unknown) => {
          broadcastToPorts({
            type: "actionError",
            id,
            message: err instanceof Error ? err.message : String(err),
          });
        });
      break;
    }
    case "getState":
      broadcastToPorts({ type: "state", state: getStateSnapshot() });
      break;
  }
}

function isWorkerInbound(value: unknown): value is WorkerInbound {
  if (!isRecord(value)) return false;
  if (!("type" in value)) return false;
  const t = value.type;
  return (
    typeof t === "string" &&
    (t === "init" || t === "action" || t === "getState")
  );
}

// ---------------------------------------------------------------------------
// Tab-facing oRPC downstream — the worker as a server for browser tabs.
// ---------------------------------------------------------------------------

interface TabRouterContext {
  port: MessagePort;
}

/** The worker's own merged state, in the same SerialisedState shape the server's state_sync carries. */
function buildSerialisedState(): SerialisedState {
  return {
    agents: Object.fromEntries(agents),
    rooms: Object.fromEntries(rooms),
    messages: Object.fromEntries(messages),
    dms: Object.fromEntries(dms),
  };
}

async function upstreamAction(
  input: Readonly<Record<string, unknown>>,
): Promise<ActionResult> {
  if (upstreamBaseUrl === undefined) {
    return { content: "Not connected to mesh yet", isError: true };
  }
  return postUpstreamAction(input);
}

const tabImpl = implement(tabContract).$context<TabRouterContext>();

// Declared ahead of tabRouter so disconnect's handler can close over this ref; assigned synchronously below.
const tabRpcHandlerRef: { current?: RPCHandler<TabRouterContext> } = {};

const tabRouter = {
  send: tabImpl.send.handler(async ({ input }) =>
    upstreamAction({ action: "send", ...input }),
  ),
  dm: tabImpl.dm.handler(async ({ input }) =>
    upstreamAction({ action: "dm", ...input }),
  ),
  joinRoom: tabImpl.joinRoom.handler(async ({ input }) =>
    upstreamAction({ action: "join_room", room: input.room }),
  ),
  leaveRoom: tabImpl.leaveRoom.handler(async ({ input }) =>
    upstreamAction({ action: "leave_room", room: input.room }),
  ),
  createRoom: tabImpl.createRoom.handler(async ({ input }) =>
    upstreamAction({
      action: "create_room",
      name: input.name,
      type: input.type,
      description: input.description,
    }),
  ),
  listRooms: tabImpl.listRooms.handler(async () =>
    upstreamAction({ action: "list_rooms" }),
  ),
  listAgents: tabImpl.listAgents.handler(async () =>
    upstreamAction({ action: "list_agents" }),
  ),
  readRoom: tabImpl.readRoom.handler(async ({ input }) =>
    upstreamAction({ action: "read_room", room: input.room }),
  ),
  destroyRoom: tabImpl.destroyRoom.handler(async ({ input }) =>
    upstreamAction({ action: "destroy_room", room: input.room }),
  ),
  invite: tabImpl.invite.handler(async ({ input }) =>
    upstreamAction({ action: "invite", room: input.room, agent: input.agent }),
  ),
  declineInvite: tabImpl.declineInvite.handler(async ({ input }) =>
    upstreamAction({
      action: "decline_invite",
      room: input.room,
      reason: input.reason,
    }),
  ),
  kick: tabImpl.kick.handler(async ({ input }) =>
    upstreamAction({ action: "kick", room: input.room, agent: input.agent }),
  ),
  renameAgent: tabImpl.renameAgent.handler(async ({ input }) =>
    upstreamAction({
      action: "rename_agent",
      agent: input.agent,
      name: input.name,
    }),
  ),

  getRoomMessages: tabImpl.getRoomMessages.handler(async ({ input }) => {
    const suffix =
      input.since !== undefined
        ? `?since=${encodeURIComponent(input.since)}`
        : "";
    return fetchUpstreamJson(
      `/api/rooms/${encodeURIComponent(input.room)}/messages${suffix}`,
      parseRoomMessages,
    );
  }),
  getMeshGraph: tabImpl.getMeshGraph.handler(async () =>
    fetchUpstreamJson("/api/mesh/graph", parseMeshGraph),
  ),
  getDisplayNames: tabImpl.getDisplayNames.handler(async () =>
    fetchUpstreamJson("/api/display-names", parseDisplayNames),
  ),
  getMeshTrace: tabImpl.getMeshTrace.handler(async ({ input }) => {
    const params = new URLSearchParams({ target: input.target });
    if (input.timeoutMs !== undefined) {
      params.set("timeoutMs", String(input.timeoutMs));
    }
    return fetchUpstreamJson(
      `/api/mesh/trace?${params.toString()}`,
      parseMeshTraceResult,
    );
  }),

  subscribeEvents: tabImpl.subscribeEvents.handler(async function* ({
    input,
    signal,
  }) {
    yield* localPublisher.subscribe({
      ...(signal ? { signal } : {}),
      ...(input.lastEventId !== undefined
        ? { lastEventId: input.lastEventId }
        : {}),
      snapshot: () => ({
        kind: "state_sync" as const,
        state: buildSerialisedState(),
      }),
    });
  }),

  disconnect: tabImpl.disconnect.handler(({ context }) => {
    // Closing synchronously here would tear down the port before the RPC response leaves; defer to a macrotask.
    setTimeout(() => {
      void tabRpcHandlerRef.current?.close(context.port);
    }, 0);
    return {};
  }),
};

tabRpcHandlerRef.current = new RPCHandler(tabRouter);

// ---------------------------------------------------------------------------
// Entry point — listen for SharedWorker connections
// ---------------------------------------------------------------------------

/**
 * Wires the tab-contract.ts downstream onto a port. Exported so tests can drive it directly against a real MessagePort pair.
 */
export function upgradeTabRpcPort(port: Readonly<MessagePort>): void {
  tabRpcHandlerRef.current?.upgrade(port, { context: { port } });
}

if (typeof self !== "undefined") {
  self.addEventListener("connect", (event: MessageEvent) => {
    const rawPort = event.ports[0];
    if (rawPort === undefined) return;
    ports.add(rawPort);

    try {
      rawPort.postMessage(
        JSON.stringify({
          type: "state",
          state: getStateSnapshot(),
        } satisfies WorkerOutbound),
      );
    } catch {
      // Port not ready yet — will get state on next update
    }

    rawPort.onmessage = (e: MessageEvent) => {
      const parsed: unknown = JSON.parse(
        typeof e.data === "string" ? e.data : String(e.data),
      );
      if (isWorkerInbound(parsed)) {
        handlePortMessage(parsed);
      }
    };

    upgradeTabRpcPort(rawPort);
  });
}
