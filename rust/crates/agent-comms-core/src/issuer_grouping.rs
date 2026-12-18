//! Bounded, insertion-ordered caching for cryptographically verified issuer grouping
//! (`machine` / `membership` proofs and issuer self name claims).

use std::collections::{HashMap, VecDeque};

use serde_json::Value;

use crate::gossip_extensions::AGENT_SELF_GOSSIP_KEY;

/// Maximum cached proof verdicts and maximum cached name-claim verdicts per grouping instance.
pub const VERDICT_CACHE_LIMIT: usize = 1024;

/// Which `agent/self` field carries a membership proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipProofField {
    Membership,
    Machine,
}

impl MembershipProofField {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Membership => "membership",
            Self::Machine => "machine",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "membership" => Some(Self::Membership),
            "machine" => Some(Self::Machine),
            _ => None,
        }
    }
}

/// Which `agent/self` field carries an issuer self display name claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameClaimField {
    MachineName,
    PrincipalName,
}

impl NameClaimField {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MachineName => "machineName",
            Self::PrincipalName => "principalName",
        }
    }
}

/// Reads an untrusted membership proof string from a gossiped `PeerAdvert`.
#[must_use]
pub fn read_membership_proof(advert: &Value, field: MembershipProofField) -> Option<&str> {
    advert
        .get(AGENT_SELF_GOSSIP_KEY)?
        .as_object()?
        .get(field.as_str())?
        .as_str()
}

/// Reads an untrusted self-name claim string from a gossiped `PeerAdvert`.
#[must_use]
pub fn read_name_claim(advert: &Value, field: NameClaimField) -> Option<&str> {
    advert
        .get(AGENT_SELF_GOSSIP_KEY)?
        .as_object()?
        .get(field.as_str())?
        .as_str()
}

/// Bounded insertion-ordered map matching JavaScript `Map` delete+set eviction at [`VERDICT_CACHE_LIMIT`].
#[derive(Clone, Debug)]
struct BoundedInsertionCache<V> {
    order: VecDeque<String>,
    entries: HashMap<String, V>,
    limit: usize,
}

impl<V> Default for BoundedInsertionCache<V> {
    fn default() -> Self {
        Self::new(VERDICT_CACHE_LIMIT)
    }
}

impl<V> BoundedInsertionCache<V> {
    fn new(limit: usize) -> Self {
        Self {
            order: VecDeque::new(),
            entries: HashMap::new(),
            limit,
        }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key)
    }

    fn remember(&mut self, key: String, value: V) {
        if self.entries.contains_key(&key) {
            self.order.retain(|existing| existing != &key);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
        while self.entries.len() > self.limit {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

#[derive(Clone, Debug)]
struct CachedVerdict {
    device_hex: String,
    issuer: Option<String>,
    until_ms: f64,
}

#[derive(Clone, Debug)]
struct CachedName {
    subject: String,
    name: Option<String>,
    until_ms: f64,
}

/// Sans-IO verdict and name-claim caches for `IssuerGrouping`.
#[derive(Clone, Debug)]
pub struct IssuerGroupingCore {
    field: MembershipProofField,
    verdicts: BoundedInsertionCache<CachedVerdict>,
    names: BoundedInsertionCache<CachedName>,
}

impl IssuerGroupingCore {
    #[must_use]
    pub fn new(field: MembershipProofField) -> Self {
        Self {
            field,
            verdicts: BoundedInsertionCache::default(),
            names: BoundedInsertionCache::default(),
        }
    }

    #[must_use]
    pub const fn field(&self) -> MembershipProofField {
        self.field
    }

    /// Returns `Some(cached_issuer_opt)` when `proof` has an unexpired cached verdict for
    /// `device_hex`, or `None` when identification must run.
    #[must_use]
    pub fn lookup_verdict(
        &self,
        proof: &str,
        device_hex: &str,
        now_ms: f64,
    ) -> Option<Option<&str>> {
        let cached = self.verdicts.get(proof)?;
        if cached.device_hex == device_hex && cached.until_ms > now_ms {
            Some(cached.issuer.as_deref())
        } else {
            None
        }
    }

    /// Stores a proof verdict (`until_ms = f64::INFINITY` for permanent refusals).
    pub fn remember_verdict(
        &mut self,
        proof: String,
        device_hex: String,
        issuer: Option<String>,
        until_ms: f64,
    ) {
        self.verdicts.remember(
            proof,
            CachedVerdict {
                device_hex,
                issuer,
                until_ms,
            },
        );
    }

    /// Returns `Some(cached_name_opt)` when `claim` has an unexpired cached verdict for
    /// `subject`, or `None` when verification must run.
    #[must_use]
    pub fn lookup_name(&self, claim: &str, subject: &str, now_ms: f64) -> Option<Option<&str>> {
        let cached = self.names.get(claim)?;
        if cached.subject == subject && cached.until_ms > now_ms {
            Some(cached.name.as_deref())
        } else {
            None
        }
    }

    /// Stores a name-claim verdict (`until_ms = f64::INFINITY` for permanent refusals).
    pub fn remember_name(
        &mut self,
        claim: String,
        subject: String,
        name: Option<String>,
        until_ms: f64,
    ) {
        self.names.remember(
            claim,
            CachedName {
                subject,
                name,
                until_ms,
            },
        );
    }

    /// Formats the error summary emitted when identifying a device's membership proof rejects.
    #[must_use]
    pub fn error_message_for(&self, device_hex: &str) -> String {
        format!(
            "could not identify the {} proof of {device_hex}",
            self.field.as_str()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advert_field_readers_handle_missing_or_wrong_types() {
        let advert = serde_json::json!({
            "agent/self": {
                "membership": "m-proof",
                "machine": 123,
                "principalName": "p-claim"
            }
        });
        assert_eq!(
            read_membership_proof(&advert, MembershipProofField::Membership),
            Some("m-proof")
        );
        assert_eq!(
            read_membership_proof(&advert, MembershipProofField::Machine),
            None
        );
        assert_eq!(
            read_name_claim(&advert, NameClaimField::PrincipalName),
            Some("p-claim")
        );
        assert_eq!(read_name_claim(&advert, NameClaimField::MachineName), None);
    }

    #[test]
    fn bounded_cache_evicts_oldest_and_moves_re_inserted_keys() {
        let mut cache = BoundedInsertionCache::new(2);
        cache.remember("a".into(), 1);
        cache.remember("b".into(), 2);
        // Re-inserting "a" promotes it past "b", so "c" evicts "b".
        cache.remember("a".into(), 10);
        cache.remember("c".into(), 3);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get("a"), Some(&10));
        assert_eq!(cache.get("b"), None);
        assert_eq!(cache.get("c"), Some(&3));
    }

    #[test]
    fn grouping_core_caches_verdicts_and_refusals() {
        let mut core = IssuerGroupingCore::new(MembershipProofField::Machine);
        assert_eq!(
            core.error_message_for("abc"),
            "could not identify the machine proof of abc"
        );
        core.remember_verdict("p1".into(), "d1".into(), Some("i1".into()), 2000.0);
        assert_eq!(core.lookup_verdict("p1", "d1", 1000.0), Some(Some("i1")));
        assert_eq!(core.lookup_verdict("p1", "d1", 2000.0), None);
        assert_eq!(core.lookup_verdict("p1", "other", 1000.0), None);

        core.remember_name("c1".into(), "i1".into(), None, f64::INFINITY);
        assert_eq!(core.lookup_name("c1", "i1", 9e15), Some(None));
    }
}
