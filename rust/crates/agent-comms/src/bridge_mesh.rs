//! Shared bootstrap for a bridge's mesh participation (`#523`), mirroring
//! `src/core/bridge-mesh.ts`.

use std::fmt;
use std::sync::Arc;

use agent_comms_core::data_directory::resolve_data_dir;
use agent_comms_core::error_reporting::format_mesh_error;
use agent_comms_core::host::Host as _;
use agent_comms_core::identity::PeerIdentity;
use agent_comms_core::identity_store::{
    IdentitySlot, SlotStore, load_or_create_identity, release_identity_lock,
};
use agent_comms_core::machine_identity::{MachineIdentityOptions, load_or_create_machine_identity};
use agent_comms_core::mesh_node::MeshNodeOptions;
use agent_comms_core::mesh_store_shared::{HUB_URL_ENV_VAR, resolve_hub_url};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::user_identity::{UserIdentityOptions, load_or_create_user_identity};

use crate::OWN_PACKAGE_VERSION;
use crate::mesh::{FIRST_CONTACT_PORT, NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use crate::std_host::StdHost;
use crate::version_check::{VersionDriftChecker, VersionDriftCheckerOptions, VersionFetcher};

/// Selects how [`create_bridge_mesh`] configures the relay hub URL.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BridgeHubUrl {
    /// Resolves `AGENT_COMMS_HUB_URL`, falling back to `DEFAULT_HUB_URL`.
    #[default]
    Default,
    /// Connects to an explicit `ws://` or `wss://` hub URL.
    Custom(String),
    /// Disables automatic hub connection (used by isolated tests).
    Disabled,
}

/// Selects how [`create_bridge_mesh`] configures UDP first-contact presence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BridgeFirstContactPort {
    /// Uses [`FIRST_CONTACT_PORT`] (`19877`).
    #[default]
    Default,
    /// Uses an explicit UDP port (e.g. an OS-assigned ephemeral test port).
    Port(u16),
    /// Disables first-contact UDP presence (e.g. per-session fronted stores sharing a host port).
    Disabled,
}

/// Configuration for [`create_bridge_mesh`] and [`create_bridge_mesh_from_identity`].
#[derive(Clone)]
pub struct BridgeMeshOptions {
    pub coordinator_port: Option<u16>,
    pub hub_url: BridgeHubUrl,
    pub first_contact_port: BridgeFirstContactPort,
    pub enable_gossip_interval: bool,
    pub presence_stale_after_ms: Option<f64>,
    pub presence_readvertise_interval_ms: Option<u64>,
    pub enable_version_check: bool,
    pub version_fetcher: Option<VersionFetcher>,
    pub current_version: Option<String>,
    pub callbacks: NativeMeshCallbacks,
}

impl Default for BridgeMeshOptions {
    fn default() -> Self {
        Self {
            coordinator_port: None,
            hub_url: BridgeHubUrl::Default,
            first_contact_port: BridgeFirstContactPort::Default,
            enable_gossip_interval: true,
            presence_stale_after_ms: None,
            presence_readvertise_interval_ms: None,
            enable_version_check: true,
            version_fetcher: None,
            current_version: None,
            callbacks: NativeMeshCallbacks::default(),
        }
    }
}

impl fmt::Debug for BridgeMeshOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgeMeshOptions")
            .field("coordinator_port", &self.coordinator_port)
            .field("hub_url", &self.hub_url)
            .field("first_contact_port", &self.first_contact_port)
            .field("enable_gossip_interval", &self.enable_gossip_interval)
            .field("presence_stale_after_ms", &self.presence_stale_after_ms)
            .field(
                "presence_readvertise_interval_ms",
                &self.presence_readvertise_interval_ms,
            )
            .field("enable_version_check", &self.enable_version_check)
            .field("has_version_fetcher", &self.version_fetcher.is_some())
            .field("current_version", &self.current_version)
            .finish_non_exhaustive()
    }
}

/// Constructed bridge mesh runtime, persistent identity metadata, and version checker.
#[derive(Clone)]
pub struct BridgeMesh {
    pub node: NativeMeshNode,
    pub slot: IdentitySlot,
    pub owns_lock: bool,
    pub user_principal_id: String,
    pub machine_id: String,
    pub version_checker: Option<Arc<VersionDriftChecker>>,
}

impl fmt::Debug for BridgeMesh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgeMesh")
            .field("peer_id", &self.node.peer_id())
            .field("owns_lock", &self.owns_lock)
            .field("user_principal_id", &self.user_principal_id)
            .field("machine_id", &self.machine_id)
            .field("has_version_checker", &self.version_checker.is_some())
            .finish_non_exhaustive()
    }
}

impl BridgeMesh {
    /// Stops background version checking, shuts down the mesh node cleanly, and releases any
    /// slot identity lock owned by this instance.
    pub async fn shutdown(&self) {
        if let Some(checker) = &self.version_checker {
            checker.stop();
        }
        self.node.shutdown().await;
        if self.owns_lock {
            let _ = release_identity_lock(&StdHost::new(), &self.slot);
        }
    }
}

/// Formats a single line written to stderr when no UI error listener handles a mesh error.
#[must_use]
pub fn format_mesh_error_line(message: &str) -> String {
    format_mesh_error(message)
}

/// Loads or creates the persisted device identity (acquiring the slot lock when free), loads or
/// creates user-principal and machine identities, starts the release drift checker when in a Tokio
/// runtime, and constructs a [`NativeMeshNode`].
///
/// # Errors
///
/// Refuses unusable slot, account, or machine identity files, invalid `AGENT_COMMS_HUB_URL`, or
/// invalid TLS/runtime initialisation. Releases the slot lock if startup fails after locking it.
pub fn create_bridge_mesh(
    slot: &IdentitySlot,
    options: BridgeMeshOptions,
) -> Result<BridgeMesh, String> {
    let host = StdHost::new();
    let mut temp_store = SlotStore::new();
    let identity =
        load_or_create_identity(&mut temp_store, &host, slot).map_err(|e| e.to_string())?;
    let owns_lock = !temp_store.is_ephemeral(&host, slot);
    match build_bridge_mesh(identity, slot, owns_lock, options) {
        Ok(mesh) => {
            if !owns_lock && let Err(err) = mesh.node.mark_slot_ephemeral(slot) {
                if let Some(checker) = &mesh.version_checker {
                    checker.stop();
                }
                return Err(err);
            }
            Ok(mesh)
        }
        Err(err) => {
            if owns_lock {
                let _ = release_identity_lock(&host, slot);
            }
            Err(err)
        }
    }
}

/// Builds a [`BridgeMesh`] from an already-loaded `identity` without touching the slot lock file
/// (`owns_lock = false`). Intended for lock-free fronts serving unbridged slots.
///
/// # Errors
///
/// Fails if account/machine identities, hub URL resolution, or node setup fails.
pub fn create_bridge_mesh_from_identity(
    identity: PeerIdentity,
    slot: &IdentitySlot,
    options: BridgeMeshOptions,
) -> Result<BridgeMesh, String> {
    build_bridge_mesh(identity, slot, false, options)
}

fn build_bridge_mesh(
    identity: PeerIdentity,
    slot: &IdentitySlot,
    owns_lock: bool,
    options: BridgeMeshOptions,
) -> Result<BridgeMesh, String> {
    let host = StdHost::new();
    let account_data_dir = resolve_data_dir(&host, slot.data_dir.as_deref(), None)?;
    let user_identity = load_or_create_user_identity(
        &host,
        Some(&UserIdentityOptions {
            dir: Some(account_data_dir.clone()),
        }),
    )
    .map_err(|e| e.to_string())?;
    let machine_identity = load_or_create_machine_identity(
        &host,
        Some(&MachineIdentityOptions {
            dir: Some(account_data_dir),
        }),
    )
    .map_err(|e| e.to_string())?;

    let user_principal_id = hex_encode_lower(&user_identity.device_id);
    let machine_id = hex_encode_lower(&machine_identity.device_id);

    let hub_url = match options.hub_url {
        BridgeHubUrl::Default => {
            let raw = host.env_var(HUB_URL_ENV_VAR);
            Some(resolve_hub_url(raw.as_deref()).map_err(|e| e.to_string())?)
        }
        BridgeHubUrl::Custom(url) => Some(url),
        BridgeHubUrl::Disabled => None,
    };

    let first_contact_port = match options.first_contact_port {
        BridgeFirstContactPort::Default => Some(FIRST_CONTACT_PORT),
        BridgeFirstContactPort::Port(port) => Some(port),
        BridgeFirstContactPort::Disabled => None,
    };

    let mut node_options = MeshNodeOptions {
        slot: Some(slot.clone()),
        hub_url,
        first_contact_port,
        ..MeshNodeOptions::default()
    };
    if let Some(port) = options.coordinator_port {
        node_options.coordinator_port = port;
    }
    if let Some(stale) = options.presence_stale_after_ms {
        node_options.presence_stale_after_ms = stale;
    }

    let version_checker = if options.enable_version_check {
        let vc_opts = VersionDriftCheckerOptions {
            current_version: options
                .current_version
                .unwrap_or_else(|| OWN_PACKAGE_VERSION.to_owned()),
            fetcher: options.version_fetcher,
            ..VersionDriftCheckerOptions::default()
        };
        let checker = Arc::new(VersionDriftChecker::new(vc_opts).map_err(|e| e.to_string())?);
        if tokio::runtime::Handle::try_current().is_ok() {
            checker.start();
        }
        Some(checker)
    } else {
        None
    };

    let mut cfg = NativeMeshConfig::new(identity);
    cfg.node_options = node_options;
    cfg.enable_gossip_interval = options.enable_gossip_interval;
    if let Some(interval_ms) = options.presence_readvertise_interval_ms {
        cfg.presence_readvertise_interval_ms = interval_ms;
    }
    cfg.user_principal_id = Some(user_principal_id.clone());
    cfg.machine_id = Some(machine_id.clone());
    cfg.version_checker = version_checker.clone();

    let node = match NativeMeshNode::new(cfg, options.callbacks) {
        Ok(node) => node,
        Err(err) => {
            if let Some(checker) = &version_checker {
                checker.stop();
            }
            return Err(err);
        }
    };

    Ok(BridgeMesh {
        node,
        slot: slot.clone(),
        owns_lock,
        user_principal_id,
        machine_id,
        version_checker,
    })
}
