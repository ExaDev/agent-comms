/**
 * Bridges Standard Schema / JSON Schema exports from `generated/` into Zod v4
 * for `@orpc/contract`, `room-protocol.ts`, and `@modelcontextprotocol/sdk@1.32.0`.
 */

import { z } from "zod";
import type { AgentCommsSchema, JsonSchema } from "../../generated/schemas.js";

function toIssuePath(
  path: readonly (PropertyKey | { readonly key: PropertyKey })[] | undefined,
): PropertyKey[] {
  if (path === undefined) return [];
  return path.map((segment) =>
    typeof segment === "object" ? segment.key : segment,
  );
}

/**
 * Validates `value` synchronously against a Rust-backed Standard Schema, returning the
 * normalised value or throwing an `Error` joining all issue paths and messages.
 */
export function parseStandardSchema<T>(
  schema: AgentCommsSchema<T>,
  value: unknown,
): T {
  const result = schema["~standard"].validate(value);
  if ("then" in result) {
    throw new Error("Async schema validation is not supported");
  }
  if (result.issues !== undefined) {
    const details = result.issues
      .map((issue) => {
        const issuePath = toIssuePath(issue.path).map(String).join(".");
        return issuePath.length > 0
          ? `${issuePath}: ${issue.message}`
          : issue.message;
      })
      .join("; ");
    throw new Error(details.length > 0 ? details : "Validation failed");
  }
  return result.value;
}

/**
 * Wraps any Rust-backed Standard Schema into a Zod v4 schema preserving normalised
 * values and validation issues (for composing inside `z.object`, `z.record`, `z.array`).
 */
export function standardSchemaToZod<T>(
  schema: AgentCommsSchema<T>,
): z.ZodType<T> {
  return z.any().transform((value, ctx): T => {
    const result = schema["~standard"].validate(value);
    if ("then" in result) {
      throw new Error("Async schema validation is not supported");
    }
    if (result.issues !== undefined) {
      for (const issue of result.issues) {
        ctx.addIssue({
          code: "custom",
          path: toIssuePath(issue.path),
          message: issue.message,
        });
      }
      return z.NEVER;
    }
    return result.value;
  });
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function convertPropertySchema(
  prop: Readonly<Record<string, unknown>>,
  defs: Readonly<Record<string, unknown>>,
): z.ZodType {
  const ref = prop.$ref;
  if (typeof ref === "string" && ref.startsWith("#/$defs/")) {
    const defName = ref.slice("#/$defs/".length);
    const target = defs[defName];
    if (isPlainRecord(target)) {
      let resolved = convertPropertySchema(target, defs);
      if (typeof prop.description === "string") {
        resolved = resolved.describe(prop.description);
      }
      return resolved;
    }
  }

  let base: z.ZodType;
  const enumVals = prop.enum;
  const stringEnums =
    Array.isArray(enumVals) &&
    enumVals.every((v): v is string => typeof v === "string")
      ? enumVals
      : [];
  const [firstEnum, ...restEnum] = stringEnums;
  if (firstEnum !== undefined) {
    base = z.enum([firstEnum, ...restEnum]);
  } else {
    switch (prop.type) {
      case "string":
        base = z.string();
        break;
      case "integer":
        base = z.number().int();
        break;
      case "number":
        base = z.number();
        break;
      case "boolean":
        base = z.boolean();
        break;
      case "array":
        base = z.array(
          isPlainRecord(prop.items)
            ? convertPropertySchema(prop.items, defs)
            : z.unknown(),
        );
        break;
      default:
        base = z.unknown();
        break;
    }
  }

  if (typeof prop.description === "string") {
    base = base.describe(prop.description);
  }
  return base;
}

/**
 * Converts a root `type: "object"` JSON Schema (such as `MCP_TOOL_PARAMS.jsonSchema`)
 * into a `z.object(...)` schema so `@modelcontextprotocol/sdk` reads its shape, enums,
 * optionality, and field descriptions.
 */
export function jsonSchemaObjectToZod(
  jsonSchema: JsonSchema,
): z.ZodObject<Record<string, z.ZodType>> {
  const rawProps = isPlainRecord(jsonSchema.properties)
    ? jsonSchema.properties
    : {};
  const defs = isPlainRecord(jsonSchema.$defs) ? jsonSchema.$defs : {};
  const required = new Set<string>(
    Array.isArray(jsonSchema.required)
      ? jsonSchema.required.filter((k): k is string => typeof k === "string")
      : [],
  );

  const shape: Record<string, z.ZodType> = {};
  for (const [key, rawProp] of Object.entries(rawProps)) {
    if (!isPlainRecord(rawProp)) continue;
    const base = convertPropertySchema(rawProp, defs);
    let field = required.has(key) ? base : base.optional();
    if (typeof rawProp.description === "string") {
      field = field.describe(rawProp.description);
    }
    shape[key] = field;
  }
  return z.object(shape);
}
