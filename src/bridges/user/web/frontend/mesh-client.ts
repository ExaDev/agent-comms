/**
 * MeshClient — main-thread API for the mesh SharedWorker.
 *
 * Creates a SharedWorker from the built mesh-worker.js bundle and provides a typed interface for the React frontend to:
 *
 * - Query current mesh state (agents, rooms)
 * - Execute actions (send, join, create room, etc.)
 * - Subscribe to real-time state changes (patches)
 *
 * The public subscribe()/get()/disconnect()/sendAction()/connect() surface is unchanged from before the oRPC migration -- internally, agents/rooms are now driven by consuming the worker's own tab-contract.ts subscribeEvents() stream over a real oRPC message-port client, rather than parsing raw postMessage frames. The one signal the new stream doesn't yet carry as its own discrete event -- connected/disconnected, which describes the worker's own upstream socket state to the real server, not this class's own message-port channel to the worker -- is read from the legacy protocol's own "connected"/"disconnected" broadcasts, still fully live on the same port (mesh-worker.ts's own PR4 kept both protocols coexisting deliberately for exactly this kind of narrow reuse, rather than re-deriving an equivalent signal via a second, redundant mechanism).
 */

import { createORPCClient } from "@orpc/client";
import { RPCLink } from "@orpc/client/message-port";
import { createTanstackQueryUtils } from "@orpc/tanstack-query";
import type { RouterUtils } from "@orpc/tanstack-query";
import type { ContractRouterClient } from "@orpc/contract";
import type {
  Agent,
  ActionResult,
  DeliveryEvent,
  MeshGraph,
  MeshTraceResult,
  Room,
  RoomMessage,
} from "./types.js";
import type { TabContract } from "./tab-contract.js";
import type { DisplayNamePartsWire, MeshEvent } from "../contract.js";
import { probeForBridge } from "../bridge-port-range.js";
import { pumpEvents } from "./event-pump.js";
import { dispatchAction } from "./dispatch-action.js";
import { isServedByBridge } from "./served-by-bridge.js";
import { capturePairing } from "./pairing.js";

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

type AgentIdentity = Agent;
type RoomLike = Room;
type TabClient = ContractRouterClient<TabContract>;

export type MeshStateListener = (state: MeshClientState) => void;
export type MeshDeliveryListener = (event: DeliveryEvent) => void;

/**
 * The delivery-event "type" values the web UI actually knows how to display (messages.ts's own deliveryEventToMessage, a closed, exhaustively-checked switch over types.ts's own DeliveryEvent union). The wire event carries three mesh-internal variants beyond that union -- connection_request/capability_request/room_join_request, part of the CLI/TUI's own approval flows, never meant for this UI -- so this is a genuine filter, not a duplicate of the wider type.
 */
const DISPLAYABLE_DELIVERY_TYPES = new Set<string>([
  "room_message",
  "dm",
  "room_invite",
  "member_joined",
  "member_left",
  "room_members",
  "member_status",
  "delivery_status",
  "invite_declined",
  "name_changed",
]);

function isUiDeliveryEvent(
  event: Readonly<{ type: string }>,
): event is DeliveryEvent {
  return DISPLAYABLE_DELIVERY_TYPES.has(event.type);
}

export interface MeshClientState {
  agents: AgentIdentity[];
  rooms: RoomLike[];
  connected: boolean;
}

/**
 * Builds the structural client createTanstackQueryUtils derives RouterUtils from -- one delegating async function per structured read, matching oRPC's own `Client<TClientContext, TInput, TOutput, TError>` callable-with-input shape. A factory function returning an inline-inferred object literal, rather than a separately named interface, because AnyNestedClient's own index-signature constraint only structurally matches a fresh object literal type, not a named interface with the identical shape -- a real TypeScript quirk confirmed directly against this exact code (a named `interface ReadsClient` here failed with "index signature for type 'string' is missing").
 */
function buildReadsClient(requireClient: () => TabClient) {
  return {
    getRoomMessages: async (
      input: Readonly<{ room: string; since?: string }>,
    ): Promise<RoomMessage[]> => requireClient().getRoomMessages(input),
    getMeshGraph: async (): Promise<MeshGraph> =>
      requireClient().getMeshGraph({}),
    getDisplayNames: async (): Promise<DisplayNamePartsWire[]> =>
      requireClient().getDisplayNames({}),
    getMeshTrace: async (
      input: Readonly<{ target: string; timeoutMs?: number }>,
    ): Promise<MeshTraceResult> => requireClient().getMeshTrace(input),
  };
}

type ReadsClient = ReturnType<typeof buildReadsClient>;

// ---------------------------------------------------------------------------
// MeshClient
// ---------------------------------------------------------------------------

export class MeshClient {
  private worker: SharedWorker | undefined;
  private client: TabClient | undefined;
  private state: MeshClientState = {
    agents: [],
    rooms: [],
    connected: false,
  };
  private readonly listeners = new Set<MeshStateListener>();
  private readonly deliveryListeners = new Set<MeshDeliveryListener>();
  private eventPump: AbortController | undefined;
  private readonly bridgePortBase: number | undefined;
  /** The secret this browser was paired with, taken from the address the pairing page opened it with or from storage. Undefined for a dashboard served by a bridge, which needs none, and for a browser that was never paired. */
  private pairingSecret: string | undefined;

  /** Delegates each structured read to `this.client` fresh on every call, throwing "Not connected" the same way a real network failure would if called before connect() -- a stable object createTanstackQueryUtils below can be built from once, since the real tab client doesn't exist until connect() is called but these utils need a stable reference for the lifetime of the app. */
  private readonly readsClient: ReadsClient = buildReadsClient(() =>
    this.requireClient(),
  );

  /** TanStack Query utils for the three structured one-shot reads (agent-comms#206) -- getRoomMessages/getMeshGraph/getMeshTrace, genuinely request/response data with no real-time channel of their own, unlike agents/rooms (already fully covered by subscribeEvents' state_sync/state_patch, so deliberately not exposed here as queries at all). */
  readonly queryUtils: RouterUtils<ReadsClient> = createTanstackQueryUtils(
    this.readsClient,
  );

  /** `options.bridgePortBase` is the first port of the bridge port range the probe tries; it defaults to the range a bridge binds from, and tests pass the range of a bridge they started. */
  constructor(options?: Readonly<{ bridgePortBase?: number | undefined }>) {
    this.bridgePortBase = options?.bridgePortBase;
    if (typeof window !== "undefined") {
      // A browser MessagePort never fires its own "close" event, so nothing tells the worker a tab is gone unless the tab says so itself. pagehide (never beforeunload, which kills the bfcache and is unreliable on mobile) is the last reliable point at which this can still run.
      window.addEventListener("pagehide", () => {
        this.disconnect();
      });
    }
  }

  private requireClient(): TabClient {
    if (!this.client) throw new Error("Not connected to mesh yet");
    return this.client;
  }

  /**
   * Whether this is the hosted dashboard in a browser that holds no pairing secret, which a bridge refuses: the dashboard shows how to pair instead of searching for a bridge. Never true for a dashboard served by a bridge.
   */
  pairingNeeded(): boolean {
    if (typeof window === "undefined" || isServedByBridge(location)) {
      return false;
    }
    this.pairingSecret = capturePairing(location, history, window.localStorage);
    return this.pairingSecret === undefined;
  }

  /** Connect to the mesh SharedWorker. Idempotent. */
  connect(): void {
    if (this.worker) return;

    const worker = new SharedWorker("./mesh-worker.js", { type: "module" });
    this.worker = worker;

    // Legacy protocol: kept alive on this same port specifically for its connected/disconnected broadcasts (see class docstring). "state"/"patch"/"actionResult"/"actionError" frames are ignored here -- the oRPC stream pumped below is the real source for agents/rooms now.
    worker.port.onmessage = (event: MessageEvent) => {
      const raw: unknown = JSON.parse(
        typeof event.data === "string" ? event.data : String(event.data),
      );
      if (!isOutboundMessage(raw)) return;
      if (raw.type === "connected") {
        this.state = { ...this.state, connected: true };
        this.notify();
      } else if (raw.type === "disconnected") {
        this.state = { ...this.state, connected: false };
        this.notify();
      }
    };

    worker.port.start();

    const link = new RPCLink({ port: worker.port });
    const client: TabClient = createORPCClient(link);
    this.client = client;
    this.eventPump?.abort();
    const pump = new AbortController();
    this.eventPump = pump;
    void this.pumpEvents(client, pump.signal);

    // Discover the web server: look through the bridge port range, the one a bridge binds from. If served by a bridge's own server (loopback, or plain http over the LAN), use that origin directly. Otherwise probe localhost.
    if (isServedByBridge(location)) {
      const proto = location.protocol === "https:" ? "wss:" : "ws:";
      const url = `${proto}//${location.host}/ws/mesh`;
      this.postLegacyInit(url);
    } else if (!this.pairingNeeded()) {
      // Standalone PWA (e.g. GitHub Pages): probe the localhost bridge port range, offering the pairing secret.
      this.probeLocalMesh();
    }
  }

  /** Get the current mesh state (snapshot). */
  get(): Readonly<MeshClientState> {
    return this.state;
  }

  /** Subscribe to state changes. Returns an unsubscribe function. */
  subscribe(listener: MeshStateListener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /** Subscribe to delivery events (room messages, DMs, invites, ...). Returns an unsubscribe function. */
  onDelivery(listener: MeshDeliveryListener): () => void {
    this.deliveryListeners.add(listener);
    return () => {
      this.deliveryListeners.delete(listener);
    };
  }

  /** Send an action through the mesh worker, returning the real result. */
  async sendAction(action: Record<string, unknown>): Promise<ActionResult> {
    const client = this.client;
    if (!client) {
      return { content: "Not connected to mesh yet", isError: true };
    }
    return dispatchAction(client, action);
  }

  /** Disconnect and clean up. */
  disconnect(): void {
    const worker = this.worker;
    const client = this.client;
    this.worker = undefined;
    this.client = undefined;
    this.eventPump?.abort();
    this.eventPump = undefined;
    if (!worker) return;
    if (client) {
      // Tell the worker to evict this port's own peer registration before closing it locally -- confirmed (mesh-worker.ts's own PR) that closing the port synchronously from inside the worker's disconnect handler would hang the call, but that's the worker's own internal sequencing; from this side, firing the call and closing once it settles (success or failure) is sufficient and never blocks the tab from actually going away.
      client
        .disconnect({})
        .catch(() => {
          // Best-effort -- the tab is going away regardless.
        })
        .finally(() => {
          worker.port.close();
        });
    } else {
      worker.port.close();
    }
  }

  /**
   * Consumes the worker's own subscribeEvents() stream until `signal` aborts (see event-pump.ts, which the worker's own pump shares): resuming by lastEventId after any transport-level drop is this loop's own job, not something either RetryLinkPlugin or the underlying transport does transparently on its own (confirmed empirically in an earlier stage of this migration).
   */
  private async pumpEvents(
    client: Readonly<TabClient>,
    signal: AbortSignal,
  ): Promise<void> {
    await pumpEvents(
      async (lastEventId) =>
        client.subscribeEvents(
          lastEventId === undefined ? {} : { lastEventId },
        ),
      (event) => {
        this.applyMeshEvent(event);
      },
      (error) => {
        console.error("Agent Comms dashboard: applying an event failed", error);
      },
      signal,
    );
  }

  private applyMeshEvent(event: Readonly<MeshEvent>): void {
    switch (event.kind) {
      case "state_sync": {
        const agentsArr = Object.values(event.state.agents).filter(isAgentLike);
        const roomsArr = Object.values(event.state.rooms).filter(isRoomLike);
        this.state = { ...this.state, agents: agentsArr, rooms: roomsArr };
        this.notify();
        break;
      }
      case "state_patch":
        this.applyPatch(event.patch);
        break;
      case "delivery":
        if (isUiDeliveryEvent(event.event)) {
          for (const listener of this.deliveryListeners) {
            listener(event.event);
          }
        }
        break;
    }
  }

  private applyPatch(
    patch: Readonly<MeshEvent & { kind: "state_patch" }>["patch"],
  ): void {
    switch (patch.type) {
      case "agent_upsert": {
        const agents = this.state.agents.filter((a) => a.id !== patch.agent.id);
        agents.push(patch.agent);
        this.state = { ...this.state, agents };
        this.notify();
        break;
      }
      case "agent_offline": {
        const agents = this.state.agents.map((a) =>
          a.id === patch.agentId ? { ...a, status: "offline" as const } : a,
        );
        this.state = { ...this.state, agents };
        this.notify();
        break;
      }
      case "room_upsert": {
        const rooms = this.state.rooms.filter((r) => r.id !== patch.room.id);
        rooms.push(patch.room);
        this.state = { ...this.state, rooms };
        this.notify();
        break;
      }
      case "room_delete": {
        const rooms = this.state.rooms.filter((r) => r.id !== patch.roomId);
        this.state = { ...this.state, rooms };
        this.notify();
        break;
      }
      case "message_add":
      case "dm_add":
        // Room/DM message history isn't part of this class's own state -- main.tsx reads history via the REST /api/rooms/:id/messages endpoint (onJoinRoom) instead.
        break;
      case "delivery":
        // A mesh-internal patch variant (cross-peer "a delivery happened" bookkeeping) the browser UI was never the audience for -- real delivery events reach the UI through the top-level "delivery" MeshEvent kind above, not through this state_patch variant.
        break;
    }
  }

  private postLegacyInit(url: string): void {
    this.worker?.port.postMessage(
      JSON.stringify({
        type: "init",
        url,
        ...(this.pairingSecret !== undefined && {
          pairing: this.pairingSecret,
        }),
      }),
    );
  }

  /**
   * Probe the bridge port range on localhost, in the order a bridge binds it, and send an init message to the worker with the first bridge's mesh socket address. Sends nothing when no bridge answers.
   */
  private probeLocalMesh(): void {
    void probeForBridge(
      (url) => {
        this.postLegacyInit(url);
      },
      { base: this.bridgePortBase, pairingSecret: this.pairingSecret },
    );
  }

  private notify(): void {
    const snapshot = this.state;
    for (const listener of this.listeners) {
      listener(snapshot);
    }
  }
}

// ---------------------------------------------------------------------------
// Type guards
// ---------------------------------------------------------------------------

interface OutboundMessage {
  type: string;
  [key: string]: unknown;
}

function isOutboundMessage(value: unknown): value is OutboundMessage {
  return typeof value === "object" && value !== null && "type" in value;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isAgentLike(value: unknown): value is AgentIdentity {
  return (
    isRecord(value) &&
    typeof value.id === "string" &&
    typeof value.name === "string"
  );
}

function isRoomLike(value: unknown): value is RoomLike {
  return (
    isRecord(value) &&
    typeof value.id === "string" &&
    typeof value.name === "string"
  );
}
