/**
 * The Pi extension's `agent_comms` parameter schema is derived directly from `MCP_TOOL_PARAMS`, so it exposes all core actions and parameters without `typebox` or manual mirroring.
 */

import Ajv2020Module from "ajv/dist/2020.js";
import { describe, expect, it } from "vitest";
import { piToolParameters } from "../bridges/pi/tool-schema.js";
import { MCP_TOOL_PARAMS } from "../core/bridge.js";

const Ajv2020 = Ajv2020Module.default;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

describe("piToolParameters", () => {
  it("matches MCP_TOOL_PARAMS actions, properties, and enum shapes without $schema", () => {
    const schema = piToolParameters();
    expect(schema.$schema).toBeUndefined();
    expect(schema.type).toBe("object");
    expect(schema.required).toEqual(["action"]);
    expect(schema.additionalProperties).toBe(false);

    if (!isRecord(schema.properties)) {
      throw new Error("expected object properties on piToolParameters()");
    }
    expect(Object.keys(schema.properties).sort()).toEqual(
      Object.keys(MCP_TOOL_PARAMS.shape).sort(),
    );

    const actionProp = schema.properties.action;
    if (!isRecord(actionProp)) {
      throw new Error("expected action property schema");
    }
    expect(actionProp.type).toBe("string");
    expect(actionProp.enum).toEqual([...MCP_TOOL_PARAMS.shape.action.options]);

    for (const name of [
      "action",
      "visibility",
      "status",
      "type",
      "meshVisibility",
      "streamingBehavior",
    ]) {
      const prop = schema.properties[name];
      if (!isRecord(prop)) {
        throw new Error(`expected ${name} property schema`);
      }
      expect(prop.type).toBe("string");
      expect(Array.isArray(prop.enum)).toBe(true);
      expect(prop.anyOf).toBeUndefined();
    }
  });

  it("carries the connection-code security descriptions through from MCP_TOOL_PARAMS", () => {
    const schema = piToolParameters();
    if (!isRecord(schema.properties)) {
      throw new Error("expected properties");
    }
    const codeProp = schema.properties.code;
    const fingerprintProp = schema.properties.fingerprint;
    if (!isRecord(codeProp) || !isRecord(fingerprintProp)) {
      throw new Error("expected code and fingerprint properties");
    }
    expect(codeProp.description).toContain("agent-comms gateway redeem");
    expect(fingerprintProp.description).toContain("unsigned code refused");
  });

  it("compiles with Ajv and validates core actions added beyond the old 16-action list", () => {
    const ajv = new Ajv2020({ strict: true });
    const validate = ajv.compile(piToolParameters());

    expect(
      validate({
        action: "room_accept",
        room: "dm/alice",
        requesterId: "abcd1234",
      }),
    ).toBe(true);
    expect(
      validate({
        action: "gateway_trust",
        device: "abcd1234",
        principal: true,
      }),
    ).toBe(true);
    expect(validate({ action: "not_a_real_action" })).toBe(false);
    expect(validate({ action: "mesh_listen", port: "not-a-number" })).toBe(
      false,
    );
  });
});
