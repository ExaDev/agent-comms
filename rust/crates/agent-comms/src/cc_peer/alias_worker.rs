//! Internal re-exec worker entrypoint driving one isolated `cc-peer` reply alias over stdio (`#522`).

use std::io::{BufRead as _, Write as _};
use std::process::ExitCode;
use std::sync::{Arc, Mutex as StdMutex};

use agent_comms_cc_peer::{
    AliasCommand, AliasEvent, DEFAULT_HEARTBEAT_MS, DEFAULT_LINGER_MS, PathConfig, PeerRef,
    SessionKind, decode_alias_command, encode_alias_event,
};
use tokio::sync::mpsc;

use crate::cc_peer::transport::{NativeCcPeer, NativeCcPeerOptions, default_send_options};

/// Internal hidden CLI argument used by [`super::alias_pool::ReExecAliasPool`] when re-execing
/// this binary as an isolated reply-alias worker process.
pub const ALIAS_WORKER_ARG: &str = "__cc-peer-alias-worker";

fn write_event_line(stdout: &Arc<StdMutex<std::io::Stdout>>, event: &AliasEvent) {
    let Ok(line) = encode_alias_event(event) else {
        return;
    };
    let guard = stdout.lock().unwrap_or_else(|e| e.into_inner());
    let mut handle = guard.lock();
    if writeln!(handle, "{line}").is_ok() {
        let _ = handle.flush();
    }
}

/// Runs the line-delimited JSON stdio event loop for one reply-alias worker process.
pub fn run_alias_worker_stdio() -> ExitCode {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };

    rt.block_on(run_alias_worker_async())
}

async fn run_alias_worker_async() -> ExitCode {
    let stdout = Arc::new(StdMutex::new(std::io::stdout()));
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();

    let reader_thread = std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line_res in stdin.lock().lines() {
            match line_res {
                Ok(line) => {
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut peer: Option<Arc<NativeCcPeer>> = None;
    let mut exit_code = ExitCode::SUCCESS;

    while let Some(line) = line_rx.recv().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cmd = match decode_alias_command(trimmed) {
            Ok(cmd) => cmd,
            Err(err) => {
                eprintln!("cc-peer alias worker: invalid command: {err}");
                continue;
            }
        };
        match cmd {
            AliasCommand::Start {
                name,
                home_dir,
                socket_dir,
                session_id,
            } => {
                if peer.is_some() {
                    continue;
                }
                let started = match NativeCcPeer::start(NativeCcPeerOptions {
                    name: Some(name),
                    session_id,
                    kind: SessionKind::Bg,
                    cwd: None,
                    path_config: PathConfig {
                        home_dir,
                        socket_dir,
                    },
                    heartbeat_ms: DEFAULT_HEARTBEAT_MS,
                    linger_ms: DEFAULT_LINGER_MS,
                    on_error: None,
                })
                .await
                {
                    Ok(p) => p,
                    Err(err) => {
                        eprintln!("cc-peer alias worker: start failed: {err}");
                        exit_code = ExitCode::FAILURE;
                        break;
                    }
                };

                let stdout_cb = Arc::clone(&stdout);
                started.on_message(Arc::new(move |msg| {
                    write_event_line(
                        &stdout_cb,
                        &AliasEvent::Message {
                            from: msg.from,
                            from_session: msg.from_session,
                            from_name: msg.from_name,
                            from_mode: msg.from_mode,
                            hop_chain: msg.hop_chain,
                            body: msg.body,
                            msg_id: msg.msg_id,
                        },
                    );
                }));
                peer = Some(started);
                write_event_line(&stdout, &AliasEvent::Started);
            }
            AliasCommand::Send {
                request_id,
                target,
                body,
            } => {
                let Some(ref p) = peer else {
                    write_event_line(
                        &stdout,
                        &AliasEvent::SendFailed {
                            request_id,
                            code: "NOT_STARTED".to_owned(),
                            message: "alias worker peer has not started".to_owned(),
                        },
                    );
                    continue;
                };
                let peer_ref = PeerRef::from(target);
                match p.send(&peer_ref, &body, default_send_options()).await {
                    Ok(msg_id) => {
                        write_event_line(&stdout, &AliasEvent::Sent { request_id, msg_id });
                    }
                    Err(err) => {
                        write_event_line(
                            &stdout,
                            &AliasEvent::SendFailed {
                                request_id,
                                code: err.code().to_owned(),
                                message: err.to_string(),
                            },
                        );
                    }
                }
            }
            AliasCommand::Stop => break,
        }
    }

    if let Some(p) = peer.take() {
        p.stop().await;
    }
    drop(line_rx);
    let _ = reader_thread.join();
    exit_code
}
