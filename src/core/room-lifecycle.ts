/**
 * RoomLifecycle — room CRUD and the requester's own outbound half of the wire protocol: create/get/list, join/leave (local CRDT mutation for an already-known room, or a real wire-level room.join/room.leave round trip via joinRemoteRoom/leaveRemoteRoom when this store's own identity isn't yet admitted), invite/decline, membership-grant revocation, kick, and destroy. Split out of mesh-store.ts to reduce it under the repo's max-lines cap.
 */

import * as generatedCore from "../../generated/core.js";
import type { LedgerGaps } from "./account-ledger.js";
import { delegateDmSendToDevice } from "./dm-send-delegation.js";
import {
  deleteIssuedRoomGrant,
  deleteRoomToken,
  loadIssuedRoomGrant,
  loadRoomTokens,
  saveIssuedRoomGrant,
  saveRoomToken,
} from "./identity-store.js";
import { randomId } from "./random-id.js";
import { listDiscoveredRooms } from "./room-discovery.js";
import { CommsError } from "./store.js";
import type { MeshStoreIdentity } from "./mesh-store-shared.js";
import type { DeliveryEngine } from "./delivery-engine.js";
import type { MeshTransport } from "./transport.js";
import type { CapabilityToken } from "wire-mesh-core/generated/protocol";
import type {
  AgentIdentity,
  AgentStatus,
  Room,
  RoomMessage,
  RoomType,
} from "./types.js";

/** The state and collaborators RoomLifecycle needs from MeshStore. rooms/messages/agents/dmRequestsInitiatedByMe are direct references into MeshStore's own fields (dmRequestsInitiatedByMe shared with RoomProtocol, which reads what requestDmAccess writes here); deliveryEngine is the already-constructed instance, narrowed to what room CRUD ever needs. */
export interface RoomLifecycleDeps {
  rooms: Map<string, Room>;
  messages: Map<string, RoomMessage[]>;
  agents: Map<string, AgentIdentity>;
  dmRequestsInitiatedByMe: Set<string>;
  getPeerId: () => string;
  requireIdentity: () => MeshStoreIdentity;
  requireTransport: () => MeshTransport;
  deliveryEngine: Pick<
    DeliveryEngine,
    | "bump"
    | "recordMemberOp"
    | "refreshMembership"
    | "broadcastPatch"
    | "deliverToRoom"
    | "deliverToMember"
  >;
}

export class RoomLifecycle {
  constructor(private readonly deps: RoomLifecycleDeps) {}

  /**
   * Mints and persists the room owner's own self-signed room:member grant: issuer = bearer = owner, no parent, delegationsRemaining: 0. This is deliberately NOT the parent every later member grant chains through -- a delegations-remaining: 0 parent cannot mint any child at all (mintCapabilityToken refuses a child whose own delegationsRemaining isn't strictly less than its parent's, and there is no value less than 0), so a later join/invite grant is its own independent, parent-less, owner-issued root-level token instead (still satisfying the "chain roots at the path's own owner" obligation, since rootIssuer is just the token's own issuer when it carries no parent). This root grant exists purely so the owner has a token to present for its own room actions, uniformly with every other member, per the design's own "every code path that checks membership does the same thing regardless of who it is checking" reasoning.
   */
  private async mintOwnerRootGrant(
    roomPath: string,
    owner: string,
  ): Promise<void> {
    const { identity, clock, slot } = this.deps.requireIdentity();
    const verdict = await generatedCore.mintRoomMemberGrant({
      identity,
      clock,
      tokenId: randomId(),
      bearerHex: owner,
      roomPath,
    });
    if (!verdict.ok) {
      throw new Error(
        `MeshStore: failed to mint room owner grant for ${roomPath}: ${verdict.reason}`,
      );
    }
    await saveRoomToken(slot, roomPath, verdict.token);
  }

  async createRoom(
    opts: Readonly<{
      name: string;
      type: RoomType;
      owner: string;
      description: string;
    }>,
  ): Promise<Room> {
    const plan = generatedCore.planCreateRoom(
      opts.name,
      opts.type,
      opts.owner,
      opts.description,
      new Date().toISOString(),
      [...this.deps.rooms.keys()],
    );

    // Every room creation this store performs is local: opts.owner is always this bridge's own identity (create_room's caller passes ctx.agentId, and one bridge process is one agent is one device), so minting the owner's own root grant here always signs under the identity this store was wired with, never someone else's.
    await this.mintOwnerRootGrant(plan.roomId, opts.owner);

    this.deps.rooms.set(plan.roomId, plan.room);
    this.deps.messages.set(plan.roomId, []);
    await this.deps.deliveryEngine.broadcastPatch({
      type: "room_upsert",
      room: plan.room,
    });
    return plan.room;
  }

  /**
   * Resolves a room id or plain room name to a real room id, against the same set of rooms listRooms shows: rooms this store holds plus rooms other devices advertise as hosted. See resolveRoomId in room-lookup.ts for the exact resolution and ambiguity rules.
   */
  resolveRoomId(roomIdOrName: string): string {
    return generatedCore.resolveLifecycleRoomId(
      [...this.deps.rooms.values()],
      listDiscoveredRooms(this.deps.requireTransport()),
      roomIdOrName,
    );
  }

  async getRoom(id: string): Promise<Room | undefined> {
    await Promise.resolve();
    return this.deps.rooms.get(id);
  }

  /**
   * Every room visible to requesterId: rooms this store holds (secret ones only for members), plus every room another device advertises as hosted that this store has not otherwise recorded. A discovered room is a placeholder-shaped hint built from the advert alone and is never merged into this.deps.rooms: a gossip hint is not membership.
   */
  async listRooms(requesterId: string): Promise<Room[]> {
    await Promise.resolve();
    return generatedCore.planListRooms(
      requesterId,
      [...this.deps.rooms.values()],
      listDiscoveredRooms(this.deps.requireTransport()),
    );
  }

  /**
   * The remote-join path: roomPath names an owner-named room this store has never seen replicated, so joining it means sending a real wire-level room.join request to the room's own owner and persisting whatever grant comes back, rather than mutating already-known local state. Only ever called for this store's own local agent (one bridge is one agent is one device, per the design's own organising fact) -- there is no wire mechanism by which this node could join a room on a different local agent's behalf.
   */
  private async joinRemoteRoom(
    roomPath: string,
    owner: string,
    localName: string,
  ): Promise<Room> {
    const outcome = await this.deps.requireTransport().sendRoomRequest(
      owner,
      {
        verb: generatedCore.ROOM_MEMBER_CAPABILITY,
        params: { verb: "room.join" },
      },
      { kind: "room", path: roomPath },
    );
    const parsed = generatedCore.parseJoinRemoteRoomOutcome(
      roomPath,
      owner,
      localName,
      outcome,
      new Date().toISOString(),
    );

    const { slot } = this.deps.requireIdentity();
    await saveRoomToken(slot, roomPath, parsed.grantedToken);

    this.deps.rooms.set(roomPath, parsed.room);
    this.deps.messages.set(roomPath, []);
    return parsed.room;
  }

  /**
   * Refreshes this store's own local copy of a named room's membership and room-state via a real room.members request (P3.6): the same information room.join's own response carries at admission time, available on demand for a member whose local copy may have drifted (a kick, an invite, a rename since it joined). Sent to the room's own owner, the authoritative source for that room's real state. Named rooms only, matching joinRemoteRoom's own restriction -- a DM's "membership" is already fully known from the path itself (the sorted pair of exactly two participants), and this codebase has no Room-object representation for a DM to refresh into (DM state lives in this.dms, keyed by message history, not this.rooms). Throws if this store holds no room:member token for roomPath -- refreshing membership presupposes already being a member, the same NOT_A_MEMBER contract sendRoomMessageDirected already uses.
   */
  async refreshRoomMembers(roomPath: string): Promise<Room> {
    const start = generatedCore.planRefreshRoomMembersStart(roomPath, true);
    const { slot } = this.deps.requireIdentity();
    const token = loadRoomTokens(slot)[roomPath];
    generatedCore.planRefreshRoomMembersStart(roomPath, token !== undefined);
    if (token === undefined) {
      throw new CommsError(
        `No room:member token for ${roomPath}`,
        "NOT_MEMBER",
      );
    }

    const outcome = await this.deps.requireTransport().sendRoomRequest(
      start.owner,
      {
        verb: generatedCore.ROOM_MEMBER_CAPABILITY,
        params: { verb: "room.members" },
      },
      { kind: "room", path: roomPath },
      token,
    );
    const room = generatedCore.parseRefreshRoomMembersOutcome(
      roomPath,
      start.owner,
      start.localName,
      this.deps.rooms.get(roomPath),
      outcome,
      new Date().toISOString(),
    );
    this.deps.rooms.set(roomPath, room);
    return room;
  }

  /**
   * The requester's own half of section 6's two-round DM consent flow: sends an ungated room.join scoped to dmRoomPath(this, counterpart) directly to the counterpart, records having initiated it so the counterpart's own reciprocal room.join back auto-approves rather than surfacing as a fresh, unsolicited request, and persists whatever grant comes back. Deliberately outside the CommsStore interface, like connection approval, since it is a wire-mesh-specific concern FileStore has no equivalent for. Safe to call again for the same counterpart later (e.g. after an earlier request expired or was rejected) -- it always sends a fresh request rather than checking for an existing token first.
   *
   * dmSendGrant, when given, is a dm:send capability the counterpart's own user principal minted for this device (agent-comms#162, admitAgentForDm) -- attaching it here lets the counterpart's own handleRoomJoin verify durable, pre-existing admission and auto-admit immediately, without holding this request open for a fresh human decision the way an ungated request otherwise would.
   */
  async requestDmAccess(
    counterpart: string,
    dmSendGrant?: CapabilityToken,
  ): Promise<void> {
    const dmPath = generatedCore.planRequestDmAccessStart(
      this.deps.getPeerId(),
      counterpart,
    );
    this.deps.dmRequestsInitiatedByMe.add(dmPath);
    const outcome = await this.deps.requireTransport().sendRoomRequest(
      counterpart,
      {
        verb: generatedCore.ROOM_MEMBER_CAPABILITY,
        params: { verb: "room.join" },
      },
      { kind: "room", path: dmPath },
      dmSendGrant,
    );
    const parsed = generatedCore.parseRequestDmAccessOutcome(
      counterpart,
      outcome,
    );
    const { slot } = this.deps.requireIdentity();
    await saveRoomToken(slot, dmPath, parsed.grantedToken);
  }

  /**
   * Joins a room. For this store's own identity, "already known locally" is not the right gate for skipping real admission: the legacy full-state-sync replicates a room's metadata to every mesh-connected peer the moment it's created, well before that peer has ever been admitted, so a room already present in this.rooms says nothing about whether this store actually holds a valid room:member token for it. The real gate is that token's presence -- absent, this always goes through joinRemoteRoom's real wire-level admission regardless of what this.rooms already knows, so a peer that merely heard about a room never mistakes hearing about it for having joined it. Joining on behalf of a DIFFERENT agentId (this store's own convergence/admin bookkeeping, exercised directly by state-sync-convergence.test.ts) is untouched -- that's a pure local CRDT mutation with no admission concept at all.
   */
  async joinRoom(roomIdOrName: string, agentId: string): Promise<Room> {
    const localRooms = [...this.deps.rooms.values()];
    const discoveredRooms = listDiscoveredRooms(this.deps.requireTransport());
    const roomId = generatedCore.resolveLifecycleRoomId(
      localRooms,
      discoveredRooms,
      roomIdOrName,
    );
    const peerId = this.deps.getPeerId();
    const hasRoomToken =
      agentId === peerId
        ? loadRoomTokens(this.deps.requireIdentity().slot)[roomId] !== undefined
        : false;
    const plan = generatedCore.planJoinRoomStart(
      roomId,
      agentId,
      peerId,
      localRooms,
      discoveredRooms,
      hasRoomToken,
    );
    if (plan.kind === "remote") {
      return this.joinRemoteRoom(plan.roomId, plan.owner, plan.localName);
    }

    const room = this.deps.rooms.get(plan.roomId);
    if (!room) {
      throw new CommsError(`Room ${plan.roomId} not found`, "ROOM_NOT_FOUND");
    }

    this.deps.deliveryEngine.bump(room);
    this.deps.deliveryEngine.recordMemberOp(room, "member", "join", agentId);
    if (plan.recordInvitedLeave) {
      // Consuming an invitation (or re-joining) retires the invited entry.
      this.deps.deliveryEngine.recordMemberOp(
        room,
        "invited",
        "leave",
        agentId,
      );
    }
    this.deps.deliveryEngine.refreshMembership(room);
    this.deps.rooms.set(plan.roomId, room);

    const agent = this.deps.agents.get(agentId);
    if (agent && !agent.subscribedRooms.includes(plan.roomId)) {
      agent.subscribedRooms.push(plan.roomId);
      this.deps.deliveryEngine.bump(agent);
      this.deps.agents.set(agentId, agent);
      // An agent is described to the mesh by its own store, so the record of another agent is not broadcast: its store takes the membership from the room.
      if (agentId === peerId) {
        await this.deps.deliveryEngine.broadcastPatch({
          type: "agent_upsert",
          agent,
        });
      }
    }

    await this.deps.deliveryEngine.broadcastPatch({
      type: "room_upsert",
      room,
    });

    // Send current member list to the joining agent
    const members: { id: string; name: string; status: AgentStatus }[] = [];
    for (const memberId of room.members) {
      const memberAgent = this.deps.agents.get(memberId);
      if (memberAgent) {
        members.push({
          id: memberAgent.id,
          name: memberAgent.name,
          status: memberAgent.status,
        });
      }
    }
    await this.deps.deliveryEngine.deliverToMember(agentId, plan.roomId, {
      type: "room_members",
      room: plan.roomId,
      members,
    });

    // Notify existing members of the join
    await this.deps.deliveryEngine.deliverToRoom(
      plan.roomId,
      {
        type: "member_joined",
        room: plan.roomId,
        agent: agentId,
      },
      agentId,
    );

    return room;
  }

  /**
   * Leaves a room. For this store's own identity leaving a room it does not itself own, the local Room object is only ever this store's own static snapshot from when it joined or was invited (P3.6/P3.8) -- mutating it directly, as the legacy branch below does, would tell nobody but this store itself. The real effect needs a wire round trip to the room's own owner instead, so this always defers to leaveRemoteRoom in that case. Leaving on behalf of a DIFFERENT agentId, or the owner leaving their own room (this store's own authoritative copy), is untouched -- that is the legacy CRDT mutation state-sync-convergence.test.ts exercises directly.
   */
  async leaveRoom(roomIdOrName: string, agentId: string): Promise<void> {
    const plan = generatedCore.planLeaveRoom(
      roomIdOrName,
      agentId,
      this.deps.getPeerId(),
      [...this.deps.rooms.values()],
      listDiscoveredRooms(this.deps.requireTransport()),
    );
    if (plan.kind === "remote") {
      await this.leaveRemoteRoom(plan.roomId, plan.owner);
      return;
    }

    const room = this.deps.rooms.get(plan.roomId);
    if (!room) {
      throw new CommsError(`Room ${plan.roomId} not found`, "ROOM_NOT_FOUND");
    }

    this.deps.deliveryEngine.bump(room);
    this.deps.deliveryEngine.recordMemberOp(room, "member", "leave", agentId);
    this.deps.deliveryEngine.refreshMembership(room);
    this.deps.rooms.set(plan.roomId, room);

    const agent = this.deps.agents.get(agentId);
    if (agent) {
      agent.subscribedRooms = agent.subscribedRooms.filter(
        (id) => id !== plan.roomId,
      );
      this.deps.agents.set(agentId, agent);
      if (plan.broadcastAgentUpsert) {
        await this.deps.deliveryEngine.broadcastPatch({
          type: "agent_upsert",
          agent,
        });
      }
    }

    await this.deps.deliveryEngine.broadcastPatch({
      type: "room_upsert",
      room,
    });
    await this.deps.deliveryEngine.deliverToRoom(plan.roomId, {
      type: "member_left",
      room: plan.roomId,
      agent: agentId,
    });

    if (room.members.length === 0 && plan.isOwner) {
      await this.destroyRoom(plan.roomId, agentId);
    }
  }

  /**
   * The remote-leave path: roomPath names a room this store is a member of but does not own, so leaving for real means telling the owner over a real, wire-authenticated room.leave rather than mutating a local Room record nobody else reads. Also declineInvite's own mechanism (P3.8): the moment a target receives an invite (handleRoomInvite), it already holds a real, persisted room:member token exactly as if it had joined -- declining is simply leaving before ever really participating, and the owner's own receiving side (handleRoomLeave) tells the two cases apart by checking its own membership/invited lists, not by a separate verb. reason rides room.leave's own open extension tail so the owner can still surface a real decline reason without a second wire shape.
   */
  private async leaveRemoteRoom(
    roomPath: string,
    ownerId: string,
    reason?: string,
  ): Promise<void> {
    const { slot } = this.deps.requireIdentity();
    const token = loadRoomTokens(slot)[roomPath];
    const plan = generatedCore.planLeaveRemoteRoom(
      roomPath,
      token !== undefined,
      reason,
    );
    if (token === undefined) {
      throw new CommsError(
        `No room:member token for ${roomPath}`,
        "NOT_MEMBER",
      );
    }
    const params: Record<string, unknown> = {
      verb: "room.leave",
      ...(plan.reason !== undefined ? { reason: plan.reason } : {}),
    };
    const outcome = await this.deps
      .requireTransport()
      .sendRoomRequest(
        ownerId,
        { verb: generatedCore.ROOM_MEMBER_CAPABILITY, params },
        { kind: "room", path: plan.roomPath },
        token,
      );
    if (outcome.result !== "ok") {
      throw new CommsError(
        `Leaving ${plan.roomPath} failed (${outcome.code})`,
        "LEAVE_FAILED",
      );
    }
    await deleteRoomToken(slot, plan.roomPath);
    this.deps.rooms.delete(plan.roomPath);
    this.deps.messages.delete(plan.roomPath);
  }

  /**
   * Invites targetId to roomId, over a real, wire-authenticated room.invite (P3.8): mints a fresh room:member grant for the target, records its own token-id the same way admitRoomJoin does (kickFromRoom can revoke an invited member's own grant exactly as it can a joined one), and pushes the grant to the target directly in the invite request itself -- room.invite is deliberately ungated (the room's own owner needs no capability to invite, per core/room's design), so the target's own verification of the embedded token is what proves this invite is genuine, not anything about the connection it arrived on. Retains the local CRDT invited-list bookkeeping (still this store's own record of who it has invited) but no longer broadcasts it: the target learns of the invite from the real request, not a mesh-wide patch.
   */
  async inviteToRoom(
    roomIdOrName: string,
    targetId: string,
    inviterId: string,
  ): Promise<void> {
    const plan = generatedCore.planInviteToRoom(
      roomIdOrName,
      targetId,
      inviterId,
      [...this.deps.rooms.values()],
      listDiscoveredRooms(this.deps.requireTransport()),
    );
    const room = this.deps.rooms.get(plan.roomId);
    if (!room) {
      throw new CommsError(`Room ${plan.roomId} not found`, "ROOM_NOT_FOUND");
    }

    this.deps.deliveryEngine.bump(room);
    if (plan.recordInvitedJoin) {
      this.deps.deliveryEngine.recordMemberOp(
        room,
        "invited",
        "join",
        targetId,
      );
    }
    this.deps.deliveryEngine.refreshMembership(room);
    this.deps.rooms.set(plan.roomId, room);

    const { identity, clock, slot } = this.deps.requireIdentity();
    const tokenId = randomId();
    const verdict = await generatedCore.mintRoomMemberGrant({
      identity,
      clock,
      tokenId,
      bearerHex: targetId,
      roomPath: plan.roomId,
    });
    if (!verdict.ok) {
      throw new CommsError(
        `Failed to mint an invite grant for ${targetId}`,
        "MINT_FAILED",
      );
    }
    await saveIssuedRoomGrant(slot, plan.roomId, targetId, tokenId);

    const inviter = this.deps.agents.get(inviterId);
    const params = generatedCore.buildRoomInviteParams(
      targetId,
      verdict.token,
      room,
      inviter?.name,
      inviter?.cwd,
    );
    const outcome = await this.deps
      .requireTransport()
      .sendRoomRequest(
        targetId,
        { verb: generatedCore.ROOM_MEMBER_CAPABILITY, params },
        { kind: "room", path: plan.roomId },
      );
    if (outcome.result !== "ok") {
      throw new CommsError(
        `Invite to ${targetId} for ${plan.roomId} failed (${outcome.code})`,
        "INVITE_FAILED",
      );
    }
  }

  /**
   * Declines a pending invite, over the same real room.leave request leaveRemoteRoom already sends for an actual leave (P3.8): the moment this store received the invite (handleRoomInvite), it already holds a real, persisted room:member token, so declining before ever really participating is simply leaving early -- the owner's own receiving side (handleRoomLeave) tells the two cases apart from its own membership/invited lists, not from a separate verb. Uses parseRoomPath rather than any locally cached Room record to find the owner to leave, since handleRoomInvite never constructs one -- there is nothing here to read a room.owner field off in the first place.
   */
  async declineInvite(
    roomId: string,
    agentId: string,
    reason: string,
  ): Promise<void> {
    const owner = generatedCore.planDeclineInvite(
      roomId,
      agentId,
      this.deps.getPeerId(),
    );
    return this.leaveRemoteRoom(roomId, owner, reason);
  }

  /**
   * Revokes memberId's own room:member grant for roomId for real, if this identity ever recorded issuing one: mints a revocation-entry for its token-id, records it in this store's own RevocationView immediately, announces it to every connected peer, and forgets the issued-grant record (a later re-admission mints and records a genuinely fresh one rather than leaving a stale entry alongside it). Silently does nothing when no issued-grant record exists (a grant predating this bookkeeping, or a member who was never actually admitted a token at all) -- shared by kickFromRoom (owner-initiated) and RoomProtocol's own handleRoomLeave (member-initiated, including a decline), which calls this via a deferred closure since RoomProtocol is constructed before RoomLifecycle exists.
   */
  async revokeMemberGrant(roomId: string, memberId: string): Promise<void> {
    const { identity, clock, slot, revocation } = this.deps.requireIdentity();
    const tokenId = loadIssuedRoomGrant(slot, roomId, memberId);
    if (tokenId === undefined) return;
    const entry = await generatedCore.mintRevocationEntry({
      identity,
      tokenId,
      revokedAt: clock.now(),
    });
    await revocation.record(entry, { identity });
    await this.deps.requireTransport().broadcastRevocation([entry]);
    await deleteIssuedRoomGrant(slot, roomId, memberId);
  }

  /**
   * Kicks targetId from roomId. Beyond the legacy CRDT membership removal (retired in P3.8 along with every other non-message broadcastPatch caller), this revokes the member's own room:member grant for real: mints a revocation-entry for the token-id this identity recorded when it admitted them (admitRoomJoin's own saveIssuedRoomGrant), records it in this store's own RevocationView immediately (so this identity's own future verifications see the kick without waiting on its own gossip), and announces it to every connected peer so each one's independent verification of the target's token -- not just this room's owner -- also starts failing as "revoked" from here on. Silently skips the revocation step (kick still happens; only the token-side enforcement doesn't) when no issued-grant record exists for this member, e.g. a grant predating this bookkeeping.
   */
  async kickFromRoom(
    roomIdOrName: string,
    targetId: string,
    kickerId: string,
  ): Promise<void> {
    const roomId = generatedCore.planKickFromRoom(
      roomIdOrName,
      kickerId,
      [...this.deps.rooms.values()],
      listDiscoveredRooms(this.deps.requireTransport()),
    );
    const room = this.deps.rooms.get(roomId);
    if (!room) {
      throw new CommsError(`Room ${roomId} not found`, "ROOM_NOT_FOUND");
    }

    await this.revokeMemberGrant(roomId, targetId);

    this.deps.deliveryEngine.bump(room);
    this.deps.deliveryEngine.recordMemberOp(room, "member", "leave", targetId);
    this.deps.deliveryEngine.recordMemberOp(room, "invited", "leave", targetId);
    this.deps.deliveryEngine.refreshMembership(room);
    this.deps.rooms.set(roomId, room);
    await this.deps.deliveryEngine.broadcastPatch({
      type: "room_upsert",
      room,
    });
  }

  /**
   * Destroys roomId, revoking every member's own room:member grant for real first (P3.8) -- the same revocation machinery kickFromRoom already uses, since destroying a room out from under its members is exactly as much a membership revocation as kicking them individually would be, just for all of them at once. Room-existence notification (agent_upsert/room_delete) stays on the legacy broadcastPatch for now: replacing it needs the same broader informational-events redesign the rest of P3.8 already tracks as separate, larger work, not something this specific fix should improvise alone.
   */
  async destroyRoom(roomIdOrName: string, agentId: string): Promise<void> {
    const plan = generatedCore.planDestroyRoom(
      roomIdOrName,
      agentId,
      [...this.deps.rooms.values()],
      listDiscoveredRooms(this.deps.requireTransport()),
    );

    for (const memberId of plan.memberIds) {
      await this.revokeMemberGrant(plan.roomId, memberId);
      const member = this.deps.agents.get(memberId);
      if (member) {
        member.subscribedRooms = member.subscribedRooms.filter(
          (id) => id !== plan.roomId,
        );
        this.deps.agents.set(memberId, member);
        if (memberId === this.deps.getPeerId()) {
          await this.deps.deliveryEngine.broadcastPatch({
            type: "agent_upsert",
            agent: member,
          });
        }
      }
    }

    this.deps.rooms.delete(plan.roomId);
    this.deps.messages.delete(plan.roomId);
    await this.deps.deliveryEngine.broadcastPatch({
      type: "room_delete",
      roomId: plan.roomId,
    });
  }

  /**
   * Presents a dm:send grant another user issued, so this device's first DM to counterpart is admitted without a decision at the other end. A grant issued to this device is presented as it is. A grant issued to this device's own user principal (admitAgentForDm with a delegation depth) is first sub-delegated to this device by that principal, since the receiver verifies the bearer against the device actually connecting; every device of the user can therefore reuse the same grant.
   *
   * Throws GRANT_NOT_FOR_US when the grant names neither this device nor its user, and GRANT_REJECTED when it names one of them but is unusable (expired, revoked, or badly signed).
   */
  async presentDmGrant(
    counterpart: string,
    grant: CapabilityToken,
  ): Promise<void> {
    const { identity, clock, revocation, userIdentity, accountLedger } =
      this.deps.requireIdentity();
    const forThisDevice = await generatedCore.verifyCapabilityToken(grant, {
      identity,
      clock,
      revocation,
      expectedBearer: identity.deviceId,
    });
    const forThisUser = forThisDevice.ok
      ? undefined
      : await generatedCore.verifyCapabilityToken(grant, {
          identity,
          clock,
          revocation,
          expectedBearer: userIdentity.deviceId,
        });
    const decision = generatedCore.classifyPresentDmGrant(
      forThisDevice.ok,
      forThisDevice.ok ? undefined : forThisDevice.reason,
      forThisUser?.ok === true,
      forThisUser?.ok === false ? forThisUser.reason : undefined,
      forThisUser?.ok === true
        ? generatedCore.deviceIdToHex(forThisUser.rootIssuer)
        : undefined,
      forThisUser?.ok === true ? forThisUser.claims.expires : undefined,
    );
    if (decision.kind === "useDirect") {
      await this.requestDmAccess(counterpart, grant);
      return;
    }
    const delegated = await delegateDmSendToDevice({
      userIdentity,
      accountLedger,
      clock,
      tokenId: randomId(),
      parent: grant,
      deviceId: identity.deviceId,
      remoteUserPrincipalDeviceId: generatedCore.deviceIdFromHex(
        decision.rootIssuerHex,
      ),
      expires: decision.expires,
    });
    if (!delegated.ok) {
      throw new CommsError(
        `Could not delegate the DM grant to this device: ${delegated.reason}`,
        "DELEGATION_FAILED",
      );
    }
    await this.requestDmAccess(counterpart, delegated.token);
  }

  /**
   * Admits bearerId into this user's own DM-communication scope (agent-comms#162): mints a fresh dm:send grant, self-signed by this store's own user principal (userIdentity, distinct from the per-bridge-slot device identity every other room:member grant above is minted against), with no parent: a root-level admission, exactly like mintOwnerRootGrant's own room-owner self-grant. Records the token-id in the account's replicated grant ledger (account-ledger.ts), so revokeAgentDmAccess on this or any other machine holding the account key can later name which one to revoke. Returns the minted token for the caller to get to bearerId out of band (there is no wire-level push here, deliberately: this issue adds the receiver-side check and the admission primitive it checks against, not a new delivery mechanism for the grant itself).
   *
   * delegationsRemaining defaults to 0 -- the original, non-delegable behaviour, unchanged for a bearer that is just a bare device with no principal of its own. Passing a positive value admits bearerId as a user PRINCIPAL rather than a single device (agent-comms#187): the principal itself then holds enough delegation depth to mint further dm:send tokens (bearer = one of its own devices, parent = this grant) via dm-send-delegation.ts's delegateDmSendToDevice, the dm:send counterpart to how #161's device-membership tokens already let a principal admit its own devices. verifyDmSendToken needs no change to accept the result: its chain-walk already resolves rootIssuer through arbitrarily many hops back to this call's own userIdentity, regardless of how many of those hops this grant itself permits.
   */
  async admitAgentForDm(
    bearerId: string,
    delegationsRemaining = 0,
  ): Promise<CapabilityToken> {
    const { userIdentity, accountLedger, clock } = this.deps.requireIdentity();
    const tokenId = randomId();
    const verdict = await generatedCore.mintDmSendGrant({
      identity: userIdentity,
      clock,
      tokenId,
      bearerHex: bearerId,
      delegationsRemaining,
    });
    if (!verdict.ok) {
      throw new CommsError(
        `Failed to mint a dm:send grant for ${bearerId}: ${verdict.reason}`,
        "MINT_FAILED",
      );
    }
    await accountLedger.recordGrant("dm", bearerId, tokenId);
    return verdict.token;
  }

  /**
   * Revokes every dm:send grant for bearerId that the account's replicated ledger holds as outstanding, whichever machine of the account minted it: mints a revocation-entry for each token-id, records it in this store's own RevocationView immediately, announces it to every connected peer, and appends it to the ledger so every machine of the account sees it revoked and a later re-admission starts from nothing outstanding. The same revocation shape revokeMemberGrant gives room:member grants, applied to the user principal's own dm:send grants. Does nothing when the ledger holds no outstanding grant for bearerId. A ledger entry that cannot be read does not stop the revocation (account-ledger.ts): every grant the readable entries record is still revoked, and one recorded only in an unreadable entry is not, which the result says (`unreadable` above zero means the revocation is incomplete).
   */
  async revokeAgentDmAccess(bearerId: string): Promise<LedgerGaps> {
    const { userIdentity, accountLedger, clock, revocation } =
      this.deps.requireIdentity();
    const { grants: outstanding, unreadable } =
      await accountLedger.outstandingGrantsChecked("dm", bearerId);
    for (const { tokenId } of outstanding) {
      const entry = await generatedCore.mintRevocationEntry({
        identity: userIdentity,
        tokenId,
        revokedAt: clock.now(),
      });
      await revocation.record(entry, { identity: userIdentity });
      await this.deps.requireTransport().broadcastRevocation([entry]);
      await accountLedger.recordRevocation("dm", bearerId, tokenId, entry);
    }
    return { unreadable };
  }
}
