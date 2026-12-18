/**
 * RoomMessaging — the sending side of room messages and DMs: sendRoomMessage/sendDm fan out one directed, wire-authenticated room.send per member via RoomProtocol's own retry-queueing sendRoomRequestToMember (P3.5), and readRoomMessages reads back a room's local history. Split out of mesh-store.ts to reduce it under the repo's max-lines cap.
 */

import * as generatedCore from "../../generated/core.js";
import { loadRoomTokens } from "./identity-store.js";
import { randomId } from "./random-id.js";
import { recordRoomSendNotice } from "./room-notice-log.js";
import { CommsError } from "./store.js";
import type { MeshStoreIdentity } from "./mesh-store-shared.js";
import type { RoomProtocol } from "./room-protocol.js";
import type { CapabilityToken } from "wire-mesh-core/generated/protocol";
import type {
  AgentIdentity,
  DmMessage,
  Room,
  RoomMessage,
  StreamingBehavior,
} from "./types.js";
import type {
  MemberDelivery,
  SentDm,
  SentRoomMessage,
  SendRoomMessageOptions,
} from "./comms-store.js";

/** The state and collaborators RoomMessaging needs from MeshStore. rooms/messages/dms are direct references into MeshStore's own fields; roomProtocol is the already-constructed instance (construction order: ... -\> roomProtocol -\> roomMessaging -\> ...), narrowed to what sending a message or DM ever needs; resolveAgent is AgentRegistry's own getAgent (deferred the same lazy-closure way DeliveryEngine's sendRoomRequestToMember closure is, since AgentRegistry doesn't exist yet at RoomMessaging's own construction point) rather than a bare `agents.get` lookup, so sendDm's own existence check also resolves a gossip-discovered agent (a remote, hub-learned one included, agent-comms#155) that will never appear in the agents map directly. */
export interface RoomMessagingDeps {
  rooms: Map<string, Room>;
  messages: Map<string, RoomMessage[]>;
  dms: Map<string, DmMessage[]>;
  requireIdentity: () => MeshStoreIdentity;
  roomProtocol: Pick<RoomProtocol, "sendRoomRequestToMember">;
  /** Runs the requester half of the DM consent flow against a counterpart device (RoomLifecycle.requestDmAccess), persisting the room:member token it is granted. Resolves once the counterpart admits this device, rejects if it refuses or never answers. */
  requestDmAccess: (counterpart: string) => Promise<void>;
  /** Resolves a room id or plain room name to a real room id (RoomLifecycle.resolveRoomId), against rooms this store holds and rooms other devices advertise as hosted, so a name means the same room here as it does to join_room. Throws AMBIGUOUS_ROOM_NAME when the name is shared by more than one room. */
  resolveRoomId: (roomIdOrName: string) => string;
  resolveAgent: (id: string) => Promise<AgentIdentity | undefined>;
}

export class RoomMessaging {
  constructor(private readonly deps: RoomMessagingDeps) {}

  /**
   * Sends a room message via a real, wire-authenticated room.send fan-out (P3.5): one directed request per member, each carrying this sender's own persisted room:member token, rather than the legacy broadcastPatch's full-state replication. A member unreachable right now is queued for retry (see sendRoomRequestToMember/flushPendingRoomRequests) instead of blocking or failing the whole send -- delivery to any one recipient is independent of every other.
   *
   * durable, when true, additionally records this same message as a room-notice in the sender's own oplog via recordRoomSendNotice (P5, agent-comms#50) -- deliberately opt-in per call, not automatic: matching this codebase's own design principle that delivery and durable catch-up are the same artifact only when a caller actually opts a message into it. A caller that wants an offline member to be able to catch up on this specific message later passes true; every other send stays exactly as before.
   *
   * Returns the message alongside one delivery state per remote member, so the caller can tell who actually received it from who it is merely queued for. A member that refuses the message outright raises: a refusal is the member's settled answer, not a state to report as pending, and a fan-out whose members cannot all be reported honestly is not a successful send.
   */
  async sendRoomMessage(
    roomIdOrName: string,
    from: string,
    content: string,
    options?: SendRoomMessageOptions,
  ): Promise<SentRoomMessage> {
    const { replyTo, streamingBehavior, durable } = options ?? {};
    const roomId = this.deps.resolveRoomId(roomIdOrName);
    const room = this.deps.rooms.get(roomId);
    const isMember = room?.members.includes(from) ?? false;
    const identityBundle =
      room !== undefined && isMember ? this.deps.requireIdentity() : undefined;
    const token =
      identityBundle !== undefined
        ? loadRoomTokens(identityBundle.slot)[roomId]
        : undefined;

    const messageId = randomId();
    const plan = generatedCore.planSendRoomMessage(
      roomId,
      room !== undefined,
      isMember,
      token !== undefined,
      from,
      content,
      messageId,
      new Date().toISOString(),
      replyTo,
      streamingBehavior,
      room?.members ?? [],
    );
    if (identityBundle === undefined || token === undefined) {
      throw new CommsError(`No room:member token for ${roomId}`, "NOT_MEMBER");
    }

    const { clock, identity, dataStorage } = identityBundle;
    if (durable === true) {
      await recordRoomSendNotice(
        { identity, clock, storage: dataStorage },
        {
          room: roomId,
          token,
          contentType: "text/plain",
          content: new TextEncoder().encode(content),
        },
      );
    }

    const arr = this.deps.messages.get(roomId) ?? [];
    arr.push(plan.message);
    this.deps.messages.set(roomId, arr);

    const params = generatedCore.buildRoomSendParams(
      messageId,
      clock.now(),
      content,
      plan.replyToBytes,
      streamingBehavior,
    );

    const deliveries: MemberDelivery[] = [];
    for (const memberId of plan.recipients) {
      const outcome = await this.deps.roomProtocol.sendRoomRequestToMember(
        memberId,
        roomId,
        token,
        params,
      );
      // A refusal is reported as this member's own delivery state rather than raised, unlike sendDm's single recipient: delivery to any one member is independent of every other, so one member's refusal must neither stop the message reaching the rest nor discard what became of them.
      deliveries.push(
        generatedCore.memberDeliveryFromOutcome(memberId, outcome),
      );
    }

    return { message: plan.message, deliveries };
  }

  async readRoomMessages(
    roomIdOrName: string,
    since?: string,
  ): Promise<RoomMessage[]> {
    await Promise.resolve();
    const roomId = this.deps.resolveRoomId(roomIdOrName);
    const arr = this.deps.messages.get(roomId) ?? [];
    return generatedCore.filterRoomMessages(arr, since);
  }

  /**
   * Sends a DM via the same wire-authenticated room.send fan-out sendRoomMessage uses (P3.5): a DM is just a dm-shaped room path with exactly one other member, so it rides the identical mechanism rather than a separate one. Self-DM is the one exception -- a purely local scratchpad note that never leaves the process, so it needs no token and no wire round trip at all, and is delivered the moment it is recorded.
   *
   * Returns the message alongside what actually became of it, so a caller can never mistake a message merely held for retry for one the recipient received. A recipient that refuses the message raises SEND_REFUSED naming its own reason: a DM has exactly one recipient, so its refusal is the whole send failing, and no retry will change it.
   */
  async sendDm(
    from: string,
    to: string,
    content: string,
    streamingBehavior?: StreamingBehavior,
  ): Promise<SentDm> {
    const recipient =
      to !== from ? await this.deps.resolveAgent(to) : undefined;
    const route = generatedCore.planSendDmRecipient(
      from,
      to,
      recipient !== undefined,
      recipient?.visibility,
    );

    // A cross-device DM needs a room:member token for the pair's dm path. The first message to a counterpart has none yet, so obtain one via the consent flow before anything is recorded or sent: a refused or unanswered request must leave no trace of a message that never went out.
    const token =
      route.kind === "selfDm"
        ? undefined
        : await this.dmRoomMemberToken(route.key, to);

    const messageId = randomId();
    const message = generatedCore.buildDmMessage(
      from,
      to,
      content,
      messageId,
      new Date().toISOString(),
      streamingBehavior,
    );

    // Self-DM is a purely local scratchpad note -- it never leaves the process, so it needs no room-path and dmRoomPath's own a===b refusal (a path naming the same device twice is not a valid DM path at all) correctly does not apply.
    const arr = this.deps.dms.get(route.key) ?? [];
    arr.push(message);
    this.deps.dms.set(route.key, arr);

    // A self-DM never leaves the process, so it is already exactly as delivered as it will ever be by the time it is recorded above.
    if (token === undefined) {
      return { message, delivery: { status: "delivered" } };
    }

    const { clock } = this.deps.requireIdentity();
    const params = generatedCore.buildRoomSendParams(
      messageId,
      clock.now(),
      content,
      undefined,
      streamingBehavior,
    );
    const outcome = await this.deps.roomProtocol.sendRoomRequestToMember(
      to,
      route.key,
      token,
      params,
    );
    return {
      message,
      delivery: generatedCore.finishSendDmOutcome(to, outcome),
    };
  }

  /** The room:member token this device holds for its DM path with `to`, requesting DM access from `to` first when none is persisted yet. Throws NOT_MEMBER if the request resolves without a token having been persisted, since no send can be authenticated without one. */
  private async dmRoomMemberToken(
    key: string,
    to: string,
  ): Promise<CapabilityToken> {
    const { slot } = this.deps.requireIdentity();
    const existing = loadRoomTokens(slot)[key];
    if (existing !== undefined) return existing;

    await this.deps.requestDmAccess(to);
    const granted = loadRoomTokens(slot)[key];
    if (granted === undefined) {
      throw new CommsError(`No room:member token for ${key}`, "NOT_MEMBER");
    }
    return granted;
  }
}
