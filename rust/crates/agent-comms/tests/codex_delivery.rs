//! The two ways into a Codex session: steering a running turn through the app-server daemon, and
//! `codex queue` for everything else.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_comms::codex_delivery::{CodexPushOptions, PushError, push_to_codex};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};

const THREAD_ID: &str = "019a0000-0000-7000-8000-000000000001";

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

/// How the bridge's own `codex app-server` answers a request to queue.
#[derive(Clone, Copy)]
enum Server {
    Queues,
    Refuses,
    Vanishes,
}

/// A `CODEX_HOME` with a `codex` that logs its arguments and what it is sent.
struct Home {
    dir: PathBuf,
    options: CodexPushOptions,
}

impl Home {
    fn new(label: &str, server: Server) -> Self {
        // Under /tmp: a Unix socket path is limited to about a hundred bytes.
        let dir = PathBuf::from(format!("/tmp/ac-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("app-server-control")).unwrap();
        let program = dir.join("codex");
        let queued = match server {
            Server::Queues => r#"echo '{"id":2,"result":{}}'"#,
            Server::Refuses => r#"echo '{"id":2,"error":{"message":"refused"}}'"#,
            Server::Vanishes => "exit 1",
        };
        write_script(
            &program,
            &format!(
                "#!/bin/sh\necho \"$@\" >> '{args}'\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> '{log}'\n  case \"$line\" in\n    *'\"id\":1'*) echo '{{\"id\":1,\"result\":{{}}}}' ;;\n    *thread/queue/add*) {queued} ;;\n  esac\ndone\n",
                args = dir.join("args.log").display(),
                log = dir.join("queue.log").display(),
            ),
        );
        let options = CodexPushOptions {
            program,
            home: Some(dir.clone()),
            pause: Duration::ZERO,
        };
        Self { dir, options }
    }

    fn arguments(&self) -> String {
        fs::read_to_string(self.dir.join("args.log")).unwrap_or_default()
    }

    fn socket(&self) -> PathBuf {
        self.dir
            .join("app-server-control")
            .join("app-server-control.sock")
    }

    fn queued(&self) -> String {
        fs::read_to_string(self.dir.join("queue.log")).unwrap_or_default()
    }

    /// Pushes `text` and returns the errors reported along the way.
    async fn push(&self, text: &str, steer: bool) -> (Result<(), PushError>, Vec<String>) {
        let errors = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&errors);
        let result = push_to_codex(&self.options, THREAD_ID, text, steer, &move |err: &str| {
            sink.lock().unwrap().push(err.to_owned());
        })
        .await;
        let errors = errors.lock().unwrap().clone();
        (result, errors)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[derive(Clone, Copy)]
enum Daemon {
    Running,
    Idle,
    NotHoldingTheThread,
    RefusingSteer,
    DroppingSteer,
}

async fn read_frame(stream: &mut UnixStream) -> Option<Value> {
    let _opcode = stream.read_u8().await.ok()?;
    let second = stream.read_u8().await.ok()?;
    assert_ne!(second & 0x80, 0, "client frames must be masked");
    let len = match second & 0x7F {
        126 => u64::from(stream.read_u16().await.ok()?),
        127 => stream.read_u64().await.ok()?,
        short => u64::from(short),
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask).await.ok()?;
    let mut payload = vec![0u8; usize::try_from(len).ok()?];
    stream.read_exact(&mut payload).await.ok()?;
    for (byte, key) in payload.iter_mut().zip(mask.iter().cycle()) {
        *byte ^= key;
    }
    serde_json::from_slice(&payload).ok()
}

async fn write_frame(stream: &mut UnixStream, message: &Value) {
    let payload = message.to_string().into_bytes();
    let mut frame = vec![0x81, 126];
    frame.extend(u16::try_from(payload.len()).unwrap().to_be_bytes());
    frame.extend(payload);
    let _ = stream.write_all(&frame).await;
}

/// Serves the daemon's control socket, recording every request it gets.
fn serve(socket: &Path, daemon: Daemon) -> (tokio::task::JoinHandle<()>, Arc<Mutex<Vec<Value>>>) {
    let listener = UnixListener::bind(socket).unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .await
                .unwrap();
            while let Some(request) = read_frame(&mut stream).await {
                seen.lock().unwrap().push(request.clone());
                let Some(id) = request.get("id") else {
                    continue;
                };
                let result = match request["method"].as_str().unwrap() {
                    "thread/loaded/list" => match daemon {
                        Daemon::NotHoldingTheThread => json!({ "data": [] }),
                        _ => json!({ "data": [THREAD_ID] }),
                    },
                    "thread/turns/list" => json!({ "data": [{
                        "id": "turn-1",
                        "status": if matches!(daemon, Daemon::Idle) { "completed" } else { "inProgress" },
                    }] }),
                    _ => json!({}),
                };
                // A notification ahead of the answer, as a live daemon sends them.
                write_frame(
                    &mut stream,
                    &json!({ "method": "thread/status/changed", "params": {} }),
                )
                .await;
                if matches!(daemon, Daemon::DroppingSteer) && request["method"] == "turn/steer" {
                    break;
                }
                let reply = if matches!(daemon, Daemon::RefusingSteer)
                    && request["method"] == "turn/steer"
                {
                    json!({ "id": id, "error": { "code": -32600, "message": "turn mismatch" } })
                } else {
                    json!({ "id": id, "result": result })
                };
                write_frame(&mut stream, &reply).await;
            }
        }
    });
    (task, requests)
}

/// The parameters of the first `method` request.
fn asked(requests: &Mutex<Vec<Value>>, method: &str) -> Option<Value> {
    requests
        .lock()
        .unwrap()
        .iter()
        .find(|request| request["method"] == method)
        .map(|request| request["params"].clone())
}

#[tokio::test]
async fn a_running_turn_is_steered_and_a_daemon_restart_is_picked_up() {
    let home = Home::new("steer", Server::Queues);

    let (daemon, requests) = serve(&home.socket(), Daemon::Running);
    assert_eq!(home.push("while-busy", true).await, (Ok(()), Vec::new()));
    let params = asked(&requests, "turn/steer").expect("steered");
    assert_eq!(params["expectedTurnId"], "turn-1");
    assert_eq!(params["input"][0]["text"], "while-busy");
    assert_eq!(home.queued(), "");

    // Gone: queued through the bridge's own server. Back again: steered again.
    daemon.abort();
    let _ = daemon.await;
    fs::remove_file(home.socket()).unwrap();
    assert_eq!(home.push("while-down", true).await, (Ok(()), Vec::new()));
    assert!(home.queued().contains("while-down"));
    // The text never reaches a command line.
    assert_eq!(home.arguments(), "app-server\n");

    let (_daemon, requests) = serve(&home.socket(), Daemon::Running);
    assert_eq!(home.push("after-restart", true).await, (Ok(()), Vec::new()));
    assert!(asked(&requests, "turn/steer").is_some());
    assert!(!home.queued().contains("after-restart"));
}

#[tokio::test]
async fn what_cannot_be_steered_is_queued_through_the_daemon() {
    for (label, daemon, steer, reported) in [
        ("idle", Daemon::Idle, true, false),
        ("elsewhere", Daemon::NotHoldingTheThread, true, false),
        ("refused", Daemon::RefusingSteer, true, true),
        ("follow-up", Daemon::Running, false, false),
    ] {
        let home = Home::new(label, Server::Queues);
        let (_daemon, requests) = serve(&home.socket(), daemon);
        let (result, errors) = home.push(label, steer).await;
        assert_eq!(result, Ok(()), "{label}");
        assert_eq!(!errors.is_empty(), reported, "{label}: {errors:?}");
        let params = asked(&requests, "thread/queue/add").expect(label);
        assert_eq!(params["threadId"], THREAD_ID);
        assert_eq!(params["input"][0]["text"], label);
        assert_eq!(home.arguments(), "", "{label}");
    }
}

#[tokio::test]
async fn an_unanswered_request_is_never_repeated_another_way() {
    let home = Home::new("dropped", Server::Queues);
    let (_daemon, requests) = serve(&home.socket(), Daemon::DroppingSteer);
    let (result, _) = home.push("once", true).await;
    assert!(
        matches!(result, Err(PushError::Unconfirmed(_))),
        "{result:?}"
    );
    assert!(asked(&requests, "thread/queue/add").is_none());
    assert_eq!(home.queued(), "");
}

#[tokio::test]
async fn a_queue_that_fails_says_whether_the_message_may_have_arrived() {
    let refused = Home::new("broken", Server::Refuses);
    let (result, _) = refused.push("lost", true).await;
    assert!(matches!(result, Err(PushError::NotSent(_))), "{result:?}");

    let vanished = Home::new("vanished", Server::Vanishes);
    let (result, _) = vanished.push("maybe", true).await;
    assert!(
        matches!(result, Err(PushError::Unconfirmed(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_daemon_that_is_there_but_broken_is_not_written_around() {
    let home = Home::new("broken-daemon", Server::Queues);
    let listener = UnixListener::bind(home.socket()).unwrap();
    let daemon = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    let (result, _) = home.push("later", true).await;
    assert!(matches!(result, Err(PushError::NotSent(_))), "{result:?}");
    assert_eq!(home.arguments(), "");

    // A socket nothing listens on is a daemon that has gone.
    daemon.abort();
    let _ = daemon.await;
    // A process another test is spawning can hold the listener open a moment longer.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while home.push("now", true).await.0 != Ok(()) {
        assert!(tokio::time::Instant::now() < deadline, "still not queued");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(home.queued().contains("now"));
}

#[tokio::test]
async fn a_codex_home_too_long_for_a_socket_still_queues() {
    // Past the limit of every supported platform's socket paths.
    let home = Home::new(&"long".repeat(40), Server::Queues);
    assert_eq!(home.push("far", true).await, (Ok(()), Vec::new()));
    assert!(home.queued().contains("far"));
}
