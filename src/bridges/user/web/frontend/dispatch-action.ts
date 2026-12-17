/**
 * Maps a flat action object (`{action: "send", target, content}`, matching the browser Action union in types.ts) onto a call against the matching named procedure of the worker's tab contract (tab-contract.ts).
 *
 * The worker's own upstream needs no mapping: it posts the flat object to the bridge's `POST /api/action`, whose dispatcher does this same mapping on the server.
 */

import type { ActionResult } from "./client/contract.js";

type RoomType = "public" | "private" | "secret";

/** The thirteen action procedures, as any client of tab-contract.ts has them. */
export interface ActionDispatchClient {
  send: (
    input: Readonly<{ target: string; content: string }>,
  ) => Promise<ActionResult>;
  dm: (
    input: Readonly<{ target: string; content: string }>,
  ) => Promise<ActionResult>;
  joinRoom: (input: Readonly<{ room: string }>) => Promise<ActionResult>;
  leaveRoom: (
    input: Readonly<{ room?: string | undefined }>,
  ) => Promise<ActionResult>;
  createRoom: (
    input: Readonly<{
      name: string;
      type: RoomType;
      description?: string | undefined;
    }>,
  ) => Promise<ActionResult>;
  listRooms: (input: Readonly<Record<string, never>>) => Promise<ActionResult>;
  listAgents: (input: Readonly<Record<string, never>>) => Promise<ActionResult>;
  readRoom: (
    input: Readonly<{ room?: string | undefined }>,
  ) => Promise<ActionResult>;
  destroyRoom: (input: Readonly<{ room: string }>) => Promise<ActionResult>;
  invite: (
    input: Readonly<{ room: string; agent: string }>,
  ) => Promise<ActionResult>;
  declineInvite: (
    input: Readonly<{
      room: string;
      reason: string;
    }>,
  ) => Promise<ActionResult>;
  kick: (
    input: Readonly<{ room: string; agent: string }>,
  ) => Promise<ActionResult>;
  renameAgent: (
    input: Readonly<{
      agent: string;
      name: string;
    }>,
  ) => Promise<ActionResult>;
}

export async function dispatchAction(
  client: Readonly<ActionDispatchClient>,
  action: Readonly<Record<string, unknown>>,
): Promise<ActionResult> {
  const str = (key: string): string => {
    const value = action[key];
    return typeof value === "string" ? value : "";
  };
  const optStr = (key: string): string | undefined => {
    const value = action[key];
    return typeof value === "string" ? value : undefined;
  };
  const roomType = (): "public" | "private" | "secret" => {
    const value = action.type;
    return value === "public" || value === "private" || value === "secret"
      ? value
      : "public";
  };

  switch (action.action) {
    case "send":
      return client.send({ target: str("target"), content: str("content") });
    case "dm":
      return client.dm({ target: str("target"), content: str("content") });
    case "join_room":
      return client.joinRoom({ room: str("room") });
    case "leave_room":
      return client.leaveRoom({ room: optStr("room") });
    case "create_room":
      return client.createRoom({
        name: str("name"),
        type: roomType(),
        description: optStr("description"),
      });
    case "list_rooms":
      return client.listRooms({});
    case "list_agents":
      return client.listAgents({});
    case "read_room":
      return client.readRoom({ room: optStr("room") });
    case "destroy_room":
      return client.destroyRoom({ room: str("room") });
    case "invite":
      return client.invite({ room: str("room"), agent: str("agent") });
    case "decline_invite":
      return client.declineInvite({
        room: str("room"),
        reason: str("reason"),
      });
    case "kick":
      return client.kick({ room: str("room"), agent: str("agent") });
    case "rename_agent":
      return client.renameAgent({ agent: str("agent"), name: str("name") });
    default:
      return {
        content: `Unknown action: ${String(action.action)}`,
        isError: true,
      };
  }
}
