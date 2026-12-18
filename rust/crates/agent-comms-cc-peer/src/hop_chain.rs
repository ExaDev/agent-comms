//! Ephemeral HMAC-SHA256 hop-chain tokens, loop/runaway guards, and unified inbound guard.

use std::collections::HashMap;

use hmac::{Hmac, KeyInit as _, Mac};
use sha2::Sha256;

use crate::dedup::{DedupCache, DedupConfig, DedupVerdict};
use crate::error::{
    DEFAULT_MAX_CHAIN_LENGTH, DEFAULT_MAX_SELF_HOPS, DEFAULT_MAX_TRACKED_SENDERS,
    HOP_ID_HEX_LENGTH, PEER_PROTOCOL_VERSION, hex_encode_lower,
};
use crate::pacer::{Pacer, PacerConfig};
use crate::wire::{DropReason, PeerMessageStatus, PeerMessageStatusKind};

type HmacSha256 = Hmac<Sha256>;

/// Computes the 24-hex ephemeral hop token `HMAC-SHA256(key, address).hex().slice(0, 24)`.
#[must_use]
pub fn compute_hop_token(key: &[u8; 32], address: &str) -> String {
    let mut mac =
        HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts fixed 32-byte ephemeral keys");
    mac.update(address.as_bytes());
    let digest = mac.finalize().into_bytes();
    hex_encode_lower(&digest[..HOP_ID_HEX_LENGTH / 2])
}

/// Limits matching Claude Code's `tengu_harbor_kite_limits` defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HopGuardConfig {
    pub max_self_hops: usize,
    pub max_chain_length: usize,
}

impl Default for HopGuardConfig {
    fn default() -> Self {
        Self {
            max_self_hops: DEFAULT_MAX_SELF_HOPS,
            max_chain_length: DEFAULT_MAX_CHAIN_LENGTH,
        }
    }
}

/// Hop-chain inspection result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HopChainVerdict {
    Allow,
    Drop(DropReason),
}

/// Checks an inbound `hop-chain` for excessive chain length (`HopRunaway`) or self-token loops
/// (`HopLoop`).
#[must_use]
pub fn check_hop_chain(
    chain: &[String],
    self_tokens: &[String],
    config: &HopGuardConfig,
) -> HopChainVerdict {
    if chain.len() > config.max_chain_length {
        return HopChainVerdict::Drop(DropReason::HopRunaway);
    }
    let self_hits = chain
        .iter()
        .filter(|tok| self_tokens.iter().any(|own| own == *tok))
        .count();
    if self_hits >= config.max_self_hops {
        return HopChainVerdict::Drop(DropReason::HopLoop);
    }
    HopChainVerdict::Allow
}

/// Returns a new hop-chain with `own_token` appended.
#[must_use]
pub fn append_hop_token(chain: &[String], own_token: &str) -> Vec<String> {
    let mut next = chain.to_vec();
    next.push(own_token.to_owned());
    next
}

/// Combines hop-chain validation, body deduplication, and per-sender rate-limiting for an inbox.
#[derive(Clone, Debug)]
pub struct InboundGuard {
    hop_config: HopGuardConfig,
    dedup: DedupCache,
    pacer_config: PacerConfig,
    max_tracked_senders: usize,
    sender_pacers: HashMap<String, (Pacer, u64)>,
}

impl Default for InboundGuard {
    fn default() -> Self {
        Self::new(
            HopGuardConfig::default(),
            DedupConfig::default(),
            PacerConfig::default(),
        )
    }
}

impl InboundGuard {
    /// Creates an [`InboundGuard`] with explicit hop, dedup, and per-sender rate-limit settings.
    #[must_use]
    pub fn new(
        hop_config: HopGuardConfig,
        dedup_config: DedupConfig,
        pacer_config: PacerConfig,
    ) -> Self {
        let max_tracked_senders = if dedup_config.max_tracked_senders == 0 {
            DEFAULT_MAX_TRACKED_SENDERS
        } else {
            dedup_config.max_tracked_senders
        };
        Self {
            hop_config,
            dedup: DedupCache::new(dedup_config),
            pacer_config,
            max_tracked_senders,
            sender_pacers: HashMap::new(),
        }
    }

    /// Evaluates hop-chain, deduplication, and per-sender token bucket guards in admission order.
    ///
    /// # Errors
    ///
    /// Returns the exact [`DropReason`] (`HopRunaway`, `HopLoop`, `Duplicate`, or `RateLimited`)
    /// matching `peer_message_status`.
    pub fn check_inbound(
        &mut self,
        sender: &str,
        body: &str,
        hop_chain: &[String],
        self_tokens: &[String],
        now_ms: u64,
    ) -> Result<(), DropReason> {
        if let HopChainVerdict::Drop(reason) =
            check_hop_chain(hop_chain, self_tokens, &self.hop_config)
        {
            return Err(reason);
        }
        if self.dedup.check_and_record(sender, body, now_ms) == DedupVerdict::Duplicate {
            return Err(DropReason::Duplicate);
        }
        if !self.sender_pacers.contains_key(sender)
            && self.sender_pacers.len() >= self.max_tracked_senders
            && let Some(oldest) = self
                .sender_pacers
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| k.clone())
        {
            self.sender_pacers.remove(&oldest);
        }
        let pacer_config = self.pacer_config;
        let (pacer, last_seen) = self
            .sender_pacers
            .entry(sender.to_owned())
            .or_insert_with(|| (Pacer::new(now_ms, pacer_config), now_ms));
        *last_seen = now_ms;
        if !pacer.try_reserve(now_ms) {
            return Err(DropReason::RateLimited);
        }
        Ok(())
    }
}

/// Builds a `peer_message_status` drop receipt describing a [`DropReason`].
#[must_use]
pub fn build_drop_receipt(
    from: String,
    orig_msg_id: String,
    drop_reason: DropReason,
    receipt_msg_id: String,
    dropped_msg_ids: Option<Vec<String>>,
) -> PeerMessageStatus {
    let reason = match drop_reason {
        DropReason::RateLimited => "message dropped: sender rate-limited",
        DropReason::Duplicate => "message dropped: duplicate payload",
        DropReason::HopLoop => "message dropped: hop-chain loop detected",
        DropReason::HopRunaway => "message dropped: hop-chain runaway",
        DropReason::QueueFull => "message dropped: inbox queue full",
    }
    .to_owned();

    PeerMessageStatus {
        status: PeerMessageStatusKind::Dropped,
        reason,
        from,
        orig_msg_id,
        status_detail: None,
        drop_reason: Some(drop_reason),
        dropped_msg_ids,
        msg_v: PEER_PROTOCOL_VERSION,
        msg_id: receipt_msg_id,
    }
}
