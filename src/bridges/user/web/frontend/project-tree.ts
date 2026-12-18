/**
 * Project tree — builds a nested directory tree from agent working directories
 * and project rooms, delegated to the Rust/Wasm core module (`generated/`).
 */

import { buildProjectTree as wasmBuildProjectTree } from "../../../../../generated/core.js";
import type { Agent, ProjectTree, Room } from "./types.js";

export function buildProjectTree(
  agents: readonly Agent[],
  rooms: readonly Room[],
): ProjectTree {
  return wasmBuildProjectTree(agents, rooms);
}
