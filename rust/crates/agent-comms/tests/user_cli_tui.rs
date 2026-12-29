//! Real-socket integration tests for `#523`:
//! - `create_bridge_mesh` / `create_bridge_mesh_from_identity` identity, lock, gateway trust, hub,
//!   first-contact discovery, and background release drift checks (`OWN_PACKAGE_VERSION`),
//! - `ChatController` error routing (UI listener vs stderr fallback),
//! - One-shot `send` / `dm` / `rooms` / `agents` / `read` user CLI commands,
//! - Cooked line-oriented `chat` TUI slash commands, plain room send, live delivery events, and
//!   clean `/quit` & EOF shutdown,
//! - Real OS process termination signals (`SIGTERM`, `SIGINT`, `SIGHUP`) handing over coordinator
//!   port ownership and releasing the slot lock.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_comms::OWN_PACKAGE_VERSION;
use agent_comms::bridge_mesh::{
    BridgeFirstContactPort, BridgeHubUrl, BridgeMeshOptions, create_bridge_mesh,
    create_bridge_mesh_from_identity,
};
use agent_comms::chat_controller::{ChatController, ChatControllerOptions};
use agent_comms::mesh::{NativeMeshCallbacks, RelayServer, RelayServerOptions};
use agent_comms::shutdown_signals::{
    ShutdownDisposition, ShutdownSignalOptions, install_shutdown_signal_handlers,
};
use agent_comms::std_host::StdHost;
use agent_comms::user_cli::{UserCliCommand, run_user_cli_with_options};
use agent_comms::user_tui::{format_for_terminal, run_chat_tui_io, tui_prompt};
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::host::Host as _;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::identity_store::{
    IdentitySlot, SlotStore, load_identity_for_front, load_or_create_identity, probe_slot_owner,
};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::tool::CommsContext;
use agent_comms_types::{AgentStatus, CommsAction, DeliveryEvent, RoomType, Visibility};
use tokio::io::{AsyncWriteExt as _, BufReader, duplex};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::oneshot;

const TEST_TIMEOUT_SECS: u64 = 15;
const LOOPBACK: &str = "127.0.0.1";
static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "agent-comms-user-cli-tui-{label}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
struct ChildKillGuard(Option<std::process::Child>);

#[cfg(unix)]
impl ChildKillGuard {
    fn child_mut(&mut self) -> &mut std::process::Child {
        self.0.as_mut().expect("child guard empty")
    }

    fn into_inner(mut self) -> std::process::Child {
        self.0.take().expect("child guard empty")
    }
}

#[cfg(unix)]
impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind tcp 0");
    listener.local_addr().expect("local addr").port()
}

async fn free_udp_port() -> u16 {
    let sock = UdpSocket::bind("0.0.0.0:0").await.expect("bind udp 0");
    sock.local_addr().expect("local addr").port()
}

async fn wait_until<F, Fut>(mut pred: F, what: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(TEST_TIMEOUT_SECS);
    loop {
        if pred().await {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[derive(Clone, Default)]
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn bridge_mesh_loads_identities_persists_device_id_and_reports_version_drift() {
    assert!(!OWN_PACKAGE_VERSION.is_empty());
    assert_ne!(OWN_PACKAGE_VERSION, "0.0.0");

    let host = StdHost::new();
    let dir_a = TempDir::new("bridge-a");
    let dir_b = TempDir::new("bridge-b");
    let front_dir = TempDir::new("bridge-front");
    let coord_port = free_port().await;

    let slot_a = IdentitySlot {
        harness: "test-harness-a".to_owned(),
        cwd: "/tmp/project-a".to_owned(),
        dir: Some(dir_a.path_str()),
        data_dir: Some(dir_a.path_str()),
        agent_session_id: None,
        stream_id: None,
    };
    let slot_b = IdentitySlot {
        harness: "test-harness-b".to_owned(),
        cwd: "/tmp/project-b".to_owned(),
        dir: Some(dir_b.path_str()),
        data_dir: Some(dir_b.path_str()),
        agent_session_id: None,
        stream_id: None,
    };

    let mesh_a = create_bridge_mesh(
        &slot_a,
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_version_check: true,
            version_fetcher: Some(Arc::new(|| Box::pin(async { Some("9999.0.0".to_owned()) }))),
            ..BridgeMeshOptions::default()
        },
    )
    .expect("create bridge mesh A");
    assert!(mesh_a.owns_lock);

    // Re-loading the same slot without releasing first confirms device_id (not fingerprint).
    let expected_peer_a = {
        let mut s = SlotStore::new();
        let id = load_or_create_identity(&mut s, &host, &slot_a).expect("reload id_a");
        let hex = hex_encode_lower(&id.device_id);
        assert_eq!(hex.len(), 64);
        assert_ne!(hex, id.fingerprint);
        hex
    };
    assert_eq!(mesh_a.node.peer_id(), expected_peer_a);

    // Concurrent bridge on a live slot held by a different PID runs ephemerally without taking the lock.
    #[cfg(unix)]
    {
        let ephemeral_dir = TempDir::new("bridge-ephemeral");
        let ephemeral_slot = IdentitySlot {
            harness: "test-ephemeral".to_owned(),
            cwd: "/tmp/project-ephemeral".to_owned(),
            dir: Some(ephemeral_dir.path_str()),
            data_dir: Some(ephemeral_dir.path_str()),
            agent_session_id: None,
            stream_id: None,
        };
        let initial_ephemeral = create_bridge_mesh(
            &ephemeral_slot,
            BridgeMeshOptions {
                coordinator_port: Some(coord_port),
                hub_url: BridgeHubUrl::Disabled,
                first_contact_port: BridgeFirstContactPort::Disabled,
                enable_version_check: false,
                ..BridgeMeshOptions::default()
            },
        )
        .expect("create initial ephemeral slot owner");
        let persisted_ephemeral_peer_id = initial_ephemeral.node.peer_id().to_owned();
        initial_ephemeral.shutdown().await;
        assert_eq!(probe_slot_owner(&host, &ephemeral_slot).unwrap(), None);

        let mut foreign_guard = ChildKillGuard(Some(
            Command::new("sleep")
                .arg("30")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn sleep holder"),
        ));
        let other_pid = foreign_guard.child_mut().id();
        assert_ne!(other_pid, host.pid());
        let lock_path = ephemeral_dir
            .path
            .join("identity-test-ephemeral--_tmp_project-ephemeral.lock");
        fs::write(
            &lock_path,
            format!("{other_pid}\n0123456789abcdef\n{}\n", host.hostname()),
        )
        .expect("write foreign lock file");
        assert_eq!(
            probe_slot_owner(&host, &ephemeral_slot).expect("probe foreign owner"),
            Some(other_pid)
        );

        let dup = create_bridge_mesh(
            &ephemeral_slot,
            BridgeMeshOptions {
                coordinator_port: Some(coord_port),
                hub_url: BridgeHubUrl::Disabled,
                first_contact_port: BridgeFirstContactPort::Disabled,
                enable_version_check: false,
                ..BridgeMeshOptions::default()
            },
        )
        .expect("create ephemeral duplicate");
        assert!(!dup.owns_lock);
        assert_eq!(dup.node.peer_id().len(), 64);
        assert_ne!(dup.node.peer_id(), persisted_ephemeral_peer_id);
        dup.shutdown().await;
        assert_eq!(
            probe_slot_owner(&host, &ephemeral_slot)
                .expect("foreign owner still held after ephemeral shutdown"),
            Some(other_pid)
        );
        drop(foreign_guard);
    }

    // Lock-free identity construction for a front never acquires the slot lock.
    let front_slot = IdentitySlot {
        harness: "cc-peer-front".to_owned(),
        cwd: "/tmp/front-project".to_owned(),
        dir: Some(front_dir.path_str()),
        data_dir: Some(front_dir.path_str()),
        agent_session_id: None,
        stream_id: None,
    };
    let mut front_store = SlotStore::new();
    let front_identity = load_identity_for_front(&mut front_store, &host, &front_slot)
        .expect("load_identity_for_front");
    assert_eq!(probe_slot_owner(&host, &front_slot).unwrap(), None);
    let front_mesh = create_bridge_mesh_from_identity(
        front_identity,
        &front_slot,
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_version_check: false,
            ..BridgeMeshOptions::default()
        },
    )
    .expect("create_bridge_mesh_from_identity");
    assert!(!front_mesh.owns_lock);
    assert_eq!(probe_slot_owner(&host, &front_slot).unwrap(), None);
    front_mesh.shutdown().await;

    let mesh_b = create_bridge_mesh(
        &slot_b,
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_version_check: true,
            version_fetcher: Some(Arc::new(|| Box::pin(async { None }))),
            ..BridgeMeshOptions::default()
        },
    )
    .expect("create bridge mesh B");

    mesh_a.node.init().await.expect("init A");
    mesh_b.node.init().await.expect("init B");

    let agent_a = mesh_a
        .node
        .register_agent(&RegisterAgentInput {
            name: "drift-peer-a".to_owned(),
            harness: "test-harness-a".to_owned(),
            cwd: "/tmp/project-a".to_owned(),
            pid: f64::from(host.pid()),
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg A");
    let agent_b = mesh_b
        .node
        .register_agent(&RegisterAgentInput {
            name: "clean-peer-b".to_owned(),
            harness: "test-harness-b".to_owned(),
            cwd: "/tmp/project-b".to_owned(),
            pid: f64::from(host.pid()),
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg B");

    // Both share one coordinator port and see each other.
    wait_until(
        || async { mesh_b.node.get_agent(&agent_a.id).is_some() },
        "mesh_b sees agent_a via shared coordinator port",
    )
    .await;

    let ctx_a = CommsContext {
        agent_id: agent_a.id.clone(),
        harness: "test-harness-a".to_owned(),
        cwd: "/tmp/project-a".to_owned(),
        pid: host.pid(),
    };
    let whoami_a = Arc::new(Mutex::new(String::new()));
    wait_until(
        || {
            let out = Arc::clone(&whoami_a);
            let node = mesh_a.node.clone();
            let ctx = ctx_a.clone();
            async move {
                let res = node.execute_comms_action(&ctx, CommsAction::Whoami).await;
                if res.content.contains("Update available: 9999.0.0") {
                    *out.lock().unwrap() = res.content;
                    return true;
                }
                false
            }
        },
        "whoami A includes version drift update",
    )
    .await;
    let whoami_a_text = whoami_a.lock().unwrap().clone();
    assert!(whoami_a_text.contains(&format!("Version: {OWN_PACKAGE_VERSION}")));
    assert!(whoami_a_text.contains(&format!("Principal: {}", mesh_a.user_principal_id)));
    assert!(whoami_a_text.contains(&format!("Machine: {}", mesh_a.machine_id)));

    let ctx_b = CommsContext {
        agent_id: agent_b.id.clone(),
        harness: "test-harness-b".to_owned(),
        cwd: "/tmp/project-b".to_owned(),
        pid: host.pid(),
    };
    let whoami_b = mesh_b
        .node
        .execute_comms_action(&ctx_b, CommsAction::Whoami)
        .await;
    assert!(
        whoami_b
            .content
            .contains(&format!("Version: {OWN_PACKAGE_VERSION}"))
    );
    assert!(!whoami_b.content.contains("Update available"));

    // Gateway trust persists across shutdown + restart of create_bridge_mesh.
    let trusted_hex = "ab".repeat(32);
    mesh_a
        .node
        .add_trusted_gateway(&trusted_hex)
        .await
        .expect("add_trusted_gateway");

    // Explicit hub URL connects once an agent trusts a gateway, and disconnects on shutdown.
    let hub_id: Arc<dyn wire_mesh_kernel::ports::Identity> = Arc::new(
        generate_identity(&host)
            .expect("hub id")
            .to_wire_mesh_identity()
            .expect("wire id"),
    );
    let public_hub = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        hub_id,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start RelayServer");
    let hub_url = public_hub.addresses()[0].clone();

    mesh_b.shutdown().await;
    mesh_a.shutdown().await;
    assert_eq!(probe_slot_owner(&host, &slot_a).unwrap(), None);

    let restarted = create_bridge_mesh(
        &slot_a,
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Custom(hub_url),
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_version_check: false,
            ..BridgeMeshOptions::default()
        },
    )
    .expect("restarted bridge mesh A");
    restarted.node.init().await.expect("restarted init");
    let restarted_agent = restarted
        .node
        .register_agent(&RegisterAgentInput {
            name: "restarted-a".to_owned(),
            harness: "test-harness-a".to_owned(),
            cwd: "/tmp/project-a".to_owned(),
            pid: f64::from(host.pid()),
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg restarted");
    assert_eq!(restarted_agent.id, expected_peer_a);

    let trusted_res = restarted
        .node
        .execute_comms_action(
            &CommsContext {
                agent_id: restarted_agent.id,
                harness: "test-harness-a".to_owned(),
                cwd: "/tmp/project-a".to_owned(),
                pid: host.pid(),
            },
            CommsAction::GatewayListTrusted,
        )
        .await;
    assert!(
        trusted_res.content.contains(&trusted_hex),
        "trusted gateway did not persist across restart: {}",
        trusted_res.content
    );

    wait_until(
        || async { public_hub.connection_count() == 1 },
        "restarted bridge dials explicit RelayServer hub",
    )
    .await;

    restarted.shutdown().await;
    wait_until(
        || async { public_hub.connection_count() == 0 },
        "restarted bridge disconnects cleanly from RelayServer on shutdown",
    )
    .await;
    public_hub.stop().await;
}

#[tokio::test]
async fn bridge_mesh_forms_over_first_contact_without_coordinator() {
    let dir_a = TempDir::new("fc-a");
    let dir_b = TempDir::new("fc-b");
    let udp_port = free_udp_port().await;

    let slot_a = IdentitySlot {
        harness: "fc-a".to_owned(),
        cwd: "/tmp/fc-a".to_owned(),
        dir: Some(dir_a.path_str()),
        data_dir: Some(dir_a.path_str()),
        agent_session_id: None,
        stream_id: None,
    };
    let slot_b = IdentitySlot {
        harness: "fc-b".to_owned(),
        cwd: "/tmp/fc-b".to_owned(),
        dir: Some(dir_b.path_str()),
        data_dir: Some(dir_b.path_str()),
        agent_session_id: None,
        stream_id: None,
    };

    let mesh_a = create_bridge_mesh(
        &slot_a,
        BridgeMeshOptions {
            coordinator_port: Some(free_port().await),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Port(udp_port),
            enable_version_check: false,
            ..BridgeMeshOptions::default()
        },
    )
    .expect("mesh_a");
    let mesh_b = create_bridge_mesh(
        &slot_b,
        BridgeMeshOptions {
            coordinator_port: Some(free_port().await),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Port(udp_port),
            enable_version_check: false,
            ..BridgeMeshOptions::default()
        },
    )
    .expect("mesh_b");

    mesh_a.node.init().await.expect("init a");
    mesh_b.node.init().await.expect("init b");
    let reg_a = mesh_a
        .node
        .register_agent(&RegisterAgentInput {
            name: "udp-peer-a".to_owned(),
            harness: "fc-a".to_owned(),
            cwd: "/tmp/fc-a".to_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg a");
    mesh_b
        .node
        .register_agent(&RegisterAgentInput {
            name: "udp-peer-b".to_owned(),
            harness: "fc-b".to_owned(),
            cwd: "/tmp/fc-b".to_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("reg b");

    wait_until(
        || async { mesh_b.node.get_agent(&reg_a.id).is_some() },
        "mesh_b discovers mesh_a over first-contact UDP alone",
    )
    .await;

    mesh_b.shutdown().await;
    mesh_a.shutdown().await;
}

#[tokio::test]
async fn chat_controller_routes_errors_to_listener_or_stderr() {
    let data_dir = TempDir::new("ctrl-errors-data");
    let cwd_dir = TempDir::new("ctrl-errors-cwd");
    let stderr_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stderr_sink = Arc::clone(&stderr_lines);

    let ctrl = ChatController::init(ChatControllerOptions {
        user_name: "ErrTester".to_owned(),
        cwd: Some(cwd_dir.path_str()),
        data_dir: Some(data_dir.path_str()),
        coordinator_port: Some(free_port().await),
        stderr_writer: Some(Arc::new(move |line| {
            stderr_sink.lock().unwrap().push(line.to_owned());
        })),
        ..ChatControllerOptions::default()
    })
    .await
    .expect("init controller");

    // No error listeners attached: falls back to stderr formatted as "agent-comms: ...\n".
    ctrl.mesh_node().report_error("hub dial refused");
    assert_eq!(
        *stderr_lines.lock().unwrap(),
        vec!["agent-comms: hub dial refused\n".to_owned()]
    );

    // With an attached listener: error goes to listener(s) only, not stderr.
    let captured_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_cb = Arc::clone(&captured_events);
    let listener_id = ctrl.add_error_listener(Arc::new(move |msg| {
        captured_cb.lock().unwrap().push(msg.to_owned());
    }));
    ctrl.mesh_node().report_error("listener handles this");
    assert_eq!(
        *captured_events.lock().unwrap(),
        vec!["listener handles this".to_owned()]
    );
    assert_eq!(stderr_lines.lock().unwrap().len(), 1);

    // Removing listener restores stderr fallback.
    assert!(ctrl.remove_error_listener(listener_id));
    ctrl.mesh_node().report_error("back to stderr");
    assert_eq!(
        *stderr_lines.lock().unwrap(),
        vec![
            "agent-comms: hub dial refused\n".to_owned(),
            "agent-comms: back to stderr\n".to_owned(),
        ]
    );

    ctrl.shutdown().await;
}

#[tokio::test]
async fn one_shot_user_cli_send_dm_rooms_agents_read_and_usage() {
    let coord_data = TempDir::new("cli-coord-data");
    let coord_port = free_port().await;

    let deliveries: Arc<Mutex<Vec<DeliveryEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let deliveries_cb = Arc::clone(&deliveries);
    let coord = create_bridge_mesh(
        &IdentitySlot {
            harness: "test-coord".to_owned(),
            cwd: "/tmp/cli-coord".to_owned(),
            dir: Some(coord_data.path_str()),
            data_dir: Some(coord_data.path_str()),
            agent_session_id: None,
            stream_id: None,
        },
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_version_check: false,
            callbacks: NativeMeshCallbacks {
                on_delivery: Some(Arc::new(move |_id, ev| {
                    deliveries_cb.lock().unwrap().push(ev.clone());
                })),
                ..NativeMeshCallbacks::default()
            },
            ..BridgeMeshOptions::default()
        },
    )
    .expect("coord bridge mesh");
    let coord_for_accept = coord.node.clone();
    coord.node.add_delivery_listener(Arc::new(move |_id, ev| {
        if let DeliveryEvent::RoomJoinRequest { room, requester_id } = ev {
            let n = coord_for_accept.clone();
            let r = room.clone();
            let q = requester_id.clone();
            tokio::spawn(async move {
                let _ = n.accept_room_join(&r, &q);
            });
        }
    }));
    coord.node.init().await.expect("coord init");
    let coord_agent = coord
        .node
        .register_agent(&RegisterAgentInput {
            name: "coord-peer".to_owned(),
            harness: "test-coord".to_owned(),
            cwd: "/tmp/cli-coord".to_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("coord reg");
    let lobby = coord
        .node
        .create_room("lobby", RoomType::Public, &coord_agent.id, "CLI test lobby")
        .await
        .expect("create lobby");

    let cli_data = TempDir::new("cli-user-data");
    let cli_cwd = TempDir::new("cli-user-cwd");
    let make_opts = || ChatControllerOptions {
        user_name: "CliJoe".to_owned(),
        cwd: Some(cli_cwd.path_str()),
        data_dir: Some(cli_data.path_str()),
        coordinator_port: Some(coord_port),
        ..ChatControllerOptions::default()
    };

    // Usage errors return exit 1 cleanly without touching the mesh.
    for (cmd, args, expected) in [
        (
            UserCliCommand::Send,
            vec!["lobby".to_owned()],
            "Usage: agent-comms send <room> <message>",
        ),
        (
            UserCliCommand::Dm,
            vec![coord_agent.id.clone()],
            "Usage: agent-comms dm <agent-id> <message>",
        ),
        (
            UserCliCommand::Read,
            Vec::new(),
            "Usage: agent-comms read <room> [--since <iso>]",
        ),
    ] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_user_cli_with_options(cmd, &args, make_opts(), &mut out, &mut err).await;
        assert_eq!(code, ExitCode::FAILURE);
        assert_eq!(String::from_utf8(out).unwrap(), "");
        assert_eq!(String::from_utf8(err).unwrap().trim(), expected);
    }

    // `agents`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code =
        run_user_cli_with_options(UserCliCommand::Agents, &[], make_opts(), &mut out, &mut err)
            .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8(out).unwrap().contains("coord-peer"));

    // `rooms`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code =
        run_user_cli_with_options(UserCliCommand::Rooms, &[], make_opts(), &mut out, &mut err)
            .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8(out).unwrap().contains("lobby"));

    // `send`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Send,
        &[
            "lobby".to_owned(),
            "hello".to_owned(),
            "from".to_owned(),
            "cli".to_owned(),
        ],
        make_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    wait_until(
        || async {
            deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::RoomMessage { message }
                        if message.room == lobby.id && message.content == "hello from cli"
                )
            })
        },
        "coord receives CLI room message",
    )
    .await;

    // `dm`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Dm,
        &[
            coord_agent.id.clone(),
            "dm".to_owned(),
            "from".to_owned(),
            "cli".to_owned(),
        ],
        make_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    wait_until(
        || async {
            deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::Dm { message }
                        if message.to == coord_agent.id && message.content == "dm from cli"
                )
            })
        },
        "coord receives CLI DM",
    )
    .await;

    // `read` without and with `--since`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Read,
        &["lobby".to_owned()],
        make_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8(out).unwrap().contains("hello from cli"));

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_user_cli_with_options(
        UserCliCommand::Read,
        &[
            "lobby".to_owned(),
            "--since".to_owned(),
            "2099-01-01T00:00:00.000Z".to_owned(),
        ],
        make_opts(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
    assert_eq!(String::from_utf8(out).unwrap().trim(), "No messages.");

    coord.shutdown().await;
}

#[tokio::test]
async fn chat_tui_cooked_mode_slash_commands_plain_send_live_deliveries_and_quit() {
    let coord_data = TempDir::new("tui-coord-data");
    let coord_port = free_port().await;

    let coord_deliveries: Arc<Mutex<Vec<DeliveryEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let coord_del_cb = Arc::clone(&coord_deliveries);
    let coord = create_bridge_mesh(
        &IdentitySlot {
            harness: "test-tui-coord".to_owned(),
            cwd: "/tmp/tui-coord".to_owned(),
            dir: Some(coord_data.path_str()),
            data_dir: Some(coord_data.path_str()),
            agent_session_id: None,
            stream_id: None,
        },
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_version_check: false,
            callbacks: NativeMeshCallbacks {
                on_delivery: Some(Arc::new(move |_id, ev| {
                    coord_del_cb.lock().unwrap().push(ev.clone());
                })),
                ..NativeMeshCallbacks::default()
            },
            ..BridgeMeshOptions::default()
        },
    )
    .expect("coord mesh");
    let coord_for_accept = coord.node.clone();
    coord.node.add_delivery_listener(Arc::new(move |_id, ev| {
        if let DeliveryEvent::RoomJoinRequest { room, requester_id } = ev {
            let n = coord_for_accept.clone();
            let r = room.clone();
            let q = requester_id.clone();
            tokio::spawn(async move {
                let _ = n.accept_room_join(&r, &q);
            });
        }
    }));
    coord.node.init().await.expect("coord init");
    let coord_agent = coord
        .node
        .register_agent(&RegisterAgentInput {
            name: "host-peer".to_owned(),
            harness: "test-tui-coord".to_owned(),
            cwd: "/tmp/tui-coord".to_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: vec![],
        })
        .await
        .expect("coord reg");
    let _host_room = coord
        .node
        .create_room("host-room", RoomType::Public, &coord_agent.id, "Host lobby")
        .await
        .expect("host room");
    let coord_ctx = CommsContext {
        agent_id: coord_agent.id.clone(),
        harness: "test-tui-coord".to_owned(),
        cwd: "/tmp/tui-coord".to_owned(),
        pid: std::process::id(),
    };

    let tui_data = TempDir::new("tui-user-data");
    let tui_cwd = TempDir::new("tui-user-cwd");
    let tui_ctrl = ChatController::init(ChatControllerOptions {
        user_name: "TuiAlice".to_owned(),
        cwd: Some(tui_cwd.path_str()),
        data_dir: Some(tui_data.path_str()),
        coordinator_port: Some(coord_port),
        ..ChatControllerOptions::default()
    })
    .await
    .expect("tui init");
    let tui_ctrl_ready = tui_ctrl.clone();
    wait_until(
        || {
            let ctrl = tui_ctrl_ready.clone();
            async move {
                ctrl.get_agents().iter().any(|a| a.name == "host-peer")
                    && ctrl.get_rooms().iter().any(|r| r.name == "host-room")
            }
        },
        "TUI controller receives initial coordinator state sync",
    )
    .await;
    let tui_for_accept = tui_ctrl.mesh_node().clone();
    tui_ctrl
        .mesh_node()
        .add_delivery_listener(Arc::new(move |_id, ev| {
            if let DeliveryEvent::RoomJoinRequest { room, requester_id } = ev {
                let n = tui_for_accept.clone();
                let r = room.clone();
                let q = requester_id.clone();
                tokio::spawn(async move {
                    let _ = n.accept_room_join(&r, &q);
                });
            }
        }));
    let tui_agent_id = tui_ctrl.agent_id().to_owned();
    let tui_ctrl_for_events = tui_ctrl.clone();

    let (client_in, server_in) = duplex(64 * 1024);
    let output_buf = SharedBuffer::default();
    let out_writer = Arc::new(Mutex::new(output_buf.clone()));
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let tui_handle = tokio::spawn(async move {
        run_chat_tui_io(
            tui_ctrl,
            "TuiAlice",
            BufReader::new(server_in),
            out_writer,
            Some(shutdown_rx),
        )
        .await
    });

    wait_until(
        || async {
            output_buf.text().contains("Connected as")
                && output_buf.text().contains(&tui_prompt(None))
        },
        "TUI greeting and initial prompt",
    )
    .await;

    let mut input = client_in;

    // Plain text before joining a room prints yellow warning.
    input.write_all(b"plain without room\n").await.unwrap();
    wait_until(
        || async {
            output_buf
                .text()
                .contains("No active room. /join a room first or use /dm.")
        },
        "warning on plain text without active room",
    )
    .await;

    // `/help`, `/agents`, `/rooms`, unknown slash command.
    input
        .write_all(b"/help\n/agents\n/rooms\n/unknowncmd\n")
        .await
        .unwrap();
    wait_until(
        || async {
            let t = output_buf.text();
            t.contains("Commands:")
                && t.contains("host-peer")
                && t.contains("host-room")
                && t.contains("Unknown command: /unknowncmd.")
        },
        "/help, /agents, /rooms, /unknowncmd outputs",
    )
    .await;

    // `/create` + plain room message + `/read` + `/dm`.
    input
        .write_all(b"/create tui-room My TUI public room\n")
        .await
        .unwrap();
    wait_until(
        || async {
            let t = output_buf.text();
            t.contains("tui-room")
                && coord
                    .node
                    .list_rooms(&coord_agent.id)
                    .iter()
                    .any(|r| r.name == "tui-room")
        },
        "/create propagates tui-room to coordinator",
    )
    .await;

    // Coordinator joins tui-room so it receives room messages & can be invited/kicked cleanly.
    let tui_room = coord
        .node
        .list_rooms(&coord_agent.id)
        .into_iter()
        .find(|r| r.name == "tui-room")
        .unwrap();
    coord
        .node
        .join_room(&tui_room.id, &coord_agent.id)
        .await
        .expect("coord joins tui-room");

    input.write_all(b"hello tui room line\n").await.unwrap();
    wait_until(
        || async {
            coord_deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::RoomMessage { message }
                        if message.room == tui_room.id && message.content == "hello tui room line"
                )
            })
        },
        "coord receives plain room line from TUI",
    )
    .await;

    input.write_all(b"/read\n").await.unwrap();
    wait_until(
        || async { output_buf.text().contains("hello tui room line") },
        "/read shows room message",
    )
    .await;

    let dm_cmd = format!("/dm {} hello tui dm\n", coord_agent.id);
    input.write_all(dm_cmd.as_bytes()).await.unwrap();
    wait_until(
        || async {
            coord_deliveries.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    DeliveryEvent::Dm { message }
                        if message.to == coord_agent.id && message.content == "hello tui dm"
                )
            })
        },
        "coord receives /dm from TUI",
    )
    .await;

    // Live DM & error delivery rendered above prompt.
    let dm_back = coord
        .node
        .execute_comms_action(
            &coord_ctx,
            CommsAction::Dm {
                target: tui_agent_id.clone(),
                content: "live back to tui".to_owned(),
                streaming_behavior: None,
            },
        )
        .await;
    assert!(!dm_back.is_error, "dm back failed: {}", dm_back.content);
    let expected_dm_line = format_for_terminal(&DeliveryEvent::Dm {
        message: agent_comms_types::DmMessage {
            id: String::new(),
            from: coord_agent.id.clone(),
            to: tui_agent_id.clone(),
            content: "live back to tui".to_owned(),
            timestamp: String::new(),
            read_by: vec![],
            streaming_behavior: None,
        },
    });
    wait_until(
        || async { output_buf.text().contains(&expected_dm_line) },
        "TUI formats inbound DM live",
    )
    .await;

    tui_ctrl_for_events
        .mesh_node()
        .report_error("tui mesh warn");
    wait_until(
        || async {
            output_buf
                .text()
                .contains("\x1b[31mError: tui mesh warn\x1b[0m")
        },
        "TUI renders inbound error event live",
    )
    .await;

    // Exercise /invite, /kick, /join, /decline (validation/result paths), /leave, /destroy, /quit.
    let kick_cmd = format!("/kick {} {}\n", tui_room.id, coord_agent.id);
    input.write_all(kick_cmd.as_bytes()).await.unwrap();
    wait_until(
        || async {
            coord
                .node
                .get_room(&tui_room.id)
                .is_some_and(|r| !r.members.contains(&coord_agent.id))
        },
        "/kick removes coord_agent from tui-room",
    )
    .await;

    let invite_cmd = format!("/invite {} {}\n", tui_room.id, coord_agent.id);
    input.write_all(invite_cmd.as_bytes()).await.unwrap();
    wait_until(
        || async {
            coord_deliveries.lock().unwrap().iter().any(
                |ev| matches!(ev, DeliveryEvent::RoomInvite { room, .. } if room == &tui_room.id),
            )
        },
        "/invite delivers room invite to coord_agent",
    )
    .await;

    input
        .write_all(b"/join host-room\n/decline missing-room busy\n/leave\n")
        .await
        .unwrap();
    let destroy_cmd = format!("/destroy {}\n", tui_room.id);
    input.write_all(destroy_cmd.as_bytes()).await.unwrap();
    wait_until(
        || async {
            output_buf.text().contains("Left ") && output_buf.text().contains("Destroyed ")
        },
        "/leave and /destroy complete",
    )
    .await;

    input.write_all(b"/quit\n").await.unwrap();
    let code = tokio::time::timeout(Duration::from_secs(TEST_TIMEOUT_SECS), tui_handle)
        .await
        .expect("tui exit timed out")
        .expect("tui task panicked");
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(output_buf.text().contains("Goodbye!"));

    wait_until(
        || async {
            coord
                .node
                .get_agent(&tui_agent_id)
                .is_some_and(|a| a.status == AgentStatus::Offline)
        },
        "coord sees TUI agent offline after /quit",
    )
    .await;
    drop(shutdown_tx);

    // Also verify EOF shutdown cleans up cleanly without /quit.
    let eof_data = TempDir::new("tui-eof-data");
    let eof_cwd = TempDir::new("tui-eof-cwd");
    let eof_ctrl = ChatController::init(ChatControllerOptions {
        user_name: "EofAlice".to_owned(),
        cwd: Some(eof_cwd.path_str()),
        data_dir: Some(eof_data.path_str()),
        coordinator_port: Some(coord_port),
        ..ChatControllerOptions::default()
    })
    .await
    .expect("eof tui init");
    let eof_agent_id = eof_ctrl.agent_id().to_owned();
    let (eof_in, eof_server_in) = duplex(1024);
    let eof_buf = SharedBuffer::default();
    let eof_writer = Arc::new(Mutex::new(eof_buf.clone()));
    let eof_handle = tokio::spawn(async move {
        run_chat_tui_io(
            eof_ctrl,
            "EofAlice",
            BufReader::new(eof_server_in),
            eof_writer,
            None,
        )
        .await
    });
    wait_until(
        || async { eof_buf.text().contains("Connected as") },
        "EOF TUI greeting",
    )
    .await;
    drop(eof_in);
    let eof_code = tokio::time::timeout(Duration::from_secs(TEST_TIMEOUT_SECS), eof_handle)
        .await
        .expect("eof tui timed out")
        .expect("eof tui panicked");
    assert_eq!(eof_code, ExitCode::SUCCESS);
    wait_until(
        || async {
            coord
                .node
                .get_agent(&eof_agent_id)
                .is_some_and(|a| a.status == AgentStatus::Offline)
        },
        "coord sees EOF TUI agent offline",
    )
    .await;

    coord.shutdown().await;
}

#[cfg(unix)]
#[test]
#[ignore = "child process helper spawned by shutdown_signals_hand_over_coordinator_port_and_release_lock"]
fn signal_handover_child_helper() {
    let port: u16 = std::env::var("AGENT_COMMS_TEST_COORD_PORT")
        .expect("COORD_PORT env")
        .parse()
        .expect("valid port");
    let data_dir = std::env::var("AGENT_COMMS_TEST_DATA_DIR").expect("DATA_DIR env");
    let cwd = std::env::var("AGENT_COMMS_TEST_CWD").expect("CWD env");
    let ready_file =
        PathBuf::from(std::env::var("AGENT_COMMS_TEST_READY_FILE").expect("READY env"));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    rt.block_on(async move {
        let slot = IdentitySlot {
            harness: "signal-handover-child".to_owned(),
            cwd: cwd.clone(),
            dir: Some(data_dir.clone()),
            data_dir: Some(data_dir),
            agent_session_id: None,
            stream_id: None,
        };
        let bridge = create_bridge_mesh(
            &slot,
            BridgeMeshOptions {
                coordinator_port: Some(port),
                hub_url: BridgeHubUrl::Disabled,
                first_contact_port: BridgeFirstContactPort::Disabled,
                enable_version_check: false,
                callbacks: NativeMeshCallbacks {
                    on_error: Some(Arc::new(|err| {
                        eprintln!("signal child mesh error: {err}");
                    })),
                    ..NativeMeshCallbacks::default()
                },
                ..BridgeMeshOptions::default()
            },
        )
        .expect("child create_bridge_mesh");
        bridge.node.init().await.expect("child node init");
        assert!(bridge.node.is_coordinator());
        wait_until(
            || async { bridge.node.holds_coordinator_role() },
            "child claims coordinator role",
        )
        .await;

        let agent = bridge
            .node
            .register_agent(&RegisterAgentInput {
                name: "signal-child".to_owned(),
                harness: "signal-handover-child".to_owned(),
                cwd,
                pid: f64::from(std::process::id()),
                visibility: Visibility::Visible,
                tags: vec![],
            })
            .await
            .expect("child reg");

        let shutdown_bridge = bridge.clone();
        let shutdown_agent_id = agent.id.clone();
        let _guard = install_shutdown_signal_handlers(ShutdownSignalOptions {
            shutdown: Arc::new(move || {
                let b = shutdown_bridge.clone();
                let aid = shutdown_agent_id.clone();
                Box::pin(async move {
                    b.node.set_agent_offline(&aid).await;
                    b.node.flush_outbound(Duration::from_secs(1)).await;
                    b.shutdown().await;
                    Ok(())
                })
            }),
            disposition: ShutdownDisposition::Exit,
            on_error: None,
        })
        .expect("install_shutdown_signal_handlers");

        let tmp = PathBuf::from(format!("{}.tmp", ready_file.display()));
        fs::write(&tmp, format!("{}\n", bridge.node.peer_id())).expect("write ready tmp");
        fs::rename(&tmp, &ready_file).expect("rename ready file");

        std::future::pending::<()>().await;
    });
}

#[cfg(unix)]
fn wait_for_ready_file(
    ready_file: &Path,
    child: &mut std::process::Child,
    signal_name: &str,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(TEST_TIMEOUT_SECS);
    loop {
        if let Ok(content) = fs::read_to_string(ready_file) {
            let trimmed = content.trim().to_owned();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("signal helper for {signal_name} exited prematurely with {status}");
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ready file for {signal_name}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_signals_hand_over_coordinator_port_and_release_lock() {
    use rustix::process::{Pid, Signal, kill_process};

    let exe = std::env::current_exe().expect("current_exe");
    let host = StdHost::new();

    for (sig, sig_name) in [
        (Signal::TERM, "SIGTERM"),
        (Signal::INT, "SIGINT"),
        (Signal::HUP, "SIGHUP"),
    ] {
        let dir = TempDir::new(&format!("sig-{sig_name}"));
        let child_data = dir.path.join("child-data");
        let survivor_data = dir.path.join("survivor-data");
        let child_cwd = dir.path.join("child-cwd");
        fs::create_dir_all(&child_data).unwrap();
        fs::create_dir_all(&survivor_data).unwrap();
        fs::create_dir_all(&child_cwd).unwrap();
        let ready_file = dir.path.join("ready.txt");
        let coord_port = free_port().await;

        let child_slot = IdentitySlot {
            harness: "signal-handover-child".to_owned(),
            cwd: child_cwd.to_string_lossy().into_owned(),
            dir: Some(child_data.to_string_lossy().into_owned()),
            data_dir: Some(child_data.to_string_lossy().into_owned()),
            agent_session_id: None,
            stream_id: None,
        };

        let mut child = ChildKillGuard(Some(
            Command::new(&exe)
                .args([
                    "--exact",
                    "signal_handover_child_helper",
                    "--ignored",
                    "--nocapture",
                ])
                .env("AGENT_COMMS_TEST_COORD_PORT", coord_port.to_string())
                .env("AGENT_COMMS_TEST_DATA_DIR", &child_data)
                .env("AGENT_COMMS_TEST_CWD", &child_cwd)
                .env("AGENT_COMMS_TEST_READY_FILE", &ready_file)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn child signal helper"),
        ));

        let child_peer_id = wait_for_ready_file(&ready_file, child.child_mut(), sig_name);
        let child_pid = child.child_mut().id();

        let survivor_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let survivor_errors_cb = Arc::clone(&survivor_errors);
        let mut survivor_slot_dir = survivor_data.to_string_lossy().into_owned();
        let survivor = create_bridge_mesh(
            &IdentitySlot {
                harness: "signal-handover-survivor".to_owned(),
                cwd: "/tmp/survivor".to_owned(),
                dir: Some(std::mem::take(&mut survivor_slot_dir)),
                data_dir: Some(survivor_data.to_string_lossy().into_owned()),
                agent_session_id: None,
                stream_id: None,
            },
            BridgeMeshOptions {
                coordinator_port: Some(coord_port),
                hub_url: BridgeHubUrl::Disabled,
                first_contact_port: BridgeFirstContactPort::Disabled,
                enable_version_check: false,
                callbacks: NativeMeshCallbacks {
                    on_error: Some(Arc::new(move |err| {
                        survivor_errors_cb.lock().unwrap().push(err.to_string());
                    })),
                    ..NativeMeshCallbacks::default()
                },
                ..BridgeMeshOptions::default()
            },
        )
        .expect("survivor create_bridge_mesh");
        survivor.node.init().await.expect("survivor init");
        assert!(!survivor.node.is_coordinator());

        let survivor_agent = survivor
            .node
            .register_agent(&RegisterAgentInput {
                name: "survivor-peer".to_owned(),
                harness: "signal-handover-survivor".to_owned(),
                cwd: "/tmp/survivor".to_owned(),
                pid: f64::from(std::process::id()),
                visibility: Visibility::Visible,
                tags: vec![],
            })
            .await
            .expect("survivor reg");

        let sync_deadline = Instant::now() + Duration::from_secs(TEST_TIMEOUT_SECS);
        loop {
            if survivor
                .node
                .get_agent(&child_peer_id)
                .is_some_and(|a| a.status == AgentStatus::Active)
            {
                break;
            }
            if Instant::now() >= sync_deadline {
                let diag = format!(
                    "timed out waiting for: survivor sees active child before {sig_name}; \
                     is_coordinator={}, holds_coordinator_role={}, has_coordinator_connection={}, \
                     coordinator_peer_id={:?}, state_sync_applied_count={}, agents={:?}, \
                     survivor_errors={:?}",
                    survivor.node.is_coordinator(),
                    survivor.node.holds_coordinator_role(),
                    survivor.node.has_coordinator_connection(),
                    survivor.node.coordinator_peer_id(),
                    survivor.node.state_sync_applied_count(),
                    survivor.node.list_agents(&survivor_agent.id),
                    *survivor_errors.lock().unwrap(),
                );
                drop(child);
                survivor.shutdown().await;
                panic!("{diag}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            probe_slot_owner(&host, &child_slot).unwrap(),
            Some(child_pid),
            "child should hold identity slot lock before {sig_name}"
        );

        let raw_pid = i32::try_from(child_pid).expect("child pid fits i32");
        let target = Pid::from_raw(raw_pid).expect("non-zero pid");
        kill_process(target, sig).expect("send termination signal");

        let spawned_child = child.into_inner();
        let wait_join = tokio::task::spawn_blocking(move || spawned_child.wait_with_output())
            .await
            .expect("wait_with_output join")
            .expect("wait child output");
        assert_eq!(
            wait_join.status.code(),
            Some(0),
            "{sig_name} child exited with non-zero status {}: {}",
            wait_join.status,
            String::from_utf8_lossy(&wait_join.stderr)
        );

        wait_until(
            || async { survivor.node.is_coordinator() },
            &format!("survivor takes over coordinator port after {sig_name}"),
        )
        .await;
        wait_until(
            || async {
                survivor
                    .node
                    .get_agent(&child_peer_id)
                    .is_some_and(|a| a.status == AgentStatus::Offline)
            },
            &format!("survivor sees child offline after {sig_name}"),
        )
        .await;
        assert_eq!(
            probe_slot_owner(&host, &child_slot).unwrap(),
            None,
            "child identity lock should be released after {sig_name}"
        );
        let _ = survivor.node.list_agents(&survivor_agent.id);
        survivor.shutdown().await;
    }
}
