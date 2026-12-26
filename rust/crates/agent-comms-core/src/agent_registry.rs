//! Sans-IO convergent agent registry, gossip self-advert parsing, and presence staleness (`#500`).

use std::collections::{HashMap, HashSet};

use agent_comms_types::errors::CODE_AGENT_NOT_FOUND;
use agent_comms_types::{
    AgentIdentity, AgentStatus, CommsError, MeshStatePatch, Visibility, parse_display_name,
    require_agent_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::known_agents::KnownAgents;

const MS_PER_SECOND: f64 = 1000.0;

/// Validated `agent/self` extension advert received from a peer's gossip directory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedAgentSelfAdvert {
    pub name: String,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribed_rooms: Option<Vec<String>>,
}

/// One device entry exposed by a gossip directory implementing [`KnownDevices`].
#[derive(Clone, Debug, PartialEq)]
pub struct KnownDeviceAdvert {
    pub device_id: String,
    pub advert: Map<String, Value>,
}

/// Read-only view of gossip-discovered devices consumed by [`AgentRegistryCore`].
pub trait KnownDevices {
    fn list_known_devices(&self) -> Vec<KnownDeviceAdvert>;
}

/// Returns whether an agent's details (`cwd`, rooms, tags) were shared rather than withheld
/// through a hub summary.
#[must_use]
pub fn details_shared(agent: &AgentIdentity) -> bool {
    !agent.cwd.is_empty()
}

/// Composite in-memory identity cache key for `(harness, cwd)`.
#[must_use]
pub fn identity_cache_key(harness: &str, cwd: &str) -> String {
    format!("{harness}--{cwd}")
}

fn read_optional_string_field(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    val.as_str().map(|s| Some(s.to_owned())).ok_or(())
}

fn read_optional_number_field(obj: &Map<String, Value>, key: &str) -> Result<Option<f64>, ()> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    val.as_f64().map(Some).ok_or(())
}

fn read_optional_array_strings(
    obj: &Map<String, Value>,
    key: &str,
) -> Result<Option<Vec<String>>, ()> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    let arr = val.as_array().ok_or(())?;
    Ok(Some(
        arr.iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
    ))
}

/// Validates and narrows an untrusted gossiped `agent/self` extension value.
#[must_use]
pub fn parse_agent_self_advert(value: &Value) -> Option<ReceivedAgentSelfAdvert> {
    let obj = value.as_object()?;
    let name = obj.get("name")?.as_str()?;
    if parse_display_name(name).as_deref() != Some(name) {
        return None;
    }
    let harness = obj.get("harness")?.as_str()?;

    let membership = read_optional_string_field(obj, "membership").ok()?;
    let machine = read_optional_string_field(obj, "machine").ok()?;
    let machine_name = read_optional_string_field(obj, "machineName").ok()?;
    let principal_name = read_optional_string_field(obj, "principalName").ok()?;
    let cwd = read_optional_string_field(obj, "cwd").ok()?;
    let pid = read_optional_number_field(obj, "pid").ok()?;
    let started_at = read_optional_string_field(obj, "startedAt").ok()?;
    let tags = read_optional_array_strings(obj, "tags").ok()?;
    let subscribed_rooms = read_optional_array_strings(obj, "subscribedRooms").ok()?;

    Some(ReceivedAgentSelfAdvert {
        name: name.to_owned(),
        harness: harness.to_owned(),
        membership,
        machine,
        machine_name,
        principal_name,
        cwd,
        pid,
        started_at,
        tags,
        subscribed_rooms,
    })
}

/// Resolves presence status from a peer advert's `snapshot-seconds` and `presence/status`.
#[must_use]
pub fn presence_status_for(
    snapshot_seconds: Option<f64>,
    raw_status: Option<&Value>,
    now_ms: f64,
    presence_stale_after_ms: f64,
) -> Option<AgentStatus> {
    if let Some(secs) = snapshot_seconds
        && secs.is_finite()
    {
        let age_ms = now_ms - secs * MS_PER_SECOND;
        if age_ms > presence_stale_after_ms {
            return Some(AgentStatus::Offline);
        }
    }
    match raw_status.and_then(Value::as_str) {
        Some("active") => Some(AgentStatus::Active),
        Some("idle") => Some(AgentStatus::Idle),
        Some("busy") => Some(AgentStatus::Busy),
        Some("offline") => Some(AgentStatus::Offline),
        _ => None,
    }
}

/// Builds a placeholder [`AgentIdentity`] for a gossip-discovered device not registered locally.
#[must_use]
pub fn synthesise_discovered_agent(
    device_id: &str,
    advert: &ReceivedAgentSelfAdvert,
    status: Option<AgentStatus>,
) -> AgentIdentity {
    AgentIdentity {
        id: device_id.to_owned(),
        version: 0.0,
        name: advert.name.clone(),
        harness: advert.harness.clone(),
        cwd: advert.cwd.clone().unwrap_or_default(),
        pid: advert.pid.unwrap_or(0.0),
        started_at: advert.started_at.clone().unwrap_or_default(),
        visibility: Visibility::Visible,
        status: status.unwrap_or(AgentStatus::Active),
        tags: advert.tags.clone().unwrap_or_default(),
        subscribed_rooms: advert.subscribed_rooms.clone().unwrap_or_default(),
    }
}

/// Extracts placeholder [`AgentIdentity`] records from known gossip devices, checking presence staleness.
#[must_use]
pub fn list_discoverable_agents(
    known_devices: &[KnownDeviceAdvert],
    now_ms: f64,
    presence_stale_after_ms: f64,
) -> Vec<AgentIdentity> {
    let mut out = Vec::new();
    for entry in known_devices {
        let Some(candidate_val) = entry.advert.get("agent/self") else {
            continue;
        };
        let Some(advert) = parse_agent_self_advert(candidate_val) else {
            continue;
        };
        let snapshot_seconds = entry.advert.get("snapshot-seconds").and_then(Value::as_f64);
        let status = presence_status_for(
            snapshot_seconds,
            entry.advert.get("presence/status"),
            now_ms,
            presence_stale_after_ms,
        );
        out.push(synthesise_discovered_agent(
            &entry.device_id,
            &advert,
            status,
        ));
    }
    out
}

/// Looks up one agent by ID, preferring `local` and falling back to a gossip-discovered device.
#[must_use]
pub fn select_agent(
    local: Option<&AgentIdentity>,
    known_devices: &[KnownDeviceAdvert],
    now_ms: f64,
    presence_stale_after_ms: f64,
    id: &str,
) -> Option<AgentIdentity> {
    if let Some(known) = local {
        return Some(known.clone());
    }
    list_discoverable_agents(known_devices, now_ms, presence_stale_after_ms)
        .into_iter()
        .find(|candidate| candidate.id == id)
}

/// Lists every agent visible to `requester_id`, appending non-shadowed gossip-discovered agents.
#[must_use]
pub fn select_visible_agents(
    local_agents: &[AgentIdentity],
    known_devices: &[KnownDeviceAdvert],
    now_ms: f64,
    presence_stale_after_ms: f64,
    requester_id: &str,
) -> Vec<AgentIdentity> {
    let mut local_ids: HashSet<&str> = HashSet::with_capacity(local_agents.len());
    let mut result = Vec::new();
    for agent in local_agents {
        local_ids.insert(agent.id.as_str());
        if agent.visibility == Visibility::Ghost && agent.id != requester_id {
            continue;
        }
        result.push(agent.clone());
    }
    for discovered in list_discoverable_agents(known_devices, now_ms, presence_stale_after_ms) {
        if local_ids.contains(discovered.id.as_str()) {
            continue;
        }
        result.push(discovered);
    }
    result
}

/// Input options for [`plan_register_agent`].
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterAgentInput {
    pub name: String,
    pub harness: String,
    pub cwd: String,
    pub pid: f64,
    pub visibility: Visibility,
    pub tags: Vec<String>,
}

/// Mutable patch fields for [`plan_update_agent`].
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpdatePatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub visibility: Option<Visibility>,
    #[serde(default)]
    pub status: Option<AgentStatus>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub pid: Option<f64>,
}

/// Sans-IO outcome for [`plan_update_agent`] before `version` is bumped.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAgentPlan {
    pub updated_agent: AgentIdentity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_change: Option<NameChangeNotice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_change: Option<AgentStatus>,
}

/// Old and new name carried when an update changes the agent's name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NameChangeNotice {
    pub old_name: String,
    pub new_name: String,
}

/// Computes the merged [`AgentIdentity`] and room notifications for `updateAgent`.
///
/// Does not bump `version` yet so callers with an external bump hook can invoke it first.
///
/// # Errors
///
/// Returns `AGENT_NOT_FOUND` if `existing` is `None`, or `INVALID_NAME` if `patch.name` fails
/// validation.
pub fn plan_update_agent(
    existing: Option<&AgentIdentity>,
    id: &str,
    patch: &AgentUpdatePatch,
) -> Result<UpdateAgentPlan, CommsError> {
    let agent = existing
        .ok_or_else(|| CommsError::new(format!("Agent {id} not found"), CODE_AGENT_NOT_FOUND))?;

    let validated_name = match patch.name.as_deref() {
        Some(raw) => Some(require_agent_name(raw)?),
        None => None,
    };

    let old_status = agent.status;
    let old_name = agent.name.clone();
    let mut updated = agent.clone();
    if let Some(ref name) = validated_name {
        updated.name = name.clone();
    }
    if let Some(vis) = patch.visibility {
        updated.visibility = vis;
    }
    if let Some(status) = patch.status {
        updated.status = status;
    }
    if let Some(ref tags) = patch.tags {
        updated.tags = tags.clone();
    }
    if let Some(pid) = patch.pid {
        updated.pid = pid;
    }

    let name_change = validated_name.and_then(|new_name| {
        if new_name != old_name {
            Some(NameChangeNotice { old_name, new_name })
        } else {
            None
        }
    });
    let status_change = patch.status.filter(|&new_status| new_status != old_status);

    Ok(UpdateAgentPlan {
        updated_agent: updated,
        name_change,
        status_change,
    })
}

/// Sans-IO outcome for [`plan_register_agent`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RegisterAgentPlan {
    Create {
        validated_name: String,
        identity_key: String,
        agent: AgentIdentity,
    },
    Update {
        existing_id: String,
        validated_name: String,
    },
}

/// Validates and plans `registerAgent`, routing an already-known `(harness, cwd)` slot to `Update`.
///
/// # Errors
///
/// Returns `INVALID_NAME` when `opts.name` fails agent name validation.
pub fn plan_register_agent(
    opts: &RegisterAgentInput,
    existing_cached_id: Option<&str>,
    peer_id: &str,
    started_at: &str,
) -> Result<RegisterAgentPlan, CommsError> {
    let name = require_agent_name(&opts.name)?;
    if let Some(existing_id) = existing_cached_id {
        return Ok(RegisterAgentPlan::Update {
            existing_id: existing_id.to_owned(),
            validated_name: name,
        });
    }
    let agent = AgentIdentity {
        id: peer_id.to_owned(),
        version: 1.0,
        name: name.clone(),
        harness: opts.harness.clone(),
        cwd: opts.cwd.clone(),
        pid: opts.pid,
        started_at: started_at.to_owned(),
        visibility: opts.visibility,
        status: AgentStatus::Active,
        tags: opts.tags.clone(),
        subscribed_rooms: Vec::new(),
    };
    Ok(RegisterAgentPlan::Create {
        validated_name: name,
        identity_key: identity_cache_key(&opts.harness, &opts.cwd),
        agent,
    })
}

/// Effect emitted by [`AgentRegistryCore`] operations.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentRegistryEffect {
    BroadcastPatch(Box<MeshStatePatch>),
    NotifyRoomsOfNameChange {
        agent_id: String,
        old_name: String,
        new_name: String,
    },
    NotifyRoomsOfStatus {
        agent_id: String,
        status: AgentStatus,
    },
}

/// Full sans-IO agent registry managing local agents and the `(harness, cwd)` identity cache.
#[derive(Clone, Debug, Default)]
pub struct AgentRegistryCore {
    pub agents: KnownAgents,
    pub identity_cache: HashMap<String, String>,
}

impl AgentRegistryCore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn read_identity(&self, harness: &str, cwd: &str) -> Option<&str> {
        self.identity_cache
            .get(&identity_cache_key(harness, cwd))
            .map(String::as_str)
    }

    pub fn write_identity(&mut self, harness: &str, cwd: &str, id: impl Into<String>) {
        self.identity_cache
            .insert(identity_cache_key(harness, cwd), id.into());
    }

    /// Registers a new agent or updates the existing one bound to `(opts.harness, opts.cwd)`.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] if the agent name is invalid or a cached ID is missing from `agents`.
    pub fn register_agent(
        &mut self,
        opts: &RegisterAgentInput,
        peer_id: &str,
        started_at: &str,
    ) -> Result<(AgentIdentity, Vec<AgentRegistryEffect>), CommsError> {
        let cached = self
            .read_identity(&opts.harness, &opts.cwd)
            .map(str::to_owned);
        match plan_register_agent(opts, cached.as_deref(), peer_id, started_at)? {
            RegisterAgentPlan::Update {
                existing_id,
                validated_name,
            } => self.update_agent(
                &existing_id,
                &AgentUpdatePatch {
                    name: Some(validated_name),
                    visibility: Some(opts.visibility),
                    status: Some(AgentStatus::Active),
                    tags: Some(opts.tags.clone()),
                    pid: Some(opts.pid),
                },
            ),
            RegisterAgentPlan::Create {
                identity_key,
                agent,
                ..
            } => {
                self.agents.set(agent.id.clone(), agent.clone());
                self.identity_cache.insert(identity_key, agent.id.clone());
                let effects = vec![AgentRegistryEffect::BroadcastPatch(Box::new(
                    MeshStatePatch::AgentUpsert {
                        agent: agent.clone(),
                    },
                ))];
                Ok((agent, effects))
            }
        }
    }

    /// Updates an existing agent, bumping its version and returning room/mesh effects.
    ///
    /// # Errors
    ///
    /// Returns `AGENT_NOT_FOUND` or `INVALID_NAME`.
    pub fn update_agent(
        &mut self,
        id: &str,
        patch: &AgentUpdatePatch,
    ) -> Result<(AgentIdentity, Vec<AgentRegistryEffect>), CommsError> {
        let mut plan = plan_update_agent(self.agents.get(id), id, patch)?;
        plan.updated_agent.version += 1.0;
        self.agents.set(id, plan.updated_agent.clone());

        let mut effects = vec![AgentRegistryEffect::BroadcastPatch(Box::new(
            MeshStatePatch::AgentUpsert {
                agent: plan.updated_agent.clone(),
            },
        ))];
        if let Some(change) = plan.name_change {
            effects.push(AgentRegistryEffect::NotifyRoomsOfNameChange {
                agent_id: id.to_owned(),
                old_name: change.old_name,
                new_name: change.new_name,
            });
        }
        if let Some(status) = plan.status_change {
            effects.push(AgentRegistryEffect::NotifyRoomsOfStatus {
                agent_id: id.to_owned(),
                status,
            });
        }
        Ok((plan.updated_agent, effects))
    }

    #[must_use]
    pub fn get_agent(
        &self,
        id: &str,
        known_devices: &[KnownDeviceAdvert],
        now_ms: f64,
        presence_stale_after_ms: f64,
    ) -> Option<AgentIdentity> {
        select_agent(
            self.agents.get(id),
            known_devices,
            now_ms,
            presence_stale_after_ms,
            id,
        )
    }

    #[must_use]
    pub fn list_agents(
        &self,
        requester_id: &str,
        known_devices: &[KnownDeviceAdvert],
        now_ms: f64,
        presence_stale_after_ms: f64,
    ) -> Vec<AgentIdentity> {
        let local: Vec<AgentIdentity> = self.agents.values().cloned().collect();
        select_visible_agents(
            &local,
            known_devices,
            now_ms,
            presence_stale_after_ms,
            requester_id,
        )
    }

    pub fn set_agent_offline(&mut self, id: &str, owner_peer_id: &str) -> Vec<AgentRegistryEffect> {
        let plan = plan_set_agent_offline(self.agents.get(id), id, owner_peer_id);
        if !plan.apply {
            return Vec::new();
        }
        let Some(mut updated) = self.agents.get(id).cloned() else {
            return Vec::new();
        };
        updated.status = AgentStatus::Offline;
        updated.version += 1.0;
        self.agents.set(id, updated);

        if plan.broadcast {
            vec![
                AgentRegistryEffect::NotifyRoomsOfStatus {
                    agent_id: id.to_owned(),
                    status: AgentStatus::Offline,
                },
                AgentRegistryEffect::BroadcastPatch(Box::new(MeshStatePatch::AgentOffline {
                    agent_id: id.to_owned(),
                })),
            ]
        } else {
            Vec::new()
        }
    }
}

/// Decision returned by [`plan_set_agent_offline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAgentOfflinePlan {
    pub apply: bool,
    pub broadcast: bool,
}

/// Computes whether setting `id` offline should mutate the record and broadcast offline state.
#[must_use]
pub fn plan_set_agent_offline(
    existing: Option<&AgentIdentity>,
    id: &str,
    owner_peer_id: &str,
) -> SetAgentOfflinePlan {
    let Some(agent) = existing else {
        return SetAgentOfflinePlan {
            apply: false,
            broadcast: false,
        };
    };
    if agent.status == AgentStatus::Offline {
        return SetAgentOfflinePlan {
            apply: false,
            broadcast: false,
        };
    }
    SetAgentOfflinePlan {
        apply: true,
        broadcast: id == owner_peer_id,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::gossip_extensions::{
        DEFAULT_PRESENCE_STALE_AFTER_MS, HUB_HEARTBEAT_INTERVAL_MS,
        PRESENCE_READVERTISE_INTERVAL_MS,
    };

    use super::*;

    fn device_advert(device_id: &str, advert: Value) -> KnownDeviceAdvert {
        KnownDeviceAdvert {
            device_id: device_id.to_owned(),
            advert: advert.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn advert_parsing_and_staleness_boundary() {
        assert!(parse_agent_self_advert(&json!({ "name": "ok", "harness": "pi" })).is_some());
        assert!(
            parse_agent_self_advert(&json!({ "name": " bad", "harness": "pi" })).is_none(),
            "name altered by parseDisplayName must be refused"
        );
        assert!(
            parse_agent_self_advert(&json!({ "name": "a\x1bb", "harness": "pi" })).is_none(),
            "control characters in name must be refused"
        );
        assert!(
            parse_agent_self_advert(&json!({ "name": "ok", "harness": "pi", "cwd": 42 })).is_none(),
            "wrong optional detail type must be refused"
        );

        let now_ms = 1_780_000_000_000.0;
        let stale_ms = DEFAULT_PRESENCE_STALE_AFTER_MS as f64;
        let at_boundary = device_advert(
            "dev-1",
            json!({
                "agent/self": { "name": "peer", "harness": "codex" },
                "snapshot-seconds": (now_ms - stale_ms) / 1000.0,
                "presence/status": "busy"
            }),
        );
        let listed_at_boundary = list_discoverable_agents(&[at_boundary], now_ms, stale_ms);
        assert_eq!(listed_at_boundary.len(), 1);
        assert_eq!(listed_at_boundary[0].status, AgentStatus::Busy);
        assert!(!details_shared(&listed_at_boundary[0]));

        let past_boundary = device_advert(
            "dev-2",
            json!({
                "agent/self": { "name": "peer2", "harness": "codex", "cwd": "/work" },
                "snapshot-seconds": (now_ms - stale_ms - 1.0) / 1000.0,
                "presence/status": "active"
            }),
        );
        let listed_past = list_discoverable_agents(&[past_boundary], now_ms, stale_ms);
        assert_eq!(listed_past[0].status, AgentStatus::Offline);
        assert!(details_shared(&listed_past[0]));
    }

    #[test]
    fn an_agent_known_through_a_hub_survives_one_missed_heartbeat_and_not_two() {
        let status_after = |age_ms: u64| {
            presence_status_for(
                Some(0.0),
                Some(&json!("busy")),
                age_ms as f64,
                DEFAULT_PRESENCE_STALE_AFTER_MS as f64,
            )
        };
        // An unchanged advert is announced at the first tick after a heartbeat is due.
        let latest = |heartbeats: u64| {
            heartbeats * HUB_HEARTBEAT_INTERVAL_MS + PRESENCE_READVERTISE_INTERVAL_MS
        };
        assert_eq!(status_after(latest(1)), Some(AgentStatus::Busy));
        assert_eq!(status_after(latest(2)), Some(AgentStatus::Busy));
        assert_eq!(status_after(latest(3)), Some(AgentStatus::Offline));
    }

    #[test]
    fn register_update_ghost_and_offline_lifecycle() {
        let mut reg = AgentRegistryCore::new();
        let (created, create_fx) = reg
            .register_agent(
                &RegisterAgentInput {
                    name: "alpha".to_owned(),
                    harness: "pi".to_owned(),
                    cwd: "/repo".to_owned(),
                    pid: 100.0,
                    visibility: Visibility::Ghost,
                    tags: vec!["t1".to_owned()],
                },
                "dev-a",
                "2026-01-01T00:00:00.000Z",
            )
            .unwrap();
        assert_eq!(created.id, "dev-a");
        assert_eq!(create_fx.len(), 1);

        // Ghost visible only to self.
        assert!(
            reg.list_agents("someone-else", &[], 0.0, 60_000.0)
                .is_empty()
        );
        assert_eq!(reg.list_agents("dev-a", &[], 0.0, 60_000.0).len(), 1);

        // Re-register updates same slot even with a new peerId passed in.
        let (updated, update_fx) = reg
            .register_agent(
                &RegisterAgentInput {
                    name: "beta".to_owned(),
                    harness: "pi".to_owned(),
                    cwd: "/repo".to_owned(),
                    pid: 101.0,
                    visibility: Visibility::Visible,
                    tags: vec![],
                },
                "ignored-peer-id",
                "2026-01-01T00:00:00.000Z",
            )
            .unwrap();
        assert_eq!(updated.id, "dev-a");
        assert_eq!(updated.version, 2.0);
        assert!(
            update_fx.contains(&AgentRegistryEffect::NotifyRoomsOfNameChange {
                agent_id: "dev-a".to_owned(),
                old_name: "alpha".to_owned(),
                new_name: "beta".to_owned(),
            })
        );

        // Owner goes offline -> emits status + patch.
        let offline_fx = reg.set_agent_offline("dev-a", "dev-a");
        assert_eq!(offline_fx.len(), 2);
        assert!(reg.set_agent_offline("dev-a", "dev-a").is_empty());

        let err = reg
            .update_agent("missing", &AgentUpdatePatch::default())
            .unwrap_err();
        assert_eq!(err.code, CODE_AGENT_NOT_FOUND);
    }
}
