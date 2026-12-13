//! Coordinator relay role controller (`RelayRole`): chooses the best relay URL via
//! `agent_comms_core::relay_selection::select_relay`, manages the node's `HubLink`, and serves
//! a local/LAN `RelayServer` (with uplink fronting) only while eligible AND upstream-connected
//! (`src/core/relay-role.ts`, `#516`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};

use agent_comms_core::gossip_directory::RELAY_OFFER_GOSSIP_KEY;
use agent_comms_core::relay_selection::{RelayOffer, SelectRelayInput, select_relay};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;
use wire_mesh_core::ports::Identity;

use super::hub_link::{HubLink, HubLinkOptions, HubLinkSession, ShouldConnectFn};
use super::hub_session::{HubSession, HubSessionLinkAdapter};
use super::relay_server::{RelayServer, RelayServerOptions};

pub type KnownAdvertsFn = Arc<dyn Fn() -> Vec<(String, Value)> + Send + Sync>;
pub type PeerPredicateFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type NotifyFn = Arc<dyn Fn() + Send + Sync>;
pub type ErrorCallbackFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Dependencies and timings injected into [`RelayRole`].
pub struct RelayRoleDeps {
    pub listen_host: String,
    pub own_device_hex: String,
    pub wire_identity: Arc<dyn Identity>,
    pub known_adverts: KnownAdvertsFn,
    pub is_machine_local: PeerPredicateFn,
    pub is_reachable: PeerPredicateFn,
    pub readvertise: NotifyFn,
    pub on_error: ErrorCallbackFn,
    pub hub_reconnect_initial_delay_ms: u64,
    pub hub_reconnect_max_delay_ms: u64,
    pub hub_link_poll_interval_ms: u64,
    pub relay_request_timeout_ms: u64,
    pub relay_admission_timeout_ms: u64,
}

#[derive(Default)]
struct RelayRoleState {
    eligible: bool,
    upstream: bool,
    stopped: bool,
    server: Option<Arc<RelayServer>>,
    hub_link: Option<Arc<HubLink>>,
    hub: Option<Arc<HubSession>>,
}

/// Controls this node's hub selection and coordinator relay serving lifecycle.
pub struct RelayRole {
    deps: RelayRoleDeps,
    state: StdMutex<RelayRoleState>,
    reconcile_gate: Arc<AsyncMutex<()>>,
}

impl RelayRole {
    /// Creates an idle [`RelayRole`] with `eligible = false`.
    #[must_use]
    pub fn new(deps: RelayRoleDeps) -> Arc<Self> {
        Arc::new(Self {
            deps,
            state: StdMutex::new(RelayRoleState::default()),
            reconcile_gate: Arc::new(AsyncMutex::new(())),
        })
    }

    /// Starts maintaining the node's hub session over the best-ranked relay with `public_hub_url`
    /// as fallback and upstream. Idempotent on subsequent calls.
    pub fn join_hub(
        self: &Arc<Self>,
        hub: Arc<HubSession>,
        public_hub_url: String,
        should_connect: ShouldConnectFn,
    ) {
        self.join_hub_with_timings(
            hub,
            public_hub_url,
            should_connect,
            self.deps.hub_reconnect_initial_delay_ms,
            self.deps.hub_reconnect_max_delay_ms,
            self.deps.hub_link_poll_interval_ms,
        );
    }

    /// Variant of [`Self::join_hub`] allowing caller-supplied backoff/poll timings (useful in tests).
    pub fn join_hub_with_timings(
        self: &Arc<Self>,
        hub: Arc<HubSession>,
        public_hub_url: String,
        should_connect: ShouldConnectFn,
        initial_delay_ms: u64,
        max_delay_ms: u64,
        poll_interval_ms: u64,
    ) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.hub_link.is_some() || guard.stopped {
            return;
        }
        let link_session: Arc<dyn HubLinkSession> =
            Arc::new(HubSessionLinkAdapter(Arc::clone(&hub)));

        let select_role = Arc::clone(self);
        let select_public = public_hub_url.clone();
        let select_url = Arc::new(move |excluded: &HashSet<String>| {
            select_role.select_url(&select_public, excluded)
        });

        let connected_role = Arc::clone(self);
        let connected_public = public_hub_url;
        let readvertise_cb = Arc::clone(&self.deps.readvertise);
        let on_connected = Arc::new(move |connected_url: &str| {
            connected_role.set_upstream(connected_url == connected_public);
            (readvertise_cb)();
        });

        let disconnected_role = Arc::clone(self);
        let on_disconnected = Arc::new(move || {
            disconnected_role.set_upstream(false);
        });

        let on_error = Arc::clone(&self.deps.on_error);

        let link = HubLink::new(HubLinkOptions {
            hub: link_session,
            select_url,
            should_connect,
            on_connected,
            on_disconnected,
            on_error,
            initial_delay_ms,
            max_delay_ms,
            poll_interval_ms,
        });
        guard.hub = Some(hub);
        guard.hub_link = Some(Arc::clone(&link));
        drop(guard);
        link.start();
    }

    /// Wakes `HubLink` to re-evaluate `should_connect` and `select_url` immediately.
    pub fn reconsider_hub(&self) {
        let link = {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .hub_link
                .clone()
        };
        if let Some(link) = link {
            link.reconsider();
        }
    }

    /// Current `ws://` URLs offered by the served relay, or `None` when not serving.
    #[must_use]
    pub fn offer(&self) -> Option<Vec<String>> {
        let server = {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .server
                .clone()
        };
        server.map(|s| s.addresses())
    }

    /// Total WebSocket clients connected to the served relay (`0` when not serving).
    #[must_use]
    pub fn served_connection_count(&self) -> usize {
        let server = {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .server
                .clone()
        };
        server.map_or(0, |s| s.connection_count())
    }

    /// Routable clients registered on the served relay (`0` when not serving).
    #[must_use]
    pub fn routable_client_count(&self) -> usize {
        let server = {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .server
                .clone()
        };
        server.map_or(0, |s| s.routable_client_count())
    }

    /// Updates coordinator eligibility, reconciles relay serving, and wakes `HubLink` so an
    /// eligible coordinator moves straight back to `public_hub_url`.
    pub fn set_eligible(self: &Arc<Self>, eligible: bool) {
        let link = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.stopped {
                return;
            }
            guard.eligible = eligible;
            guard.hub_link.clone()
        };
        self.spawn_reconcile();
        if let Some(link) = link {
            link.reconsider();
        }
    }

    /// Computes the next dial URL across `machine` -> `lan` -> `trusted` -> `public`, skipping
    /// any offer that includes an excluded URL; an eligible coordinator always returns `public_hub_url`.
    #[must_use]
    pub fn select_url(&self, public_hub_url: &str, excluded: &HashSet<String>) -> String {
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .eligible
        {
            return public_hub_url.to_owned();
        }
        let all_offers = self.collect_offers();
        let filtered_offers: Vec<RelayOffer> = all_offers
            .into_iter()
            .filter(|offer| offer.addresses.iter().all(|addr| !excluded.contains(addr)))
            .collect();
        let trusted: Vec<String> = filtered_offers
            .iter()
            .filter(|offer| (self.deps.is_reachable)(&offer.device_hex))
            .map(|offer| offer.device_hex.clone())
            .collect();
        select_relay(&SelectRelayInput {
            offers: filtered_offers,
            own: self.deps.own_device_hex.clone(),
            public_hub: public_hub_url.to_owned(),
            trusted,
        })
        .url
    }

    /// Stops `HubLink`, detaches uplink, and shuts down any served `RelayServer`.
    pub async fn stop(self: &Arc<Self>) {
        let link = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.stopped = true;
            guard.eligible = false;
            guard.upstream = false;
            guard.hub_link.clone()
        };
        if let Some(link) = link {
            link.stop().await;
        }
        self.reconcile_once().await;
    }

    fn set_upstream(self: &Arc<Self>, upstream: bool) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.stopped {
                return;
            }
            guard.upstream = upstream;
        }
        self.spawn_reconcile();
    }

    fn collect_offers(&self) -> Vec<RelayOffer> {
        let adverts = (self.deps.known_adverts)();
        let mut offers = Vec::new();
        for (device_hex, raw_advert) in adverts {
            let Some(addresses) = read_relay_offer(&raw_advert) else {
                continue;
            };
            offers.push(RelayOffer {
                machine_local: (self.deps.is_machine_local)(&device_hex),
                device_hex,
                addresses,
            });
        }
        offers
    }

    fn front_clients(&self, hub: &Arc<HubSession>, server: &Arc<RelayServer>) {
        if hub.has_uplink() {
            return;
        }
        let srv = Arc::clone(server);
        if hub.attach_uplink(move |raw| srv.attach_uplink(raw)) {
            (self.deps.readvertise)();
        }
    }

    fn spawn_reconcile(self: &Arc<Self>) {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            me.reconcile_once().await;
        });
    }

    async fn reconcile_once(&self) {
        let _gate = self.reconcile_gate.lock().await;
        let (wanted, existing_server, hub) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let wanted = !guard.stopped && guard.eligible && guard.upstream;
            (wanted, guard.server.clone(), guard.hub.clone())
        };

        if wanted {
            if let Some(server) = existing_server {
                if let Some(hub) = hub {
                    self.front_clients(&hub, &server);
                }
                return;
            }

            let is_local = Arc::clone(&self.deps.is_machine_local);
            let is_reach = Arc::clone(&self.deps.is_reachable);
            let is_admitted = Arc::new(move |hex: &str| is_local(hex) || is_reach(hex));
            let opts = RelayServerOptions {
                host: self.deps.listen_host.clone(),
                identity: Arc::clone(&self.deps.wire_identity),
                is_admitted,
                on_error: Arc::clone(&self.deps.on_error),
                request_timeout_ms: self.deps.relay_request_timeout_ms,
                admission_timeout_ms: self.deps.relay_admission_timeout_ms,
            };
            let server = match RelayServer::start(opts).await {
                Ok(srv) => srv,
                Err(err) => {
                    (self.deps.on_error)(&err);
                    return;
                }
            };

            let (keep, current_hub) = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let still_wanted = !guard.stopped && guard.eligible && guard.upstream;
                if still_wanted && guard.server.is_none() {
                    guard.server = Some(Arc::clone(&server));
                    (true, guard.hub.clone())
                } else {
                    (false, None)
                }
            };
            if keep {
                if let Some(hub) = current_hub {
                    self.front_clients(&hub, &server);
                }
                (self.deps.readvertise)();
            } else {
                server.stop().await;
            }
        } else if let Some(server) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.server.take()
        } {
            if let Some(hub) = hub {
                hub.detach_uplink();
            }
            (self.deps.readvertise)();
            server.stop().await;
        }
    }
}

fn read_relay_offer(raw_advert: &Value) -> Option<Vec<String>> {
    let arr = raw_advert
        .as_object()?
        .get(RELAY_OFFER_GOSSIP_KEY)?
        .as_array()?;
    if arr.is_empty() {
        return None;
    }
    let mut urls = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str()?;
        if s.is_empty() {
            return None;
        }
        urls.push(s.to_owned());
    }
    Some(urls)
}
