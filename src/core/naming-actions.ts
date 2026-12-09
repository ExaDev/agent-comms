/**
 * CommsTool's naming actions (agent-comms#345): setting, clearing and listing the viewer's petnames, naming this machine and naming this account. Split out of tool.ts to keep that file under the repo's max-lines cap, as gateway-trust-actions.ts is.
 */

import {
  formatMachineName,
  formatPetnameClear,
  formatPetnameList,
  formatPetnameSet,
  formatPrincipalName,
  namingUnavailable,
} from "../../generated/core.js";
import type { CommsAction } from "./types.js";
import type { CommsResult } from "./tool.js";
import type { Namer, Naming } from "./naming.js";

/** Labels action.device with the viewer's own petname. */
export function petnameSet(
  naming: Naming | undefined,
  action: CommsAction & { action: "petname_set" },
): CommsResult {
  if (naming === undefined) return namingUnavailable();
  const label = naming.setPetname(action.device, action.name);
  return formatPetnameSet(action.device, label);
}

/** Removes the viewer's petname for action.device. */
export function petnameClear(
  naming: Naming | undefined,
  action: CommsAction & { action: "petname_clear" },
): CommsResult {
  if (naming === undefined) return namingUnavailable();
  return formatPetnameClear(action.device, naming.clearPetname(action.device));
}

/** Every petname the viewer has set, each with its full id and the display name it now produces. */
export function petnameList(
  naming: Naming | undefined,
  namer: Namer,
): CommsResult {
  if (naming === undefined) return namingUnavailable();
  const entries: [string, string][] = [...naming.listPetnames().keys()].map(
    (id) => [id, namer(id, { besideFullId: true })],
  );
  return formatPetnameList(entries);
}

/** Names this machine, or clears its name when action.name is omitted. */
export async function machineName(
  naming: Naming | undefined,
  action: CommsAction & { action: "machine_name" },
): Promise<CommsResult> {
  if (naming === undefined) return namingUnavailable();
  const name = await naming.setMachineName(action.name);
  return formatMachineName(name);
}

/** Names this account (the user principal every one of its machines shares), or clears its name when action.name is omitted. */
export async function principalName(
  naming: Naming | undefined,
  action: CommsAction & { action: "principal_name" },
): Promise<CommsResult> {
  if (naming === undefined) return namingUnavailable();
  const name = await naming.setPrincipalName(action.name);
  return formatPrincipalName(name);
}
