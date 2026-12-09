/**
 * Tool action handlers for explicit DM capability-token management (`dm_admit`, `dm_use_grant`, `dm_revoke`), delegated to the sans-IO Rust core (`#510`).
 */

import * as generatedCore from "../../generated/core.js";
import type { CommsResult, MeshOnlyFeatures } from "./tool.js";
import type { CommsAction } from "./types.js";

/**
 * Admits another agent to send direct messages by minting and returning an offline DM grant token.
 */
export async function dmAdmit(
  store: Readonly<Pick<MeshOnlyFeatures, "admitAgentForDm">>,
  action: Readonly<CommsAction & { action: "dm_admit" }>,
  receiverId: string,
): Promise<CommsResult> {
  if (!store.admitAgentForDm) return generatedCore.dmGrantsUnavailable();
  const principal = action.principal === true;
  const grant = await store.admitAgentForDm(
    action.target,
    generatedCore.dmAdmitDelegationDepth(principal),
  );
  return generatedCore.formatDmAdmitResult(
    action.target,
    principal,
    receiverId,
    grant,
  );
}

/**
 * Accepts and stores an out-of-band DM grant token issued for a target agent.
 */
export async function dmUseGrant(
  store: Readonly<Pick<MeshOnlyFeatures, "presentDmGrant">>,
  action: Readonly<CommsAction & { action: "dm_use_grant" }>,
): Promise<CommsResult> {
  if (!store.presentDmGrant) return generatedCore.dmGrantsUnavailable();
  const grant = generatedCore.parseDmUseGrant(action.grant);
  await store.presentDmGrant(action.target, grant);
  return generatedCore.formatDmUseGrantResult(action.target);
}

/**
 * Revokes all readable outstanding DM grants for a target agent and warns if unreadable ledger entries remain.
 */
export async function dmRevoke(
  store: Readonly<Pick<MeshOnlyFeatures, "revokeAgentDmAccess">>,
  action: Readonly<CommsAction & { action: "dm_revoke" }>,
): Promise<CommsResult> {
  if (!store.revokeAgentDmAccess) return generatedCore.dmGrantsUnavailable();
  const { unreadable } = await store.revokeAgentDmAccess(action.target);
  return generatedCore.formatDmRevokeResult(action.target, unreadable);
}
