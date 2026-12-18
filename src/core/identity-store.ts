/**
 * Persistent bridge identity: per-slot TLS key material, capability token sets, gateway trust allowlist, and connection-code ledger.
 */

import type { CapabilityToken } from "wire-mesh-core/generated/protocol";
import * as generatedCore from "../../generated/core.js";
import type { DataDirectoryLocation } from "./data-directory.js";
import type { PeerIdentity } from "./identity.js";
import { nodeHost } from "./node-host.js";

/** A bridge's identity slot: one persisted identity per harness and cwd. */
export interface IdentitySlot extends DataDirectoryLocation {
  harness: string;
  cwd: string;
  /** Directory override for tests. */
  dir?: string;
}

/** A CapabilityToken with byte-string fields base64-encoded for JSON storage. */
export type SerializedCapabilityToken = [
  string,
  { "1"?: number; "4"?: string; [key: string]: unknown },
  string | null,
  string,
];

export function isSerializedCapabilityToken(
  value: unknown,
): value is SerializedCapabilityToken {
  return generatedCore.isSerializedCapabilityToken(value);
}

/** A capability token as plain JSON: every byte string base64-encoded. */
export function serializeToken(
  token: CapabilityToken,
): SerializedCapabilityToken {
  return generatedCore.serializeToken(token);
}

/** The inverse of serializeToken. */
export function deserializeToken(
  serialized: SerializedCapabilityToken,
): CapabilityToken {
  return generatedCore.deserializeToken(serialized);
}

/** Directory this slot's own room-notice oplog is stored under. */
export function oplogDirFor(slot: Readonly<IdentitySlot>): string {
  return generatedCore.oplogDirFor(nodeHost, slot);
}

/**
 * Load the persisted identity for the slot, creating it on first use, and take the slot lock.
 */
export function loadOrCreateIdentity(
  slot: Readonly<IdentitySlot>,
): PeerIdentity {
  return generatedCore.loadOrCreateIdentity(nodeHost, slot);
}

/**
 * Probes a slot's current lock holder without taking it.
 */
export function probeSlotOwner(
  slot: Readonly<IdentitySlot>,
): number | undefined {
  return generatedCore.probeSlotOwner(nodeHost, slot);
}

/**
 * Loads (creating on first use) the persisted identity for a slot without taking its exclusivity lock.
 */
export function loadIdentityForFront(
  slot: Readonly<IdentitySlot>,
): PeerIdentity {
  return generatedCore.loadIdentityForFront(nodeHost, slot);
}

/**
 * Release the slot lock on graceful shutdown.
 */
export function releaseIdentityLock(slot: Readonly<IdentitySlot>): void {
  generatedCore.releaseIdentityLock(nodeHost, slot);
}

/**
 * Every room-membership capability token persisted for this slot, keyed by room path.
 */
export function loadRoomTokens(
  slot: Readonly<IdentitySlot>,
): Record<string, CapabilityToken> {
  return generatedCore.loadRoomTokens(nodeHost, slot);
}

/**
 * Persists a capability token for the given room path.
 */
export async function saveRoomToken(
  slot: Readonly<IdentitySlot>,
  roomPath: string,
  token: CapabilityToken,
): Promise<void> {
  await generatedCore.saveRoomToken(nodeHost, slot, roomPath, token);
}

/** Removes the persisted token for one room path, if any. */
export async function deleteRoomToken(
  slot: Readonly<IdentitySlot>,
  roomPath: string,
): Promise<void> {
  await generatedCore.deleteRoomToken(nodeHost, slot, roomPath);
}

/**
 * Every group-membership capability token this device's own identity holds, keyed by group path.
 */
export function loadGroupTokens(
  slot: Readonly<IdentitySlot>,
): Record<string, CapabilityToken> {
  return generatedCore.loadGroupTokens(nodeHost, slot);
}

/**
 * Persists this device's own group:member token for the given group path.
 */
export async function saveGroupToken(
  slot: Readonly<IdentitySlot>,
  groupPath: string,
  token: CapabilityToken,
): Promise<void> {
  await generatedCore.saveGroupToken(nodeHost, slot, groupPath, token);
}

/** Removes the persisted token for one group path, if any. */
export async function deleteGroupToken(
  slot: Readonly<IdentitySlot>,
  groupPath: string,
): Promise<void> {
  await generatedCore.deleteGroupToken(nodeHost, slot, groupPath);
}

/**
 * The token-id this identity itself minted for the given member's room:member grant, or undefined if none is on record.
 */
export function loadIssuedRoomGrant(
  slot: Readonly<IdentitySlot>,
  roomPath: string,
  memberDeviceHex: string,
): Uint8Array<ArrayBuffer> | undefined {
  return generatedCore.loadIssuedRoomGrant(
    nodeHost,
    slot,
    roomPath,
    memberDeviceHex,
  );
}

/**
 * Records the token-id of a room:member grant this identity has just minted for memberDeviceHex in roomPath.
 */
export async function saveIssuedRoomGrant(
  slot: Readonly<IdentitySlot>,
  roomPath: string,
  memberDeviceHex: string,
  tokenId: Uint8Array,
): Promise<void> {
  await generatedCore.saveIssuedRoomGrant(
    nodeHost,
    slot,
    roomPath,
    memberDeviceHex,
    tokenId,
  );
}

/** Removes the recorded token-id for one (roomPath, member) grant, if any. */
export async function deleteIssuedRoomGrant(
  slot: Readonly<IdentitySlot>,
  roomPath: string,
  memberDeviceHex: string,
): Promise<void> {
  await generatedCore.deleteIssuedRoomGrant(
    nodeHost,
    slot,
    roomPath,
    memberDeviceHex,
  );
}

/** The persisted trusted sets for gateway allowlist. */
export interface LoadedGatewayTrust {
  devices: string[];
  principals: string[];
  machines: string[];
}

/**
 * The trusted devices, principals and machines persisted for this identity directory before this call.
 */
export function loadGatewayTrust(
  location: Readonly<Pick<IdentitySlot, "dir" | "dataDir">>,
): LoadedGatewayTrust {
  return generatedCore.loadGatewayTrust(nodeHost, location);
}

/**
 * Persists the complete trusted device, principal and machine sets for this identity directory.
 */
export function saveGatewayTrust(
  location: Readonly<Pick<IdentitySlot, "dir" | "dataDir">>,
  trust: Readonly<LoadedGatewayTrust>,
): void {
  generatedCore.saveGatewayTrust(nodeHost, location, trust);
}

/**
 * A token that changes whenever the gateway trust file is replaced, created, or removed.
 */
export function gatewayTrustStamp(
  location: Readonly<Pick<IdentitySlot, "dir" | "dataDir">>,
): string {
  return generatedCore.gatewayTrustStamp(nodeHost, location);
}

/** A generated connection code's own persisted record. */
export interface StoredConnectionCode {
  expiresAt: string;
  deviceId: string;
  signature?: string;
}

/** A slot's own connection-code ledger. */
export interface ConnectionCodeLedgerData {
  issued: Record<string, StoredConnectionCode>;
  redeemed: Record<string, string>;
}

/** A slot's currently persisted connection-code ledger. */
export function loadConnectionCodeLedger(
  slot: Readonly<IdentitySlot>,
): ConnectionCodeLedgerData {
  return generatedCore.loadConnectionCodeLedger(nodeHost, slot);
}

/** Persists a slot's complete connection-code ledger. */
export function saveConnectionCodeLedger(
  slot: Readonly<IdentitySlot>,
  ledger: Readonly<ConnectionCodeLedgerData>,
): void {
  generatedCore.saveConnectionCodeLedger(nodeHost, slot, ledger);
}
