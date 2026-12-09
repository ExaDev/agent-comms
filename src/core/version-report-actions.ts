/**
 * CommsTool's version-reporting formatting and query_version action handler
 * (agent-comms#198), delegating listed-agent formatting and query-version
 * outcomes to the Rust/Wasm core module (`generated/`).
 */
import {
  formatListedAgentVersions as wasmFormatListedAgentVersions,
  handleQueryVersionOutcome,
} from "../../generated/core.js";
import type { CommsAction } from "./types.js";
import type { CommsResult, MeshOnlyFeatures } from "./tool.js";
import { getOwnPackageVersion } from "./package-version.js";
import { getWireMeshCoreVersion } from "./wire-mesh-core-version.js";

/** The slice of MeshOnlyFeatures the functions below actually need. */
export type VersionReportStore = Pick<
  MeshOnlyFeatures,
  | "queryVersion"
  | "getPeerAgentCommsVersion"
  | "getPeerWireMeshCoreVersion"
  | "getPeerCcPeerVersion"
>;

/** Answers query_version by asking the target device for its live wire-mesh-core version. */
export async function handleQueryVersion(
  store: Readonly<VersionReportStore>,
  action: CommsAction & { action: "query_version" },
): Promise<CommsResult> {
  if (!store.queryVersion) {
    return handleQueryVersionOutcome(
      false,
      undefined,
      undefined,
      action.device,
    );
  }
  const result = await store.queryVersion(action.device);
  return "error" in result
    ? handleQueryVersionOutcome(true, undefined, result.error, action.device)
    : handleQueryVersionOutcome(true, result.version, undefined, action.device);
}

/** This process's own wire-mesh-core version line, plus a cc-peer line when present. */
export function formatSelfVersionLines(
  getCcPeerVersion: (() => string | undefined) | undefined,
): string[] {
  const lines = [`Wire-mesh-core: ${getWireMeshCoreVersion()}`];
  const ccPeerVersion = getCcPeerVersion?.();
  if (ccPeerVersion !== undefined) lines.push(`Cc-peer: ${ccPeerVersion}`);
  return lines;
}

/** Trailing ", wireMeshCore=..., ccPeer=..." fragment for update's summary line. */
export function formatSelfVersionSuffix(
  getCcPeerVersion: (() => string | undefined) | undefined,
): string {
  const ccPeerVersion = getCcPeerVersion?.();
  const ccPeerSuffix =
    ccPeerVersion !== undefined ? `, ccPeer=${ccPeerVersion}` : "";
  return `, wireMeshCore=${getWireMeshCoreVersion()}${ccPeerSuffix}`;
}

/** One listed agent's "agent-comms X, wire-mesh-core Y[, cc-peer Z]" summary. */
export function formatListedAgentVersions(
  store: Readonly<VersionReportStore>,
  deviceId: string,
  isSelf: boolean,
  getCcPeerVersion: (() => string | undefined) | undefined,
): string {
  const agentComms = isSelf
    ? getOwnPackageVersion()
    : store.getPeerAgentCommsVersion?.(deviceId);
  const wireMeshCore = isSelf
    ? getWireMeshCoreVersion()
    : store.getPeerWireMeshCoreVersion?.(deviceId);
  const ccPeer = isSelf
    ? getCcPeerVersion?.()
    : store.getPeerCcPeerVersion?.(deviceId);
  return wasmFormatListedAgentVersions({ agentComms, wireMeshCore, ccPeer });
}
