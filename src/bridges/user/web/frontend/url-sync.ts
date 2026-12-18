/**
 * URL query parameter sync — deep-linking for rooms, DMs, and project rooms,
 * delegating pure query parsing, resolution, and URL formatting to
 * `generated/core.js` while keeping `history.replaceState` DOM side effects.
 */

import {
  parseDeepLink as wasmParseDeepLink,
  resolveParsedDeepLink as wasmResolveParsedDeepLink,
  syncUrl as wasmSyncUrl,
} from "../../../../../generated/core.js";
import type { Room } from "./types.js";

export interface NavTarget {
  kind: "room";
  roomId: string;
}

export interface NavTargetDm {
  kind: "dm";
  agentId: string;
}

export interface NavTargetCwd {
  kind: "cwd";
  path: string;
}

export type DeepLink = NavTarget | NavTargetDm | NavTargetCwd;

export interface ResolvedNav {
  kind: "room" | "dm";
  targetId: string;
}

/** Parse query parameters into a deep link target. */
export function parseDeepLink(search: string): DeepLink | undefined {
  return wasmParseDeepLink(search);
}

function searchForDeepLink(link: DeepLink): string {
  const params = new URLSearchParams();
  switch (link.kind) {
    case "room":
      params.set("room", link.roomId);
      break;
    case "dm":
      params.set("dm", link.agentId);
      break;
    case "cwd":
      params.set("cwd", link.path);
      break;
    default:
      return link satisfies never;
  }
  return `?${params.toString()}`;
}

/** Resolve a deep link against the current rooms list. */
export function resolveDeepLink(
  link: DeepLink,
  rooms: readonly Room[],
): ResolvedNav | undefined {
  return wasmResolveParsedDeepLink(searchForDeepLink(link), rooms);
}

/** Keep the address bar reflecting the current view via history.replaceState. */
export function syncUrl(
  params: Readonly<{
    currentRoom: string | undefined;
    dmTarget: string | undefined;
  }>,
): void {
  const url = new URL(location.href);
  const encoded = wasmSyncUrl({
    currentRoom: params.currentRoom ?? null,
    dmTarget: params.dmTarget ?? null,
  });
  const qIndex = encoded.indexOf("?");
  const query = qIndex === -1 ? "" : encoded.slice(qIndex);
  const next = url.pathname + query + url.hash;
  history.replaceState(null, "", next);
}
