//! Bidirectional real-socket mutual-TLS interoperability tests between Rust's
//! `NativeMeshNode` and TypeScript's `MeshStore` + `WireMeshTransport`.
//!
//! Spawns `<repo_root>/node_modules/.bin/tsx` against a temporary helper script
//! in `std::env::temp_dir()` when Node/tsx dependencies are present; skips cleanly
//! in pure-Rust checkouts without `node_modules`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_comms::mesh::{NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use agent_comms::std_host::StdHost;
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::mesh_node::{ListenerPolicy, MeshNodeOptions};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_types::{RoomType, Visibility};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use wire_mesh_wire::management::ManageOutcome;

static NEXT_SCRIPT_SEQ: AtomicU64 = AtomicU64::new(1);

const TS_HELPER_SOURCE: &str = r#"
import * as fs from "node:fs";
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
const { wireTestTransportWithHub } = await import(moduleUrl("src/test/test-transport.ts"));

interface StoreEntry {
  store: InstanceType<typeof MeshStore>;
  transport: Awaited<ReturnType<typeof wireTestTransportWithHub>>["transport"];
}

const stores = new Map<string, StoreEntry>();
let nextHandle = 1;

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
      });
      const { transport } = await wireTestTransportWithHub(store, {
        pendingConnectionTimeoutMs: 1_000,
        presenceReadvertiseIntervalMs: 120,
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
    case "shutdown_store": {
      const store = getStore(params.handle);
      await store.shutdown();
      stores.delete(params.handle);
      return { ok: true };
    }
    case "shutdown_all": {
      for (const [, entry] of [...stores.entries()]) {
        await entry.store.shutdown().catch(() => undefined);
      }
      stores.clear();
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
    for (const [, entry] of stores.entries()) {
      await entry.store.shutdown().catch(() => undefined);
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
    let deadline = Instant::now() + Duration::from_secs(15);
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

    // Bidirectional state_update: Rust creates a room + message, TS receives it.
    let rust_room = rust_joiner
        .create_room(
            "rust-joiner-room",
            RoomType::Public,
            &rust_id,
            "from Rust joiner",
        )
        .await
        .expect("rust create room");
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
