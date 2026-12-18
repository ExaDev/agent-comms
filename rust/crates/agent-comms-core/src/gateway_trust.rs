//! Cross-machine gateway trust boundary (`#156`, `#186`, `#187`, `#266`, `#343`, `#498`).
//!
//! Deny-all by default. Tracks bare remote device ids, trusted user principals, and trusted
//! machines (case-insensitive lowercase hex, insertion ordered), plus ephemeral verified-member
//! records timed through the single injected host clock.

use crate::host::Host;
use crate::identity_store::{
    LoadedGatewayTrust, gateway_trust_stamp, load_gateway_trust, save_gateway_trust,
};

const MS_PER_SECOND: u64 = 1_000;
const TRUST_FILE_RECHECK_INTERVAL_SECONDS: u64 = 1;

/// Longest interval a read may reuse a cached trust snapshot before comparing file stamps again.
pub const TRUST_FILE_RECHECK_INTERVAL_MS: u64 = TRUST_FILE_RECHECK_INTERVAL_SECONDS * MS_PER_SECOND;

/// Which kind of grouping issuer vouches for a device: its user principal or its machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Principal,
    Machine,
}

impl GroupKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Principal => "principal",
            Self::Machine => "machine",
        }
    }

    #[must_use]
    pub fn from_str_checked(value: &str) -> Option<Self> {
        match value {
            "principal" => Some(Self::Principal),
            "machine" => Some(Self::Machine),
            _ => None,
        }
    }
}

/// A grouping issuer that vouched for a device: its kind and its lowercase hex device id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Voucher {
    pub kind: GroupKind,
    pub issuer: String,
}

/// A device reachable only because a trusted issuer vouches for it, and that issuer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedMember {
    pub device: String,
    pub kind: GroupKind,
    pub issuer: String,
}

#[derive(Clone, Debug, PartialEq)]
struct VerifiedMemberRecord {
    device: String,
    kind: GroupKind,
    issuer: String,
    expires_at: f64,
}

/// Persistence location for a shared trust file (mirrors `IdentitySlot` dir/dataDir).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GatewayTrustLocation {
    pub dir: Option<String>,
    pub data_dir: Option<String>,
}

/// Persistence backend for [`GatewayTrust`]. Absent on in-memory boundaries.
pub trait GatewayTrustBackend {
    /// Returns a change stamp for the persisted trust state.
    ///
    /// # Errors
    ///
    /// Returns an error if reading metadata fails.
    fn stamp(&self) -> Result<String, String>;

    /// Loads the persisted trust sets.
    ///
    /// # Errors
    ///
    /// Returns an error if the configured location is invalid.
    fn load(&self) -> Result<LoadedGatewayTrust, String>;

    /// Persists the complete trust sets.
    ///
    /// # Errors
    ///
    /// Returns an error if persisting fails.
    fn save(&self, trust: &LoadedGatewayTrust) -> Result<(), String>;
}

/// Standard [`GatewayTrustBackend`] backed by `gateway-trust.json` via [`Host`].
pub struct FileGatewayTrustBackend<'a> {
    host: &'a dyn Host,
    location: &'a GatewayTrustLocation,
}

impl<'a> FileGatewayTrustBackend<'a> {
    #[must_use]
    pub const fn new(host: &'a dyn Host, location: &'a GatewayTrustLocation) -> Self {
        Self { host, location }
    }
}

impl GatewayTrustBackend for FileGatewayTrustBackend<'_> {
    fn stamp(&self) -> Result<String, String> {
        gateway_trust_stamp(
            self.host,
            self.location.dir.as_deref(),
            self.location.data_dir.as_deref(),
        )
    }

    fn load(&self) -> Result<LoadedGatewayTrust, String> {
        load_gateway_trust(
            self.host,
            self.location.dir.as_deref(),
            self.location.data_dir.as_deref(),
        )
    }

    fn save(&self, trust: &LoadedGatewayTrust) -> Result<(), String> {
        save_gateway_trust(
            self.host,
            self.location.dir.as_deref(),
            self.location.data_dir.as_deref(),
            trust,
        )
    }
}

fn push_unique_lower(set: &mut Vec<String>, raw: &str) {
    let lower = raw.to_ascii_lowercase();
    if !set.contains(&lower) {
        set.push(lower);
    }
}

fn remove_lower(set: &mut Vec<String>, raw: &str) {
    let lower = raw.to_ascii_lowercase();
    set.retain(|entry| entry != &lower);
}

fn contains_lower(set: &[String], raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    set.iter().any(|entry| entry == &lower)
}

/// Sans-IO cross-machine gateway trust allowlist and verified-member cache.
#[derive(Clone, Debug, Default)]
pub struct GatewayTrust {
    trusted: Vec<String>,
    trusted_principals: Vec<String>,
    trusted_machines: Vec<String>,
    verified_members: Vec<VerifiedMemberRecord>,
    stamp: Option<String>,
    checked_at: Option<u64>,
}

impl GatewayTrust {
    /// Creates an empty in-memory trust boundary.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a trust boundary and immediately loads from `backend` when present.
    ///
    /// # Errors
    ///
    /// Propagates errors from the persistence backend.
    pub fn with_backend(
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
    ) -> Result<Self, String> {
        let mut me = Self::new();
        if let Some(b) = backend {
            me.load_with_backend(now_ms, b)?;
        }
        Ok(me)
    }

    /// Creates a trust boundary bound to `location` when present via `host`.
    ///
    /// # Errors
    ///
    /// Propagates directory or I/O errors.
    pub fn with_host(
        host: &dyn Host,
        location: Option<&GatewayTrustLocation>,
    ) -> Result<Self, String> {
        let backend = location.map(|loc| FileGatewayTrustBackend::new(host, loc));
        Self::with_backend(
            host.now_ms(),
            backend.as_ref().map(|b| b as &dyn GatewayTrustBackend),
        )
    }

    fn load_with_backend(
        &mut self,
        now_ms: u64,
        backend: &dyn GatewayTrustBackend,
    ) -> Result<(), String> {
        self.checked_at = Some(now_ms);
        self.stamp = Some(backend.stamp()?);
        let loaded = backend.load()?;
        self.trusted.clear();
        self.trusted_principals.clear();
        self.trusted_machines.clear();
        for device in &loaded.devices {
            push_unique_lower(&mut self.trusted, device);
        }
        for principal in &loaded.principals {
            push_unique_lower(&mut self.trusted_principals, principal);
        }
        for machine in &loaded.machines {
            push_unique_lower(&mut self.trusted_machines, machine);
        }
        Ok(())
    }

    fn refresh(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
    ) -> Result<(), String> {
        let Some(b) = backend else {
            return Ok(());
        };
        if let Some(checked) = self.checked_at
            && i128::from(now_ms) - i128::from(checked) < i128::from(TRUST_FILE_RECHECK_INTERVAL_MS)
        {
            return Ok(());
        }
        self.refresh_now(now_ms, b)
    }

    fn refresh_now(
        &mut self,
        now_ms: u64,
        backend: &dyn GatewayTrustBackend,
    ) -> Result<(), String> {
        self.checked_at = Some(now_ms);
        let current = backend.stamp()?;
        if self.stamp.as_deref() != Some(current.as_str()) {
            self.load_with_backend(now_ms, backend)?;
        }
        Ok(())
    }

    fn persist(&mut self, backend: Option<&dyn GatewayTrustBackend>) -> Result<(), String> {
        let Some(b) = backend else {
            return Ok(());
        };
        let trust = LoadedGatewayTrust {
            devices: self.trusted.clone(),
            principals: self.trusted_principals.clone(),
            machines: self.trusted_machines.clone(),
        };
        b.save(&trust)?;
        self.stamp = Some(b.stamp()?);
        Ok(())
    }

    fn issuer_set(&self, kind: GroupKind) -> &[String] {
        match kind {
            GroupKind::Principal => &self.trusted_principals,
            GroupKind::Machine => &self.trusted_machines,
        }
    }

    fn issuer_set_mut(&mut self, kind: GroupKind) -> &mut Vec<String> {
        match kind {
            GroupKind::Principal => &mut self.trusted_principals,
            GroupKind::Machine => &mut self.trusted_machines,
        }
    }

    fn is_verified_member(&self, now_ms: u64, device: &str, kind: GroupKind) -> bool {
        let now_f64 = now_ms as f64;
        self.verified_members
            .iter()
            .find(|m| m.kind == kind && m.device == device)
            .is_some_and(|m| {
                m.expires_at > now_f64 && contains_lower(self.issuer_set(kind), &m.issuer)
            })
    }

    /// Trusts a remote device id (case-insensitive lowercase hex).
    ///
    /// # Errors
    ///
    /// Propagates persistence errors.
    pub fn add(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<(), String> {
        if let Some(b) = backend {
            self.refresh_now(now_ms, b)?;
        }
        push_unique_lower(&mut self.trusted, device_hex);
        self.persist(backend)
    }

    /// Withdraws trust from a device id.
    ///
    /// # Errors
    ///
    /// Propagates persistence errors.
    pub fn remove(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<(), String> {
        if let Some(b) = backend {
            self.refresh_now(now_ms, b)?;
        }
        remove_lower(&mut self.trusted, device_hex);
        self.persist(backend)
    }

    /// Lists all trusted device ids in insertion order.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn list(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
    ) -> Result<Vec<String>, String> {
        self.refresh(now_ms, backend)?;
        Ok(self.trusted.clone())
    }

    /// Whether `device_hex` is directly on the bare-device allowlist.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn is_trusted(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<bool, String> {
        self.refresh(now_ms, backend)?;
        Ok(contains_lower(&self.trusted, device_hex))
    }

    /// Whether `device_hex` is directly trusted or verified through a trusted principal/machine.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn is_reachable(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<bool, String> {
        self.refresh(now_ms, backend)?;
        let key = device_hex.to_ascii_lowercase();
        Ok(contains_lower(&self.trusted, &key)
            || self.is_verified_member(now_ms, &key, GroupKind::Principal)
            || self.is_verified_member(now_ms, &key, GroupKind::Machine))
    }

    /// Whether `device_hex` currently holds a live verified proof from a trusted `kind` issuer.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn is_vouched_by(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
        kind: GroupKind,
    ) -> Result<bool, String> {
        self.refresh(now_ms, backend)?;
        Ok(self.is_verified_member(now_ms, &device_hex.to_ascii_lowercase(), kind))
    }

    /// Records a caller-verified membership proof valid until `expires_at` (epoch ms).
    pub fn note_verified_member(
        &mut self,
        now_ms: u64,
        device_hex: &str,
        voucher: &Voucher,
        expires_at: f64,
    ) {
        let device = device_hex.to_ascii_lowercase();
        let issuer = voucher.issuer.to_ascii_lowercase();
        let now_f64 = now_ms as f64;
        self.verified_members.retain(|m| m.expires_at > now_f64);
        if let Some(existing) = self
            .verified_members
            .iter_mut()
            .find(|m| m.device == device && m.kind == voucher.kind)
        {
            existing.issuer = issuer;
            existing.expires_at = expires_at.max(existing.expires_at);
        } else {
            self.verified_members.push(VerifiedMemberRecord {
                device,
                kind: voucher.kind,
                issuer,
                expires_at: expires_at.max(0.0),
            });
        }
    }

    /// Returns all currently active verified members whose issuer remains trusted.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn list_verified_members(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
    ) -> Result<Vec<VerifiedMember>, String> {
        self.refresh(now_ms, backend)?;
        Ok(self
            .verified_members
            .iter()
            .filter(|m| self.is_verified_member(now_ms, &m.device, m.kind))
            .map(|m| VerifiedMember {
                device: m.device.clone(),
                kind: m.kind,
                issuer: m.issuer.clone(),
            })
            .collect())
    }

    fn add_issuer(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        kind: GroupKind,
        device_hex: &str,
    ) -> Result<(), String> {
        if let Some(b) = backend {
            self.refresh_now(now_ms, b)?;
        }
        push_unique_lower(self.issuer_set_mut(kind), device_hex);
        self.persist(backend)
    }

    fn remove_issuer(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        kind: GroupKind,
        device_hex: &str,
    ) -> Result<(), String> {
        if let Some(b) = backend {
            self.refresh_now(now_ms, b)?;
        }
        let issuer = device_hex.to_ascii_lowercase();
        remove_lower(self.issuer_set_mut(kind), &issuer);
        self.verified_members
            .retain(|m| !(m.kind == kind && m.issuer == issuer));
        self.persist(backend)
    }

    /// Marks a remote user principal id as trusted.
    ///
    /// # Errors
    ///
    /// Propagates persistence errors.
    pub fn add_principal(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<(), String> {
        self.add_issuer(now_ms, backend, GroupKind::Principal, device_hex)
    }

    /// Withdraws trust from a user principal id and forgets its verified members.
    ///
    /// # Errors
    ///
    /// Propagates persistence errors.
    pub fn remove_principal(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<(), String> {
        self.remove_issuer(now_ms, backend, GroupKind::Principal, device_hex)
    }

    /// Returns all trusted principal ids in insertion order.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn list_principals(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
    ) -> Result<Vec<String>, String> {
        self.refresh(now_ms, backend)?;
        Ok(self.trusted_principals.clone())
    }

    /// Whether `device_hex` is trusted as a user principal.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn is_trusted_principal(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<bool, String> {
        self.refresh(now_ms, backend)?;
        Ok(contains_lower(&self.trusted_principals, device_hex))
    }

    /// Marks a remote machine id as trusted.
    ///
    /// # Errors
    ///
    /// Propagates persistence errors.
    pub fn add_machine(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<(), String> {
        self.add_issuer(now_ms, backend, GroupKind::Machine, device_hex)
    }

    /// Withdraws trust from a machine id and forgets its verified members.
    ///
    /// # Errors
    ///
    /// Propagates persistence errors.
    pub fn remove_machine(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        device_hex: &str,
    ) -> Result<(), String> {
        self.remove_issuer(now_ms, backend, GroupKind::Machine, device_hex)
    }

    /// Returns all trusted machine ids in insertion order.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn list_machines(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
    ) -> Result<Vec<String>, String> {
        self.refresh(now_ms, backend)?;
        Ok(self.trusted_machines.clone())
    }

    /// Whether `bearer_hex` is trusted directly or via `root_issuer_hex` on the principal list.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn is_trusted_for(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
        bearer_hex: &str,
        root_issuer_hex: &str,
    ) -> Result<bool, String> {
        Ok(self.is_trusted(now_ms, backend, bearer_hex)?
            || self.is_trusted_principal(now_ms, backend, root_issuer_hex)?)
    }

    /// Whether at least one device, principal, or machine is trusted.
    ///
    /// # Errors
    ///
    /// Propagates backend errors.
    pub fn has_any(
        &mut self,
        now_ms: u64,
        backend: Option<&dyn GatewayTrustBackend>,
    ) -> Result<bool, String> {
        self.refresh(now_ms, backend)?;
        Ok(!self.trusted.is_empty()
            || !self.trusted_principals.is_empty()
            || !self.trusted_machines.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::host::MemoryHost;

    struct CountingBackend<'a> {
        inner: FileGatewayTrustBackend<'a>,
        stamp_calls: Cell<u32>,
    }

    impl<'a> CountingBackend<'a> {
        fn new(host: &'a dyn Host, location: &'a GatewayTrustLocation) -> Self {
            Self {
                inner: FileGatewayTrustBackend::new(host, location),
                stamp_calls: Cell::new(0),
            }
        }
    }

    impl GatewayTrustBackend for CountingBackend<'_> {
        fn stamp(&self) -> Result<String, String> {
            self.stamp_calls.set(self.stamp_calls.get() + 1);
            self.inner.stamp()
        }

        fn load(&self) -> Result<LoadedGatewayTrust, String> {
            self.inner.load()
        }

        fn save(&self, trust: &LoadedGatewayTrust) -> Result<(), String> {
            self.inner.save(trust)
        }
    }

    #[test]
    fn rechecks_at_most_once_per_interval_and_writes_never_clobber() {
        let host = MemoryHost::default();
        let loc = GatewayTrustLocation {
            dir: Some("/trust".to_owned()),
            data_dir: None,
        };
        let counting = CountingBackend::new(&host, &loc);
        let mut reader = GatewayTrust::with_backend(host.now_ms(), Some(&counting)).unwrap();
        let after_init = counting.stamp_calls.get();

        for _ in 0..100 {
            assert!(
                !reader
                    .is_trusted(host.now_ms(), Some(&counting), "aabbcc")
                    .unwrap()
            );
            assert!(!reader.has_any(host.now_ms(), Some(&counting)).unwrap());
        }
        assert_eq!(counting.stamp_calls.get() - after_init, 0);

        let file_backend = FileGatewayTrustBackend::new(&host, &loc);
        let mut writer = GatewayTrust::with_backend(host.now_ms(), Some(&file_backend)).unwrap();
        host.advance_ms(50);
        writer
            .add(host.now_ms(), Some(&file_backend), "AABBCC")
            .unwrap();

        // Within interval: cached view stays false.
        assert!(
            !reader
                .is_trusted(host.now_ms(), Some(&counting), "aabbcc")
                .unwrap()
        );
        assert_eq!(counting.stamp_calls.get() - after_init, 0);

        // Advance past 1s: stamp check sees writer's change and load_with_backend records the fresh stamp.
        host.advance_ms(TRUST_FILE_RECHECK_INTERVAL_MS);
        assert!(
            reader
                .is_trusted(host.now_ms(), Some(&counting), "aabbcc")
                .unwrap()
        );
        assert_eq!(counting.stamp_calls.get() - after_init, 2);

        // Next interval with no external write triggers exactly one stamp check.
        host.advance_ms(TRUST_FILE_RECHECK_INTERVAL_MS);
        for _ in 0..50 {
            assert!(
                reader
                    .is_trusted(host.now_ms(), Some(&counting), "aabbcc")
                    .unwrap()
            );
        }
        assert_eq!(counting.stamp_calls.get() - after_init, 3);

        // Concurrent writer adds ddeeff, reader adds 112233 and preserves ddeeff.
        writer
            .add(host.now_ms(), Some(&file_backend), "ddeeff")
            .unwrap();
        reader
            .add(host.now_ms(), Some(&counting), "112233")
            .unwrap();
        assert_eq!(
            reader.list(host.now_ms(), Some(&counting)).unwrap(),
            vec!["aabbcc", "ddeeff", "112233"]
        );
    }

    #[test]
    fn case_insensitive_file_lookup_and_single_clock_verified_members() {
        let host = MemoryHost::default();
        let loc = GatewayTrustLocation {
            dir: Some("/trust-case".to_owned()),
            data_dir: None,
        };
        save_gateway_trust(
            &host,
            loc.dir.as_deref(),
            None,
            &LoadedGatewayTrust {
                devices: vec!["AABB".to_owned()],
                principals: vec!["CCDD".to_owned()],
                machines: vec!["EEFF".to_owned()],
            },
        )
        .unwrap();

        let backend = FileGatewayTrustBackend::new(&host, &loc);
        let mut trust = GatewayTrust::with_backend(host.now_ms(), Some(&backend)).unwrap();
        assert!(
            trust
                .is_trusted(host.now_ms(), Some(&backend), "aabb")
                .unwrap()
        );
        trust.remove(host.now_ms(), Some(&backend), "aabb").unwrap();
        assert!(
            trust
                .list(host.now_ms(), Some(&backend))
                .unwrap()
                .is_empty()
        );

        let t0 = host.now_ms();
        trust.note_verified_member(
            t0,
            "1122",
            &Voucher {
                kind: GroupKind::Principal,
                issuer: "CCDD".to_owned(),
            },
            (t0 + 10_000) as f64,
        );
        // Never shortens existing window.
        trust.note_verified_member(
            t0,
            "1122",
            &Voucher {
                kind: GroupKind::Principal,
                issuer: "ccdd".to_owned(),
            },
            (t0 + 100) as f64,
        );
        assert!(
            trust
                .is_reachable(t0 + 5_000, Some(&backend), "1122")
                .unwrap()
        );
        assert!(
            !trust
                .is_reachable(t0 + 10_000, Some(&backend), "1122")
                .unwrap()
        );

        // Removing principal forgets verified members so re-adding doesn't revive.
        trust.note_verified_member(
            t0,
            "3344",
            &Voucher {
                kind: GroupKind::Machine,
                issuer: "eeff".to_owned(),
            },
            (t0 + 60_000) as f64,
        );
        trust.remove_machine(t0, Some(&backend), "eeff").unwrap();
        trust.add_machine(t0, Some(&backend), "eeff").unwrap();
        assert!(!trust.is_reachable(t0, Some(&backend), "3344").unwrap());
    }
}
