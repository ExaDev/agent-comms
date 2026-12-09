/**
 * The lan_web_uis action's handler, split out of tool.ts to keep that file under the repo's max-lines cap.
 */

import { formatLanWebUisAction } from "../../generated/core.js";
import type { CommsResult, MeshOnlyFeatures } from "./tool.js";
import type { Namer } from "./naming.js";
import type { LanWebUiEntry } from "./lan-web-uis.js";

/** Lists the LAN web UIs heard as web beacons (agent-comms#353): each as its ready-to-open URL beside the full peer id and its names, since the entry a user acts on is the peer id. */
export function lanWebUisAction(
  store: Readonly<MeshOnlyFeatures>,
  namer: Namer,
): CommsResult {
  if (!store.lanWebUis) return formatLanWebUisAction(undefined);
  const pairs: readonly (readonly [Readonly<LanWebUiEntry>, string])[] =
    store.lanWebUis
      .list()
      .map((entry) => [entry, namer(entry.peerId, { besideFullId: true })]);
  return formatLanWebUisAction(pairs);
}
