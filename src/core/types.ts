/**
 * Agent Comms — shared protocol types and Standard Schemas.
 *
 * Re-exported from the Rust/Wasm-generated declarations and schemas so a single
 * contract definition governs TypeScript, Rust, and conformance checks.
 */

import * as generatedCore from "../../generated/core.js";
import * as generatedSchemas from "../../generated/schemas.js";

const CommsErrorClass = generatedCore.CommsError;
export type CommsError = generatedCore.CommsError;
export { CommsErrorClass as CommsError };

const AgentStatusSchema = generatedSchemas.AgentStatus;
export type AgentStatus = generatedSchemas.AgentStatus;
export { AgentStatusSchema as AgentStatus };

const MeshVisibilitySchema = generatedSchemas.MeshVisibility;
export type MeshVisibility = generatedSchemas.MeshVisibility;
export { MeshVisibilitySchema as MeshVisibility };

const RoomTypeSchema = generatedSchemas.RoomType;
export type RoomType = generatedSchemas.RoomType;
export { RoomTypeSchema as RoomType };

const StreamingBehaviorSchema = generatedSchemas.StreamingBehavior;
export type StreamingBehavior = generatedSchemas.StreamingBehavior;
export { StreamingBehaviorSchema as StreamingBehavior };

const ToolActionSchema = generatedSchemas.ToolAction;
export type ToolAction = generatedSchemas.ToolAction;
export { ToolActionSchema as ToolAction };

const ToolStatusSchema = generatedSchemas.ToolStatus;
export type ToolStatus = generatedSchemas.ToolStatus;
export { ToolStatusSchema as ToolStatus };

const VisibilitySchema = generatedSchemas.Visibility;
export type Visibility = generatedSchemas.Visibility;
export { VisibilitySchema as Visibility };

export const AGENT_STATUSES = generatedSchemas.AGENT_STATUSES;
export const AgentIdentitySchema = generatedSchemas.AgentIdentitySchema;
export const COMMS_ACTION_VARIANTS = generatedSchemas.COMMS_ACTION_VARIANTS;
export const CommsActionSchema = generatedSchemas.CommsActionSchema;
export const ConnectionCodeSchema = generatedSchemas.ConnectionCodeSchema;
export const DeliveryEventSchema = generatedSchemas.DeliveryEventSchema;
export const DmMessageSchema = generatedSchemas.DmMessageSchema;
export const MCP_TOOL_PARAMS = generatedSchemas.MCP_TOOL_PARAMS;
export const MESH_VISIBILITIES = generatedSchemas.MESH_VISIBILITIES;
export const MeshMessageSchema = generatedSchemas.MeshMessageSchema;
export const MeshStatePatchSchema = generatedSchemas.MeshStatePatchSchema;
export const MessageDeliverySchema = generatedSchemas.MessageDeliverySchema;
export const PeerInfoSchema = generatedSchemas.PeerInfoSchema;
export const ROOM_TYPES = generatedSchemas.ROOM_TYPES;
export const RoomMemberSchema = generatedSchemas.RoomMemberSchema;
export const RoomMessageSchema = generatedSchemas.RoomMessageSchema;
export const RoomSchema = generatedSchemas.RoomSchema;
export const SerialisedStateSchema = generatedSchemas.SerialisedStateSchema;
export const STREAMING_BEHAVIORS = generatedSchemas.STREAMING_BEHAVIORS;
export const TOOL_ACTIONS = generatedSchemas.TOOL_ACTIONS;
export const TransientSendFailureSchema =
  generatedSchemas.TransientSendFailureSchema;
export const VISIBILITIES = generatedSchemas.VISIBILITIES;

export type AgentCommsEnumSchema<T extends string = string> =
  generatedSchemas.AgentCommsEnumSchema<T>;
export type AgentCommsSchema<T = unknown> =
  generatedSchemas.AgentCommsSchema<T>;
export type AgentId = generatedSchemas.AgentId;
export type AgentIdentity = generatedSchemas.AgentIdentity;
export type CommsAction = generatedSchemas.CommsAction;
export type ConnectionCode = generatedSchemas.ConnectionCode;
export type DeliveryEvent = generatedSchemas.DeliveryEvent;
export type DmMessage = generatedSchemas.DmMessage;
export type JsonSchema = generatedSchemas.JsonSchema;
export type MeshMessage = generatedSchemas.MeshMessage;
export type MeshStatePatch = generatedSchemas.MeshStatePatch;
export type MessageDelivery = generatedSchemas.MessageDelivery;
export type NetworkInterface = generatedSchemas.NetworkInterface;
export type PeerInfo = generatedSchemas.PeerInfo;
export type Room = generatedSchemas.Room;
export type RoomId = generatedSchemas.RoomId;
export type RoomMember = generatedSchemas.RoomMember;
export type RoomMessage = generatedSchemas.RoomMessage;
export type SerialisedState = generatedSchemas.SerialisedState;
export type StandardSchemaV1<
  Input = unknown,
  Output = Input,
> = generatedSchemas.StandardSchemaV1<Input, Output>;
export type ToolParams = generatedSchemas.ToolParams;
export type TransientSendFailure = generatedSchemas.TransientSendFailure;
