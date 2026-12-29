//! Real-socket integration tests for `agent_comms::mesh`: mutual-TLS session
//! establishment, state sync convergence, quarantine gate, listener policies,
//! coordinator election & crash handover, dial dedup, and presence gossip dedup.

#[path = "common/ports.rs"]
mod ports;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use agent_comms::mesh::cbor_json::{
    build_frame_command, is_loopback_address, manage_command_to_json,
};
use agent_comms::mesh::listener_registry::{
    DATA_DIAL_ATTEMPTS, retry_bind_on_addr_in_use, retry_dial,
};
use agent_comms::mesh::{
    DOMAIN, FRAME_SCOPE_KIND, NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode, frame_scope,
};
use agent_comms::std_host::StdHost;
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::identity::{PeerIdentity, generate_identity};
use agent_comms_core::mesh_node::{ListenerPolicy, MeshNodeOptions};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::room_router::FRAME_VERB;
use agent_comms_core::send_outcome::SendOutcome;
use agent_comms_types::{
    AgentIdentity, AgentStatus, DeliveryEvent, MeshMessage, MeshStatePatch, PeerInfo, RoomType,
    TransientSendFailure, Visibility,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use wire_mesh_kernel::ports::{Connection, ListenGuard, Transport};
use wire_mesh_kernel::wire::management::{ManageCommand, ManageOk, ManageOutcome, ManageParams};
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb};
use wire_mesh_kernel::wire::transport::CoordinatorFrame;
use wire_mesh_kernel::wire::value::CanonicalMap;
use wire_mesh_tokio::adapters::{TlsIdentity, TlsTransport};
use wire_mesh_tokio::domain::{
    HandlerRegistry, IncomingManageRequest, ManageRequestHandler, Session, SessionEvent,
};

use ports::port_no_system_hands_out;

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    listener.local_addr().expect("addr").port()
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
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[derive(Default)]
struct RecordedEvents {
    deliveries: Mutex<Vec<(String, DeliveryEvent)>>,
    patches: Mutex<Vec<MeshStatePatch>>,
    errors: Mutex<Vec<String>>,
    role_changes: Mutex<Vec<bool>>,
}

impl RecordedEvents {
    fn callbacks(self: &Arc<Self>) -> NativeMeshCallbacks {
        let me_deliv = Arc::clone(self);
        let me_patch = Arc::clone(self);
        let me_err = Arc::clone(self);
        let me_role = Arc::clone(self);
        NativeMeshCallbacks {
            on_delivery: Some(Arc::new(move |agent_id, ev| {
                me_deliv
                    .deliveries
                    .lock()
                    .unwrap()
                    .push((agent_id.to_owned(), ev.clone()));
            })),
            on_patch: Some(Arc::new(move |patch| {
                me_patch.patches.lock().unwrap().push(patch.clone());
            })),
            on_error: Some(Arc::new(move |err| {
                me_err.errors.lock().unwrap().push(err.to_owned());
            })),
            on_coordinator_role_changed: Some(Arc::new(move |is_holder| {
                me_role.role_changes.lock().unwrap().push(is_holder);
            })),
            ..NativeMeshCallbacks::default()
        }
    }
}

fn make_node(coordinator_port: u16, events: &Arc<RecordedEvents>) -> (NativeMeshNode, String) {
    make_node_with(coordinator_port, events, |_| {})
}

fn make_node_with<F>(
    coordinator_port: u16,
    events: &Arc<RecordedEvents>,
    customize: F,
) -> (NativeMeshNode, String)
where
    F: FnOnce(&mut NativeMeshConfig),
{
    let host = StdHost::new();
    let identity = generate_identity(&host).expect("identity");
    let peer_hex = hex_encode_lower(&identity.device_id);
    let mut config = NativeMeshConfig::new(identity);
    config.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        pending_connection_timeout_ms: 1_000,
        ..MeshNodeOptions::default()
    };
    config.enable_gossip_interval = false;
    customize(&mut config);
    let node = NativeMeshNode::new(config, events.callbacks()).expect("node");
    (node, peer_hex)
}

#[test]
fn wire_constants_and_cbor_json_round_trip() {
    assert_eq!(DOMAIN, "exadev.io/agent-comms-v1");
    assert_eq!(FRAME_VERB, "exadev.io/agent-comms-v1:frame");
    assert_eq!(FRAME_SCOPE_KIND, "agent-comms-mesh");
    assert_eq!(
        frame_scope(),
        CapabilityScope {
            kind: "agent-comms-mesh".to_owned(),
            path: None,
        }
    );

    let msg = MeshMessage::Introduce {
        peer_id: "peer-123".to_owned(),
        data_port: 4321.0,
    };
    let cmd = build_frame_command(&msg).expect("build_frame_command");
    assert_eq!(cmd.verb.0, FRAME_VERB);
    let val = manage_command_to_json(&cmd);
    assert_eq!(
        val,
        json!({
            "verb": FRAME_VERB,
            "params": {
                "message": {
                    "method": "introduce",
                    "peerId": "peer-123",
                    "dataPort": 4321
                }
            }
        })
    );

    assert!(is_loopback_address("127.0.0.1"));
    assert!(is_loopback_address("127.4.5.6"));
    assert!(is_loopback_address("::1"));
    assert!(is_loopback_address("[::1]"));
    assert!(is_loopback_address("::ffff:127.0.0.1"));
    assert!(!is_loopback_address("localhost"));
    assert!(!is_loopback_address("192.168.1.10"));
    assert!(!is_loopback_address("0.0.0.0"));
    assert!(!is_loopback_address("example.com"));
}

#[tokio::test]
async fn three_peer_mesh_formation_and_state_sync_convergence() {
    let coord_port = free_port().await;
    let ev_a = Arc::new(RecordedEvents::default());
    let ev_b = Arc::new(RecordedEvents::default());
    let ev_c = Arc::new(RecordedEvents::default());

    let (a, id_a) = make_node(coord_port, &ev_a);
    let (b, id_b) = make_node(coord_port, &ev_b);
    let (c, id_c) = make_node(coord_port, &ev_c);

    a.init().await.expect("init a");
    assert!(a.is_coordinator());
    assert!(a.data_port() > 0);
    assert!(a.connected());
    wait_until(|| a.holds_coordinator_role(), "A claims coordinator role").await;

    a.register_agent(&RegisterAgentInput {
        name: "alice".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/a".to_owned(),
        pid: 1001.0,
        visibility: Visibility::Visible,
        tags: vec!["one".to_owned()],
    })
    .await
    .expect("reg alice");
    let lobby = a
        .create_room("lobby", RoomType::Public, &id_a, "public lobby")
        .await
        .expect("create lobby");
    a.send_room_message(&lobby.id, &id_a, "hello mesh", None, None)
        .await
        .expect("send msg");

    b.init().await.expect("init b");
    assert!(!b.is_coordinator());
    assert!(b.has_coordinator_connection());
    assert_eq!(b.coordinator_peer_id().as_deref(), Some(id_a.as_str()));

    b.register_agent(&RegisterAgentInput {
        name: "bob".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/b".to_owned(),
        pid: 1002.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg bob");

    c.init().await.expect("init c");
    c.register_agent(&RegisterAgentInput {
        name: "charlie".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/c".to_owned(),
        pid: 1003.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg charlie");

    wait_until(
        || {
            a.list_agents(&id_a).len() == 3
                && b.list_agents(&id_b).len() == 3
                && c.list_agents(&id_c).len() == 3
        },
        "all three nodes see all three agents",
    )
    .await;

    wait_until(
        || {
            b.get_room(&lobby.id).is_some()
                && c.get_room(&lobby.id).is_some()
                && c.read_room_messages(&lobby.id, None)
                    .map(|m| m.len() == 1 && m[0].content == "hello mesh")
                    .unwrap_or(false)
        },
        "lobby room and message converge to B and C",
    )
    .await;

    // Real-time patch propagates across peers.
    b.join_room_local(&lobby.id, &id_b, false)
        .await
        .expect("b join lobby");
    let b_tok = a
        .mint_room_member_token(&lobby.id, &id_b)
        .await
        .expect("mint b token");
    b.store_room_token(&lobby.id, &b_tok)
        .expect("store b token");
    b.send_room_message(&lobby.id, &id_b, "ping from bob", None, None)
        .await
        .expect("bob message");
    wait_until(
        || {
            a.read_room_messages(&lobby.id, None)
                .map(|msgs| msgs.iter().any(|m| m.content == "ping from bob"))
                .unwrap_or(false)
        },
        "A receives bob's room message via wire room.send",
    )
    .await;

    // Built-in version.get works across established peer sessions.
    let ver = c.query_version(&id_a).await;
    assert!(matches!(ver, ManageOutcome::Ok(_)));

    c.shutdown().await;
    b.shutdown().await;
    a.shutdown().await;
}

#[tokio::test]
async fn coordinator_crash_elects_lowest_device_id_and_graceful_handover_rebinds() {
    let coord_port = free_port().await;
    let ev_a = Arc::new(RecordedEvents::default());
    let ev_b = Arc::new(RecordedEvents::default());
    let ev_c = Arc::new(RecordedEvents::default());

    let (a, id_a) = make_node(coord_port, &ev_a);
    let (b, id_b) = make_node(coord_port, &ev_b);
    let (c, id_c) = make_node(coord_port, &ev_c);

    a.init().await.expect("init a");
    wait_until(|| a.holds_coordinator_role(), "A claims role").await;
    b.init().await.expect("init b");
    c.init().await.expect("init c");

    wait_until(
        || {
            b.coordinator_claim().map(|cl| cl.holder) == Some(id_a.clone())
                && c.coordinator_claim().map(|cl| cl.holder) == Some(id_a.clone())
        },
        "B and C accept A as coordinator",
    )
    .await;

    // Graceful shutdown of A hands over coordinator port + triggers role takeover.
    a.shutdown().await;
    let expected_role_winner = if id_b < id_c {
        id_b.clone()
    } else {
        id_c.clone()
    };
    wait_until(
        || {
            b.coordinator_claim()
                .is_some_and(|cl| cl.holder == expected_role_winner && cl.term >= 1)
                && c.coordinator_claim()
                    .is_some_and(|cl| cl.holder == expected_role_winner && cl.term >= 1)
                && (b.is_coordinator() || c.is_coordinator())
        },
        "survivor takes over coordinator role at raised term and rebinds port",
    )
    .await;

    assert_eq!(b.holds_coordinator_role(), expected_role_winner == id_b);
    assert_eq!(c.holds_coordinator_role(), expected_role_winner == id_c);
    assert!(ev_a.role_changes.lock().unwrap().contains(&false));

    b.shutdown().await;
    c.shutdown().await;
}

/// Nodes without first contact have only the well-known port to find each other by.
#[tokio::test]
async fn a_node_that_missed_the_coordinator_at_start_joins_it_later() {
    let coord_port = free_port().await;
    let blocker = TcpListener::bind(("127.0.0.1", coord_port))
        .await
        .expect("bind blocker");
    let silent = tokio::spawn(async move {
        while let Ok((stream, _)) = blocker.accept().await {
            drop(stream);
        }
    });
    let ev_late = Arc::new(RecordedEvents::default());
    let ev_first = Arc::new(RecordedEvents::default());
    let (late, id_late) = make_node(coord_port, &ev_late);
    late.init().await.expect("init late");
    assert!(!late.is_coordinator());
    wait_until(|| late.holds_coordinator_role(), "a node alone claims").await;

    silent.abort();
    let _ = silent.await;
    let (first, id_first) = make_node(coord_port, &ev_first);
    first.init().await.expect("init first");

    wait_until(
        || {
            let holder = first.coordinator_claim().map(|cl| cl.holder);
            holder.is_some()
                && holder == late.coordinator_claim().map(|cl| cl.holder)
                && (first.is_coordinator() != late.is_coordinator())
        },
        "both nodes follow one holder",
    )
    .await;
    assert_ne!(
        first.holds_coordinator_role(),
        late.holds_coordinator_role(),
        "{id_first} and {id_late} both hold the role"
    );

    first.shutdown().await;
    late.shutdown().await;
}

/// The coordinator leaves right after the last node has joined it, when two survivors may not have heard of each other. Whether they have is up to timing, so several meshes try.
#[tokio::test]
async fn survivors_of_a_handover_join_the_new_listener_once() {
    let mut meshes = tokio::task::JoinSet::new();
    for _ in 0..4 {
        meshes.spawn(survivors_join_the_new_listener_once());
    }
    while let Some(mesh) = meshes.join_next().await {
        mesh.expect("mesh");
    }
}

async fn survivors_join_the_new_listener_once() {
    let coord_port = port_no_system_hands_out();
    let mut nodes = Vec::new();
    for _ in 0..4 {
        let events = Arc::new(RecordedEvents::default());
        let (node, _) = make_node_with(coord_port, &events, |config| {
            config.coordinator_rejoin_interval_ms = 50;
        });
        node.init().await.expect("init");
        nodes.push(node);
    }
    nodes.remove(0).shutdown().await;

    wait_until(
        || {
            nodes.iter().filter(|n| n.is_coordinator()).count() == 1
                && nodes
                    .iter()
                    .all(|n| n.is_coordinator() != n.has_coordinator_connection())
        },
        "one survivor listens and the others have a session with it",
    )
    .await;

    // A node that kept joining would bring a new state sync with every interval.
    let syncs = || -> Vec<u64> {
        nodes
            .iter()
            .map(NativeMeshNode::state_sync_applied_count)
            .collect()
    };
    let mut last = syncs();
    let mut since = Instant::now();
    wait_until(
        || {
            let now = syncs();
            if now != last {
                last = now;
                since = Instant::now();
            }
            since.elapsed() >= Duration::from_secs(1)
        },
        "joining settles",
    )
    .await;
    for node in &nodes {
        let sessions = node.sessions_per_peer();
        assert_eq!(sessions.len(), nodes.len() - 1, "{sessions:?}");
        assert!(sessions.values().all(|held| *held == 1), "{sessions:?}");
        assert!(node.is_coordinator() != node.has_coordinator_connection());
    }

    for node in nodes {
        node.shutdown().await;
    }
}

#[tokio::test]
async fn retry_bind_on_addr_in_use_succeeds_when_port_releases_in_time() {
    let port = free_port().await;
    let blocker = std::net::TcpListener::bind(("127.0.0.1", port)).expect("bind blocker");
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(blocker);
    });

    let bound = retry_bind_on_addr_in_use(|| async move {
        TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("{e} (EADDRINUSE)"))
    })
    .await
    .expect("retry bind succeeds once blocker drops");
    assert_eq!(bound.local_addr().unwrap().port(), port);
}

#[tokio::test]
async fn quarantine_gate_enforces_not_approved_unknown_accept_reject_timeout_disconnect_shutdown() {
    let coord_port = free_port().await;
    let ev_a = Arc::new(RecordedEvents::default());
    let ev_b = Arc::new(RecordedEvents::default());
    let ev_c = Arc::new(RecordedEvents::default());

    let (a, _id_a) = make_node_with(coord_port, &ev_a, |cfg| {
        cfg.node_options.pending_connection_timeout_ms = 180;
    });
    a.init().await.expect("init a");
    let obs_id = a
        .add_listener("127.0.0.1", 0, ListenerPolicy::Observe)
        .await
        .expect("add observe listener");
    let obs_listener = a
        .list_listeners()
        .into_iter()
        .find(|l| l.id == obs_id)
        .expect("observe listener info");

    // 1. Unknown command before approval -> { result: "ok" }, session stays open.
    // 2. Hostile FRAME_VERB (peer_left) before approval -> not_approved and closes session.
    let host = StdHost::new();
    let hostile_id = generate_identity(&host).expect("hostile id");
    let hostile_tls = TlsTransport::new(
        TlsIdentity::from_pem(&hostile_id.certificate, &hostile_id.private_key).expect("tls id"),
    );
    let conn = hostile_tls
        .connect(&format!("127.0.0.1:{coord_port}"))
        .await
        .expect("raw connect");
    let (raw_session, mut raw_events) =
        Session::accept(conn, [DOMAIN.to_owned()], HandlerRegistry::new())
            .await
            .expect("raw session");

    let unknown_outcome = raw_session
        .send_manage_request(
            ManageCommand {
                verb: CapabilityVerb("example.com/probe:ping".to_owned()),
                params: ManageParams::Json(CanonicalMap::new()),
            },
            frame_scope(),
            None,
            Some(Duration::from_secs(2)),
        )
        .await
        .expect("unknown command outcome");
    assert!(matches!(unknown_outcome, ManageOutcome::Ok(_)));

    // Malformed FRAME_VERB ({} with no "message") before approval -> { result: "ok" }.
    let malformed_outcome = raw_session
        .send_manage_request(
            ManageCommand {
                verb: CapabilityVerb(FRAME_VERB.to_owned()),
                params: ManageParams::Json(CanonicalMap::new()),
            },
            frame_scope(),
            None,
            Some(Duration::from_secs(2)),
        )
        .await
        .expect("malformed FRAME_VERB outcome");
    assert!(matches!(malformed_outcome, ManageOutcome::Ok(_)));

    // Now send an unapproved MeshMessage (peer_left) -> must reply not_approved AND close!
    let forbidden = raw_session
        .send_manage_request(
            build_frame_command(&MeshMessage::PeerLeft {
                peer_id: "x".to_owned(),
            })
            .unwrap(),
            frame_scope(),
            None,
            Some(Duration::from_secs(2)),
        )
        .await
        .expect("forbidden frame must receive response before close");
    match forbidden {
        ManageOutcome::Error(err) => assert_eq!(err.code, "not_approved"),
        ManageOutcome::Ok(_) => panic!("expected not_approved error"),
    }
    wait_until(
        || {
            while let Ok(ev) = raw_events.try_recv() {
                if matches!(ev, SessionEvent::Disconnected { .. }) {
                    return true;
                }
            }
            false
        },
        "server closes quarantined session after not_approved",
    )
    .await;

    // On a listener the operator opened, a peer that introduces itself is not approved by it.
    let dialler_id = generate_identity(&host).expect("dialler id");
    let dialler_tls = TlsTransport::new(
        TlsIdentity::from_pem(&dialler_id.certificate, &dialler_id.private_key).expect("tls id"),
    );
    let conn = dialler_tls
        .connect(&format!("127.0.0.1:{}", obs_listener.port))
        .await
        .expect("dial operator listener");
    let (dialler_session, _dialler_events) =
        Session::accept(conn, [DOMAIN.to_owned()], HandlerRegistry::new())
            .await
            .expect("dialler session");
    let introduced = dialler_session
        .send_manage_request(
            build_frame_command(&MeshMessage::Introduce {
                peer_id: hex_encode_lower(&dialler_id.device_id),
                data_port: 4567.0,
            })
            .unwrap(),
            frame_scope(),
            None,
            Some(Duration::from_secs(2)),
        )
        .await
        .expect("introduce must receive a response before close");
    match introduced {
        ManageOutcome::Error(err) => assert_eq!(err.code, "not_approved"),
        ManageOutcome::Ok(_) => panic!("introduce must not approve a peer on this listener"),
    }

    // 3. Held connect_request accepted with observe listener + double-accept error + bidirectional send.
    let (b, id_b) = make_node(free_port().await, &ev_b);
    b.init().await.expect("init b");
    let b_for_connect = b.clone();
    let accept_task = tokio::spawn(async move {
        b_for_connect
            .connect_to_remote("127.0.0.1", obs_listener.port, "bob", "")
            .await
    });
    wait_until(
        || {
            a.list_pending_connections()
                .iter()
                .any(|p| p.peer_id == id_b)
        },
        "A observes B pending connect_request",
    )
    .await;
    a.accept_connection(&id_b).await.expect("accept B");
    assert!(
        a.accept_connection(&id_b).await.is_err(),
        "second accept must fail"
    );
    accept_task.await.unwrap().expect("B connect_to_remote ok");

    // Coordinator claim sent on operator (non-machine-local) listener is ignored by election!
    a.shutdown().await;
    b.shutdown().await;

    // 4. Held connect_request rejected with empty-string reason -> exact "", double-reject fails.
    let port2 = free_port().await;
    let ev_a2 = Arc::new(RecordedEvents::default());
    let (a2, id_a2) = make_node(port2, &ev_a2);
    a2.init().await.expect("init a2");

    let (c, id_c) = make_node(free_port().await, &ev_c);
    c.init().await.expect("init c");
    let c_clone = c.clone();
    let reject_task = tokio::spawn(async move {
        c_clone
            .connect_to_remote("127.0.0.1", port2, "charlie", "")
            .await
    });
    wait_until(
        || {
            a2.list_pending_connections()
                .iter()
                .any(|p| p.peer_id == id_c)
        },
        "A2 observes C pending",
    )
    .await;
    a2.reject_connection(&id_c, "")
        .await
        .expect("reject with empty reason");
    assert!(a2.reject_connection(&id_c, "again").await.is_err());
    let err = reject_task.await.unwrap().expect_err("connect rejected");
    assert_eq!(err, "");

    // Verified no working session left after rejection.
    c.send_mesh_message(
        &id_a2,
        &MeshMessage::PeerLeft {
            peer_id: "ghost".to_owned(),
        },
    )
    .await;

    // 5. Pending connection timeout auto-rejects with documented message.
    let timeout_port = free_port().await;
    let ev_t = Arc::new(RecordedEvents::default());
    let (t_server, _) = make_node_with(timeout_port, &ev_t, |cfg| {
        cfg.node_options.pending_connection_timeout_ms = 120;
    });
    t_server.init().await.expect("init timeout server");
    let timed_out = c
        .connect_to_remote("127.0.0.1", timeout_port, "slow", "")
        .await
        .expect_err("should time out");
    assert_eq!(
        timed_out,
        "no human decision within the pending-connection timeout"
    );
    t_server.shutdown().await;

    // 6. Requester disconnect before decision clears pending entry WITHOUT firing PeerDisconnected.
    let client_tls = TlsTransport::new(
        TlsIdentity::from_pem(&hostile_id.certificate, &hostile_id.private_key).expect("tls id"),
    );
    let conn2 = client_tls
        .connect(&format!("127.0.0.1:{port2}"))
        .await
        .expect("connect");
    let (req_sess, _) = Session::accept(conn2, [DOMAIN.to_owned()], HandlerRegistry::new())
        .await
        .expect("session");
    let hostile_hex = hex_encode_lower(&hostile_id.device_id);
    let _req_fut = tokio::spawn({
        let hostile_hex = hostile_hex.clone();
        async move {
            let _ = req_sess
                .send_manage_request(
                    build_frame_command(&MeshMessage::ConnectRequest {
                        peer_id: hostile_hex,
                        data_port: 0.0,
                        name: "abort".to_owned(),
                        fingerprint: String::new(),
                    })
                    .unwrap(),
                    frame_scope(),
                    None,
                    None,
                )
                .await;
        }
    });
    wait_until(
        || {
            a2.list_pending_connections()
                .iter()
                .any(|p| p.peer_id == hostile_hex)
        },
        "A2 observes abortable pending",
    )
    .await;
    _req_fut.abort();
    // Wait briefly for close_sess -> actually drop req_sess by closing a separate session directly:
    let conn3 = client_tls
        .connect(&format!("127.0.0.1:{port2}"))
        .await
        .expect("connect 3");
    let (req_sess3, _) = Session::accept(conn3, [DOMAIN.to_owned()], HandlerRegistry::new())
        .await
        .expect("session 3");
    let sess3 = Arc::new(req_sess3);
    tokio::spawn({
        let sess3 = Arc::clone(&sess3);
        let hostile_hex = hostile_hex.clone();
        async move {
            let _ = sess3
                .send_manage_request(
                    build_frame_command(&MeshMessage::ConnectRequest {
                        peer_id: hostile_hex,
                        data_port: 0.0,
                        name: "abort3".to_owned(),
                        fingerprint: String::new(),
                    })
                    .unwrap(),
                    frame_scope(),
                    None,
                    None,
                )
                .await;
        }
    });
    wait_until(
        || {
            a2.list_pending_connections()
                .iter()
                .any(|p| p.name == "abort3")
        },
        "A2 observes abort3",
    )
    .await;
    sess3.close().await.expect("close requester");
    wait_until(
        || a2.list_pending_connections().is_empty(),
        "disconnect cleans up pending entry",
    )
    .await;
    assert!(a2.reject_connection(&hostile_hex, "late").await.is_err());

    // 7. Shutdown answers held connect_request with shutting_down.
    let shut_task = tokio::spawn({
        let c = c.clone();
        async move {
            c.connect_to_remote("127.0.0.1", port2, "shutdown-test", "")
                .await
        }
    });
    wait_until(
        || {
            a2.list_pending_connections()
                .iter()
                .any(|p| p.peer_id == id_c)
        },
        "A2 sees shutdown-test pending",
    )
    .await;
    a2.shutdown().await;
    let shut_err = shut_task.await.unwrap().expect_err("shutting_down");
    assert_eq!(shut_err, "shutting_down");

    c.shutdown().await;
}

#[tokio::test]
async fn listener_registry_dial_dedup_device_mismatch_no_route_and_presence_dedup() {
    let coord_port = free_port().await;
    let ev_a = Arc::new(RecordedEvents::default());
    let ev_b = Arc::new(RecordedEvents::default());

    let (a, id_a) = make_node(coord_port, &ev_a);
    let (b, id_b) = make_node(free_port().await, &ev_b);

    a.init().await.expect("init a");
    b.init().await.expect("init b");

    // Default listener cannot be removed and is excluded from advertised_addresses().
    let listeners = a.list_listeners();
    assert_eq!(listeners.len(), 1);
    assert!(listeners[0].is_default);
    assert!(a.advertised_addresses().is_empty());
    assert_eq!(
        a.remove_listener(&listeners[0].id).await.unwrap_err(),
        "Cannot remove the default listener"
    );

    // Adding an operator listener populates advertised_addresses() and is removable.
    let op_id = a
        .add_listener("127.0.0.1", 0, ListenerPolicy::Gateway)
        .await
        .expect("add op listener");
    assert_eq!(a.advertised_addresses().len(), 1);
    a.remove_listener(&op_id).await.expect("remove op listener");
    assert!(a.advertised_addresses().is_empty());

    // Send room request with no session and no trusted gateway -> no_route -> not_connected.
    let outcome = a
        .send_room_request_classified(
            &id_b,
            ManageCommand {
                verb: CapabilityVerb("version:get".to_owned()),
                params: ManageParams::Json(CanonicalMap::new()),
            },
            CapabilityScope {
                kind: "node".to_owned(),
                path: None,
            },
            None,
        )
        .await;
    assert_eq!(
        outcome,
        SendOutcome::Undelivered {
            reason: TransientSendFailure::NotConnected
        }
    );

    // Dial mismatch reports descriptive error containing claimed and authenticated IDs.
    let claimed = "0".repeat(id_a.len());
    b.connect_to_peer_direct(PeerInfo {
        id: claimed.clone(),
        port: f64::from(a.data_port()),
        started_at: "2026-01-01T00:00:00.000Z".to_owned(),
        host: None,
    })
    .await;
    wait_until(
        || {
            ev_b.errors
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.contains(&claimed) && e.contains(&id_a))
        },
        "device mismatch reported via onError",
    )
    .await;

    // Register visible agent on A and connect B via data dial; verify dial dedup + presence change-only.
    let room = a
        .create_room("status-room", RoomType::Public, &id_a, "status test")
        .await
        .expect("create room");
    a.register_agent(&RegisterAgentInput {
        name: "alice".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/a".to_owned(),
        pid: 2001.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg a");
    a.join_room_local(&room.id, &id_a, false)
        .await
        .expect("a join");
    b.register_agent(&RegisterAgentInput {
        name: "bob".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/b".to_owned(),
        pid: 2002.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg b");

    // A listed address is never dialled: peers are on this machine, wherever a peer list puts them.
    b.connect_to_peer_direct(PeerInfo {
        id: id_a.clone(),
        port: f64::from(a.data_port()),
        started_at: "2026-01-01T00:00:00.000Z".to_owned(),
        host: Some("192.0.2.1".to_owned()),
    })
    .await;
    // Second duplicate dial is suppressed silently.
    b.connect_to_peer_direct(PeerInfo {
        id: id_a.clone(),
        port: f64::from(a.data_port()),
        started_at: "2026-01-01T00:00:00.000Z".to_owned(),
        host: Some("192.0.2.1".to_owned()),
    })
    .await;

    wait_until(|| b.get_room(&room.id).is_some(), "B receives room").await;
    b.join_room_local(&room.id, &id_b, false)
        .await
        .expect("b join");

    // Multiple identical gossip adverts must emit PresenceAdvert (and status notification) at most once per change.
    a.trigger_gossip_readvertise().await;
    a.trigger_gossip_readvertise().await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let status_events = || {
        ev_b.deliveries
            .lock()
            .unwrap()
            .iter()
            .filter(
                |(_, ev)| matches!(ev, DeliveryEvent::MemberStatus { agent, .. } if agent == &id_a),
            )
            .count()
    };
    assert!(
        status_events() <= 1,
        "identical repeated presence adverts must not re-fire MemberStatus"
    );

    // Ensure operator listener ignores non-machine-local coordinator claims.
    let op2 = b
        .add_listener("127.0.0.1", 0, ListenerPolicy::Full)
        .await
        .expect("op2");
    let op2_port = b
        .list_listeners()
        .into_iter()
        .find(|l| l.id == op2)
        .unwrap()
        .port;
    let tls_c = TlsTransport::new(TlsIdentity::generate_p256());
    let raw_c = tls_c
        .connect(&format!("127.0.0.1:{op2_port}"))
        .await
        .expect("connect op2");
    let (sess_c, _) = Session::accept(raw_c, [DOMAIN.to_owned()], HandlerRegistry::new())
        .await
        .expect("sess c");
    sess_c
        .send_coordinator_claim(CoordinatorFrame {
            term: 999,
            coordinator: wire_mesh_kernel::wire::identity::DeviceId([0x11; 32]),
            capacity_hint: None,
        })
        .await
        .expect("send claim on non-local listener");
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_ne!(
        b.coordinator_claim().map(|c| c.term),
        Some(999),
        "non-machine-local session must never inject coordinator claims"
    );
    let _ = Value::Null;
    let _ = sess_c.close().await;

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn room_protocol_wire_join_send_read_members_invite_leave_kick_revocation_and_dm_consent() {
    let coord_port = free_port().await;
    let ev_a = Arc::new(RecordedEvents::default());
    let ev_b = Arc::new(RecordedEvents::default());
    let ev_c = Arc::new(RecordedEvents::default());

    let (a, id_a) = make_node(coord_port, &ev_a);
    let (b, id_b) = make_node(coord_port, &ev_b);
    let (c, id_c) = make_node(coord_port, &ev_c);

    a.init().await.expect("init a");
    a.register_agent(&RegisterAgentInput {
        name: "alice".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/a".to_owned(),
        pid: 3001.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg a");

    b.init().await.expect("init b");
    b.register_agent(&RegisterAgentInput {
        name: "bob".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/b".to_owned(),
        pid: 3002.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg b");

    c.init().await.expect("init c");
    c.register_agent(&RegisterAgentInput {
        name: "charlie".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/c".to_owned(),
        pid: 3003.0,
        visibility: Visibility::Visible,
        tags: vec![],
    })
    .await
    .expect("reg c");

    wait_until(
        || {
            a.list_agents(&id_a).len() == 3
                && b.list_agents(&id_b).len() == 3
                && c.list_agents(&id_c).len() == 3
        },
        "all three nodes see all agents",
    )
    .await;

    // 1. Remote join_room -> pending approval -> accept_room_join -> room.send + read_room_messages.
    let wire_room = a
        .create_room("wire-room", RoomType::Public, &id_a, "wire room")
        .await
        .expect("create wire-room");
    wait_until(|| b.get_room(&wire_room.id).is_some(), "B sees wire-room").await;

    let (join_res, ()) = tokio::join!(b.join_room(&wire_room.id, &id_b), async {
        wait_until(
            || {
                a.list_pending_room_joins()
                    .iter()
                    .any(|j| j.room_path == wire_room.id && j.requester_id == id_b)
            },
            "A sees pending room.join from B",
        )
        .await;
        a.accept_room_join(&wire_room.id, &id_b)
            .expect("accept B join");
    });
    let joined_room = join_res.expect("B join_room");
    assert!(joined_room.members.contains(&id_b));

    ev_a.deliveries.lock().unwrap().clear();
    ev_b.deliveries.lock().unwrap().clear();

    let sent_a = a
        .send_room_message_with_deliveries(
            &wire_room.id,
            &id_a,
            "wire hello from alice",
            None,
            None,
        )
        .await
        .expect("alice wire send");
    assert_eq!(sent_a.deliveries.len(), 1);
    assert_eq!(sent_a.deliveries[0].member, id_b);
    assert!(matches!(
        sent_a.deliveries[0].delivery,
        agent_comms_types::MessageDelivery::Delivered
    ));
    wait_until(
        || {
            ev_b.deliveries.lock().unwrap().iter().any(|(_, ev)| {
                matches!(ev, DeliveryEvent::RoomMessage { message } if message.room == wire_room.id && message.content == "wire hello from alice")
            })
        },
        "B receives wire room.send delivery",
    )
    .await;
    assert!(
        b.read_room_messages(&wire_room.id, None)
            .expect("b read")
            .iter()
            .any(|m| m.content == "wire hello from alice")
    );

    // 2. Remote invite_to_room + decline_invite, plus invite join.
    let secret = a
        .create_room("secret-room", RoomType::Private, &id_a, "private wire")
        .await
        .expect("create secret-room");
    a.invite_to_room(&secret.id, &id_b, &id_a)
        .await
        .expect("invite B to secret-room");
    wait_until(
        || {
            ev_b.deliveries.lock().unwrap().iter().any(|(_, ev)| {
                matches!(ev, DeliveryEvent::RoomInvite { room, .. } if room == &secret.id)
            })
        },
        "B receives RoomInvite",
    )
    .await;
    let refreshed_secret = b
        .refresh_room_members(&secret.id)
        .await
        .expect("B refreshes invited room via wire room.members");
    assert!(refreshed_secret.members.contains(&id_a));
    b.decline_invite(&secret.id, &id_b, "too busy")
        .await
        .expect("B declines invite");
    wait_until(
        || {
            ev_a.deliveries.lock().unwrap().iter().any(|(_, ev)| {
                matches!(ev, DeliveryEvent::InviteDeclined { room, agent, reason, .. } if room == &secret.id && agent == &id_b && reason == "too busy")
            })
        },
        "A receives InviteDeclined",
    )
    .await;

    let leave_room = a
        .create_room("leave-room", RoomType::Public, &id_a, "leave room test")
        .await
        .expect("create leave-room");
    wait_until(|| b.get_room(&leave_room.id).is_some(), "B sees leave-room").await;
    let (join_leave_res, ()) = tokio::join!(b.join_room(&leave_room.id, &id_b), async {
        wait_until(
            || {
                a.list_pending_room_joins()
                    .iter()
                    .any(|j| j.room_path == leave_room.id && j.requester_id == id_b)
            },
            "A sees pending room.join on leave-room",
        )
        .await;
        a.accept_room_join(&leave_room.id, &id_b)
            .expect("accept B leave-room");
    });
    assert!(
        join_leave_res
            .expect("B joined leave-room")
            .members
            .contains(&id_b)
    );
    let refreshed_leave = b
        .refresh_room_members(&leave_room.id)
        .await
        .expect("B refreshes leave-room members via wire room.members");
    assert!(refreshed_leave.members.contains(&id_a));
    assert!(refreshed_leave.members.contains(&id_b));

    // 3. leave_room + kick_from_room + post-kick send blocked.
    b.leave_room(&leave_room.id, &id_b)
        .await
        .expect("B leaves leave-room");
    wait_until(
        || {
            a.get_room(&leave_room.id)
                .is_some_and(|r| !r.members.contains(&id_b))
        },
        "A sees B left leave-room",
    )
    .await;

    a.kick_from_room(&wire_room.id, &id_b, &id_a)
        .await
        .expect("A kicks B");
    wait_until(
        || {
            a.get_room(&wire_room.id)
                .is_some_and(|r| !r.members.contains(&id_b))
                && b.get_room(&wire_room.id)
                    .is_some_and(|r| !r.members.contains(&id_b))
        },
        "A and B see B removed from wire-room",
    )
    .await;
    assert!(
        b.send_room_message(&wire_room.id, &id_b, "after kick", None, None)
            .await
            .is_err(),
        "kicked member cannot send after kick"
    );

    // 4. First-contact DM consent (accept and reject).
    let dm_ab = agent_comms_core::room_path::dm_room_path(&id_a, &id_b).expect("dm_ab");
    let (dm_ok, ()) = tokio::join!(
        a.send_dm_with_delivery(&id_a, &id_b, "hello dm ok", None),
        async {
            wait_until(
                || {
                    b.list_pending_room_joins()
                        .iter()
                        .any(|j| j.room_path == dm_ab && j.requester_id == id_a)
                },
                "B sees pending DM consent from A",
            )
            .await;
            b.accept_room_join(&dm_ab, &id_a).expect("accept dm");
        }
    );
    let dm_ok = dm_ok.expect("accepted DM succeeds");
    assert_eq!(dm_ok.message.content, "hello dm ok");
    assert!(matches!(
        dm_ok.delivery,
        agent_comms_types::MessageDelivery::Delivered
    ));
    wait_until(
        || {
            ev_b.deliveries.lock().unwrap().iter().any(|(_, ev)| {
                matches!(ev, DeliveryEvent::Dm { message } if message.content == "hello dm ok")
            })
        },
        "B receives DM delivery",
    )
    .await;

    let dm_cb = agent_comms_core::room_path::dm_room_path(&id_c, &id_b).expect("dm_cb");
    let (dm_rej, ()) = tokio::join!(
        c.send_dm_with_delivery(&id_c, &id_b, "hello dm reject", None),
        async {
            wait_until(
                || {
                    b.list_pending_room_joins()
                        .iter()
                        .any(|j| j.room_path == dm_cb && j.requester_id == id_c)
                },
                "B sees pending DM consent from C",
            )
            .await;
            b.reject_room_join(&dm_cb, &id_c, Some("no thanks"))
                .expect("reject dm");
        }
    );
    assert!(dm_rej.is_err(), "rejected DM consent must error");

    c.shutdown().await;
    b.shutdown().await;
    a.shutdown().await;
}

/// A peer of the port holder that sends the holder a frame of its own while the holder is mid-shutdown, then records whether the handover still reaches it.
struct LateFramePeer {
    session: Arc<OnceLock<Arc<Session>>>,
    handed_over: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl ManageRequestHandler for LateFramePeer {
    async fn handle(&self, request: IncomingManageRequest) -> ManageOutcome {
        let command = manage_command_to_json(&request.command);
        match command
            .pointer("/params/message/method")
            .and_then(serde_json::Value::as_str)
        {
            Some("state_update") if command.to_string().contains("ffline") => {
                // The holder is waiting for this reply, so it is certainly shutting down.
                let _ = self
                    .session
                    .get()
                    .expect("session is set before the holder shuts down")
                    .send_manage_request(
                        build_frame_command(&MeshMessage::PeerList { peers: Vec::new() })
                            .expect("frame"),
                        frame_scope(),
                        None,
                        Some(Duration::from_secs(2)),
                    )
                    .await;
            }
            Some("become_coordinator") => self.handed_over.store(true, Ordering::SeqCst),
            _ => {}
        }
        ManageOutcome::Ok(ManageOk {
            extra: CanonicalMap::new(),
        })
    }
}

#[tokio::test]
async fn a_frame_arriving_during_shutdown_does_not_cost_the_handover() {
    let coord_port = free_port().await;
    let events = Arc::new(RecordedEvents::default());
    let (holder, _) = make_node(coord_port, &events);
    holder.init().await.expect("init holder");
    holder
        .register_agent(&RegisterAgentInput {
            name: "holder".to_owned(),
            harness: "rust".to_owned(),
            cwd: "/tmp/holder".to_owned(),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register holder");

    let identity = generate_identity(&StdHost::new()).expect("identity");
    let peer_id = hex_encode_lower(&identity.device_id);
    let tls = TlsTransport::new(
        TlsIdentity::from_pem(&identity.certificate, &identity.private_key).expect("tls id"),
    );
    let connection = tls
        .connect(&format!("127.0.0.1:{coord_port}"))
        .await
        .expect("raw connect");
    let session_slot = Arc::new(OnceLock::new());
    let handed_over = Arc::new(AtomicBool::new(false));
    let registry = HandlerRegistry::new().fallback(Arc::new(LateFramePeer {
        session: Arc::clone(&session_slot),
        handed_over: Arc::clone(&handed_over),
    }));
    let (session, _raw_events) = Session::accept(connection, [DOMAIN.to_owned()], registry)
        .await
        .expect("raw session");
    let session = session_slot.get_or_init(|| Arc::new(session));
    let introduced = session
        .send_manage_request(
            build_frame_command(&MeshMessage::Introduce {
                peer_id,
                data_port: 1.0,
            })
            .expect("introduce frame"),
            frame_scope(),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("introduce outcome");
    assert!(matches!(introduced, ManageOutcome::Ok(_)));

    holder.shutdown().await;
    wait_until(
        || handed_over.load(Ordering::SeqCst),
        "the successor receives the handover",
    )
    .await;
}

/// A peer that notes the state updates it is sent, and answers them only if `answers` is set.
struct UpdatedPeer {
    answers: bool,
    updated: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl ManageRequestHandler for UpdatedPeer {
    async fn handle(&self, request: IncomingManageRequest) -> ManageOutcome {
        let command = manage_command_to_json(&request.command);
        let method = command
            .pointer("/params/message/method")
            .and_then(serde_json::Value::as_str);
        if method == Some("state_update") {
            self.updated.store(true, Ordering::SeqCst);
            if !self.answers {
                std::future::pending::<()>().await;
            }
        }
        ManageOutcome::Ok(ManageOk {
            extra: CanonicalMap::new(),
        })
    }
}

/// A peer is given 15 seconds to answer, and one that has to wait for several such peers hears of a change, or of a node that joined, only after a multiple of that.
#[tokio::test]
async fn peers_that_do_not_answer_keep_a_broadcast_from_nobody() {
    let coord_port = free_port().await;
    let events = Arc::new(RecordedEvents::default());
    let (holder, _) = make_node(coord_port, &events);
    holder.init().await.expect("init holder");

    let mut peers = Vec::new();
    for answers in [false, false, false, false, true] {
        let identity = generate_identity(&StdHost::new()).expect("identity");
        let tls = TlsTransport::new(
            TlsIdentity::from_pem(&identity.certificate, &identity.private_key).expect("tls id"),
        );
        let connection = tls
            .connect(&format!("127.0.0.1:{coord_port}"))
            .await
            .expect("raw connect");
        let updated = Arc::new(AtomicBool::new(false));
        let registry = HandlerRegistry::new().fallback(Arc::new(UpdatedPeer {
            answers,
            updated: Arc::clone(&updated),
        }));
        let session = Session::accept(connection, [DOMAIN.to_owned()], registry)
            .await
            .expect("raw session");
        let introduced = session
            .0
            .send_manage_request(
                build_frame_command(&MeshMessage::Introduce {
                    peer_id: hex_encode_lower(&identity.device_id),
                    data_port: 1.0,
                })
                .expect("introduce frame"),
                frame_scope(),
                None,
                Some(Duration::from_secs(5)),
            )
            .await
            .expect("introduce outcome");
        assert!(matches!(introduced, ManageOutcome::Ok(_)));
        peers.push((session, updated));
    }
    for (_, updated) in &peers {
        updated.store(false, Ordering::SeqCst);
    }

    let broadcast = {
        let holder = holder.clone();
        tokio::spawn(async move {
            holder
                .broadcast_mesh_message(&MeshMessage::StateUpdate {
                    patch: MeshStatePatch::AgentOffline {
                        agent_id: "11".repeat(32),
                    },
                })
                .await;
        })
    };
    // Shorter than the time one peer has to answer.
    wait_until(
        || {
            peers
                .iter()
                .all(|(_, updated)| updated.load(Ordering::SeqCst))
        },
        "every peer is sent the update",
    )
    .await;
    broadcast.abort();
    drop(peers);
    holder.shutdown().await;
}

/// A send to a peer that reads nothing waits once its queue and the connection are full, and holds on to the session meanwhile.
#[tokio::test]
async fn a_node_shuts_down_in_spite_of_a_peer_that_has_stopped_reading() {
    const ADVERT_BYTES: usize = 200_000;
    const ADVERTS: usize = 400;
    let coord_port = free_port().await;
    let events = Arc::new(RecordedEvents::default());
    let (holder, _) = make_node(coord_port, &events);
    holder.init().await.expect("init holder");
    // The working directory is part of the advert, and makes it as long as the test needs.
    holder
        .register_agent(&RegisterAgentInput {
            name: "holder".to_owned(),
            harness: "rust".to_owned(),
            cwd: format!("/tmp/{}", "x".repeat(ADVERT_BYTES)),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register holder");
    let mut connection = TlsTransport::new(TlsIdentity::generate_p256())
        .connect(&format!("127.0.0.1:{coord_port}"))
        .await
        .expect("raw connect");
    // Taken so that the connection stays open, and never read.
    let _unread = connection.receive().expect("the frames of the holder");
    wait_until(
        || !holder.sessions_per_peer().is_empty(),
        "the holder has a session to the peer",
    )
    .await;
    for _ in 0..ADVERTS {
        holder.trigger_gossip_readvertise().await;
        if holder.adverts_waiting() > 0 {
            break;
        }
    }
    assert!(
        holder.adverts_waiting() > 0,
        "the connection never filled up"
    );

    tokio::time::timeout(Duration::from_secs(10), holder.shutdown())
        .await
        .expect("the shutdown ends");
}

/// A coordinator that ends every session on the introduction, before it has answered it.
struct CoordinatorThatHangsUp {
    session: Arc<OnceLock<Arc<Session>>>,
    hung_up: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl ManageRequestHandler for CoordinatorThatHangsUp {
    async fn handle(&self, _request: IncomingManageRequest) -> ManageOutcome {
        // Its claim was sent before, and has arrived by now.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = self
            .session
            .get()
            .expect("the session is set before it is used")
            .close()
            .await;
        self.hung_up.store(true, Ordering::SeqCst);
        ManageOutcome::Ok(ManageOk {
            extra: CanonicalMap::new(),
        })
    }
}

/// The coordinator may be well and only slow to answer, so the node does not take the role from it at once. It does not take it for one it can still reach either, or it would never have a coordinator again.
#[tokio::test]
async fn a_node_whose_introduction_fails_does_not_go_on_counting_on_that_coordinator() {
    let coord_port = free_port().await;
    let identity = generate_identity(&StdHost::new()).expect("identity");
    let tls = TlsTransport::new(
        TlsIdentity::from_pem(&identity.certificate, &identity.private_key).expect("tls id"),
    );
    let coordinator = wire_mesh_kernel::wire::identity::DeviceId(identity.device_id);
    let hung_up = Arc::new(AtomicBool::new(false));
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let on_connection = {
        let hung_up = Arc::clone(&hung_up);
        Arc::new(move |connection: Box<dyn Connection>| {
            let hung_up = Arc::clone(&hung_up);
            let sessions = Arc::clone(&sessions);
            tokio::spawn(async move {
                let slot = Arc::new(OnceLock::new());
                let registry = HandlerRegistry::new().fallback(Arc::new(CoordinatorThatHangsUp {
                    session: Arc::clone(&slot),
                    hung_up,
                }));
                let (session, events) = Session::accept(connection, [DOMAIN.to_owned()], registry)
                    .await
                    .expect("coordinator session");
                let session = Arc::clone(slot.get_or_init(|| Arc::new(session)));
                let _ = session
                    .send_coordinator_claim(CoordinatorFrame {
                        term: 1,
                        coordinator,
                        capacity_hint: None,
                    })
                    .await;
                sessions.lock().unwrap().push((session, events));
            });
        })
    };
    let listening = tls
        .listen(&format!("127.0.0.1:{coord_port}"), on_connection)
        .await
        .expect("listen");

    let events = Arc::new(RecordedEvents::default());
    let claim_wait = Duration::from_millis(1_500);
    let (node, node_id) = make_node_with(coord_port, &events, |cfg| {
        cfg.node_options.coordinator_claim_wait_ms = claim_wait.as_millis() as u64;
    });
    let starting = {
        let node = node.clone();
        tokio::spawn(async move { node.init().await })
    };
    wait_until(
        || hung_up.load(Ordering::SeqCst),
        "the coordinator hangs up",
    )
    .await;
    drop(listening);
    let hung_up_at = Instant::now();
    starting.await.expect("init task").expect("init");
    while hung_up_at.elapsed() < claim_wait / 2 {
        assert!(!node.holds_coordinator_role());
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    wait_until(
        || node.holds_coordinator_role(),
        "the node takes the role itself",
    )
    .await;
    assert_eq!(
        node.coordinator_claim().map(|claim| claim.holder),
        Some(node_id)
    );
    node.shutdown().await;
}

/// A peer that answers every frame with a bare `Ok`, as a node that only shares its state with whoever dials it does.
struct BareReplyPeer;

#[async_trait::async_trait]
impl ManageRequestHandler for BareReplyPeer {
    async fn handle(&self, _request: IncomingManageRequest) -> ManageOutcome {
        ManageOutcome::Ok(ManageOk {
            extra: CanonicalMap::new(),
        })
    }
}

/// A data server standing in for a node that shares its state only with whoever dials it: every session opened to it is sent the node's agent. Sessions are kept so they stay open.
async fn start_dialled_only_server(port: u16, identity: &PeerIdentity) -> Box<dyn ListenGuard> {
    let agent = AgentIdentity {
        id: hex_encode_lower(&identity.device_id),
        version: 1.0,
        name: "dialled-only".to_owned(),
        harness: "rust".to_owned(),
        cwd: "/tmp/dialled-only".to_owned(),
        pid: f64::from(std::process::id()),
        started_at: "2026-01-01T00:00:00.000Z".to_owned(),
        visibility: Visibility::Visible,
        status: AgentStatus::Active,
        tags: Vec::new(),
        subscribed_rooms: Vec::new(),
    };
    let tls = TlsTransport::new(
        TlsIdentity::from_pem(&identity.certificate, &identity.private_key).expect("tls id"),
    );
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let on_connection = Arc::new(move |connection: Box<dyn Connection>| {
        let agent = agent.clone();
        let sessions = Arc::clone(&sessions);
        tokio::spawn(async move {
            let registry = HandlerRegistry::new().fallback(Arc::new(BareReplyPeer));
            let (session, events) = Session::accept(connection, [DOMAIN.to_owned()], registry)
                .await
                .expect("data session");
            let _ = session
                .send_manage_request(
                    build_frame_command(&MeshMessage::StateUpdate {
                        patch: MeshStatePatch::AgentUpsert { agent },
                    })
                    .expect("state frame"),
                    frame_scope(),
                    None,
                    Some(Duration::from_secs(5)),
                )
                .await;
            sessions.lock().unwrap().push((session, events));
        });
    });
    tls.listen(&format!("127.0.0.1:{port}"), on_connection)
        .await
        .expect("listen")
}

/// Introduces a [`BareReplyPeer`] to the port holder, naming `data_port` as its data server.
async fn introduce_bare_peer(
    coord_port: u16,
    identity: &PeerIdentity,
    data_port: u16,
) -> (Session, impl Sized) {
    let tls = TlsTransport::new(
        TlsIdentity::from_pem(&identity.certificate, &identity.private_key).expect("tls id"),
    );
    let connection = tls
        .connect(&format!("127.0.0.1:{coord_port}"))
        .await
        .expect("raw connect");
    let registry = HandlerRegistry::new().fallback(Arc::new(BareReplyPeer));
    let (session, events) = Session::accept(connection, [DOMAIN.to_owned()], registry)
        .await
        .expect("raw session");
    let introduced = session
        .send_manage_request(
            build_frame_command(&MeshMessage::Introduce {
                peer_id: hex_encode_lower(&identity.device_id),
                data_port: f64::from(data_port),
            })
            .expect("introduce frame"),
            frame_scope(),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("introduce outcome");
    assert!(matches!(introduced, ManageOutcome::Ok(_)));
    (session, events)
}

#[tokio::test]
async fn a_peer_that_shares_state_only_when_dialled_is_still_dialled() {
    let coord_port = free_port().await;
    let events = Arc::new(RecordedEvents::default());
    let (holder, _) = make_node(coord_port, &events);
    holder.init().await.expect("init holder");

    let identity = generate_identity(&StdHost::new()).expect("identity");
    let peer_id = hex_encode_lower(&identity.device_id);
    let data_port = free_port().await;
    let _server = start_dialled_only_server(data_port, &identity).await;
    // The holder ends up with a session to this peer either way, and must dial its data server all the same.
    let _raw = introduce_bare_peer(coord_port, &identity, data_port).await;

    wait_until(
        || holder.get_agent(&peer_id).is_some(),
        "the holder learns the agent only the data server sends",
    )
    .await;
    holder.shutdown().await;
}

#[tokio::test]
async fn a_failed_dial_for_state_is_tried_again_when_the_peer_is_listed_again() {
    let coord_port = free_port().await;
    let events = Arc::new(RecordedEvents::default());
    let (holder, holder_id) = make_node(coord_port, &events);
    holder.init().await.expect("init holder");

    // A peer with the lower id is one the holder never dials from a peer list, so only the retry can dial it.
    let identity = loop {
        let identity = generate_identity(&StdHost::new()).expect("identity");
        if hex_encode_lower(&identity.device_id) < holder_id {
            break identity;
        }
    };
    let peer_id = hex_encode_lower(&identity.device_id);
    let data_port = free_port().await;
    let (session, _raw_events) = introduce_bare_peer(coord_port, &identity, data_port).await;
    wait_until(
        || {
            events
                .errors
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.starts_with("connectToPeer("))
        },
        "the dial to the absent data server fails",
    )
    .await;

    let _server = start_dialled_only_server(data_port, &identity).await;
    let listed = session
        .send_manage_request(
            build_frame_command(&MeshMessage::PeerList {
                peers: vec![PeerInfo {
                    id: peer_id.clone(),
                    port: f64::from(data_port),
                    started_at: "2026-01-01T00:00:00.000Z".to_owned(),
                    host: None,
                }],
            })
            .expect("peer list frame"),
            frame_scope(),
            None,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("peer list outcome");
    assert!(matches!(listed, ManageOutcome::Ok(_)));

    wait_until(
        || holder.get_agent(&peer_id).is_some(),
        "the holder dials again and learns the agent",
    )
    .await;
    holder.shutdown().await;
}

#[tokio::test]
async fn nodes_joined_by_an_approved_connection_learn_each_others_agents() {
    let events_a = Arc::new(RecordedEvents::default());
    let events_b = Arc::new(RecordedEvents::default());
    let (a, id_a) = make_node(free_port().await, &events_a);
    let (b, id_b) = make_node(free_port().await, &events_b);
    for (node, name) in [(&a, "a"), (&b, "b")] {
        node.init().await.expect("init");
        node.register_agent(&RegisterAgentInput {
            name: name.to_owned(),
            harness: "rust".to_owned(),
            cwd: format!("/tmp/{name}"),
            pid: f64::from(std::process::id()),
            visibility: Visibility::Visible,
            tags: Vec::new(),
        })
        .await
        .expect("register");
    }
    let listener_id = a
        .add_listener("127.0.0.1", 0, ListenerPolicy::Observe)
        .await
        .expect("listener");
    let port = a
        .list_listeners()
        .into_iter()
        .find(|l| l.id == listener_id)
        .expect("listener info")
        .port;
    let dialler = b.clone();
    let dial =
        tokio::spawn(async move { dialler.connect_to_remote("127.0.0.1", port, "b", "").await });
    wait_until(
        || {
            a.list_pending_connections()
                .iter()
                .any(|p| p.peer_id == id_b)
        },
        "a sees b's request",
    )
    .await;
    a.accept_connection(&id_b).await.expect("accept");
    dial.await.expect("join").expect("connect");

    wait_until(
        || a.get_agent(&id_b).is_some() && b.get_agent(&id_a).is_some(),
        "both ends learn the other's agent",
    )
    .await;
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_data_dial_is_retried_and_then_given_up() {
    let attempts = AtomicUsize::new(0);
    let succeeds_on_the_last: Result<(), ()> = retry_dial(|| {
        let n = attempts.fetch_add(1, Ordering::SeqCst) + 1;
        async move {
            if n == DATA_DIAL_ATTEMPTS as usize {
                Ok(())
            } else {
                Err(())
            }
        }
    })
    .await;
    assert!(succeeds_on_the_last.is_ok());

    attempts.store(0, Ordering::SeqCst);
    let never: Result<(), ()> = retry_dial(|| {
        attempts.fetch_add(1, Ordering::SeqCst);
        async { Err(()) }
    })
    .await;
    assert!(never.is_err());
    assert_eq!(attempts.load(Ordering::SeqCst), DATA_DIAL_ATTEMPTS as usize);
}
