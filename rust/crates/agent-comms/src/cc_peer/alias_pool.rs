//! Process-isolated reply-alias pool launching self re-exec `agent-comms` workers (`#522`).

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use agent_comms_cc_peer::{
    AliasCommand, AliasMessage, AliasPoolEffect, AliasPoolState, CcPeerError, PathConfig, PeerRef,
    decode_alias_event, encode_alias_command, format_uuid_v4,
};
use tokio::sync::oneshot;

use crate::cc_peer::alias_worker::ALIAS_WORKER_ARG;
use crate::cc_peer::transport::{AliasMessageCallback, AliasPoolPort, CcPeerErrorCallback};

const STOP_WAIT_TIMEOUT: Duration = Duration::from_millis(1_500);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Options configuring [`ReExecAliasPool`].
#[derive(Clone, Default)]
pub struct ReExecAliasPoolOptions {
    pub path_config: PathConfig,
    /// Optional binary path override for spawning `__cc-peer-alias-worker`. Defaults to
    /// [`std::env::current_exe()`].
    pub worker_exe: Option<PathBuf>,
    pub on_error: Option<CcPeerErrorCallback>,
}

struct WorkerProcess {
    stdin: Option<ChildStdin>,
    child: Option<Arc<StdMutex<Child>>>,
    reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
}

struct PoolInnerState {
    state: AliasPoolState,
    workers: HashMap<String, WorkerProcess>,
    ensure_waiters: HashMap<u64, oneshot::Sender<Result<String, CcPeerError>>>,
    send_waiters: HashMap<String, oneshot::Sender<Result<String, CcPeerError>>>,
    listeners: Vec<AliasMessageCallback>,
    next_caller_id: u64,
}

struct ReExecAliasPoolInner {
    pool: StdMutex<PoolInnerState>,
    worker_exe: Option<PathBuf>,
    on_error: Option<CcPeerErrorCallback>,
    closing: AtomicBool,
}

/// Manages one OS re-exec worker process per active reply alias (`cc-peer/alias-pool`).
pub struct ReExecAliasPool {
    inner: Arc<ReExecAliasPoolInner>,
}

impl ReExecAliasPool {
    /// Creates a new [`ReExecAliasPool`] that lazily spawns worker processes on demand.
    #[must_use]
    pub fn new(options: ReExecAliasPoolOptions) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(ReExecAliasPoolInner {
                pool: StdMutex::new(PoolInnerState {
                    state: AliasPoolState::new(options.path_config),
                    workers: HashMap::new(),
                    ensure_waiters: HashMap::new(),
                    send_waiters: HashMap::new(),
                    listeners: Vec::new(),
                    next_caller_id: 1,
                }),
                worker_exe: options.worker_exe,
                on_error: options.on_error,
                closing: AtomicBool::new(false),
            }),
        })
    }

    /// Names of currently active reply aliases in sorted order.
    #[must_use]
    pub fn active_aliases(&self) -> Vec<String> {
        self.inner
            .pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .active_aliases()
    }

    /// Registers a listener receiving inbound messages on any active reply alias.
    pub fn on_message(&self, listener: AliasMessageCallback) {
        self.inner
            .pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listeners
            .push(listener);
    }

    /// Ensures the worker for `alias` has started and is ready to send and receive.
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError`] if the pool was stopped or spawning the alias worker fails.
    pub async fn ensure(&self, alias: &str) -> Result<String, CcPeerError> {
        if self.inner.closing.load(Ordering::Acquire) {
            return Err(CcPeerError::AliasStartFailed(
                "alias pool has stopped".to_owned(),
            ));
        }
        let (tx, rx) = oneshot::channel();
        let effects = {
            let mut guard = self.inner.pool.lock().unwrap_or_else(|e| e.into_inner());
            let caller_id = guard.next_caller_id;
            guard.next_caller_id = guard.next_caller_id.saturating_add(1);
            guard.ensure_waiters.insert(caller_id, tx);
            guard.state.ensure(alias, caller_id)
        };
        apply_effects(&self.inner, effects);
        rx.await.unwrap_or_else(|_| {
            Err(CcPeerError::AliasStartFailed(
                "alias ensure waiter dropped".to_owned(),
            ))
        })
    }

    /// Sends `body` from `alias` to `target`, spawning the worker for `alias` on first use.
    ///
    /// # Errors
    ///
    /// Returns [`CcPeerError`] if starting the alias worker fails or the worker reports failure.
    pub async fn send(
        &self,
        alias: &str,
        target: &PeerRef,
        body: &str,
    ) -> Result<String, CcPeerError> {
        if self.inner.closing.load(Ordering::Acquire) {
            return Err(CcPeerError::AliasStartFailed(
                "alias pool has stopped".to_owned(),
            ));
        }
        let mut req_bytes = [0u8; 16];
        getrandom::fill(&mut req_bytes)
            .map_err(|e| CcPeerError::AliasStartFailed(format!("getrandom failed: {e}")))?;
        let request_id = format_uuid_v4(&req_bytes);

        let (tx, rx) = oneshot::channel();
        let effects = {
            let mut guard = self.inner.pool.lock().unwrap_or_else(|e| e.into_inner());
            guard.send_waiters.insert(request_id.clone(), tx);
            guard
                .state
                .send(alias, target.clone(), body.to_owned(), request_id)
        };
        apply_effects(&self.inner, effects);
        rx.await.unwrap_or_else(|_| {
            Err(CcPeerError::AliasSendFailed(
                "alias send waiter dropped".to_owned(),
            ))
        })
    }

    /// Retires a single active or starting reply alias.
    pub async fn retire(&self, alias: &str) {
        let effects = {
            let mut guard = self.inner.pool.lock().unwrap_or_else(|e| e.into_inner());
            guard.state.retire(alias)
        };
        apply_effects(&self.inner, effects);
        tokio::task::yield_now().await;
    }

    /// Stops every active or starting alias worker, waiting cleanly for socket/registry cleanup.
    pub async fn stop_all(&self) {
        self.inner.closing.store(true, Ordering::Release);
        let effects = {
            let mut guard = self.inner.pool.lock().unwrap_or_else(|e| e.into_inner());
            guard.state.stop_all()
        };
        apply_effects(&self.inner, effects);

        let workers_to_reap: Vec<WorkerProcess> = {
            let mut guard = self.inner.pool.lock().unwrap_or_else(|e| e.into_inner());
            guard.workers.drain().map(|(_, w)| w).collect()
        };
        if workers_to_reap.is_empty() {
            return;
        }
        let _ = tokio::task::spawn_blocking(move || reap_workers(workers_to_reap)).await;
    }
}

impl Drop for ReExecAliasPoolInner {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Release);
        let effects = {
            let mut guard = self.pool.lock().unwrap_or_else(|e| e.into_inner());
            guard.state.stop_all()
        };
        // Send Stop to any remaining workers without cloning Arc cleanly — drop takes workers directly.
        let mut guard = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        for effect in effects {
            if let AliasPoolEffect::SendToWorker { alias, command } = effect
                && let Some(worker) = guard.workers.get_mut(&alias)
            {
                let _ = write_command_to_worker(worker, &command);
            }
        }
        let workers: Vec<WorkerProcess> = guard.workers.drain().map(|(_, w)| w).collect();
        drop(guard);
        reap_workers(workers);
    }
}

#[async_trait::async_trait]
impl AliasPoolPort for ReExecAliasPool {
    fn on_message(&self, listener: AliasMessageCallback) {
        Self::on_message(self, listener);
    }

    async fn send(&self, alias: &str, target: &PeerRef, body: &str) -> Result<String, CcPeerError> {
        Self::send(self, alias, target, body).await
    }

    async fn stop_all(&self) {
        Self::stop_all(self).await;
    }
}

fn reap_workers(mut workers: Vec<WorkerProcess>) {
    for worker in &mut workers {
        if let Some(ref mut stdin) = worker.stdin
            && let Ok(line) = encode_alias_command(&AliasCommand::Stop)
        {
            let _ = writeln!(stdin, "{line}");
            let _ = stdin.flush();
        }
        drop(worker.stdin.take());
    }

    let deadline = Instant::now() + STOP_WAIT_TIMEOUT;
    for worker in &mut workers {
        let Some(ref child_arc) = worker.child else {
            continue;
        };
        loop {
            let exited = {
                let mut child = child_arc.lock().unwrap_or_else(|e| e.into_inner());
                matches!(child.try_wait(), Ok(Some(_)) | Err(_))
            };
            if exited {
                break;
            }
            if Instant::now() >= deadline {
                let mut child = child_arc.lock().unwrap_or_else(|e| e.into_inner());
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(STOP_POLL_INTERVAL);
        }
    }

    for worker in workers {
        if let Some(handle) = worker.reader {
            let _ = handle.join();
        }
        if let Some(handle) = worker.stderr_reader {
            let _ = handle.join();
        }
    }
}

fn write_command_to_worker(
    worker: &mut WorkerProcess,
    command: &AliasCommand,
) -> Result<(), String> {
    let line = encode_alias_command(command).map_err(|e| e.to_string())?;
    let Some(ref mut stdin) = worker.stdin else {
        return Err("worker stdin is already closed".to_owned());
    };
    writeln!(stdin, "{line}").map_err(|e| format!("write command to worker: {e}"))?;
    stdin
        .flush()
        .map_err(|e| format!("flush command to worker: {e}"))?;
    if matches!(command, AliasCommand::Stop) {
        drop(worker.stdin.take());
    }
    Ok(())
}

fn apply_effects(inner: &Arc<ReExecAliasPoolInner>, mut queue: Vec<AliasPoolEffect>) {
    let mut inbound_messages: Vec<AliasMessage> = Vec::new();
    let mut spawn_failures: Vec<String> = Vec::new();

    let mut idx = 0;
    while idx < queue.len() {
        let effect = queue[idx].clone();
        idx += 1;
        match effect {
            AliasPoolEffect::SpawnWorker { alias, command } => {
                if let Err(err) = spawn_worker(inner, &alias, &command) {
                    if let Some(ref on_error) = inner.on_error {
                        on_error(&format!("alias worker \"{alias}\" failed to spawn: {err}"));
                    }
                    spawn_failures.push(alias);
                }
            }
            AliasPoolEffect::SendToWorker { alias, command } => {
                let send_res = {
                    let mut guard = inner.pool.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.workers.get_mut(&alias) {
                        Some(worker) => write_command_to_worker(worker, &command),
                        None => Err("worker process is missing".to_owned()),
                    }
                };
                if let Err(err) = send_res
                    && let Some(ref on_error) = inner.on_error
                {
                    on_error(&format!("alias worker \"{alias}\" write failed: {err}"));
                }
            }
            AliasPoolEffect::EnsureReady { caller_id, alias } => {
                let waiter = inner
                    .pool
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ensure_waiters
                    .remove(&caller_id);
                if let Some(tx) = waiter {
                    let _ = tx.send(Ok(alias));
                }
            }
            AliasPoolEffect::EnsureFailed { caller_id, err } => {
                let waiter = inner
                    .pool
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ensure_waiters
                    .remove(&caller_id);
                if let Some(tx) = waiter {
                    let _ = tx.send(Err(err));
                }
            }
            AliasPoolEffect::SendSucceeded { request_id, msg_id } => {
                let waiter = inner
                    .pool
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .send_waiters
                    .remove(&request_id);
                if let Some(tx) = waiter {
                    let _ = tx.send(Ok(msg_id));
                }
            }
            AliasPoolEffect::SendFailed { request_id, err } => {
                let waiter = inner
                    .pool
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .send_waiters
                    .remove(&request_id);
                if let Some(tx) = waiter {
                    let _ = tx.send(Err(err));
                }
            }
            AliasPoolEffect::InboundAliasMessage(msg) => {
                inbound_messages.push(msg);
            }
            AliasPoolEffect::AliasExited { alias } => {
                let mut guard = inner.pool.lock().unwrap_or_else(|e| e.into_inner());
                guard.workers.remove(&alias);
            }
        }
        if !spawn_failures.is_empty() {
            let failures = std::mem::take(&mut spawn_failures);
            let mut guard = inner.pool.lock().unwrap_or_else(|e| e.into_inner());
            for alias in failures {
                queue.extend(guard.state.handle_worker_exit(&alias, None));
            }
        }
    }

    if !inbound_messages.is_empty() {
        let listeners = inner
            .pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listeners
            .clone();
        for msg in inbound_messages {
            for listener in &listeners {
                listener(msg.clone());
            }
        }
    }
}

fn spawn_worker(
    inner: &Arc<ReExecAliasPoolInner>,
    alias: &str,
    command: &AliasCommand,
) -> Result<(), String> {
    let exe = match inner.worker_exe {
        Some(ref explicit) => explicit.clone(),
        None => std::env::current_exe()
            .map_err(|e| format!("resolve current executable for alias worker: {e}"))?,
    };
    let start_line = encode_alias_command(command).map_err(|e| e.to_string())?;

    let mut child = Command::new(&exe)
        .arg(ALIAS_WORKER_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn {} {ALIAS_WORKER_ARG}: {e}", exe.display()))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "missing worker stdin".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "missing worker stdout".to_owned())?;
    let stderr = child.stderr.take();

    if let Err(err) = writeln!(stdin, "{start_line}").and_then(|()| stdin.flush()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("send initial start command: {err}"));
    }

    let child_arc = Arc::new(StdMutex::new(child));
    let stderr_reader = stderr.map(|err_pipe| {
        let err_cb = inner.on_error.clone();
        let alias_name = alias.to_owned();
        let weak_inner = Arc::downgrade(inner);
        std::thread::spawn(move || {
            for line in BufReader::new(err_pipe).lines().map_while(Result::ok) {
                let closing = weak_inner
                    .upgrade()
                    .is_some_and(|i| i.closing.load(Ordering::Acquire));
                if !closing
                    && !line.trim().is_empty()
                    && let Some(ref cb) = err_cb
                {
                    cb(&format!("alias worker \"{alias_name}\": {line}"));
                }
            }
        })
    });

    let weak_inner: Weak<ReExecAliasPoolInner> = Arc::downgrade(inner);
    let child_for_wait = Arc::clone(&child_arc);
    let alias_for_reader = alias.to_owned();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(strong) = weak_inner.upgrade() else {
                break;
            };
            match decode_alias_event(trimmed) {
                Ok(ev) => {
                    let fx = {
                        let mut guard = strong.pool.lock().unwrap_or_else(|e| e.into_inner());
                        guard.state.handle_worker_event(&alias_for_reader, ev)
                    };
                    apply_effects(&strong, fx);
                }
                Err(err) => {
                    if let Some(ref cb) = strong.on_error {
                        cb(&format!(
                            "alias worker \"{alias_for_reader}\" bad event: {err}"
                        ));
                    }
                }
            }
        }

        let exit_code = child_for_wait
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .wait()
            .ok()
            .and_then(|status| status.code());

        if let Some(strong) = weak_inner.upgrade() {
            let fx = {
                let mut guard = strong.pool.lock().unwrap_or_else(|e| e.into_inner());
                guard.state.handle_worker_exit(&alias_for_reader, exit_code)
            };
            apply_effects(&strong, fx);
        }
    });

    inner
        .pool
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .workers
        .insert(
            alias.to_owned(),
            WorkerProcess {
                stdin: Some(stdin),
                child: Some(child_arc),
                reader: Some(reader),
                stderr_reader,
            },
        );
    Ok(())
}
