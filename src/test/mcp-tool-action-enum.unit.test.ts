import { describe, it, expect } from "vitest";
import { MCP_TOOL_PARAMS } from "../core/bridge.js";
import { CommsActionSchema } from "../core/types.js";

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The `action` discriminator of every arm CommsTool handles. */
const handledActions = (() => {
  const arms = CommsActionSchema.jsonSchema.oneOf;
  if (!Array.isArray(arms)) {
    throw new Error("CommsActionSchema.jsonSchema.oneOf must be an array");
  }
  return arms.map((arm) => {
    if (!isPlainObject(arm) || !isPlainObject(arm.properties)) {
      throw new Error("Invalid CommsActionSchema oneOf arm");
    }
    const actionProp = arm.properties.action;
    if (!isPlainObject(actionProp) || typeof actionProp.const !== "string") {
      throw new Error("Missing action.const in CommsActionSchema arm");
    }
    return actionProp.const;
  });
})();

function mcpToolActionOptions(): string[] {
  const { properties, $defs } = MCP_TOOL_PARAMS.jsonSchema;
  if (!isPlainObject(properties) || !isPlainObject(properties.action)) {
    throw new Error("MCP_TOOL_PARAMS.jsonSchema.properties.action is missing");
  }
  let actionSchema: Record<string, unknown> = properties.action;
  if (
    typeof actionSchema.$ref === "string" &&
    actionSchema.$ref.startsWith("#/$defs/")
  ) {
    const defName = actionSchema.$ref.slice("#/$defs/".length);
    if (!isPlainObject($defs) || !isPlainObject($defs[defName])) {
      throw new Error(`Missing $defs entry for ${actionSchema.$ref}`);
    }
    actionSchema = $defs[defName];
  }
  if (!Array.isArray(actionSchema.enum)) {
    throw new Error("MCP_TOOL_PARAMS.jsonSchema.properties.action has no enum");
  }
  return actionSchema.enum.filter(
    (item): item is string => typeof item === "string",
  );
}

// That lan_web_uis validates and builds is held by conformance/validate/tool-params.json and conformance/function/build-action.json.
describe("the MCP tool's action enum", () => {
  it("lists exactly the actions CommsTool handles", () => {
    expect([...mcpToolActionOptions()].sort()).toEqual(
      [...handledActions].sort(),
    );
  });
});
