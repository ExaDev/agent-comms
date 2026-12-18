//! Bounded sender + SHA-256(body) deduplication cache (30s window, 256 senders cap).

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use crate::error::{DEFAULT_DEDUP_WINDOW_MS, DEFAULT_MAX_TRACKED_SENDERS};

/// Configuration for [`DedupCache`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DedupConfig {
    pub window_ms: u64,
    pub max_tracked_senders: usize,
}

impl Default for DedupConfig {
    fn default() -> Self {
        Self {
            window_ms: DEFAULT_DEDUP_WINDOW_MS,
            max_tracked_senders: DEFAULT_MAX_TRACKED_SENDERS,
        }
    }
}

/// Outcome returned by [`DedupCache::check_and_record`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DedupVerdict {
    Accept,
    Duplicate,
}

/// Tracks `(sender, sha256(body))` timestamps over a sliding window.
///
/// Matches Claude Code's admission rule: deduplicates identical `(sender, body)` pairs inside
/// `window_ms` regardless of `msg_id`, while admitting distinct bodies even with identical `msg_id`.
#[derive(Clone, Debug)]
pub struct DedupCache {
    config: DedupConfig,
    seen_hashes: HashMap<(String, [u8; 32]), u64>,
    sender_last_seen: HashMap<String, u64>,
}

impl Default for DedupCache {
    fn default() -> Self {
        Self::new(DedupConfig::default())
    }
}

impl DedupCache {
    /// Creates an empty [`DedupCache`] with the supplied window and tracked-sender cap.
    #[must_use]
    pub fn new(config: DedupConfig) -> Self {
        Self {
            config,
            seen_hashes: HashMap::new(),
            sender_last_seen: HashMap::new(),
        }
    }

    /// Number of distinct senders currently tracked.
    #[must_use]
    pub fn tracked_sender_count(&self) -> usize {
        self.sender_last_seen.len()
    }

    /// Evaluates whether `(sender, body)` was already accepted within `window_ms` of `now_ms`
    /// and records the observation when accepted.
    pub fn check_and_record(&mut self, sender: &str, body: &str, now_ms: u64) -> DedupVerdict {
        let digest: [u8; 32] = Sha256::digest(body.as_bytes()).into();
        let key = (sender.to_owned(), digest);

        if let Some(&prev_ms) = self.seen_hashes.get(&key)
            && now_ms.saturating_sub(prev_ms) < self.config.window_ms
        {
            return DedupVerdict::Duplicate;
        }

        if self.config.max_tracked_senders > 0
            && !self.sender_last_seen.contains_key(sender)
            && self.sender_last_seen.len() >= self.config.max_tracked_senders
        {
            self.prune_expired(now_ms);
            while self.sender_last_seen.len() >= self.config.max_tracked_senders {
                self.evict_oldest_sender();
            }
        }

        self.seen_hashes.insert(key, now_ms);
        self.sender_last_seen.insert(sender.to_owned(), now_ms);
        DedupVerdict::Accept
    }

    /// Drops entries older than `window_ms` relative to `now_ms`.
    pub fn prune_expired(&mut self, now_ms: u64) {
        let window = self.config.window_ms;
        self.seen_hashes
            .retain(|_, seen| now_ms.saturating_sub(*seen) < window);
        self.sender_last_seen
            .retain(|_, seen| now_ms.saturating_sub(*seen) < window);
    }

    fn evict_oldest_sender(&mut self) {
        let Some((oldest_sender, _)) = self
            .sender_last_seen
            .iter()
            .min_by_key(|(_, ts)| *ts)
            .map(|(k, v)| (k.clone(), *v))
        else {
            return;
        };
        self.sender_last_seen.remove(&oldest_sender);
        self.seen_hashes
            .retain(|(sender, _), _| sender != &oldest_sender);
    }
}
