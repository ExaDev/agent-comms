//! Sans-IO reply-alias pool state machine mirroring `AliasPool`.

use std::collections::{BTreeMap, HashMap};

use crate::alias_ipc::{AliasCommand, AliasEvent, AliasMessage, AliasSendTarget};
use crate::error::CcPeerError;
use crate::paths::PathConfig;
use crate::roster::PeerRef;

/// Effect emitted by [`AliasPoolState`] for the async runtime to execute over OS child processes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AliasPoolEffect {
    /// Fork/spawn a new worker process and feed `command` (`AliasCommand::Start`) to it.
    SpawnWorker {
        alias: String,
        command: AliasCommand,
    },
    /// Write an [`AliasCommand`] (`Send` or `Stop`) to an already-spawned worker process.
    SendToWorker {
        alias: String,
        command: AliasCommand,
    },
    /// Complete a caller's `ensure(alias)` wait cleanly.
    EnsureReady { caller_id: u64, alias: String },
    /// Fail a caller's `ensure(alias)` wait when startup fails.
    EnsureFailed { caller_id: u64, err: CcPeerError },
    /// Deliver an inbound reply received on an alias worker process.
    InboundAliasMessage(AliasMessage),
    /// Complete an alias send request with the worker-assigned `msgId`.
    SendSucceeded { request_id: String, msg_id: String },
    /// Fail an alias send request with startup or delivery error.
    SendFailed {
        request_id: String,
        err: CcPeerError,
    },
    /// Notify observers that an alias worker process has terminated.
    AliasExited { alias: String },
}

#[derive(Clone, Debug)]
struct QueuedSend {
    request_id: String,
    target: PeerRef,
    body: String,
}

#[derive(Clone, Debug, Default)]
struct StartingAlias {
    ensure_waiters: Vec<u64>,
    queued_sends: Vec<QueuedSend>,
    retiring: bool,
}

#[derive(Clone, Debug, Default)]
struct ActiveAlias {
    pending_sends: Vec<String>,
}

/// Sans-IO state machine coordinating one OS worker per correspondent reply alias.
#[derive(Clone, Debug)]
pub struct AliasPoolState {
    path_config: PathConfig,
    starting: BTreeMap<String, StartingAlias>,
    active: BTreeMap<String, ActiveAlias>,
    request_to_alias: HashMap<String, String>,
}

impl AliasPoolState {
    /// Creates an empty [`AliasPoolState`] configured with `path_config`.
    #[must_use]
    pub fn new(path_config: PathConfig) -> Self {
        Self {
            path_config,
            starting: BTreeMap::new(),
            active: BTreeMap::new(),
            request_to_alias: HashMap::new(),
        }
    }

    /// Names of currently active reply aliases in deterministic sorted order.
    #[must_use]
    pub fn active_aliases(&self) -> Vec<String> {
        self.active.keys().cloned().collect()
    }

    /// Ensures `name` has an active worker, deduplicating concurrent calls while starting.
    pub fn ensure(&mut self, name: &str, caller_id: u64) -> Vec<AliasPoolEffect> {
        if self.active.contains_key(name) {
            return vec![AliasPoolEffect::EnsureReady {
                caller_id,
                alias: name.to_owned(),
            }];
        }
        if let Some(entry) = self.starting.get_mut(name) {
            entry.ensure_waiters.push(caller_id);
            return Vec::new();
        }
        self.starting.insert(
            name.to_owned(),
            StartingAlias {
                ensure_waiters: vec![caller_id],
                queued_sends: Vec::new(),
                retiring: false,
            },
        );
        vec![self.spawn_start_effect(name)]
    }

    /// Sends `body` to `target` from alias `name`, starting or attaching to a pending worker when
    /// needed.
    pub fn send(
        &mut self,
        name: &str,
        target: PeerRef,
        body: String,
        request_id: String,
    ) -> Vec<AliasPoolEffect> {
        if let Some(active) = self.active.get_mut(name) {
            active.pending_sends.push(request_id.clone());
            self.request_to_alias
                .insert(request_id.clone(), name.to_owned());
            return vec![AliasPoolEffect::SendToWorker {
                alias: name.to_owned(),
                command: AliasCommand::Send {
                    request_id,
                    target: AliasSendTarget::from(&target),
                    body,
                },
            }];
        }
        if let Some(entry) = self.starting.get_mut(name) {
            entry.queued_sends.push(QueuedSend {
                request_id,
                target,
                body,
            });
            return Vec::new();
        }
        self.starting.insert(
            name.to_owned(),
            StartingAlias {
                ensure_waiters: Vec::new(),
                queued_sends: vec![QueuedSend {
                    request_id,
                    target,
                    body,
                }],
                retiring: false,
            },
        );
        vec![self.spawn_start_effect(name)]
    }

    /// Retires alias `name`. If `name` is still starting, defers stopping until its worker emits
    /// `Started`, mirroring `AliasPool::retire`.
    pub fn retire(&mut self, name: &str) -> Vec<AliasPoolEffect> {
        if let Some(entry) = self.starting.get_mut(name) {
            entry.retiring = true;
            return Vec::new();
        }
        if self.active.remove(name).is_some() {
            return vec![AliasPoolEffect::SendToWorker {
                alias: name.to_owned(),
                command: AliasCommand::Stop,
            }];
        }
        Vec::new()
    }

    /// Retires every active and in-flight starting alias.
    pub fn stop_all(&mut self) -> Vec<AliasPoolEffect> {
        let mut effects = Vec::new();
        let active_names: Vec<String> = self.active.keys().cloned().collect();
        for name in active_names {
            effects.extend(self.retire(&name));
        }
        let starting_names: Vec<String> = self.starting.keys().cloned().collect();
        for name in starting_names {
            effects.extend(self.retire(&name));
        }
        effects
    }

    /// Processes an [`AliasEvent`] received from `alias`'s worker process.
    pub fn handle_worker_event(&mut self, alias: &str, event: AliasEvent) -> Vec<AliasPoolEffect> {
        match event {
            AliasEvent::Started => self.on_started(alias),
            msg_ev @ AliasEvent::Message { .. } => {
                if let Some(message) = msg_ev.into_inbound_message() {
                    vec![AliasPoolEffect::InboundAliasMessage(AliasMessage {
                        alias: alias.to_owned(),
                        message,
                    })]
                } else {
                    Vec::new()
                }
            }
            AliasEvent::Sent { request_id, msg_id } => {
                self.finish_pending_send(alias, &request_id);
                vec![AliasPoolEffect::SendSucceeded { request_id, msg_id }]
            }
            AliasEvent::SendFailed {
                request_id,
                code,
                message,
            } => {
                self.finish_pending_send(alias, &request_id);
                vec![AliasPoolEffect::SendFailed {
                    request_id,
                    err: CcPeerError::AliasSendFailed(format!("{code}: {message}")),
                }]
            }
        }
    }

    /// Processes worker process termination, failing any pending startup waiters or in-flight sends
    /// with the exact error codes (`ALIAS_START_FAILED` / `ALIAS_SEND_FAILED`).
    pub fn handle_worker_exit(
        &mut self,
        alias: &str,
        exit_code: Option<i32>,
    ) -> Vec<AliasPoolEffect> {
        let mut effects = Vec::new();
        if let Some(starting) = self.starting.remove(alias) {
            let code_str = exit_code.map_or_else(|| "null".to_owned(), |c| c.to_string());
            let start_err = CcPeerError::AliasStartFailed(format!(
                "alias worker exited before starting (code {code_str})"
            ));
            for caller_id in starting.ensure_waiters {
                effects.push(AliasPoolEffect::EnsureFailed {
                    caller_id,
                    err: start_err.clone(),
                });
            }
            for queued in starting.queued_sends {
                effects.push(AliasPoolEffect::SendFailed {
                    request_id: queued.request_id,
                    err: start_err.clone(),
                });
            }
        }
        if let Some(active) = self.active.remove(alias) {
            for request_id in active.pending_sends {
                self.request_to_alias.remove(&request_id);
                effects.push(AliasPoolEffect::SendFailed {
                    request_id,
                    err: CcPeerError::AliasSendFailed(
                        "alias worker exited before the send was acknowledged".to_owned(),
                    ),
                });
            }
        }
        effects.push(AliasPoolEffect::AliasExited {
            alias: alias.to_owned(),
        });
        effects
    }

    fn on_started(&mut self, alias: &str) -> Vec<AliasPoolEffect> {
        let Some(starting) = self.starting.remove(alias) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for caller_id in starting.ensure_waiters {
            effects.push(AliasPoolEffect::EnsureReady {
                caller_id,
                alias: alias.to_owned(),
            });
        }
        if starting.retiring {
            for queued in starting.queued_sends {
                effects.push(AliasPoolEffect::SendFailed {
                    request_id: queued.request_id,
                    err: CcPeerError::AliasSendFailed(
                        "alias retired before queued send could be dispatched".to_owned(),
                    ),
                });
            }
            effects.push(AliasPoolEffect::SendToWorker {
                alias: alias.to_owned(),
                command: AliasCommand::Stop,
            });
            return effects;
        }

        let mut active = ActiveAlias::default();
        for queued in starting.queued_sends {
            active.pending_sends.push(queued.request_id.clone());
            self.request_to_alias
                .insert(queued.request_id.clone(), alias.to_owned());
            effects.push(AliasPoolEffect::SendToWorker {
                alias: alias.to_owned(),
                command: AliasCommand::Send {
                    request_id: queued.request_id,
                    target: AliasSendTarget::from(&queued.target),
                    body: queued.body,
                },
            });
        }
        self.active.insert(alias.to_owned(), active);
        effects
    }

    fn finish_pending_send(&mut self, alias: &str, request_id: &str) {
        self.request_to_alias.remove(request_id);
        if let Some(active) = self.active.get_mut(alias) {
            active.pending_sends.retain(|id| id != request_id);
        }
    }

    fn spawn_start_effect(&self, name: &str) -> AliasPoolEffect {
        AliasPoolEffect::SpawnWorker {
            alias: name.to_owned(),
            command: AliasCommand::Start {
                name: name.to_owned(),
                home_dir: self.path_config.home_dir.clone(),
                socket_dir: self.path_config.socket_dir.clone(),
                session_id: None,
            },
        }
    }
}
