/**
 * A connect_request held open awaiting a human decision, how long it may wait, and what happens when it waits too long: WireMeshTransport's pending-connection bookkeeping, split out of wire-mesh-transport.ts to keep it under the repo's max-lines cap.
 */

import { decideQuarantinedFrame } from "../../generated/core.js";
import type { ConsumeStep } from "./detached-work.js";
import type {
  AcceptedMeshSession,
  IncomingManageRequest,
} from "wire-mesh-core/domain/mesh-session";
import type {
  ConnectionHandle,
  ListenerPolicy,
  TransportEvents,
} from "./transport.js";

/** How long a connect_request may sit awaiting a human decision before this side gives up and rejects it automatically. Generous on purpose -- this bounds a human approval window, not a network timeout: 5 minutes covers a person genuinely being away from the terminal for a few minutes, while still guaranteeing every unanswered request eventually resolves instead of accumulating in pendingConnections indefinitely. */
const PENDING_CONNECTION_TIMEOUT_MINUTES = 5;
const SECONDS_PER_MINUTE = 60;
const MS_PER_SECOND = 1000;
export const DEFAULT_PENDING_CONNECTION_TIMEOUT_MS =
  PENDING_CONNECTION_TIMEOUT_MINUTES * SECONDS_PER_MINUTE * MS_PER_SECOND;

/** A human decision on a connect_request: "accept" resumes the still-blocked consumeQuarantined loop as a fully trusted session; "reject" (also used when the requester disconnects before a decision is made) unblocks it to close instead. */
export type ConnectionDecision = "accept" | "reject";

export interface PendingConnection {
  respond: IncomingManageRequest["respond"];
  dataPort: number;
  name: string;
  fingerprint: string;
  policy: ListenerPolicy | undefined;
  /** Held so acceptConnection can trackSession it synchronously, before firing onIntroduction -- that event's own handler (mesh-store's handleIntroduction) sends a reply on this same handle immediately, which needs peerSessions already populated. Waiting for consumeQuarantined's own suspended loop to resume and do it would race: resolve() below only wakes that loop on a later microtask tick, after onIntroduction has already fired. */
  session: AcceptedMeshSession;
  /** Settles the Promise consumeQuarantined is blocked on for this connect_request -- the mechanism by which acceptConnection/rejectConnection resume a loop suspended mid-iteration, without ever needing to re-obtain (and so needing to reason about the identity of) a second iterator over the same session's incomingManageRequests. */
  resolve: (decision: ConnectionDecision) => void;
  /** Auto-rejects this request after the configured pending-connection timeout if no human decision arrives first. Cleared by acceptConnection/rejectConnection/watchForDisconnect's own disconnect path, whichever settles the request first -- an entry is only ever removed from pendingConnections once, so this timer firing after another path already resolved it is structurally impossible, not merely guarded against. */
  timeoutHandle: ReturnType<typeof setTimeout>;
}

/** Auto-rejects a connect_request that has sat unanswered past WireMeshTransport's pendingConnectionTimeoutMs: the same respond-then-resolve shape rejectConnection uses (a real error response, not a silent hang), since unlike watchForDisconnect's own cleanup path the requester's session is still very much alive and waiting to hear back. A no-op if the request was already settled by acceptConnection/rejectConnection/disconnect before this timer fired, since entries are deleted exactly once, by whichever path settles first. */
export function expirePendingConnection(
  pendingConnections: Map<string, PendingConnection>,
  id: string,
): void {
  const pending = pendingConnections.get(id);
  if (pending === undefined) {
    return;
  }
  pendingConnections.delete(id);
  void pending
    .respond({
      result: "error",
      code: "timeout",
      message: "no human decision within the pending-connection timeout",
    })
    .catch(() => undefined);
  pending.resolve("reject");
}

/** What holdConnectRequest needs: where pending requests are kept, how long one may wait, and where the request is announced. */
export interface HoldConnectRequestOptions {
  pendingConnections: Map<string, PendingConnection>;
  timeoutMs: number;
  events: Pick<TransportEvents, "onConnectionRequest">;
}

/**
 * Holds a connect_request open until a human decides, and settles with that decision. The request is announced through `onConnectionRequest` and answered later by acceptConnection or rejectConnection, or by expirePendingConnection if neither happens within the timeout. The timer is unref()'d so a stray pending connection, whose timer failed to be cleared through some path, can never by itself keep the process alive for up to the timeout after everything else is done.
 */
export async function holdConnectRequest(
  options: Readonly<HoldConnectRequestOptions>,
  held: Readonly<{
    request: IncomingManageRequest;
    message: { dataPort: number; name: string; fingerprint: string };
    handle: Readonly<ConnectionHandle>;
    session: AcceptedMeshSession;
  }>,
): Promise<ConnectionDecision> {
  const { pendingConnections, timeoutMs, events } = options;
  const { request, message, handle, session } = held;
  return new Promise<ConnectionDecision>((resolve) => {
    pendingConnections.set(handle.id, {
      respond: request.respond,
      dataPort: message.dataPort,
      name: message.name,
      fingerprint: message.fingerprint,
      policy: handle.policy,
      session,
      resolve,
      timeoutHandle: setTimeout(() => {
        expirePendingConnection(pendingConnections, handle.id);
      }, timeoutMs).unref(),
    });
    events.onConnectionRequest(handle, {
      peerId: handle.id,
      dataPort: message.dataPort,
      name: message.name,
      fingerprint: message.fingerprint,
    });
  });
}

export interface QuarantineStepContext {
  readonly shutDown: boolean;
  readonly approved: boolean;
  readonly pendingConnections: Map<string, PendingConnection>;
  readonly timeoutMs: number;
  readonly events: Pick<
    TransportEvents,
    "onIntroduction" | "onConnectionRequest"
  >;
  readonly machineLocal: boolean;
  readonly routeLocalRequest: (
    request: IncomingManageRequest,
    handle: Readonly<ConnectionHandle>,
  ) => Promise<void>;
  readonly trackSession: (id: string, session: AcceptedMeshSession) => void;
  readonly enrolElection: (
    session: AcceptedMeshSession,
    handle: Readonly<ConnectionHandle>,
  ) => void;
}

/** Evaluates one quarantine manage request via Rust/Wasm decideQuarantinedFrame and executes the edge transport actions. */
export async function stepQuarantinedRequest(
  ctx: Readonly<QuarantineStepContext>,
  request: IncomingManageRequest,
  handle: Readonly<ConnectionHandle>,
  session: AcceptedMeshSession,
): Promise<{ readonly step: ConsumeStep; readonly approved: boolean }> {
  const d = decideQuarantinedFrame(
    ctx.shutDown,
    ctx.approved,
    request.command,
    ctx.timeoutMs,
  );
  if (d.kind === "stop") return { step: "stop", approved: ctx.approved };
  if (d.kind === "routeLocalRequest") {
    await ctx.routeLocalRequest(request, handle);
    return { step: "continue", approved: true };
  }
  if (d.kind === "respondOkAndContinue") {
    await request.respond({ result: "ok" }).catch(() => undefined);
    return { step: "continue", approved: ctx.approved };
  }
  if (d.kind === "promoteAndIntroduce") {
    ctx.trackSession(handle.id, session);
    if (ctx.machineLocal) ctx.enrolElection(session, handle);
    ctx.events.onIntroduction(handle, {
      peerId: handle.id,
      dataPort: d.dataPort,
    });
    await request.respond({ result: "ok" }).catch(() => undefined);
    return { step: "continue", approved: true };
  }
  if (d.kind === "holdForApproval") {
    const { dataPort, name, fingerprint, timeoutMs } = d;
    const outcome = await holdConnectRequest(
      {
        pendingConnections: ctx.pendingConnections,
        timeoutMs,
        events: ctx.events,
      },
      { request, message: { dataPort, name, fingerprint }, handle, session },
    );
    if (outcome === "reject") {
      await session.close().catch(() => undefined);
      return { step: "stop", approved: false };
    }
    return { step: "continue", approved: true };
  }
  await request
    .respond({ result: "error", code: "not_approved" })
    .catch(() => undefined);
  await session.close().catch(() => undefined);
  return { step: "stop", approved: false };
}
