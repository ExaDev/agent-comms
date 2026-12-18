//! Shared bridge startup lifecycle: agent registration/recovery, per-cwd project room
//! provisioning, and delivery-queue draining (`bridge.ts`, `#511`).

use agent_comms_types::{AgentStatus, CommsError, DeliveryEvent, RoomType, Visibility};
use serde::{Deserialize, Serialize};

use crate::bridge_pure::format_delivery_event;
use crate::comms_store::{
    AgentPatch, AsyncCommsStore, CreateRoomOptions, RegisterAgentOptions, StoreError,
};
use crate::host::{PathStyle, basename_path};
use crate::room_path::{owner_named_room_path, slug_room_name};

/// Derived naming and path plan for a working directory's project room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRoomPlan {
    pub local_name: String,
    pub room_id: String,
    pub description: String,
}

/// Options accepted by [`ensure_registered`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnsureRegisteredOptions<'a> {
    pub harness: &'a str,
    pub cwd: &'a str,
    pub pid: u32,
    pub default_name: &'a str,
    pub visibility: Option<Visibility>,
    pub tags: Vec<String>,
    pub path_style: PathStyle,
}

/// Result returned by [`ensure_registered`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistrationResult {
    pub agent_id: String,
    pub is_new: bool,
}

/// Computes the project-room local slug, owner-rooted path, and description for `cwd`.
///
/// Refuses working directories whose basename produces an empty slug (such as `"/"`, `""`, or
/// `"C:\\"`), propagating [`CommsError`] (`INVALID_NAME`).
///
/// # Errors
///
/// Returns [`CommsError`] if `cwd`'s basename fails [`slug_room_name`] or `agent_id` fails
/// [`owner_named_room_path`].
pub fn plan_project_room(
    style: PathStyle,
    agent_id: &str,
    cwd: &str,
) -> Result<ProjectRoomPlan, CommsError> {
    let base = basename_path(style, cwd);
    let local_name = slug_room_name(&base)?;
    let room_id = owner_named_room_path(agent_id, &local_name)?;
    Ok(ProjectRoomPlan {
        local_name,
        room_id,
        description: format!("Project room for {cwd}"),
    })
}

/// Formats drained [`DeliveryEvent`] items into human-readable lines for bridge injection.
#[must_use]
pub fn drain_and_format_events(events: &[DeliveryEvent]) -> Vec<String> {
    events.iter().map(format_delivery_event).collect()
}

/// Ensures the owner-rooted project room for `cwd` exists and `agent_id` is joined to it.
///
/// # Errors
///
/// Returns [`StoreError`] if `cwd` has no valid project-room slug or any store operation fails.
pub async fn ensure_project_room<S: AsyncCommsStore + ?Sized>(
    store: &S,
    agent_id: &str,
    cwd: &str,
    style: PathStyle,
) -> Result<String, StoreError> {
    let plan = plan_project_room(style, agent_id, cwd)?;
    if let Some(existing) = store.get_room(&plan.room_id).await? {
        if !existing.members.iter().any(|m| m == agent_id) {
            store.join_room(&plan.room_id, agent_id).await?;
        }
        return Ok(plan.room_id);
    }

    store
        .create_room(CreateRoomOptions {
            name: plan.local_name,
            r#type: RoomType::Public,
            owner: agent_id.to_owned(),
            description: plan.description,
        })
        .await?;
    Ok(plan.room_id)
}

/// Recovers an existing `(harness, cwd)` identity or registers a fresh agent, and provisions its
/// project room.
///
/// # Errors
///
/// Propagates [`StoreError`] from initialisation, registration, update, or project-room creation.
pub async fn ensure_registered<S: AsyncCommsStore + ?Sized>(
    store: &S,
    opts: EnsureRegisteredOptions<'_>,
) -> Result<RegistrationResult, StoreError> {
    store.init().await?;

    if let Some(identity) = store.read_identity(opts.harness, opts.cwd).await? {
        store
            .update_agent(
                &identity.id,
                AgentPatch {
                    status: Some(AgentStatus::Active),
                    pid: Some(opts.pid),
                    ..Default::default()
                },
            )
            .await?;
        ensure_project_room(store, &identity.id, opts.cwd, opts.path_style).await?;
        return Ok(RegistrationResult {
            agent_id: identity.id,
            is_new: false,
        });
    }

    let agent = store
        .register_agent(RegisterAgentOptions {
            name: opts.default_name.to_owned(),
            harness: opts.harness.to_owned(),
            cwd: opts.cwd.to_owned(),
            pid: opts.pid,
            visibility: opts.visibility.unwrap_or(Visibility::Visible),
            tags: opts.tags,
        })
        .await?;
    ensure_project_room(store, &agent.id, opts.cwd, opts.path_style).await?;
    Ok(RegistrationResult {
        agent_id: agent.id,
        is_new: true,
    })
}

/// Drains `agent_id`'s queued delivery events and formats each line.
///
/// # Errors
///
/// Propagates [`StoreError`] from `drain_delivery`.
pub async fn drain_and_format<S: AsyncCommsStore + ?Sized>(
    store: &S,
    agent_id: &str,
) -> Result<Vec<String>, StoreError> {
    let events = store.drain_delivery(agent_id).await?;
    Ok(drain_and_format_events(&events))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use agent_comms_types::{AgentIdentity, CODE_INVALID_NAME, DmMessage, OrderedMap, Room};

    use super::*;
    use crate::comms_store::{CommsStore, StoredIdentityRef, SyncCommsStore};
    use crate::file_store::FileStore;
    use crate::host::MemoryHost;
    use crate::wire_mesh_bridge::block_on_ready;

    struct MeshLikeStore {
        peer_id: String,
        inner: FileStore<'static>,
        identity: RefCell<Option<AgentIdentity>>,
        rooms: RefCell<OrderedMap<Room>>,
        deliveries: RefCell<Vec<DeliveryEvent>>,
        inited: RefCell<bool>,
    }

    impl MeshLikeStore {
        fn new(peer_id: String, file_store: FileStore<'static>) -> Self {
            Self {
                peer_id,
                inner: file_store,
                identity: RefCell::new(None),
                rooms: RefCell::new(OrderedMap::default()),
                deliveries: RefCell::new(Vec::new()),
                inited: RefCell::new(false),
            }
        }
    }

    #[async_trait::async_trait(?Send)]
    impl AsyncCommsStore for MeshLikeStore {
        async fn read_identity(
            &self,
            _harness: &str,
            _cwd: &str,
        ) -> Result<Option<StoredIdentityRef>, StoreError> {
            Ok(self
                .identity
                .borrow()
                .as_ref()
                .map(|a| StoredIdentityRef { id: a.id.clone() }))
        }

        async fn write_identity(
            &self,
            _harness: &str,
            _cwd: &str,
            _id: &str,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        async fn register_agent(
            &self,
            opts: RegisterAgentOptions,
        ) -> Result<AgentIdentity, StoreError> {
            let agent = AgentIdentity {
                id: self.peer_id.clone(),
                name: opts.name,
                harness: opts.harness,
                cwd: opts.cwd,
                pid: f64::from(opts.pid),
                started_at: "2026-02-02T00:00:00.000Z".to_owned(),
                status: AgentStatus::Active,
                visibility: opts.visibility,
                subscribed_rooms: vec![],
                tags: opts.tags,
                version: 1.0,
            };
            *self.identity.borrow_mut() = Some(agent.clone());
            Ok(agent)
        }

        async fn get_agent(&self, id: &str) -> Result<Option<AgentIdentity>, StoreError> {
            Ok(self.identity.borrow().clone().filter(|a| a.id == id))
        }

        async fn update_agent(
            &self,
            _id: &str,
            patch: AgentPatch,
        ) -> Result<AgentIdentity, StoreError> {
            let mut slot = self.identity.borrow_mut();
            let agent = slot.as_mut().expect("registered");
            if let Some(status) = patch.status {
                agent.status = status;
            }
            if let Some(pid) = patch.pid {
                agent.pid = f64::from(pid);
            }
            agent.version += 1.0;
            Ok(agent.clone())
        }

        async fn list_agents(&self, requester_id: &str) -> Result<Vec<AgentIdentity>, StoreError> {
            self.inner.list_agents(requester_id)
        }

        async fn set_agent_offline(&self, _id: &str) -> Result<(), StoreError> {
            if let Some(agent) = self.identity.borrow_mut().as_mut() {
                agent.status = AgentStatus::Offline;
            }
            Ok(())
        }

        async fn create_room(&self, opts: CreateRoomOptions) -> Result<Room, StoreError> {
            let room_id = owner_named_room_path(&opts.owner, &opts.name)?;
            let room = Room {
                id: room_id.clone(),
                name: opts.name,
                r#type: opts.r#type,
                owner: opts.owner.clone(),
                created_at: "2026-02-02T00:00:00.000Z".to_owned(),
                description: opts.description,
                members: vec![opts.owner],
                invited: vec![],
                member_joins: OrderedMap::default(),
                member_leaves: OrderedMap::default(),
                invited_joins: OrderedMap::default(),
                invited_leaves: OrderedMap::default(),
                version: 1.0,
            };
            self.rooms.borrow_mut().set(room_id, room.clone());
            Ok(room)
        }

        async fn get_room(&self, id: &str) -> Result<Option<Room>, StoreError> {
            Ok(self.rooms.borrow().get(id).cloned())
        }

        async fn list_rooms(&self, _requester_id: &str) -> Result<Vec<Room>, StoreError> {
            Ok(self.rooms.borrow().iter().map(|(_, r)| r.clone()).collect())
        }

        async fn join_room(&self, room_id: &str, agent_id: &str) -> Result<Room, StoreError> {
            let mut map = self.rooms.borrow_mut();
            let room = map.get_mut(room_id).expect("room exists");
            if !room.members.iter().any(|m| m == agent_id) {
                room.members.push(agent_id.to_owned());
            }
            Ok(room.clone())
        }

        async fn leave_room(&self, _room_id: &str, _agent_id: &str) -> Result<(), StoreError> {
            Ok(())
        }

        async fn invite_to_room(
            &self,
            _room_id: &str,
            _target_id: &str,
            _inviter_id: &str,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        async fn decline_invite(
            &self,
            _room_id: &str,
            _agent_id: &str,
            _reason: &str,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        async fn kick_from_room(
            &self,
            _room_id: &str,
            _target_id: &str,
            _kicker_id: &str,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        async fn destroy_room(&self, _room_id: &str, _agent_id: &str) -> Result<(), StoreError> {
            Ok(())
        }

        async fn send_room_message(
            &self,
            room_id: &str,
            from: &str,
            content: &str,
            options: Option<&crate::comms_store::SendRoomMessageOptions>,
        ) -> Result<crate::comms_store::SentRoomMessage, StoreError> {
            self.inner
                .send_room_message(room_id, from, content, options)
        }

        async fn read_room_messages(
            &self,
            room_id: &str,
            since: Option<&str>,
        ) -> Result<Vec<agent_comms_types::RoomMessage>, StoreError> {
            self.inner.read_room_messages(room_id, since)
        }

        async fn send_dm(
            &self,
            from: &str,
            to: &str,
            content: &str,
            streaming_behavior: Option<agent_comms_types::StreamingBehavior>,
        ) -> Result<crate::comms_store::SentDm, StoreError> {
            self.inner.send_dm(from, to, content, streaming_behavior)
        }

        async fn deliver(&self, _agent_id: &str, event: &DeliveryEvent) -> Result<(), StoreError> {
            self.deliveries.borrow_mut().push(event.clone());
            Ok(())
        }

        async fn drain_delivery(&self, _agent_id: &str) -> Result<Vec<DeliveryEvent>, StoreError> {
            Ok(std::mem::take(&mut *self.deliveries.borrow_mut()))
        }

        async fn init(&self) -> Result<(), StoreError> {
            *self.inited.borrow_mut() = true;
            Ok(())
        }
    }

    #[test]
    fn plan_project_room_refuses_unsluggable_working_dirs() {
        let valid_agent = "aa".repeat(32);
        for bad_cwd in ["", "/", "///", "/tmp/!!!", r"C:\"] {
            let style = if bad_cwd.starts_with("C:") {
                PathStyle::Windows
            } else {
                PathStyle::Posix
            };
            let err =
                plan_project_room(style, &valid_agent, bad_cwd).expect_err("must refuse bad cwd");
            assert_eq!(err.code, CODE_INVALID_NAME, "cwd={bad_cwd:?}");
        }

        let plan =
            plan_project_room(PathStyle::Posix, &valid_agent, "/work/my app").expect("valid cwd");
        assert_eq!(plan.local_name, "my-app");
        assert_eq!(plan.room_id, format!("{valid_agent}/my-app"));
        assert_eq!(plan.description, "Project room for /work/my app");
    }

    #[test]
    fn ensure_registered_creates_then_recovers_identity_and_drains_events() {
        let host = Box::leak(Box::new(MemoryHost::new("/home/test", "box", 101)));
        let file_store = FileStore::new(host, None).expect("file store");
        let peer_id = "bb".repeat(32);
        let store = MeshLikeStore::new(peer_id.clone(), file_store);

        let first = block_on_ready(ensure_registered(
            &store,
            EnsureRegisteredOptions {
                harness: "pi",
                cwd: "/home/test/repo-alpha",
                pid: 101,
                default_name: "alpha",
                visibility: None,
                tags: vec!["rust".to_owned()],
                path_style: PathStyle::Posix,
            },
        ))
        .expect("ready")
        .expect("first register");
        assert!(first.is_new);
        assert_eq!(first.agent_id, peer_id);

        let room = block_on_ready(store.get_room(&format!("{peer_id}/repo-alpha")))
            .expect("ready")
            .expect("get_room")
            .expect("project room created");
        assert!(room.members.contains(&first.agent_id));
        assert_eq!(room.description, "Project room for /home/test/repo-alpha");

        // Second call recovers the existing identity and updates pid/status idempotently.
        block_on_ready(store.set_agent_offline(&first.agent_id))
            .expect("ready")
            .expect("set offline");
        let second = block_on_ready(ensure_registered(
            &store,
            EnsureRegisteredOptions {
                harness: "pi",
                cwd: "/home/test/repo-alpha",
                pid: 202,
                default_name: "beta",
                visibility: None,
                tags: vec![],
                path_style: PathStyle::Posix,
            },
        ))
        .expect("ready")
        .expect("second recover");
        assert!(!second.is_new);
        assert_eq!(second.agent_id, first.agent_id);

        let updated = block_on_ready(store.get_agent(&first.agent_id))
            .expect("ready")
            .expect("get_agent")
            .expect("agent exists");
        assert_eq!(updated.status, AgentStatus::Active);
        assert!((updated.pid - 202.0).abs() < f64::EPSILON);

        // Also confirm SyncCommsStore refuses unsluggable dirs on init.
        let sync_host = MemoryHost::new("/home/test", "box2", 102);
        let sync_fs = FileStore::new(&sync_host, None).expect("sync fs");
        let sync_wrapper = SyncCommsStore(&sync_fs);
        let err = block_on_ready(ensure_project_room(
            &sync_wrapper,
            &peer_id,
            "/",
            PathStyle::Posix,
        ))
        .expect("ready")
        .expect_err("slash cwd refused");
        assert_eq!(err.code(), Some(CODE_INVALID_NAME));

        // Deliver and drain an event via drain_and_format.
        block_on_ready(store.deliver(
            &first.agent_id,
            &DeliveryEvent::Dm {
                message: DmMessage {
                    id: "dm-1".to_owned(),
                    from: "peer-1".to_owned(),
                    to: first.agent_id.clone(),
                    content: "hello".to_owned(),
                    timestamp: "2026-02-02T00:00:00.000Z".to_owned(),
                    read_by: vec![],
                    streaming_behavior: None,
                },
            },
        ))
        .expect("ready")
        .expect("deliver");
        let lines = block_on_ready(drain_and_format(&store, &first.agent_id))
            .expect("ready")
            .expect("drain");
        assert_eq!(lines, vec!["[DM from peer-1]: hello"]);
        let empty = block_on_ready(drain_and_format(&store, &first.agent_id))
            .expect("ready")
            .expect("second drain");
        assert!(empty.is_empty());
    }
}
