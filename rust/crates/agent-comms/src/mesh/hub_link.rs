//! Background relay-hub connection manager (`HubLink`) with exponential reconnect backoff
//! (1 s -> 60 s), 5 s polling, and 60 s failed-URL exclusion (`src/core/hub-link.ts`, `#516`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Delay before the first redial after a failed dial or a lost session (1 s).
pub const HUB_RECONNECT_INITIAL_DELAY_MS: u64 = 1_000;

/// Ceiling the redial delay doubles up to while the hub stays unreachable (60 s).
pub const HUB_RECONNECT_MAX_DELAY_MS: u64 = 60_000;

/// How often a link re-evaluates `should_connect` and `select_url` while idle or connected (5 s).
pub const HUB_LINK_POLL_INTERVAL_MS: u64 = 5_000;

const RECONNECT_DELAY_GROWTH_FACTOR: u64 = 2;

/// Session contract driven by [`HubLink`].
#[async_trait::async_trait]
pub trait HubLinkSession: Send + Sync {
    async fn connect(&self, url: &str) -> Result<(), String>;
    async fn disconnect(&self);
    fn is_connected(&self) -> bool;
    async fn when_disconnected(&self);
}

/// Chooses the hub to hold a session with, given the ones that have just failed, or `None` while it is worth waiting for a better one.
pub type SelectUrlFn = Arc<dyn Fn(&HashSet<String>) -> Option<String> + Send + Sync>;
pub type ShouldConnectFn = Arc<dyn Fn() -> bool + Send + Sync>;
pub type OnConnectedFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type OnDisconnectedFn = Arc<dyn Fn() + Send + Sync>;
pub type OnErrorFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Construction options for [`HubLink`].
pub struct HubLinkOptions {
    pub hub: Arc<dyn HubLinkSession>,
    pub select_url: SelectUrlFn,
    pub should_connect: ShouldConnectFn,
    pub on_connected: OnConnectedFn,
    pub on_disconnected: OnDisconnectedFn,
    pub on_error: OnErrorFn,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub poll_interval_ms: u64,
}

impl HubLinkOptions {
    #[must_use]
    pub fn with_default_timings(
        hub: Arc<dyn HubLinkSession>,
        select_url: SelectUrlFn,
        should_connect: ShouldConnectFn,
        on_connected: OnConnectedFn,
        on_disconnected: OnDisconnectedFn,
        on_error: OnErrorFn,
    ) -> Self {
        Self {
            hub,
            select_url,
            should_connect,
            on_connected,
            on_disconnected,
            on_error,
            initial_delay_ms: HUB_RECONNECT_INITIAL_DELAY_MS,
            max_delay_ms: HUB_RECONNECT_MAX_DELAY_MS,
            poll_interval_ms: HUB_LINK_POLL_INTERVAL_MS,
        }
    }
}

/// Keeps one store's relay-hub session alive across outages, trust changes, and better relay offers.
pub struct HubLink {
    hub: Arc<dyn HubLinkSession>,
    select_url: SelectUrlFn,
    should_connect: ShouldConnectFn,
    on_connected: OnConnectedFn,
    on_disconnected: OnDisconnectedFn,
    on_error: OnErrorFn,
    initial_delay_ms: u64,
    max_delay_ms: u64,
    poll_interval_ms: u64,
    stopped: AtomicBool,
    wake_tx: watch::Sender<u64>,
    task: StdMutex<Option<JoinHandle<()>>>,
}

impl HubLink {
    /// Creates a [`HubLink`] (call [`Self::start`] to launch the background loop).
    #[must_use]
    pub fn new(options: HubLinkOptions) -> Arc<Self> {
        let (wake_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            hub: options.hub,
            select_url: options.select_url,
            should_connect: options.should_connect,
            on_connected: options.on_connected,
            on_disconnected: options.on_disconnected,
            on_error: options.on_error,
            initial_delay_ms: options.initial_delay_ms.max(1),
            max_delay_ms: options.max_delay_ms.max(1),
            poll_interval_ms: options.poll_interval_ms.max(1),
            stopped: AtomicBool::new(false),
            wake_tx,
            task: StdMutex::new(None),
        })
    }

    /// Starts the background loop idempotently and returns immediately.
    pub fn start(self: &Arc<Self>) {
        let mut guard = self.task.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped.load(Ordering::SeqCst) || guard.is_some() {
            return;
        }
        let me = Arc::clone(self);
        let mut wake_rx = self.wake_tx.subscribe();
        let handle = tokio::spawn(async move {
            me.run(&mut wake_rx).await;
        });
        *guard = Some(handle);
    }

    /// Wakes the background loop immediately to re-evaluate `should_connect` and `select_url`,
    /// cutting short any idle poll. A reconnect backoff is cut short only when there is a hub to
    /// dial that has not just failed.
    pub fn reconsider(&self) {
        self.wake_tx.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Stops the loop, drops any active hub session, and awaits loop exit.
    pub async fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.reconsider();
        self.hub.disconnect().await;
        let handle = {
            let mut guard = self.task.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
    }

    async fn run(&self, wake_rx: &mut watch::Receiver<u64>) {
        let mut delay_ms = self.initial_delay_ms;
        let mut failed_at: HashMap<String, Instant> = HashMap::new();

        while !self.stopped.load(Ordering::SeqCst) {
            // Mark current wake generation seen BEFORE inspecting should_connect so any
            // reconsider() called while checking wakes the sleep immediately.
            let _ = wake_rx.borrow_and_update();
            if !(self.should_connect)() {
                sleep_or_wake(Duration::from_millis(self.poll_interval_ms), wake_rx).await;
                continue;
            }

            let excluded = excluded_urls(&mut failed_at, self.max_delay_ms);
            let Some(url) = (self.select_url)(&excluded) else {
                sleep_or_wake(Duration::from_millis(self.poll_interval_ms), wake_rx).await;
                continue;
            };
            let session_ended = match self.hub.connect(&url).await {
                Ok(()) => {
                    if self.hub.is_connected() {
                        failed_at.remove(&url);
                        (self.on_connected)(&url);
                        let connected_at = Instant::now();
                        let ended = self.hold_while_wanted(&url, &mut failed_at, wake_rx).await;
                        // A hub that accepts a session only to drop it is as unwell as one that refuses it.
                        if connected_at.elapsed() >= Duration::from_millis(self.max_delay_ms) {
                            delay_ms = self.initial_delay_ms;
                        }
                        (self.on_disconnected)();
                        ended
                    } else {
                        false
                    }
                }
                Err(err) => {
                    (self.on_error)(&err);
                    true
                }
            };

            if session_ended {
                failed_at.insert(url, Instant::now());
            }
            if self.stopped.load(Ordering::SeqCst) {
                return;
            }
            if !session_ended {
                continue;
            }
            self.back_off(Duration::from_millis(delay_ms), &mut failed_at, wake_rx)
                .await;
            delay_ms = delay_ms
                .saturating_mul(RECONNECT_DELAY_GROWTH_FACTOR)
                .min(self.max_delay_ms);
        }
    }

    /// Waits for `delay` before the next dial, or until a wake finds a hub that has not just failed.
    async fn back_off(
        &self,
        delay: Duration,
        failed_at: &mut HashMap<String, Instant>,
        wake_rx: &mut watch::Receiver<u64>,
    ) {
        let started = Instant::now();
        while !self.stopped.load(Ordering::SeqCst) {
            let left = delay.saturating_sub(started.elapsed());
            if left.is_zero() {
                return;
            }
            // Marked as seen before looking, so a wake while looking is not lost.
            let _ = wake_rx.borrow_and_update();
            let excluded = excluded_urls(failed_at, self.max_delay_ms);
            if (self.should_connect)()
                && (self.select_url)(&excluded).is_some_and(|url| !excluded.contains(&url))
            {
                return;
            }
            sleep_or_wake(left, wake_rx).await;
        }
    }

    async fn hold_while_wanted(
        &self,
        url: &str,
        failed_at: &mut HashMap<String, Instant>,
        wake_rx: &mut watch::Receiver<u64>,
    ) -> bool {
        let disconnected_fut = self.hub.when_disconnected();
        tokio::pin!(disconnected_fut);

        while !self.stopped.load(Ordering::SeqCst) {
            enum Outcome {
                Ended,
                Woke,
            }
            let outcome = tokio::select! {
                _ = &mut disconnected_fut => Outcome::Ended,
                _ = sleep_or_wake(Duration::from_millis(self.poll_interval_ms), wake_rx) => Outcome::Woke,
            };
            match outcome {
                Outcome::Ended => return true,
                Outcome::Woke => {
                    if self.stopped.load(Ordering::SeqCst) {
                        return false;
                    }
                    let _ = wake_rx.borrow_and_update();
                    let excluded = excluded_urls(failed_at, self.max_delay_ms);
                    if !(self.should_connect)()
                        || (self.select_url)(&excluded).is_some_and(|selected| selected != url)
                    {
                        self.hub.disconnect().await;
                        return false;
                    }
                }
            }
        }
        false
    }
}

fn excluded_urls(failed_at: &mut HashMap<String, Instant>, max_delay_ms: u64) -> HashSet<String> {
    let cutoff = Duration::from_millis(max_delay_ms);
    let now = Instant::now();
    failed_at.retain(|_, at| now.saturating_duration_since(*at) < cutoff);
    failed_at.keys().cloned().collect()
}

async fn sleep_or_wake(duration: Duration, wake_rx: &mut watch::Receiver<u64>) {
    tokio::select! {
        _ = tokio::time::sleep(duration) => {}
        _ = wake_rx.changed() => {}
    }
}
