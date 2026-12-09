/**
 * Plain JSON Schema for the Pi extension's `agent_comms` tool, derived directly from `MCP_TOOL_PARAMS` so the Pi front always exposes the full core action set and needs no `typebox` or `@earendil-works/pi-ai` import.
 */

import { z } from "zod";
import { MCP_TOOL_PARAMS } from "../../core/index.js";

/** Returns the JSON Schema object passed to `pi.registerTool({ parameters })`. */
export function piToolParameters(): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(z.toJSONSchema(MCP_TOOL_PARAMS)).filter(
      ([key]) => key !== "$schema",
    ),
  );
}
