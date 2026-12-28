//! Real Unix-socket and multi-process integration tests for `cc_peer` transport,
//! re-exec alias workers, `DefaultCcPeerFront`, and `run_cc_peer_bridge` (`#522`).

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_comms::bridge_mesh::{
    BridgeFirstContactPort, BridgeHubUrl, BridgeMeshOptions, create_bridge_mesh,
};
use agent_comms::cc_peer::{
    AliasPoolPort, BridgeCcPeerOptions, DefaultCcPeerFront, DefaultCcPeerFrontOptions,
    NativeCcPeer, NativeCcPeerOptions, ReExecAliasPool, ReExecAliasPoolOptions,
    default_send_options, run_cc_peer_bridge, wire_default_cc_peer_front,
};
use agent_comms::mesh::{NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use agent_comms::mesh::{RelayServer, RelayServerOptions};
use agent_comms::std_host::StdHost;
use agent_comms_cc_peer::{
    AliasMessage, CcPeerError, CcPeerState, InboundConnectionState, InboundEvent, InboundMessage,
    LineDecoder, NewRegistryEntryInput, PathConfig, PeerKeyFile, PeerRef, Platform, SessionKind,
    build_registry_entry, format_uuid_v4, format_wire_payload, generate_peer_token_hex,
    is_registry_filename, key_file_path, parse_key_file, parse_registry_entry, registry_file_path,
    serialize_key_file, serialize_registry_entry, sessions_dir, socket_path_for_pid,
};
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::cc_peer_bridge::{
    CC_PEER_BRIDGE_PEER_NAME, CC_PEER_FRONT_PEER_NAME, CcPeerTargetRef, compute_front_slot,
    derive_alias_name,
};
use agent_comms_core::host::Host as _;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::identity_store::{
    IdentitySlot, SlotStore, load_or_create_identity, release_identity_lock,
};
use agent_comms_core::machine_identity::{MachineIdentityOptions, load_or_create_machine_identity};
use agent_comms_core::mesh_node::MeshNodeOptions;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_types::{CommsAction, DeliveryEvent, Visibility};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::AbortHandle;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/tmp/cc-br-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create short test dir under /tmp");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn spawn_sleeper() -> Self {
        let child = Command::new("sleep")
            .arg("120")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep anchor child for simulated Claude session PID");
        Self(Some(child))
    }

    fn pid(&self) -> u32 {
        self.0.as_ref().expect("live sleeper child").id()
    }

    fn kill_now(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_now();
    }
}

fn free_tcp_port() -> u16 {
    let std_sock = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    std_sock.local_addr().expect("local addr").port()
}

fn worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_agent-comms"))
}

fn now_unix_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_millis(),
    )
    .expect("ms fits u64")
}

fn ps_lstart(pid: u32) -> String {
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .expect("run ps -o lstart=");
    assert!(out.status.success(), "ps lstart failed for pid {pid}");
    let trimmed = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(!trimmed.is_empty(), "empty lstart for pid {pid}");
    trimmed
}

/// How long a step may take that waits for no timer of its own.
const STEP_LIMIT: Duration = Duration::from_secs(12);

/// How long a node with default timings waits for the relay of its machine's coordinator before it dials the public hub: the coordinator's next poll and the time its announcement may take.
const MACHINE_RELAY_WAIT: Duration = Duration::from_secs(20);

async fn wait_until<F, Fut>(cond: F, description: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    wait_until_within(STEP_LIMIT, cond, description).await;
}

async fn wait_until_within<F, Fut>(limit: Duration, mut cond: F, description: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + limit;
    loop {
        if cond().await {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for: {description}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Simulated live local Claude Code session running on a distinct child PID with a real UDS inbox,
/// keyfile, and `"2.1.278"` registry entry so `NativeCcPeer::roster()` discovers it genuinely.
struct SimulatedClaudeSession {
    child: ChildGuard,
    pid: u32,
    home_dir: String,
    socket_path: String,
    key_path: String,
    registry_path: String,
    cwd: String,
    name: Option<String>,
    own_key: PeerKeyFile,
    inbox: Arc<Mutex<Vec<InboundMessage>>>,
    accept_abort: Option<AbortHandle>,
}

impl SimulatedClaudeSession {
    fn start(home_dir: &str, socket_dir: &str, cwd: &str, name: Option<&str>) -> Self {
        let child = ChildGuard::spawn_sleeper();
        let pid = child.pid();
        let path_config = PathConfig {
            home_dir: Some(home_dir.to_owned()),
            socket_dir: Some(socket_dir.to_owned()),
        };
        let socket_path = socket_path_for_pid(pid, &path_config, Platform::Posix);
        let sess_dir = sessions_dir(home_dir);
        std::fs::create_dir_all(socket_dir).expect("create socket dir");
        std::fs::create_dir_all(&sess_dir).expect("create sessions dir");
        let _ = std::fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path).expect("bind simulated Claude socket");

        let proc_start = ps_lstart(pid);
        let pid_domain = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        }
        .to_owned();

        let mut token_bytes = [0u8; 16];
        getrandom::fill(&mut token_bytes).expect("random token");
        let own_key = PeerKeyFile {
            peer_token: generate_peer_token_hex(&token_bytes),
            proc_start: proc_start.clone(),
            pid_domain: pid_domain.clone(),
        };
        let key_path = key_file_path(&socket_path, home_dir);
        std::fs::write(&key_path, serialize_key_file(&own_key).unwrap()).expect("write sim key");

        let mut entry = build_registry_entry(NewRegistryEntryInput {
            pid,
            session_id: format!("claude-sess-{pid}"),
            cwd: cwd.to_owned(),
            proc_start,
            pid_domain,
            messaging_socket_path: socket_path.clone(),
            kind: SessionKind::Interactive,
            name: name.map(str::to_owned),
            now_ms: now_unix_ms(),
        });
        // Real Claude Code sessions publish a numeric semver version rather than `"cc-peer"`.
        entry.version = "2.1.278".to_owned();
        entry.cc_peer_version = None;
        let registry_path = registry_file_path(pid, home_dir);
        std::fs::write(&registry_path, serialize_registry_entry(&entry).unwrap())
            .expect("write sim registry");

        let inbox = Arc::new(Mutex::new(Vec::new()));
        let inbox_ref = Arc::clone(&inbox);
        let own_tok = own_key.peer_token.clone();
        let accept_abort = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let inbox_conn = Arc::clone(&inbox_ref);
                let tok = own_tok.clone();
                tokio::spawn(async move {
                    let mut decoder = LineDecoder::new();
                    let mut conn = InboundConnectionState::new(tok, Platform::Posix);
                    let mut buf = [0u8; 4096];
                    loop {
                        match stream.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if let Ok(lines) = decoder.push_bytes(&buf[..n]) {
                                    for line in lines {
                                        if let Some(InboundEvent::Message(msg)) =
                                            conn.feed_line(&line)
                                            && conn.is_authenticated()
                                        {
                                            inbox_conn.lock().unwrap().push(msg);
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }
        })
        .abort_handle();

        Self {
            child,
            pid,
            home_dir: home_dir.to_owned(),
            socket_path,
            key_path,
            registry_path,
            cwd: cwd.to_owned(),
            name: name.map(str::to_owned),
            own_key,
            inbox,
            accept_abort: Some(accept_abort),
        }
    }

    fn messages(&self) -> Vec<InboundMessage> {
        self.inbox.lock().unwrap().clone()
    }

    async fn send_to_peer_named(&self, target_name: &str, body: &str) {
        let dir = sessions_dir(&self.home_dir);
        let mut target_sock: Option<String> = None;
        for entry_res in std::fs::read_dir(&dir)
            .expect("read sessions dir")
            .flatten()
        {
            let fname = entry_res.file_name();
            let Some(s) = fname.to_str() else { continue };
            if is_registry_filename(s).is_none() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(entry_res.path()) else {
                continue;
            };
            let Ok(reg) = parse_registry_entry(&raw) else {
                continue;
            };
            if reg.name.as_deref() == Some(target_name) && !reg.messaging_socket_path.is_empty() {
                target_sock = Some(reg.messaging_socket_path);
                break;
            }
        }
        let target_sock = target_sock
            .unwrap_or_else(|| panic!("target peer \"{target_name}\" not found in {dir}"));
        let target_key_raw = std::fs::read_to_string(key_file_path(&target_sock, &self.home_dir))
            .expect("read target keyfile");
        let target_key = parse_key_file(&target_key_raw).expect("parse target keyfile");

        let mut msg_bytes = [0u8; 16];
        getrandom::fill(&mut msg_bytes).expect("random msg id");
        let now = now_unix_ms();
        let mut state = CcPeerState::started(
            self.socket_path.clone(),
            self.name.clone(),
            Some(format!("claude-sess-{}", self.pid)),
            self.own_key.clone(),
            now,
        )
        .expect("started CcPeerState");
        let prepared = state
            .prepare_send(
                &target_sock,
                &target_key,
                body,
                &default_send_options(),
                format_uuid_v4(&msg_bytes),
                now,
            )
            .expect("prepare_send");

        let mut stream = UnixStream::connect(&target_sock)
            .await
            .expect("connect to target peer UDS");
        stream
            .write_all(&format_wire_payload(&prepared.lines))
            .await
            .expect("write exchange");
        stream.flush().await.expect("flush exchange");
        let _ = stream.shutdown().await;
    }

    fn stop(&mut self) {
        if let Some(abort) = self.accept_abort.take() {
            abort.abort();
        }
        let _ = std::fs::remove_file(&self.registry_path);
        let _ = std::fs::remove_file(&self.key_path);
        let _ = std::fs::remove_file(&self.socket_path);
        self.child.kill_now();
    }
}

impl Drop for SimulatedClaudeSession {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn start_mesh_node(
    port: u16,
    data_dir: &Path,
    harness: &str,
    cwd: &str,
) -> (NativeMeshNode, String) {
    let host = StdHost::new();
    let identity = generate_identity(&host).expect("generate test identity");
    let slot = IdentitySlot {
        harness: harness.to_owned(),
        cwd: cwd.to_owned(),
        dir: None,
        data_dir: Some(data_dir.to_string_lossy().into_owned()),
        agent_session_id: None,
        stream_id: None,
    };
    let slot_clone = slot.clone();
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = MeshNodeOptions {
        coordinator_port: port,
        first_contact_port: None,
        slot: Some(slot),
        ..MeshNodeOptions::default()
    };
    let node = NativeMeshNode::new(cfg, NativeMeshCallbacks::default()).expect("NativeMeshNode");
    node.mark_slot_ephemeral(&slot_clone)
        .expect("mark slot ephemeral");
    node.init().await.expect("init node");
    let peer_id = node.peer_id().to_owned();
    (node, peer_id)
}

#[tokio::test]
async fn native_cc_peer_and_reexec_alias_pool_roundtrip_and_cleanup() {
    let tmp = TempDirGuard::new("pool");
    let home_dir = tmp.path().join("h");
    let sock_dir = tmp.path().join("s");
    let sim_cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&sim_cwd).unwrap();

    let home_str = home_dir.to_string_lossy().into_owned();
    let sock_str = sock_dir.to_string_lossy().into_owned();
    let path_cfg = PathConfig {
        home_dir: Some(home_str.clone()),
        socket_dir: Some(sock_str.clone()),
    };

    let primary = NativeCcPeer::start(NativeCcPeerOptions {
        name: Some(CC_PEER_FRONT_PEER_NAME.to_owned()),
        kind: SessionKind::Bg,
        path_config: path_cfg.clone(),
        ..NativeCcPeerOptions::default()
    })
    .await
    .expect("start primary NativeCcPeer");

    // Same-process live socket guard must refuse a second peer on the same socket.
    let dup_err = match NativeCcPeer::start(NativeCcPeerOptions {
        name: Some("dup".to_owned()),
        kind: SessionKind::Bg,
        path_config: path_cfg.clone(),
        ..NativeCcPeerOptions::default()
    })
    .await
    {
        Ok(_) => panic!("expected duplicate bind in same process to fail"),
        Err(err) => err,
    };
    assert_eq!(dup_err.code(), "NOT_STARTED");

    let sim = SimulatedClaudeSession::start(
        &home_str,
        &sock_str,
        &sim_cwd.to_string_lossy(),
        Some("claude-local"),
    );

    let roster = primary.roster().await.expect("roster");
    assert!(
        roster
            .iter()
            .any(|e| e.pid == sim.pid && e.name.as_deref() == Some("claude-local")),
        "expected simulated Claude session in roster, got: {roster:?}"
    );

    let pool = ReExecAliasPool::new(ReExecAliasPoolOptions {
        path_config: path_cfg.clone(),
        worker_exe: Some(worker_bin()),
        on_error: None,
    });
    let alias_replies: Arc<Mutex<Vec<AliasMessage>>> = Arc::new(Mutex::new(Vec::new()));
    let replies_ref = Arc::clone(&alias_replies);
    pool.on_message(Arc::new(move |msg| {
        replies_ref.lock().unwrap().push(msg);
    }));

    let alias_name = "mesh-0123456789ab";
    let sent_id = pool
        .send(
            alias_name,
            &PeerRef::Pid(sim.pid),
            "hello via re-exec alias",
        )
        .await
        .expect("send via re-exec alias worker");
    assert!(!sent_id.is_empty());

    wait_until(
        || async { !sim.messages().is_empty() },
        "simulated session receives message from re-exec alias worker",
    )
    .await;
    let inbound = &sim.messages()[0];
    assert_eq!(inbound.from_name.as_deref(), Some(alias_name));
    assert_eq!(inbound.body, "hello via re-exec alias");

    sim.send_to_peer_named(alias_name, "reply back to alias")
        .await;
    wait_until(
        || async { !alias_replies.lock().unwrap().is_empty() },
        "ReExecAliasPool receives reply on worker stdout IPC",
    )
    .await;
    let captured = alias_replies.lock().unwrap()[0].clone();
    assert_eq!(captured.alias, alias_name);
    assert_eq!(
        captured.message.from.as_deref(),
        Some(format!("uds:{}", sim.socket_path).as_str())
    );
    assert_eq!(captured.message.body, "reply back to alias");

    pool.stop_all().await;
    primary.stop().await;

    // Both pool workers and primary peer must clean up registry/key/socket files.
    let remaining_reg: Vec<_> = std::fs::read_dir(sessions_dir(&home_str))
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_registry_filename(name).is_some())
        .collect();
    assert_eq!(remaining_reg, vec![format!("{}.json", sim.pid)]);
}

#[tokio::test]
async fn default_cc_peer_front_end_to_end_replies_approvals_yield_and_role_loss() {
    let tmp = TempDirGuard::new("front");
    let home_dir = tmp.path().join("h");
    let sock_dir = tmp.path().join("s");
    let data_dir = tmp.path().join("d");
    let coord_cwd = tmp.path().join("coord-cwd");
    let remote_cwd = tmp.path().join("remote-cwd");
    let sim_cwd = tmp.path().join("sim-cwd");
    for d in [
        &home_dir,
        &sock_dir,
        &data_dir,
        &coord_cwd,
        &remote_cwd,
        &sim_cwd,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }

    let home_str = home_dir.to_string_lossy().into_owned();
    let sock_str = sock_dir.to_string_lossy().into_owned();
    let port = free_tcp_port();

    let (coord, _coord_id) =
        start_mesh_node(port, &data_dir, "coord-host", &coord_cwd.to_string_lossy()).await;
    wait_until(
        || async { coord.holds_coordinator_role() },
        "coord wins role",
    )
    .await;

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
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
            worker_exe: Some(worker_bin()),
            peer: None,
            peer_name: CC_PEER_FRONT_PEER_NAME.to_owned(),
            alias_pool: None,
            exclude_session: None,
            on_error: Some(Arc::new(move |msg| {
                front_err_ref.lock().unwrap().push(msg.to_owned());
            })),
        },
    );

    let (remote, remote_id) = start_mesh_node(
        port,
        &data_dir,
        "remote-peer",
        &remote_cwd.to_string_lossy(),
    )
    .await;
    remote
        .register_agent(&RegisterAgentInput {
            name: "remote-peer".to_owned(),
            harness: "test".to_owned(),
            cwd: remote_cwd.to_string_lossy().into_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register remote agent");

    let remote_deliveries: Arc<Mutex<Vec<DeliveryEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let remote_del_ref = Arc::clone(&remote_deliveries);
    remote.set_on_delivery(Some(Arc::new(move |_target, ev| {
        remote_del_ref.lock().unwrap().push(ev.clone());
    })));

    let sim = SimulatedClaudeSession::start(
        &home_str,
        &sock_str,
        &sim_cwd.to_string_lossy(),
        Some("claude-fronted"),
    );

    wait_until(
        || async { front_handle.front().fronted_pids() == vec![sim.pid] },
        "default front attaches simulated session",
    )
    .await;

    wait_until(
        || {
            let remote_ref = remote.clone();
            let remote_id_copy = remote_id.clone();
            async move {
                remote_ref
                    .list_agents(&remote_id_copy)
                    .iter()
                    .any(|a| a.name == "claude-fronted")
            }
        },
        "remote peer sees fronted session agent on mesh",
    )
    .await;
    let fronted_agent_id = remote
        .list_agents(&remote_id)
        .into_iter()
        .find(|a| a.name == "claude-fronted")
        .expect("fronted agent visible")
        .id;

    // 1. Remote sends first-contact DM; fronted session receives join prompt, approves via
    // `accept <room> <requester>`, then receives DM from reply alias `mesh-<first12>`.
    let remote_dm = remote.clone();
    let target_dm = fronted_agent_id.clone();
    let remote_id_dm = remote_id.clone();
    let dm_task = tokio::spawn(async move {
        let ctx = agent_comms_core::tool::CommsContext {
            agent_id: remote_id_dm,
            harness: "test".to_owned(),
            cwd: "/tmp/remote".to_owned(),
            pid: std::process::id(),
        };
        remote_dm
            .execute_comms_action(
                &ctx,
                CommsAction::Dm {
                    target: target_dm,
                    content: "hi claude via first-contact dm".to_owned(),
                    streaming_behavior: None,
                },
            )
            .await
    });

    wait_until(
        || async {
            sim.messages()
                .iter()
                .any(|m| m.body.contains("is asking to join ") && m.body.contains("accept "))
        },
        "simulated session receives room_join_request approval instructions",
    )
    .await;

    let accept_line = sim
        .messages()
        .iter()
        .find_map(|m| {
            m.body
                .lines()
                .find(|line| line.starts_with("accept "))
                .map(str::to_owned)
        })
        .expect("accept line in join prompt");
    sim.send_to_peer_named(CC_PEER_FRONT_PEER_NAME, &accept_line)
        .await;

    let dm_outcome = dm_task.await.expect("dm_task join");
    assert!(!dm_outcome.is_error, "{}", dm_outcome.content);

    let expected_alias = derive_alias_name(&remote_id);
    wait_until(
        || async {
            sim.messages().iter().any(|m| {
                m.from_name.as_deref() == Some(expected_alias.as_str())
                    && m.body.contains("hi claude via first-contact dm")
            })
        },
        "simulated session receives DM from correspondent's reply alias",
    )
    .await;

    // 2. Reply to the alias -> arrives back on remote as a mesh DM.
    sim.send_to_peer_named(&expected_alias, "dm reply back from claude")
        .await;
    wait_until(
        || async {
            remote_deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::Dm { message }
                        if message.from == fronted_agent_id && message.content == "dm reply back from claude"
                )
            })
        },
        "remote peer receives DM reply sent to alias",
    )
    .await;

    // 3. Shared room message -> alias context updates to room (#289) -> reply returns to room!
    let fronted_project_room_id = agent_comms_core::bridge::plan_project_room(
        StdHost::new().path_style(),
        &fronted_agent_id,
        &sim.cwd,
    )
    .unwrap()
    .room_id;

    let remote_join = remote.clone();
    let proj_room_join = fronted_project_room_id.clone();
    let remote_id_join = remote_id.clone();
    let join_task = tokio::spawn(async move {
        remote_join
            .join_room(&proj_room_join, &remote_id_join)
            .await
    });
    wait_until(
        || async {
            sim.messages().iter().any(|m| {
                m.body
                    .contains(&format!("accept {fronted_project_room_id} {remote_id}"))
            })
        },
        "fronted receives join request for its project room",
    )
    .await;
    sim.send_to_peer_named(
        CC_PEER_FRONT_PEER_NAME,
        &format!("accept {fronted_project_room_id} {remote_id}"),
    )
    .await;
    join_task
        .await
        .unwrap()
        .expect("remote joined fronted project room");

    remote
        .send_room_message(
            &fronted_project_room_id,
            &remote_id,
            "hello room from remote",
            None,
            None,
        )
        .await
        .expect("remote sends room message");
    wait_until(
        || async {
            sim.messages().iter().any(|m| {
                m.from_name.as_deref() == Some(expected_alias.as_str())
                    && m.body.contains("hello room from remote")
            })
        },
        "simulated session receives room message via reply alias",
    )
    .await;

    // Reply on the SAME alias now posts back into the room instead of a DM!
    sim.send_to_peer_named(&expected_alias, "room reply from claude")
        .await;
    wait_until(
        || async {
            remote_deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::RoomMessage { message }
                        if message.room == fronted_project_room_id
                            && message.from == fronted_agent_id
                            && message.content == "room reply from claude"
                )
            })
        },
        "remote receives room reply posted into originating room",
    )
    .await;

    // 4. Ordinary inbound message to `agent-comms-front` posts to project room with sender prefix.
    sim.send_to_peer_named(CC_PEER_FRONT_PEER_NAME, "ordinary session chatter")
        .await;
    wait_until(
        || async {
            remote_deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::RoomMessage { message }
                        if message.room == fronted_project_room_id
                            && message.content == "claude-fronted: ordinary session chatter"
                )
            })
        },
        "remote receives project room post from ordinary inbound message",
    )
    .await;

    // 5. Slot lock yield: when a live bridge takes the slot lock `(claude-code, sim.cwd)`,
    // front must detach the session on the next tick.
    let slot = compute_front_slot(&sim.cwd, Some(&data_dir.to_string_lossy()));
    let host = StdHost::new();
    let mut slot_store = SlotStore::new();
    let _ = load_or_create_identity(&mut slot_store, &host, &slot)
        .expect("acquire live bridge slot lock");

    wait_until(
        || async { front_handle.front().fronted_pids().is_empty() },
        "default front yields session once live bridge acquires slot lock",
    )
    .await;

    // 6. Release bridge slot lock -> front re-attaches; then lose coordinator role -> front stops & detaches.
    release_identity_lock(&host, &slot).expect("release bridge slot lock");
    wait_until(
        || async { front_handle.front().fronted_pids() == vec![sim.pid] },
        "default front re-attaches after bridge lock clears",
    )
    .await;

    // 6b. A bare `agent-comms` (the stdio MCP server) holds the session's slot as harness `mcp`, not
    // `claude-code`. It serves the session just as the channel bridge does, so the front must yield to
    // it too, or the coordinator builds a second mesh node for every such session.
    let mcp_slot = IdentitySlot {
        harness: "mcp".to_owned(),
        ..slot.clone()
    };
    let _ = load_or_create_identity(&mut slot_store, &host, &mcp_slot)
        .expect("acquire live mcp bridge slot lock");
    wait_until(
        || async { front_handle.front().fronted_pids().is_empty() },
        "default front yields session once a live mcp bridge acquires its slot lock",
    )
    .await;
    release_identity_lock(&host, &mcp_slot).expect("release mcp bridge slot lock");
    wait_until(
        || async { front_handle.front().fronted_pids() == vec![sim.pid] },
        "default front re-attaches after the mcp bridge lock clears",
    )
    .await;

    coord.shutdown().await;
    wait_until(
        || async { front_handle.front().fronted_pids().is_empty() },
        "coordinator shutdown triggers coordinator role loss and detaches front",
    )
    .await;

    front_handle.stop().await;
    remote.shutdown().await;
    let errs = front_errors.lock().unwrap();
    assert!(errs.is_empty(), "unexpected front errors: {errs:?}");
}

#[tokio::test]
async fn cc_peer_bridge_lends_shared_peer_to_default_front_and_excludes_target() {
    let tmp = TempDirGuard::new("br");
    let home_dir = tmp.path().join("h");
    let sock_dir = tmp.path().join("s");
    let data_dir = tmp.path().join("d");
    let bridge_cwd = tmp.path().join("bridge-cwd");
    let target_cwd = tmp.path().join("target-cwd");
    let other_cwd = tmp.path().join("other-cwd");
    let remote_cwd = tmp.path().join("remote-cwd");
    for d in [
        &home_dir,
        &sock_dir,
        &data_dir,
        &bridge_cwd,
        &target_cwd,
        &other_cwd,
        &remote_cwd,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }

    let home_str = home_dir.to_string_lossy().into_owned();
    let sock_str = sock_dir.to_string_lossy().into_owned();
    let port = free_tcp_port();

    // Target session bridged directly + second unbridged session that default front should front.
    let target_sess = SimulatedClaudeSession::start(
        &home_str,
        &sock_str,
        &target_cwd.to_string_lossy(),
        Some("bridged-target"),
    );
    let other_sess = SimulatedClaudeSession::start(
        &home_str,
        &sock_str,
        &other_cwd.to_string_lossy(),
        Some("unbridged-other"),
    );

    let bridge = run_cc_peer_bridge(BridgeCcPeerOptions {
        target: CcPeerTargetRef::Name("bridged-target".to_owned()),
        cwd: Some(bridge_cwd.to_string_lossy().into_owned()),
        data_dir: Some(data_dir.to_string_lossy().into_owned()),
        cc_peer_path_config: PathConfig {
            home_dir: Some(home_str.clone()),
            socket_dir: Some(sock_str.clone()),
        },
        coordinator_port: port,
        hub_url: None,
        first_contact_port: None,
        front_poll_interval_ms: 80,
        worker_exe: Some(worker_bin()),
        alias_pool: None,
        on_error: None,
    })
    .await
    .expect("run_cc_peer_bridge");

    // Front lends bridge's peer: fronts `unbridged-other` ONLY, never double-fronting `bridged-target`.
    wait_until(
        || async { bridge.front_handle().front().fronted_pids() == vec![other_sess.pid] },
        "front attaches only unbridged-other while excluding bridged-target",
    )
    .await;

    let (remote, remote_id) =
        start_mesh_node(port, &data_dir, "observer", &remote_cwd.to_string_lossy()).await;
    remote
        .register_agent(&RegisterAgentInput {
            name: "observer".to_owned(),
            harness: "test".to_owned(),
            cwd: remote_cwd.to_string_lossy().into_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register observer");

    let remote_deliveries: Arc<Mutex<Vec<DeliveryEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let del_ref = Arc::clone(&remote_deliveries);
    remote.set_on_delivery(Some(Arc::new(move |_id, ev| {
        del_ref.lock().unwrap().push(ev.clone());
    })));

    // Join bridge's project room; target sends to bridge -> arrives in bridge's project room!
    let bridge_room = bridge.room_id().to_owned();
    let r_clone = remote.clone();
    let br_clone = bridge_room.clone();
    let rid_clone = remote_id.clone();
    let join_task = tokio::spawn(async move { r_clone.join_room(&br_clone, &rid_clone).await });

    wait_until(
        || async {
            target_sess.messages().iter().any(|m| {
                m.body
                    .contains(&format!("accept {bridge_room} {remote_id}"))
            })
        },
        "bridged target receives bridge room join request prompt naming agent-comms-bridge",
    )
    .await;
    assert!(
        target_sess
            .messages()
            .iter()
            .any(|m| m.body.contains(&format!("\"{CC_PEER_BRIDGE_PEER_NAME}\"")))
    );

    target_sess
        .send_to_peer_named(
            CC_PEER_BRIDGE_PEER_NAME,
            &format!("accept {bridge_room} {remote_id}"),
        )
        .await;
    join_task.await.unwrap().expect("remote joined bridge room");

    // Bidirectional relay over bridge: remote room message -> target_sess; target_sess -> remote!
    remote
        .send_room_message(&bridge_room, &remote_id, "ping from observer", None, None)
        .await
        .expect("remote sends to bridge room");
    wait_until(
        || async {
            target_sess
                .messages()
                .iter()
                .any(|m| m.body.contains("ping from observer"))
        },
        "target session receives mesh room message via bridge",
    )
    .await;

    target_sess
        .send_to_peer_named(CC_PEER_BRIDGE_PEER_NAME, "hello from bridged target")
        .await;
    wait_until(
        || async {
            remote_deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::RoomMessage { message }
                        if message.room == bridge_room
                            && message.content == "bridged-target: hello from bridged target"
                )
            })
        },
        "observer receives bridged target's inbound message in project room",
    )
    .await;

    remote.shutdown().await;
    bridge.shutdown().await;
}

#[tokio::test]
async fn default_cc_peer_front_alias_start_failure_fallback_and_stale_alias_notice() {
    struct FailingAliasPool {
        listener: Mutex<Option<agent_comms::cc_peer::AliasMessageCallback>>,
    }

    #[async_trait::async_trait]
    impl AliasPoolPort for FailingAliasPool {
        fn on_message(&self, listener: agent_comms::cc_peer::AliasMessageCallback) {
            *self.listener.lock().unwrap() = Some(listener);
        }

        async fn send(
            &self,
            _alias: &str,
            _target: &PeerRef,
            _body: &str,
        ) -> Result<String, CcPeerError> {
            Err(CcPeerError::AliasStartFailed(
                "injected alias start failure".to_owned(),
            ))
        }

        async fn stop_all(&self) {}
    }

    let tmp = TempDirGuard::new("fail");
    let home_dir = tmp.path().join("h");
    let sock_dir = tmp.path().join("s");
    let data_dir = tmp.path().join("d");
    let coord_cwd = tmp.path().join("coord-cwd");
    let remote_cwd = tmp.path().join("remote-cwd");
    let sim_cwd = tmp.path().join("sim-cwd");
    for d in [
        &home_dir,
        &sock_dir,
        &data_dir,
        &coord_cwd,
        &remote_cwd,
        &sim_cwd,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }

    let home_str = home_dir.to_string_lossy().into_owned();
    let sock_str = sock_dir.to_string_lossy().into_owned();
    let port = free_tcp_port();

    let (_coord, _coord_id) =
        start_mesh_node(port, &data_dir, "coord-host", &coord_cwd.to_string_lossy()).await;
    let (remote, remote_id) = start_mesh_node(
        port,
        &data_dir,
        "remote-peer",
        &remote_cwd.to_string_lossy(),
    )
    .await;
    remote
        .register_agent(&RegisterAgentInput {
            name: "remote-peer".to_owned(),
            harness: "test".to_owned(),
            cwd: remote_cwd.to_string_lossy().into_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register remote agent");

    let sim = SimulatedClaudeSession::start(
        &home_str,
        &sock_str,
        &sim_cwd.to_string_lossy(),
        Some("claude-fallback"),
    );

    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let errors_ref = Arc::clone(&errors);
    let failing_pool = Arc::new(FailingAliasPool {
        listener: Mutex::new(None),
    });

    let front = DefaultCcPeerFront::new(DefaultCcPeerFrontOptions {
        coordinator_port: port,
        hub_url: None,
        poll_interval_ms: 80,
        cc_peer_path_config: PathConfig {
            home_dir: Some(home_str.clone()),
            socket_dir: Some(sock_str.clone()),
        },
        data_dir: Some(data_dir.to_string_lossy().into_owned()),
        worker_exe: None,
        peer: None,
        peer_name: CC_PEER_FRONT_PEER_NAME.to_owned(),
        alias_pool: Some(failing_pool.clone()),
        exclude_session: None,
        on_error: Some(Arc::new(move |msg| {
            errors_ref.lock().unwrap().push(msg.to_owned());
        })),
    });
    front.start();

    wait_until(
        || async { front.fronted_pids() == vec![sim.pid] },
        "front attaches session under injected FailingAliasPool",
    )
    .await;
    let fronted_id_cell: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let remote_ref = remote.clone();
    let rid_ref = remote_id.clone();
    let cell_ref = Arc::clone(&fronted_id_cell);
    wait_until(
        || {
            let remote = remote_ref.clone();
            let rid = rid_ref.clone();
            let cell = Arc::clone(&cell_ref);
            async move {
                if let Some(agent) = remote
                    .list_agents(&rid)
                    .into_iter()
                    .find(|a| a.name == "claude-fallback")
                {
                    *cell.lock().unwrap() = agent.id;
                    true
                } else {
                    false
                }
            }
        },
        "fronted agent visible on remote node",
    )
    .await;
    let fronted_id = fronted_id_cell.lock().unwrap().clone();

    // Trigger a DM (after accepting first-contact join) so alias send fails -> fallback via front peer.
    let remote_dm = remote.clone();
    let fronted_target = fronted_id.clone();
    let rid_dm = remote_id.clone();
    let dm_task = tokio::spawn(async move {
        let ctx = agent_comms_core::tool::CommsContext {
            agent_id: rid_dm,
            harness: "test".to_owned(),
            cwd: "/tmp/remote".to_owned(),
            pid: std::process::id(),
        };
        remote_dm
            .execute_comms_action(
                &ctx,
                CommsAction::Dm {
                    target: fronted_target,
                    content: "fallback message body".to_owned(),
                    streaming_behavior: None,
                },
            )
            .await
    });

    wait_until(
        || async {
            sim.messages()
                .iter()
                .any(|m| m.body.starts_with(&remote_id))
        },
        "join request arrives on front peer",
    )
    .await;
    let accept_line = sim
        .messages()
        .iter()
        .find_map(|m| {
            m.body
                .lines()
                .find(|l| l.starts_with("accept "))
                .map(str::to_owned)
        })
        .unwrap();
    sim.send_to_peer_named(CC_PEER_FRONT_PEER_NAME, &accept_line)
        .await;
    assert!(!dm_task.await.unwrap().is_error);

    wait_until(
        || async {
            sim.messages().iter().any(|m| {
                m.from_name.as_deref() == Some(CC_PEER_FRONT_PEER_NAME)
                    && m.body.contains("fallback message body")
                    && m.body.contains("Cannot reply:")
                    && m.body.contains(&remote_id)
            })
        },
        "simulated session receives fallback notice when alias fails to start",
    )
    .await;
    assert!(
        errors
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.contains("injected alias start failure")),
        "expected alias failure reported on front on_error: {:?}",
        *errors.lock().unwrap()
    );

    // Emit a stale alias reply through the injected alias pool listener -> exact stale-alias notice.
    let cb = failing_pool
        .listener
        .lock()
        .unwrap()
        .clone()
        .expect("alias listener registered");
    cb(AliasMessage {
        alias: "mesh-stale".to_owned(),
        message: InboundMessage {
            from: Some(format!("uds:{}", sim.socket_path)),
            from_session: None,
            from_name: Some("claude-fallback".to_owned()),
            from_mode: None,
            hop_chain: None,
            body: "lost reply".to_owned(),
            msg_id: "stale-msg-1".to_owned(),
        },
    });

    wait_until(
        || async {
            sim.messages().iter().any(|m| {
                m.body
                    .contains("peer \"mesh-stale\" is no longer a known correspondent")
            })
        },
        "simulated session receives stale-alias notice",
    )
    .await;

    front.stop().await;
    remote.shutdown().await;
}

/// A session served by the default front is reached from another machine the way a bridge is: by a
/// peer that trusts nothing but this machine.
#[tokio::test]
async fn a_fronted_session_is_admitted_by_a_machine_that_trusts_only_this_one() {
    let tmp = TempDirGuard::new("vouch");
    let dir = |name: &str| {
        let path = tmp.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let (home, sock, data, far_data) = (dir("h"), dir("s"), dir("d"), dir("far"));
    let (coord_cwd, sim_cwd, far_cwd) = (dir("coord-cwd"), dir("sim-cwd"), dir("far-cwd"));
    let text = |path: &Path| path.to_string_lossy().into_owned();

    let hub_identity = generate_identity(&StdHost::new()).expect("hub identity");
    let hub = RelayServer::start(RelayServerOptions::new(
        "127.0.0.1",
        Arc::new(hub_identity.to_wire_mesh_identity().expect("hub key")),
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start hub");
    let hub_url = hub.addresses()[0].clone();

    let far_slot = IdentitySlot {
        harness: "mcp".to_owned(),
        cwd: text(&far_cwd),
        dir: None,
        data_dir: Some(text(&far_data)),
        agent_session_id: None,
        stream_id: None,
    };
    let far = create_bridge_mesh(
        &far_slot,
        BridgeMeshOptions {
            coordinator_port: Some(free_tcp_port()),
            hub_url: BridgeHubUrl::Custom(hub_url.clone()),
            first_contact_port: BridgeFirstContactPort::Disabled,
            presence_readvertise_interval_ms: Some(300),
            enable_version_check: false,
            ..BridgeMeshOptions::default()
        },
    )
    .expect("far bridge");
    far.node.init().await.expect("init far bridge");
    far.node
        .register_agent(&RegisterAgentInput {
            name: "far".to_owned(),
            harness: "mcp".to_owned(),
            cwd: text(&far_cwd),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register far agent");
    let here = load_or_create_machine_identity(
        &StdHost::new(),
        Some(&MachineIdentityOptions {
            dir: Some(text(&data)),
        }),
    )
    .expect("this machine");
    far.node
        .add_trusted_gateway_machine(&hex_encode_lower(&here.device_id))
        .await
        .expect("far trusts this machine");

    let port = free_tcp_port();
    let (coord, _) = start_mesh_node(port, &data, "coord-host", &text(&coord_cwd)).await;
    coord
        .add_trusted_gateway_machine(&far.machine_id)
        .await
        .expect("this machine trusts far");
    wait_until(
        || async { coord.holds_coordinator_role() },
        "coord wins role",
    )
    .await;
    let front_handle = wire_default_cc_peer_front(
        &coord,
        DefaultCcPeerFrontOptions {
            coordinator_port: port,
            hub_url: Some(hub_url),
            poll_interval_ms: 80,
            cc_peer_path_config: PathConfig {
                home_dir: Some(text(&home)),
                socket_dir: Some(text(&sock)),
            },
            data_dir: Some(text(&data)),
            worker_exe: Some(worker_bin()),
            peer: None,
            peer_name: CC_PEER_FRONT_PEER_NAME.to_owned(),
            alias_pool: None,
            exclude_session: None,
            on_error: None,
        },
    );
    let _sim = SimulatedClaudeSession::start(
        &text(&home),
        &text(&sock),
        &text(&sim_cwd),
        Some("claude-fronted"),
    );

    // The coordinator here has no hub and so never offers the session a relay.
    wait_until_within(
        MACHINE_RELAY_WAIT + STEP_LIMIT,
        || async {
            far.node
                .list_agents(far.node.peer_id())
                .iter()
                .any(|agent| agent.name == "claude-fronted")
        },
        "the far machine admits the fronted session",
    )
    .await;

    front_handle.stop().await;
    coord.shutdown().await;
    far.shutdown().await;
    hub.stop().await;
}

/// Enough sessions that some have a lower and some a higher device id than the relay holder, since only the lower id of a pair dials.
const FRONTED_SESSIONS: usize = 5;

/// One machine whose coordinator serves the default front and holds an uplink to a public hub.
struct FrontedMachine {
    tmp: TempDirGuard,
    hub: Arc<RelayServer>,
    coord: NativeMeshNode,
    front: agent_comms::cc_peer::DefaultCcPeerFrontHandle,
}

impl FrontedMachine {
    async fn start(tag: &str) -> Self {
        let tmp = TempDirGuard::new(tag);
        for name in ["h", "s", "d", "coord-cwd"] {
            std::fs::create_dir_all(tmp.path().join(name)).unwrap();
        }
        let text = |name: &str| tmp.path().join(name).to_string_lossy().into_owned();
        let hub_identity = generate_identity(&StdHost::new()).expect("hub identity");
        let hub = RelayServer::start(RelayServerOptions::new(
            "127.0.0.1",
            Arc::new(hub_identity.to_wire_mesh_identity().expect("hub key")),
            Arc::new(|_| true),
            Arc::new(|_| {}),
        ))
        .await
        .expect("start hub");
        let hub_url = hub.addresses()[0].clone();

        let port = free_tcp_port();
        let coord = create_bridge_mesh(
            &IdentitySlot {
                harness: "mcp".to_owned(),
                cwd: text("coord-cwd"),
                dir: None,
                data_dir: Some(text("d")),
                agent_session_id: None,
                stream_id: None,
            },
            BridgeMeshOptions {
                coordinator_port: Some(port),
                hub_url: BridgeHubUrl::Custom(hub_url.clone()),
                first_contact_port: BridgeFirstContactPort::Disabled,
                // A session hears of the relay at the next of these ticks.
                presence_readvertise_interval_ms: Some(300),
                enable_version_check: false,
                ..BridgeMeshOptions::default()
            },
        )
        .expect("coordinator bridge")
        .node
        .clone();
        coord.init().await.expect("init coordinator");
        // A node without an agent, or on a machine that trusts nobody elsewhere, wants no hub session and so serves no relay.
        coord
            .register_agent(&RegisterAgentInput {
                name: "coordinator".to_owned(),
                harness: "mcp".to_owned(),
                cwd: text("coord-cwd"),
                pid: f64::from(std::process::id()),
                visibility: Visibility::Visible,
                tags: Vec::new(),
            })
            .await
            .expect("register the coordinator's agent");
        coord
            .add_trusted_gateway_machine(&hex_encode_lower(&hub_identity.device_id))
            .await
            .expect("this machine trusts another");
        wait_until(
            || async { coord.holds_coordinator_role() && coord.relay_offer().is_some() },
            "coordinator wins the role and serves its relay",
        )
        .await;
        let front = wire_default_cc_peer_front(
            &coord,
            DefaultCcPeerFrontOptions {
                coordinator_port: port,
                hub_url: Some(hub_url),
                poll_interval_ms: 80,
                cc_peer_path_config: PathConfig {
                    home_dir: Some(text("h")),
                    socket_dir: Some(text("s")),
                },
                data_dir: Some(text("d")),
                worker_exe: Some(worker_bin()),
                peer: None,
                peer_name: CC_PEER_FRONT_PEER_NAME.to_owned(),
                alias_pool: None,
                exclude_session: None,
                on_error: None,
            },
        );
        Self {
            tmp,
            hub,
            coord,
            front,
        }
    }

    fn text(&self, name: &str) -> String {
        self.tmp.path().join(name).to_string_lossy().into_owned()
    }

    fn session(&self, folder: &str, name: &str) -> SimulatedClaudeSession {
        std::fs::create_dir_all(self.tmp.path().join(folder)).unwrap();
        SimulatedClaudeSession::start(
            &self.text("h"),
            &self.text("s"),
            &self.text(folder),
            Some(name),
        )
    }

    /// Agent id of each session the coordinator lists as online, by session name.
    fn online_agent_ids(&self) -> std::collections::BTreeMap<String, String> {
        self.coord
            .list_agents(self.coord.peer_id())
            .into_iter()
            .filter(|agent| {
                agent.id != self.coord.peer_id()
                    && agent.status != agent_comms_types::AgentStatus::Offline
            })
            .map(|agent| (agent.name, agent.id))
            .collect()
    }

    /// Device id the identity file of `folder` holds.
    fn folder_id(&self, folder: &str) -> String {
        let slot = compute_front_slot(&self.text(folder), Some(&self.text("d")));
        let identity = agent_comms_core::identity_store::load_identity_for_front(
            &mut SlotStore::new(),
            &StdHost::new(),
            &slot,
        )
        .expect("folder identity");
        hex_encode_lower(&identity.device_id)
    }

    /// Waits until each of `sessions` is an agent of its own that reaches the hub only through the coordinator's relay.
    async fn settles_behind_one_uplink(&self, sessions: usize) {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let agents = self.online_agent_ids().len();
            let relayed = self.coord.relay_routable_client_count();
            let uplinks = self.hub.connection_count();
            if (agents, relayed, uplinks) == (sessions, sessions, 1) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "want {sessions} agents, {sessions} relay clients and 1 hub connection, got {agents}, {relayed} and {uplinks}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn stop(self) {
        self.front.stop().await;
        self.coord.shutdown().await;
        self.hub.stop().await;
    }
}

#[tokio::test]
async fn fronted_sessions_in_folders_of_their_own_share_one_hub_connection() {
    let machine = FrontedMachine::start("own").await;
    let _sessions: Vec<_> = (0..FRONTED_SESSIONS)
        .map(|i| machine.session(&format!("cwd-{i}"), &format!("claude-{i}")))
        .collect();
    machine.settles_behind_one_uplink(FRONTED_SESSIONS).await;
    machine.stop().await;
}

#[tokio::test]
async fn fronted_sessions_in_one_folder_are_separate_agents_and_share_one_hub_connection() {
    let machine = FrontedMachine::start("same").await;
    let _sessions: Vec<_> = (0..FRONTED_SESSIONS)
        .map(|i| machine.session("cwd", &format!("claude-{i}")))
        .collect();
    machine.settles_behind_one_uplink(FRONTED_SESSIONS).await;

    let ids: std::collections::BTreeSet<String> =
        machine.online_agent_ids().into_values().collect();
    assert_eq!(ids.len(), FRONTED_SESSIONS, "each session has its own id");
    assert!(
        ids.contains(&machine.folder_id("cwd")),
        "one session keeps the identity the folder already had"
    );
    machine.stop().await;
}

#[tokio::test]
async fn the_identity_of_a_folder_passes_to_the_oldest_session_left_in_it() {
    let machine = FrontedMachine::start("pass").await;
    let mut sessions = Vec::new();
    for name in ["oldest", "middle", "newest"] {
        sessions.push(machine.session("cwd", name));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    machine.settles_behind_one_uplink(3).await;
    let folder_id = machine.folder_id("cwd");
    let before = machine.online_agent_ids();
    assert_eq!(before.get("oldest"), Some(&folder_id));

    sessions.remove(0).stop();
    wait_until(
        || async { machine.online_agent_ids().get("middle") == Some(&folder_id) },
        "the oldest session left takes the identity of the folder",
    )
    .await;
    machine.settles_behind_one_uplink(2).await;
    assert_eq!(
        machine.online_agent_ids().get("newest"),
        before.get("newest"),
        "a session that is not next in line keeps its own identity"
    );
    machine.stop().await;
}
