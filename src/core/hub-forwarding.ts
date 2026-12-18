/**
 * Local-to-remote hub forwarding route, delegating decision and fallback outcome
 * construction to `generated/core.js`.
 */

import type {
  CapabilityScope,
  CapabilityToken,
  ManageCommand,
} from "wire-mesh-core/generated/protocol";
import type { ManageOutcome } from "wire-mesh-core/domain/mesh-session";
import {
  notConnectedManageOutcome,
  planHubForwarding,
} from "../../generated/core.js";
import type { HubSession } from "./hub-session.js";

/** Routes a room-domain request through the hub when connected, or answers `not_connected`. */
export async function routeRoomRequestViaHub(options: {
  hub: Readonly<Pick<HubSession, "isConnected" | "sendRoomRequest">>;
  memberId: string;
  command: ManageCommand;
  scope: Readonly<CapabilityScope>;
  token?: CapabilityToken | undefined;
}): Promise<ManageOutcome> {
  const { hub, memberId, command, scope, token } = options;
  if (planHubForwarding(hub.isConnected) === "notConnected") {
    return notConnectedManageOutcome();
  }
  return await hub.sendRoomRequest(memberId, command, scope, token);
}
