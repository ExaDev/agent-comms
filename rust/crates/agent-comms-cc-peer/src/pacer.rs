//! Outbound token-bucket rate limiter mirroring Claude Code's admission guard (30 cap, 0.5/s).

use crate::error::{DEFAULT_BUCKET_CAPACITY, DEFAULT_REFILL_PER_SECOND};

/// Configuration parameters for [`Pacer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacerConfig {
    pub capacity: f64,
    pub refill_per_second: f64,
}

impl Default for PacerConfig {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_BUCKET_CAPACITY,
            refill_per_second: DEFAULT_REFILL_PER_SECOND,
        }
    }
}

/// Token bucket rate limiter (`Pacer` in `cc-peer`).
#[derive(Clone, Debug)]
pub struct Pacer {
    tokens: f64,
    last_refill_ms: u64,
    capacity: f64,
    refill_per_second: f64,
}

impl Pacer {
    /// Creates a full bucket initialised at `now_ms`.
    #[must_use]
    pub const fn new(now_ms: u64, config: PacerConfig) -> Self {
        Self {
            tokens: config.capacity,
            last_refill_ms: now_ms,
            capacity: config.capacity,
            refill_per_second: config.refill_per_second,
        }
    }

    /// Returns currently available tokens after applying refill up to `now_ms`.
    #[must_use]
    pub fn available_tokens(&mut self, now_ms: u64) -> f64 {
        self.refill(now_ms);
        self.tokens
    }

    /// Returns milliseconds until at least `1.0` token is available (`0` when ready now).
    #[must_use]
    pub fn ms_until_next_token(&mut self, now_ms: u64) -> u64 {
        self.refill(now_ms);
        let deficit = (1.0 - self.tokens).max(0.0);
        if deficit == 0.0 || self.refill_per_second <= 0.0 {
            return 0;
        }
        let ceil_ms = (deficit / self.refill_per_second * 1_000.0).ceil();
        if !ceil_ms.is_finite() || ceil_ms <= 0.0 {
            0
        } else {
            ceil_ms as u64
        }
    }

    /// Refills up to `now_ms` and consumes 1 token if `tokens >= 1.0`, returning whether reserved.
    pub fn try_reserve(&mut self, now_ms: u64) -> bool {
        self.refill(now_ms);
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }

    fn refill(&mut self, now_ms: u64) {
        // Clamp backward clock movement to zero elapsed time rather than draining tokens.
        let elapsed_secs = now_ms.saturating_sub(self.last_refill_ms) as f64 / 1_000.0;
        self.tokens = (self.tokens + elapsed_secs * self.refill_per_second).min(self.capacity);
        self.last_refill_ms = now_ms;
    }
}
