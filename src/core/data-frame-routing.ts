/**
 * Core/data frame connection routing and account ledger replication (agent-comms#344), delegated to the sans-IO Rust core (`#509`).
 */

import {
  handleDataEntries,
  handleDataHave,
  handleDataRequest,
} from "wire-mesh-core/domain/data-sync";
import { bytesToHex, deviceIdToHex } from "wire-mesh-core/domain/device-id";
import { isDataFrame } from "wire-mesh-core/domain/hub-mailbox";
import type { DataDomainFrame } from "wire-mesh-core/domain/mesh-session";
import type {
  DataHaveFrame,
  DataRequestFrame,
  Frame,
} from "wire-mesh-core/generated/protocol";
import type { Connection } from "wire-mesh-core/ports/transport";
import type { KeyValueStorage } from "wire-mesh-core/ports/storage";
import * as generatedCore from "../../generated/core.js";
import type { AccountLedgerReplica } from "./account-ledger.js";
import { readMembershipProof } from "./gossip-directory.js";
import { LedgerGapTracker, type StalledLedgerLog } from "./ledger-gaps.js";
import type { WireMeshTransportOptions } from "./wire-mesh-transport-options.js";

/** The most entries one data-entries reply carries, for every log this side answers for, the account ledger's included. */
export const DATA_ENTRIES_RESPONSE_LIMIT =
  generatedCore.DATA_ENTRIES_RESPONSE_LIMIT;

/** Account replication collaborators supplied by the enclosing transport. */
export interface AccountReplication {
  /** The ledger, read on every frame and every announcement round because it opens after the transport is built and is replaced when the machine joins another account. */
  ledger: () => AccountLedgerReplica | undefined;
  /** Whether the peer whose session authenticated it as `deviceHex` holds the same account. */
  isAccountPeer: (deviceHex: string) => Promise<boolean>;
}

/** How core/data frames reach a device met only through the relay hub. */
export interface HubDataChannel {
  /** The devices (hex) the hub's gossiped directory has admitted. */
  peers: () => readonly string[];
  /** Sends one frame to `deviceHex` through the hub. Rejects when no hub session is live. */
  send: (deviceHex: string, frame: DataDomainFrame) => Promise<void>;
}

/** The hub data channel over whatever hub session `hub()` currently returns. */
export function hubDataChannel(
  hub: () => {
    peers: () => readonly string[];
    sendDataFrame: (
      deviceHex: string,
      frame: Readonly<DataDomainFrame>,
    ) => Promise<void>;
  },
): HubDataChannel {
  return {
    peers: () => hub().peers(),
    send: async (deviceHex, frame) => hub().sendDataFrame(deviceHex, frame),
  };
}

/** Builds the router's account replication from the transport option. Undefined when the transport has no account ledger. */
export function accountReplicationFrom(
  options: Readonly<WireMeshTransportOptions>["accountReplication"],
  advertOf: (
    deviceHex: string,
  ) => Readonly<Record<string, unknown>> | undefined,
): AccountReplication | undefined {
  if (options === undefined) return undefined;
  return {
    ledger: options.getLedger,
    isAccountPeer: async (deviceHex) => {
      const advert = advertOf(deviceHex);
      const proof =
        advert === undefined
          ? undefined
          : readMembershipProof(advert, "membership");
      return proof === undefined
        ? false
        : options.isAccountMember({ proof, deviceHex });
    },
  };
}

async function dispatchDirectFrame(
  deps: Readonly<{
    dataStorage: KeyValueStorage | undefined;
    account: Readonly<AccountReplication> | undefined;
    gaps?: Pick<LedgerGapTracker, "noteHave"> | undefined;
    onError: ((error: Error) => void) | undefined;
  }>,
  target: Readonly<{
    connection: Readonly<Connection>;
    deviceIdHex: string;
    hasPeerSession: boolean;
  }>,
  frame: Frame,
): Promise<void> {
  const { connection, deviceIdHex, hasPeerSession } = target;
  try {
    const ledger = deps.account?.ledger();
    const isData = isDataFrame(frame);
    const decision = generatedCore.decideDirectDataRoute(
      hasPeerSession,
      isData,
      isData && (ledger?.ownsLog(frame.peer) ?? false),
      deps.dataStorage !== undefined,
    );
    if (decision === "drop") return;
    if (decision === "accountLedger") {
      if (
        !isData ||
        ledger === undefined ||
        deps.account === undefined ||
        !(await deps.account.isAccountPeer(deviceIdHex))
      ) {
        return;
      }
      if (frame.type === "data-have") {
        deps.gaps?.noteHave(deviceIdHex, frame.peer, frame["head-seq"]);
      }
      const reply = await ledger.handleDataFrame(frame);
      if (reply !== null) await connection.send(reply);
      return;
    }
    if (deps.dataStorage === undefined) return;
    if (frame.type === "data-have") {
      const request = await handleDataHave(deps.dataStorage, frame);
      if (request !== null) await connection.send(request);
    } else if (frame.type === "data-request") {
      const entries = await handleDataRequest(
        deps.dataStorage,
        frame,
        DATA_ENTRIES_RESPONSE_LIMIT,
      );
      if (entries !== null) await connection.send(entries);
    } else if (frame.type === "data-entries") {
      await handleDataEntries(deps.dataStorage, frame);
    }
  } catch (error: unknown) {
    deps.onError?.(error instanceof Error ? error : new Error(String(error)));
  }
}

/** Routes one frame received on a raw data connection, tracking the connection against its peer's device-id along the way. */
export async function routeDataFrame(
  deps: Readonly<{
    connectionsByPeer: Map<string, Readonly<Connection>>;
    isAdmitted: (connection: Readonly<Connection>) => boolean;
    dataStorage: KeyValueStorage | undefined;
    account: Readonly<AccountReplication> | undefined;
    peerSessions: ReadonlyMap<string, unknown>;
    gaps?: Pick<LedgerGapTracker, "noteHave"> | undefined;
    onError: ((error: Error) => void) | undefined;
  }>,
  connection: Readonly<Connection>,
  frame: Frame,
): Promise<void> {
  const peerDeviceId = connection.peerDeviceId;
  if (peerDeviceId === undefined) return;
  const deviceIdHex = deviceIdToHex(peerDeviceId);
  if (!deps.isAdmitted(connection)) return;
  deps.connectionsByPeer.set(deviceIdHex, connection);
  await dispatchDirectFrame(
    deps,
    {
      connection,
      deviceIdHex,
      hasPeerSession: deps.peerSessions.has(deviceIdHex),
    },
    frame,
  );
}

/** Handles one core/data frame that arrived through a relay pairing. */
export async function routeRelayedDataFrame(
  deps: Readonly<{
    account: Readonly<AccountReplication> | undefined;
    hub: Readonly<HubDataChannel> | undefined;
    gaps?: Pick<LedgerGapTracker, "noteHave"> | undefined;
    onError: ((error: Error) => void) | undefined;
  }>,
  fromDeviceHex: string,
  frame: Readonly<DataDomainFrame>,
): Promise<void> {
  const { account, hub } = deps;
  try {
    const ledger = account?.ledger();
    if (
      !generatedCore.decideRelayedDataRoute(
        account !== undefined,
        hub !== undefined,
        ledger?.ownsLog(frame.peer) === true,
      )
    ) {
      return;
    }
    if (account === undefined || hub === undefined || ledger === undefined) {
      return;
    }
    if (!(await account.isAccountPeer(fromDeviceHex))) return;
    if (frame.type === "data-have") {
      deps.gaps?.noteHave(fromDeviceHex, frame.peer, frame["head-seq"]);
    }
    const reply = await ledger.handleDataFrame(frame);
    if (reply !== null) await hub.send(fromDeviceHex, reply);
  } catch (error: unknown) {
    deps.onError?.(error instanceof Error ? error : new Error(String(error)));
  }
}

/** What one round of offering the account ledger found out. */
export interface LedgerOfferRound {
  /** Whether this side reached any device of the account. */
  reached: boolean;
  /** This side's head sequence of each log it holds, by log id hex, read once for the round. */
  localHeads: ReadonlyMap<string, number>;
}

/** Offers every account writer log this machine holds to every reachable account device. */
export async function announceAccountLedger(
  deps: Readonly<{
    connectionsByPeer: ReadonlyMap<string, Readonly<Connection>>;
    account: Readonly<AccountReplication>;
    hub: Readonly<HubDataChannel> | undefined;
    peerSessions: ReadonlyMap<string, unknown>;
    onError: ((error: Error) => void) | undefined;
  }>,
): Promise<LedgerOfferRound> {
  const ledger = deps.account.ledger();
  if (ledger === undefined) return { reached: false, localHeads: new Map() };
  const frames = await ledger.announcements();
  const localHeads = new Map<string, number>();
  for (const frame of frames) {
    localHeads.set(bytesToHex(frame.peer), frame["head-seq"]);
  }
  let devices = 0;
  let sent = 0;
  const reportError = (error: unknown): void => {
    deps.onError?.(error instanceof Error ? error : new Error(String(error)));
  };
  const isAccountPeer = async (deviceHex: string): Promise<boolean> => {
    try {
      return await deps.account.isAccountPeer(deviceHex);
    } catch (error: unknown) {
      reportError(error);
      return false;
    }
  };
  const direct = new Set<string>();
  const offers: Promise<void>[] = [];
  for (const [deviceHex, connection] of deps.connectionsByPeer) {
    if (!deps.peerSessions.has(deviceHex)) continue;
    if (!(await isAccountPeer(deviceHex))) continue;
    direct.add(deviceHex);
    devices += 1;
    for (const frame of frames) {
      try {
        await connection.send(frame);
        sent += 1;
      } catch (error: unknown) {
        reportError(error);
      }
    }
  }
  const { hub } = deps;
  if (hub !== undefined) {
    let hubPeers: readonly string[] = [];
    try {
      hubPeers = hub.peers();
    } catch (error: unknown) {
      reportError(error);
    }
    for (const deviceHex of hubPeers) {
      if (direct.has(deviceHex)) continue;
      if (!(await isAccountPeer(deviceHex))) continue;
      devices += 1;
      offers.push(
        (async () => {
          for (const frame of frames) {
            try {
              await hub.send(deviceHex, frame);
              sent += 1;
            } catch (error: unknown) {
              reportError(error);
            }
          }
        })(),
      );
    }
  }
  await Promise.all(offers);

  return {
    reached: generatedCore.ledgerOfferRoundReached(
      sent,
      frames.length,
      devices,
    ),
    localHeads,
  };
}

/** Collaborators supplied to `DataFrameRouter`. */
export interface DataFrameRouterDeps {
  dataStorage: KeyValueStorage | undefined;
  /** Absent for a transport with no account ledger. */
  account: Readonly<AccountReplication> | undefined;
  /** The transport's own trusted sessions, keyed by device-id hex. */
  peerSessions: ReadonlyMap<string, unknown>;
  onError: ((error: Error) => void) | undefined;
  /** Absent for a transport that never dials a relay hub. */
  hub: Readonly<HubDataChannel> | undefined;
  /** How often the account ledger is offered to peers. */
  announceIntervalMs: number;
}

/** Stateful core/data connection table, routing incoming frames and periodically offering account ledger logs. */
export class DataFrameRouter {
  private readonly registry = new generatedCore.WasmDataConnectionRegistry();
  private readonly connToId = new WeakMap<Readonly<Connection>, number>();
  private readonly idToConn = new Map<number, Readonly<Connection>>();
  private readonly sessionToId = new WeakMap<object, number>();
  private nextId = 1;
  private readonly dataStorage: KeyValueStorage | undefined;
  private readonly gaps: LedgerGapTracker | undefined;
  private announceInterval: ReturnType<typeof setInterval> | undefined;
  private announcing = false;

  constructor(private readonly deps: Readonly<DataFrameRouterDeps>) {
    this.dataStorage = deps.dataStorage;
    const { account } = deps;
    if (account === undefined) return;
    const gaps = new LedgerGapTracker({
      request: async (source, frame) => {
        await this.requestFrom(source, frame);
      },
      isLive: (source) =>
        deps.peerSessions.has(source) ||
        (deps.hub?.peers().includes(source) ?? false),
      onError: (error) => {
        deps.onError?.(error);
      },
    });
    this.gaps = gaps;
    this.announceInterval = setInterval(() => {
      if (this.announcing) return;
      this.announcing = true;
      const report = (error: unknown): void => {
        deps.onError?.(
          error instanceof Error ? error : new Error(String(error)),
        );
      };
      announceAccountLedger({
        connectionsByPeer: this.activeConnectionsMap(),
        account,
        hub: deps.hub,
        peerSessions: deps.peerSessions,
        onError: deps.onError,
      })
        .then(async (offered) =>
          gaps.round(offered.localHeads, { offline: !offered.reached }),
        )
        .catch(report)
        .finally(() => {
          this.announcing = false;
        });
    }, deps.announceIntervalMs);
    this.announceInterval.unref();
  }

  private idOfConn(connection: Readonly<Connection>): number {
    const existing = this.connToId.get(connection);
    if (existing !== undefined) {
      this.idToConn.set(existing, connection);
      return existing;
    }
    const id = this.nextId;
    this.nextId += 1;
    this.connToId.set(connection, id);
    this.idToConn.set(id, connection);
    return id;
  }

  private idOfSession(session: object): number {
    const existing = this.sessionToId.get(session);
    if (existing !== undefined) return existing;
    const id = this.nextId;
    this.nextId += 1;
    this.sessionToId.set(session, id);
    return id;
  }

  private activeConnectionsMap(): Map<string, Readonly<Connection>> {
    const out = new Map<string, Readonly<Connection>>();
    for (const [peerHex, cid] of this.registry.activePeers()) {
      const conn = this.idToConn.get(cid);
      if (conn !== undefined) out.set(peerHex, conn);
    }
    return out;
  }

  /** Sends a data-request to one source, over its direct session when it has one and through the relay hub otherwise. */
  private async requestFrom(
    source: string,
    frame: Readonly<DataRequestFrame>,
  ): Promise<void> {
    const cid = this.registry.activeConnection(source);
    const connection = cid === undefined ? undefined : this.idToConn.get(cid);
    const route = generatedCore.planRequestFrom(
      connection !== undefined,
      this.deps.peerSessions.has(source),
      this.deps.hub !== undefined,
      source,
    );
    if (route === "direct" && connection !== undefined) {
      await connection.send(frame);
      return;
    }
    if (this.deps.hub === undefined) {
      throw new Error(`no route to ${source} to ask it for ledger entries`);
    }
    await this.deps.hub.send(source, frame);
  }

  /** The account ledger's logs this side has stayed behind for several rounds, for whoami. */
  stalledLogs(): StalledLedgerLog[] {
    return this.gaps?.stalled() ?? [];
  }

  /** Runs `open` with `connection` admitted from the start, forgetting it again if opening fails. */
  async admitting<T>(
    connection: Readonly<Connection>,
    open: () => Promise<T>,
  ): Promise<T> {
    const cid = this.idOfConn(connection);
    this.registry.admitConnection(cid);
    try {
      return await open();
    } catch (error) {
      this.forget(connection);
      throw error;
    }
  }

  /** Stops recording frames of a connection whose session was opened and is not kept. */
  forget(connection: Readonly<Connection>): void {
    const cid = this.connToId.get(connection);
    if (cid === undefined) return;
    if (this.registry.forgetConnection(cid)) {
      this.idToConn.delete(cid);
    }
  }

  /** Releases what `session` held, for a session whose connection names a device. */
  releaseOf(session: object, connection: Readonly<Connection>): void {
    if (connection.peerDeviceId === undefined) return;
    this.release(session, deviceIdToHex(connection.peerDeviceId));
  }

  /** Records the connection a session runs over, for release. */
  bind(session: object, connection: Readonly<Connection>): void {
    const sid = this.idOfSession(session);
    const cid = this.idOfConn(connection);
    const peerId = connection.peerDeviceId;
    const hex = peerId === undefined ? undefined : deviceIdToHex(peerId);
    this.registry.bind(sid, cid, hex);
  }

  /** Releases what a session that has ended held, handing over to the peer's latest remaining open session or freeing the connection. */
  release(session: object, peerDeviceHex: string): void {
    const sid = this.sessionToId.get(session);
    if (sid === undefined) return;
    this.sessionToId.delete(session);
    const droppedCid = this.registry.release(sid, peerDeviceHex);
    if (droppedCid !== undefined) {
      this.idToConn.delete(droppedCid);
    }
  }

  /** How many peers have a connection held for sending ledger frames on. */
  get heldConnections(): number {
    return this.registry.heldConnections();
  }

  /** See routeDataFrame. */
  async route(connection: Readonly<Connection>, frame: Frame): Promise<void> {
    const peerDeviceId = connection.peerDeviceId;
    if (peerDeviceId === undefined) return;
    const deviceIdHex = deviceIdToHex(peerDeviceId);
    const cid = this.connToId.get(connection);
    if (cid === undefined) return;
    if (!this.registry.recordIncomingConnection(cid, deviceIdHex)) return;
    await dispatchDirectFrame(
      {
        dataStorage: this.dataStorage,
        account: this.deps.account,
        gaps: this.gaps,
        onError: this.deps.onError,
      },
      {
        connection,
        deviceIdHex,
        hasPeerSession: this.deps.peerSessions.has(deviceIdHex),
      },
      frame,
    );
  }

  /** See routeRelayedDataFrame. */
  readonly routeRelayed = async (
    fromDeviceHex: string,
    frame: Readonly<DataDomainFrame>,
  ): Promise<void> => {
    await routeRelayedDataFrame(
      {
        account: this.deps.account,
        hub: this.deps.hub,
        gaps: this.gaps,
        onError: this.deps.onError,
      },
      fromDeviceHex,
      frame,
    );
  };

  /** Sends one frame on the connection `peerDeviceHex`'s frames last arrived on. */
  async send(
    peerDeviceHex: string,
    frame: Readonly<DataHaveFrame> | Readonly<DataRequestFrame>,
  ): Promise<void> {
    const cid = this.registry.activeConnection(peerDeviceHex);
    const connection = cid === undefined ? undefined : this.idToConn.get(cid);
    if (connection === undefined) {
      throw new Error(generatedCore.noLiveConnectionError(peerDeviceHex));
    }
    await connection.send(frame);
  }

  /** Stops offering the account ledger. */
  stop(): void {
    if (this.announceInterval === undefined) return;
    clearInterval(this.announceInterval);
    this.announceInterval = undefined;
  }
}
