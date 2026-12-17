//! End-to-end integration tests for Phase 1 native stdio MCP bridges, peer account invite/join
//! over loopback TLS mesh, and canonical `ExaDev/agent-session` archival & redaction.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use agent_comms::bridge_mesh::{
    BridgeFirstContactPort, BridgeHubUrl, BridgeMeshOptions, create_bridge_mesh,
};
use agent_comms::bridges::{McpBridgeKind, NativeBridgeOptions, run_mcp_stdio_bridge};
use agent_comms::mesh::{AccountInviteOutcome, AccountJoinOptions, NativeMeshCallbacks};
use agent_comms::session_archive::{
    ArchiveSessionMetadata, build_archive_session, build_comms_portable_engine,
    delivery_event_to_custom_entry, delivery_status_to_envelope, dm_message_to_entry,
    dm_message_to_envelope, entry_to_dm_message, entry_to_room_message, room_message_to_entry,
    room_message_to_envelope,
};
use agent_comms::std_host::StdHost;
use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_core::machine_identity::{MachineIdentityOptions, load_or_create_machine_identity};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::user_identity::{UserIdentityOptions, load_or_create_user_identity};
use agent_comms_types::{DmMessage, MessageDelivery, RoomMessage, StreamingBehavior};
use agent_session::{RedactOptions, SchemaValidateOptions};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-comms-p1-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    listener.local_addr().expect("addr").port()
}

async fn read_json_line(reader: &mut BufReader<tokio::io::DuplexStream>) -> Value {
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
        .await
        .expect("timed out waiting for MCP output line")
        .expect("read line");
    assert!(n > 0, "unexpected EOF before receiving MCP line");
    serde_json::from_str(line.trim()).expect("valid JSON-RPC line")
}

#[tokio::test]
async fn mcp_stdio_bridge_serves_initialize_tools_list_and_comms_calls_hermetically() {
    let coord_port = free_port().await;
    let tmp = TempDir::new("mcp-bridge");
    let data_dir = tmp.path().join("data");
    let work_dir = tmp.path().join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&work_dir).unwrap();

    let (client_to_srv_tx, client_to_srv_rx) = tokio::io::duplex(16 * 1024);
    let (srv_to_client_tx, srv_to_client_rx) = tokio::io::duplex(16 * 1024);

    let bridge_opts = NativeBridgeOptions {
        coordinator_port: Some(coord_port),
        data_dir: Some(data_dir.to_string_lossy().into_owned()),
        cwd: Some(work_dir.to_string_lossy().into_owned()),
        ..NativeBridgeOptions::default()
    };

    let srv_task = tokio::spawn(async move {
        let reader = BufReader::new(client_to_srv_rx);
        run_mcp_stdio_bridge(McpBridgeKind::Mcp, bridge_opts, reader, srv_to_client_tx).await
    });

    let mut writer = client_to_srv_tx;
    let mut reader = BufReader::new(srv_to_client_rx);

    // 1. initialize
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "integration-test", "version": "1.0" }
        }
    });
    writer
        .write_all(format!("{init_req}\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let init_resp = read_json_line(&mut reader).await;
    assert_eq!(init_resp["id"], 1);
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "agent-comms");
    assert!(init_resp["result"]["capabilities"]["tools"].is_object());

    // 2. notifications/initialized
    writer
        .write_all(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .await
        .unwrap();
    writer.write_all(b"\n").await.unwrap();

    // 3. tools/list
    writer
        .write_all(br#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
        .await
        .unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();
    let list_resp = read_json_line(&mut reader).await;
    assert_eq!(list_resp["id"], 2);
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "comms");
    assert!(tools[0]["inputSchema"]["properties"]["action"].is_object());

    // 4. tools/call whoami
    let whoami_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "comms",
            "arguments": { "action": "whoami" }
        }
    });
    writer
        .write_all(format!("{whoami_req}\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let whoami_resp = read_json_line(&mut reader).await;
    assert_eq!(whoami_resp["id"], 3);
    assert_eq!(whoami_resp["result"]["isError"], false, "{whoami_resp}");
    let whoami_text = whoami_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(whoami_text.contains("Harness: mcp"), "{whoami_text}");

    // 5. tools/call create_room + send
    let create_req = json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "comms",
            "arguments": {
                "action": "create_room",
                "room": "stdio-chat",
                "type": "public",
                "description": "Stdio test room"
            }
        }
    });
    writer
        .write_all(format!("{create_req}\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let create_resp = read_json_line(&mut reader).await;
    assert_eq!(create_resp["id"], 4);
    assert_eq!(create_resp["result"]["isError"], false, "{create_resp}");

    let send_req = json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "comms",
            "arguments": {
                "action": "send",
                "target": "stdio-chat",
                "content": "hello from stdio mcp"
            }
        }
    });
    writer
        .write_all(format!("{send_req}\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let send_resp = read_json_line(&mut reader).await;
    assert_eq!(send_resp["id"], 5);
    assert_eq!(send_resp["result"]["isError"], false, "{send_resp}");

    // Close stdin cleanly and await clean shutdown.
    drop(writer);
    let exit_res = tokio::time::timeout(Duration::from_secs(10), srv_task)
        .await
        .expect("timed out shutting down MCP bridge")
        .expect("join bridge task");
    assert_eq!(exit_res, Ok(()));
}

#[tokio::test]
async fn account_invite_and_join_round_trip_transfers_account_and_records_petname() {
    let coord_port = free_port().await;
    let tmp_a = TempDir::new("acc-inviter");
    let tmp_b = TempDir::new("acc-joiner");
    let dir_a = tmp_a.path().to_string_lossy().into_owned();
    let dir_b = tmp_b.path().to_string_lossy().into_owned();

    let host = StdHost::new();
    let expected_principal = hex_encode_lower(
        &load_or_create_user_identity(
            &host,
            Some(&UserIdentityOptions {
                dir: Some(dir_a.clone()),
            }),
        )
        .expect("create inviter account")
        .device_id,
    );
    let joiner_machine_id = hex_encode_lower(
        &load_or_create_machine_identity(
            &host,
            Some(&MachineIdentityOptions {
                dir: Some(dir_b.clone()),
            }),
        )
        .expect("create joiner machine")
        .device_id,
    );

    let slot_a = IdentitySlot {
        harness: "account".to_owned(),
        cwd: dir_a.clone(),
        dir: Some(dir_a.clone()),
        data_dir: Some(dir_a),
        agent_session_id: None,
        stream_id: None,
    };
    let slot_b = IdentitySlot {
        harness: "account".to_owned(),
        cwd: dir_b.clone(),
        dir: Some(dir_b.clone()),
        data_dir: Some(dir_b),
        agent_session_id: None,
        stream_id: None,
    };

    let errors_a: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let errors_b: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let err_log_a = Arc::clone(&errors_a);
    let err_log_b = Arc::clone(&errors_b);

    let mesh_a = create_bridge_mesh(
        &slot_a,
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_gossip_interval: false,
            enable_version_check: false,
            callbacks: NativeMeshCallbacks {
                on_error: Some(Arc::new(move |msg| {
                    err_log_a.lock().unwrap().push(msg.to_owned());
                })),
                ..NativeMeshCallbacks::default()
            },
            ..BridgeMeshOptions::default()
        },
    )
    .expect("mesh_a");
    let mesh_b = create_bridge_mesh(
        &slot_b,
        BridgeMeshOptions {
            coordinator_port: Some(coord_port),
            hub_url: BridgeHubUrl::Disabled,
            first_contact_port: BridgeFirstContactPort::Disabled,
            enable_gossip_interval: false,
            enable_version_check: false,
            callbacks: NativeMeshCallbacks {
                on_error: Some(Arc::new(move |msg| {
                    err_log_b.lock().unwrap().push(msg.to_owned());
                })),
                ..NativeMeshCallbacks::default()
            },
            ..BridgeMeshOptions::default()
        },
    )
    .expect("mesh_b");

    mesh_a.node.init().await.expect("init inviter");
    mesh_b.node.init().await.expect("init joiner");
    assert!(mesh_a.node.is_coordinator());
    assert!(mesh_b.node.has_coordinator_connection());
    assert_eq!(
        mesh_b.node.coordinator_peer_id().as_deref(),
        Some(mesh_a.node.peer_id())
    );

    let handle = mesh_a
        .node
        .invite_to_account(Some(60_000), None, None)
        .await
        .expect("invite_to_account");

    let join_res = mesh_b
        .node
        .join_account(
            &handle.code,
            &AccountJoinOptions {
                public_key_armored: None,
                expected_fingerprint: None,
                label: Some("studio mac".to_owned()),
            },
        )
        .await
        .expect("join_account");

    assert_eq!(join_res.principal, expected_principal);
    assert!(
        join_res.replaced_file.is_some(),
        "prior local identity on joiner must be set aside, not deleted"
    );

    let settled = tokio::time::timeout(Duration::from_secs(5), handle.settled)
        .await
        .expect("settled timeout")
        .expect("settled channel");
    assert_eq!(settled, AccountInviteOutcome::Redeemed);

    let parts = mesh_a.node.display_name_parts("account");
    let petname_entry = parts
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(&joiner_machine_id))
        .expect("inviter records joiner machine petname");
    assert_eq!(petname_entry.petname.as_deref(), Some("studio mac"));

    mesh_b.shutdown().await;
    mesh_a.shutdown().await;
}

#[test]
fn session_archive_validates_strictly_round_trips_and_redacts_secrets() {
    let engine = build_comms_portable_engine().expect("build comms portable engine");
    let slot = IdentitySlot {
        harness: "claude-code".to_owned(),
        cwd: "/Users/alice/workspace/repo".to_owned(),
        dir: None,
        data_dir: None,
        agent_session_id: Some("as-integration-1".to_owned()),
        stream_id: Some("main".to_owned()),
    };

    let room_msg = RoomMessage {
        id: "rm-1".to_owned(),
        room: "peer-a/stdio-chat".to_owned(),
        from: "peer-a".to_owned(),
        content: "See /Users/alice/workspace/repo Code AbCdEfGhIjKlMnOpQrStUvWxYz012345:2026-12-16T16:00:00Z:aabbccddeeff00112233445566778899".to_owned(),
        timestamp: "2026-12-17T10:00:00Z".to_owned(),
        reply_to: None,
        read_by: vec!["peer-b".to_owned()],
        streaming_behavior: Some(StreamingBehavior::Steer),
    };
    let room_env = room_message_to_envelope(
        &room_msg,
        Some("peer-a".to_owned()),
        Some("peer-a".to_owned()),
    );
    let room_entry =
        room_message_to_entry("ent-1", "main", 0, None, &room_env, true).expect("room entry");

    let dm_msg = DmMessage {
        id: "dm-1".to_owned(),
        from: "peer-a".to_owned(),
        to: "peer-b".to_owned(),
        content: "Token #pairingSecret=topSecretPairingVal {\"passphrase\":\"correcthorse\"}"
            .to_owned(),
        timestamp: "2026-12-17T10:00:01Z".to_owned(),
        read_by: Vec::new(),
        streaming_behavior: None,
    };
    let dm_env = dm_message_to_envelope(&dm_msg, None, None);
    let dm_entry =
        dm_message_to_entry("ent-2", "main", 1, Some("ent-1".to_owned()), &dm_env, false)
            .expect("dm entry");

    let delivery_env = delivery_status_to_envelope(
        "rm-1",
        "peer-b",
        Some("peer-a/stdio-chat"),
        &MessageDelivery::Delivered,
        Some("as-integration-1".to_owned()),
        Some("main".to_owned()),
    );
    assert_eq!(delivery_env.event_type, "delivery_status");
    let custom_entry = delivery_event_to_custom_entry(
        "ent-3",
        "main",
        2,
        "2026-12-17T10:00:02Z",
        Some("ent-2".to_owned()),
        &delivery_env,
    )
    .expect("custom entry");

    let mut petnames = BTreeMap::new();
    petnames.insert("peer-a".to_owned(), "Studio Mac".to_owned());
    let meta = ArchiveSessionMetadata {
        session_id: "as-integration-1".to_owned(),
        stream_id: "main".to_owned(),
        title: Some("Integration Archive".to_owned()),
        created_at: "2026-12-17T10:00:00Z".to_owned(),
        updated_at: Some("2026-12-17T10:00:02Z".to_owned()),
        cwd: "/Users/alice/workspace/repo".to_owned(),
        device_id: "peer-a".to_owned(),
        certificate_fingerprint: "fp-peer-a".to_owned(),
        rooms: vec!["peer-a/stdio-chat".to_owned()],
        petnames,
        peer_fingerprints: BTreeMap::new(),
    };

    let archive = build_archive_session(
        &meta,
        Some(&slot),
        vec![room_entry.clone(), dm_entry.clone(), custom_entry],
    )
    .expect("build archive");

    engine
        .validate_session(&archive, &SchemaValidateOptions::strict())
        .expect("strict two-pass archive validation");

    assert_eq!(
        entry_to_room_message(&archive.entries[0]).unwrap(),
        room_env
    );
    assert_eq!(entry_to_dm_message(&archive.entries[1]).unwrap(), dm_env);

    let (redacted, summary) = engine
        .redact_session(&archive, &RedactOptions::default())
        .expect("redact archive");
    assert!(summary.pattern_replacements > 0);

    let json_text = serde_json::to_string(&redacted).expect("serialize redacted");
    assert!(!json_text.contains("AbCdEfGhIjKlMnOpQrStUvWxYz012345"));
    assert!(!json_text.contains("topSecretPairingVal"));
    assert!(!json_text.contains("correcthorse"));
    assert!(!json_text.contains("/Users/alice"));

    engine
        .validate_session(&redacted, &SchemaValidateOptions::strict())
        .expect("redacted archive remains strictly valid");
}
