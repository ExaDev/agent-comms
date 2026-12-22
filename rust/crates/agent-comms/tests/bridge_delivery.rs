//! Every stdio bridge kind must hand its agent the access requests, invites, room messages and DMs
//! addressed to it, through whatever that harness offers. The web server is on, as in a CLI
//! bridge, because its dashboard also watches deliveries.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use agent_comms::bridges::{McpBridgeKind, NativeBridgeOptions, run_mcp_stdio_bridge};
use agent_comms::codex_delivery::CodexPushOptions;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(100);
/// Long enough for replicated copies of an event to follow the first.
const SETTLE: Duration = Duration::from_secs(1);
const THREAD_ID: &str = "019a0000-0000-7000-8000-000000000001";

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        // A counter, not the clock: tests starting together can read the same time.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ac-{label}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes an executable script through `cp`, so this process never holds it open for writing: a
/// test spawning alongside would inherit that and Linux would refuse to run the script.
fn write_script(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let source = path.with_extension("source");
    fs::write(&source, script).unwrap();
    let copied = std::process::Command::new("cp")
        .arg(&source)
        .arg(path)
        .status()
        .unwrap();
    assert!(copied.success());
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A `codex app-server` that logs what it is sent, and refuses to queue when `refuses`.
fn fake_codex(dir: &Path, log: &Path, refuses: bool) -> PathBuf {
    let program = dir.join("codex");
    let queued = if refuses {
        r#"{"id":2,"error":{"code":-32600,"message":"refused"}}"#
    } else {
        r#"{"id":2,"result":{}}"#
    };
    write_script(
        &program,
        &format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> '{}'\n  case \"$line\" in\n    *'\"id\":1'*) echo '{{\"id\":1,\"result\":{{}}}}' ;;\n    *thread/queue/add*) echo '{queued}' ;;\n  esac\ndone\n",
            log.display()
        ),
    );
    program
}

/// How the fake Codex behind a `codex` bridge behaves.
#[derive(Clone, Copy)]
struct Codex {
    refuses: bool,
    pause: Duration,
}

const CODEX: Codex = Codex {
    refuses: false,
    pause: POLL,
};

struct Client {
    writer: DuplexStream,
    replies: mpsc::UnboundedReceiver<Value>,
    /// Everything the bridge has sent without being asked.
    notifications: String,
    /// The text of every tool result so far.
    results: String,
    next_id: u64,
    codex_log: Option<PathBuf>,
}

impl Client {
    async fn start(
        kind: McpBridgeKind,
        root: &Path,
        name: &str,
        coordinator_port: u16,
        codex: Codex,
    ) -> Self {
        let dir = root.join(name);
        let work = dir.join("repo");
        fs::create_dir_all(&work).unwrap();
        let codex_log = (kind == McpBridgeKind::Codex).then(|| dir.join("codex.log"));
        let options = NativeBridgeOptions {
            coordinator_port: Some(coordinator_port),
            data_dir: Some(dir.join("data").to_string_lossy().into_owned()),
            cwd: Some(work.to_string_lossy().into_owned()),
            start_web_server: true,
            codex: codex_log.as_deref().map(|log| CodexPushOptions {
                program: fake_codex(&dir, log, codex.refuses),
                home: Some(dir.join("codex-home")),
                pause: codex.pause,
            }),
            pending_home: Some(dir.join("home")),
            ..NativeBridgeOptions::default()
        };
        let (writer, server_in) = tokio::io::duplex(1 << 20);
        let (server_out, client_in) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move {
            run_mcp_stdio_bridge(kind, options, BufReader::new(server_in), server_out).await
        });
        let (tx, replies) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(client_in).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(serde_json::from_str(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut client = Self {
            writer,
            replies,
            notifications: String::new(),
            results: String::new(),
            next_id: 0,
            codex_log,
        };
        client
            .request(
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
            )
            .await;
        client
    }

    async fn send_request(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let request =
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params });
        self.writer
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        self.next_id
    }

    async fn reply(&mut self, id: u64) -> Value {
        loop {
            let message = tokio::time::timeout(WAIT, self.replies.recv())
                .await
                .expect("bridge reply in time")
                .expect("bridge open");
            if message["id"] == id {
                return message["result"].clone();
            }
            self.notifications.push_str(&message.to_string());
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params).await;
        self.reply(id).await
    }

    async fn call_id(&mut self, arguments: Value) -> u64 {
        self.send_request(
            "tools/call",
            json!({ "name": "comms", "arguments": arguments, "_meta": { "threadId": THREAD_ID } }),
        )
        .await
    }

    async fn text_of(&mut self, id: u64) -> String {
        let result = self.reply(id).await;
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        assert_eq!(result["isError"], false, "{text}");
        self.results.push_str(&text);
        text
    }

    async fn call(&mut self, arguments: Value) -> String {
        let id = self.call_id(arguments).await;
        self.text_of(id).await
    }

    /// Waits until `needle` has reached this agent the way its harness receives messages, and
    /// returns what was received. A harness with no push is given a tool call each poll.
    async fn receive(&mut self, kind: McpBridgeKind, needle: &str) -> String {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let seen = match kind {
                McpBridgeKind::Mcp => {
                    self.call(json!({ "action": "whoami" })).await;
                    self.results.clone()
                }
                McpBridgeKind::Codex => {
                    fs::read_to_string(self.codex_log.as_ref().unwrap()).unwrap_or_default()
                }
                McpBridgeKind::ClaudeCode => {
                    while let Ok(message) = self.replies.try_recv() {
                        self.notifications.push_str(&message.to_string());
                    }
                    self.notifications.clone()
                }
            };
            if seen.contains(needle) {
                return seen;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{kind:?} never received {needle:?}; got: {seen}"
            );
            tokio::time::sleep(POLL).await;
        }
    }
}

fn line_value<'a>(text: &'a str, label: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(label))
        .unwrap_or_else(|| panic!("no {label:?} in {text}"))
        .trim()
}

async fn free_port() -> u16 {
    tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn meet(sender: &mut Client, receiver_id: &str) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !sender
        .call(json!({ "action": "list_agents" }))
        .await
        .contains(receiver_id)
    {
        assert!(tokio::time::Instant::now() < deadline, "agents never met");
        tokio::time::sleep(POLL).await;
    }
}

/// The room named by a "wants to join" notice, however the harness wrapped it.
fn requested_room(received: &str) -> String {
    received
        .split(" wants to join ")
        .nth(1)
        .and_then(|rest| rest.split(['\\', '"', '\n']).next())
        .unwrap()
        .to_owned()
}

/// Has `receiver` join a new room of `sender`'s, and waits until the owner knows.
async fn share_room(
    sender: &mut Client,
    receiver: &mut Client,
    sender_id: &str,
    receiver_id: &str,
    room: &str,
) {
    sender
        .call(json!({ "action": "create_room", "room": room, "type": "public", "description": "shared" }))
        .await;
    sender
        .call(json!({ "action": "invite", "room": room, "agent": receiver_id }))
        .await;
    receiver
        .call(json!({ "action": "join_room", "room": format!("{sender_id}/{room}") }))
        .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while !sender
        .call(json!({ "action": "list_rooms" }))
        .await
        .contains(&format!("{room} (2 members)"))
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "join never reached the owner"
        );
        tokio::time::sleep(POLL).await;
    }
}

/// Sends one of each kind of event to a `kind` bridge. When its Codex refuses messages, delivery
/// must fall back to tool results.
async fn every_event_reaches(kind: McpBridgeKind, codex: Codex) {
    let via = if codex.refuses {
        McpBridgeKind::Mcp
    } else {
        kind
    };
    let root = TempDir::new("delivery");
    let port = free_port().await;
    let mut sender = Client::start(McpBridgeKind::Mcp, &root.0, "sender", port, CODEX).await;
    let mut receiver = Client::start(kind, &root.0, "receiver", port, codex).await;
    let receiver_id =
        line_value(&receiver.call(json!({ "action": "whoami" })).await, "ID:").to_owned();
    let sender_id = line_value(&sender.call(json!({ "action": "whoami" })).await, "ID:").to_owned();

    meet(&mut sender, &receiver_id).await;

    // First-contact DM: the access request has to arrive for the DM to go through at all.
    let dm = sender
        .call_id(json!({ "action": "dm", "target": receiver_id, "content": "direct-hello" }))
        .await;
    let request = receiver.receive(via, " wants to join ").await;
    let room = requested_room(&request);
    receiver
        .call(json!({ "action": "room_accept", "room": room, "requesterId": sender_id }))
        .await;
    sender.text_of(dm).await;
    receiver.receive(via, "direct-hello").await;

    sender
        .call(json!({ "action": "create_room", "room": "lounge", "type": "public", "description": "invite-me" }))
        .await;
    sender
        .call(json!({ "action": "invite", "room": "lounge", "agent": receiver_id }))
        .await;
    receiver.receive(via, "invite-me").await;
    receiver
        .call(json!({ "action": "join_room", "room": format!("{sender_id}/lounge") }))
        .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    // The owner learns of the new member from the mesh, not from this agent's own join.
    while !sender
        .call(json!({ "action": "list_rooms" }))
        .await
        .contains("lounge (2 members)")
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "join never reached the owner"
        );
        tokio::time::sleep(POLL).await;
    }
    sender
        .call(json!({ "action": "send", "target": "lounge", "content": "room-hello" }))
        .await;
    receiver.receive(via, "room-hello").await;

    // Once each: replicated state must not bring back what the agent already has.
    tokio::time::sleep(SETTLE).await;
    receiver.call(json!({ "action": "whoami" })).await;
    let received = match via {
        McpBridgeKind::Codex => {
            fs::read_to_string(receiver.codex_log.as_ref().unwrap()).unwrap() + &receiver.results
        }
        McpBridgeKind::Mcp | McpBridgeKind::ClaudeCode => receiver.results.clone(),
    };
    for needle in ["direct-hello", "room-hello"] {
        assert_eq!(
            received.matches(needle).count(),
            1,
            "{kind:?} got {needle:?} other than once: {received}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_bridge_kind_receives_requests_invites_room_messages_and_dms() {
    for kind in McpBridgeKind::ALL {
        every_event_reaches(kind, CODEX).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_that_refuses_messages_still_gets_them_in_tool_results() {
    every_event_reaches(
        McpBridgeKind::Codex,
        Codex {
            refuses: true,
            ..CODEX
        },
    )
    .await;
}

/// A peer that sends many messages at once must not start a turn for each.
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_reaches_codex_in_far_fewer_pushes_than_messages() {
    const BURST: usize = 12;
    let root = TempDir::new("burst");
    let port = free_port().await;
    let mut sender = Client::start(McpBridgeKind::Mcp, &root.0, "sender", port, CODEX).await;
    let slow = Codex {
        pause: Duration::from_secs(3),
        ..CODEX
    };
    let mut receiver = Client::start(McpBridgeKind::Codex, &root.0, "receiver", port, slow).await;
    let receiver_id =
        line_value(&receiver.call(json!({ "action": "whoami" })).await, "ID:").to_owned();
    let sender_id = line_value(&sender.call(json!({ "action": "whoami" })).await, "ID:").to_owned();
    meet(&mut sender, &receiver_id).await;
    share_room(&mut sender, &mut receiver, &sender_id, &receiver_id, "busy").await;

    for n in 0..BURST {
        sender
            .call(
                json!({ "action": "send", "target": "busy", "content": format!("burst-{n}-end") }),
            )
            .await;
    }
    for n in 0..BURST {
        receiver
            .receive(McpBridgeKind::Codex, &format!("burst-{n}-end"))
            .await;
    }
    let log = fs::read_to_string(receiver.codex_log.as_ref().unwrap()).unwrap();
    let pushes = log.matches("thread/queue/add").count();
    assert!(pushes <= BURST / 2, "{pushes} pushes for {BURST} messages");
}

/// The sender is told a message was read only once the recipient's harness has it.
#[tokio::test(flavor = "multi_thread")]
async fn no_read_receipt_before_the_agent_has_the_message() {
    let root = TempDir::new("receipt");
    let port = free_port().await;
    let mut sender = Client::start(McpBridgeKind::Mcp, &root.0, "sender", port, CODEX).await;
    let mut receiver = Client::start(McpBridgeKind::Mcp, &root.0, "receiver", port, CODEX).await;
    let receiver_id =
        line_value(&receiver.call(json!({ "action": "whoami" })).await, "ID:").to_owned();
    let sender_id = line_value(&sender.call(json!({ "action": "whoami" })).await, "ID:").to_owned();
    meet(&mut sender, &receiver_id).await;
    share_room(
        &mut sender,
        &mut receiver,
        &sender_id,
        &receiver_id,
        "receipts",
    )
    .await;
    sender
        .call(json!({ "action": "send", "target": "receipts", "content": "unread" }))
        .await;

    // The receiver makes no call, so the message is only queued there.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = sender.call(json!({ "action": "whoami" })).await;
    assert!(
        !sender.results.contains(&format!("read by {receiver_id}")),
        "{before}"
    );

    receiver.receive(McpBridgeKind::Mcp, "unread").await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while !sender.results.contains(&format!("read by {receiver_id}")) {
        assert!(tokio::time::Instant::now() < deadline, "no read receipt");
        tokio::time::sleep(POLL).await;
        sender.call(json!({ "action": "whoami" })).await;
    }
}
