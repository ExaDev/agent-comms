//! How mesh events reach the agent behind a stdio bridge.
//!
//! Every bridge appends what is still queued to each tool result. A bridge whose harness can be
//! reached between tool calls also pushes (Claude Code's channel and hooks, Codex's queue and
//! steering). An event is consumed, which sends its read receipt, only once one of these has
//! handed it over.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use agent_comms_core::bridge_pure::quote_delivery_event;
use agent_comms_types::DeliveryEvent;
use serde_json::{Map, Value};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::codex_delivery::{CodexPushOptions, PushError, plan_push, push_to_codex};
use crate::drain::{marked, wakes_session};
use crate::mesh::NativeMeshNode;

/// Wait before a failed push is tried again without a new event to prompt it.
const PUSH_RETRY: Duration = Duration::from_secs(30);

/// An agent's unread events, shared by the bridge's delivery paths so that each event is handed
/// over by one of them.
#[derive(Clone)]
pub struct Inbox {
    node: NativeMeshNode,
    agent_id: String,
    claimed: Arc<StdMutex<HashSet<String>>>,
}

fn key_of(event: &DeliveryEvent) -> String {
    agent_comms_core::delivery_engine::canonical_event_key(event)
}

impl Inbox {
    #[must_use]
    pub fn new(node: NativeMeshNode, agent_id: String) -> Self {
        Self {
            node,
            agent_id,
            claimed: Arc::default(),
        }
    }

    /// Takes the queued events `wanted` accepts that no other delivery path holds. Each must be
    /// passed to [`Self::consume`] or [`Self::release`].
    pub fn claim(&self, wanted: impl Fn(&DeliveryEvent) -> bool) -> Vec<DeliveryEvent> {
        // Held across the peek, or another path could consume and release an event in between
        // and this one would claim its stale copy.
        let mut claimed = self.claimed.lock().unwrap_or_else(PoisonError::into_inner);
        let queued = self.node.peek_delivery(&self.agent_id);
        queued
            .into_iter()
            .filter(|event| wanted(event) && claimed.insert(key_of(event)))
            .collect()
    }

    fn queued_keys(&self) -> HashSet<String> {
        self.node
            .peek_delivery(&self.agent_id)
            .iter()
            .map(key_of)
            .collect()
    }

    /// Records that `events` reached the agent.
    pub async fn consume(&self, events: &[DeliveryEvent]) {
        self.node.consume_delivery(&self.agent_id, events).await;
        self.release(events);
    }

    /// Returns claimed events that did not reach the agent to the queue.
    pub fn release(&self, events: &[DeliveryEvent]) {
        let mut claimed = self.claimed.lock().unwrap_or_else(PoisonError::into_inner);
        for event in events {
            claimed.remove(&key_of(event));
        }
    }
}

/// The block a tool result carries for events that have not reached the agent another way.
#[must_use]
pub fn pending_block(lines: &[String]) -> Option<String> {
    (!lines.is_empty()).then(|| {
        lines.iter().fold(
            "\n\nPending agent-comms messages:".to_owned(),
            |block, line| block + "\n  " + &marked(line),
        )
    })
}

/// Formats claimed events for [`pending_block`].
#[must_use]
pub fn formatted(events: &[DeliveryEvent]) -> Vec<String> {
    events.iter().map(quote_delivery_event).collect()
}

/// The Codex thread a tool call came from, and whether it is a subagent's.
fn calling_thread(meta: &Map<String, Value>) -> Option<(&str, bool)> {
    let thread_id = meta.get("threadId")?.as_str()?;
    let turn = meta.get("x-codex-turn-metadata");
    let subagent = ["subagent_kind", "parent_thread_id"]
        .iter()
        .any(|key| turn.is_some_and(|turn| turn.get(key).is_some_and(|v| !v.is_null())));
    Some((thread_id, subagent))
}

/// Pushes waking events into the Codex thread that uses this bridge.
pub struct CodexPusher {
    thread: watch::Sender<Option<String>>,
    wake: Arc<Notify>,
    task: JoinHandle<()>,
    observer: u64,
    node: NativeMeshNode,
}

impl CodexPusher {
    /// Starts watching `inbox`. Nothing is pushed until a tool call has named the thread.
    #[must_use]
    pub fn start(
        inbox: Inbox,
        options: CodexPushOptions,
        on_error: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        let node = inbox.node.clone();
        let wake = Arc::new(Notify::new());
        let observed = Arc::clone(&wake);
        let agent_id = inbox.agent_id.clone();
        let observer = node.add_delivery_observer(Arc::new(move |target, _event| {
            if target == agent_id {
                observed.notify_one();
            }
        }));
        let (thread, mut thread_rx) = watch::channel(None::<String>);
        let signal = Arc::clone(&wake);
        let task = tokio::spawn(async move {
            // Events not to push again, which stay queued for a tool result: announced ones,
            // and ones Codex may already have.
            let mut held = HashSet::new();
            let mut retry = false;
            loop {
                tokio::select! {
                    () = signal.notified() => {}
                    changed = thread_rx.changed() => if changed.is_err() { return },
                    () = tokio::time::sleep(PUSH_RETRY), if retry => {}
                }
                retry = false;
                let Some(thread_id) = thread_rx.borrow_and_update().clone() else {
                    continue;
                };
                loop {
                    let queued = inbox.queued_keys();
                    held.retain(|key| queued.contains(key));
                    let events =
                        inbox.claim(|event| wakes_session(event) && !held.contains(&key_of(event)));
                    let Some(batch) = plan_push(&events) else {
                        inbox.release(&events);
                        break;
                    };
                    let pushed = push_to_codex(
                        &options,
                        &thread_id,
                        &batch.text,
                        batch.steer,
                        on_error.as_ref(),
                    )
                    .await;
                    match pushed {
                        Ok(()) => {
                            inbox.consume(&batch.carried).await;
                            held.extend(batch.announced.iter().map(key_of));
                        }
                        Err(PushError::Unconfirmed(err)) => {
                            on_error(&format!("Codex did not confirm delivery: {err}"));
                            // Only what was in the request; the rest was never sent.
                            held.extend(batch.carried.iter().chain(&batch.announced).map(key_of));
                        }
                        Err(PushError::NotSent(err)) => {
                            inbox.release(&events);
                            on_error(&format!(
                                "Codex delivery failed, messages stay queued: {err}"
                            ));
                            retry = true;
                            break;
                        }
                    }
                    // Whatever did not fit this batch is claimed again after the pause.
                    inbox.release(&events);
                    tokio::time::sleep(options.pause).await;
                }
            }
        });
        Self {
            thread,
            wake,
            task,
            observer,
            node,
        }
    }

    /// Learns the thread to push into from a tool call's `_meta`. A subagent's call only counts
    /// while no other thread is known.
    pub fn note_tool_call(&self, meta: Option<&Map<String, Value>>) {
        let Some((thread_id, subagent)) = meta.and_then(calling_thread) else {
            return;
        };
        let changed = self.thread.send_if_modified(|current| {
            if current.as_deref() == Some(thread_id) || (subagent && current.is_some()) {
                return false;
            }
            *current = Some(thread_id.to_owned());
            true
        });
        if changed {
            self.wake.notify_one();
        }
    }

    pub fn stop(self) {
        let _ = self.node.remove_delivery_observer(self.observer);
        self.task.abort();
    }
}
