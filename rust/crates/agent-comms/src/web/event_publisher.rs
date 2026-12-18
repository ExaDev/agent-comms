//! Per-server bounded 60 s event replay publisher and live subscriber fan-out (`#543`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use agent_comms_core::host::Host as _;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::web_events::{
    DEFAULT_MAX_BUFFERED_EVENTS, DEFAULT_RETENTION_MS, EventReplayBuffer, INSTANCE_BYTES,
    MeshEvent, StreamedMeshEvent,
};
use tokio::sync::mpsc;

use crate::std_host::StdHost;

/// Monotonic or wall-clock millisecond supplier used by [`MeshEventPublisher`].
pub type PublisherClock = Arc<dyn Fn() -> u64 + Send + Sync>;

struct PublisherInner {
    buffer: EventReplayBuffer,
    subscribers: HashMap<u64, mpsc::UnboundedSender<StreamedMeshEvent>>,
    next_sub_id: u64,
}

/// Thread-safe event stream publisher retaining up to 60 seconds / 1 000 events in memory
/// and assigning `<instance>.<seq>` IDs across active SSE subscribers.
pub struct MeshEventPublisher {
    clock: PublisherClock,
    inner: StdMutex<PublisherInner>,
}

impl std::fmt::Debug for MeshEventPublisher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("MeshEventPublisher")
            .field("instance", &guard.buffer.instance())
            .field("seq", &guard.buffer.seq())
            .field("buffered", &guard.buffer.len())
            .field("subscribers", &guard.subscribers.len())
            .finish()
    }
}

fn generate_instance_hex() -> String {
    let mut bytes = [0u8; INSTANCE_BYTES];
    if let Err(err) = getrandom::fill(&mut bytes) {
        let now = StdHost::new().now_ms().to_le_bytes();
        bytes.copy_from_slice(&now);
        eprintln!("agent-comms web UI: random instance generation fallback ({err})");
    }
    hex_encode_lower(&bytes)
}

impl Default for MeshEventPublisher {
    fn default() -> Self {
        Self::new()
    }
}

impl MeshEventPublisher {
    /// Creates a publisher using the default 60 s retention window and 1 000-event ring buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::with_options(DEFAULT_RETENTION_MS, DEFAULT_MAX_BUFFERED_EVENTS)
    }

    /// Creates a publisher with custom retention and buffer size limits.
    #[must_use]
    pub fn with_options(retention_ms: u64, max_buffered_events: usize) -> Self {
        let clock: PublisherClock = Arc::new(|| StdHost::new().now_ms());
        Self::with_clock(retention_ms, max_buffered_events, clock)
    }

    /// Creates a publisher driven by an explicit `clock` (useful in deterministic tests).
    #[must_use]
    pub fn with_clock(
        retention_ms: u64,
        max_buffered_events: usize,
        clock: PublisherClock,
    ) -> Self {
        Self {
            clock,
            inner: StdMutex::new(PublisherInner {
                buffer: EventReplayBuffer::new(
                    generate_instance_hex(),
                    retention_ms,
                    max_buffered_events,
                ),
                subscribers: HashMap::new(),
                next_sub_id: 1,
            }),
        }
    }

    /// Returns this publisher's unique 16-char hex instance identifier.
    #[must_use]
    pub fn instance(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .buffer
            .instance()
            .to_owned()
    }

    /// Returns the number of currently subscribed SSE receivers.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .len()
    }

    /// Buffers `event` under `<instance>.<seq>`, fans out to all connected subscribers, and
    /// returns the assigned event ID.
    pub fn publish(&self, event: MeshEvent) -> String {
        let now_ms = (self.clock)();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let streamed = guard.buffer.publish(now_ms, event);
        guard
            .subscribers
            .retain(|_, tx| tx.send(streamed.clone()).is_ok());
        streamed.id.unwrap_or_default()
    }

    /// Atomically computes the initial frame(s) (replaying missed events after `last_event_id` when
    /// safe, or calling `snapshot()` otherwise) AND registers a live receiver under the same mutex
    /// lock so no published event can be missed across the snapshot boundary.
    pub fn subscribe_with_initial<F>(
        &self,
        last_event_id: Option<&str>,
        snapshot: F,
    ) -> (
        u64,
        Vec<StreamedMeshEvent>,
        mpsc::UnboundedReceiver<StreamedMeshEvent>,
    )
    where
        F: FnOnce() -> MeshEvent,
    {
        let now_ms = (self.clock)();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let missed = last_event_id.and_then(|id| guard.buffer.missed_since(now_ms, id));
        let initial = match missed {
            Some(events) => events,
            None => vec![StreamedMeshEvent {
                id: None,
                event: snapshot(),
            }],
        };
        let sub_id = guard.next_sub_id;
        guard.next_sub_id = guard.next_sub_id.saturating_add(1);
        let (tx, rx) = mpsc::unbounded_channel();
        guard.subscribers.insert(sub_id, tx);
        (sub_id, initial, rx)
    }

    /// Unregisters a subscriber channel registered via [`Self::subscribe_with_initial`].
    pub fn unsubscribe(&self, sub_id: u64) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .remove(&sub_id);
    }
}
