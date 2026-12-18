/**
 * Tool handler — processes CommsAction objects and returns human-readable results.
 *
 * Delegates all dispatch, validation, and formatting to the Rust/Wasm core
 * module (`generated/core.js`), keeping host process lookups (versions, HOME,
 * default PGP keyserver fetch) at this thin TypeScript boundary.
 */

import {
  handleCommsToolAction,
  notMeshBacked as wasmNotMeshBacked,
  tryMeshAction as wasmTryMeshAction,
} from "../../generated/core.js";
import type { CapabilityToken } from "wire-mesh-core/generated/protocol";
import type { LedgerGaps } from "./account-ledger.js";
import type { AgentDetailsExchange } from "./agent-details.js";
import type { CommsStore } from "./comms-store.js";
import type {
  GenerateConnectionCodeOptions,
  RedeemConnectionCodeOptions,
  RedeemConnectionCodeResult,
} from "./connection-code.js";
import type { DiscoveryManager } from "./discovery.js";
import type { VerifiedMember } from "./gateway-trust.js";
import type { LanWebUiEntry } from "./lan-web-uis.js";
import type { StalledLedgerLog } from "./ledger-gaps.js";
import type { Naming } from "./naming.js";
import { getOwnPackageVersion } from "./package-version.js";
import { fetchPgpPublicKeyByFingerprint } from "./pgp-keyserver.js";
import type { ListenerInfo, MeshGraph, MeshTraceResult } from "./transport.js";
import type {
  AgentId,
  AgentIdentity,
  CommsAction,
  ConnectionCode,
  MeshVisibility,
  NetworkInterface,
} from "./types.js";
import { getWireMeshCoreVersion } from "./wire-mesh-core-version.js";

export interface CommsContext {
  agentId: AgentId;
  harness: AgentIdentity["harness"];
  cwd: string;
  pid: number;
}

/** The calling bridge's own web UI address, as reported by the web_url action. */
export type WebUrlStatus =
  | { kind: "not_running" }
  | { kind: "pending" }
  | { kind: "ready"; url: string };

export interface CommsResult {
  content: string;
  /** If true, the result is an error. */
  isError: boolean;
}

/**
 * Listener management and connection approval: transport concerns CommsStore deliberately excludes since only MeshStore, never FileStore, can support them.
 */
export interface MeshOnlyFeatures {
  addListener?: (host: string, port: number, policy: string) => Promise<string>;
  removeListener?: (id: string) => Promise<void>;
  listListeners?: () => ListenerInfo[];
  getNetworkInterfaces?: () => NetworkInterface[];
  acceptConnection?: (connectionId: string) => Promise<void>;
  rejectConnection?: (connectionId: string, reason: string) => Promise<void>;
  listPendingConnections?: () => {
    connectionId: string;
    peerId: string;
    dataPort: number;
    name: string;
    fingerprint: string;
  }[];
  acceptRoomJoin?: (roomPath: string, requesterId: string) => void;
  rejectRoomJoin?: (
    roomPath: string,
    requesterId: string,
    reason?: string,
  ) => void;
  listPendingRoomJoins?: () => { roomPath: string; requesterId: string }[];
  acceptCapabilityRequest?: (
    requestId: string,
    options: Readonly<{
      expires: number;
      delegationsRemaining?: number;
      capability?: string;
    }>,
  ) => Promise<void>;
  rejectCapabilityRequest?: (
    requestId: string,
    reason?: string,
  ) => Promise<void>;
  listPendingCapabilityRequests?: () => {
    requestId: string;
    capability: string;
    scopeKind: string;
    scopePath?: string;
    requesterDevice: string;
  }[];
  connectToRemote?: (host: string, port: number) => Promise<void>;
  setVisibility?: (level: MeshVisibility, adapter?: string) => Promise<void>;
  getVisibility?: (adapter?: string) => MeshVisibility;
  addTrustedGateway?: (deviceHex: string) => void;
  removeTrustedGateway?: (deviceHex: string) => void;
  listTrustedGateways?: () => string[];
  generateConnectionCode?: (
    options: Readonly<GenerateConnectionCodeOptions>,
  ) => Promise<ConnectionCode>;
  redeemConnectionCode?: (
    candidate: Readonly<ConnectionCode>,
    options: Readonly<RedeemConnectionCodeOptions>,
  ) => Promise<RedeemConnectionCodeResult>;
  addTrustedGatewayPrincipal?: (deviceHex: string) => void;
  admitAgentForDm?: (
    bearerId: string,
    delegationsRemaining?: number,
  ) => Promise<CapabilityToken>;
  presentDmGrant?: (
    counterpart: string,
    grant: CapabilityToken,
  ) => Promise<void>;
  getUserPrincipalId?: () => string | undefined;
  getMachineId?: () => string | undefined;
  listAgentMachines?: () => Promise<Map<string, string>>;
  addTrustedGatewayMachine?: (deviceHex: string) => void;
  removeTrustedGatewayMachine?: (deviceHex: string) => void;
  listTrustedGatewayMachines?: () => string[];
  revokeAgentDmAccess?: (bearerId: string) => Promise<LedgerGaps>;
  removeTrustedGatewayPrincipal?: (deviceHex: string) => void;
  listTrustedGatewayPrincipals?: () => string[];
  listVerifiedMembers?: () => VerifiedMember[];
  getPeerAgentCommsVersion?: (deviceId: string) => string | undefined;
  getPeerCcPeerVersion?: (deviceId: string) => string | undefined;
  getPeerWireMeshCoreVersion?: (deviceId: string) => string | undefined;
  getCcPeerVersion?: (() => string | undefined) | undefined;
  queryVersion?: (
    deviceId: string,
  ) => Promise<{ version: string } | { error: string }>;
  lanWebUis?: Readonly<{ list: () => readonly Readonly<LanWebUiEntry>[] }>;
  agentDetailsExchange?: Readonly<
    Pick<AgentDetailsExchange, "refresh" | "cached">
  >;
  meshGraph?: () => MeshGraph;
  meshTrace?: (target: string, timeoutMs?: number) => Promise<MeshTraceResult>;
}

/** Uniform "this bridge isn't backed by a mesh transport" result for a MeshOnlyFeatures method that isn't present on the current store. */
export function notMeshBacked(action: string): CommsResult {
  return wasmNotMeshBacked(action);
}

/** Runs a mesh store call that may throw, converting a thrown error into a CommsResult instead of repeating try/catch at every call site. */
export async function tryMeshAction(
  verb: string,
  action: () => Promise<string>,
): Promise<CommsResult> {
  return wasmTryMeshAction(verb, action);
}

/** Construction options for CommsTool. */
export interface CommsToolOptions {
  readonly discovery?: DiscoveryManager;
  readonly naming?: Naming;
  readonly getNewerVersionIfAny?: () => string | undefined;
  readonly getUnreadableLedgerEntries?: () => number;
  readonly getStalledLedgerLogs?: () => readonly StalledLedgerLog[];
  readonly fetchPgpPublicKeyByFingerprintImpl?: (
    fingerprint: string,
  ) => Promise<string>;
}

export class CommsTool {
  /** Reports this bridge's own web UI address for the web_url action. */
  getWebUrlStatus?: () => WebUrlStatus;

  private readonly discovery: DiscoveryManager | undefined;
  private readonly naming: Naming | undefined;
  private readonly getNewerVersionIfAny: (() => string | undefined) | undefined;
  private readonly getUnreadableLedgerEntries: (() => number) | undefined;
  private readonly getStalledLedgerLogs:
    (() => readonly StalledLedgerLog[]) | undefined;
  private readonly fetchPgpPublicKeyByFingerprintImpl: (
    fingerprint: string,
  ) => Promise<string>;

  constructor(
    private readonly store: CommsStore & MeshOnlyFeatures,
    options?: Readonly<CommsToolOptions>,
  ) {
    const {
      discovery,
      naming,
      getNewerVersionIfAny,
      getUnreadableLedgerEntries,
      getStalledLedgerLogs,
      fetchPgpPublicKeyByFingerprintImpl = fetchPgpPublicKeyByFingerprint,
    } = options ?? {};
    this.discovery = discovery;
    this.naming = naming;
    this.getNewerVersionIfAny = getNewerVersionIfAny;
    this.getUnreadableLedgerEntries = getUnreadableLedgerEntries;
    this.getStalledLedgerLogs = getStalledLedgerLogs;
    this.fetchPgpPublicKeyByFingerprintImpl =
      fetchPgpPublicKeyByFingerprintImpl;
  }

  async handle(
    ctx: Readonly<CommsContext>,
    action: CommsAction,
  ): Promise<CommsResult> {
    return handleCommsToolAction(
      {
        store: this.store,
        discovery: this.discovery,
        naming: this.naming,
        getWebUrlStatus: this.getWebUrlStatus,
        getNewerVersionIfAny: this.getNewerVersionIfAny,
        getUnreadableLedgerEntries: this.getUnreadableLedgerEntries,
        getStalledLedgerLogs: this.getStalledLedgerLogs,
        fetchPgpPublicKeyByFingerprint: this.fetchPgpPublicKeyByFingerprintImpl,
        ownVersion: getOwnPackageVersion(),
        wireMeshCoreVersion: getWireMeshCoreVersion(),
        homeDir: process.env.HOME ?? "",
      },
      ctx,
      action,
    );
  }
}
