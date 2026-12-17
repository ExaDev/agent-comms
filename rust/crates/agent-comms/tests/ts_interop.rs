//! Bidirectional real-socket mutual-TLS interoperability tests between Rust's
//! `NativeMeshNode` and TypeScript's `MeshStore` + `WireMeshTransport`.
//!
//! Spawns `<repo_root>/node_modules/.bin/tsx` against a temporary helper script
//! in `std::env::temp_dir()` when Node/tsx dependencies are present; skips cleanly
//! in pure-Rust checkouts without `node_modules`.

mod common;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, UdpSocket as StdUdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_comms::https_client::{
    HttpsClient, HttpsClientError, HttpsRequestOptions, fetch_pgp_public_key_by_fingerprint_from,
};
use agent_comms::mesh::{
    AdvertiseOptions, AdvertisePolicy, BROADCAST_ADDRESS, DiscoveryBackend, MdnsDiscoveryBackend,
    MdnsDiscoveryBackendOptions, NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode, WebBeacon,
    WebBeaconOptions, frame_scope,
};
use agent_comms::std_host::StdHost;
use agent_comms::version_check::{
    VersionDriftChecker, VersionDriftCheckerOptions, fetch_latest_published_version,
};
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::mesh_node::{ListenerPolicy, MeshNodeOptions};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::room_router::FRAME_VERB;
use agent_comms_types::{RoomType, Visibility};
use common::GeneratedCa;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use wire_mesh_wire::management::{ManageCommand, ManageOutcome, ManageParams};
use wire_mesh_wire::tokens::CapabilityVerb;
use wire_mesh_wire::value::{CanonicalMap, CborValue};

static NEXT_SCRIPT_SEQ: AtomicU64 = AtomicU64::new(1);

const TS_HELPER_SOURCE: &str = r#"
import * as fs from "node:fs";
import * as https from "node:https";
import * as path from "node:path";
import * as readline from "node:readline";
import { pathToFileURL } from "node:url";

const repoRoot = process.argv[2];
if (!repoRoot) {
  throw new Error("missing repoRoot argv[2]");
}

const moduleUrl = (rel: string): string =>
  pathToFileURL(path.join(repoRoot, rel)).href;

// Ensure wasm core glue is initialised before constructing any MeshStore.
await import(moduleUrl("generated/init.node.js"));
const { MeshStore } = await import(moduleUrl("src/core/mesh-store.ts"));
const { CommsTool } = await import(moduleUrl("src/core/tool.ts"));
const { FRAME_VERB, FRAME_SCOPE } = await import(moduleUrl("src/core/wire-mesh-transport.ts"));
const { MdnsDiscoveryBackend } = await import(moduleUrl("src/core/discovery-mdns.ts"));
const { startWebBeacon } = await import(moduleUrl("src/bridges/user/web/web-beacon.ts"));
const { CcPeer } = await import(moduleUrl("node_modules/cc-peer/dist/cc-peer.mjs"));
const { wireTestTransportWithHub } = await import(moduleUrl("src/test/test-transport.ts"));
const { realHubOverWs } = await import(moduleUrl("src/test/hub-helpers.ts"));

interface StoreEntry {
  store: InstanceType<typeof MeshStore>;
  transport: Awaited<ReturnType<typeof wireTestTransportWithHub>>["transport"];
}

interface CcPeerEntry {
  peer: InstanceType<typeof CcPeer>;
  messages: unknown[];
  receipts: unknown[];
  idles: unknown[];
}

const stores = new Map<string, StoreEntry>();
const storeDeliveries = new Map<string, unknown[]>();
const pendingTools = new Map<string, Promise<unknown>>();
const hubs = new Map<string, Awaited<ReturnType<typeof realHubOverWs>>>();
const webBeacons = new Map<string, ReturnType<typeof startWebBeacon>>();
const mdnsBackends = new Map<string, InstanceType<typeof MdnsDiscoveryBackend>>();
const httpsServers = new Map<string, https.Server>();
const ccPeers = new Map<string, CcPeerEntry>();
let nextHandle = 1;
let nextPendingTool = 1;
let nextHubHandle = 1;
let nextWebBeaconHandle = 1;
let nextMdnsHandle = 1;
let nextHttpsHandle = 1;
let nextCcPeerHandle = 1;

function getEntry(handle: string): StoreEntry {
  const entry = stores.get(handle);
  if (!entry) throw new Error(`unknown store handle ${handle}`);
  return entry;
}

function getStore(handle: string): InstanceType<typeof MeshStore> {
  return getEntry(handle).store;
}

function respond(id: number, result: unknown): void {
  process.stdout.write(JSON.stringify({ id, ok: true, result }) + "\n");
}

function respondError(id: number, err: unknown): void {
  const message = err instanceof Error ? err.message : String(err);
  process.stdout.write(JSON.stringify({ id, ok: false, error: message }) + "\n");
}

async function handleCommand(cmd: string, params: Record<string, any>): Promise<unknown> {
  switch (cmd) {
    case "create_store": {
      const store = new MeshStore({
        coordinatorPort: params.coordinatorPort,
        coordinatorClaimWaitMs: 150,
        ...(params.hubUrl ? { hubUrl: params.hubUrl } : {}),
        ...(params.firstContactPort !== undefined ? { firstContactPort: params.firstContactPort } : {}),
      });
      const { transport } = await wireTestTransportWithHub(store, {
        pendingConnectionTimeoutMs: 1_000,
        presenceReadvertiseIntervalMs: params.presenceReadvertiseIntervalMs ?? 120,
      });
      const handle = `s${nextHandle++}`;
      stores.set(handle, { store, transport });
      return {
        handle,
        peerId: store.peerId,
        startedAt: store.startedAt,
      };
    }
    case "init": {
      const { store, transport } = getEntry(params.handle);
      await store.init();
      return {
        peerId: store.peerId,
        dataPort: transport.dataPort,
        isCoordinator: transport.isCoordinator,
        hasCoordinatorConnection: transport.hasCoordinatorConnection,
        coordinatorPeerId: transport.coordinatorPeerId,
      };
    }
    case "start_data_server_only": {
      const { store, transport } = getEntry(params.handle);
      await store.startDataServerOnly();
      return {
        peerId: store.peerId,
        dataPort: transport.dataPort,
      };
    }
    case "register_agent": {
      const store = getStore(params.handle);
      return await store.registerAgent({
        name: params.name,
        harness: params.harness ?? "ts",
        cwd: params.cwd ?? "/tmp/ts",
        pid: params.pid ?? process.pid,
        visibility: params.visibility ?? "visible",
        tags: params.tags ?? [],
      });
    }
    case "update_agent_status": {
      const store = getStore(params.handle);
      return await store.updateAgent(store.peerId, { status: params.status });
    }
    case "create_room": {
      const store = getStore(params.handle);
      return await store.createRoom({
        name: params.name,
        type: params.type ?? "public",
        owner: store.peerId,
        description: params.description ?? "",
      });
    }
    case "send_room_message": {
      const store = getStore(params.handle);
      return await store.sendRoomMessage(
        params.roomId,
        store.peerId,
        params.content,
      );
    }
    case "get_room": {
      const store = getStore(params.handle);
      return (await store.getRoom(params.roomId)) ?? null;
    }
    case "read_room_messages": {
      const store = getStore(params.handle);
      return await store.readRoomMessages(params.roomId);
    }
    case "list_agents": {
      const store = getStore(params.handle);
      return await store.listAgents(store.peerId);
    }
    case "add_listener": {
      const store = getStore(params.handle);
      const id = await store.addListener(
        params.host ?? "127.0.0.1",
        params.port ?? 0,
        params.policy ?? "observe",
      );
      const info = store.listListeners().find((l) => l.id === id);
      return { id, port: info?.port ?? 0 };
    }
    case "connect_to_remote": {
      const { store, transport } = getEntry(params.handle);
      await transport.connectToRemote({
        host: params.host,
        port: params.port,
        peerId: store.peerId,
        dataPort: transport.dataPort,
        name: params.name ?? "ts-remote",
        fingerprint: "",
      });
      return { ok: true };
    }
    case "list_pending_connections": {
      const store = getStore(params.handle);
      return store.listPendingConnections();
    }
    case "accept_connection": {
      const store = getStore(params.handle);
      await store.acceptConnection(params.connectionId);
      return { ok: true };
    }
    case "reject_connection": {
      const store = getStore(params.handle);
      await store.rejectConnection(params.connectionId, params.reason ?? "");
      return { ok: true };
    }
    case "start_hub": {
      const hub = await realHubOverWs();
      const handle = `h${nextHubHandle++}`;
      hubs.set(handle, hub);
      return { handle, port: hub.port, url: hub.url };
    }
    case "stop_hub": {
      const hub = hubs.get(params.handle);
      if (hub) {
        hubs.delete(params.handle);
        await hub.close().catch(() => undefined);
      }
      return { ok: true };
    }
    case "hub_connection_count": {
      const hub = hubs.get(params.handle);
      if (!hub) throw new Error(`unknown hub handle ${params.handle}`);
      return { count: hub.connectionCount() };
    }
    case "add_trusted_gateway": {
      getStore(params.handle).addTrustedGateway(params.deviceId);
      return { ok: true };
    }
    case "hub_status": {
      const { store, transport } = getEntry(params.handle);
      return {
        isConnected: transport.hub.isConnected,
        peers: [...transport.hub.peers()],
        holdsCoordinatorRole: store.holdsCoordinatorRole,
        relayOffer: transport.relay.offer() ?? null,
        servedConnectionCount: transport.relay.servedConnectionCount(),
        routableClientCount: transport.relay.routableClientCount(),
      };
    }
    case "query_version": {
      return await getStore(params.handle).queryVersion(params.deviceId);
    }
    case "mesh_trace": {
      return await getStore(params.handle).meshTrace(
        params.deviceId,
        params.timeoutMs,
      );
    }
    case "send_hub_frame_verb": {
      return await getEntry(params.handle).transport.hub.sendRoomRequest(
        params.peerDeviceHex,
        { verb: FRAME_VERB, params: { type: "ping" } },
        FRAME_SCOPE,
      );
    }
    case "list_lan_web_uis": {
      return getStore(params.handle).lanWebUis.list();
    }
    case "start_web_beacon": {
      const handle = `wb${nextWebBeaconHandle++}`;
      const wb = startWebBeacon({
        peerId: params.peerId,
        webPort: params.webPort,
        port: params.port,
        ...(params.address ? { address: params.address } : {}),
      });
      webBeacons.set(handle, wb);
      return { handle };
    }
    case "stop_web_beacon": {
      const wb = webBeacons.get(params.handle);
      if (wb) {
        webBeacons.delete(params.handle);
        wb.stop();
      }
      return { ok: true };
    }
    case "mdns_create": {
      const handle = `m${nextMdnsHandle++}`;
      const backend = new MdnsDiscoveryBackend({ port: params.port });
      mdnsBackends.set(handle, backend);
      return { handle };
    }
    case "mdns_advertise": {
      const backend = mdnsBackends.get(params.handle);
      if (!backend) throw new Error(`unknown mdns handle ${params.handle}`);
      const id = await backend.startAdvertising({
        name: params.name,
        port: params.port,
        ...(params.policy ? { policy: params.policy } : {}),
      });
      return { id };
    }
    case "mdns_discover": {
      const backend = mdnsBackends.get(params.handle);
      if (!backend) throw new Error(`unknown mdns handle ${params.handle}`);
      return await backend.discover(params.timeout);
    }
    case "mdns_stop": {
      const backend = mdnsBackends.get(params.handle);
      if (backend) {
        mdnsBackends.delete(params.handle);
        await backend.stop();
      }
      return { ok: true };
    }
    case "web_open_pairing_secret": {
      const { pathToFileURL } = await import("node:url");
      const pathMod = await import("node:path");
      const mod = await import(
        pathToFileURL(
          pathMod.resolve(process.argv[2], "src/bridges/user/web/web-pairing.ts"),
        ).href
      );
      const store = mod.openPairingSecret({ dir: params.dir });
      return { secret: store.current() };
    }
    case "web_rotate_pairing_secret": {
      const { pathToFileURL } = await import("node:url");
      const pathMod = await import("node:path");
      const mod = await import(
        pathToFileURL(
          pathMod.resolve(process.argv[2], "src/bridges/user/web/web-pairing.ts"),
        ).href
      );
      mod.rotatePairingSecret(params.dir);
      return { ok: true };
    }
    case "web_probe_hosted": {
      const res = await fetch(`http://127.0.0.1:${String(params.port)}/api/probe`, {
        headers: { Origin: "https://exadev.github.io" },
      });
      const body = await res.json();
      return {
        status: res.status,
        acao: res.headers.get("access-control-allow-origin"),
        vary: res.headers.get("vary"),
        cacheControl: res.headers.get("cache-control"),
        body,
      };
    }
    case "web_acquire_ticket": {
      const { pathToFileURL } = await import("node:url");
      const pathMod = await import("node:path");
      const mod = await import(
        pathToFileURL(
          pathMod.resolve(
            process.argv[2],
            "src/bridges/user/web/pairing-handshake.ts",
          ),
        ).href
      );
      const ticket = await mod.acquireTicket(
        params.port,
        params.secret,
        params.timeoutMs ?? 3000,
      );
      return { ticket: ticket ?? null };
    }
    case "web_api_sse_interop": {
      const { pathToFileURL } = await import("node:url");
      const pathMod = await import("node:path");
      const repoRoot = process.argv[2];
      const eventStreamMod = await import(
        pathToFileURL(
          pathMod.resolve(repoRoot, "src/bridges/user/web/event-stream.ts"),
        ).href
      );
      const hostedMod = await import(
        pathToFileURL(
          pathMod.resolve(repoRoot, "src/bridges/user/web/hosted-dashboard.ts"),
        ).href
      );
      const handshakeMod = await import(
        pathToFileURL(
          pathMod.resolve(
            repoRoot,
            "src/bridges/user/web/pairing-handshake.ts",
          ),
        ).href
      );
      const pairingMod = await import(
        pathToFileURL(
          pathMod.resolve(repoRoot, "src/bridges/user/web/web-pairing.ts"),
        ).href
      );

      const port = Number(params.port);
      const base = `http://127.0.0.1:${String(port)}`;
      const ticket = await handshakeMod.acquireTicket(
        port,
        params.secret,
        params.timeoutMs ?? 3000,
      );
      if (!ticket) {
        throw new Error("acquireTicket returned undefined");
      }

      const nextWithTimeout = async (
        iter: AsyncIterator<{ id?: string | undefined; event: any }>,
        ms: number,
      ) => {
        return await Promise.race([
          iter.next(),
          new Promise<never>((_, reject) => {
            setTimeout(
              () => reject(new Error(`SSE timeout after ${ms}ms`)),
              ms,
            );
          }),
        ]);
      };

      const hostedAbort = new AbortController();
      const opened = await eventStreamMod.openEventStream({
        url: `${base}${eventStreamMod.EVENTS_PATH}`,
        headers: {
          origin: hostedMod.HOSTED_DASHBOARD_ORIGIN,
          [eventStreamMod.TICKET_HEADER]: ticket,
        },
        signal: hostedAbort.signal,
      });
      if (!opened.session) {
        throw new Error("hosted stream did not return session header");
      }
      const hostedSession = opened.session;
      const iter1 = opened.events[Symbol.asyncIterator]();

      const firstItem = await nextWithTimeout(iter1, 3000);
      if (firstItem.done || firstItem.value.event.kind !== "state_sync") {
        throw new Error(`expected state_sync first, got ${JSON.stringify(firstItem)}`);
      }
      if (firstItem.value.id !== undefined) {
        throw new Error(`state_sync must omit id, got ${firstItem.value.id}`);
      }
      if ("deliveryQueues" in firstItem.value.event.state) {
        throw new Error("state_sync state must omit deliveryQueues");
      }

      const hostedHeaders = {
        "content-type": "application/json",
        origin: hostedMod.HOSTED_DASHBOARD_ORIGIN,
        [eventStreamMod.SESSION_HEADER]: hostedSession,
      };
      const createRes = await fetch(`${base}/api/action`, {
        method: "POST",
        headers: hostedHeaders,
        body: JSON.stringify({
          action: "create_room",
          name: "ts-interop-room",
          type: "public",
        }),
      });
      if (createRes.status !== 200) {
        throw new Error(`hosted create_room status ${createRes.status}`);
      }
      const createJson = await createRes.json();
      if (createJson.isError) {
        throw new Error(`hosted create_room isError: ${JSON.stringify(createJson)}`);
      }

      let lastId: string | undefined;
      let createdRoomId: string | undefined;
      for (;;) {
        const item = await nextWithTimeout(iter1, 3000);
        if (item.done) {
          throw new Error("hosted stream ended before room_upsert");
        }
        const ev = item.value;
        if (
          ev.event.kind === "state_patch" &&
          ev.event.patch.type === "room_upsert" &&
          ev.event.patch.room.name === "ts-interop-room"
        ) {
          lastId = ev.id;
          createdRoomId = ev.event.patch.room.id;
          break;
        }
      }
      if (!lastId || !/^[0-9a-f]{16}\.\d+$/u.test(lastId) || !createdRoomId) {
        throw new Error(`unexpected patch metadata: lastId=${lastId} roomId=${createdRoomId}`);
      }

      const sendRes = await fetch(`${base}/api/action`, {
        method: "POST",
        headers: hostedHeaders,
        body: JSON.stringify({
          action: "send",
          target: createdRoomId,
          content: "hello-from-ts-hosted",
        }),
      });
      const sendJson = await sendRes.json();
      if (sendRes.status !== 200 || sendJson.isError) {
        throw new Error(`hosted send failed: ${sendRes.status} ${JSON.stringify(sendJson)}`);
      }

      const msgsRes = await fetch(
        `${base}/api/rooms/${encodeURIComponent(createdRoomId)}/messages`,
        {
          headers: {
            origin: hostedMod.HOSTED_DASHBOARD_ORIGIN,
            [eventStreamMod.SESSION_HEADER]: hostedSession,
          },
        },
      );
      if (msgsRes.status !== 200) {
        throw new Error(`hosted GET room messages failed: ${msgsRes.status}`);
      }
      const msgs = (await msgsRes.json()) as { content: string }[];
      if (!msgs.some((m) => m.content === "hello-from-ts-hosted")) {
        throw new Error(`hosted messages missing hello-from-ts-hosted: ${JSON.stringify(msgs)}`);
      }

      // Rotate pairing secret via TS helper: hosted SSE stream must end and stale session must 403.
      pairingMod.rotatePairingSecret(params.pairingDir);
      let rotatedStreamEnded = false;
      for (;;) {
        const nextEv = await nextWithTimeout(iter1, 3000);
        if (nextEv.done) {
          rotatedStreamEnded = true;
          break;
        }
      }

      const staleRes = await fetch(`${base}/api/action`, {
        method: "POST",
        headers: hostedHeaders,
        body: JSON.stringify({ action: "list_rooms" }),
      });

      // Disconnect + resume test over loopback with Last-Event-ID.
      const awayRes = await fetch(`${base}/api/action`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "create_room",
          name: "ts-interop-while-away",
          type: "public",
        }),
      });
      if (awayRes.status !== 200) {
        throw new Error(`loopback away create_room status ${awayRes.status}`);
      }

      const resumeAbort = new AbortController();
      const resumed = await eventStreamMod.openEventStream({
        url: `${base}${eventStreamMod.EVENTS_PATH}`,
        lastEventId: lastId,
        signal: resumeAbort.signal,
      });
      const iter2 = resumed.events[Symbol.asyncIterator]();
      let sawStateSyncOnResume = false;
      let sawAwayRoomReplay = false;
      const resumeDeadline = Date.now() + 2000;
      while (Date.now() < resumeDeadline) {
        const item = await nextWithTimeout(iter2, 2000);
        if (item.done) break;
        if (item.value.event.kind === "state_sync") {
          sawStateSyncOnResume = true;
        }
        if (
          item.value.event.kind === "state_patch" &&
          item.value.event.patch.type === "room_upsert" &&
          item.value.event.patch.room.name === "ts-interop-while-away"
        ) {
          sawAwayRoomReplay = true;
          break;
        }
      }
      resumeAbort.abort();
      await iter2.return?.(undefined);

      return {
        hasSession: true,
        roomId: createdRoomId,
        lastId,
        rotatedStreamEnded,
        staleSessionStatus: staleRes.status,
        sawStateSyncOnResume,
        sawAwayRoomReplay,
      };
    }
    case "https_test_server_start": {
      const keyPem = String(params.keyPem);
      const certPem = String(params.certPem);
      const latestVersion = String(params.latestVersion);
      const vksKeys = (params.vksKeys ?? {}) as Record<string, string>;
      const id = `https-${nextHttpsHandle++}`;
      const server = https.createServer({ key: keyPem, cert: certPem }, (req, res) => {
        const reqPath = (req.url ?? "/").split("?")[0] ?? "/";
        const addr = server.address();
        const srvPort = typeof addr === "object" && addr ? addr.port : 0;
        if (reqPath === "/agent-comms/latest") {
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ name: "agent-comms", version: latestVersion }));
          return;
        }
        if (reqPath === "/redirect") {
          res.writeHead(302, { Location: "/agent-comms/latest" });
          res.end();
          return;
        }
        if (reqPath === "/downgrade") {
          res.writeHead(302, { Location: `http://127.0.0.1:${srvPort}/agent-comms/latest` });
          res.end();
          return;
        }
        if (reqPath.startsWith("/vks/v1/by-fingerprint/")) {
          const fp = reqPath.slice("/vks/v1/by-fingerprint/".length);
          const armored = vksKeys[fp];
          if (armored !== undefined) {
            res.writeHead(200, { "Content-Type": "text/plain; charset=utf-8" });
            res.end(armored);
          } else {
            res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
            res.end("not found");
          }
          return;
        }
        res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
        res.end("not found");
      });
      await new Promise<void>((resolve, reject) => {
        server.once("error", reject);
        server.listen(0, "127.0.0.1", () => resolve());
      });
      const addr = server.address();
      if (!addr || typeof addr === "string") {
        throw new Error("https server missing bound TCP port");
      }
      httpsServers.set(id, server);
      return { id, port: addr.port };
    }
    case "https_test_server_stop": {
      const id = String(params.id);
      const srv = httpsServers.get(id);
      if (srv) {
        httpsServers.delete(id);
        srv.closeAllConnections?.();
        await new Promise<void>((resolve) => srv.close(() => resolve()));
      }
      return { ok: true };
    }
    case "cc_peer_start": {
      const id = `ccpeer-${nextCcPeerHandle++}`;
      const messages: unknown[] = [];
      const receipts: unknown[] = [];
      const idles: unknown[] = [];
      const peer = await CcPeer.create({
        name: params.name,
        homeDir: params.homeDir,
        socketDir: params.socketDir,
        ...(params.kind ? { kind: params.kind } : {}),
        ...(params.sessionId ? { sessionId: params.sessionId } : {}),
      });
      peer.on("message", (msg: unknown) => messages.push(msg));
      peer.on("receipt", (rec: unknown) => receipts.push(rec));
      peer.on("idle", (idle: unknown) => idles.push(idle));
      ccPeers.set(id, { peer, messages, receipts, idles });
      return {
        id,
        pid: process.pid,
        socketPath: path.join(String(params.socketDir), `${process.pid}.sock`),
      };
    }
    case "cc_peer_roster": {
      const entry = ccPeers.get(String(params.id));
      if (!entry) throw new Error(`unknown ccPeer handle ${String(params.id)}`);
      return await entry.peer.roster();
    }
    case "cc_peer_send": {
      const entry = ccPeers.get(String(params.id));
      if (!entry) throw new Error(`unknown ccPeer handle ${String(params.id)}`);
      return await entry.peer.send(params.target, String(params.body), params.options ?? {});
    }
    case "cc_peer_subscribe_idle": {
      const entry = ccPeers.get(String(params.id));
      if (!entry) throw new Error(`unknown ccPeer handle ${String(params.id)}`);
      return await entry.peer.subscribeIdle(params.target);
    }
    case "cc_peer_take_events": {
      const entry = ccPeers.get(String(params.id));
      if (!entry) throw new Error(`unknown ccPeer handle ${String(params.id)}`);
      return {
        messages: [...entry.messages],
        receipts: [...entry.receipts],
        idles: [...entry.idles],
      };
    }
    case "cc_peer_stop": {
      const id = String(params.id);
      const entry = ccPeers.get(id);
      if (entry) {
        ccPeers.delete(id);
        await entry.peer.stop().catch(() => undefined);
      }
      return { ok: true };
    }
    case "cc_peer_patch_version": {
      const regFile = path.join(
        String(params.homeDir),
        ".claude",
        "sessions",
        `${Number(params.pid)}.json`,
      );
      const data = JSON.parse(fs.readFileSync(regFile, "utf8")) as Record<string, unknown>;
      data.version = params.version;
      if (params.cwd !== undefined) {
        data.cwd = params.cwd;
      }
      if (params.clearCcPeerVersion) {
        delete data.ccPeerVersion;
      }
      fs.writeFileSync(regFile, JSON.stringify(data));
      return { ok: true };
    }
    case "store_attach_delivery_log": {
      const handle = String(params.handle);
      const autoAccept = params.autoAcceptRoomJoins === true;
      const store = getStore(handle);
      const log: unknown[] = [];
      storeDeliveries.set(handle, log);
      store.onDelivery = (_targetId, event) => {
        log.push(event);
        if (autoAccept && event.type === "room_join_request") {
          store.acceptRoomJoin(event.room, event.requesterId);
        }
      };
      return { ok: true };
    }
    case "store_take_deliveries": {
      const handle = String(params.handle);
      const log = storeDeliveries.get(handle);
      return log ? log.splice(0, log.length) : [];
    }
    case "tool_dm_start": {
      const store = getStore(params.handle);
      const tool = new CommsTool(store);
      const taskId = `task-${nextPendingTool++}`;
      const p = tool.handle(
        { agentId: store.peerId, harness: "ts", cwd: "/tmp/ts", pid: process.pid },
        { action: "dm", target: String(params.target), content: String(params.content) },
      );
      pendingTools.set(taskId, p);
      return { taskId };
    }
    case "tool_dm_await": {
      const taskId = String(params.taskId);
      const p = pendingTools.get(taskId);
      if (!p) throw new Error(`unknown pending tool task: ${taskId}`);
      pendingTools.delete(taskId);
      return await p;
    }
    case "join_room_start": {
      const store = getStore(params.handle);
      const taskId = `task-${nextPendingTool++}`;
      pendingTools.set(taskId, store.joinRoom(String(params.roomId), store.peerId));
      return { taskId };
    }
    case "join_room_await": {
      const taskId = String(params.taskId);
      const p = pendingTools.get(taskId);
      if (!p) throw new Error(`unknown pending join task: ${taskId}`);
      pendingTools.delete(taskId);
      return await p;
    }
    case "shutdown_store": {
      const store = getStore(params.handle);
      await store.shutdown();
      stores.delete(params.handle);
      storeDeliveries.delete(String(params.handle));
      return { ok: true };
    }
    case "shutdown_all": {
      for (const [, entry] of [...ccPeers.entries()]) {
        await entry.peer.stop().catch(() => undefined);
      }
      ccPeers.clear();
      for (const [, srv] of [...httpsServers.entries()]) {
        srv.closeAllConnections?.();
        await new Promise<void>((resolve) => srv.close(() => resolve()));
      }
      httpsServers.clear();
      for (const [, wb] of [...webBeacons.entries()]) {
        wb.stop();
      }
      webBeacons.clear();
      for (const [, backend] of [...mdnsBackends.entries()]) {
        await backend.stop().catch(() => undefined);
      }
      mdnsBackends.clear();
      for (const [, entry] of [...stores.entries()]) {
        await entry.store.shutdown().catch(() => undefined);
      }
      stores.clear();
      storeDeliveries.clear();
      pendingTools.clear();
      for (const [, hub] of [...hubs.entries()]) {
        await hub.close().catch(() => undefined);
      }
      hubs.clear();
      return { ok: true };
    }
    default:
      throw new Error(`unknown command: ${cmd}`);
  }
}

const rl = readline.createInterface({
  input: process.stdin,
  crlfDelay: Infinity,
});

rl.on("line", (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let parsed: { id: number; cmd: string; params?: Record<string, any> };
  try {
    parsed = JSON.parse(trimmed);
  } catch (err) {
    process.stderr.write(`invalid json line: ${String(err)}\n`);
    return;
  }
  const { id, cmd, params = {} } = parsed;
  void handleCommand(cmd, params)
    .then((res) => respond(id, res))
    .catch((err) => respondError(id, err));
});

rl.on("close", () => {
  void (async () => {
    for (const [, entry] of [...ccPeers.entries()]) {
      await entry.peer.stop().catch(() => undefined);
    }
    for (const [, srv] of [...httpsServers.entries()]) {
      srv.closeAllConnections?.();
      await new Promise<void>((resolve) => srv.close(() => resolve()));
    }
    for (const [, wb] of [...webBeacons.entries()]) {
      wb.stop();
    }
    for (const [, backend] of [...mdnsBackends.entries()]) {
      await backend.stop().catch(() => undefined);
    }
    for (const [, entry] of stores.entries()) {
      await entry.store.shutdown().catch(() => undefined);
    }
    for (const [, hub] of hubs.entries()) {
      await hub.close().catch(() => undefined);
    }
    process.exit(0);
  })();
});
"#;

struct TempScriptGuard {
    path: PathBuf,
}

impl Drop for TempScriptGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

type PendingReplies = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct TsDriver {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: PendingReplies,
    next_id: AtomicU64,
    _script_guard: TempScriptGuard,
}

impl Drop for TsDriver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl TsDriver {
    fn spawn(repo_root: &Path, tsx_bin: &Path) -> Self {
        let seq = NEXT_SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
        let script_path = std::env::temp_dir().join(format!(
            "agent-comms-ts-interop-{}-{seq}.mts",
            std::process::id()
        ));
        std::fs::write(&script_path, TS_HELPER_SOURCE).expect("write ts interop helper");
        let guard = TempScriptGuard {
            path: script_path.clone(),
        };

        let mut child = Command::new(tsx_bin)
            .arg(&script_path)
            .arg(repo_root)
            .current_dir(repo_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn tsx helper");

        let stdin = Arc::new(Mutex::new(child.stdin.take().expect("child stdin")));
        let stdout = child.stdout.take().expect("child stdout");
        let pending: PendingReplies = Arc::new(Mutex::new(HashMap::new()));
        let pending_reader = Arc::clone(&pending);

        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(id) = val.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let outcome = if val.get("ok").and_then(Value::as_bool) == Some(true) {
                    Ok(val.get("result").cloned().unwrap_or(Value::Null))
                } else {
                    Err(val
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown ts helper error")
                        .to_owned())
                };
                if let Some(tx) = pending_reader.lock().unwrap().remove(&id) {
                    let _ = tx.send(outcome);
                }
            }
            for (_, tx) in pending_reader.lock().unwrap().drain() {
                let _ = tx.send(Err("tsx helper stdout closed".to_owned()));
            }
        });

        Self {
            child,
            stdin,
            pending,
            next_id: AtomicU64::new(1),
            _script_guard: guard,
        }
    }

    async fn call(&self, cmd: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let line = serde_json::to_string(&json!({
            "id": id,
            "cmd": cmd,
            "params": params,
        }))
        .expect("serialize ts cmd");
        {
            let mut stdin = self.stdin.lock().unwrap();
            writeln!(stdin, "{line}").map_err(|err| format!("write ts stdin failed: {err}"))?;
            stdin
                .flush()
                .map_err(|err| format!("flush ts stdin failed: {err}"))?;
        }
        tokio::time::timeout(Duration::from_secs(20), rx)
            .await
            .map_err(|_| format!("timed out waiting for ts helper command {cmd}"))?
            .map_err(|_| format!("ts helper channel dropped on command {cmd}"))?
    }
}

fn find_repo_and_tsx() -> Option<(PathBuf, PathBuf)> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent()?.parent()?.parent()?.to_path_buf();
    let tsx_bin = repo_root.join("node_modules/.bin/tsx");
    if tsx_bin.is_file() {
        Some((repo_root, tsx_bin))
    } else {
        None
    }
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    listener.local_addr().expect("addr").port()
}

async fn wait_until<F, Fut>(mut pred: F, what: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if pred().await {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn make_rust_node(
    coordinator_port: u16,
    errors: &Arc<Mutex<Vec<String>>>,
) -> (NativeMeshNode, String) {
    let host = StdHost::new();
    let identity = generate_identity(&host).expect("generate_identity");
    let peer_hex = hex_encode_lower(&identity.device_id);
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        ..MeshNodeOptions::default()
    };
    cfg.enable_gossip_interval = false;
    let err_log = Arc::clone(errors);
    let callbacks = NativeMeshCallbacks {
        on_error: Some(Arc::new(move |msg| {
            err_log.lock().unwrap().push(msg.to_owned());
        })),
        ..NativeMeshCallbacks::default()
    };
    let node = NativeMeshNode::new(cfg, callbacks).expect("NativeMeshNode::new");
    (node, peer_hex)
}

fn make_rust_hub_node(
    coordinator_port: u16,
    hub_url: String,
    errors: &Arc<Mutex<Vec<String>>>,
) -> (NativeMeshNode, String) {
    let host = StdHost::new();
    let identity = generate_identity(&host).expect("generate_identity");
    let peer_hex = hex_encode_lower(&identity.device_id);
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        hub_url: Some(hub_url),
        ..MeshNodeOptions::default()
    };
    cfg.relay_listen_host = "127.0.0.1".to_owned();
    cfg.presence_readvertise_interval_ms = 300;
    cfg.enable_gossip_interval = true;
    cfg.hub_link_poll_interval_ms = 100;
    let err_log = Arc::clone(errors);
    let callbacks = NativeMeshCallbacks {
        on_error: Some(Arc::new(move |msg| {
            err_log.lock().unwrap().push(msg.to_owned());
        })),
        ..NativeMeshCallbacks::default()
    };
    let node = NativeMeshNode::new(cfg, callbacks).expect("NativeMeshNode::new");
    (node, peer_hex)
}

#[tokio::test]
async fn direction_a_rust_coordinator_accepts_ts_joiner_gossip_and_remote_connections() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping ts_interop Direction A: node_modules/.bin/tsx not present");
        return;
    };

    let coord_port = free_port().await;
    let errors_a = Arc::new(Mutex::new(Vec::new()));
    let (rust_coord, rust_id) = make_rust_node(coord_port, &errors_a);
    rust_coord.init().await.expect("rust init");
    assert!(rust_coord.is_coordinator());
    wait_until(
        || async { rust_coord.holds_coordinator_role() },
        "rust role claim",
    )
    .await;

    rust_coord
        .register_agent(&RegisterAgentInput {
            name: "rust-alice".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/rust-alice".to_owned(),
            pid: 3101.0,
            visibility: Visibility::Visible,
            tags: vec!["rust".to_owned()],
        })
        .await
        .expect("reg rust-alice");
    let rust_lobby = rust_coord
        .create_room("rust-lobby", RoomType::Public, &rust_id, "Rust host lobby")
        .await
        .expect("create rust-lobby");
    rust_coord
        .send_room_message(&rust_lobby.id, &rust_id, "hello from rust", None, None)
        .await
        .expect("send rust greeting");

    let obs_listener_id = rust_coord
        .add_listener("127.0.0.1", 0, ListenerPolicy::Observe)
        .await
        .expect("add observe listener");
    let obs_port = rust_coord
        .list_listeners()
        .into_iter()
        .find(|l| l.id == obs_listener_id)
        .expect("observe listener present")
        .port;

    let driver = Arc::new(TsDriver::spawn(&repo_root, &tsx_bin));

    // TS joiner connects to Rust coordinator.
    let ts_joiner = driver
        .call("create_store", json!({ "coordinatorPort": coord_port }))
        .await
        .expect("create ts joiner");
    let ts_joiner_handle = ts_joiner["handle"].as_str().unwrap().to_owned();
    let ts_joiner_id = ts_joiner["peerId"].as_str().unwrap().to_owned();

    let ts_init = driver
        .call("init", json!({ "handle": ts_joiner_handle }))
        .await
        .expect("ts joiner init");
    assert_eq!(ts_init["isCoordinator"].as_bool(), Some(false));
    assert_eq!(ts_init["hasCoordinatorConnection"].as_bool(), Some(true));
    assert_eq!(
        ts_init["coordinatorPeerId"].as_str(),
        Some(rust_id.as_str())
    );

    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_joiner_handle,
                "name": "ts-bob",
                "visibility": "visible",
                "tags": ["ts"]
            }),
        )
        .await
        .expect("register ts-bob");

    // Bidirectional convergence + room/message sync over real TLS.
    wait_until(
        || async {
            rust_coord
                .list_agents(&rust_id)
                .iter()
                .any(|a| a.id == ts_joiner_id && a.name == "ts-bob")
        },
        "Rust sees ts-bob via TLS state sync",
    )
    .await;

    wait_until(
        || {
            let driver = Arc::clone(&driver);
            let h = ts_joiner_handle.clone();
            let rid = rust_id.clone();
            let room_id = rust_lobby.id.clone();
            async move {
                let Ok(agents) = driver.call("list_agents", json!({ "handle": h })).await else {
                    return false;
                };
                let saw_rust = agents.as_array().is_some_and(|arr| {
                    arr.iter()
                        .any(|a| a.get("id").and_then(Value::as_str) == Some(rid.as_str()))
                });
                let Ok(msgs) = driver
                    .call(
                        "read_room_messages",
                        json!({ "handle": h, "roomId": room_id }),
                    )
                    .await
                else {
                    return false;
                };
                let saw_msg = msgs.as_array().is_some_and(|arr| {
                    arr.iter().any(|m| {
                        m.get("content").and_then(Value::as_str) == Some("hello from rust")
                    })
                });
                saw_rust && saw_msg
            }
        },
        "TS sees rust-alice and rust-lobby message",
    )
    .await;

    // TS creates a room -> Rust receives state_update.
    let ts_room = driver
        .call(
            "create_room",
            json!({
                "handle": ts_joiner_handle,
                "name": "ts-room",
                "type": "public",
                "description": "from TS"
            }),
        )
        .await
        .expect("ts create_room");
    let ts_room_id = ts_room["id"].as_str().unwrap().to_owned();
    wait_until(
        || async { rust_coord.get_room(&ts_room_id).is_some() },
        "Rust receives TS-created room",
    )
    .await;

    // Verify gossip presence propagation + version.get Rust -> TS.
    driver
        .call(
            "update_agent_status",
            json!({ "handle": ts_joiner_handle, "status": "busy" }),
        )
        .await
        .expect("ts update busy status");
    wait_until(
        || async {
            rust_coord
                .get_agent(&ts_joiner_id)
                .is_some_and(|a| a.status == agent_comms_types::AgentStatus::Busy)
                && rust_coord.list_known_device_ids().contains(&ts_joiner_id)
        },
        "Rust receives TS status update and gossip advert",
    )
    .await;
    let ver = rust_coord.query_version(&ts_joiner_id).await;
    assert!(matches!(ver, ManageOutcome::Ok(_)));

    // Remote accept: TS caller calls connectToRemote against Rust's observe listener -> accepted.
    let ts_remote_acc = driver
        .call(
            "create_store",
            json!({ "coordinatorPort": free_port().await }),
        )
        .await
        .expect("create ts_remote_acc");
    let acc_handle = ts_remote_acc["handle"].as_str().unwrap().to_owned();
    let acc_id = ts_remote_acc["peerId"].as_str().unwrap().to_owned();
    driver
        .call("start_data_server_only", json!({ "handle": acc_handle }))
        .await
        .expect("start data server acc");

    let connect_acc_fut = driver.call(
        "connect_to_remote",
        json!({ "handle": acc_handle, "host": "127.0.0.1", "port": obs_port }),
    );
    let rust_acc_ref = rust_coord.clone();
    let acc_id_wait = acc_id.clone();
    let accept_side = async move {
        wait_until(
            || async {
                rust_acc_ref
                    .list_pending_connections()
                    .iter()
                    .any(|p| p.peer_id == acc_id_wait)
            },
            "Rust observes TS remote connect_request",
        )
        .await;
        rust_acc_ref
            .accept_connection(&acc_id_wait)
            .await
            .expect("accept TS remote");
    };
    let (acc_res, ()) = tokio::join!(connect_acc_fut, accept_side);
    acc_res.expect("TS connectToRemote accepted by Rust");

    // Remote reject: TS caller calls connectToRemote against Rust's observe listener -> rejected with reason.
    let ts_remote_rej = driver
        .call(
            "create_store",
            json!({ "coordinatorPort": free_port().await }),
        )
        .await
        .expect("create ts_remote_rej");
    let rej_handle = ts_remote_rej["handle"].as_str().unwrap().to_owned();
    let rej_id = ts_remote_rej["peerId"].as_str().unwrap().to_owned();
    driver
        .call("start_data_server_only", json!({ "handle": rej_handle }))
        .await
        .expect("start data server rej");

    let connect_rej_fut = driver.call(
        "connect_to_remote",
        json!({ "handle": rej_handle, "host": "127.0.0.1", "port": obs_port }),
    );
    let rust_rej_ref = rust_coord.clone();
    let rej_id_wait = rej_id.clone();
    let reject_side = async move {
        wait_until(
            || async {
                rust_rej_ref
                    .list_pending_connections()
                    .iter()
                    .any(|p| p.peer_id == rej_id_wait)
            },
            "Rust observes TS remote reject request",
        )
        .await;
        rust_rej_ref
            .reject_connection(&rej_id_wait, "denied-by-rust")
            .await
            .expect("reject TS remote");
    };
    let (rej_res, ()) = tokio::join!(connect_rej_fut, reject_side);
    let rej_err = rej_res.expect_err("TS connectToRemote must reject");
    assert!(
        rej_err.contains("denied-by-rust"),
        "expected denied-by-rust, got: {rej_err}"
    );

    let _ = driver.call("shutdown_all", json!({})).await;
    rust_coord.shutdown().await;
}

#[tokio::test]
async fn direction_b_ts_coordinator_accepts_rust_joiner_queries_and_remote_connections() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping ts_interop Direction B: node_modules/.bin/tsx not present");
        return;
    };

    let coord_port = free_port().await;
    let driver = Arc::new(TsDriver::spawn(&repo_root, &tsx_bin));

    // TS starts as coordinator on ephemeral port.
    let ts_coord = driver
        .call("create_store", json!({ "coordinatorPort": coord_port }))
        .await
        .expect("create ts_coord");
    let ts_coord_handle = ts_coord["handle"].as_str().unwrap().to_owned();
    let ts_coord_id = ts_coord["peerId"].as_str().unwrap().to_owned();

    let coord_init = driver
        .call("init", json!({ "handle": ts_coord_handle }))
        .await
        .expect("ts_coord init");
    assert_eq!(coord_init["isCoordinator"].as_bool(), Some(true));

    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_coord_handle,
                "name": "ts-coord",
                "visibility": "visible"
            }),
        )
        .await
        .expect("reg ts-coord");
    let ts_room = driver
        .call(
            "create_room",
            json!({
                "handle": ts_coord_handle,
                "name": "ts-lobby",
                "type": "public",
                "description": "TS coordinator room"
            }),
        )
        .await
        .expect("ts create_room");
    let ts_room_id = ts_room["id"].as_str().unwrap().to_owned();
    driver
        .call(
            "send_room_message",
            json!({
                "handle": ts_coord_handle,
                "roomId": ts_room_id,
                "content": "hello from ts coordinator"
            }),
        )
        .await
        .expect("ts send message");

    let obs_res = driver
        .call(
            "add_listener",
            json!({
                "handle": ts_coord_handle,
                "host": "127.0.0.1",
                "port": 0,
                "policy": "observe"
            }),
        )
        .await
        .expect("ts add_listener");
    let ts_obs_port = obs_res["port"].as_u64().unwrap() as u16;

    // Rust joiner dials TS coordinator.
    let errors_r = Arc::new(Mutex::new(Vec::new()));
    let (rust_joiner, rust_id) = make_rust_node(coord_port, &errors_r);
    rust_joiner.init().await.expect("rust joiner init");
    assert!(!rust_joiner.is_coordinator());
    assert!(rust_joiner.has_coordinator_connection());
    assert_eq!(
        rust_joiner.coordinator_peer_id().as_deref(),
        Some(ts_coord_id.as_str())
    );

    rust_joiner
        .register_agent(&RegisterAgentInput {
            name: "rust-bob".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/rust-bob".to_owned(),
            pid: 3202.0,
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg rust-bob");

    wait_until(
        || async {
            rust_joiner
                .list_agents(&rust_id)
                .iter()
                .any(|a| a.id == ts_coord_id && a.name == "ts-coord")
                && rust_joiner
                    .read_room_messages(&ts_room_id, None)
                    .map(|msgs| {
                        msgs.iter()
                            .any(|m| m.content == "hello from ts coordinator")
                    })
                    .unwrap_or(false)
        },
        "Rust sees TS coordinator agent and room message",
    )
    .await;

    // Bidirectional room sync + wire join + room.send: Rust creates a room, TS joins, Rust sends, TS receives it.
    let rust_room = rust_joiner
        .create_room(
            "rust-joiner-room",
            RoomType::Public,
            &rust_id,
            "from Rust joiner",
        )
        .await
        .expect("rust create room");

    wait_until(
        || {
            let driver = Arc::clone(&driver);
            let h = ts_coord_handle.clone();
            let room_id = rust_room.id.clone();
            async move {
                driver
                    .call("get_room", json!({ "handle": h, "roomId": room_id }))
                    .await
                    .is_ok_and(|v| !v.is_null())
            }
        },
        "TS coordinator sees rust-joiner-room",
    )
    .await;

    let join_task_id = driver
        .call(
            "join_room_start",
            json!({ "handle": ts_coord_handle, "roomId": rust_room.id }),
        )
        .await
        .expect("start ts join_room")["taskId"]
        .as_str()
        .unwrap()
        .to_owned();

    wait_until(
        || async {
            rust_joiner
                .list_pending_room_joins()
                .iter()
                .any(|j| j.room_path == rust_room.id && j.requester_id == ts_coord_id)
        },
        "Rust sees pending room.join from TS coordinator",
    )
    .await;
    rust_joiner
        .accept_room_join(&rust_room.id, &ts_coord_id)
        .expect("accept ts join");

    driver
        .call("join_room_await", json!({ "taskId": join_task_id }))
        .await
        .expect("ts join_room resolves");

    wait_until(
        || async {
            rust_joiner
                .get_room(&rust_room.id)
                .is_some_and(|r| r.members.iter().any(|m| m == &ts_coord_id))
        },
        "Rust records TS coordinator as room member",
    )
    .await;

    rust_joiner
        .send_room_message(
            &rust_room.id,
            &rust_id,
            "message from rust joiner",
            None,
            None,
        )
        .await
        .expect("rust send message");

    wait_until(
        || {
            let driver = Arc::clone(&driver);
            let h = ts_coord_handle.clone();
            let rid = rust_id.clone();
            let room_id = rust_room.id.clone();
            async move {
                let Ok(agents) = driver.call("list_agents", json!({ "handle": h })).await else {
                    return false;
                };
                let saw_rust = agents.as_array().is_some_and(|arr| {
                    arr.iter()
                        .any(|a| a.get("id").and_then(Value::as_str) == Some(rid.as_str()))
                });
                let Ok(msgs) = driver
                    .call(
                        "read_room_messages",
                        json!({ "handle": h, "roomId": room_id }),
                    )
                    .await
                else {
                    return false;
                };
                let saw_msg = msgs.as_array().is_some_and(|arr| {
                    arr.iter().any(|m| {
                        m.get("content").and_then(Value::as_str) == Some("message from rust joiner")
                    })
                });
                saw_rust && saw_msg
            }
        },
        "TS coordinator receives Rust joiner agent, room, and message",
    )
    .await;

    // query_version from Rust joiner to TS coordinator succeeds.
    let ver = rust_joiner.query_version(&ts_coord_id).await;
    assert!(matches!(ver, ManageOutcome::Ok(_)));

    // Rust connect_to_remote accepted by TS addListener.
    let err_acc = Arc::new(Mutex::new(Vec::new()));
    let (rust_acc, rust_acc_id) = make_rust_node(free_port().await, &err_acc);
    rust_acc.init().await.expect("rust_acc init");
    let connect_acc = rust_acc.connect_to_remote("127.0.0.1", ts_obs_port, "rust-acc", "");
    let driver_acc = Arc::clone(&driver);
    let h_acc = ts_coord_handle.clone();
    let id_acc_wait = rust_acc_id.clone();
    let ts_accept_side = async move {
        wait_until(
            || {
                let d = Arc::clone(&driver_acc);
                let h = h_acc.clone();
                let target = id_acc_wait.clone();
                async move {
                    let Ok(list) = d
                        .call("list_pending_connections", json!({ "handle": h }))
                        .await
                    else {
                        return false;
                    };
                    list.as_array().is_some_and(|arr| {
                        arr.iter().any(|e| {
                            e.get("peerId").and_then(Value::as_str) == Some(target.as_str())
                        })
                    })
                }
            },
            "TS observes rust-acc pending",
        )
        .await;
        driver_acc
            .call(
                "accept_connection",
                json!({ "handle": h_acc, "connectionId": id_acc_wait }),
            )
            .await
            .expect("TS accept_connection");
    };
    let (acc_outcome, ()) = tokio::join!(connect_acc, ts_accept_side);
    acc_outcome.expect("Rust connect_to_remote accepted by TS");

    // Rust connect_to_remote rejected by TS addListener with custom reason.
    let err_rej = Arc::new(Mutex::new(Vec::new()));
    let (rust_rej, rust_rej_id) = make_rust_node(free_port().await, &err_rej);
    rust_rej.init().await.expect("rust_rej init");
    let connect_rej = rust_rej.connect_to_remote("127.0.0.1", ts_obs_port, "rust-rej", "");
    let driver_rej = Arc::clone(&driver);
    let h_rej = ts_coord_handle.clone();
    let id_rej_wait = rust_rej_id.clone();
    let ts_reject_side = async move {
        wait_until(
            || {
                let d = Arc::clone(&driver_rej);
                let h = h_rej.clone();
                let target = id_rej_wait.clone();
                async move {
                    let Ok(list) = d
                        .call("list_pending_connections", json!({ "handle": h }))
                        .await
                    else {
                        return false;
                    };
                    list.as_array().is_some_and(|arr| {
                        arr.iter().any(|e| {
                            e.get("peerId").and_then(Value::as_str) == Some(target.as_str())
                        })
                    })
                }
            },
            "TS observes rust-rej pending",
        )
        .await;
        driver_rej
            .call(
                "reject_connection",
                json!({
                    "handle": h_rej,
                    "connectionId": id_rej_wait,
                    "reason": "denied-by-ts"
                }),
            )
            .await
            .expect("TS reject_connection");
    };
    let (rej_outcome, ()) = tokio::join!(connect_rej, ts_reject_side);
    let rej_reason = rej_outcome.expect_err("Rust connect_to_remote must reject");
    assert_eq!(rej_reason, "denied-by-ts");

    rust_acc.shutdown().await;
    rust_rej.shutdown().await;
    rust_joiner.shutdown().await;
    let _ = driver.call("shutdown_all", json!({})).await;
}

async fn wait_hub_connections(driver: &Arc<TsDriver>, hub_handle: &str, expected: u64, what: &str) {
    wait_until(
        || {
            let d = Arc::clone(driver);
            let h = hub_handle.to_owned();
            async move {
                let Ok(res) = d.call("hub_connection_count", json!({ "handle": h })).await else {
                    return false;
                };
                res["count"].as_u64() == Some(expected)
            }
        },
        what,
    )
    .await;
}

async fn wait_ts_sees_agent(driver: &Arc<TsDriver>, handle: &str, target_id: &str, what: &str) {
    wait_until(
        || {
            let d = Arc::clone(driver);
            let h = handle.to_owned();
            let target = target_id.to_owned();
            async move {
                let Ok(list) = d.call("list_agents", json!({ "handle": h })).await else {
                    return false;
                };
                list.as_array().is_some_and(|arr| {
                    arr.iter()
                        .any(|a| a["id"].as_str() == Some(target.as_str()))
                })
            }
        },
        what,
    )
    .await;
}

fn assert_rust_query_version_ok(outcome: ManageOutcome, label: &str) {
    match outcome {
        ManageOutcome::Ok(ok) => match ok.extra.get(&"version".to_owned()) {
            Some(CborValue::Text(v)) if !v.is_empty() => {}
            other => panic!("{label}: expected non-empty version text, got {other:?}"),
        },
        ManageOutcome::Error(err) => panic!("{label}: query_version failed: {err:?}"),
    }
}

#[tokio::test]
async fn rust_and_ts_interop_over_ts_public_hub() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping rust_and_ts_interop_over_ts_public_hub: tsx not present");
        return;
    };

    let driver = Arc::new(TsDriver::spawn(&repo_root, &tsx_bin));
    let hub = driver
        .call("start_hub", json!({}))
        .await
        .expect("start TS public hub");
    let hub_handle = hub["handle"].as_str().unwrap().to_owned();
    let hub_url = hub["url"].as_str().unwrap().to_owned();

    let machine_a_port = free_port().await;
    let machine_b_port = free_port().await;
    let errors_r = Arc::new(Mutex::new(Vec::new()));
    let (r1, r1_id) = make_rust_hub_node(machine_a_port, hub_url.clone(), &errors_r);

    let t1 = driver
        .call(
            "create_store",
            json!({
                "coordinatorPort": machine_b_port,
                "hubUrl": hub_url,
                "presenceReadvertiseIntervalMs": 250
            }),
        )
        .await
        .expect("create t1");
    let t1_handle = t1["handle"].as_str().unwrap().to_owned();
    let t1_id = t1["peerId"].as_str().unwrap().to_owned();

    r1.init().await.expect("r1 init");
    r1.register_agent(&RegisterAgentInput {
        name: "r1-hub".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/r1-hub".to_owned(),
        pid: 4101.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg r1-hub");

    driver
        .call("init", json!({ "handle": t1_handle }))
        .await
        .expect("t1 init");
    driver
        .call(
            "register_agent",
            json!({
                "handle": t1_handle,
                "name": "t1-hub",
                "cwd": "/tmp/t1-hub",
                "pid": 4102
            }),
        )
        .await
        .expect("reg t1-hub");

    r1.add_trusted_gateway(&t1_id).await.expect("r1 trust t1");
    driver
        .call(
            "add_trusted_gateway",
            json!({ "handle": t1_handle, "deviceId": r1_id }),
        )
        .await
        .expect("t1 trust r1");

    wait_hub_connections(&driver, &hub_handle, 2, "public hub holds r1 and t1").await;
    wait_until(
        || async { r1.list_agents(&r1_id).iter().any(|a| a.id == t1_id) },
        "r1 discovers t1 via TS hub",
    )
    .await;
    wait_ts_sees_agent(&driver, &t1_handle, &r1_id, "t1 discovers r1 via TS hub").await;

    let r_ver = r1.query_version(&t1_id).await;
    assert_rust_query_version_ok(r_ver, "Rust -> TS query_version");

    let t_ver = driver
        .call(
            "query_version",
            json!({ "handle": t1_handle, "deviceId": r1_id }),
        )
        .await
        .expect("TS -> Rust query_version");
    let t_ver_str = t_ver["version"].as_str().unwrap_or("");
    assert!(
        !t_ver_str.is_empty(),
        "expected non-empty version from Rust, got {t_ver}"
    );

    let r_trace = r1
        .trace_path_result(&t1_id, Some(10_000))
        .await
        .expect("Rust -> TS trace_path_result");
    assert!(r_trace.local.relayed);
    assert_eq!(r_trace.local.hub_address.as_deref(), Some(hub_url.as_str()));
    assert_eq!(r_trace.remote.as_ref().map(|r| r.relayed), Some(true));
    assert!(
        matches!(r_trace.outcome, ManageOutcome::Ok(_)),
        "expected Ok trace outcome, got {:?}",
        r_trace.outcome
    );

    let t_trace = driver
        .call(
            "mesh_trace",
            json!({ "handle": t1_handle, "deviceId": r1_id, "timeoutMs": 10_000 }),
        )
        .await
        .expect("TS -> Rust mesh_trace");
    assert_eq!(t_trace["local"]["relayed"].as_bool(), Some(true));
    assert_eq!(
        t_trace["local"]["hubAddress"].as_str(),
        Some(hub_url.as_str())
    );
    assert_eq!(t_trace["remote"]["relayed"].as_bool(), Some(true));
    assert_eq!(t_trace["outcome"]["result"].as_str(), Some("ok"));

    let mut ping_params = CanonicalMap::new();
    let _ = ping_params.insert("type".to_owned(), CborValue::Text("ping".to_owned()));
    let r_frame_outcome = r1
        .send_room_request(
            &t1_id,
            ManageCommand {
                verb: CapabilityVerb(FRAME_VERB.to_owned()),
                params: ManageParams::Json(ping_params),
            },
            frame_scope(),
            None,
        )
        .await;
    match r_frame_outcome {
        ManageOutcome::Error(err) => assert_eq!(err.code, "unsupported_verb"),
        other => panic!("expected unsupported_verb from TS for FRAME_VERB, got {other:?}"),
    }

    let t_frame_outcome = driver
        .call(
            "send_hub_frame_verb",
            json!({ "handle": t1_handle, "peerDeviceHex": r1_id }),
        )
        .await
        .expect("TS send_hub_frame_verb");
    assert_eq!(t_frame_outcome["result"].as_str(), Some("error"));
    assert_eq!(t_frame_outcome["code"].as_str(), Some("unsupported_verb"));

    r1.shutdown().await;
    let _ = driver.call("shutdown_all", json!({})).await;
}

#[tokio::test]
async fn rust_coordinator_relay_fronts_ts_store_to_ts_public_hub() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!(
            "skipping rust_coordinator_relay_fronts_ts_store_to_ts_public_hub: tsx not present"
        );
        return;
    };

    let driver = Arc::new(TsDriver::spawn(&repo_root, &tsx_bin));
    let hub = driver
        .call("start_hub", json!({}))
        .await
        .expect("start TS public hub");
    let hub_handle = hub["handle"].as_str().unwrap().to_owned();
    let hub_url = hub["url"].as_str().unwrap().to_owned();

    let machine_a_port = free_port().await;
    let machine_b_port = free_port().await;
    let errors_r = Arc::new(Mutex::new(Vec::new()));
    let (r_coord, r_coord_id) = make_rust_hub_node(machine_a_port, hub_url.clone(), &errors_r);

    let ts_joiner = driver
        .call(
            "create_store",
            json!({
                "coordinatorPort": machine_a_port,
                "hubUrl": hub_url,
                "presenceReadvertiseIntervalMs": 250
            }),
        )
        .await
        .expect("create ts_joiner");
    let ts_joiner_handle = ts_joiner["handle"].as_str().unwrap().to_owned();
    let ts_joiner_id = ts_joiner["peerId"].as_str().unwrap().to_owned();

    let ts_remote = driver
        .call(
            "create_store",
            json!({
                "coordinatorPort": machine_b_port,
                "hubUrl": hub_url,
                "presenceReadvertiseIntervalMs": 250
            }),
        )
        .await
        .expect("create ts_remote");
    let ts_remote_handle = ts_remote["handle"].as_str().unwrap().to_owned();
    let ts_remote_id = ts_remote["peerId"].as_str().unwrap().to_owned();

    r_coord.init().await.expect("r_coord init");
    r_coord
        .register_agent(&RegisterAgentInput {
            name: "r-coord".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/r-coord".to_owned(),
            pid: 4201.0,
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg r-coord");
    r_coord
        .add_trusted_gateway(&ts_remote_id)
        .await
        .expect("r_coord trust ts_remote");

    wait_until(
        || async { r_coord.holds_coordinator_role() && r_coord.relay_offer().is_some() },
        "Rust coordinator claims role and offers relay",
    )
    .await;

    driver
        .call("init", json!({ "handle": ts_joiner_handle }))
        .await
        .expect("ts_joiner init");
    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_joiner_handle,
                "name": "ts-joiner",
                "cwd": "/tmp/ts-joiner",
                "pid": 4202
            }),
        )
        .await
        .expect("reg ts-joiner");
    driver
        .call(
            "add_trusted_gateway",
            json!({ "handle": ts_joiner_handle, "deviceId": ts_remote_id }),
        )
        .await
        .expect("ts_joiner trust ts_remote");

    wait_until(
        || async {
            r_coord.relay_served_connection_count() == 1
                && r_coord.relay_routable_client_count() == 1
        },
        "TS joiner moves behind Rust coordinator relay",
    )
    .await;
    wait_hub_connections(
        &driver,
        &hub_handle,
        1,
        "only Rust coordinator uplink stays on TS public hub",
    )
    .await;

    driver
        .call("init", json!({ "handle": ts_remote_handle }))
        .await
        .expect("ts_remote init");
    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_remote_handle,
                "name": "ts-remote",
                "cwd": "/tmp/ts-remote",
                "pid": 4203
            }),
        )
        .await
        .expect("reg ts-remote");
    driver
        .call(
            "add_trusted_gateway",
            json!({ "handle": ts_remote_handle, "deviceId": r_coord_id }),
        )
        .await
        .expect("ts_remote trust r_coord");
    driver
        .call(
            "add_trusted_gateway",
            json!({ "handle": ts_remote_handle, "deviceId": ts_joiner_id }),
        )
        .await
        .expect("ts_remote trust ts_joiner");

    assert!(r_coord.holds_coordinator_role());
    let rust_relay_url = r_coord
        .relay_offer()
        .expect("r_coord relay offer")
        .into_iter()
        .next()
        .expect("r_coord relay offer URL");
    assert_eq!(r_coord.relay_served_connection_count(), 1);
    assert_eq!(r_coord.relay_routable_client_count(), 1);
    wait_hub_connections(
        &driver,
        &hub_handle,
        2,
        "TS public hub holds Rust coordinator uplink and TS remote",
    )
    .await;

    wait_ts_sees_agent(
        &driver,
        &ts_joiner_handle,
        &ts_remote_id,
        "ts_joiner discovers ts_remote through Rust relay uplink",
    )
    .await;
    wait_ts_sees_agent(
        &driver,
        &ts_remote_handle,
        &ts_joiner_id,
        "ts_remote discovers ts_joiner under own ID through Rust relay uplink",
    )
    .await;

    let j_to_r = driver
        .call(
            "query_version",
            json!({ "handle": ts_joiner_handle, "deviceId": ts_remote_id }),
        )
        .await
        .expect("ts_joiner query_version ts_remote");
    assert!(
        !j_to_r["version"].as_str().unwrap_or("").is_empty(),
        "expected version from ts_remote, got {j_to_r}"
    );
    let r_to_j = driver
        .call(
            "query_version",
            json!({ "handle": ts_remote_handle, "deviceId": ts_joiner_id }),
        )
        .await
        .expect("ts_remote query_version ts_joiner");
    assert!(
        !r_to_j["version"].as_str().unwrap_or("").is_empty(),
        "expected version from ts_joiner, got {r_to_j}"
    );

    let trace = driver
        .call(
            "mesh_trace",
            json!({ "handle": ts_joiner_handle, "deviceId": ts_remote_id, "timeoutMs": 10_000 }),
        )
        .await
        .expect("ts_joiner mesh_trace ts_remote");
    assert_eq!(trace["local"]["relayed"].as_bool(), Some(true));
    assert_eq!(
        trace["local"]["hubAddress"].as_str(),
        Some(rust_relay_url.as_str())
    );
    assert_eq!(trace["remote"]["relayed"].as_bool(), Some(true));
    assert_eq!(trace["outcome"]["result"].as_str(), Some("ok"));

    r_coord.shutdown().await;
    let _ = driver.call("shutdown_all", json!({})).await;
}

#[tokio::test]
async fn ts_coordinator_relay_fronts_rust_store_to_ts_public_hub() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!(
            "skipping ts_coordinator_relay_fronts_rust_store_to_ts_public_hub: tsx not present"
        );
        return;
    };

    let driver = Arc::new(TsDriver::spawn(&repo_root, &tsx_bin));
    let hub = driver
        .call("start_hub", json!({}))
        .await
        .expect("start TS public hub");
    let hub_handle = hub["handle"].as_str().unwrap().to_owned();
    let hub_url = hub["url"].as_str().unwrap().to_owned();

    let machine_a_port = free_port().await;
    let machine_b_port = free_port().await;

    let ts_coord = driver
        .call(
            "create_store",
            json!({
                "coordinatorPort": machine_a_port,
                "hubUrl": hub_url,
                "presenceReadvertiseIntervalMs": 250
            }),
        )
        .await
        .expect("create ts_coord");
    let ts_coord_handle = ts_coord["handle"].as_str().unwrap().to_owned();
    let ts_coord_id = ts_coord["peerId"].as_str().unwrap().to_owned();

    let errors_r = Arc::new(Mutex::new(Vec::new()));
    let (r_joiner, r_joiner_id) = make_rust_hub_node(machine_a_port, hub_url.clone(), &errors_r);

    let ts_remote = driver
        .call(
            "create_store",
            json!({
                "coordinatorPort": machine_b_port,
                "hubUrl": hub_url,
                "presenceReadvertiseIntervalMs": 250
            }),
        )
        .await
        .expect("create ts_remote");
    let ts_remote_handle = ts_remote["handle"].as_str().unwrap().to_owned();
    let ts_remote_id = ts_remote["peerId"].as_str().unwrap().to_owned();

    driver
        .call("init", json!({ "handle": ts_coord_handle }))
        .await
        .expect("ts_coord init");
    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_coord_handle,
                "name": "ts-coord",
                "cwd": "/tmp/ts-coord",
                "pid": 4301
            }),
        )
        .await
        .expect("reg ts-coord");
    driver
        .call(
            "add_trusted_gateway",
            json!({ "handle": ts_coord_handle, "deviceId": ts_remote_id }),
        )
        .await
        .expect("ts_coord trust ts_remote");

    wait_until(
        || {
            let d = Arc::clone(&driver);
            let h = ts_coord_handle.clone();
            async move {
                let Ok(st) = d.call("hub_status", json!({ "handle": h })).await else {
                    return false;
                };
                st["holdsCoordinatorRole"].as_bool() == Some(true)
                    && st["relayOffer"]
                        .as_array()
                        .is_some_and(|arr| !arr.is_empty())
            }
        },
        "TS coordinator claims role and offers relay",
    )
    .await;

    r_joiner.init().await.expect("r_joiner init");
    r_joiner
        .register_agent(&RegisterAgentInput {
            name: "r-joiner".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/r-joiner".to_owned(),
            pid: 4302.0,
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg r-joiner");
    r_joiner
        .add_trusted_gateway(&ts_remote_id)
        .await
        .expect("r_joiner trust ts_remote");

    wait_until(
        || {
            let d = Arc::clone(&driver);
            let h = ts_coord_handle.clone();
            async move {
                let Ok(st) = d.call("hub_status", json!({ "handle": h })).await else {
                    return false;
                };
                st["servedConnectionCount"].as_u64() == Some(1)
                    && st["routableClientCount"].as_u64() == Some(1)
            }
        },
        "Rust joiner moves behind TS coordinator relay",
    )
    .await;
    wait_hub_connections(
        &driver,
        &hub_handle,
        1,
        "only TS coordinator uplink stays on TS public hub",
    )
    .await;

    let coord_status = driver
        .call("hub_status", json!({ "handle": ts_coord_handle }))
        .await
        .expect("ts_coord hub_status");
    assert_eq!(coord_status["holdsCoordinatorRole"].as_bool(), Some(true));
    let ts_relay_url = coord_status["relayOffer"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .expect("TS relay offer URL")
        .to_owned();
    assert_eq!(r_joiner.hub_url().as_deref(), Some(ts_relay_url.as_str()));

    driver
        .call("init", json!({ "handle": ts_remote_handle }))
        .await
        .expect("ts_remote init");
    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_remote_handle,
                "name": "ts-remote-b",
                "cwd": "/tmp/ts-remote-b",
                "pid": 4303
            }),
        )
        .await
        .expect("reg ts-remote-b");
    driver
        .call(
            "add_trusted_gateway",
            json!({ "handle": ts_remote_handle, "deviceId": ts_coord_id }),
        )
        .await
        .expect("ts_remote trust ts_coord");
    driver
        .call(
            "add_trusted_gateway",
            json!({ "handle": ts_remote_handle, "deviceId": r_joiner_id }),
        )
        .await
        .expect("ts_remote trust r_joiner");

    wait_hub_connections(
        &driver,
        &hub_handle,
        2,
        "TS public hub holds TS coordinator uplink and TS remote",
    )
    .await;

    wait_until(
        || async {
            r_joiner
                .list_agents(&r_joiner_id)
                .iter()
                .any(|a| a.id == ts_remote_id)
        },
        "r_joiner discovers ts_remote through TS relay uplink",
    )
    .await;
    wait_ts_sees_agent(
        &driver,
        &ts_remote_handle,
        &r_joiner_id,
        "ts_remote discovers r_joiner under own ID through TS relay uplink",
    )
    .await;

    let r_ver = r_joiner.query_version(&ts_remote_id).await;
    assert_rust_query_version_ok(r_ver, "Rust joiner -> TS remote query_version");

    let t_ver = driver
        .call(
            "query_version",
            json!({ "handle": ts_remote_handle, "deviceId": r_joiner_id }),
        )
        .await
        .expect("TS remote -> Rust joiner query_version");
    assert!(
        !t_ver["version"].as_str().unwrap_or("").is_empty(),
        "expected version from r_joiner, got {t_ver}"
    );

    let trace = r_joiner
        .trace_path_result(&ts_remote_id, Some(10_000))
        .await
        .expect("r_joiner trace_path_result ts_remote");
    assert!(trace.local.relayed);
    assert_eq!(
        trace.local.hub_address.as_deref(),
        Some(ts_relay_url.as_str())
    );
    assert_eq!(trace.remote.as_ref().map(|r| r.relayed), Some(true));
    assert!(
        matches!(trace.outcome, ManageOutcome::Ok(_)),
        "expected Ok trace outcome, got {:?}",
        trace.outcome
    );

    r_joiner.shutdown().await;
    let _ = driver.call("shutdown_all", json!({})).await;
}

fn free_udp_port() -> u16 {
    let sock = StdUdpSocket::bind("0.0.0.0:0").expect("bind udp");
    sock.local_addr().expect("udp addr").port()
}

#[tokio::test]
async fn rust_and_ts_first_contact_mesh_formation_and_web_beacons() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping Wave 9 FirstContact ts_interop: node_modules/.bin/tsx not present");
        return;
    };

    let fc_port = free_udp_port();
    let rust_coord_port = free_port().await;
    let ts_coord_port = free_port().await;

    let errors = Arc::new(Mutex::new(Vec::new()));
    let host = StdHost::new();
    let rust_identity = generate_identity(&host).expect("generate_identity");
    let rust_id = hex_encode_lower(&rust_identity.device_id);
    let mut cfg = NativeMeshConfig::new(rust_identity);
    cfg.enable_gossip_interval = false;
    cfg.node_options = MeshNodeOptions {
        coordinator_port: rust_coord_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        first_contact_port: Some(fc_port),
        ..MeshNodeOptions::default()
    };
    let err_log = Arc::clone(&errors);
    let callbacks = NativeMeshCallbacks {
        on_error: Some(Arc::new(move |msg| {
            err_log.lock().unwrap().push(msg.to_owned());
        })),
        ..NativeMeshCallbacks::default()
    };
    let rust_node = NativeMeshNode::new(cfg, callbacks).expect("NativeMeshNode::new");
    rust_node.init().await.expect("rust init");
    rust_node
        .register_agent(&RegisterAgentInput {
            name: "rust-fc".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/rust-fc".to_owned(),
            pid: 9101.0,
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg rust-fc");

    let driver = Arc::new(TsDriver::spawn(&repo_root, &tsx_bin));
    let created = driver
        .call(
            "create_store",
            json!({
                "coordinatorPort": ts_coord_port,
                "firstContactPort": fc_port,
            }),
        )
        .await
        .expect("create ts store");
    let ts_handle = created["handle"].as_str().expect("handle").to_owned();
    let ts_id = created["peerId"].as_str().expect("peerId").to_owned();
    driver
        .call("init", json!({ "handle": ts_handle }))
        .await
        .expect("ts init");
    driver
        .call(
            "register_agent",
            json!({ "handle": ts_handle, "name": "ts-fc" }),
        )
        .await
        .expect("reg ts-fc");

    // Distinct coordinator ports mean ONLY UDP first contact connects Rust <-> TS.
    wait_until(
        || async {
            rust_node
                .list_agents(&rust_id)
                .iter()
                .any(|a| a.id == ts_id)
        },
        "Rust learns TS agent over FirstContact-formed direct TLS mesh",
    )
    .await;
    wait_ts_sees_agent(
        &driver,
        &ts_handle,
        &rust_id,
        "TS learns Rust agent over FirstContact-formed direct TLS mesh",
    )
    .await;

    // Cross-language WebBeacon exchange on broadcast 255.255.255.255:fc_port.
    let mut rust_wb = WebBeacon::start(WebBeaconOptions {
        peer_id: rust_id.clone(),
        web_port: 49201,
        port: fc_port,
        address: BROADCAST_ADDRESS,
        interval_ms: 80,
        on_error: None,
    });
    let ts_wb_created = driver
        .call(
            "start_web_beacon",
            json!({
                "peerId": ts_id,
                "webPort": 49202,
                "port": fc_port,
            }),
        )
        .await
        .expect("start ts web beacon");
    let ts_wb_handle = ts_wb_created["handle"].as_str().unwrap().to_owned();

    wait_until(
        || async {
            rust_node
                .list_lan_web_uis()
                .iter()
                .any(|e| e.peer_id == ts_id && e.web_port == 49202.0)
        },
        "Rust records TS WebBeacon in list_lan_web_uis",
    )
    .await;
    wait_until(
        || async {
            let Ok(res) = driver
                .call("list_lan_web_uis", json!({ "handle": ts_handle }))
                .await
            else {
                return false;
            };
            res.as_array().is_some_and(|arr| {
                arr.iter().any(|entry| {
                    entry["peerId"].as_str() == Some(rust_id.as_str())
                        && entry["webPort"].as_f64() == Some(49201.0)
                })
            })
        },
        "TS records Rust WebBeacon in lanWebUis",
    )
    .await;

    let _ = driver
        .call("stop_web_beacon", json!({ "handle": ts_wb_handle }))
        .await;
    rust_wb.stop().await;
    rust_node.shutdown().await;
    let _ = driver.call("shutdown_all", json!({})).await;
}

#[tokio::test]
async fn rust_and_ts_mdns_beacon_discovery_interop() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping Wave 9 mDNS ts_interop: node_modules/.bin/tsx not present");
        return;
    };

    let mdns_port = free_udp_port();
    let driver = TsDriver::spawn(&repo_root, &tsx_bin);
    let ts_created = driver
        .call("mdns_create", json!({ "port": mdns_port }))
        .await
        .expect("ts mdns_create");
    let ts_mdns = ts_created["handle"].as_str().unwrap().to_owned();

    // 1. Rust advertises -> TS discovers.
    let rust_mdns = Arc::new(MdnsDiscoveryBackend::new(MdnsDiscoveryBackendOptions {
        port: mdns_port,
        beacon_interval_ms: 60,
        default_discover_timeout_ms: 1_000,
        broadcast_address: BROADCAST_ADDRESS,
    }));
    let rust_adv = Arc::clone(&rust_mdns);
    let adv_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        rust_adv
            .start_advertising(&AdvertiseOptions {
                name: "rust-mdns-mesh".to_owned(),
                port: 24567,
                adapter: None,
                policy: Some(AdvertisePolicy::NameOnly),
            })
            .await
            .expect("rust mdns advertise")
    });
    let ts_found = driver
        .call(
            "mdns_discover",
            json!({ "handle": ts_mdns, "timeout": 800 }),
        )
        .await
        .expect("ts mdns_discover");
    let _ = adv_task.await.expect("join adv");
    let arr = ts_found.as_array().expect("ts discover array");
    assert!(
        arr.iter().any(|m| {
            m["name"].as_str() == Some("rust-mdns-mesh")
                && m["port"].as_u64() == Some(24567)
                && m["policies"]
                    .as_array()
                    .is_some_and(|p| p.len() == 1 && p[0].as_str() == Some("name-only"))
        }),
        "TS mDNS discover did not find Rust beacon: {ts_found}"
    );
    rust_mdns.stop().await.expect("rust mdns stop");

    // 2. TS advertises -> Rust discovers.
    let rust_rx = Arc::clone(&rust_mdns);
    let disc_task = tokio::spawn(async move {
        rust_rx
            .discover(Some(1_000))
            .await
            .expect("rust mdns discover")
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    driver
        .call(
            "mdns_advertise",
            json!({
                "handle": ts_mdns,
                "name": "ts-mdns-mesh",
                "port": 24568,
                "policy": "full",
            }),
        )
        .await
        .expect("ts mdns_advertise");

    let rust_found = disc_task.await.expect("join rust discover");
    assert!(
        rust_found.iter().any(|m| {
            m.name == "ts-mdns-mesh"
                && m.port == 24568
                && m.policies == Some(vec!["full".to_owned()])
        }),
        "Rust mDNS discover did not find TS beacon: {rust_found:?}"
    );

    let _ = driver.call("mdns_stop", json!({ "handle": ts_mdns })).await;
    rust_mdns.stop().await.expect("rust mdns final stop");
    assert_eq!(rust_mdns.open_socket_count(), 0);
    let _ = driver.call("shutdown_all", json!({})).await;
}

struct WebDirGuard(PathBuf);

impl Drop for WebDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn rust_web_server_interops_with_ts_pairing_handshake_and_rotation() {
    use std::sync::atomic::AtomicBool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping ts_interop web pairing: node_modules/.bin/tsx not present");
        return;
    };

    let mut rand = [0u8; 8];
    getrandom::fill(&mut rand).unwrap();
    let dir_path = std::env::temp_dir().join(format!(
        "agent-comms-ts-web-pairing-{}",
        hex_encode_lower(&rand)
    ));
    std::fs::create_dir_all(&dir_path).unwrap();
    let _dir_guard = WebDirGuard(dir_path.clone());

    let opts = agent_comms::web::WebServerOptions {
        port: Some(0),
        pairing: agent_comms::web::PairingOptions {
            dir: Some(dir_path.clone()),
            watch_file: true,
            ..agent_comms::web::PairingOptions::default()
        },
        web_console: agent_comms::web::server::WebConsoleMount::Disabled,
        enable_beacon: false,
        ..agent_comms::web::WebServerOptions::default()
    };

    let handle = agent_comms::web::start_web_server(opts)
        .await
        .expect("start native web server");
    let port = handle.port();
    let rust_secret = handle.pairing().current().expect("rust pairing secret");

    // Verify /pair HTML includes the same #pair=<secret> link TS expects.
    {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req =
            format!("GET /pair HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8(resp).unwrap();
        assert!(resp_str.contains("200 OK"));
        assert!(resp_str.contains(&format!(
            "https://exadev.github.io/agent-comms/#pair={rust_secret}"
        )));
    }

    let driver = TsDriver::spawn(&repo_root, &tsx_bin);
    let dir_str = dir_path.to_str().unwrap().to_owned();

    // 1. TS openPairingSecret agrees with Rust's web-pairing-secret.
    let opened = driver
        .call("web_open_pairing_secret", json!({ "dir": dir_str }))
        .await
        .expect("ts web_open_pairing_secret");
    assert_eq!(opened["secret"].as_str(), Some(rust_secret.as_str()));

    // 2. TS fetch with hosted Origin probes Rust GET /api/probe cleanly.
    let probe = driver
        .call("web_probe_hosted", json!({ "port": port }))
        .await
        .expect("ts web_probe_hosted");
    assert_eq!(probe["status"].as_u64(), Some(200));
    assert_eq!(probe["acao"].as_str(), Some("https://exadev.github.io"));
    assert_eq!(probe["vary"].as_str(), Some("Origin"));
    assert_eq!(probe["cacheControl"].as_str(), Some("no-store"));
    assert_eq!(probe["body"]["service"].as_str(), Some("agent-comms"));
    assert_eq!(probe["body"]["api"].as_str(), Some("dashboard-events/1"));

    // 3. TS real acquireTicket executes /ws/hello HMAC-SHA256 handshake against Rust.
    let acquired = driver
        .call(
            "web_acquire_ticket",
            json!({ "port": port, "secret": rust_secret }),
        )
        .await
        .expect("ts web_acquire_ticket");
    let ticket = acquired["ticket"]
        .as_str()
        .expect("TS acquireTicket must yield a valid single-use ticket")
        .to_owned();
    assert_eq!(ticket.len(), 64);
    assert!(handle.tickets().consume(Some(&ticket)));
    assert!(!handle.tickets().consume(Some(&ticket)));

    // 4. TS rotatePairingSecret revokes Rust's active hosted session and rejects old secret.
    let revoked = Arc::new(AtomicBool::new(false));
    let revoked_flag = Arc::clone(&revoked);
    let _session = handle
        .sessions()
        .open(move || {
            revoked_flag.store(true, std::sync::atomic::Ordering::Release);
        })
        .expect("open hosted session");

    driver
        .call("web_rotate_pairing_secret", json!({ "dir": dir_str }))
        .await
        .expect("ts web_rotate_pairing_secret");

    wait_until(
        || {
            let r = Arc::clone(&revoked);
            async move { r.load(std::sync::atomic::Ordering::Acquire) }
        },
        "rust session revocation after TS secret rotation",
    )
    .await;

    let rejected_old = driver
        .call(
            "web_acquire_ticket",
            json!({ "port": port, "secret": rust_secret, "timeoutMs": 600 }),
        )
        .await
        .expect("ts web_acquire_ticket old secret");
    assert!(
        rejected_old["ticket"].is_null(),
        "old secret must be rejected after rotation"
    );

    let rotated = driver
        .call("web_open_pairing_secret", json!({ "dir": dir_str }))
        .await
        .expect("ts reopen secret");
    let new_secret = rotated["secret"].as_str().unwrap().to_owned();
    assert_ne!(new_secret, rust_secret);

    let accepted_new = driver
        .call(
            "web_acquire_ticket",
            json!({ "port": port, "secret": new_secret }),
        )
        .await
        .expect("ts web_acquire_ticket new secret");
    let new_ticket = accepted_new["ticket"]
        .as_str()
        .expect("new secret must succeed after TS rotation");
    assert!(handle.tickets().consume(Some(new_ticket)));

    let _ = driver.call("shutdown_all", json!({})).await;
    handle.close().await;
}

#[tokio::test]
async fn rust_web_api_and_sse_interops_with_ts_event_stream_and_actions() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping ts_interop web API/SSE: node_modules/.bin/tsx not present");
        return;
    };

    let mut rand = [0u8; 8];
    getrandom::fill(&mut rand).unwrap();
    let root_dir = std::env::temp_dir().join(format!(
        "agent-comms-ts-web-api-{}",
        hex_encode_lower(&rand)
    ));
    let data_dir = root_dir.join("data");
    let work_dir = root_dir.join("work");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();
    let _dir_guard = WebDirGuard(root_dir.clone());

    let coord_port = free_port().await;
    let opts = agent_comms::web::DashboardWebServerOptions {
        server: agent_comms::web::WebServerOptions {
            port: Some(0),
            pairing: agent_comms::web::PairingOptions {
                dir: Some(data_dir.clone()),
                sweep_ms: 50,
                watch_file: true,
                ..agent_comms::web::PairingOptions::default()
            },
            web_console: agent_comms::web::server::WebConsoleMount::Disabled,
            enable_beacon: false,
            ..agent_comms::web::WebServerOptions::default()
        },
        controller_init: Some(agent_comms::chat_controller::ChatControllerOptions {
            user_name: "rust-interop".to_owned(),
            cwd: Some(work_dir.to_string_lossy().into_owned()),
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
            coordinator_port: Some(coord_port),
            hub_url: None,
            first_contact_port: None,
            enable_gossip_interval: false,
            ..agent_comms::chat_controller::ChatControllerOptions::default()
        }),
        keepalive_ms: Some(100),
        ..agent_comms::web::DashboardWebServerOptions::default()
    };

    let handle = agent_comms::web::create_dashboard_web_server(opts)
        .await
        .expect("start native dashboard web server");
    let port = handle.port();
    let secret = handle.pairing().current().expect("rust pairing secret");
    let pairing_dir_str = data_dir.to_str().unwrap().to_owned();

    let driver = TsDriver::spawn(&repo_root, &tsx_bin);
    let result = driver
        .call(
            "web_api_sse_interop",
            json!({
                "port": port,
                "secret": secret,
                "pairingDir": pairing_dir_str,
            }),
        )
        .await
        .expect("ts web_api_sse_interop");

    assert_eq!(result["hasSession"].as_bool(), Some(true), "{result}");
    assert!(
        result["roomId"]
            .as_str()
            .is_some_and(|s| s.contains('/') && !s.is_empty()),
        "{result}"
    );
    assert!(
        result["lastId"].as_str().is_some_and(|s| s.contains('.')),
        "{result}"
    );
    assert_eq!(
        result["rotatedStreamEnded"].as_bool(),
        Some(true),
        "{result}"
    );
    assert_eq!(result["staleSessionStatus"].as_u64(), Some(403), "{result}");
    assert_eq!(
        result["sawStateSyncOnResume"].as_bool(),
        Some(false),
        "{result}"
    );
    assert_eq!(
        result["sawAwayRoomReplay"].as_bool(),
        Some(true),
        "{result}"
    );

    let _ = driver.call("shutdown_all", json!({})).await;
    handle.close().await;
}

#[tokio::test]
async fn rust_https_client_interops_with_ts_https_server_for_version_check_and_keyserver() {
    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping ts_interop HTTPS test: node_modules/.bin/tsx not present");
        return;
    };

    let ca = GeneratedCa::generate("agent-comms-node-interop-ca");
    let leaf = ca.sign_leaf(
        "agent-comms-node-interop-leaf",
        &["localhost"],
        &[Ipv4Addr::LOCALHOST],
    );
    let armored = "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmDMEtsInterop\n-----END PGP PUBLIC KEY BLOCK-----\n";

    let driver = TsDriver::spawn(&repo_root, &tsx_bin);
    let started = driver
        .call(
            "https_test_server_start",
            json!({
                "keyPem": leaf.key_pem(),
                "certPem": leaf.cert_pem(),
                "latestVersion": "12.3.4",
                "vksKeys": {
                    "DEADBEEF": armored,
                },
            }),
        )
        .await
        .expect("start node:https server");

    let srv_id = started["id"].as_str().expect("server id").to_owned();
    let srv_port = u16::try_from(started["port"].as_u64().expect("server port")).expect("u16 port");

    // 1. Default Mozilla WebPKI roots reject the private test CA presented by Node node:https.
    let default_client = HttpsClient::new().expect("default client");
    let untrusted_err = default_client
        .get(
            &format!("https://127.0.0.1:{srv_port}/agent-comms/latest"),
            &HttpsRequestOptions::default(),
        )
        .await
        .expect_err("default webpki roots must reject local CA");
    assert!(
        matches!(untrusted_err, HttpsClientError::Tls(_)),
        "expected Tls error, got {untrusted_err:?}"
    );

    let trusted = Arc::new(HttpsClient::with_root_certs(ca.root_store()).expect("trusted client"));

    // 2. Relative HTTPS redirect against live Node server resolves cleanly.
    let redirected = trusted
        .get(
            &format!("https://127.0.0.1:{srv_port}/redirect"),
            &HttpsRequestOptions::default(),
        )
        .await
        .expect("HTTPS redirect against Node succeeds");
    assert_eq!(redirected.status, 200);
    let redirected_json: Value = serde_json::from_slice(&redirected.body).expect("parse Node JSON");
    assert_eq!(redirected_json["version"], json!("12.3.4"));

    // 3. Downgrade redirect to http:// is rejected cleanly.
    let downgrade_err = trusted
        .get(
            &format!("https://127.0.0.1:{srv_port}/downgrade"),
            &HttpsRequestOptions::default(),
        )
        .await
        .expect_err("downgrade redirect must be refused");
    assert!(
        matches!(downgrade_err, HttpsClientError::InsecureRedirect(_)),
        "expected InsecureRedirect, got {downgrade_err:?}"
    );

    // 4. Version check helper reads live Node npm-shaped endpoint.
    let latest_url = format!("https://127.0.0.1:{srv_port}/agent-comms/latest");
    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&latest_url), None).await,
        Some("12.3.4".to_owned())
    );

    // 5. VersionDriftChecker observes live Node endpoint on start().
    let checker = VersionDriftChecker::new(VersionDriftCheckerOptions {
        current_version: "10.0.0".to_owned(),
        interval_ms: 60_000,
        fetcher: None,
        https_client: Some(Arc::clone(&trusted)),
        registry_url: Some(latest_url),
    })
    .expect("VersionDriftChecker");
    checker.start();
    wait_until(
        || {
            let v = checker.get_newer_version_if_any();
            async move { v.as_deref() == Some("12.3.4") }
        },
        "VersionDriftChecker observes 12.3.4 from Node node:https",
    )
    .await;
    checker.stop();

    // 6. VKS keyserver lookup against live Node server handles found & 404 cases.
    let vks_base = format!("https://127.0.0.1:{srv_port}/vks/v1/by-fingerprint");
    let fetched = fetch_pgp_public_key_by_fingerprint_from(&trusted, &vks_base, "de:ad be ef")
        .await
        .expect("VKS lookup against Node succeeds");
    assert_eq!(fetched, armored);

    let missing_err = fetch_pgp_public_key_by_fingerprint_from(&trusted, &vks_base, "ca:fe ba be")
        .await
        .expect_err("missing VKS fingerprint returns formatted 404");
    assert!(missing_err.contains("CAFEBABE"), "{missing_err}");
    assert!(missing_err.contains("HTTP 404"), "{missing_err}");

    let _ = driver
        .call("https_test_server_stop", json!({ "id": srv_id }))
        .await;
    let _ = driver.call("shutdown_all", json!({})).await;
}

#[cfg(unix)]
#[tokio::test]
async fn rust_cc_peer_protocol_interops_bidirectionally_with_node_cc_peer() {
    use std::time::{SystemTime, UNIX_EPOCH};

    use agent_comms_cc_peer::{
        CC_PEER_VERSION, CcPeerState, ControlFrame, FromMode, FromModeOption,
        InboundConnectionState, InboundEvent, LineDecoder, NewRegistryEntryInput,
        PEER_PROTOCOL_VERSION, PathConfig, PeerIdleNotice, PeerIdleState, PeerKeyFile,
        PeerMessageStatus, PeerMessageStatusKind, Platform, Priority, SendOptions, SessionKind,
        WireFrame, build_registry_entry, encode_exchange_lines, format_uuid_v4,
        format_wire_payload, generate_peer_token_hex, is_valid_peer_token, key_file_path,
        parse_key_file, parse_registry_entry, registry_file_path, serialize_key_file,
        serialize_registry_entry, sessions_dir, socket_path_for_pid,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{UnixListener, UnixStream};

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping ts_interop cc-peer test: node_modules/.bin/tsx not present");
        return;
    };

    let seq = NEXT_SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
    let base_dir = PathBuf::from(format!("/tmp/cc-interop-{}-{seq}", std::process::id()));
    let home_dir = base_dir.join("h");
    let sock_dir = base_dir.join("s");
    std::fs::create_dir_all(&home_dir).expect("create cc-peer homeDir");
    std::fs::create_dir_all(&sock_dir).expect("create cc-peer socketDir");
    let _guard = TempDirGuard(base_dir);

    let home_str = home_dir.to_string_lossy().into_owned();
    let sock_str = sock_dir.to_string_lossy().into_owned();
    let path_cfg = PathConfig {
        home_dir: Some(home_str.clone()),
        socket_dir: Some(sock_str.clone()),
    };

    let driver = TsDriver::spawn(&repo_root, &tsx_bin);
    let started = driver
        .call(
            "cc_peer_start",
            json!({
                "name": "ts-cc-peer",
                "homeDir": home_str,
                "socketDir": sock_str,
                "kind": "interactive",
            }),
        )
        .await
        .expect("start Node CcPeer");

    let ts_id = started["id"].as_str().expect("cc-peer id").to_owned();
    let ts_pid = u32::try_from(started["pid"].as_u64().expect("ts pid")).expect("u32 pid");
    let ts_sock_path = started["socketPath"]
        .as_str()
        .expect("ts socketPath")
        .to_owned();
    assert_eq!(
        ts_sock_path,
        socket_path_for_pid(ts_pid, &path_cfg, Platform::Posix)
    );

    // 1. Verify Rust parses Node CcPeer's registry entry & keyfile cleanly.
    let ts_reg_raw = std::fs::read_to_string(registry_file_path(ts_pid, &home_str))
        .expect("read Node cc-peer registry file");
    let ts_reg = parse_registry_entry(&ts_reg_raw).expect("parse Node cc-peer registry entry");
    assert_eq!(ts_reg.name.as_deref(), Some("ts-cc-peer"));
    assert_eq!(ts_reg.cc_peer_version.as_deref(), Some(CC_PEER_VERSION));
    assert_eq!(ts_reg.messaging_socket_path, ts_sock_path);

    let ts_key_raw = std::fs::read_to_string(key_file_path(&ts_sock_path, &home_str))
        .expect("read Node cc-peer key file");
    let ts_key = parse_key_file(&ts_key_raw).expect("parse Node cc-peer key file");
    assert!(is_valid_peer_token(&ts_key.peer_token));

    // 2. Stand up Rust's own cc-peer inbox socket, keyfile, and registry entry.
    let rust_pid = std::process::id();
    let rust_sock_path = socket_path_for_pid(rust_pid, &path_cfg, Platform::Posix);
    let _ = std::fs::remove_file(&rust_sock_path);
    let listener = UnixListener::bind(&rust_sock_path).expect("bind Rust cc-peer Unix socket");

    let ps_out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &rust_pid.to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .expect("run ps lstart");
    assert!(ps_out.status.success(), "ps lstart failed");
    let rust_proc_start = String::from_utf8_lossy(&ps_out.stdout).trim().to_owned();
    assert!(!rust_proc_start.is_empty());

    let mut rand_token = [0u8; 16];
    getrandom::fill(&mut rand_token).expect("getrandom token");
    let pid_domain = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    }
    .to_owned();
    let rust_key = PeerKeyFile {
        peer_token: generate_peer_token_hex(&rand_token),
        proc_start: rust_proc_start.clone(),
        pid_domain: pid_domain.clone(),
    };
    let sessions_path = sessions_dir(&home_str);
    std::fs::create_dir_all(&sessions_path).expect("create sessions dir");
    std::fs::write(
        key_file_path(&rust_sock_path, &home_str),
        serialize_key_file(&rust_key).unwrap(),
    )
    .expect("write Rust key file");

    let now_ms = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("after epoch")
            .as_millis(),
    )
    .expect("ms");
    let rust_reg = build_registry_entry(NewRegistryEntryInput {
        pid: rust_pid,
        session_id: "rust-cc-sess-1".to_owned(),
        cwd: sock_str.clone(),
        proc_start: rust_proc_start,
        pid_domain,
        messaging_socket_path: rust_sock_path.clone(),
        kind: SessionKind::Interactive,
        name: Some("rust-cc-peer".to_owned()),
        now_ms,
    });
    std::fs::write(
        registry_file_path(rust_pid, &home_str),
        serialize_registry_entry(&rust_reg).unwrap(),
    )
    .expect("write Rust registry entry");

    let rust_events: Arc<Mutex<Vec<(InboundEvent, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let events_ref = Arc::clone(&rust_events);
    let own_tok = rust_key.peer_token.clone();
    let accept_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let events_inner = Arc::clone(&events_ref);
            let tok = own_tok.clone();
            tokio::spawn(async move {
                let mut decoder = LineDecoder::new();
                let mut conn_state = InboundConnectionState::new(tok, Platform::Posix);
                let mut buf = [0u8; 4096];
                loop {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(lines) = decoder.push_bytes(&buf[..n]) {
                                for line in lines {
                                    if let Some(ev) = conn_state.feed_line(&line) {
                                        events_inner
                                            .lock()
                                            .unwrap()
                                            .push((ev, conn_state.is_authenticated()));
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }
    });

    // 3. Node's roster() must discover Rust's registered peer cleanly.
    let roster = driver
        .call("cc_peer_roster", json!({ "id": ts_id }))
        .await
        .expect("cc_peer_roster");
    let roster_arr = roster.as_array().expect("roster array");
    assert!(
        roster_arr.iter().any(|entry| {
            entry["name"].as_str() == Some("rust-cc-peer")
                && entry["pid"].as_u64() == Some(u64::from(rust_pid))
                && entry["messagingSocketPath"].as_str() == Some(rust_sock_path.as_str())
        }),
        "Node roster must contain rust-cc-peer, got: {roster}"
    );

    // 4. Rust -> Node user message with closing tag escaping & hop chain.
    let mut rust_state = CcPeerState::started(
        rust_sock_path.clone(),
        Some("rust-cc-peer".to_owned()),
        Some("rust-cc-sess-1".to_owned()),
        rust_key,
        now_ms,
    )
    .expect("started CcPeerState");

    let mut msg_bytes = [0u8; 16];
    getrandom::fill(&mut msg_bytes).expect("getrandom msg id");
    let hop_id = "0123456789abcdef01234567".to_owned();
    let prepared = rust_state
        .prepare_send(
            &ts_sock_path,
            &ts_key,
            "hello </cross-session-message> from rust",
            &SendOptions {
                priority: Priority::Next,
                from_mode: FromModeOption::DefaultBypass,
                session_id: None,
                hop_chain: Some(vec![hop_id.clone()]),
                file_attachments: None,
            },
            format_uuid_v4(&msg_bytes),
            now_ms,
        )
        .expect("prepare_send");

    {
        let mut stream = UnixStream::connect(&ts_sock_path)
            .await
            .expect("connect to Node cc-peer UDS");
        stream
            .write_all(&format_wire_payload(&prepared.lines))
            .await
            .expect("write Rust->Node user exchange");
        stream.flush().await.expect("flush user exchange");
        stream.shutdown().await.expect("shutdown write");
    }

    // 5. Rust -> Node receipt & idle notice control frames.
    let receipt_lines = encode_exchange_lines(
        &ts_key.peer_token,
        &WireFrame::Control(ControlFrame::PeerMessageStatus(PeerMessageStatus {
            status: PeerMessageStatusKind::Held,
            reason: "held by test".to_owned(),
            from: format!("uds:{rust_sock_path}"),
            orig_msg_id: "orig-test-1".to_owned(),
            status_detail: None,
            drop_reason: None,
            dropped_msg_ids: None,
            msg_v: PEER_PROTOCOL_VERSION,
            msg_id: "rcpt-test-1".to_owned(),
        })),
    )
    .expect("encode receipt");
    let idle_lines = encode_exchange_lines(
        &ts_key.peer_token,
        &WireFrame::Control(ControlFrame::PeerIdleNotice(PeerIdleNotice {
            orig_msg_id: "sub-test-1".to_owned(),
            state: PeerIdleState::Idle,
            finished_at: 1_789_216_922_033.0,
            detail: Some("ready".to_owned()),
            from: format!("uds:{rust_sock_path}"),
            from_mode: Some(FromMode::Bypass),
            msg_v: PEER_PROTOCOL_VERSION,
            msg_id: "idle-test-1".to_owned(),
        })),
    )
    .expect("encode idle notice");

    for lines in [&receipt_lines, &idle_lines] {
        let mut stream = UnixStream::connect(&ts_sock_path)
            .await
            .expect("connect to Node cc-peer UDS for control frame");
        stream
            .write_all(&format_wire_payload(lines))
            .await
            .expect("write control frame");
        stream.flush().await.expect("flush control frame");
        stream.shutdown().await.expect("shutdown control socket");
    }

    let ts_events = Arc::new(Mutex::new(Value::Null));
    let ts_events_ref = Arc::clone(&ts_events);
    wait_until(
        || {
            let driver_ref = &driver;
            let ts_id_ref = &ts_id;
            let store_ref = Arc::clone(&ts_events_ref);
            async move {
                if let Ok(ev) = driver_ref
                    .call("cc_peer_take_events", json!({ "id": ts_id_ref }))
                    .await
                {
                    let got_all = ev["messages"].as_array().is_some_and(|a| !a.is_empty())
                        && ev["receipts"].as_array().is_some_and(|a| !a.is_empty())
                        && ev["idles"].as_array().is_some_and(|a| !a.is_empty());
                    if got_all {
                        *store_ref.lock().unwrap() = ev;
                        return true;
                    }
                }
                false
            }
        },
        "Node CcPeer receives Rust message, receipt, and idle notice",
    )
    .await;

    {
        let ev = ts_events.lock().unwrap();
        let msg = &ev["messages"][0];
        assert_eq!(msg["fromName"], json!("rust-cc-peer"));
        assert_eq!(msg["fromSession"], json!("rust-cc-sess-1"));
        assert_eq!(msg["fromMode"], json!("bypass"));
        assert_eq!(msg["hopChain"], json!([hop_id]));
        assert_eq!(msg["body"], json!("hello <\\> from rust"));
        assert_eq!(msg["msgId"], json!(prepared.msg_id));

        let rec = &ev["receipts"][0];
        assert_eq!(rec["status"], json!("held"));
        assert_eq!(rec["orig_msg_id"], json!("orig-test-1"));

        let idle = &ev["idles"][0];
        assert_eq!(idle["state"], json!("idle"));
        assert_eq!(idle["orig_msg_id"], json!("sub-test-1"));
        assert_eq!(idle["detail"], json!("ready"));
    }

    // 6. Node -> Rust user message and notify_when_idle subscription over real UDS.
    let node_sent = driver
        .call(
            "cc_peer_send",
            json!({
                "id": ts_id,
                "target": { "name": "rust-cc-peer" },
                "body": "hello from node cc-peer",
            }),
        )
        .await
        .expect("Node cc_peer_send");
    let node_sent_id = node_sent["msgId"].as_str().expect("node msgId").to_owned();

    let node_sub = driver
        .call(
            "cc_peer_subscribe_idle",
            json!({
                "id": ts_id,
                "target": { "name": "rust-cc-peer" },
            }),
        )
        .await
        .expect("Node cc_peer_subscribe_idle");
    let node_sub_id = node_sub["msgId"].as_str().expect("sub msgId").to_owned();

    wait_until(
        || {
            let guard = rust_events.lock().unwrap();
            let got_msg = guard.iter().any(|(ev, auth)| {
                *auth
                    && matches!(
                        ev,
                        InboundEvent::Message(m)
                            if m.msg_id == node_sent_id && m.body == "hello from node cc-peer"
                    )
            });
            let got_sub = guard.iter().any(|(ev, auth)| {
                *auth
                    && matches!(
                        ev,
                        InboundEvent::Control(ControlFrame::NotifyWhenIdle(n))
                            if n.msg_id == node_sub_id
                    )
            });
            async move { got_msg && got_sub }
        },
        "Rust receives authenticated Node cc-peer message and notify_when_idle",
    )
    .await;

    {
        let guard = rust_events.lock().unwrap();
        let (msg_ev, _) = guard
            .iter()
            .find(|(ev, _)| matches!(ev, InboundEvent::Message(m) if m.msg_id == node_sent_id))
            .expect("node message recorded");
        let InboundEvent::Message(m) = msg_ev else {
            unreachable!();
        };
        assert_eq!(m.from_name.as_deref(), Some("ts-cc-peer"));
        assert_eq!(
            m.from.as_deref(),
            Some(format!("uds:{ts_sock_path}").as_str())
        );
        assert_eq!(m.from_mode, Some(FromMode::Bypass));

        let (sub_ev, _) = guard
            .iter()
            .find(|(ev, _)| {
                matches!(
                    ev,
                    InboundEvent::Control(ControlFrame::NotifyWhenIdle(n)) if n.msg_id == node_sub_id
                )
            })
            .expect("notify_when_idle recorded");
        let InboundEvent::Control(ControlFrame::NotifyWhenIdle(n)) = sub_ev else {
            unreachable!();
        };
        assert_eq!(n.from, format!("uds:{ts_sock_path}"));
    }

    accept_task.abort();
    let _ = std::fs::remove_file(&rust_sock_path);
    let _ = driver.call("cc_peer_stop", json!({ "id": ts_id })).await;
    let _ = driver.call("shutdown_all", json!({})).await;
}

#[cfg(unix)]
#[tokio::test]
async fn rust_default_cc_peer_front_interops_with_ts_mesh_peer_and_node_cc_peer() {
    use agent_comms::cc_peer::{DefaultCcPeerFrontOptions, wire_default_cc_peer_front};
    use agent_comms_cc_peer::PathConfig;
    use agent_comms_core::cc_peer_bridge::{CC_PEER_FRONT_PEER_NAME, derive_alias_name};
    use agent_comms_core::identity_store::IdentitySlot;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping ts_interop front test: node_modules/.bin/tsx not present");
        return;
    };

    let seq = NEXT_SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
    let base_dir = PathBuf::from(format!("/tmp/cc-front-{}-{seq}", std::process::id()));
    let home_dir = base_dir.join("h");
    let sock_dir = base_dir.join("s");
    let data_dir = base_dir.join("d");
    let coord_cwd = base_dir.join("c");
    let claude_cwd = base_dir.join("t");
    for dir in [&home_dir, &sock_dir, &data_dir, &coord_cwd, &claude_cwd] {
        std::fs::create_dir_all(dir).expect("create temp test dir");
    }
    let _guard = TempDirGuard(base_dir);

    let home_str = home_dir.to_string_lossy().into_owned();
    let sock_str = sock_dir.to_string_lossy().into_owned();
    let data_str = data_dir.to_string_lossy().into_owned();
    let claude_cwd_str = claude_cwd.to_string_lossy().into_owned();

    let probe = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind free port");
    let port = probe.local_addr().expect("local addr").port();
    drop(probe);

    let host = StdHost::new();
    let coord_id = generate_identity(&host).expect("generate coordinator identity");
    let coord_slot = IdentitySlot {
        harness: "coord-interop".to_owned(),
        cwd: coord_cwd.to_string_lossy().into_owned(),
        dir: None,
        data_dir: Some(data_str.clone()),
        agent_session_id: None,
        stream_id: None,
    };
    let mut cfg = NativeMeshConfig::new(coord_id);
    cfg.node_options = MeshNodeOptions {
        coordinator_port: port,
        first_contact_port: None,
        slot: Some(coord_slot.clone()),
        ..MeshNodeOptions::default()
    };
    let coord = NativeMeshNode::new(cfg, NativeMeshCallbacks::default()).expect("coord node");
    coord
        .mark_slot_ephemeral(&coord_slot)
        .expect("mark coord slot ephemeral");
    coord.init().await.expect("init coord");
    wait_until(|| async { coord.holds_coordinator_role() }, "coord role").await;

    let front_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let front_err_ref = Arc::clone(&front_errors);
    let front_handle = wire_default_cc_peer_front(
        &coord,
        DefaultCcPeerFrontOptions {
            coordinator_port: port,
            hub_url: None,
            poll_interval_ms: 80,
            cc_peer_path_config: PathConfig {
                home_dir: Some(home_str.clone()),
                socket_dir: Some(sock_str.clone()),
            },
            data_dir: Some(data_str),
            worker_exe: Some(PathBuf::from(env!("CARGO_BIN_EXE_agent-comms"))),
            peer: None,
            peer_name: CC_PEER_FRONT_PEER_NAME.to_owned(),
            alias_pool: None,
            exclude_session: None,
            on_error: Some(Arc::new(move |msg| {
                front_err_ref.lock().unwrap().push(msg.to_owned());
            })),
        },
    );

    let driver = TsDriver::spawn(&repo_root, &tsx_bin);
    let ts_created = driver
        .call(
            "create_store",
            json!({
                "coordinatorPort": port,
            }),
        )
        .await
        .expect("create TS store");
    let ts_handle = ts_created["handle"].as_str().unwrap().to_owned();
    let ts_mesh_peer_id = ts_created["peerId"].as_str().unwrap().to_owned();
    driver
        .call("init", json!({ "handle": ts_handle }))
        .await
        .expect("init TS store");
    driver
        .call("store_attach_delivery_log", json!({ "handle": ts_handle }))
        .await
        .expect("attach TS delivery log");
    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_handle,
                "name": "ts-mesh-peer",
                "harness": "ts",
                "cwd": "/tmp/ts-mesh-peer",
            }),
        )
        .await
        .expect("register TS mesh agent");

    let cc_started = driver
        .call(
            "cc_peer_start",
            json!({
                "name": "ts-claude-sess",
                "homeDir": home_str,
                "socketDir": sock_str,
                "kind": "interactive",
            }),
        )
        .await
        .expect("start Node CcPeer session");
    let cc_id = cc_started["id"].as_str().unwrap().to_owned();
    let cc_pid = u32::try_from(cc_started["pid"].as_u64().unwrap()).unwrap();

    driver
        .call(
            "cc_peer_patch_version",
            json!({
                "homeDir": home_str,
                "pid": cc_pid,
                "version": "2.1.278",
                "cwd": claude_cwd_str,
                "clearCcPeerVersion": true,
            }),
        )
        .await
        .expect("patch Node CcPeer registry entry to look like Claude Code");

    wait_until(
        || async { front_handle.front().fronted_pids() == vec![cc_pid] },
        "Rust DefaultCcPeerFront fronts Node CcPeer session",
    )
    .await;

    let fronted_agent_id_cell: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    wait_until(
        || {
            let d = &driver;
            let h = ts_handle.clone();
            let out = Arc::clone(&fronted_agent_id_cell);
            async move {
                let Ok(list) = d.call("list_agents", json!({ "handle": h })).await else {
                    return false;
                };
                if let Some(found) = list
                    .as_array()
                    .and_then(|arr| arr.iter().find(|a| a["name"] == "ts-claude-sess"))
                    && let Some(id) = found["id"].as_str()
                {
                    *out.lock().unwrap() = id.to_owned();
                    return true;
                }
                false
            }
        },
        "TS MeshStore sees fronted session on shared mesh",
    )
    .await;
    let fronted_agent_id = fronted_agent_id_cell.lock().unwrap().clone();

    let task_id = driver
        .call(
            "tool_dm_start",
            json!({
                "handle": ts_handle,
                "target": fronted_agent_id,
                "content": "hello from ts mesh store",
            }),
        )
        .await
        .expect("start TS DM")["taskId"]
        .as_str()
        .unwrap()
        .to_owned();

    let accept_line_cell: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    wait_until(
        || {
            let d = &driver;
            let cid = cc_id.clone();
            let line_out = Arc::clone(&accept_line_cell);
            async move {
                let Ok(ev) = d.call("cc_peer_take_events", json!({ "id": cid })).await else {
                    return false;
                };
                for m in ev["messages"].as_array().into_iter().flatten() {
                    if let Some(body) = m["body"].as_str()
                        && body.contains("is asking to join ")
                        && let Some(found) = body.lines().find(|l| l.starts_with("accept "))
                    {
                        *line_out.lock().unwrap() = found.to_owned();
                        return true;
                    }
                }
                false
            }
        },
        "Node CcPeer receives join approval prompt from Rust DefaultCcPeerFront",
    )
    .await;
    let accept_line = accept_line_cell.lock().unwrap().clone();

    driver
        .call(
            "cc_peer_send",
            json!({
                "id": cc_id,
                "target": { "name": CC_PEER_FRONT_PEER_NAME },
                "body": accept_line,
            }),
        )
        .await
        .expect("Node CcPeer approves first-contact DM");

    let dm_outcome = driver
        .call("tool_dm_await", json!({ "taskId": task_id }))
        .await
        .expect("await TS DM");
    assert_eq!(dm_outcome["isError"], json!(false), "{dm_outcome}");

    let expected_alias = derive_alias_name(&ts_mesh_peer_id);
    wait_until(
        || {
            let d = &driver;
            let cid = cc_id.clone();
            let alias = expected_alias.clone();
            async move {
                let Ok(ev) = d.call("cc_peer_take_events", json!({ "id": cid })).await else {
                    return false;
                };
                ev["messages"].as_array().into_iter().flatten().any(|m| {
                    m["fromName"].as_str() == Some(alias.as_str())
                        && m["body"]
                            .as_str()
                            .is_some_and(|b| b.contains("hello from ts mesh store"))
                })
            }
        },
        "Node CcPeer receives TS DM via Rust re-exec reply-alias worker",
    )
    .await;

    driver
        .call(
            "cc_peer_send",
            json!({
                "id": cc_id,
                "target": { "name": expected_alias },
                "body": "reply from node cc-peer",
            }),
        )
        .await
        .expect("Node CcPeer replies to Rust alias worker");

    let ts_deliveries: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    wait_until(
        || {
            let d = &driver;
            let h = ts_handle.clone();
            let acc = Arc::clone(&ts_deliveries);
            let fronted_id = fronted_agent_id.clone();
            async move {
                if let Ok(Value::Array(batch)) = d
                    .call("store_take_deliveries", json!({ "handle": h }))
                    .await
                {
                    acc.lock().unwrap().extend(batch);
                }
                acc.lock().unwrap().iter().any(|ev| {
                    ev["type"] == "dm"
                        && ev["message"]["from"] == fronted_id
                        && ev["message"]["content"] == "reply from node cc-peer"
                })
            }
        },
        "TS MeshStore receives reply routed back from Node CcPeer through Rust alias worker",
    )
    .await;

    front_handle.stop().await;
    coord.shutdown().await;
    let _ = driver.call("cc_peer_stop", json!({ "id": cc_id })).await;
    let _ = driver.call("shutdown_all", json!({})).await;
    let errs = front_errors.lock().unwrap();
    assert!(errs.is_empty(), "unexpected front errors: {errs:?}");
}

#[tokio::test]
async fn rust_bridge_mesh_user_cli_and_tui_interops_with_ts_mesh_store() {
    use std::process::ExitCode;

    use agent_comms::chat_controller::{ChatController, ChatControllerOptions};
    use agent_comms::user_cli::{UserCliCommand, run_user_cli_with_options};
    use agent_comms::user_tui::{format_for_terminal, run_chat_tui_io, tui_prompt};
    use agent_comms_types::{DeliveryEvent, RoomMessage};
    use tokio::io::{AsyncWriteExt as _, BufReader, duplex};

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);
    impl SharedBuf {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }
    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let Some((repo_root, tsx_bin)) = find_repo_and_tsx() else {
        eprintln!("skipping user_cli_tui TS interop: node_modules/.bin/tsx not present");
        return;
    };

    let tmp_root = std::env::temp_dir().join(format!(
        "agent-comms-user-cli-tui-ts-interop-{}",
        std::process::id()
    ));
    let cli_data = tmp_root.join("cli-data");
    let cli_cwd = tmp_root.join("cli-cwd");
    let tui_data = tmp_root.join("tui-data");
    let tui_cwd = tmp_root.join("tui-cwd");
    std::fs::create_dir_all(&cli_data).unwrap();
    std::fs::create_dir_all(&cli_cwd).unwrap();
    std::fs::create_dir_all(&tui_data).unwrap();
    std::fs::create_dir_all(&tui_cwd).unwrap();
    let _guard = TempDirGuard(tmp_root);

    let coord_port = free_port().await;
    let driver = TsDriver::spawn(&repo_root, &tsx_bin);
    let ts_created = driver
        .call("create_store", json!({ "coordinatorPort": coord_port }))
        .await
        .expect("create TS coordinator");
    let ts_handle = ts_created["handle"].as_str().unwrap().to_owned();
    let ts_peer_id = ts_created["peerId"].as_str().unwrap().to_owned();
    driver
        .call("init", json!({ "handle": ts_handle }))
        .await
        .expect("init TS coordinator");
    driver
        .call(
            "store_attach_delivery_log",
            json!({ "handle": ts_handle, "autoAcceptRoomJoins": true }),
        )
        .await
        .expect("attach TS delivery log");
    driver
        .call(
            "register_agent",
            json!({
                "handle": ts_handle,
                "name": "ts-host",
                "harness": "ts",
                "cwd": "/tmp/ts-host",
            }),
        )
        .await
        .expect("register ts-host");
    let room = driver
        .call(
            "create_room",
            json!({
                "handle": ts_handle,
                "name": "ts-lobby",
                "type": "public",
                "description": "Shared TS/Rust user CLI & TUI room",
            }),
        )
        .await
        .expect("create ts-lobby");
    let ts_room_id = room["id"].as_str().unwrap().to_owned();

    let make_cli_opts = || ChatControllerOptions {
        user_name: "RustCliJoe".to_owned(),
        cwd: Some(cli_cwd.to_string_lossy().into_owned()),
        data_dir: Some(cli_data.to_string_lossy().into_owned()),
        coordinator_port: Some(coord_port),
        ..ChatControllerOptions::default()
    };

    // 1. One-shot `agents`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Agents,
        &[],
        make_cli_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8(out).unwrap().contains("ts-host"));

    // 2. One-shot `rooms`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Rooms,
        &[],
        make_cli_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8(out).unwrap().contains("ts-lobby"));

    // 3. One-shot `send`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Send,
        &[
            "ts-lobby".to_owned(),
            "hello".to_owned(),
            "from".to_owned(),
            "rust".to_owned(),
            "cli".to_owned(),
        ],
        make_cli_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));

    let ts_deliveries: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    wait_until(
        || {
            let d = &driver;
            let h = ts_handle.clone();
            let acc = Arc::clone(&ts_deliveries);
            let rid = ts_room_id.clone();
            async move {
                if let Ok(Value::Array(batch)) = d
                    .call("store_take_deliveries", json!({ "handle": h }))
                    .await
                {
                    acc.lock().unwrap().extend(batch);
                }
                acc.lock().unwrap().iter().any(|ev| {
                    ev["type"] == "room_message"
                        && ev["message"]["room"] == rid
                        && ev["message"]["content"] == "hello from rust cli"
                })
            }
        },
        "TS coordinator receives Rust CLI room message",
    )
    .await;

    // 4. One-shot `dm`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Dm,
        &[
            ts_peer_id.clone(),
            "dm".to_owned(),
            "from".to_owned(),
            "rust".to_owned(),
            "cli".to_owned(),
        ],
        make_cli_opts(),
        &mut out,
        &mut err,
    )
    .await;
    let dm_out = String::from_utf8(out).unwrap();
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert!(
        dm_out.contains("DM delivered to"),
        "expected delivered DM result, got: {dm_out}"
    );

    wait_until(
        || {
            let d = &driver;
            let h = ts_handle.clone();
            let acc = Arc::clone(&ts_deliveries);
            let tid = ts_peer_id.clone();
            async move {
                if let Ok(Value::Array(batch)) = d
                    .call("store_take_deliveries", json!({ "handle": h }))
                    .await
                {
                    acc.lock().unwrap().extend(batch);
                }
                acc.lock().unwrap().iter().any(|ev| {
                    ev["type"] == "dm"
                        && ev["message"]["to"] == tid
                        && ev["message"]["content"] == "dm from rust cli"
                })
            }
        },
        &format!(
            "TS coordinator receives Rust CLI DM (cli_out={dm_out:?}, deliveries_before={:?})",
            *ts_deliveries.lock().unwrap()
        ),
    )
    .await;

    // 5. One-shot `read`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Read,
        &["ts-lobby".to_owned()],
        make_cli_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert!(
        String::from_utf8(out)
            .unwrap()
            .contains("hello from rust cli")
    );

    // 6. Interactive Rust `chat` TUI against live TS coordinator
    let tui_ctrl = ChatController::init(ChatControllerOptions {
        user_name: "RustTuiAlice".to_owned(),
        cwd: Some(tui_cwd.to_string_lossy().into_owned()),
        data_dir: Some(tui_data.to_string_lossy().into_owned()),
        coordinator_port: Some(coord_port),
        ..ChatControllerOptions::default()
    })
    .await
    .expect("init Rust TUI ChatController");
    let tui_ctrl_ready = tui_ctrl.clone();
    wait_until(
        || {
            let ctrl = tui_ctrl_ready.clone();
            async move { ctrl.get_rooms().iter().any(|r| r.name == "ts-lobby") }
        },
        "Rust TUI receives ts-lobby from TS coordinator state sync",
    )
    .await;
    let tui_agent_id = tui_ctrl.agent_id().to_owned();

    let (client_in, server_in) = duplex(64 * 1024);
    let tui_out = SharedBuf::default();
    let tui_writer = Arc::new(Mutex::new(tui_out.clone()));
    let (_shutdown_tx, shutdown_rx) = oneshot::channel();
    let tui_handle = tokio::spawn(async move {
        run_chat_tui_io(
            tui_ctrl,
            "RustTuiAlice",
            BufReader::new(server_in),
            tui_writer,
            Some(shutdown_rx),
        )
        .await
    });

    wait_until(
        || async {
            tui_out.text().contains("Connected as") && tui_out.text().contains(&tui_prompt(None))
        },
        "Rust TUI initial greeting",
    )
    .await;

    let mut input = client_in;
    input.write_all(b"/join ts-lobby\n").await.unwrap();
    wait_until(
        || async {
            let t = tui_out.text();
            t.contains("Switched to ts-lobby.") && t.contains("hello from rust cli")
        },
        "Rust TUI /join ts-lobby loads existing history",
    )
    .await;

    input.write_all(b"tui line to ts\n").await.unwrap();
    wait_until(
        || {
            let d = &driver;
            let h = ts_handle.clone();
            let acc = Arc::clone(&ts_deliveries);
            let rid = ts_room_id.clone();
            async move {
                if let Ok(Value::Array(batch)) = d
                    .call("store_take_deliveries", json!({ "handle": h }))
                    .await
                {
                    acc.lock().unwrap().extend(batch);
                }
                acc.lock().unwrap().iter().any(|ev| {
                    ev["type"] == "room_message"
                        && ev["message"]["room"] == rid
                        && ev["message"]["content"] == "tui line to ts"
                })
            }
        },
        "TS coordinator receives plain line from Rust TUI",
    )
    .await;

    driver
        .call(
            "send_room_message",
            json!({
                "handle": ts_handle,
                "roomId": ts_room_id,
                "content": "live reply from ts",
            }),
        )
        .await
        .expect("TS sends live room reply");

    let expected_ts_line = format_for_terminal(&DeliveryEvent::RoomMessage {
        message: RoomMessage {
            id: String::new(),
            from: ts_peer_id.clone(),
            room: ts_room_id.clone(),
            content: "live reply from ts".to_owned(),
            timestamp: String::new(),
            reply_to: None,
            read_by: vec![],
            streaming_behavior: None,
        },
    });
    wait_until(
        || async { tui_out.text().contains(&expected_ts_line) },
        "Rust TUI formats live room reply from TS",
    )
    .await;

    input.write_all(b"/quit\n").await.unwrap();
    let code = tokio::time::timeout(Duration::from_secs(15), tui_handle)
        .await
        .expect("Rust TUI shutdown timed out")
        .expect("Rust TUI task panicked");
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(tui_out.text().contains("Goodbye!"));

    wait_until(
        || {
            let d = &driver;
            let h = ts_handle.clone();
            let tid = tui_agent_id.clone();
            async move {
                let Ok(list) = d.call("list_agents", json!({ "handle": h })).await else {
                    return false;
                };
                list.as_array().into_iter().flatten().any(|a| {
                    a["id"].as_str() == Some(tid.as_str())
                        && a["status"].as_str() == Some("offline")
                })
            }
        },
        "TS sees Rust TUI agent go offline after /quit",
    )
    .await;

    let _ = driver.call("shutdown_all", json!({})).await;
}
