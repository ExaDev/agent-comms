/**
 * CapabilityAskAdmission — the ask tier surfaced at the tool layer (agent-comms#165), delegated to the sans-IO Rust core (`#510`).
 */

import { deviceIdToHex } from "wire-mesh-core/domain/device-id";
import { createCapabilityRequestHandler } from "wire-mesh-core/domain/capability-request";
import type {
  CapabilityGrantRequestEvent,
  CapabilityGrantDecision,
} from "wire-mesh-core/domain/capability-request";
import type { IncomingManageRequest } from "wire-mesh-core/domain/mesh-session";
import type { DeviceId } from "wire-mesh-core/generated/protocol";
import type { Clock } from "wire-mesh-core/ports/clock";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import * as generatedCore from "../../generated/core.js";
import type { DeliveryEngine } from "./delivery-engine.js";
import { nodeHost } from "./node-host.js";
import type { DeliveryEvent } from "./types.js";

/** Collaborators CapabilityAskAdmission needs from MeshStore. */
export interface CapabilityAskAdmissionDeps {
  getPeerId: () => string;
  getOnDelivery: () =>
    | ((agentId: string, event: DeliveryEvent) => void | Promise<void>)
    | undefined;
  queueDelivery: DeliveryEngine["queueDelivery"];
}

export interface CreateCapabilityAskHandlerOptions {
  /** The capability this handler surfaces asks for. */
  capability: string;
  identity: IdentityPort;
  clock: Clock;
  /** The peer device-id authenticated on this session's own connection. */
  bearerDevice: DeviceId;
  /** Receiver-side auto-reject window (ms). */
  timeoutMs: number;
}

interface PendingHandle {
  decide: (decision: Readonly<CapabilityGrantDecision>) => Promise<void>;
  expiry: ReturnType<typeof setTimeout>;
}

/** Manages pending inbound capability requests surfaced to the owning agent. */
export class CapabilityAskAdmission {
  private readonly state = new generatedCore.CapabilityAskState();
  private readonly handles = new Map<string, PendingHandle>();

  constructor(private readonly deps: Readonly<CapabilityAskAdmissionDeps>) {}

  /** Builds a manage-request handler for one capability's incoming capability-requests. */
  createAskHandler(
    options: Readonly<CreateCapabilityAskHandlerOptions>,
  ): (incoming: Readonly<IncomingManageRequest>) => Promise<void> {
    return createCapabilityRequestHandler({
      capability: options.capability,
      identity: options.identity,
      clock: options.clock,
      bearerDevice: options.bearerDevice,
      timeoutMs: options.timeoutMs,
      onRequest: (event: Readonly<CapabilityGrantRequestEvent>) => {
        this.handleCapabilityRequest(
          options.capability,
          options.timeoutMs,
          event,
        );
      },
    });
  }

  private handleCapabilityRequest(
    capability: string,
    timeoutMs: number,
    event: Readonly<CapabilityGrantRequestEvent>,
  ): void {
    const { requestId, deliveryEvent } = this.state.register(
      nodeHost,
      capability,
      event.scope.kind,
      event.scope.path,
      deviceIdToHex(event.requesterDevice),
    );
    const expiry = setTimeout(() => {
      this.state.expire(requestId);
      this.handles.delete(requestId);
    }, timeoutMs);
    expiry.unref();
    this.handles.set(requestId, {
      decide: event.decide,
      expiry,
    });

    const peerId = this.deps.getPeerId();
    this.deps.queueDelivery(peerId, deliveryEvent);
    const onDelivery = this.deps.getOnDelivery();
    if (onDelivery) {
      void onDelivery(peerId, deliveryEvent);
    }
  }

  /** Every capability-request currently held open awaiting a human decision. */
  listPendingCapabilityRequests(): {
    requestId: string;
    capability: string;
    scopeKind: string;
    scopePath?: string;
    requesterDevice: string;
  }[] {
    return this.state.listPending();
  }

  /** Approves a pending capability-request, resolving its held decide() with an accept. */
  async acceptCapabilityRequest(
    requestId: string,
    options: Readonly<{
      expires: number;
      delegationsRemaining?: number;
      capability?: string;
    }>,
  ): Promise<void> {
    const plan = this.state.takeAccept(
      requestId,
      options.expires,
      options.delegationsRemaining,
      options.capability,
    );
    const handle = this.handles.get(requestId);
    this.handles.delete(requestId);
    if (handle !== undefined) {
      clearTimeout(handle.expiry);
      await handle.decide(plan);
    }
  }

  /** Denies a pending capability-request, optionally with a reason surfaced to the requester. */
  async rejectCapabilityRequest(
    requestId: string,
    reason?: string,
  ): Promise<void> {
    const plan = this.state.takeReject(requestId, reason);
    const handle = this.handles.get(requestId);
    this.handles.delete(requestId);
    if (handle !== undefined) {
      clearTimeout(handle.expiry);
      await handle.decide(plan);
    }
  }
}
