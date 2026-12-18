//! Integration and real-socket tests for Wave 9 (`#517`): UDP FirstContact,
//! WebBeacon, DiscoveryManager (`ToolDiscovery`), MdnsDiscoveryBackend, and
//! TailscaleDiscoveryBackend (CLI, chunked HTTP localapi fallback, timeout, TCP probe).

use std::collections::HashSet;
use std::io::Write as _;
use std::net::{SocketAddr, SocketAddrV4, UdpSocket as StdUdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_comms::mesh::{
    AdvertiseOptions, AdvertisePolicy, BROADCAST_ADDRESS, DiscoveredMesh, DiscoveredPeer,
    DiscoveryBackend, DiscoveryManager, FIRST_CONTACT_GROUP, FirstContact, FirstContactOptions,
    MdnsDiscoveryBackend, MdnsDiscoveryBackendOptions, NativeMeshCallbacks, NativeMeshConfig,
    NativeMeshNode, ReceivedWebBeacon, TailscaleDiscoveryBackend, TailscaleDiscoveryOptions,
    WEB_BEACON_TYPE, WebBeacon, WebBeaconOptions, encode_web_beacon_payload, parse_mdns_beacon,
    parse_web_beacon_payload,
};
use agent_comms::std_host::StdHost;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::mesh_node::MeshNodeOptions;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::tool::ToolDiscovery;
use agent_comms_types::MeshVisibility;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn free_tcp_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind tcp");
    listener.local_addr().expect("tcp addr").port()
}

fn free_udp_port() -> u16 {
    let sock = StdUdpSocket::bind("0.0.0.0:0").expect("bind udp");
    sock.local_addr().expect("udp addr").port()
}

async fn wait_until<F>(mut pred: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if pred() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

struct TempDirGuard {
    dir: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self { dir }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
fn write_executable_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let path = dir.join(name);
    {
        let mut file = std::fs::File::create(&path).expect("create script");
        file.write_all(body.as_bytes()).expect("write script");
        file.sync_all().expect("sync script");
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_contact_discovers_peer_via_probe_and_deduplicates_self_and_repeats() {
    let port = free_udp_port();

    let peers_a: Arc<Mutex<Vec<DiscoveredPeer>>> = Arc::new(Mutex::new(Vec::new()));
    let peers_b: Arc<Mutex<Vec<DiscoveredPeer>>> = Arc::new(Mutex::new(Vec::new()));

    let a_cb = Arc::clone(&peers_a);
    let mut fc_a = FirstContact::start(FirstContactOptions {
        peer_id: "peer-aaa".to_owned(),
        data_port: 41001,
        name: "node-a".to_owned(),
        port,
        interval_ms: 60_000,
        on_peer_discovered: Arc::new(move |p| {
            a_cb.lock().unwrap().push(p);
        }),
        on_web_beacon: None,
        on_error: None,
    });
    assert_eq!(fc_a.local_port(), Some(port));

    // Give A a moment so A's initial beacon happened before B joined;
    // B must discover A immediately because B sends a probe on startup and
    // A answers probes with a fresh beacon to multi-receiver destinations.
    tokio::time::sleep(Duration::from_millis(80)).await;

    let b_cb = Arc::clone(&peers_b);
    let mut fc_b = FirstContact::start(FirstContactOptions {
        peer_id: "peer-bbb".to_owned(),
        data_port: 41002,
        name: "node-b".to_owned(),
        port,
        interval_ms: 60_000,
        on_peer_discovered: Arc::new(move |p| {
            b_cb.lock().unwrap().push(p);
        }),
        on_web_beacon: None,
        on_error: None,
    });

    wait_until(
        || !peers_a.lock().unwrap().is_empty() && !peers_b.lock().unwrap().is_empty(),
        "FirstContact bidirectional discovery via probe",
    )
    .await;

    // Send malformed JSON, self-beacon for A, and a repeated beacon for peer-aaa to B;
    // all should be ignored/deduplicated without panicking or emitting duplicate callbacks.
    let sender = StdUdpSocket::bind("0.0.0.0:0").expect("bind sender");
    sender.set_broadcast(true).expect("set broadcast");
    let dest = SocketAddrV4::new(FIRST_CONTACT_GROUP, port);
    let bcast = SocketAddrV4::new(BROADCAST_ADDRESS, port);
    for target in [dest, bcast] {
        let _ = sender.send_to(b"{not-json", target);
        let dup_a = json!({
            "type": "agent-comms-beacon",
            "peerId": "peer-aaa",
            "port": 41001,
            "name": "node-a",
        })
        .to_string();
        let _ = sender.send_to(dup_a.as_bytes(), target);
        let invalid_port = json!({
            "type": "agent-comms-beacon",
            "peerId": "peer-bad",
            "port": 0,
            "name": "bad",
        })
        .to_string();
        let _ = sender.send_to(invalid_port.as_bytes(), target);
    }

    tokio::time::sleep(Duration::from_millis(120)).await;

    {
        let a_list = peers_a.lock().unwrap();
        assert_eq!(a_list.len(), 1);
        assert_eq!(a_list[0].peer_id, "peer-bbb");
        assert_eq!(a_list[0].port, 41002);
    }
    {
        let b_list = peers_b.lock().unwrap();
        assert_eq!(b_list.len(), 1);
        assert_eq!(b_list[0].peer_id, "peer-aaa");
        assert_eq!(b_list[0].port, 41001);
    }

    fc_a.stop().await;
    fc_b.stop().await;
    assert_eq!(fc_a.local_port(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_contact_receives_and_refreshes_web_beacons_without_dedup() {
    assert!(
        parse_web_beacon_payload(&json!({
            "type": WEB_BEACON_TYPE,
            "peerId": "p1",
            "webPort": 1,
        }))
        .is_some()
    );
    assert!(
        parse_web_beacon_payload(&json!({
            "type": WEB_BEACON_TYPE,
            "peerId": "p1",
            "webPort": 65535,
        }))
        .is_some()
    );
    for invalid in [
        json!(null),
        json!({"type": "other", "peerId": "p1", "webPort": 8080}),
        json!({"type": WEB_BEACON_TYPE, "peerId": "p1", "webPort": 0}),
        json!({"type": WEB_BEACON_TYPE, "peerId": "p1", "webPort": 65536}),
        json!({"type": WEB_BEACON_TYPE, "peerId": "p1", "webPort": 80.5}),
        json!({"type": WEB_BEACON_TYPE, "peerId": "p1", "webPort": "8080"}),
        json!({"type": WEB_BEACON_TYPE, "webPort": 8080}),
    ] {
        assert_eq!(parse_web_beacon_payload(&invalid), None);
    }

    let port = free_udp_port();
    let received: Arc<Mutex<Vec<ReceivedWebBeacon>>> = Arc::new(Mutex::new(Vec::new()));
    let rx_cb = Arc::clone(&received);

    let mut fc = FirstContact::start(FirstContactOptions {
        peer_id: "receiver-peer".to_owned(),
        data_port: 41200,
        name: "rx".to_owned(),
        port,
        interval_ms: 60_000,
        on_peer_discovered: Arc::new(|_| {}),
        on_web_beacon: Some(Arc::new(move |b| {
            rx_cb.lock().unwrap().push(b);
        })),
        on_error: None,
    });

    // Self-beacon must be dropped.
    let self_sock =
        agent_comms::mesh::udp_shared::bind_ephemeral_udp_v4_multicast(true, true).expect("bind");
    let self_msg = encode_web_beacon_payload("receiver-peer", 3999);
    for dest_ip in [FIRST_CONTACT_GROUP, BROADCAST_ADDRESS] {
        let _ = self_sock
            .send_to(self_msg.as_bytes(), SocketAddrV4::new(dest_ip, port))
            .await;
    }

    let mut wb = WebBeacon::start(WebBeaconOptions {
        peer_id: "web-sender".to_owned(),
        web_port: 4123,
        port,
        address: BROADCAST_ADDRESS,
        interval_ms: 60,
        on_error: None,
    });

    wait_until(
        || received.lock().unwrap().len() >= 2,
        "repeated un-deduplicated WebBeacon callbacks",
    )
    .await;

    let items = received.lock().unwrap().clone();
    assert!(
        items
            .iter()
            .all(|b| b.peer_id == "web-sender" && b.web_port == 4123)
    );

    wb.stop().await;
    wb.stop().await; // idempotent
    fc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_mesh_node_forms_mesh_via_first_contact_without_coordinator_and_tracks_lan_web_uis()
{
    let fc_port = free_udp_port();
    let coord_a = free_tcp_port().await;
    let coord_b = free_tcp_port().await;

    let host = StdHost::new();
    let id_a = generate_identity(&host).expect("generate identity a");
    let peer_a = hex_encode_lower(&id_a.device_id);
    let mut cfg_a = NativeMeshConfig::new(id_a);
    cfg_a.enable_gossip_interval = false;
    cfg_a.node_options = MeshNodeOptions {
        coordinator_port: coord_a,
        first_contact_port: Some(fc_port),
        coordinator_claim_wait_ms: 150,
        ..MeshNodeOptions::default()
    };
    let node_a = NativeMeshNode::new(cfg_a, NativeMeshCallbacks::default()).expect("node_a");

    let id_b = generate_identity(&host).expect("generate identity b");
    let peer_b = hex_encode_lower(&id_b.device_id);
    let mut cfg_b = NativeMeshConfig::new(id_b);
    cfg_b.enable_gossip_interval = false;
    cfg_b.node_options = MeshNodeOptions {
        coordinator_port: coord_b,
        first_contact_port: Some(fc_port),
        coordinator_claim_wait_ms: 150,
        ..MeshNodeOptions::default()
    };
    let node_b = NativeMeshNode::new(cfg_b, NativeMeshCallbacks::default()).expect("node_b");

    node_a.init().await.expect("init a");
    node_b.init().await.expect("init b");
    assert_eq!(node_a.first_contact_port(), Some(fc_port));
    assert_eq!(node_b.first_contact_port(), Some(fc_port));

    node_a
        .register_agent(&agent_comms_core::agent_registry::RegisterAgentInput {
            name: "alpha-fc".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/fc-a".to_owned(),
            pid: f64::from(std::process::id()),
            visibility: agent_comms_types::Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register a");
    node_b
        .register_agent(&agent_comms_core::agent_registry::RegisterAgentInput {
            name: "beta-fc".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/fc-b".to_owned(),
            pid: f64::from(std::process::id()),
            visibility: agent_comms_types::Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register b");

    wait_until(
        || {
            let agents_on_a = node_a.list_agents(&peer_a);
            let agents_on_b = node_b.list_agents(&peer_b);
            agents_on_a.iter().any(|a| a.id == peer_b) && agents_on_b.iter().any(|a| a.id == peer_a)
        },
        "FirstContact mesh formation and agent sync between distinct coordinator ports",
    )
    .await;

    let mut wb = WebBeacon::start(WebBeaconOptions {
        peer_id: "lan-web-peer".to_owned(),
        web_port: 8765,
        port: fc_port,
        address: BROADCAST_ADDRESS,
        interval_ms: 60,
        on_error: None,
    });

    wait_until(
        || {
            node_a
                .list_lan_web_uis()
                .iter()
                .any(|e| e.peer_id == "lan-web-peer" && e.web_port == 8765.0)
                && node_b
                    .list_lan_web_uis()
                    .iter()
                    .any(|e| e.peer_id == "lan-web-peer" && e.web_port == 8765.0)
        },
        "NativeMeshNode LAN web UI recording",
    )
    .await;

    wb.stop().await;
    node_a.shutdown().await;
    node_b.shutdown().await;
    assert_eq!(node_a.first_contact_port(), None);
    assert_eq!(node_b.first_contact_port(), None);
}

struct MockBackend {
    backend_name: &'static str,
    next_id: AtomicUsize,
    stopped_ids: Mutex<Vec<String>>,
    stop_count: AtomicUsize,
    discover_count: AtomicUsize,
    meshes: Mutex<Vec<DiscoveredMesh>>,
}

impl MockBackend {
    fn new(backend_name: &'static str, meshes: Vec<DiscoveredMesh>) -> Self {
        Self {
            backend_name,
            next_id: AtomicUsize::new(0),
            stopped_ids: Mutex::new(Vec::new()),
            stop_count: AtomicUsize::new(0),
            discover_count: AtomicUsize::new(0),
            meshes: Mutex::new(meshes),
        }
    }
}

#[async_trait::async_trait]
impl DiscoveryBackend for MockBackend {
    fn name(&self) -> &str {
        self.backend_name
    }

    async fn start_advertising(&self, _opts: &AdvertiseOptions) -> Result<String, String> {
        let n = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(format!("{}-internal-{n}", self.backend_name))
    }

    async fn stop_advertising(&self, id: &str) -> Result<(), String> {
        self.stopped_ids.lock().unwrap().push(id.to_owned());
        Ok(())
    }

    async fn discover(&self, _timeout_ms: Option<u64>) -> Result<Vec<DiscoveredMesh>, String> {
        self.discover_count.fetch_add(1, Ordering::SeqCst);
        Ok(self.meshes.lock().unwrap().clone())
    }

    async fn stop(&self) -> Result<(), String> {
        self.stop_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discovery_manager_visibility_pause_resume_preserves_external_id_and_tool_discovery() {
    let mock_a = Arc::new(MockBackend::new(
        "mock-a",
        vec![
            DiscoveredMesh {
                host: "10.0.0.1".to_owned(),
                port: 19876,
                name: "shared".to_owned(),
                agent_count: Some(2),
                policies: None,
            },
            DiscoveredMesh {
                host: "10.0.0.2".to_owned(),
                port: 19876,
                name: "only-a".to_owned(),
                agent_count: None,
                policies: None,
            },
        ],
    ));
    let mock_b = Arc::new(MockBackend::new(
        "mock-b",
        vec![
            DiscoveredMesh {
                host: "10.0.0.1".to_owned(),
                port: 19876,
                name: "shared-dup".to_owned(),
                agent_count: Some(9),
                policies: None,
            },
            DiscoveredMesh {
                host: "10.0.0.3".to_owned(),
                port: 19876,
                name: "only-b".to_owned(),
                agent_count: None,
                policies: None,
            },
        ],
    ));

    let manager = Arc::new(DiscoveryManager::new());
    manager.register_backend(Arc::clone(&mock_a) as Arc<dyn DiscoveryBackend>);
    manager.register_backend(Arc::clone(&mock_b) as Arc<dyn DiscoveryBackend>);

    let err = manager
        .advertise(
            "missing",
            &AdvertiseOptions {
                name: "m".to_owned(),
                port: 19876,
                adapter: None,
                policy: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.contains("Unknown discovery backend: \"missing\""),
        "{err}"
    );
    assert!(err.contains("mock-a, mock-b"), "{err}");

    let ext_id = manager
        .advertise(
            "mock-a",
            &AdvertiseOptions {
                name: "mesh".to_owned(),
                port: 19876,
                adapter: None,
                policy: Some(AdvertisePolicy::Full),
            },
        )
        .await
        .expect("advertise");
    assert!(!manager.is_paused(&ext_id));

    // Pause under Quiet -> external ID enters paused set and backend's internal ID #1 stops.
    manager
        .set_visibility(MeshVisibility::Quiet, None)
        .await
        .expect("quiet");
    assert_eq!(manager.get_visibility(None), MeshVisibility::Quiet);
    assert!(manager.is_paused(&ext_id));
    assert_eq!(
        mock_a.stopped_ids.lock().unwrap().as_slice(),
        &["mock-a-internal-1"]
    );

    // Discover still queries backends under Quiet and dedupes by host:port.
    let found = ToolDiscovery::discover(manager.as_ref(), None)
        .await
        .expect("tool discover");
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].host, "10.0.0.1");
    assert_eq!(found[0].name, "shared");
    assert_eq!(found[1].host, "10.0.0.2");
    assert_eq!(found[2].host, "10.0.0.3");

    // Resume under Discoverable -> backend starts internal ID #2, and caller keeps same ext_id.
    manager
        .set_visibility(MeshVisibility::Discoverable, None)
        .await
        .expect("discoverable");
    assert!(!manager.is_paused(&ext_id));
    manager
        .stop_advertising(&ext_id)
        .await
        .expect("stop ext_id");
    assert_eq!(
        mock_a.stopped_ids.lock().unwrap().as_slice(),
        &["mock-a-internal-1", "mock-a-internal-2"]
    );

    // Per-adapter Dark suppresses mock-a only while keeping mock-b discoverable.
    manager
        .set_visibility(MeshVisibility::Dark, Some("mock-a"))
        .await
        .expect("adapter dark");
    assert_eq!(manager.get_visibility(None), MeshVisibility::Discoverable);
    assert_eq!(manager.get_visibility(Some("mock-a")), MeshVisibility::Dark);
    let stop_count_before = mock_a.stop_count.load(Ordering::SeqCst);
    assert_eq!(stop_count_before, 1);

    let disc_after_dark = manager.discover(None, None).await.expect("discover");
    assert_eq!(disc_after_dark.len(), 2);
    assert!(disc_after_dark.iter().all(|m| m.name != "only-a"));

    // ToolDiscovery::advertise validates ports cleanly.
    let bad_port = ToolDiscovery::advertise(manager.as_ref(), "mock-a", "bad", 70000.0, None)
        .await
        .unwrap_err();
    assert!(bad_port.to_string().contains("Invalid advertise port"));

    manager.stop().await;
    assert_eq!(mock_a.stop_count.load(Ordering::SeqCst), 2);
    assert_eq!(mock_b.stop_count.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mdns_backend_single_socket_reuse_bind_failure_and_live_udp_exchange() {
    // 1. parse_mdns_beacon ignores extra fields and extracts agents/policies cleanly.
    let src: SocketAddr = "192.168.1.42:55555".parse().unwrap();
    let parsed = parse_mdns_beacon(
        br#"{"type":"agent-comms-beacon","name":"mesh-x","port":19876,"peerId":"ignored","agents":4,"policies":["full"]}"#,
        src,
    )
    .expect("valid beacon");
    assert_eq!(parsed.host, "192.168.1.42");
    assert_eq!(parsed.port, 19876);
    assert_eq!(parsed.name, "mesh-x");
    assert_eq!(parsed.agent_count, Some(4));
    assert_eq!(parsed.policies, Some(vec!["full".to_owned()]));
    assert!(parse_mdns_beacon(br#"{"type":"other","name":"x","port":19876}"#, src).is_none());

    // 2. Concurrent advertise + discover reuses one shared socket; stop_advertising keeps socket open until discover ends.
    let port = free_udp_port();
    let backend = Arc::new(MdnsDiscoveryBackend::new(MdnsDiscoveryBackendOptions {
        port,
        beacon_interval_ms: 60_000,
        default_discover_timeout_ms: 250,
        broadcast_address: BROADCAST_ADDRESS,
    }));

    let adv_opts = AdvertiseOptions {
        name: "reuse-mesh".to_owned(),
        port: 19876,
        adapter: None,
        policy: Some(AdvertisePolicy::Full),
    };
    let adv_fut = backend.start_advertising(&adv_opts);
    let disc_fut = backend.discover(Some(180));
    let (adv_res, disc_res) = tokio::join!(adv_fut, disc_fut);
    let adv_id = adv_res.expect("advertise");
    let _ = disc_res.expect("discover");
    assert_eq!(backend.created_socket_count(), 1);
    assert_eq!(backend.open_socket_count(), 1);

    let bg_disc = {
        let b = Arc::clone(&backend);
        tokio::spawn(async move { b.discover(Some(220)).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    backend
        .stop_advertising(&adv_id)
        .await
        .expect("stop advertise while discover runs");
    assert_eq!(backend.open_socket_count(), 1);
    let _ = bg_disc.await.expect("join disc").expect("disc");
    assert_eq!(backend.open_socket_count(), 0);

    // 3. Exclusive socket bind conflict leaves open_socket_count == 0 cleanly.
    let blocker = StdUdpSocket::bind("0.0.0.0:0").expect("exclusive bind");
    let blocked_port = blocker.local_addr().unwrap().port();
    let failing = MdnsDiscoveryBackend::new(MdnsDiscoveryBackendOptions {
        port: blocked_port,
        ..MdnsDiscoveryBackendOptions::default()
    });
    assert!(
        failing
            .start_advertising(&AdvertiseOptions {
                name: "conflict".to_owned(),
                port: 19876,
                adapter: None,
                policy: None,
            })
            .await
            .is_err()
    );
    assert_eq!(failing.open_socket_count(), 0);
    drop(blocker);

    // 4. Live UDP broadcast exchange between two MdnsDiscoveryBackend instances.
    let live_port = free_udp_port();
    let adv = MdnsDiscoveryBackend::new(MdnsDiscoveryBackendOptions {
        port: live_port,
        beacon_interval_ms: 60,
        default_discover_timeout_ms: 500,
        broadcast_address: BROADCAST_ADDRESS,
    });
    let rx = MdnsDiscoveryBackend::new(MdnsDiscoveryBackendOptions {
        port: live_port,
        beacon_interval_ms: 60_000,
        default_discover_timeout_ms: 500,
        broadcast_address: BROADCAST_ADDRESS,
    });

    let rx_task = tokio::spawn(async move {
        let res = rx.discover(Some(600)).await.expect("rx discover");
        rx.stop().await.expect("rx stop");
        (res, rx.open_socket_count())
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    adv.start_advertising(&AdvertiseOptions {
        name: "live-mdns".to_owned(),
        port: 22334,
        adapter: None,
        policy: Some(AdvertisePolicy::NameOnly),
    })
    .await
    .expect("adv start");

    let (meshes, rx_open) = rx_task.await.expect("join rx");
    adv.stop().await.expect("adv stop");
    assert_eq!(adv.open_socket_count(), 0);
    assert_eq!(rx_open, 0);
    assert!(
        meshes.iter().any(|m| {
            m.name == "live-mdns"
                && m.port == 22334
                && m.policies == Some(vec!["name-only".to_owned()])
        }),
        "expected live-mdns mesh in {meshes:?}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tailscale_backend_cli_and_http_fallback_and_tcp_probe() {
    let temp = TempDirGuard::new("agent-comms-ts-test");

    let listener = TcpListener::bind("0.0.0.0:0").await.expect("probe tcp");
    let probe_port = listener.local_addr().unwrap().port();
    let accept_loop = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });

    // 1. CLI status --json path: online filtering, IPv4 preference over IPv6, DNSName .tailnet strip.
    let cli_ok = write_executable_script(
        &temp.dir,
        "fake-ts-ok.sh",
        r#"#!/bin/sh
cat <<'JSON'
{
  "Peer": {
    "p1": { "Online": true, "TailscaleIPs": ["fd7a:115c::1", "127.0.0.1"], "HostName": "alpha" },
    "p2": { "Online": false, "TailscaleIPs": ["127.0.0.1"], "HostName": "offline" },
    "p3": { "Online": true, "TailscaleIPs": ["127.0.0.1"], "DNSName": "beta.tailnet-abc.ts.net" },
    "p4": { "Online": true, "TailscaleIPs": [] }
  }
}
JSON
"#,
    );
    let ts_cli = TailscaleDiscoveryBackend::new(TailscaleDiscoveryOptions {
        cli_bin: cli_ok.display().to_string(),
        cli_timeout_ms: 2_000,
        local_api_host: "127.0.0.1".to_owned(),
        local_api_port: 1,
        local_api_timeout_ms: 500,
        probe_port,
        probe_timeout_ms: 500,
    });
    let cli_meshes = ts_cli.discover(None).await.expect("cli discover");
    let names: HashSet<String> = cli_meshes.iter().map(|m| m.name.clone()).collect();
    assert!(names.contains("alpha"), "{cli_meshes:?}");
    assert!(names.contains("beta"), "{cli_meshes:?}");
    assert!(!names.contains("offline"), "{cli_meshes:?}");
    assert!(
        cli_meshes
            .iter()
            .any(|m| m.name == "alpha" && m.host == "127.0.0.1" && m.port == probe_port)
    );

    // 2. Chunked HTTP /localapi/v0/status fallback when CLI hangs & gets killed on timeout.
    let api_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind api");
    let api_port = api_listener.local_addr().unwrap().port();
    let api_task = tokio::spawn(async move {
        let body = json!({
            "Peer": {
                "h1": {
                    "Online": true,
                    "TailscaleIPs": ["127.0.0.1"],
                    "DNSName": "http-node.tailnet-xyz.ts.net"
                }
            }
        })
        .to_string();
        let mid = body.len() / 2;
        let part1 = &body[..mid];
        let part2 = &body[mid..];
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            part1.len(),
            part1,
            part2.len(),
            part2
        );
        if let Ok((mut stream, _)) = api_listener.accept().await {
            let mut req_buf = [0u8; 512];
            let _ = stream.read(&mut req_buf).await;
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let cli_hang = write_executable_script(&temp.dir, "fake-ts-hang.sh", "#!/bin/sh\nsleep 10\n");
    let ts_fallback = TailscaleDiscoveryBackend::new(TailscaleDiscoveryOptions {
        cli_bin: cli_hang.display().to_string(),
        cli_timeout_ms: 80,
        local_api_host: "127.0.0.1".to_owned(),
        local_api_port: api_port,
        local_api_timeout_ms: 2_000,
        probe_port,
        probe_timeout_ms: 500,
    });
    let started = Instant::now();
    let fb_meshes = ts_fallback.discover(None).await.expect("fallback discover");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "hanging CLI must timeout quickly"
    );
    assert_eq!(fb_meshes.len(), 1);
    assert_eq!(fb_meshes[0].host, "127.0.0.1");
    assert_eq!(fb_meshes[0].port, probe_port);
    assert_eq!(fb_meshes[0].name, "http-node");

    let _ = api_task.await;
    accept_loop.abort();

    // 3. When probe port is closed, Tailscale backend returns empty Vec cleanly.
    let closed_port = free_tcp_port().await;
    let ts_closed = TailscaleDiscoveryBackend::new(TailscaleDiscoveryOptions {
        cli_bin: cli_ok.display().to_string(),
        cli_timeout_ms: 2_000,
        local_api_host: "127.0.0.1".to_owned(),
        local_api_port: 1,
        local_api_timeout_ms: 200,
        probe_port: closed_port,
        probe_timeout_ms: 200,
    });
    let empty = ts_closed.discover(None).await.expect("closed probe");
    assert!(empty.is_empty(), "{empty:?}");
}
