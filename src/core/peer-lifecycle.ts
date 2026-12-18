/**
 * PeerLifecycle: coordinator port join/handover/crash-race state machine, first-contact
 * presence, and state intake orchestration delegated to `generated/core.js`.
 */

import {
  WasmContestCoordinator,
  WasmPeerLifecycle,
  buildIntroducedPeer,
  planClaimWhileAlone,
  planCoordinatorHandover,
  planJoinBindError,
  planPeerListDials,
  shouldDialJoinedPeer,
  shouldRetireDepartedAgent,
  stateToShare,
  type CoreAgentSlotsBackend,
} from "../../generated/core.js";
import type { CoordinatorRole } from "./coordinator-role.js";
import type { DeliveryEngine } from "./delivery-engine.js";
import { reportRejection } from "./detached-work.js";
import { startFirstContact, type FirstContact } from "./first-contact.js";
import type { KnownAgents } from "./known-agents.js";
import { COORDINATOR_HOST } from "./mesh-store-shared.js";
import type { RoomProtocol } from "./room-protocol.js";
import type { StaleAgentChecker } from "./stale-agent-checker.js";
import type { ConnectionHandle, MeshTransport } from "./transport.js";
import type {
  MeshMessage,
  PeerInfo,
  SerialisedState,
} from "./wire-protocol.js";

/** Collaborators required by `PeerLifecycle` from `MeshStore`. */
export interface PeerLifecycleDeps {
  peerInfo: Map<string, PeerInfo>;
  agents: KnownAgents;
  coordinatorPort: number;
  firstContactPort?: number | undefined;
  onWebBeacon?: (
    beacon: Readonly<{ peerId: string; host: string; webPort: number }>,
  ) => void;
  getPeerId: () => string;
  getCoordinatorPeerId: () => string | undefined;
  staleAgentChecker: Pick<StaleAgentChecker, "forget">;
  requireTransport: () => MeshTransport;
  serialise: () => SerialisedState;
  roomProtocol: Pick<RoomProtocol, "flushPendingRoomRequests">;
  deliveryEngine: Pick<
    DeliveryEngine,
    | "applyStateSync"
    | "applyPatch"
    | "notifyRoomsOfStatus"
    | "broadcastPatch"
    | "bump"
  >;
  coordinatorRole: Pick<
    CoordinatorRole,
    | "claimIfVacant"
    | "claimIfVacantAfterWait"
    | "handleDeparture"
    | "isHolder"
    | "current"
    | "onHolderAccepted"
  >;
  now?: (() => number) | undefined;
  onError?: ((error: Error) => void) | undefined;
}

function errorParts(error: unknown): {
  code: string | undefined;
  message: string;
} {
  const code =
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    typeof error.code === "string"
      ? error.code
      : undefined;
  const message = error instanceof Error ? error.message : String(error);
  return { code, message };
}

export class PeerLifecycle {
  private readonly inner = new WasmPeerLifecycle();
  private readonly slotsBackend: CoreAgentSlotsBackend;
  private firstContact: FirstContact | undefined;

  constructor(private readonly deps: PeerLifecycleDeps) {
    deps.coordinatorRole.onHolderAccepted = (holderId) => {
      this.handleHolderAccepted(holderId);
    };
    this.slotsBackend = {
      has: (agentId) => deps.agents.has(agentId),
      size: () => deps.agents.size,
      statusOf: (agentId) => deps.agents.get(agentId)?.status,
      ownId: () => deps.getPeerId(),
      offlineOldestFirst: () => deps.agents.offlineOldestFirst(),
      forget: (agentId) => {
        deps.staleAgentChecker.forget(agentId);
      },
    };
    deps.agents.onDeleted((agentId) => {
      this.inner.onAgentDeleted(agentId);
    });
  }

  startFirstContact(): void {
    const port = this.deps.firstContactPort;
    if (port === undefined || this.firstContact !== undefined) return;
    this.firstContact = startFirstContact({
      peerId: this.deps.getPeerId(),
      dataPort: this.deps.requireTransport().dataPort,
      port,
      onWebBeacon: this.deps.onWebBeacon,
      onPeer: (info) => {
        this.handlePeerList([info]);
      },
      onError: (error) => {
        this.deps.onError?.(error);
      },
    });
  }

  stopFirstContact(): void {
    this.firstContact?.stop();
    this.firstContact = undefined;
  }

  async joinWellKnownPort(): Promise<void> {
    const transport = this.deps.requireTransport();
    const port = this.deps.coordinatorPort;
    try {
      await transport.connectToCoordinator(
        COORDINATOR_HOST,
        port,
        this.deps.getPeerId(),
        transport.dataPort,
      );
      return;
    } catch {
      // Fall through to bind the well-known port.
    }
    try {
      await this.handleBecomeCoordinator([]);
      return;
    } catch (error) {
      const { code, message } = errorParts(error);
      const plan = planJoinBindError(port, code, message);
      if (plan.kind === "rethrow") throw error;
      this.deps.onError?.(new Error(plan.message));
    }
    await this.claimWhileAlone();
  }

  private async claimWhileAlone(): Promise<void> {
    if (
      planClaimWhileAlone(this.deps.firstContactPort !== undefined) ===
      "claimNow"
    ) {
      await this.deps.coordinatorRole.claimIfVacant();
      return;
    }
    this.deps.coordinatorRole.claimIfVacantAfterWait();
  }

  handlePeerList(peers: readonly PeerInfo[]): void {
    const peerId = this.deps.getPeerId();
    for (const peer of peers) {
      this.deps.peerInfo.set(peer.id, peer);
    }
    const transport = this.deps.requireTransport();
    for (const planned of planPeerListDials(peerId, peers)) {
      const stored = this.deps.peerInfo.get(planned.id) ?? planned;
      this.detach(transport.connectToPeer(stored, peerId));
    }
  }

  handlePeerJoined(peer: Readonly<PeerInfo>): void {
    this.deps.peerInfo.set(peer.id, peer);
    const peerId = this.deps.getPeerId();
    if (!shouldDialJoinedPeer(peerId, peer.id)) return;
    this.detach(this.deps.requireTransport().connectToPeer(peer, peerId));
  }

  async handleIntroduction(
    handle: Readonly<ConnectionHandle>,
    msg: Readonly<{ peerId: string; dataPort: number }>,
  ): Promise<void> {
    const newPeer = buildIntroducedPeer(
      msg.peerId,
      msg.dataPort,
      new Date().toISOString(),
    );
    this.deps.peerInfo.set(msg.peerId, newPeer);
    const transport = this.deps.requireTransport();

    await transport.send(handle, {
      method: "peer_list",
      peers: [...this.deps.peerInfo.values()],
    });
    await transport.broadcast({ method: "peer_joined", peer: newPeer });
    void transport.connectToPeer(newPeer, this.deps.getPeerId());
  }

  async handlePeerConnected(
    handle: Readonly<ConnectionHandle>,
    _info: Readonly<PeerInfo>,
  ): Promise<void> {
    const transport = this.deps.requireTransport();
    if (this.deps.agents.size > 0) {
      const state = stateToShare(
        this.deps.serialise(),
        this.deps.getPeerId(),
        transport.isCoordinator || this.deps.coordinatorRole.isHolder(),
      );
      await transport.send(handle, { method: "state_sync", state });
    }
    await transport.send(handle, {
      method: "peer_list",
      peers: [...this.deps.peerInfo.values()],
    });
    await this.deps.roomProtocol.flushPendingRoomRequests(handle.id);
  }

  async handleDataMessage(
    handle: Readonly<ConnectionHandle>,
    msg: MeshMessage,
  ): Promise<void> {
    const isCoordinator =
      handle.id === this.deps.getCoordinatorPeerId() ||
      this.deps.coordinatorRole.current()?.holder === handle.id;
    const plan = this.inner.handleDataMessage(
      (this.deps.now ?? Date.now)(),
      handle.id,
      isCoordinator,
      this.deps.getPeerId(),
      msg,
      this.slotsBackend,
      (agentId) => this.deps.agents.get(agentId)?.version,
    );
    if (plan.kind === "applyStateSync") {
      if (plan.refusalWarning !== undefined) {
        this.deps.onError?.(new Error(plan.refusalWarning));
      }
      this.deps.deliveryEngine.applyStateSync(plan.value);
      return;
    }
    if (plan.kind === "refusedPatch") {
      if (plan.refusalWarning !== undefined) {
        this.deps.onError?.(new Error(plan.refusalWarning));
      }
      return;
    }
    if (plan.kind === "applyPatch" && msg.method === "state_update") {
      await this.deps.deliveryEngine.applyPatch(msg.patch);
    }
  }

  handleHolderAccepted(holderId: string): void {
    const plan = this.inner.handleHolderAccepted(
      (this.deps.now ?? Date.now)(),
      holderId,
      this.deps.getPeerId(),
      this.slotsBackend,
      (agentId) => this.deps.agents.get(agentId)?.version,
    );
    if (plan.stateSync !== undefined) {
      this.deps.deliveryEngine.applyStateSync(plan.stateSync);
    }
    if (plan.departures.length > 0) {
      this.detach(
        Promise.all(
          plan.departures.map(async (agentId) =>
            this.deps.deliveryEngine.applyPatch({
              type: "agent_offline",
              agentId,
            }),
          ),
        ),
      );
    }
  }

  async handleBecomeCoordinator(peerList: readonly PeerInfo[]): Promise<void> {
    const transport = this.deps.requireTransport();
    await transport.becomeCoordinator(
      COORDINATOR_HOST,
      this.deps.coordinatorPort,
    );
    const peerId = this.deps.getPeerId();
    const self = this.deps.peerInfo.get(peerId);
    this.deps.peerInfo.clear();
    if (self !== undefined) this.deps.peerInfo.set(peerId, self);
    for (const peer of peerList) {
      this.deps.peerInfo.set(peer.id, peer);
      this.detach(transport.connectToPeer(peer, peerId));
    }
    await this.claimWhileAlone();
  }

  private detach(work: Readonly<Promise<unknown>>): void {
    reportRejection(work, () => this.deps.onError);
  }

  handlePeerDisconnected(handle: Readonly<ConnectionHandle>): void {
    this.detach(this.handlePeerDeparture(handle.id));
  }

  handlePeerUnreachable(peer: Readonly<PeerInfo>): void {
    if (this.deps.peerInfo.get(peer.id) === peer) {
      this.deps.peerInfo.delete(peer.id);
    }
  }

  async handlePeerDeparture(peerId: string): Promise<void> {
    this.inner.forgetSource(peerId, this.slotsBackend);
    this.deps.peerInfo.delete(peerId);
    await this.deps.coordinatorRole.handleDeparture(peerId, async () =>
      this.retireDepartedAgent(peerId),
    );
    if (peerId === this.deps.getCoordinatorPeerId()) {
      await this.contestCoordinatorRole(peerId);
    }
    await this.retireDepartedAgent(peerId);
  }

  private async contestCoordinatorRole(
    lostCoordinatorId: string,
  ): Promise<void> {
    if (
      this.deps.requireTransport().isCoordinator ||
      !this.inner.tryBeginContest()
    ) {
      return;
    }
    try {
      const selfId = this.deps.getPeerId();
      const survivors = [...this.deps.peerInfo.values()].filter(
        (peer) => peer.id !== selfId && peer.id !== lostCoordinatorId,
      );
      const contest = new WasmContestCoordinator(selfId, lostCoordinatorId);
      while (contest.hasNextRound()) {
        try {
          await this.handleBecomeCoordinator(survivors);
          return;
        } catch (error) {
          const { code, message } = errorParts(error);
          const step = contest.onBindFailed(
            code,
            message,
            this.deps.requireTransport().isCoordinator,
          );
          if (step.kind === "done") return;
          if (step.kind === "reportError") {
            this.deps.onError?.(new Error(step.message));
            return;
          }
        }
        const rejoin = await this.attemptRejoin(selfId);
        const step = contest.onRejoinOutcome(
          rejoin.code,
          rejoin.message,
          rejoin.reachedPeerId,
        );
        if (step.kind === "done") return;
        if (step.kind === "reportError") {
          this.deps.onError?.(new Error(step.message));
          return;
        }
      }
    } finally {
      this.inner.endContest();
    }
  }

  private async attemptRejoin(selfId: string): Promise<{
    code: string | undefined;
    message: string | undefined;
    reachedPeerId: string | undefined;
  }> {
    const transport = this.deps.requireTransport();
    try {
      await transport.connectToCoordinator(
        COORDINATOR_HOST,
        this.deps.coordinatorPort,
        selfId,
        transport.dataPort,
      );
      return {
        code: undefined,
        message: undefined,
        reachedPeerId: this.deps.requireTransport().coordinatorPeerId,
      };
    } catch (error) {
      const { code, message } = errorParts(error);
      return { code, message, reachedPeerId: undefined };
    }
  }

  private async retireDepartedAgent(peerId: string): Promise<void> {
    const agent = this.deps.agents.get(peerId);
    if (
      !shouldRetireDepartedAgent(
        this.deps.coordinatorRole.isHolder(),
        agent?.status,
      ) ||
      agent === undefined
    ) {
      return;
    }
    agent.status = "offline";
    this.deps.deliveryEngine.bump(agent);
    this.deps.agents.set(peerId, agent);
    await this.deps.deliveryEngine.notifyRoomsOfStatus(peerId, "offline");
    await this.deps.deliveryEngine.broadcastPatch({
      type: "agent_offline",
      agentId: peerId,
    });
  }

  async sendCoordinatorHandover(): Promise<void> {
    const transport = this.deps.requireTransport();
    const plan = planCoordinatorHandover(
      transport.isCoordinator,
      this.deps.getPeerId(),
      [...this.deps.peerInfo.values()],
    );
    if (plan === undefined) return;
    await transport.send(
      { id: plan.successorId },
      { method: "become_coordinator", peerList: plan.handoffList },
    );
  }
}
