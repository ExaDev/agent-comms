/**
 * DeliveryEngine — the busiest hub in MeshStore: owns queued/local delivery, room-membership CRDT merge (mergeRoom/refreshMembership/recordMemberOp), patch application and broadcast, read receipts, and the two gossip callbacks (presence-advert, revocation-announce) that mutate this state directly. Split out of mesh-store.ts to reduce it under the repo's max-lines cap. Every core Map it touches (agents/rooms/messages/dms/deliveryQueues/localDeliveryKeys/pendingMarkReadTimers) is a direct reference into MeshStore's own fields, shared by construction rather than copied, since AgentRegistry, RoomLifecycle, RoomProtocol, RoomMessaging, FederationBridge, and StaleAgentChecker all read or mutate the same underlying state.
 */

import {
  type CoreDeliverToMemberPlan,
  deliveryQueueEvictCount,
  mergeRoomRecords,
  planAgentOffline,
  planAgentUpsert,
  planApplyPatchDelivery,
  planDeliverToMemberRoute,
  planDeliverToRoom,
  planDrainDelivery,
  planEmitDeliveryStatus,
  planFireLocalDelivery,
  planMarkRead,
  planNotifyRoomsOfNameChange,
  planNotifyRoomsOfStatus,
  planPresenceAdvert,
  planRoomUpsert,
  planStateSync,
  recordRoomMemberOp,
  refreshRoomMembership,
} from "../../generated/core.js";
import type { CapabilityToken } from "wire-mesh-core/generated/protocol";
import type { RevocationEntry } from "wire-mesh-core/generated/protocol";
import { loadRoomTokens } from "./identity-store.js";
import type { MeshStoreIdentity } from "./mesh-store-shared.js";
import type { MeshTransport } from "./transport.js";
import type { RoomRequestOutcome } from "./send-outcome.js";
import type { MeshStatePatch, SerialisedState } from "./wire-protocol.js";
import type {
  AgentIdentity,
  AgentStatus,
  DeliveryEvent,
  DmMessage,
  MessageDelivery,
  Room,
  RoomMessage,
} from "./types.js";

/**
 * The state and collaborators DeliveryEngine needs from MeshStore. The Maps/Set/array are direct references into MeshStore's own fields (shared by construction, not copied); the closures read MeshStore's own current values or call through to a not-yet-constructed collaborator at the time DeliveryEngine itself is built (see sendRoomRequestToMember below).
 */
export interface DeliveryEngineDeps {
  agents: Map<string, AgentIdentity>;
  rooms: Map<string, Room>;
  messages: Map<string, RoomMessage[]>;
  dms: Map<string, DmMessage[]>;
  deliveryQueues: Map<string, DeliveryEvent[]>;
  localDeliveryKeys: Set<string>;
  pendingMarkReadTimers: ReturnType<typeof setTimeout>[];
  getPeerId: () => string;
  requireIdentity: () => MeshStoreIdentity;
  requireTransport: () => MeshTransport;
  getOnDelivery: () =>
    | ((agentId: string, event: DeliveryEvent) => void | Promise<void>)
    | undefined;
  getOnPatch: () =>
    ((patch: MeshStatePatch) => void | Promise<void>) | undefined;
  isShutDown: () => boolean;
  /**
   * Sends one directed room-domain request to a single member, reporting what became of it and queuing it for retry when the member never answered -- RoomProtocol's own method. Deferred: RoomProtocol doesn't exist yet when DeliveryEngine is constructed (construction order: discovery -\> deliveryEngine -\> ... -\> roomProtocol), so MeshStore wires this as `(...) => this.roomProtocol.sendRoomRequestToMember(...)`, a closure over `this` that only resolves `this.roomProtocol` when markRead actually calls it at runtime, well after the constructor has finished. Every call here carries a read receipt or an informational notice rather than a message of this device's own, so the outcome is deliberately not acted on: both are best-effort by design, and a recipient that refuses one has nothing a sender needs to be told about.
   */
  sendRoomRequestToMember: (
    memberId: string,
    roomPath: string,
    token: CapabilityToken,
    params: Record<string, unknown>,
  ) => Promise<RoomRequestOutcome>;
}

export class DeliveryEngine {
  constructor(private readonly deps: DeliveryEngineDeps) {}

  // -----------------------------------------------------------------------
  // Gossip callbacks
  // -----------------------------------------------------------------------

  /** Applies a peer's gossiped presence status to this store's own local record, without broadcasting it back onto the mesh -- gossip itself is already how this fact propagates (each side's WireMeshTransport re-advertises its own status periodically), so re-broadcasting a received one would just bounce it around indefinitely. Silently ignored for a device-id this store doesn't yet have an agent record for: presence gossip is a transport-layer fact about an already-known peer's current status, not itself a source of truth for who that peer is -- that still comes only from agent_upsert/registerAgent, which carries the name/harness/cwd/tags a fabricated partial record here never could. */
  handlePresenceAdvert(agentId: string, status: AgentStatus): void {
    const existing = this.deps.agents.get(agentId);
    const updated = planPresenceAdvert(existing, status);
    if (updated === undefined) return;
    if (existing !== undefined) {
      existing.status = updated.status;
      existing.version = updated.version;
      // Stored again, since the agents map follows a record's status only through its own mutations.
      this.deps.agents.set(agentId, existing);
    } else {
      this.deps.agents.set(agentId, updated);
    }
    void this.notifyRoomsOfStatus(agentId, status);
  }

  /** Verifies a gossiped revocation-entry and, if it verifies, records it in this store's own RevocationView -- future verifyRoomToken calls against this token's (token-id, issuer) pair fail with "revoked" from this point on. A failing entry is dropped silently: the same "hostile input produces a verdict, never a throw" contract verifyRevocationEntry itself already guarantees, so there is nothing further for a caller to react to. */
  async handleRevocationAnnounce(entry: RevocationEntry): Promise<void> {
    const { identity, revocation } = this.deps.requireIdentity();
    await revocation.record(entry, { identity });
  }

  // -----------------------------------------------------------------------
  // Queueing and membership merge
  // -----------------------------------------------------------------------

  /** Append to a target agent's delivery queue, bounded oldest-first (#28). */
  queueDelivery(agentId: string, event: DeliveryEvent): void {
    const arr = this.deps.deliveryQueues.get(agentId) ?? [];
    arr.push(event);
    const trim = deliveryQueueEvictCount(arr.length);
    if (trim > 0) {
      arr.splice(0, trim);
    }
    this.deps.deliveryQueues.set(agentId, arr);
  }

  private applyRoomMerge(merged: Room): void {
    const existing = this.deps.rooms.get(merged.id);
    if (existing === undefined) {
      this.deps.rooms.set(merged.id, merged);
      return;
    }
    existing.version = merged.version;
    existing.name = merged.name;
    existing.type = merged.type;
    existing.owner = merged.owner;
    existing.createdAt = merged.createdAt;
    existing.description = merged.description;
    existing.members = merged.members;
    existing.invited = merged.invited;
    existing.memberJoins = merged.memberJoins;
    existing.memberLeaves = merged.memberLeaves;
    existing.invitedJoins = merged.invitedJoins;
    existing.invitedLeaves = merged.invitedLeaves;
  }

  /**
   * Merge an incoming room record into the local one. Scalar fields follow the version gate the caller already applied (an equal or higher version reaches here), while membership is always element-merged per agent by highest operation revision, so concurrent joins of different agents survive and a kick racing a join converges with the kick honoured (#27). The members and invited views are re-derived from the merged operations.
   */
  private mergeRoom(incoming: Room): void {
    const existing = this.deps.rooms.get(incoming.id);
    const merged = mergeRoomRecords(existing, incoming);
    this.applyRoomMerge(merged);
  }

  /**
   * Derive the members and invited views from the per-agent operation maps. An agent is in the list when their latest join strictly outranks their latest leave; equal revisions mean the leave wins, so a kick racing a concurrent join converges with the kick honoured (#27).
   */
  refreshMembership(room: Room): void {
    const updated = refreshRoomMembership(room);
    room.members = updated.members;
    room.invited = updated.invited;
  }

  /** Record a membership operation at the room's current revision. */
  recordMemberOp(
    room: Room,
    list: "member" | "invited",
    op: "join" | "leave",
    agentId: string,
  ): void {
    const updated = recordRoomMemberOp(
      room,
      list === "invited",
      op === "join",
      agentId,
    );
    room.memberJoins = updated.memberJoins;
    room.memberLeaves = updated.memberLeaves;
    room.invitedJoins = updated.invitedJoins;
    room.invitedLeaves = updated.invitedLeaves;
  }

  /** Bump an entity's sync revision; call before broadcasting a local mutation. */
  bump<T extends { version: number }>(entity: T): T {
    entity.version += 1;
    return entity;
  }

  // -----------------------------------------------------------------------
  // State sync and patch application
  // -----------------------------------------------------------------------

  /**
   * Merge a peer's state snapshot into the local state. Agents and rooms accept the incoming copy when it carries a revision at least as high as the local one, so a peer holding stale entities converges when it receives a fresher snapshot, while its own stale copies are rejected by peers that stayed current (#27). Message and DM histories are append-only: add unseen entries and union read receipts.
   */
  applyStateSync(state: SerialisedState): void {
    const peerId = this.deps.getPeerId();
    const plan = planStateSync(
      peerId,
      {
        agents: Object.fromEntries(this.deps.agents),
        rooms: Object.fromEntries(this.deps.rooms),
        messages: Object.fromEntries(this.deps.messages),
        dms: Object.fromEntries(this.deps.dms),
        deliveryQueues: Object.fromEntries(this.deps.deliveryQueues),
      },
      state,
    );
    for (const [id, agent] of Object.entries(plan.updatedAgents)) {
      this.deps.agents.set(id, agent);
    }
    for (const room of Object.values(plan.updatedRooms)) {
      this.applyRoomMerge(room);
    }
    for (const [id, msgs] of Object.entries(plan.updatedMessages)) {
      this.deps.messages.set(id, msgs);
    }
    for (const [id, dmMsgs] of Object.entries(plan.updatedDms)) {
      this.deps.dms.set(id, dmMsgs);
    }
    for (const [agentId, queue] of Object.entries(plan.updatedQueues)) {
      this.deps.deliveryQueues.set(agentId, queue);
    }
    if (plan.reassertOwn !== undefined) {
      const own = this.deps.agents.get(plan.reassertOwn.id) ?? plan.reassertOwn;
      void this.broadcastPatch({ type: "agent_upsert", agent: own });
    }
    for (const item of plan.replays) {
      this.fireLocalDelivery(item.agentId, item.event);
    }
  }

  async applyPatch(patch: MeshStatePatch): Promise<void> {
    switch (patch.type) {
      case "agent_upsert": {
        const merged = planAgentUpsert(
          this.deps.agents.get(patch.agent.id),
          patch.agent,
        );
        if (merged !== undefined) {
          this.deps.agents.set(merged.id, merged);
        }
        break;
      }
      case "agent_offline": {
        const existing = this.deps.agents.get(patch.agentId);
        const plan = planAgentOffline(
          this.deps.getPeerId(),
          existing,
          patch.agentId,
        );
        if (plan.kind === "reassert_own") {
          const target = existing ?? plan.agent;
          target.version = plan.agent.version;
          this.deps.agents.set(patch.agentId, target);
          await this.broadcastPatch({ type: "agent_upsert", agent: target });
        } else if (plan.kind === "mark_offline") {
          const target = existing ?? plan.agent;
          target.status = plan.agent.status;
          target.version = plan.agent.version;
          this.deps.agents.set(patch.agentId, target);
        }
        break;
      }
      case "room_upsert": {
        const merged = planRoomUpsert(
          this.deps.rooms.get(patch.room.id),
          patch.room,
        );
        if (merged !== undefined) {
          this.applyRoomMerge(merged);
        }
        break;
      }
      case "room_delete":
        this.deps.rooms.delete(patch.roomId);
        break;
      case "message_add": {
        const arr = this.deps.messages.get(patch.roomId) ?? [];
        arr.push(patch.message);
        this.deps.messages.set(patch.roomId, arr);
        break;
      }
      case "dm_add": {
        const arr = this.deps.dms.get(patch.key) ?? [];
        arr.push(patch.message);
        this.deps.dms.set(patch.key, arr);
        break;
      }
      case "delivery": {
        this.queueDelivery(patch.agentId, patch.event);
        const onDelivery = this.deps.getOnDelivery();
        if (
          patch.agentId === this.deps.getPeerId() &&
          onDelivery !== undefined
        ) {
          const decision = planApplyPatchDelivery(
            this.deps.getPeerId(),
            patch.agentId,
            true,
            patch.event,
            [...this.deps.localDeliveryKeys],
            this.deps.isShutDown(),
          );
          if (!decision.fire) break;
          if (decision.evictKey !== undefined) {
            this.deps.localDeliveryKeys.delete(decision.evictKey);
          }
          if (decision.eventKey !== undefined) {
            this.deps.localDeliveryKeys.add(decision.eventKey);
          }
          void onDelivery(patch.agentId, patch.event);
          // Auto-mark read — scheduled as a macrotask to yield to the event loop. Without this yield, the delivery → markRead → broadcast → peer receives → handleDataMessage chain monopolises the microtask queue and starves macrotasks (timers, new connections, sendRoomMessage return values).
          this.scheduleAutoMarkRead(
            this.deps.getPeerId(),
            patch.event,
            decision.scheduleMarkRead,
          );
        }
        break;
      }
    }

    const onPatch = this.deps.getOnPatch();
    if (onPatch) {
      await onPatch(patch);
    }
  }

  private scheduleAutoMarkRead(
    readBy: string,
    event: DeliveryEvent,
    scheduleTimer: boolean,
  ): void {
    if (!scheduleTimer) return;
    const timer = setTimeout(() => {
      if (this.deps.isShutDown()) return;
      if (event.type === "room_message") {
        void this.markRead(event.message.id, readBy, event.message.room);
      } else if (event.type === "dm") {
        void this.markRead(event.message.id, readBy);
      }
    }, 0);
    if (!this.deps.isShutDown()) this.deps.pendingMarkReadTimers.push(timer);
  }

  // -----------------------------------------------------------------------
  // Broadcast and local delivery
  // -----------------------------------------------------------------------

  async broadcastPatch(patch: MeshStatePatch): Promise<void> {
    await this.deps
      .requireTransport()
      .broadcast({ method: "state_update", patch });
    const onPatch = this.deps.getOnPatch();
    if (onPatch) {
      await onPatch(patch);
    }
  }

  async deliverLocallyAndBroadcast(
    agentId: string,
    event: DeliveryEvent,
  ): Promise<void> {
    // Local delivery
    this.queueDelivery(agentId, event);

    // Auto-emit delivered status for messages
    if (event.type === "room_message") {
      await this.emitDeliveryStatus(
        event.message.id,
        agentId,
        { status: "delivered" },
        event.message.room,
      );
    } else if (event.type === "dm") {
      await this.emitDeliveryStatus(event.message.id, agentId, {
        status: "delivered",
      });
    }

    this.fireLocalDelivery(agentId, event);

    // Remote delivery
    const patch: MeshStatePatch = { type: "delivery", agentId, event };
    await this.broadcastPatch(patch);
  }

  /**
   * Fire onDelivery for an event targeting this peer's own agent, deduped against events already delivered in this process. Used both for live deliveries and for replays of events that accumulated while this process was down (#28): the dedup set is per-process, so a replayed event this process never saw fires, and one it already handled does not.
   */
  fireLocalDelivery(agentId: string, event: DeliveryEvent): void {
    const onDelivery = this.deps.getOnDelivery();
    if (agentId !== this.deps.getPeerId() || !onDelivery) return;
    const queued = this.deps.deliveryQueues.get(agentId);
    const decision = planFireLocalDelivery(
      this.deps.getPeerId(),
      agentId,
      true,
      event,
      queued,
      [...this.deps.localDeliveryKeys],
      this.deps.isShutDown(),
    );
    if (!decision.fire) return;
    if (decision.evictKey !== undefined) {
      this.deps.localDeliveryKeys.delete(decision.evictKey);
    }
    if (decision.eventKey !== undefined) {
      this.deps.localDeliveryKeys.add(decision.eventKey);
    }
    void onDelivery(agentId, event);
    // Delivered to this process, so no longer pending for it. Peers that never fired the event keep their copies, which is what a restart replays from (#28). Key-based match: replayed events are JSON clones.
    if (
      queued !== undefined &&
      decision.removeQueueIndex !== undefined &&
      decision.removeQueueIndex < queued.length
    ) {
      queued.splice(decision.removeQueueIndex, 1);
    }
    // Auto-mark read — scheduled as a macrotask to yield to the event loop.
    this.scheduleAutoMarkRead(agentId, event, decision.scheduleMarkRead);
  }

  /**
   * Delivers a single informational event to one specific agent over a given room-path: queues it locally (matching every other queueDelivery caller's own "hold it for whoever reads it next" contract), then either fires local delivery directly for this store's own agent or sends a real, wire-authenticated room.notify -- replacing the legacy mesh-wide broadcastPatch every one of this method's callers used to ride via deliverLocallyAndBroadcast, per P3.8's own directed-delivery retirement (agent-comms#48). Silently does nothing beyond the local queue when this store holds no current room:member token for roomPath, the same best-effort-by-design choice markRead's own directed room.read already makes for an unreachable read receipt. Public: used both internally (deliverToRoom, notifyRoomsOfNameChange, emitDeliveryStatus) and by other collaborators (RoomLifecycle's own post-join member-list delivery) that already know the exact single member and room-path to address.
   */
  async deliverToMember(
    memberId: string,
    roomPath: string,
    event: DeliveryEvent,
  ): Promise<void> {
    const arr = this.deps.deliveryQueues.get(memberId) ?? [];
    const route = planDeliverToMemberRoute(
      this.deps.getPeerId(),
      memberId,
      arr.length + 1,
    );
    arr.push(event);
    if (route.evictCount > 0) {
      arr.splice(0, route.evictCount);
    }
    this.deps.deliveryQueues.set(memberId, arr);

    if (route.isLocal) {
      this.fireLocalDelivery(memberId, event);
      return;
    }
    const { slot } = this.deps.requireIdentity();
    const token = loadRoomTokens(slot)[roomPath];
    if (token === undefined) return;
    await this.deps.sendRoomRequestToMember(memberId, roomPath, token, {
      verb: "room.notify",
      event,
    });
  }

  private async executeDeliveryPlans(
    plans: readonly CoreDeliverToMemberPlan[],
  ): Promise<void> {
    for (const plan of plans) {
      if (plan.kind === "local") {
        await this.deliverToMember(plan.agentId, "", plan.event);
      } else {
        await this.deliverToMember(plan.memberId, plan.roomPath, plan.event);
      }
    }
  }

  /**
   * Delivers an informational event (member_status, member_joined, name_changed, and the like -- never room_message/dm, which already ride handleRoomSend's own directed path) to every current member of a room, via deliverToMember for each.
   */
  async deliverToRoom(
    roomId: string,
    event: DeliveryEvent,
    excludeAgent?: string,
  ): Promise<void> {
    const room = this.deps.rooms.get(roomId);
    if (!room) return;
    const plans = planDeliverToRoom(
      this.deps.getPeerId(),
      roomId,
      room.members,
      event,
      excludeAgent,
    );
    await this.executeDeliveryPlans(plans);
  }

  async notifyRoomsOfStatus(
    agentId: string,
    status: AgentStatus,
  ): Promise<void> {
    const agent = this.deps.agents.get(agentId);
    if (!agent) return;
    const subscribedRooms: [string, readonly string[]][] = [];
    for (const roomId of agent.subscribedRooms) {
      const room = this.deps.rooms.get(roomId);
      if (room !== undefined) subscribedRooms.push([roomId, room.members]);
    }
    const plans = planNotifyRoomsOfStatus(
      this.deps.getPeerId(),
      agentId,
      status,
      subscribedRooms,
    );
    await this.executeDeliveryPlans(plans);
  }

  async notifyRoomsOfNameChange(
    agentId: string,
    oldName: string,
    newName: string,
  ): Promise<void> {
    const agent = this.deps.agents.get(agentId);
    if (!agent) return;
    const subscribedRooms: [string, readonly string[]][] = [];
    for (const roomId of agent.subscribedRooms) {
      const room = this.deps.rooms.get(roomId);
      if (room !== undefined) subscribedRooms.push([roomId, room.members]);
    }
    const plans = planNotifyRoomsOfNameChange(
      this.deps.getPeerId(),
      agentId,
      oldName,
      newName,
      subscribedRooms,
    );
    await this.executeDeliveryPlans(plans);
  }

  private async emitDeliveryStatus(
    messageId: string,
    agentId: string,
    delivery: MessageDelivery,
    room?: string,
  ): Promise<void> {
    const location = this.findMessageLocation(messageId, room);
    if (location === undefined) return;
    const plan = planEmitDeliveryStatus(
      this.deps.getPeerId(),
      messageId,
      agentId,
      delivery,
      room,
      location.roomPath,
      location.from,
    );
    if (plan !== undefined) {
      await this.executeDeliveryPlans([plan]);
    }
  }

  /** Returns the room-path a directed room.notify/room.read needs to address for a given message: room itself for a room message, or the specific DM key (this.dms is keyed by dmRoomPath/"self:...", not the bare pair) the message was actually found under. */
  private findMessageLocation(
    messageId: string,
    room?: string,
  ): { roomPath: string; from: string } | undefined {
    if (room !== undefined) {
      const msg = this.deps.messages.get(room)?.find((m) => m.id === messageId);
      return msg === undefined ? undefined : { roomPath: room, from: msg.from };
    }
    for (const [key, msgs] of this.deps.dms) {
      const msg = msgs.find((m) => m.id === messageId);
      if (msg) return { roomPath: key, from: msg.from };
    }
    return undefined;
  }

  /**
   * Marks a message read by readBy (always this store's own identity -- see the auto-mark-read timers in fireLocalDelivery and drainDelivery, its only callers) and notifies the message's own author via a directed, wire-authenticated room.read (P3.5), replacing the legacy message_read patch's mesh-wide broadcast: only the author is a genuine audience for "did you read my message" per core/room's own always-voluntary read-receipt design, and a direct request to them is strictly more than the old broadcast actually needed. Silently does nothing beyond the local readBy update when the author is this store itself (a self-DM, or an already-own message) or when this store holds no room:member token for the message's own room-path -- read receipts stay best-effort by design, never a reason to throw.
   */
  private async markRead(
    messageId: string,
    readBy: string,
    room?: string,
  ): Promise<void> {
    const location = this.findMessageLocation(messageId, room);
    if (location === undefined) return;
    const { roomPath, from } = location;

    const history =
      room !== undefined
        ? this.deps.messages.get(room)
        : this.deps.dms.get(roomPath);
    const message = history?.find((m) => m.id === messageId);
    const alreadyRead = message?.readBy.includes(readBy) ?? false;

    if (from === readBy) {
      const plan = planMarkRead(
        messageId,
        readBy,
        roomPath,
        from,
        alreadyRead,
        false,
        0,
      );
      if (plan.appendReadBy && message !== undefined) {
        message.readBy.push(readBy);
      }
      return;
    }

    const { slot, clock } = this.deps.requireIdentity();
    const token = loadRoomTokens(slot)[roomPath];
    const plan = planMarkRead(
      messageId,
      readBy,
      roomPath,
      from,
      alreadyRead,
      token !== undefined,
      clock.now(),
    );
    if (plan.appendReadBy && message !== undefined) {
      message.readBy.push(readBy);
    }
    if (
      !plan.sendRemote ||
      token === undefined ||
      plan.memberId === undefined ||
      plan.roomPath === undefined ||
      plan.messageIdBytes === undefined ||
      plan.at === undefined
    ) {
      return;
    }
    await this.deps.sendRoomRequestToMember(
      plan.memberId,
      plan.roomPath,
      token,
      {
        verb: "room.read",
        messages: [plan.messageIdBytes],
        at: plan.at,
      },
    );
  }

  // -----------------------------------------------------------------------
  // CommsStore — Delivery
  // -----------------------------------------------------------------------

  async deliver(agentId: string, event: DeliveryEvent): Promise<void> {
    await this.deliverLocallyAndBroadcast(agentId, event);
  }

  async drainDelivery(agentId: string): Promise<DeliveryEvent[]> {
    await Promise.resolve();
    const events = this.deps.deliveryQueues.get(agentId) ?? [];
    this.deps.deliveryQueues.set(agentId, []);

    // Auto-mark messages as read — drain bridges consume on tool call
    for (const target of planDrainDelivery(events)) {
      await this.markRead(target.messageId, agentId, target.room);
    }

    return events;
  }
}
