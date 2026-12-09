/**
 * Filesystem layout for agent comms (`~/.agents/comms`), delegated to Rust/Wasm (`#499`).
 */

import * as generatedCore from "../../generated/core.js";
import type { HostAdapter } from "../../generated/core.js";
import type {
  CommsStore,
  SendRoomMessageOptions,
  SentDm,
  SentRoomMessage,
} from "./comms-store.js";
import { nodeHost } from "./node-host.js";
import type {
  AgentIdentity,
  DeliveryEvent,
  Room,
  RoomMessage,
  RoomType,
  StreamingBehavior,
  Visibility,
} from "./types.js";

const CommsErrorClass = generatedCore.CommsError;
export type CommsError = generatedCore.CommsError;
export { CommsErrorClass as CommsError };
export const requireAgentName = generatedCore.requireAgentName;
export const requireDisplayName = generatedCore.requireDisplayName;

export interface FileStoreOptions {
  root?: string | undefined;
  host?: HostAdapter | undefined;
}

export class FileStore implements CommsStore {
  private readonly inner: generatedCore.FileStore;
  readonly root: string;

  constructor(rootOrOptions?: string | Readonly<FileStoreOptions>) {
    const root =
      typeof rootOrOptions === "string" ? rootOrOptions : rootOrOptions?.root;
    const host =
      typeof rootOrOptions === "string"
        ? nodeHost
        : (rootOrOptions?.host ?? nodeHost);
    this.inner = new generatedCore.FileStore(root, host);
    this.root = this.inner.root;
  }

  agentPath(id: string): string {
    return this.inner.agentPath(id);
  }

  roomPath(id: string): string {
    return this.inner.roomPath(id);
  }

  roomMessagesDir(id: string): string {
    return this.inner.roomMessagesDir(id);
  }

  dmDir(a: string, b: string): string {
    return this.inner.dmDir(a, b);
  }

  deliveryDir(id: string): string {
    return this.inner.deliveryDir(id);
  }

  identityPath(harness: string, cwd: string): string {
    return this.inner.identityPath(harness, cwd);
  }

  async readIdentity(
    harness: string,
    cwd: string,
  ): Promise<{ id: string } | undefined> {
    return await this.inner.readIdentity(harness, cwd);
  }

  async writeIdentity(harness: string, cwd: string, id: string): Promise<void> {
    await this.inner.writeIdentity(harness, cwd, id);
  }

  async registerAgent(opts: {
    name: string;
    harness: string;
    cwd: string;
    pid: number;
    visibility: Visibility;
    tags: string[];
  }): Promise<AgentIdentity> {
    return await this.inner.registerAgent(opts);
  }

  async getAgent(id: string): Promise<AgentIdentity | undefined> {
    return await this.inner.getAgent(id);
  }

  async updateAgent(
    id: string,
    patch: Partial<
      Pick<AgentIdentity, "name" | "visibility" | "status" | "tags" | "pid">
    >,
  ): Promise<AgentIdentity> {
    return await this.inner.updateAgent(id, patch);
  }

  async listAgents(requesterId: string): Promise<AgentIdentity[]> {
    return await this.inner.listAgents(requesterId);
  }

  async setAgentOffline(id: string): Promise<void> {
    await this.inner.setAgentOffline(id);
  }

  async createRoom(
    opts: Readonly<{
      name: string;
      type: RoomType;
      owner: string;
      description: string;
    }>,
  ): Promise<Room> {
    return await this.inner.createRoom(opts);
  }

  async getRoom(id: string): Promise<Room | undefined> {
    return await this.inner.getRoom(id);
  }

  async listRooms(requesterId: string): Promise<Room[]> {
    return await this.inner.listRooms(requesterId);
  }

  async joinRoom(roomId: string, agentId: string): Promise<Room> {
    return await this.inner.joinRoom(roomId, agentId);
  }

  async leaveRoom(roomId: string, agentId: string): Promise<void> {
    await this.inner.leaveRoom(roomId, agentId);
  }

  async inviteToRoom(
    roomId: string,
    targetId: string,
    inviterId: string,
  ): Promise<void> {
    await this.inner.inviteToRoom(roomId, targetId, inviterId);
  }

  async declineInvite(
    roomId: string,
    agentId: string,
    reason: string,
  ): Promise<void> {
    await this.inner.declineInvite(roomId, agentId, reason);
  }

  async kickFromRoom(
    roomId: string,
    targetId: string,
    kickerId: string,
  ): Promise<void> {
    await this.inner.kickFromRoom(roomId, targetId, kickerId);
  }

  async destroyRoom(roomId: string, agentId: string): Promise<void> {
    await this.inner.destroyRoom(roomId, agentId);
  }

  async sendRoomMessage(
    roomId: string,
    from: string,
    content: string,
    options?: SendRoomMessageOptions,
  ): Promise<SentRoomMessage> {
    return await this.inner.sendRoomMessage(roomId, from, content, options);
  }

  async readRoomMessages(
    roomId: string,
    since?: string,
  ): Promise<RoomMessage[]> {
    return await this.inner.readRoomMessages(roomId, since);
  }

  async sendDm(
    from: string,
    to: string,
    content: string,
    streamingBehavior?: StreamingBehavior,
  ): Promise<SentDm> {
    return await this.inner.sendDm(from, to, content, streamingBehavior);
  }

  async deliver(agentId: string, event: DeliveryEvent): Promise<void> {
    await this.inner.deliver(agentId, event);
  }

  async drainDelivery(agentId: string): Promise<DeliveryEvent[]> {
    return await this.inner.drainDelivery(agentId);
  }

  async init(): Promise<void> {
    await this.inner.init();
  }
}
