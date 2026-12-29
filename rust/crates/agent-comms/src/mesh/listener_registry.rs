//! Listener bookkeeping for the default well-known coordinator listener and
//! operator-registered listeners (`add_listener` / `remove_listener` / `list_listeners`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use agent_comms_core::bind_retry::{
    BECOME_COORDINATOR_BIND_RETRIES, BECOME_COORDINATOR_BIND_RETRY_DELAY_MS,
};
use agent_comms_core::mesh_node::ListenerPolicy;
use agent_comms_core::nanoid::nanoid;
use agent_comms_core::tool_format::ListenerInfoInput;
use wire_mesh_kernel::ports::ListenGuard;

use super::cbor_json::is_addr_in_use_transport_error;
use crate::std_host::StdHost;

/// Length of randomly minted listener IDs, matching TypeScript `LISTENER_ID_LENGTH`.
pub const LISTENER_ID_LENGTH: usize = 8;

/// Public descriptor for a currently active listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListenerInfo {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub policy: ListenerPolicy,
    pub is_default: bool,
}

impl From<&ListenerInfo> for ListenerInfoInput {
    fn from(info: &ListenerInfo) -> Self {
        Self {
            id: info.id.clone(),
            host: info.host.clone(),
            port: f64::from(info.port),
            policy: info.policy.as_str().to_owned(),
            is_default: info.is_default,
        }
    }
}

pub(crate) struct TrackedListener {
    pub guard: Box<dyn ListenGuard>,
    pub policy: ListenerPolicy,
    pub host: String,
    pub port: u16,
    pub is_default: bool,
}

/// Extracts the bound TCP port from a `ListenGuard`'s reported address string.
#[must_use]
pub fn listener_port(guard: &dyn ListenGuard) -> u16 {
    let addr = guard.address();
    if let Ok(parsed) = addr.parse::<SocketAddr>() {
        return parsed.port();
    }
    addr.rsplit(':')
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0)
}

/// Mints an 8-character nanoid listener identifier using OS entropy.
#[must_use]
pub fn mint_listener_id() -> String {
    let host = StdHost::new();
    nanoid(&host, LISTENER_ID_LENGTH).unwrap_or_else(|_| "listener".to_owned())
}

/// Retries an async bind operation across transient `EADDRINUSE` failures when
/// racing to bind the well-known coordinator port.
///
/// # Errors
///
/// Returns `(is_addr_in_use, error_message)` if all retries fail or a non-`EADDRINUSE`
/// error occurs.
pub async fn retry_bind_on_addr_in_use<F, Fut, T>(mut attempt_bind: F) -> Result<T, (bool, String)>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let mut attempt = 0u32;
    loop {
        match attempt_bind().await {
            Ok(val) => return Ok(val),
            Err(err) => {
                let addr_in_use = is_addr_in_use_transport_error(&err);
                if !addr_in_use || attempt >= BECOME_COORDINATOR_BIND_RETRIES {
                    return Err((addr_in_use, err));
                }
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(
                    BECOME_COORDINATOR_BIND_RETRY_DELAY_MS,
                ))
                .await;
            }
        }
    }
}

/// How many times a data dial is attempted before its peer is reported unreachable.
pub const DATA_DIAL_ATTEMPTS: u32 = 3;
/// The pause between two attempts at one data dial, in milliseconds.
pub const DATA_DIAL_RETRY_DELAY_MS: u64 = 100;

/// Runs `attempt_dial` until it succeeds or [`DATA_DIAL_ATTEMPTS`] have failed, returning the last failure.
///
/// # Errors
///
/// The error of the final attempt.
pub async fn retry_dial<F, Fut, T, E>(mut attempt_dial: F) -> Result<T, E>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
{
    for _ in 1..DATA_DIAL_ATTEMPTS {
        if let Ok(value) = attempt_dial().await {
            return Ok(value);
        }
        tokio::time::sleep(Duration::from_millis(DATA_DIAL_RETRY_DELAY_MS)).await;
    }
    attempt_dial().await
}

/// Stores tracked listeners in insertion order alongside the optional default listener ID.
#[derive(Default)]
pub(crate) struct ListenerRegistry {
    order: Vec<String>,
    entries: HashMap<String, TrackedListener>,
    pub default_listener_id: Option<String>,
}

impl ListenerRegistry {
    pub fn insert(&mut self, id: String, tracked: TrackedListener) {
        if tracked.is_default {
            self.default_listener_id = Some(id.clone());
        }
        if !self.entries.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.entries.insert(id, tracked);
    }

    pub fn remove_operator_listener(
        &mut self,
        id: &str,
    ) -> Result<Option<TrackedListener>, String> {
        if self.default_listener_id.as_deref() == Some(id) {
            return Err("Cannot remove the default listener".to_owned());
        }
        let Some(removed) = self.entries.remove(id) else {
            return Ok(None);
        };
        self.order.retain(|entry| entry != id);
        Ok(Some(removed))
    }

    #[must_use]
    pub fn list(&self) -> Vec<ListenerInfo> {
        self.order
            .iter()
            .filter_map(|id| {
                self.entries.get(id).map(|tracked| ListenerInfo {
                    id: id.clone(),
                    host: tracked.host.clone(),
                    port: tracked.port,
                    policy: tracked.policy,
                    is_default: tracked.is_default,
                })
            })
            .collect()
    }

    /// Returns operator-registered `host:port` candidates for gossip self-adverts,
    /// deliberately excluding the default localhost coordinator listener.
    #[must_use]
    pub fn advertised_addresses(&self) -> Vec<String> {
        self.order
            .iter()
            .filter_map(|id| self.entries.get(id))
            .filter(|tracked| !tracked.is_default)
            .map(|tracked| super::cbor_json::format_host_port(&tracked.host, tracked.port))
            .collect()
    }

    pub fn take_all(&mut self) -> Vec<Box<dyn ListenGuard>> {
        self.default_listener_id = None;
        let ids = std::mem::take(&mut self.order);
        ids.into_iter()
            .filter_map(|id| self.entries.remove(&id).map(|t| t.guard))
            .collect()
    }
}
