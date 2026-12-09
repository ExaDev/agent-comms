/**
 * Shared constants and helpers for MeshStore and its collaborator classes.
 * Pure constants, hub URL validation, and message history merging delegate to
 * the Rust/Wasm core module (`generated/`).
 */

import type { Clock } from "wire-mesh-core/ports/clock";
import type { IdentityPort } from "wire-mesh-core/ports/identity";
import type { RevocationView } from "wire-mesh-core/domain/revocation-view";
import type { KeyValueStorage } from "wire-mesh-core/ports/storage";
import * as generatedCore from "../../generated/core.js";
import type { IdentitySlot } from "./identity-store.js";
import type { AccountLedger } from "./account-ledger.js";
import type { UserIdentityOptions } from "./user-identity.js";
import type { MachineIdentityOptions } from "./machine-identity.js";

export const COORDINATOR_HOST = generatedCore.COORDINATOR_HOST;
export const DEFAULT_HUB_URL = generatedCore.DEFAULT_HUB_URL;
export const DM_SEND_GRANT_LIFETIME_MS =
  generatedCore.DM_SEND_GRANT_LIFETIME_MS;
export const HUB_URL_ENV_VAR = generatedCore.HUB_URL_ENV_VAR;
export const MAX_PENDING_ROOM_REQUESTS_PER_MEMBER =
  generatedCore.MAX_PENDING_ROOM_REQUESTS_PER_MEMBER;
export const MAX_QUEUED_DELIVERIES_PER_AGENT =
  generatedCore.MAX_QUEUED_DELIVERIES_PER_AGENT;
export const PENDING_ROOM_REQUEST_TTL_MS =
  generatedCore.PENDING_ROOM_REQUEST_TTL_MS;
export const ROOM_TOKEN_LIFETIME_MS = generatedCore.ROOM_TOKEN_LIFETIME_MS;

export interface MeshStoreIdentity {
  identity: IdentityPort;
  clock: Clock;
  slot: IdentitySlot;
  revocation: RevocationView;
  dataStorage: KeyValueStorage;
  userIdentity: IdentityPort;
  accountLedger: AccountLedger;
  userIdentityOptions: Readonly<UserIdentityOptions>;
  machineIdentity: IdentityPort;
  machineIdentityOptions: Readonly<MachineIdentityOptions>;
}

export type RoomJoinDecision =
  | { kind: "accept" }
  | { kind: "reject"; reason?: string }
  | { kind: "expired" };

/**
 * The hub a bridge dials when its caller passes no explicit hubUrl:
 * HUB_URL_ENV_VAR when set and non-blank, DEFAULT_HUB_URL otherwise.
 */
export function resolveHubUrl(
  env: Readonly<Record<string, string | undefined>> = process.env,
): string {
  return generatedCore.resolveHubUrl(env[HUB_URL_ENV_VAR]);
}

/**
 * Merge an incoming append-only message history with the local one, unioning
 * read receipts on matching IDs and returning a new array.
 */
export function mergeMessageHistories<
  T extends { id: string; readBy: string[] },
>(local: readonly T[], incoming: readonly T[]): T[] {
  return generatedCore.mergeMessageHistories(local, incoming);
}
