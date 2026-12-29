use std::collections::BTreeMap;

use agent_comms_types::{
    AgentIdentity, AgentStatus, CODE_NOT_SUPPORTED, DeliveryEvent, MeshMessage, MeshStatePatch,
    OrderedMap, PeerInfo, Room, RoomType, Visibility, errors::CODE_INVALID_POLICY,
    format_iso_timestamp_ms,
};
use serde_json::{Map, Value, json};
use wire_mesh_kernel::wire::transport::CoordinatorFrame;

use super::*;
use crate::agent_registry::RegisterAgentInput;
use crate::connection_code::GenerateConnectionCodeOptions;
use crate::gateway_trust::{GroupKind, Voucher};
use crate::host::MemoryHost;
use crate::identity_store::IdentitySlot;
use crate::mesh_node::events::GossipDirectoryEntry;
use crate::room_router::FRAME_VERB;

fn hex_id(fill: char) -> String {
    fill.to_string().repeat(64)
}

fn host_with_now(now_ms: u64) -> MemoryHost {
    let host = MemoryHost::new("/home/tester", "test-host", 1001);
    host.set_now_ms(now_ms);
    host
}

fn slot(dir: &str) -> IdentitySlot {
    IdentitySlot {
        harness: "pi".to_owned(),
        cwd: "/repo".to_owned(),
        dir: Some(dir.to_owned()),
        data_dir: None,
        agent_session_id: None,
        stream_id: None,
    }
}

fn sample_room(id: &str, owner: &str, name: &str, room_type: RoomType) -> Room {
    Room {
        id: id.to_owned(),
        version: 1.0,
        name: name.to_owned(),
        r#type: room_type,
        owner: owner.to_owned(),
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        description: "desc".to_owned(),
        members: vec![owner.to_owned()],
        invited: Vec::new(),
        member_joins: OrderedMap::from(vec![(owner.to_owned(), 1.0)]),
        member_leaves: OrderedMap::default(),
        invited_joins: OrderedMap::default(),
        invited_leaves: OrderedMap::default(),
    }
}

fn register_visible_agent(
    node: &mut MeshNode,
    host: &dyn Host,
    name: &str,
    pid: f64,
) -> AgentIdentity {
    let (agent, _) = node
        .register_agent(
            host,
            &RegisterAgentInput {
                name: name.to_owned(),
                harness: "pi".to_owned(),
                cwd: "/repo".to_owned(),
                pid,
                visibility: Visibility::Visible,
                tags: vec!["tag-1".to_owned()],
            },
        )
        .expect("register agent");
    agent
}

#[test]
fn constructor_draws_random_32_byte_peer_id_and_loads_persisted_host_stores() {
    let host_a = host_with_now(1_700_000_000_000);
    let host_b = host_with_now(1_700_000_000_000);
    let mut advance = [0u8; 4];
    host_b.fill_random(&mut advance).expect("advance rng");

    let node_a = MeshNode::new(&host_a, MeshNodeOptions::default()).expect("node_a");
    let node_b = MeshNode::new(&host_b, MeshNodeOptions::default()).expect("node_b");
    assert_eq!(node_a.peer_id.len(), 64);
    assert_eq!(node_b.peer_id.len(), 64);
    assert!(
        node_b
            .peer_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_ne!(node_a.peer_id, node_b.peer_id);
    assert_eq!(
        node_a.started_at,
        format_iso_timestamp_ms(1_700_000_000_000)
    );

    // Persisted gateway trust, petnames, and connection codes load through host when slot is given.
    let s = slot("/home/tester/.agent-comms-test");
    let mut node_persisted = MeshNode::new(
        &host_a,
        MeshNodeOptions {
            slot: Some(s.clone()),
            ..MeshNodeOptions::default()
        },
    )
    .expect("node_persisted");
    let trusted_hex = hex_id('b');
    node_persisted
        .add_trusted_gateway(&host_a, &trusted_hex)
        .expect("add trust");
    node_persisted
        .set_petname(&host_a, &trusted_hex, "alpha")
        .expect("set petname");
    let code = node_persisted
        .generate_connection_code(
            &host_a,
            None,
            &GenerateConnectionCodeOptions {
                ttl_ms: Some(60_000),
                now_ms: None,
                private_key_armored: None,
                passphrase: None,
            },
        )
        .expect("code");

    let mut reloaded = MeshNode::new(
        &host_a,
        MeshNodeOptions {
            slot: Some(s),
            ..MeshNodeOptions::default()
        },
    )
    .expect("reloaded");
    assert_eq!(
        reloaded.list_trusted_gateways(&host_a).expect("trust list"),
        vec![trusted_hex.clone()]
    );
    assert_eq!(
        reloaded.list_petnames(&host_a).expect("petnames"),
        vec![(trusted_hex.clone(), "alpha".to_owned())]
    );
    assert!(reloaded.connection_codes.has_issued(&code.code));
}

#[test]
fn guards_connected_policies_and_query_errors() {
    let host = host_with_now(1_700_000_000_000);
    let mut node = MeshNode::new(&host, MeshNodeOptions::default()).expect("node");
    assert_eq!(
        node.require_transport().unwrap_err(),
        REQUIRE_TRANSPORT_ERROR
    );
    assert_eq!(node.require_identity().unwrap_err(), REQUIRE_IDENTITY_ERROR);
    assert!(!node.connected());

    node.sync_transport_status(true, false, None, 4000);
    assert!(node.connected());
    node.sync_transport_status(false, true, Some(hex_id('1')), 4000);
    assert!(node.connected());
    node.sync_transport_status(false, false, None, 4000);
    assert!(!node.connected());

    for valid in ["full", "observe", "rooms-only", "gateway"] {
        assert_eq!(parse_listener_policy(valid).expect("valid").as_str(), valid);
    }
    let bad = parse_listener_policy("bogus").unwrap_err();
    assert_eq!(bad.code, CODE_INVALID_POLICY);
    assert_eq!(bad.message, "Invalid policy \"bogus\"");

    let graph_err = require_mesh_graph_error();
    assert_eq!(graph_err.code, CODE_NOT_SUPPORTED);
    let trace_err = require_mesh_trace_error();
    assert_eq!(trace_err.code, CODE_NOT_SUPPORTED);
}

#[test]
fn init_connect_vs_bind_eaddrinuse_claim_wait_and_idempotency() {
    let host = host_with_now(1_700_000_000_000);
    let mut node = MeshNode::new(
        &host,
        MeshNodeOptions {
            hub_url: Some("wss://hub.example.test/".to_owned()),
            first_contact_port: Some(19877),
            coordinator_claim_wait_ms: 500,
            ..MeshNodeOptions::default()
        },
    )
    .expect("node");
    node.set_peer_id(hex_id('2'));
    node.set_transport_attached(true);

    let init_fx = node.init().expect("init");
    assert_eq!(
        init_fx,
        vec![
            MeshEffect::StartDataServer,
            MeshEffect::JoinHub {
                url: "wss://hub.example.test/".to_owned()
            }
        ]
    );
    // Second init is idempotent.
    assert!(node.init().expect("second init").is_empty());

    let started_fx = node.on_data_server_started(4123);
    assert_eq!(
        started_fx,
        vec![MeshEffect::ConnectToCoordinator {
            host: "127.0.0.1".to_owned(),
            port: DEFAULT_COORDINATOR_PORT,
            peer_id: hex_id('2'),
            data_port: 4123,
        }]
    );

    // Simulate connect refused -> BecomeCoordinator -> EADDRINUSE -> ReportError + claimAfterWait.
    let connect_fail = node.on_connect_to_coordinator_result(false);
    assert_eq!(
        connect_fail,
        vec![MeshEffect::BecomeCoordinator {
            port: DEFAULT_COORDINATOR_PORT
        }]
    );

    let eaddr = node
        .on_become_coordinator_result(Err((
            Some("EADDRINUSE"),
            "listen EADDRINUSE: address already in use",
        )))
        .expect("EADDRINUSE carries on");
    assert!(eaddr.iter().any(|fx| matches!(
        fx,
        MeshEffect::ReportError(msg)
            if msg.contains("could not join or create a mesh")
                && msg.contains("port 19876 is already in use")
    )));
    assert!(eaddr.iter().any(|fx| matches!(
        fx,
        MeshEffect::ScheduleClaimWaitTimer {
            generation: 1,
            wait_ms: 500
        }
    )));
    assert!(eaddr.contains(&MeshEffect::UnrefListeners));
    assert!(eaddr.contains(&MeshEffect::StartFirstContact { port: 19877 }));

    // Until it belongs to a coordinator it dials the port again, and a port still in use changes nothing.
    assert_eq!(node.rejoin_coordinator(false), started_fx);
    assert!(
        node.on_become_coordinator_result(Err((
            Some("EADDRINUSE"),
            "listen EADDRINUSE: address already in use",
        )))
        .expect("still in use")
        .is_empty()
    );

    // When claim wait fires alone, node claims coordinator role.
    let claim_fx = node.on_claim_wait_timer(1);
    assert!(node.holds_coordinator_role());
    assert!(
        claim_fx
            .iter()
            .any(|fx| matches!(fx, MeshEffect::BroadcastCoordinatorClaim(_)))
    );
    assert!(claim_fx.contains(&MeshEffect::CoordinatorRoleChanged(true)));

    // Holding the role is not being in a mesh, so it keeps dialling until it has a session or the port.
    assert_eq!(node.rejoin_coordinator(false), started_fx);
    assert!(node.on_connect_to_coordinator_result(true).is_empty());
    assert!(node.rejoin_coordinator(true).is_empty());
    assert_eq!(node.rejoin_coordinator(false), started_fx);
    assert!(
        node.on_become_coordinator_result(Ok(()))
            .expect("bind")
            .is_empty()
    );
    assert!(node.rejoin_coordinator(false).is_empty());

    // Non-EADDRINUSE error rethrows.
    let mut node2 = MeshNode::new(&host, MeshNodeOptions::default()).expect("node2");
    let err = node2
        .on_become_coordinator_result(Err((Some("EPERM"), "EPERM: permission denied")))
        .unwrap_err();
    assert!(err.contains("EPERM"));
}

#[test]
fn a_successor_that_cannot_bind_the_port_yet_tries_again() {
    let host = host_with_now(1_700_000_000_000);
    let mut node = MeshNode::new(&host, MeshNodeOptions::default()).expect("node");
    node.set_peer_id(hex_id('2'));
    node.set_transport_attached(true);
    node.init().expect("init");
    let dial = node.on_data_server_started(4123);
    node.on_connect_to_coordinator_result(true);

    let bind = vec![MeshEffect::BecomeCoordinator {
        port: DEFAULT_COORDINATOR_PORT,
    }];
    let handed_over = node.handle_transport_event(
        &host,
        TransportEvent::BecomeCoordinator {
            peer_list: Vec::new(),
        },
    );
    assert_eq!(handed_over, bind);
    node.on_become_coordinator_result(Err((
        Some("EADDRINUSE"),
        "listen EADDRINUSE: address already in use",
    )))
    .expect("the port is not released yet");

    assert_eq!(node.rejoin_coordinator(false), dial);
    assert_eq!(node.on_connect_to_coordinator_result(false), bind);
}

#[test]
fn shutdown_keeps_exact_order_and_answers_pending_connections_shutting_down() {
    let host = host_with_now(1_700_000_000_000);
    let mut node = MeshNode::new(
        &host,
        MeshNodeOptions {
            first_contact_port: Some(19877),
            ..MeshNodeOptions::default()
        },
    )
    .expect("node");
    node.set_peer_id(hex_id('a'));
    node.set_transport_attached(true);
    node.init().expect("init");
    let _ = node.on_data_server_started(4000);

    // Directly bind port without first contact wait by constructing an immediate-claim node:
    let mut coord = MeshNode::new(&host, MeshNodeOptions::default()).expect("coord");
    coord.set_peer_id(hex_id('1'));
    coord.set_transport_attached(true);
    coord.init().expect("coord init");
    let _ = coord.on_data_server_started(5000);
    let _ = coord.on_become_coordinator_result(Ok(())).expect("bind");
    assert!(coord.holds_coordinator_role());

    // Register self agent + add an older peer for handover + queue a markRead timer + hold a connect_request.
    register_visible_agent(&mut coord, &host, "coordinator", 111.0);
    coord.set_has_on_delivery(true);
    let _ = coord.deliver(
        &host,
        &hex_id('1'),
        DeliveryEvent::Dm {
            message: agent_comms_types::DmMessage {
                id: "aa".repeat(16),
                from: hex_id('2'),
                to: hex_id('1'),
                content: "hi".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                read_by: vec![hex_id('2')],
                streaming_behavior: None,
            },
        },
    );
    coord.peer_info.set(
        hex_id('3'),
        PeerInfo {
            id: hex_id('3'),
            port: 5001.0,
            started_at: "2025-12-31T00:00:00.000Z".to_owned(),
            host: None,
        },
    );
    coord.note_unapproved_session("pending-peer");
    let _ = coord.handle_quarantined_frame(
        &host,
        "pending-peer",
        77,
        &json!({
            "verb": FRAME_VERB,
            "params": {
                "message": {
                    "method": "connect_request",
                    "peerId": "pending-peer",
                    "dataPort": 6000,
                    "name": "stranger",
                    "fingerprint": "fp"
                }
            }
        }),
        false,
    );

    let fx = coord.shutdown();
    assert!(!coord.holds_coordinator_role());
    assert!(coord.is_shut_down());

    // Verify critical shutdown order invariants from #513:
    let pos = |pred: fn(&MeshEffect) -> bool| fx.iter().position(pred).expect("missing effect");
    let stop_membership = pos(|e| matches!(e, MeshEffect::StopMembershipProofs));
    let cancel_timers = pos(|e| matches!(e, MeshEffect::CancelMarkReadTimers(_)));
    let farewell = pos(|e| {
        matches!(
            e,
            MeshEffect::BroadcastMeshMessage {
                message: MeshMessage::StateUpdate {
                    patch: MeshStatePatch::AgentOffline { .. }
                },
                await_after_transport_shutdown: true,
            }
        )
    });
    let role_lost = pos(|e| matches!(e, MeshEffect::CoordinatorRoleChanged(false)));
    let stale_stop = pos(|e| matches!(e, MeshEffect::StopStaleAgentProbe));
    let handover = pos(|e| {
        matches!(
            e,
            MeshEffect::SendMeshMessage {
                message: MeshMessage::BecomeCoordinator { .. },
                ..
            }
        )
    });
    let begin_close = pos(|e| matches!(e, MeshEffect::BeginCloseListeners));
    let reject_pending = pos(|e| {
        matches!(
            e,
            MeshEffect::RejectPendingConnection { code, .. } if code == "shutting_down"
        )
    });
    let close_sessions = pos(|e| matches!(e, MeshEffect::CloseAllSessions));
    let await_close = pos(|e| matches!(e, MeshEffect::AwaitCloseListeners));

    assert!(stop_membership < cancel_timers);
    assert!(cancel_timers < farewell);
    assert!(farewell < stale_stop);
    assert!(stale_stop < role_lost);
    assert!(farewell < handover);
    assert!(handover < begin_close);
    assert!(begin_close < reject_pending);
    assert!(reject_pending < close_sessions);
    assert!(close_sessions < await_close);
    assert_eq!(await_close, fx.len() - 1);

    // Shutdown is idempotent.
    assert!(coord.shutdown().is_empty());
}

#[test]
fn wants_hub_session_self_advert_and_hosted_rooms_gates() {
    let host = host_with_now(1_700_000_000_000);
    let mut node = MeshNode::new(&host, MeshNodeOptions::default()).expect("node");
    node.set_peer_id(hex_id('1'));

    // Before registration or with no trust: never wants hub session, no self advert.
    assert!(!node.wants_hub_session(&host));
    assert!(node.self_agent_advert().is_none());

    node.add_trusted_gateway(&host, &hex_id('9'))
        .expect("trust");
    assert!(!node.wants_hub_session(&host));

    // Ghost agent still does NOT want hub session or advert.
    let _ = node
        .register_agent(
            &host,
            &RegisterAgentInput {
                name: "ghost-agent".to_owned(),
                harness: "pi".to_owned(),
                cwd: "/repo".to_owned(),
                pid: 1.0,
                visibility: Visibility::Ghost,
                tags: Vec::new(),
            },
        )
        .expect("ghost");
    assert!(!node.wants_hub_session(&host));
    assert!(node.self_agent_advert().is_none());

    // Hidden agent DOES want hub session, yet still suppresses self_agent_advert.
    let _ = node
        .update_agent(
            &host,
            &hex_id('1'),
            &crate::agent_registry::AgentUpdatePatch {
                visibility: Some(Visibility::Hidden),
                ..Default::default()
            },
        )
        .expect("hidden");
    assert!(node.wants_hub_session(&host));
    assert!(node.self_agent_advert().is_none());

    // Visible agent wants hub session AND emits self_agent_advert (with group proof fields).
    let _ = node
        .update_agent(
            &host,
            &hex_id('1'),
            &crate::agent_registry::AgentUpdatePatch {
                visibility: Some(Visibility::Visible),
                ..Default::default()
            },
        )
        .expect("visible");
    node.group_proofs
        .principal
        .finish_refresh_ok("p-proof".to_owned());
    let advert = node.self_agent_advert().expect("visible advert");
    assert_eq!(advert.name, "ghost-agent");
    assert_eq!(advert.group_fields.membership.as_deref(), Some("p-proof"));

    // Untrusting flips wants_hub_session back to false.
    node.remove_trusted_gateway(&host, &hex_id('9'))
        .expect("untrust");
    assert!(!node.wants_hub_session(&host));

    // hosted_rooms includes own public/private rooms only, excluding secret and foreign rooms.
    node.delivery.rooms.set(
        "a/pub".to_owned(),
        sample_room("a/pub", &hex_id('1'), "pub", RoomType::Public),
    );
    node.delivery.rooms.set(
        "a/priv".to_owned(),
        sample_room("a/priv", &hex_id('1'), "priv", RoomType::Private),
    );
    node.delivery.rooms.set(
        "a/_sec".to_owned(),
        sample_room("a/_sec", &hex_id('1'), "sec", RoomType::Secret),
    );
    node.delivery.rooms.set(
        "b/ext".to_owned(),
        sample_room("b/ext", &hex_id('2'), "ext", RoomType::Public),
    );
    let hosted = node.hosted_rooms();
    assert_eq!(hosted.len(), 2);
    assert_eq!(hosted[0].path, "a/pub");
    assert_eq!(hosted[1].path, "a/priv");
}

#[test]
fn quarantine_gate_promotes_holds_accepts_rejects_expires_and_closes_violations() {
    let host = host_with_now(1_700_000_000_000);
    let mut node = MeshNode::new(&host, MeshNodeOptions::default()).expect("node");
    node.set_peer_id(hex_id('1'));

    // Arbitrary message before approval -> RefuseNotApprovedAndClose.
    node.note_unapproved_session("hostile");
    let (dec, fx) = node.handle_quarantined_frame(
        &host,
        "hostile",
        10,
        &json!({
            "verb": FRAME_VERB,
            "params": { "message": { "method": "state_update", "patch": { "type": "room_delete", "roomId": "x" } } }
        }),
        true,
    );
    assert_eq!(dec, QuarantineDecision::RefuseNotApprovedAndClose);
    assert!(fx.iter().any(|e| matches!(
        e,
        MeshEffect::RespondManageRequest { request_id: 10, outcome }
            if outcome.result == "error" && outcome.code.as_deref() == Some("not_approved")
    )));
    assert!(fx.contains(&MeshEffect::CloseSession {
        connection_id: "hostile".to_owned()
    }));

    // Unknown command before approval -> RespondOkAndContinue.
    node.note_unapproved_session("unknown-ok");
    let (ok_dec, ok_fx) = node.handle_quarantined_frame(
        &host,
        "unknown-ok",
        11,
        &json!({ "verb": "other:verb", "params": { "raw": 123 } }),
        true,
    );
    assert_eq!(ok_dec, QuarantineDecision::RespondOkAndContinue);
    assert_eq!(
        ok_fx,
        vec![MeshEffect::RespondManageRequest {
            request_id: 11,
            outcome: ManageResponseOutcome {
                result: "ok".to_owned(),
                code: None,
                message: None
            }
        }]
    );

    // introduce promotes and enrolls machine-local session, then sends peer_list & broadcasts peer_joined.
    node.note_unapproved_session(hex_id('2'));
    let (intro_dec, intro_fx) = node.handle_quarantined_frame(
        &host,
        &hex_id('2'),
        12,
        &json!({
            "verb": FRAME_VERB,
            "params": { "message": { "method": "introduce", "peerId": hex_id('2'), "dataPort": 4567 } }
        }),
        true,
    );
    assert_eq!(
        intro_dec,
        QuarantineDecision::PromoteAndIntroduce { data_port: 4567.0 }
    );
    assert!(intro_fx.contains(&MeshEffect::PromoteSession {
        connection_id: hex_id('2'),
        machine_local: true,
    }));

    // On a session that is not machine-local the same introduce promotes nothing.
    node.note_unapproved_session(hex_id('4'));
    let (remote_dec, remote_fx) = node.handle_quarantined_frame(
        &host,
        &hex_id('4'),
        14,
        &json!({
            "verb": FRAME_VERB,
            "params": { "message": { "method": "introduce", "peerId": hex_id('4'), "dataPort": 4567 } }
        }),
        false,
    );
    assert_eq!(remote_dec, QuarantineDecision::RefuseNotApprovedAndClose);
    assert!(
        !remote_fx
            .iter()
            .any(|e| matches!(e, MeshEffect::PromoteSession { .. }))
    );

    // connect_request holds open -> expire -> no longer pending.
    node.note_unapproved_session(hex_id('3'));
    let (hold_dec, _) = node.handle_quarantined_frame(
        &host,
        &hex_id('3'),
        13,
        &json!({
            "verb": FRAME_VERB,
            "params": { "message": { "method": "connect_request", "peerId": hex_id('3'), "dataPort": 5678, "name": "remote", "fingerprint": "fp" } }
        }),
        false,
    );
    assert!(matches!(
        hold_dec,
        QuarantineDecision::HoldForApproval { .. }
    ));
    assert_eq!(node.list_pending_connections().len(), 1);
    let exp_fx = node.expire_pending_connection(&hex_id('3'));
    assert!(exp_fx.iter().any(|e| matches!(
        e,
        MeshEffect::RejectPendingConnection { code, .. } if code == "timeout"
    )));
    assert!(node.list_pending_connections().is_empty());
}

#[test]
fn multi_node_exchange_rooms_messages_dms_and_offline_delivery_replay() {
    let host_a = host_with_now(1_700_000_000_000);
    let host_b = host_with_now(1_700_000_000_500);
    let mut node_a = MeshNode::new(&host_a, MeshNodeOptions::default()).expect("node_a");
    let mut node_b = MeshNode::new(&host_b, MeshNodeOptions::default()).expect("node_b");
    let id_a = hex_id('1');
    let id_b = hex_id('2');
    node_a.set_peer_id(id_a.clone());
    node_b.set_peer_id(id_b.clone());
    node_a.set_transport_attached(true);
    node_b.set_transport_attached(true);
    node_a.set_identity_attached(true, None, None);
    node_b.set_identity_attached(true, None, None);
    node_a.set_has_on_delivery(true);
    node_b.set_has_on_delivery(true);

    let agent_a = register_visible_agent(&mut node_a, &host_a, "alpha", 101.0);
    let _agent_b = register_visible_agent(&mut node_b, &host_b, "beta", 102.0);
    assert_eq!(agent_a.id, id_a);

    // Exchange state_sync between node_a and node_b on connect:
    let sync_from_a = node_a.handle_transport_event(
        &host_a,
        TransportEvent::PeerConnected {
            connection_id: id_b.clone(),
            info: node_b.self_peer_info(4002),
        },
    );
    for fx in sync_from_a {
        if let MeshEffect::SendMeshMessage { message, .. } = fx {
            let msg_val = serde_json::to_value(message).expect("json");
            let _ = node_b.handle_transport_event(
                &host_b,
                TransportEvent::Message {
                    connection_id: id_a.clone(),
                    message: msg_val,
                },
            );
        }
    }
    assert!(node_b.get_agent(&host_b, &id_a).is_some());

    let sync_from_b = node_b.handle_transport_event(
        &host_b,
        TransportEvent::PeerConnected {
            connection_id: id_a.clone(),
            info: node_a.self_peer_info(4001),
        },
    );
    for fx in sync_from_b {
        if let MeshEffect::SendMeshMessage { message, .. } = fx {
            let msg_val = serde_json::to_value(message).expect("json");
            let _ = node_a.handle_transport_event(
                &host_a,
                TransportEvent::Message {
                    connection_id: id_b.clone(),
                    message: msg_val,
                },
            );
        }
    }
    assert!(node_a.get_agent(&host_a, &id_b).is_some());

    // Node A creates a room and propagates room_upsert to Node B:
    let (room, create_fx) = node_a
        .create_room(&host_a, "dev", RoomType::Public, &id_a, "dev chat")
        .expect("create room");
    for fx in create_fx {
        if let MeshEffect::BroadcastMeshMessage { message, .. } = fx {
            let _ = node_b.handle_transport_event(
                &host_b,
                TransportEvent::Message {
                    connection_id: id_a.clone(),
                    message: serde_json::to_value(message).expect("json"),
                },
            );
        }
    }
    assert!(node_b.get_room(&room.id).is_some());

    // Node A joins local agent B or Node B joins locally + broadcasts:
    let (_joined_room, join_fx) = node_a
        .join_room_local(&host_a, &room.id, &id_b, false)
        .expect("join room");
    let mut forwarded = Vec::new();
    for fx in join_fx {
        if let MeshEffect::BroadcastMeshMessage { message, .. } = fx {
            forwarded.extend(node_b.handle_transport_event(
                &host_b,
                TransportEvent::Message {
                    connection_id: id_a.clone(),
                    message: serde_json::to_value(message).expect("json"),
                },
            ));
        }
    }
    let _ = forwarded;

    // Seed an active room token for node_a via MemoryHost or verify send_room_message recipient list:
    // Use local delivery + mark-read timer fire + DM queued while offline replayed on reconnect:
    let (dm, _route, dm_fx) = node_a
        .send_dm(&host_a, &id_a, &id_b, "hello beta while offline", None)
        .expect("send dm");
    let mut patch_fx = dm_fx;
    // Queue delivery explicitly for B as transport would for offline recipient:
    patch_fx.extend(node_a.deliver(
        &host_a,
        &id_b,
        DeliveryEvent::Dm {
            message: dm.clone(),
        },
    ));

    // Reconnect B via fresh state_sync from A -> replays missed DM to B and fires markRead timer!
    let reconnect_fx = node_a.handle_transport_event(
        &host_a,
        TransportEvent::PeerConnected {
            connection_id: id_b.clone(),
            info: node_b.self_peer_info(4002),
        },
    );
    let mut b_replay_effects = Vec::new();
    for fx in reconnect_fx {
        if let MeshEffect::SendMeshMessage { message, .. } = fx {
            b_replay_effects.extend(node_b.handle_transport_event(
                &host_b,
                TransportEvent::Message {
                    connection_id: id_a.clone(),
                    message: serde_json::to_value(message).expect("json"),
                },
            ));
        }
    }
    assert!(b_replay_effects.iter().any(|fx| matches!(
        fx,
        MeshEffect::DeliverLocally { agent_id, event: DeliveryEvent::Dm { message } }
            if agent_id == &id_b && message.id == dm.id
    )));
    let timer_id = b_replay_effects
        .iter()
        .find_map(|fx| match fx {
            MeshEffect::ScheduleMarkReadTimer { timer_id, .. } => Some(*timer_id),
            _ => None,
        })
        .expect("markRead timer scheduled on B");
    let _ = node_b.on_mark_read_timer_fired(&host_b, timer_id);
    // Draining queue on B returns only the non-replayed RoomMembers event (the replayed Dm was popped):
    let (drained, _) = node_b.drain_delivery(&host_b, &id_b);
    assert_eq!(drained.len(), 1);
    assert!(matches!(&drained[0], DeliveryEvent::RoomMembers { room: r, .. } if r == &room.id));
    let _ = patch_fx;
}

#[test]
fn multi_node_exchange_coordination_failover_stale_probe_and_gossip_admission() {
    let host_1 = host_with_now(1_700_000_000_000);
    let host_2 = host_with_now(1_700_000_000_000);
    host_1.set_process(2002, None);

    let mut nodes: BTreeMap<String, MeshNode> = BTreeMap::new();
    let id1 = hex_id('1');
    let id2 = hex_id('2');
    let id3 = hex_id('3');

    for (id, host) in [(&id1, &host_1), (&id2, &host_2), (&id3, &host_2)] {
        let mut n = MeshNode::new(host, MeshNodeOptions::default()).expect("node");
        n.set_peer_id(id.clone());
        n.set_transport_attached(true);
        nodes.insert(id.clone(), n);
    }

    // Node 1 binds port -> holds coordinator role + starts stale-agent checker:
    let _ = nodes.get_mut(&id1).unwrap().init().expect("init");
    let _ = nodes.get_mut(&id1).unwrap().on_data_server_started(4001);
    let fx1 = nodes
        .get_mut(&id1)
        .unwrap()
        .on_become_coordinator_result(Ok(()))
        .expect("bind");
    assert!(nodes[&id1].holds_coordinator_role());
    assert!(fx1.contains(&MeshEffect::StartStaleAgentProbe {
        interval_ms: crate::stale_agent_checker::PROBE_INTERVAL_MS
    }));

    // Enrol all sessions bilaterally & deliver initial coordinator claim from node 1 -> node 2 & 3:
    let ids = vec![id1.clone(), id2.clone(), id3.clone()];
    let mut claim_queue: Vec<(String, String, CoordinatorFrame)> = Vec::new();
    for from in &ids {
        for to in &ids {
            if from == to {
                continue;
            }
            let fx = nodes.get_mut(from).unwrap().handle_transport_event(
                &host_1,
                TransportEvent::ElectionSessionEnrolled {
                    connection_id: to.clone(),
                },
            );
            for effect in fx {
                if let MeshEffect::SendCoordinatorClaim { peer_id, frame } = effect {
                    claim_queue.push((from.clone(), peer_id, frame));
                }
            }
        }
    }
    while let Some((from, to, frame)) = claim_queue.pop() {
        let fx = nodes.get_mut(&to).unwrap().handle_transport_event(
            &host_1,
            TransportEvent::CoordinatorClaim {
                connection_id: from.clone(),
                frame,
            },
        );
        for effect in fx {
            match effect {
                MeshEffect::SendCoordinatorClaim { peer_id, frame } => {
                    claim_queue.push((to.clone(), peer_id, frame));
                }
                MeshEffect::BroadcastCoordinatorClaim(frame) => {
                    for peer in &ids {
                        if peer != &to {
                            claim_queue.push((to.clone(), peer.clone(), frame.clone()));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    assert!(nodes[&id1].holds_coordinator_role());
    assert!(!nodes[&id2].holds_coordinator_role());
    assert!(!nodes[&id3].holds_coordinator_role());

    // Node 1 crashes/disconnects -> lowest survivor (node 2) takes over role immediately at raised term!
    let mut failover_fx = Vec::new();
    for survivor in [&id2, &id3] {
        failover_fx.extend(nodes.get_mut(survivor).unwrap().handle_transport_event(
            &host_1,
            TransportEvent::PeerDisconnected {
                connection_id: id1.clone(),
            },
        ));
    }
    assert!(!nodes[&id2].awaits_coordinator());
    assert!(nodes[&id3].awaits_coordinator());
    for effect in failover_fx {
        if let MeshEffect::BroadcastCoordinatorClaim(frame) = effect {
            let _ = nodes.get_mut(&id3).unwrap().handle_transport_event(
                &host_1,
                TransportEvent::CoordinatorClaim {
                    connection_id: id2.clone(),
                    frame,
                },
            );
        }
    }
    assert!(!nodes[&id3].awaits_coordinator());
    assert!(nodes[&id2].holds_coordinator_role());
    assert!(!nodes[&id3].holds_coordinator_role());
    assert!(nodes[&id2].coordinator_claim().expect("claim").term >= 1);

    // Coordinator Node 2 runs stale-agent probe: pid 2002 alive, pid 9999 dead -> marks 9999 offline & broadcasts!
    let node2 = nodes.get_mut(&id2).unwrap();
    node2.delivery.agents.set(
        hex_id('d'),
        AgentIdentity {
            id: hex_id('d'),
            version: 1.0,
            name: "dead-worker".to_owned(),
            harness: "pi".to_owned(),
            cwd: "/tmp".to_owned(),
            pid: 9999.0,
            started_at: format_iso_timestamp_ms(host_1.now_ms() as i64),
            visibility: Visibility::Visible,
            status: AgentStatus::Active,
            tags: Vec::new(),
            subscribed_rooms: Vec::new(),
        },
    );
    let probe_fx = node2.on_stale_agent_probe(&host_1);
    assert_eq!(
        node2
            .delivery
            .agents
            .get(&hex_id('d'))
            .expect("agent")
            .status,
        AgentStatus::Offline
    );
    assert!(probe_fx.iter().any(|fx| matches!(
        fx,
        MeshEffect::BroadcastMeshMessage {
            message: MeshMessage::StateUpdate { patch: MeshStatePatch::AgentOffline { agent_id } },
            ..
        } if agent_id == &hex_id('d')
    )));

    // Gossip directory admission: hub batch limits unknown proof verification to 8, caches refusal for 60s,
    // admits vouched/trusted device, and updates presence adverts without rebroadcasting!
    let principal = hex_id('p');
    let dev_trusted = hex_id('e');
    node2
        .add_trusted_gateway_principal(&host_1, &principal)
        .expect("trust principal");
    let mut batch = Vec::new();
    for i in 0..10u8 {
        let dev = format!("{i:02x}").repeat(32);
        let mut self_map = Map::new();
        self_map.insert("name".to_owned(), json!(format!("peer-{i}")));
        self_map.insert("harness".to_owned(), json!("pi"));
        self_map.insert("membership".to_owned(), json!(format!("proof-{i}")));
        let mut advert = Map::new();
        advert.insert("agent/self".to_owned(), Value::Object(self_map));
        advert.insert("presence/status".to_owned(), json!("idle"));
        batch.push(GossipDirectoryEntry {
            device_id: dev,
            snapshot_seconds: 100,
            raw_advert: Value::Object(advert.clone()),
            advert,
        });
    }
    let res1 = node2.admit_gossip_entries(&host_1, batch.clone(), false);
    assert_eq!(res1.pending_verifications.len(), 8);
    // Record negative verdict on first proof -> second batch within 60s hits negative cache, freeing budget!
    node2.record_gossip_proof_verdict(
        &host_1,
        res1.pending_verifications[0].cache_key.clone(),
        &batch[0].device_id,
        None,
    );
    let res2 = node2.admit_gossip_entries(&host_1, batch, false);
    assert_eq!(res2.pending_verifications.len(), 8);
    assert!(
        !res2
            .pending_verifications
            .iter()
            .any(|p| p.device_id == hex_id('0'))
    );

    // Admitting a device with a verified voucher keeps it reachable and updates presence cleanly.
    let mut trusted_advert = Map::new();
    trusted_advert.insert(
        "agent/self".to_owned(),
        json!({ "name": "trusted-peer", "harness": "pi", "membership": "valid-proof" }),
    );
    trusted_advert.insert("presence/status".to_owned(), json!("busy"));
    let mut renewed_advert = trusted_advert.clone();
    renewed_advert["agent/self"]["membership"] = json!("renewed-proof");
    node2.record_gossip_proof_verdict(
        &host_1,
        format!("principal:{dev_trusted}:valid-proof"),
        &dev_trusted,
        Some((
            &Voucher {
                kind: GroupKind::Principal,
                issuer: principal,
            },
            (host_1.now_ms() + 60_000) as f64,
        )),
    );
    let res3 = node2.admit_gossip_entries(
        &host_1,
        vec![GossipDirectoryEntry {
            device_id: dev_trusted.clone(),
            snapshot_seconds: 120,
            raw_advert: Value::Object(trusted_advert.clone()),
            advert: trusted_advert,
        }],
        false,
    );
    assert_eq!(res3.accepted_devices, vec![dev_trusted.clone()]);
    assert!(node2.get_agent(&host_1, &dev_trusted).is_some());
    assert!(res3.pending_verifications.is_empty());

    // A renewed proof is verified while the one before it still admits the device.
    let res4 = node2.admit_gossip_entries(
        &host_1,
        vec![GossipDirectoryEntry {
            device_id: dev_trusted.clone(),
            snapshot_seconds: 121,
            raw_advert: Value::Object(renewed_advert.clone()),
            advert: renewed_advert,
        }],
        false,
    );
    assert_eq!(res4.accepted_devices, vec![dev_trusted]);
    assert_eq!(res4.pending_verifications.len(), 1);
    assert_eq!(res4.pending_verifications[0].proof, "renewed-proof");
}
