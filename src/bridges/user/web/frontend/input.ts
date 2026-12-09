/**
 * Input handler — parse slash commands and plain messages, delegated to the
 * Rust/Wasm core module (`generated/`).
 */

import {
  parseInput as wasmParseInput,
  routeActionOnly as wasmRouteActionOnly,
} from "../../../../../generated/core.js";
import type { Action } from "./types.js";

export interface LocalResult {
  type: "help" | "unknown" | "error";
  text: string;
}

export type InputResult =
  | { kind: "action"; action: Action }
  | { kind: "local"; result: LocalResult }
  | { kind: "ignored" };

export type LocalRoute =
  { kind: "join_room"; room: string } | { kind: "leave_room" };

/** Classify an InputResult to determine if it needs local navigation handling. */
export function routeAction(result: InputResult): LocalRoute | null {
  if (result.kind !== "action") return null;
  return wasmRouteActionOnly(result.action);
}

/** Parse slash commands or plain chat text into an InputResult. */
export function parseInput(
  text: string,
  currentRoom: string | undefined,
  dmTarget?: string,
): InputResult {
  return wasmParseInput(text, currentRoom, dmTarget);
}
