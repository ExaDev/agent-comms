/**
 * Plain action functions and dispatcher -- one per browser-facing action, shared by `POST /api/action` and tests.
 *
 * Each function treats empty strings the same as missing values to keep validation consistent across every dashboard action.
 */

import type { ChatController } from "../controller.js";
import type { ActionResult } from "./contract.js";

export async function sendAction(
  controller: ChatController,
  input: Readonly<{ target: string; content: string }>,
): Promise<ActionResult> {
  if (input.target === "" || input.content === "") {
    return { content: "Missing target or content", isError: true };
  }
  return controller.send(input.target, input.content);
}

export async function dmAction(
  controller: ChatController,
  input: Readonly<{ target: string; content: string }>,
): Promise<ActionResult> {
  if (input.target === "" || input.content === "") {
    return { content: "Missing target or content", isError: true };
  }
  return controller.dm(input.target, input.content);
}

export async function joinRoomAction(
  controller: ChatController,
  input: Readonly<{ room: string }>,
): Promise<ActionResult> {
  if (input.room === "") return { content: "Missing room", isError: true };
  const result = await controller.switchRoom(input.room);
  if (!result.isError) {
    const msgs = await controller.readRoom();
    return { content: `${result.content}\n${msgs.content}`, isError: false };
  }
  return result;
}

export async function leaveRoomAction(
  controller: ChatController,
  input: Readonly<{ room?: string | undefined }>,
): Promise<ActionResult> {
  return controller.leaveRoom(input.room);
}

export async function createRoomAction(
  controller: ChatController,
  input: Readonly<{
    name: string;
    type: "public" | "private" | "secret";
    description?: string | undefined;
  }>,
): Promise<ActionResult> {
  if (input.name === "") return { content: "Missing name", isError: true };
  return controller.createRoom(input.name, {
    type: input.type,
    description: input.description ?? "",
  });
}

export async function listRoomsAction(
  controller: ChatController,
): Promise<ActionResult> {
  return controller.listRooms();
}

export async function listAgentsAction(
  controller: ChatController,
): Promise<ActionResult> {
  return controller.listAgents();
}

export async function readRoomAction(
  controller: ChatController,
  input: Readonly<{ room?: string | undefined }>,
): Promise<ActionResult> {
  return controller.readRoom({ roomId: input.room });
}

export async function destroyRoomAction(
  controller: ChatController,
  input: Readonly<{ room: string }>,
): Promise<ActionResult> {
  if (input.room === "") return { content: "Missing room", isError: true };
  return controller.destroyRoom(input.room);
}

export async function inviteAction(
  controller: ChatController,
  input: Readonly<{ room: string; agent: string }>,
): Promise<ActionResult> {
  if (input.room === "" || input.agent === "") {
    return { content: "Missing room or agent", isError: true };
  }
  return controller.invite(input.room, input.agent);
}

export async function declineInviteAction(
  controller: ChatController,
  input: Readonly<{ room: string; reason: string }>,
): Promise<ActionResult> {
  if (input.room === "" || input.reason === "") {
    return { content: "Missing room or reason", isError: true };
  }
  return controller.declineInvite(input.room, input.reason);
}

export async function kickAction(
  controller: ChatController,
  input: Readonly<{ room: string; agent: string }>,
): Promise<ActionResult> {
  if (input.room === "" || input.agent === "") {
    return { content: "Missing room or agent", isError: true };
  }
  return controller.kick(input.room, input.agent);
}

export async function renameAgentAction(
  controller: ChatController,
  input: Readonly<{ agent: string; name: string }>,
): Promise<ActionResult> {
  if (input.agent === "" || input.name === "") {
    return { content: "Missing agent or name", isError: true };
  }
  return controller.renameAgent(input.agent, input.name);
}

function getString(
  params: Readonly<Record<string, unknown>>,
  key: string,
): string | undefined {
  const value = params[key];
  return typeof value === "string" ? value : undefined;
}

function getRoomType(
  params: Readonly<Record<string, unknown>>,
  key: string,
): "public" | "private" | "secret" | undefined {
  const value = params[key];
  if (value === "public" || value === "private" || value === "secret") {
    return value;
  }
  return undefined;
}

export async function executeAction(
  controller: ChatController,
  params: Readonly<Record<string, unknown>>,
): Promise<ActionResult> {
  const action = params.action;

  switch (action) {
    case "send":
      return sendAction(controller, {
        target: getString(params, "target") ?? "",
        content: getString(params, "content") ?? "",
      });
    case "dm":
      return dmAction(controller, {
        target: getString(params, "target") ?? "",
        content: getString(params, "content") ?? "",
      });
    case "join_room":
      return joinRoomAction(controller, {
        room: getString(params, "room") ?? "",
      });
    case "leave_room":
      return leaveRoomAction(controller, { room: getString(params, "room") });
    case "create_room":
      return createRoomAction(controller, {
        name: getString(params, "name") ?? "",
        type: getRoomType(params, "type") ?? "public",
        description: getString(params, "description"),
      });
    case "list_rooms":
      return listRoomsAction(controller);
    case "list_agents":
      return listAgentsAction(controller);
    case "read_room":
      return readRoomAction(controller, { room: getString(params, "room") });
    case "destroy_room":
      return destroyRoomAction(controller, {
        room: getString(params, "room") ?? "",
      });
    case "invite":
      return inviteAction(controller, {
        room: getString(params, "room") ?? "",
        agent: getString(params, "agent") ?? "",
      });
    case "decline_invite":
      return declineInviteAction(controller, {
        room: getString(params, "room") ?? "",
        reason: getString(params, "reason") ?? "",
      });
    case "kick":
      return kickAction(controller, {
        room: getString(params, "room") ?? "",
        agent: getString(params, "agent") ?? "",
      });
    case "rename_agent":
      return renameAgentAction(controller, {
        agent: getString(params, "agent") ?? "",
        name: getString(params, "name") ?? "",
      });
    default:
      return { content: `Unknown action: ${String(action)}`, isError: true };
  }
}
