//! Async background npm release drift checker backed by [`HttpsClient`] (`#166`, `#520`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use agent_comms_core::version_check::{
    DEFAULT_CHECK_INTERVAL_MS, NPM_REGISTRY_LATEST_VERSION_URL, REGISTRY_FETCH_TIMEOUT_MS,
    VersionDriftState, parse_npm_registry_latest_version,
};
use tokio::task::AbortHandle;

use crate::https_client::{HttpsClient, HttpsClientError, HttpsRequestOptions};

/// Fetches the `"latest"` dist-tag version from `registry_url` (or npm by default), returning
/// `None` cleanly on any transport, status, timeout, or JSON error.
pub async fn fetch_latest_published_version(
    client: &HttpsClient,
    registry_url: Option<&str>,
    timeout_ms: Option<u64>,
) -> Option<String> {
    let url = registry_url.unwrap_or(NPM_REGISTRY_LATEST_VERSION_URL);
    let options = HttpsRequestOptions {
        timeout_ms: timeout_ms.unwrap_or(REGISTRY_FETCH_TIMEOUT_MS),
        accept: Some("application/json".to_owned()),
        ..HttpsRequestOptions::default()
    };
    let resp = client.get(url, &options).await.ok()?;
    if !resp.is_success() {
        return None;
    }
    let text = resp.text().ok()?;
    parse_npm_registry_latest_version(&text)
}

/// Asynchronous release-lookup closure injectable in tests.
pub type VersionFetcher =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// Configuration for [`VersionDriftChecker`].
#[derive(Clone)]
pub struct VersionDriftCheckerOptions {
    pub current_version: String,
    pub interval_ms: u64,
    pub fetcher: Option<VersionFetcher>,
    pub https_client: Option<Arc<HttpsClient>>,
    pub registry_url: Option<String>,
}

impl Default for VersionDriftCheckerOptions {
    fn default() -> Self {
        Self {
            current_version: crate::OWN_PACKAGE_VERSION.to_owned(),
            interval_ms: DEFAULT_CHECK_INTERVAL_MS,
            fetcher: None,
            https_client: None,
            registry_url: None,
        }
    }
}

impl std::fmt::Debug for VersionDriftCheckerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VersionDriftCheckerOptions")
            .field("current_version", &self.current_version)
            .field("interval_ms", &self.interval_ms)
            .field("has_fetcher", &self.fetcher.is_some())
            .field("registry_url", &self.registry_url)
            .finish_non_exhaustive()
    }
}

/// Periodically compares the running version against npm's `"latest"` tag without blocking
/// tool calls on network I/O.
pub struct VersionDriftChecker {
    state: Arc<StdMutex<VersionDriftState>>,
    interval_ms: u64,
    fetcher: VersionFetcher,
    task: StdMutex<Option<AbortHandle>>,
}

impl std::fmt::Debug for VersionDriftChecker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("VersionDriftChecker")
            .field("current_version", &state.current_version())
            .field("newer_version", &state.newer_version_if_any())
            .field("interval_ms", &self.interval_ms)
            .finish_non_exhaustive()
    }
}

impl VersionDriftChecker {
    /// Creates a new drift checker; initialises a default [`HttpsClient`] when no custom
    /// `fetcher` or `https_client` is provided.
    ///
    /// # Errors
    ///
    /// Returns [`HttpsClientError`] if default TLS initialisation fails.
    pub fn new(options: VersionDriftCheckerOptions) -> Result<Self, HttpsClientError> {
        let fetcher = match options.fetcher {
            Some(f) => f,
            None => {
                let client = match options.https_client {
                    Some(c) => c,
                    None => Arc::new(HttpsClient::new()?),
                };
                let registry_url = options.registry_url;
                Arc::new(move || {
                    let client = Arc::clone(&client);
                    let registry_url = registry_url.clone();
                    Box::pin(async move {
                        fetch_latest_published_version(&client, registry_url.as_deref(), None).await
                    }) as Pin<Box<dyn Future<Output = Option<String>> + Send>>
                }) as VersionFetcher
            }
        };

        Ok(Self {
            state: Arc::new(StdMutex::new(VersionDriftState::new(
                options.current_version,
            ))),
            interval_ms: options.interval_ms,
            fetcher,
            task: StdMutex::new(None),
        })
    }

    /// Triggers an immediate check and schedules recurring checks every `interval_ms`.
    /// No-op when already started.
    pub fn start(&self) {
        let mut guard = self.task.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return;
        }
        let state = Arc::clone(&self.state);
        let fetcher = Arc::clone(&self.fetcher);
        let interval_ms = self.interval_ms.max(1);

        let join = tokio::spawn(async move {
            let initial = fetcher().await;
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_latest(initial);

            let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let latest = fetcher().await;
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record_latest(latest);
            }
        });
        *guard = Some(join.abort_handle());
    }

    /// Halts any scheduled background checks idempotently.
    pub fn stop(&self) {
        if let Some(handle) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.abort();
        }
    }

    /// Returns the most recently observed release strictly newer than the running version.
    #[must_use]
    pub fn get_newer_version_if_any(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .newer_version_if_any()
    }
}

impl Drop for VersionDriftChecker {
    fn drop(&mut self) {
        self.stop();
    }
}
