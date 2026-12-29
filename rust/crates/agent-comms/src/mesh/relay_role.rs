//! Coordinator relay role controller (`RelayRole`): chooses the best relay URL via
//! `agent_comms_core::relay_selection::select_relay`, manages the node's `HubLink`, and serves
//! a local/LAN `RelayServer` (with uplink fronting) while eligible AND wanting a hub session. The
//! server outlives an upstream outage, so this machine's other stores wait it out behind the
//! relay and only the coordinator redials the public hub.

use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use agent_comms_core::gossip_directory::RELAY_OFFER_GOSSIP_KEY;
use agent_comms_core::relay_selection::{
    RelayOffer, SelectRelayInput, is_loopback_relay_url, select_relay,
};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;
use wire_mesh_kernel::ports::Identity;

use super::hub_link::{HubLink, HubLinkOptions, HubLinkSession, ShouldConnectFn};
use super::hub_session::{HubSession, HubSessionLinkAdapter};
use super::relay_server::{RelayServer, RelayServerOptions};

pub type KnownAdvertsFn = Arc<dyn Fn() -> Vec<(String, Value)> + Send + Sync>;
pub type ConditionFn = Arc<dyn Fn() -> bool + Send + Sync>;
pub type PeerPredicateFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type NotifyFn = Arc<dyn Fn() + Send + Sync>;
pub type ErrorCallbackFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type LocalNetworksFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Dependencies and timings injected into [`RelayRole`].
pub struct RelayRoleDeps {
    pub listen_host: String,
    pub own_device_hex: String,
    pub wire_identity: Arc<dyn Identity>,
    pub known_adverts: KnownAdvertsFn,
    pub is_machine_local: PeerPredicateFn,
    pub is_reachable: PeerPredicateFn,
    /// Whether this node's machine has no coordinator the node can reach, as while the next one is elected.
    pub awaits_coordinator: ConditionFn,
    /// Whether a peer has told this node of a coordinator of its machine, reachable or not.
    pub knows_of_coordinator: ConditionFn,
    pub readvertise: NotifyFn,
    pub on_error: ErrorCallbackFn,
    pub local_networks: Option<LocalNetworksFn>,
    /// How long a node waits at most for its machine to have a coordinator.
    pub election_wait: Duration,
    /// The same for a node that has been told of a coordinator and only waits for a session to it.
    pub known_coordinator_wait: Duration,
    /// How long a node that has a coordinator waits to hear of its relay before it dials another hub.
    pub machine_relay_wait: Duration,
    pub hub_reconnect_initial_delay_ms: u64,
    pub hub_reconnect_max_delay_ms: u64,
    pub hub_link_poll_interval_ms: u64,
    pub relay_request_timeout_ms: u64,
    pub relay_admission_timeout_ms: u64,
}

#[derive(Default)]
struct RelayRoleState {
    eligible: bool,
    /// Whether the node wants a hub session at all, as `HubLink` last found it.
    hub_wanted: bool,
    /// Whether the node's own session is up on the public hub.
    upstream: bool,
    stopped: bool,
    /// Since when the node has wanted a hub session with no coordinator it can reach.
    without_coordinator_since: Option<Instant>,
    /// Whether the node has been told of a coordinator since then. What it was told may be forgotten before the wait is over.
    told_of_coordinator: bool,
    /// Since when the node has wanted a hub session with no relay on offer from its own machine.
    without_machine_relay_since: Option<Instant>,
    server: Option<Arc<RelayServer>>,
    hub_link: Option<Arc<HubLink>>,
    hub: Option<Arc<HubSession>>,
}

impl RelayRoleState {
    /// Ends every wait of a node for its machine, so that the next one starts anew.
    const fn stop_waiting(&mut self) {
        self.without_coordinator_since = None;
        self.told_of_coordinator = false;
        self.without_machine_relay_since = None;
    }

    /// A node that wants no hub session never gets an uplink, so the clients of its relay would
    /// reach nobody beyond this machine.
    const fn wants_server(&self) -> bool {
        !self.stopped && self.eligible && self.hub_wanted
    }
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

        let wanted_role = Arc::clone(self);
        let should_connect: ShouldConnectFn = Arc::new(move || {
            let wanted = should_connect();
            wanted_role.set_hub_wanted(wanted);
            wanted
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

    /// Current `ws://` URLs offered by the served relay, or `None` when not serving. Without its
    /// upstream the relay is offered to this machine only: a store elsewhere may still reach the
    /// public hub itself.
    #[must_use]
    pub fn offer(&self) -> Option<Vec<String>> {
        let (server, upstream) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (guard.server.clone(), guard.upstream)
        };
        server.map(|s| {
            let mut urls = s.addresses();
            if !upstream {
                urls.retain(|url| is_loopback_relay_url(url));
            }
            urls
        })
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

    /// Computes the next dial URL across `machine` -> `lan` -> `trusted` -> `public`, omitting
    /// any excluded URL per-address except those of a relay on this node's own machine; an eligible coordinator always returns `public_hub_url`. `None` while the node waits to hear of a relay on its own machine.
    #[must_use]
    pub fn select_url(&self, public_hub_url: &str, excluded: &HashSet<String>) -> Option<String> {
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .eligible
        {
            self.stop_awaiting_machine_relay();
            return Some(public_hub_url.to_owned());
        }
        let all_offers = self.collect_offers();
        let is_usable_here = |offer: &RelayOffer| {
            offer.machine_local
                && offer
                    .addresses
                    .iter()
                    .any(|addr| is_loopback_relay_url(addr) && !excluded.contains(addr))
        };
        // While a coordinator is still there and offers its relay, a dial that failed is one to repeat: every node here would otherwise turn to the public hub at the same moment, when the coordinator is busiest. During a handover two coordinators can offer one, and then the relay that has not failed goes first. An offer counts as this machine's only while there is a session to its coordinator.
        let repeats_failed_dial = !all_offers.iter().any(is_usable_here);
        let filtered_offers: Vec<RelayOffer> = all_offers
            .into_iter()
            .filter_map(|mut offer| {
                if !(offer.machine_local && repeats_failed_dial) {
                    offer.addresses.retain(|addr| !excluded.contains(addr));
                }
                if offer.addresses.is_empty() {
                    None
                } else {
                    Some(offer)
                }
            })
            .collect();
        if filtered_offers.iter().any(|offer| offer.machine_local) {
            self.stop_awaiting_machine_relay();
        } else if self.awaits_machine_relay() {
            return None;
        }
        let trusted: Vec<String> = filtered_offers
            .iter()
            .filter(|offer| (self.deps.is_reachable)(&offer.device_hex))
            .map(|offer| offer.device_hex.clone())
            .collect();
        let local_networks = self
            .deps
            .local_networks
            .as_ref()
            .map_or_else(default_local_network_cidrs, |f| Some(f()));
        let selected = select_relay(&SelectRelayInput {
            offers: filtered_offers,
            own: self.deps.own_device_hex.clone(),
            public_hub: public_hub_url.to_owned(),
            trusted,
            local_networks,
        });
        Some(selected.url)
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
        let lost = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.stopped {
                return;
            }
            std::mem::replace(&mut guard.upstream, upstream) && !upstream
        };
        self.spawn_reconcile();
        if lost {
            // The offer to other machines ends with the upstream.
            (self.deps.readvertise)();
        }
    }

    fn set_hub_wanted(self: &Arc<Self>, wanted: bool) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.stopped || guard.hub_wanted == wanted {
                return;
            }
            guard.hub_wanted = wanted;
            guard.stop_waiting();
        }
        self.spawn_reconcile();
    }

    /// Whether a node without a relay on its own machine should hold off dialling another hub, since the relay may only not have been announced to it yet.
    ///
    /// A machine's coordinator starts its relay some time after it takes the role, and every other node there would dial the public hub in between, only to leave it again. The wait therefore starts once there is a coordinator, for whose election the node waits too, but not without end: nothing says that every node hears of one. A node that was told of one waits longer, since that one may only be slow to dial it.
    fn awaits_machine_relay(&self) -> bool {
        let awaits_coordinator = (self.deps.awaits_coordinator)();
        let knows_of_coordinator = (self.deps.knows_of_coordinator)();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if awaits_coordinator {
            guard.without_machine_relay_since = None;
            guard.told_of_coordinator |= knows_of_coordinator;
            let wait = if guard.told_of_coordinator {
                self.deps.known_coordinator_wait
            } else {
                self.deps.election_wait
            };
            return guard
                .without_coordinator_since
                .get_or_insert_with(Instant::now)
                .elapsed()
                < wait;
        }
        guard.without_coordinator_since = None;
        guard.told_of_coordinator = false;
        guard
            .without_machine_relay_since
            .get_or_insert_with(Instant::now)
            .elapsed()
            < self.deps.machine_relay_wait
    }

    fn stop_awaiting_machine_relay(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.stop_waiting();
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
        let (wanted, upstream, existing_server, hub) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.wants_server(),
                guard.upstream,
                guard.server.clone(),
                guard.hub.clone(),
            )
        };

        if wanted {
            if let Some(server) = existing_server {
                if let Some(hub) = hub
                    && upstream
                {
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
                if guard.wants_server() && guard.server.is_none() {
                    guard.server = Some(Arc::clone(&server));
                    (true, guard.hub.clone().filter(|_| guard.upstream))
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

/// Discovers non-internal local interface CIDRs on Linux from `/proc/net/fib_trie`.
/// Returns `None` when netmask information is unavailable on the host OS so `select_relay`
/// preserves pre-filter LAN eligibility instead of falsely demoting local peers.
#[must_use]
pub fn default_local_network_cidrs() -> Option<Vec<String>> {
    #[cfg(target_os = "linux")]
    {
        let trie = std::fs::read_to_string("/proc/net/fib_trie").ok()?;
        Some(parse_linux_fib_trie_cidrs(&trie))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_fib_trie_cidrs(trie: &str) -> Vec<String> {
    use std::net::Ipv4Addr;

    let mut cidrs = Vec::new();
    let mut stack: Vec<(u32, u8)> = Vec::new();
    let mut pending_ip: Option<Ipv4Addr> = None;

    for raw_line in trie.lines() {
        let trimmed = raw_line.trim();
        if trimmed == "Local:" {
            break;
        }
        if trimmed == "Main:" {
            continue;
        }
        let indent = raw_line.len().saturating_sub(raw_line.trim_start().len());
        if let Some(after_branch) = trimmed.strip_prefix("+-- ") {
            let cidr_part = after_branch.split_whitespace().next().unwrap_or("");
            if let Some((ip_s, p_s)) = cidr_part.split_once('/')
                && let (Ok(ip), Ok(prefix)) = (ip_s.parse::<Ipv4Addr>(), p_s.parse::<u8>())
                && prefix <= 32
            {
                let depth = indent / 3;
                stack.truncate(depth);
                stack.push((u32::from(ip), prefix));
            }
            pending_ip = None;
        } else if let Some(after_leaf) = trimmed.strip_prefix("|-- ") {
            pending_ip = after_leaf.trim().parse::<Ipv4Addr>().ok();
        } else if trimmed == "/32 host LOCAL"
            && let Some(local_ip) = pending_ip.take()
            && !local_ip.is_loopback()
            && let Some((_, prefix)) = stack.last().copied()
        {
            let mask = if prefix == 0 {
                0
            } else {
                !0u32 << (32 - u32::from(prefix))
            };
            let net = Ipv4Addr::from(u32::from(local_ip) & mask);
            let formatted = format!("{net}/{prefix}");
            if !cidrs.contains(&formatted) {
                cidrs.push(formatted);
            }
        } else {
            pending_ip = None;
        }
    }
    cidrs
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyIdentity {
        device: wire_mesh_kernel::wire::identity::DeviceId,
        key: wire_mesh_kernel::wire::identity::IdentityKey,
    }

    impl DummyIdentity {
        fn new() -> Self {
            Self {
                device: wire_mesh_kernel::wire::identity::DeviceId([0u8; 32]),
                key: wire_mesh_kernel::wire::identity::IdentityKey {
                    alg: wire_mesh_kernel::wire::identity::IdentityKey::ALG_ED25519,
                    public_key: vec![0u8; 32],
                },
            }
        }
    }

    #[async_trait::async_trait]
    impl wire_mesh_kernel::ports::Identity for DummyIdentity {
        fn device_id(&self) -> &wire_mesh_kernel::wire::identity::DeviceId {
            &self.device
        }

        fn identity_key(&self) -> &wire_mesh_kernel::wire::identity::IdentityKey {
            &self.key
        }

        async fn sign(&self, _data: &[u8]) -> Result<Vec<u8>, wire_mesh_kernel::ports::CoreError> {
            Ok(Vec::new())
        }

        async fn verify(
            &self,
            _key: &wire_mesh_kernel::wire::identity::IdentityKey,
            _message: &[u8],
            _signature: &[u8],
        ) -> Result<bool, wire_mesh_kernel::ports::CoreError> {
            Ok(false)
        }

        fn derive_device_id(
            &self,
            _public_key: &[u8],
        ) -> wire_mesh_kernel::wire::identity::DeviceId {
            wire_mesh_kernel::wire::identity::DeviceId([0u8; 32])
        }
    }

    #[test]
    fn select_url_excludes_per_address_and_applies_local_networks() {
        let peer_hex = "11".repeat(32);
        let offer_val = serde_json::json!({
            agent_comms_core::gossip_directory::RELAY_OFFER_GOSSIP_KEY: [
                "ws://192.168.1.39:36937/",
                "ws://100.123.240.67:36937/"
            ]
        });
        let role = RelayRole::new(RelayRoleDeps {
            listen_host: "127.0.0.1".to_owned(),
            own_device_hex: "00".repeat(32),
            wire_identity: Arc::new(DummyIdentity::new()),
            known_adverts: Arc::new(move || vec![(peer_hex.clone(), offer_val.clone())]),
            is_machine_local: Arc::new(|_| false),
            is_reachable: Arc::new(|_| true),
            awaits_coordinator: Arc::new(|| false),
            knows_of_coordinator: Arc::new(|| false),
            election_wait: Duration::from_secs(60),
            known_coordinator_wait: Duration::from_secs(60),
            readvertise: Arc::new(|| {}),
            on_error: Arc::new(|_| {}),
            local_networks: Some(Arc::new(|| vec!["10.34.16.10/23".to_owned()])),
            machine_relay_wait: Duration::ZERO,
            hub_reconnect_initial_delay_ms: 50,
            hub_reconnect_max_delay_ms: 500,
            hub_link_poll_interval_ms: 50,
            relay_request_timeout_ms: 500,
            relay_admission_timeout_ms: 500,
        });

        let public_hub = "wss://mesh.example.com/";
        assert_eq!(
            role.select_url(public_hub, &HashSet::new()).as_deref(),
            Some("ws://100.123.240.67:36937/")
        );

        let mut excluded = HashSet::new();
        excluded.insert("ws://100.123.240.67:36937/".to_owned());
        assert_eq!(
            role.select_url(public_hub, &excluded).as_deref(),
            Some("ws://192.168.1.39:36937/")
        );

        excluded.insert("ws://192.168.1.39:36937/".to_owned());
        assert_eq!(
            role.select_url(public_hub, &excluded).as_deref(),
            Some(public_hub)
        );
    }

    /// A node on a machine whose coordinators, by device id, offer the relays at `offers`.
    fn node_offered(
        offers: Vec<(String, Vec<&str>)>,
        machine_relay_wait: Duration,
    ) -> Arc<RelayRole> {
        let adverts: Vec<(String, Value)> = offers
            .into_iter()
            .map(|(device, urls)| {
                let advert = serde_json::json!({
                    agent_comms_core::gossip_directory::RELAY_OFFER_GOSSIP_KEY: urls
                });
                (device, advert)
            })
            .collect();
        RelayRole::new(RelayRoleDeps {
            listen_host: "127.0.0.1".to_owned(),
            own_device_hex: "00".repeat(32),
            wire_identity: Arc::new(DummyIdentity::new()),
            known_adverts: Arc::new(move || adverts.clone()),
            is_machine_local: Arc::new(|_| true),
            is_reachable: Arc::new(|_| true),
            awaits_coordinator: Arc::new(|| false),
            knows_of_coordinator: Arc::new(|| false),
            election_wait: Duration::from_secs(60),
            known_coordinator_wait: Duration::from_secs(60),
            readvertise: Arc::new(|| {}),
            on_error: Arc::new(|_| {}),
            local_networks: None,
            machine_relay_wait,
            hub_reconnect_initial_delay_ms: 50,
            hub_reconnect_max_delay_ms: 60_000,
            hub_link_poll_interval_ms: 50,
            relay_request_timeout_ms: 500,
            relay_admission_timeout_ms: 500,
        })
    }

    fn failed(urls: &[&str]) -> HashSet<String> {
        urls.iter().map(|&url| url.to_owned()).collect()
    }

    #[test]
    fn a_node_whose_machine_relay_failed_does_not_turn_to_the_public_hub() {
        let public_hub = "wss://mesh.example.com/";
        let relay = "ws://127.0.0.1:36937/";
        // Only its loopback address makes a relay this machine's own.
        let on_the_network = "ws://192.168.1.39:36937/";
        let wait = Duration::from_millis(20);
        for urls in [vec![relay], vec![relay, on_the_network]] {
            let role = node_offered(vec![("11".repeat(32), urls)], wait);
            for _ in 0..2 {
                assert_eq!(
                    role.select_url(public_hub, &failed(&[relay])).as_deref(),
                    Some(relay)
                );
                std::thread::sleep(2 * wait);
            }
        }
    }

    #[test]
    fn a_node_without_a_coordinator_waits_for_one_before_it_turns_to_the_public_hub() {
        let public_hub = "wss://mesh.example.com/";
        let wait = Duration::from_millis(20);
        let electing = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let role = {
            let electing = Arc::clone(&electing);
            let mut role = node_offered(Vec::new(), wait);
            Arc::get_mut(&mut role)
                .expect("nobody else holds the role")
                .deps
                .awaits_coordinator =
                Arc::new(move || electing.load(std::sync::atomic::Ordering::SeqCst));
            role
        };
        let select = || role.select_url(public_hub, &HashSet::new());
        for _ in 0..2 {
            assert_eq!(select(), None);
            std::thread::sleep(2 * wait);
        }
        electing.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            select(),
            None,
            "the new coordinator has time to start its relay"
        );
        std::thread::sleep(2 * wait);
        assert_eq!(select().as_deref(), Some(public_hub));
    }

    #[test]
    fn a_node_that_never_hears_of_a_coordinator_turns_to_the_public_hub_in_the_end() {
        let public_hub = "wss://mesh.example.com/";
        let wait = Duration::from_millis(20);
        let mut role = node_offered(Vec::new(), Duration::ZERO);
        let deps = &mut Arc::get_mut(&mut role)
            .expect("nobody else holds the role")
            .deps;
        deps.awaits_coordinator = Arc::new(|| true);
        deps.election_wait = wait;
        assert_eq!(role.select_url(public_hub, &HashSet::new()), None);
        std::thread::sleep(2 * wait);
        for _ in 0..2 {
            assert_eq!(
                role.select_url(public_hub, &HashSet::new()).as_deref(),
                Some(public_hub)
            );
        }
    }

    #[test]
    fn a_node_told_of_a_coordinator_waits_longer_for_it_but_not_without_end() {
        let public_hub = "wss://mesh.example.com/";
        let known_coordinator_wait = Duration::from_millis(500);
        // Peers tell of the coordinator once, and what they told is forgotten while the wait goes on.
        let told = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut role = node_offered(Vec::new(), Duration::ZERO);
        let deps = &mut Arc::get_mut(&mut role)
            .expect("nobody else holds the role")
            .deps;
        deps.awaits_coordinator = Arc::new(|| true);
        deps.knows_of_coordinator = {
            let told = Arc::clone(&told);
            Arc::new(move || told.load(std::sync::atomic::Ordering::SeqCst))
        };
        deps.election_wait = Duration::ZERO;
        deps.known_coordinator_wait = known_coordinator_wait;
        let select = || role.select_url(public_hub, &HashSet::new());

        assert_eq!(select(), None);
        told.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(select(), None);
        std::thread::sleep(known_coordinator_wait);
        assert_eq!(select().as_deref(), Some(public_hub));
    }

    #[test]
    fn a_relay_that_has_not_failed_goes_before_one_that_has() {
        let public_hub = "wss://mesh.example.com/";
        let (leaving, taking_over) = ("ws://127.0.0.1:36937/", "ws://127.0.0.1:36938/");
        let role = node_offered(
            vec![
                ("11".repeat(32), vec![leaving]),
                ("22".repeat(32), vec![taking_over]),
            ],
            Duration::ZERO,
        );
        let select = |excluded: &[&str]| role.select_url(public_hub, &failed(excluded));
        assert_eq!(select(&[leaving]).as_deref(), Some(taking_over));
        assert_eq!(select(&[taking_over]).as_deref(), Some(leaving));
        let both = select(&[leaving, taking_over]);
        assert!(
            both.as_deref()
                .is_some_and(|url| url == leaving || url == taking_over),
            "{both:?}"
        );

        let one_with_two = node_offered(
            vec![("11".repeat(32), vec![leaving, taking_over])],
            Duration::ZERO,
        );
        assert_eq!(
            one_with_two
                .select_url(public_hub, &failed(&[leaving]))
                .as_deref(),
            Some(taking_over)
        );
    }

    #[test]
    fn parses_linux_fib_trie_local_subnets() {
        let sample = "\
Main:
  +-- 0.0.0.0/0 3 0 5
     +-- 127.0.0.0/8 2 0 2
        |-- 127.0.0.1
           /32 host LOCAL
     +-- 192.168.0.0/24 2 0 1
        |-- 192.168.0.0
           /24 link UNICAST
        |-- 192.168.0.25
           /32 host LOCAL
Local:
  +-- 192.168.0.0/24 2 0 1
     |-- 192.168.0.25
        /32 host LOCAL
";
        assert_eq!(parse_linux_fib_trie_cidrs(sample), vec!["192.168.0.0/24"]);
    }
}
