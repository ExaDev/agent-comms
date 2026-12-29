//! Filesystem-backed `FileStore` over [`Host`] (`#499`), keeping `~/.agents/comms` layout intact.

use std::cell::RefCell;
use std::collections::HashSet;

use agent_comms_types::{
    AgentIdentity, AgentStatus, CODE_AGENT_NOT_FOUND, CODE_NOT_INVITED, CODE_NOT_MEMBER,
    CODE_NOT_OWNER, CODE_ROOM_EXISTS, CODE_ROOM_NOT_FOUND, CommsError, DeliveryEvent, DmMessage,
    MessageDelivery, OrderedMap, Room, RoomMessage, RoomType, StreamingBehavior, Visibility,
    format_iso_timestamp_ms, parse_typed, require_agent_name,
};
use serde::Serialize;
use trilean_json_shape::{Shape, Value};

use crate::comms_store::{
    AgentPatch, CommsStore, CreateRoomOptions, MemberDelivery, RegisterAgentOptions,
    SendRoomMessageOptions, SentDm, SentRoomMessage, StoreError, StoredIdentityRef,
};
use crate::host::{Host, HostErrorKind, dirname_path, join_path};
use crate::nanoid::nanoid;
use crate::ordered_json::to_pretty_json_ecma;
use crate::ordering::compare_code_units;

const AGENT_ID_LENGTH: usize = 8;
const MESSAGE_ID_SUFFIX_LENGTH: usize = 6;

fn slugify_utf16(cwd: &str) -> String {
    let mut out = String::with_capacity(cwd.len());
    for unit in cwd.encode_utf16() {
        if unit <= 0x7f && (unit as u8).is_ascii_alphanumeric() {
            out.push(char::from(unit as u8));
        } else {
            out.push('_');
        }
    }
    out
}

fn recompute_active(joins: &OrderedMap<f64>, leaves: &OrderedMap<f64>) -> Vec<String> {
    let mut out = Vec::new();
    for (id, join_rev) in &joins.0 {
        let leave_rev = leaves.get(id).copied().unwrap_or(0.0);
        if *join_rev > leave_rev {
            out.push(id.clone());
        }
    }
    out
}

fn format_schema_issues(issues: &[agent_comms_types::SchemaIssue]) -> String {
    issues
        .iter()
        .map(|i| i.message.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

fn report_delivery_file_once(
    host: &dyn Host,
    reported: &mut HashSet<String>,
    file_path: &str,
    problem: &str,
) {
    let key = format!("{file_path}\n{problem}");
    if reported.insert(key) {
        host.write_stderr(&format!("agent-comms: {file_path} {problem}\n"));
    }
}

/// Sans-IO path and protocol engine for the legacy `~/.agents/comms` filesystem store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStoreCore {
    pub root: String,
}

impl FileStoreCore {
    /// Creates a [`FileStoreCore`] anchored at `root` (or `<homeDir>/.agents/comms` when `None`).
    ///
    /// # Errors
    ///
    /// Returns an error if `root` is `None` and `host.home_dir()` fails.
    pub fn new(host: &dyn Host, root: Option<String>) -> Result<Self, StoreError> {
        let resolved = match root {
            Some(r) => r,
            None => {
                let home = host.home_dir()?;
                let agents = join_path(host.path_style(), &home, ".agents");
                join_path(host.path_style(), &agents, "comms")
            }
        };
        Ok(Self { root: resolved })
    }

    #[must_use]
    pub fn agent_path(&self, host: &dyn Host, id: &str) -> String {
        let s = host.path_style();
        join_path(
            s,
            &join_path(s, &join_path(s, &self.root, "registry"), "agents"),
            &format!("{id}.json"),
        )
    }

    #[must_use]
    pub fn room_path(&self, host: &dyn Host, id: &str) -> String {
        let s = host.path_style();
        join_path(
            s,
            &join_path(s, &join_path(s, &self.root, "registry"), "rooms"),
            &format!("{id}.json"),
        )
    }

    #[must_use]
    pub fn room_messages_dir(&self, host: &dyn Host, id: &str) -> String {
        let s = host.path_style();
        join_path(s, &join_path(s, &self.root, "rooms"), id)
    }

    #[must_use]
    pub fn dm_dir(&self, host: &dyn Host, a: &str, b: &str) -> String {
        let (first, second) = if compare_code_units(a, b) <= 0 {
            (a, b)
        } else {
            (b, a)
        };
        let s = host.path_style();
        join_path(
            s,
            &join_path(s, &self.root, "dms"),
            &format!("{first}--{second}"),
        )
    }

    #[must_use]
    pub fn delivery_dir(&self, host: &dyn Host, id: &str) -> String {
        let s = host.path_style();
        join_path(s, &join_path(s, &self.root, "delivery"), id)
    }

    #[must_use]
    pub fn identity_path(&self, host: &dyn Host, harness: &str, cwd: &str) -> String {
        let slug = slugify_utf16(cwd);
        let s = host.path_style();
        join_path(
            s,
            &join_path(s, &self.root, "identity"),
            &format!("{harness}--{slug}.json"),
        )
    }

    fn read_json_value(&self, host: &dyn Host, file_path: &str) -> Result<Value, StoreError> {
        let raw = host.read_text(file_path)?;
        serde_json::from_str::<Value>(&raw)
            .map_err(|err| StoreError::InvalidRecord(err.to_string()))
    }

    fn read_typed<T: Shape>(
        &self,
        host: &dyn Host,
        schema_name: &str,
        file_path: &str,
    ) -> Result<T, StoreError> {
        let value = self.read_json_value(host, file_path)?;
        parse_typed::<T>(schema_name, &value)
            .map_err(|issues| StoreError::InvalidRecord(format_schema_issues(&issues)))
    }

    fn write_json_file<T: Serialize>(
        &self,
        host: &dyn Host,
        file_path: &str,
        data: &T,
    ) -> Result<(), StoreError> {
        let dir = dirname_path(host.path_style(), file_path);
        host.mkdir_p(&dir, None)?;
        let encoded =
            to_pretty_json_ecma(data).map_err(|err| StoreError::InvalidRecord(err.to_string()))?;
        host.write_text(file_path, &encoded, None)?;
        Ok(())
    }

    #[must_use]
    pub fn read_identity(
        &self,
        host: &dyn Host,
        harness: &str,
        cwd: &str,
    ) -> Option<StoredIdentityRef> {
        let path = self.identity_path(host, harness, cwd);
        let val = self.read_json_value(host, &path).ok()?;
        let id = val.get("id")?.as_str()?;
        Some(StoredIdentityRef { id: id.to_owned() })
    }

    /// Writes `{ id }` to the non-atomic legacy identity file.
    ///
    /// # Errors
    ///
    /// Propagates host write or mkdir failures.
    pub fn write_identity(
        &self,
        host: &dyn Host,
        harness: &str,
        cwd: &str,
        id: &str,
    ) -> Result<(), StoreError> {
        #[derive(Serialize)]
        struct RefDoc<'a> {
            id: &'a str,
        }
        self.write_json_file(
            host,
            &self.identity_path(host, harness, cwd),
            &RefDoc { id },
        )
    }

    /// Registers a new agent or updates the existing `(harness, cwd)` identity.
    ///
    /// # Errors
    ///
    /// Returns `INVALID_NAME` or host errors.
    pub fn register_agent(
        &self,
        host: &dyn Host,
        opts: RegisterAgentOptions,
    ) -> Result<AgentIdentity, StoreError> {
        let name = require_agent_name(&opts.name)?;
        if let Some(existing) = self.read_identity(host, &opts.harness, &opts.cwd) {
            return self.update_agent(
                host,
                &existing.id,
                AgentPatch {
                    name: Some(name),
                    visibility: Some(opts.visibility),
                    tags: Some(opts.tags),
                    status: Some(AgentStatus::Active),
                    pid: Some(opts.pid),
                },
            );
        }

        let id = nanoid(host, AGENT_ID_LENGTH)?;
        let started_at = format_iso_timestamp_ms(host.now_ms() as i64);
        let agent = AgentIdentity {
            id: id.clone(),
            version: 1.0,
            name,
            harness: opts.harness.clone(),
            cwd: opts.cwd.clone(),
            pid: f64::from(opts.pid),
            started_at,
            visibility: opts.visibility,
            status: AgentStatus::Active,
            tags: opts.tags,
            subscribed_rooms: Vec::new(),
        };
        self.write_json_file(host, &self.agent_path(host, &id), &agent)?;
        self.write_identity(host, &opts.harness, &opts.cwd, &id)?;
        Ok(agent)
    }

    #[must_use]
    pub fn get_agent(&self, host: &dyn Host, id: &str) -> Option<AgentIdentity> {
        self.read_typed::<AgentIdentity>(host, "AgentIdentitySchema", &self.agent_path(host, id))
            .ok()
    }

    /// Updates fields of `id`, bumping version by 1.
    ///
    /// # Errors
    ///
    /// Returns `AGENT_NOT_FOUND`, `INVALID_NAME`, or host write failures.
    pub fn update_agent(
        &self,
        host: &dyn Host,
        id: &str,
        patch: AgentPatch,
    ) -> Result<AgentIdentity, StoreError> {
        let Some(mut agent) = self.get_agent(host, id) else {
            return Err(
                CommsError::new(format!("Agent {id} not found"), CODE_AGENT_NOT_FOUND).into(),
            );
        };
        if let Some(name) = patch.name {
            agent.name = require_agent_name(&name)?;
        }
        if let Some(vis) = patch.visibility {
            agent.visibility = vis;
        }
        if let Some(status) = patch.status {
            agent.status = status;
        }
        if let Some(tags) = patch.tags {
            agent.tags = tags;
        }
        if let Some(pid) = patch.pid {
            agent.pid = f64::from(pid);
        }
        agent.version += 1.0;
        self.write_json_file(host, &self.agent_path(host, id), &agent)?;
        Ok(agent)
    }

    /// Lists all visible agents, surfacing any corrupt agent file (`#32`).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] on corrupt JSON/schema or non-`ENOENT` directory read failures.
    pub fn list_agents(
        &self,
        host: &dyn Host,
        requester_id: &str,
    ) -> Result<Vec<AgentIdentity>, StoreError> {
        let s = host.path_style();
        let dir = join_path(s, &join_path(s, &self.root, "registry"), "agents");
        let files = match host.read_dir(&dir) {
            Ok(f) => f,
            Err(err) if err.kind == HostErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(StoreError::Host(err)),
        };
        let mut agents = Vec::new();
        for file in files {
            if !file.ends_with(".json") {
                continue;
            }
            let file_path = join_path(s, &dir, &file);
            let agent: AgentIdentity = self.read_typed(host, "AgentIdentitySchema", &file_path)?;
            if agent.visibility == Visibility::Ghost && agent.id != requester_id {
                continue;
            }
            agents.push(agent);
        }
        Ok(agents)
    }

    /// Marks `id` offline and bumps its version if present.
    ///
    /// # Errors
    ///
    /// Propagates write errors.
    pub fn set_agent_offline(&self, host: &dyn Host, id: &str) -> Result<(), StoreError> {
        if let Some(mut agent) = self.get_agent(host, id) {
            agent.status = AgentStatus::Offline;
            agent.version += 1.0;
            self.write_json_file(host, &self.agent_path(host, id), &agent)?;
        }
        Ok(())
    }

    /// Creates a room and its messages directory.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_EXISTS` or host write failures.
    pub fn create_room(
        &self,
        host: &dyn Host,
        opts: CreateRoomOptions,
    ) -> Result<Room, StoreError> {
        let id = if opts.r#type == RoomType::Secret {
            format!("_{}", opts.name)
        } else {
            opts.name.clone()
        };
        if self.get_room(host, &id).is_some() {
            return Err(
                CommsError::new(format!("Room {id} already exists"), CODE_ROOM_EXISTS).into(),
            );
        }
        let mut member_joins = OrderedMap::default();
        member_joins.set(opts.owner.clone(), 1.0);
        let room = Room {
            id: id.clone(),
            version: 1.0,
            name: opts.name,
            r#type: opts.r#type,
            owner: opts.owner.clone(),
            created_at: format_iso_timestamp_ms(host.now_ms() as i64),
            description: opts.description,
            members: vec![opts.owner],
            invited: Vec::new(),
            member_joins,
            member_leaves: OrderedMap::default(),
            invited_joins: OrderedMap::default(),
            invited_leaves: OrderedMap::default(),
        };
        self.write_json_file(host, &self.room_path(host, &id), &room)?;
        host.mkdir_p(&self.room_messages_dir(host, &id), None)?;
        Ok(room)
    }

    #[must_use]
    pub fn get_room(&self, host: &dyn Host, id: &str) -> Option<Room> {
        self.read_typed::<Room>(host, "RoomSchema", &self.room_path(host, id))
            .ok()
    }

    #[must_use]
    pub fn list_rooms(&self, host: &dyn Host, requester_id: &str) -> Vec<Room> {
        let s = host.path_style();
        let dir = join_path(s, &join_path(s, &self.root, "registry"), "rooms");
        let Ok(files) = host.read_dir(&dir) else {
            return Vec::new();
        };
        let mut rooms = Vec::new();
        for file in files {
            if !file.ends_with(".json") {
                continue;
            }
            let file_path = join_path(s, &dir, &file);
            let Ok(room) = self.read_typed::<Room>(host, "RoomSchema", &file_path) else {
                return Vec::new();
            };
            if room.r#type == RoomType::Secret && !room.members.iter().any(|m| m == requester_id) {
                continue;
            }
            rooms.push(room);
        }
        rooms
    }

    /// Joins `agent_id` to `room_id`.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_INVITED`, or host errors.
    pub fn join_room(
        &self,
        host: &dyn Host,
        room_id: &str,
        agent_id: &str,
    ) -> Result<Room, StoreError> {
        let Some(mut room) = self.get_room(host, room_id) else {
            return Err(
                CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND).into(),
            );
        };
        if room.r#type != RoomType::Public
            && !room.invited.iter().any(|id| id == agent_id)
            && room.owner != agent_id
            && !room.members.iter().any(|id| id == agent_id)
        {
            return Err(CommsError::new(
                format!("Not invited to room {room_id}"),
                CODE_NOT_INVITED,
            )
            .into());
        }

        room.version += 1.0;
        room.member_joins.set(agent_id.to_owned(), room.version);
        room.invited_leaves.set(agent_id.to_owned(), room.version);
        room.members = recompute_active(&room.member_joins, &room.member_leaves);
        room.invited = recompute_active(&room.invited_joins, &room.invited_leaves);
        self.write_json_file(host, &self.room_path(host, room_id), &room)?;

        if let Some(mut agent) = self.get_agent(host, agent_id)
            && !agent.subscribed_rooms.iter().any(|id| id == room_id)
        {
            agent.subscribed_rooms.push(room_id.to_owned());
            self.write_json_file(host, &self.agent_path(host, agent_id), &agent)?;
        }

        self.deliver_to_members(
            host,
            room_id,
            &DeliveryEvent::MemberJoined {
                id: None,
                room: room_id.to_owned(),
                agent: agent_id.to_owned(),
            },
            agent_id,
        )?;
        Ok(room)
    }

    /// Removes `agent_id` from `room_id`, destroying the room if the owner leaves it empty.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND` or host errors.
    pub fn leave_room(
        &self,
        host: &dyn Host,
        room_id: &str,
        agent_id: &str,
    ) -> Result<(), StoreError> {
        let Some(mut room) = self.get_room(host, room_id) else {
            return Err(
                CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND).into(),
            );
        };
        room.version += 1.0;
        room.member_leaves.set(agent_id.to_owned(), room.version);
        room.members = recompute_active(&room.member_joins, &room.member_leaves);
        self.write_json_file(host, &self.room_path(host, room_id), &room)?;

        if let Some(mut agent) = self.get_agent(host, agent_id) {
            agent.subscribed_rooms.retain(|id| id != room_id);
            self.write_json_file(host, &self.agent_path(host, agent_id), &agent)?;
        }

        self.deliver_to_members(
            host,
            room_id,
            &DeliveryEvent::MemberLeft {
                id: None,
                room: room_id.to_owned(),
                agent: agent_id.to_owned(),
            },
            agent_id,
        )?;

        if room.members.is_empty() && room.owner == agent_id {
            self.destroy_room(host, room_id, agent_id)?;
        }
        Ok(())
    }

    /// Invites `target_id` to `room_id` on behalf of `inviter_id`.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_OWNER`, or host errors.
    pub fn invite_to_room(
        &self,
        host: &dyn Host,
        room_id: &str,
        target_id: &str,
        inviter_id: &str,
    ) -> Result<(), StoreError> {
        let Some(mut room) = self.get_room(host, room_id) else {
            return Err(
                CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND).into(),
            );
        };
        if room.owner != inviter_id {
            return Err(CommsError::new("Only the room owner can invite", CODE_NOT_OWNER).into());
        }
        if !room.invited.iter().any(|id| id == target_id)
            && !room.members.iter().any(|id| id == target_id)
        {
            room.version += 1.0;
            room.invited_joins.set(target_id.to_owned(), room.version);
            room.invited = recompute_active(&room.invited_joins, &room.invited_leaves);
        }
        self.write_json_file(host, &self.room_path(host, room_id), &room)?;

        let inviter = self.get_agent(host, inviter_id);
        self.deliver(
            host,
            target_id,
            &DeliveryEvent::RoomInvite {
                id: None,
                room: room_id.to_owned(),
                room_description: room.description,
                from: inviter_id.to_owned(),
                from_name: inviter
                    .as_ref()
                    .map_or_else(|| inviter_id.to_owned(), |a| a.name.clone()),
                from_cwd: inviter.map_or_else(String::new, |a| a.cwd),
            },
        )
    }

    /// Declines an invitation to `room_id`.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_INVITED`, or host errors.
    pub fn decline_invite(
        &self,
        host: &dyn Host,
        room_id: &str,
        agent_id: &str,
        reason: &str,
    ) -> Result<(), StoreError> {
        let Some(mut room) = self.get_room(host, room_id) else {
            return Err(
                CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND).into(),
            );
        };
        if !room.invited.iter().any(|id| id == agent_id) {
            return Err(CommsError::new(
                format!("Agent {agent_id} was not invited to {room_id}"),
                CODE_NOT_INVITED,
            )
            .into());
        }
        room.version += 1.0;
        room.invited_leaves.set(agent_id.to_owned(), room.version);
        room.invited = recompute_active(&room.invited_joins, &room.invited_leaves);
        self.write_json_file(host, &self.room_path(host, room_id), &room)?;

        let decliner = self.get_agent(host, agent_id);
        self.deliver(
            host,
            &room.owner,
            &DeliveryEvent::InviteDeclined {
                id: None,
                room: room_id.to_owned(),
                agent: agent_id.to_owned(),
                agent_name: decliner.map_or_else(|| agent_id.to_owned(), |a| a.name),
                reason: reason.to_owned(),
            },
        )
    }

    /// Kicks `target_id` from `room_id` on behalf of its owner.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_OWNER`, or host errors.
    pub fn kick_from_room(
        &self,
        host: &dyn Host,
        room_id: &str,
        target_id: &str,
        kicker_id: &str,
    ) -> Result<(), StoreError> {
        let Some(mut room) = self.get_room(host, room_id) else {
            return Err(
                CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND).into(),
            );
        };
        if room.owner != kicker_id {
            return Err(CommsError::new("Only the room owner can kick", CODE_NOT_OWNER).into());
        }
        room.version += 1.0;
        room.member_leaves.set(target_id.to_owned(), room.version);
        room.invited_leaves.set(target_id.to_owned(), room.version);
        room.members = recompute_active(&room.member_joins, &room.member_leaves);
        room.invited = recompute_active(&room.invited_joins, &room.invited_leaves);
        self.write_json_file(host, &self.room_path(host, room_id), &room)
    }

    /// Destroys `room_id` on behalf of its owner.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_OWNER`, or host errors.
    pub fn destroy_room(
        &self,
        host: &dyn Host,
        room_id: &str,
        agent_id: &str,
    ) -> Result<(), StoreError> {
        let Some(room) = self.get_room(host, room_id) else {
            return Err(
                CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND).into(),
            );
        };
        if room.owner != agent_id {
            return Err(CommsError::new("Only the room owner can destroy", CODE_NOT_OWNER).into());
        }
        for member_id in &room.members {
            if let Some(mut member) = self.get_agent(host, member_id) {
                member.subscribed_rooms.retain(|id| id != room_id);
                self.write_json_file(host, &self.agent_path(host, member_id), &member)?;
            }
        }
        let _ = host.unlink(&self.room_path(host, room_id));
        let _ = host.rm_recursive(&self.room_messages_dir(host, room_id));
        Ok(())
    }

    /// Sends a room message and queues deliveries for every other member.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_MEMBER`, or host write failures.
    pub fn send_room_message(
        &self,
        host: &dyn Host,
        room_id: &str,
        from: &str,
        content: &str,
        options: Option<&SendRoomMessageOptions>,
    ) -> Result<SentRoomMessage, StoreError> {
        let Some(room) = self.get_room(host, room_id) else {
            return Err(
                CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND).into(),
            );
        };
        if !room.members.iter().any(|m| m == from) {
            return Err(
                CommsError::new(format!("Not a member of {room_id}"), CODE_NOT_MEMBER).into(),
            );
        }
        let now = host.now_ms();
        let suffix = nanoid(host, MESSAGE_ID_SUFFIX_LENGTH)?;
        let id = format!("{now}-{suffix}");
        let message = RoomMessage {
            id: id.clone(),
            from: from.to_owned(),
            room: room_id.to_owned(),
            content: content.to_owned(),
            timestamp: format_iso_timestamp_ms(now as i64),
            reply_to: options.and_then(|o| o.reply_to.clone()),
            read_by: vec![from.to_owned()],
            streaming_behavior: options.and_then(|o| o.streaming_behavior),
        };
        let msg_dir = self.room_messages_dir(host, room_id);
        host.mkdir_p(&msg_dir, None)?;
        let msg_path = join_path(host.path_style(), &msg_dir, &format!("{id}.json"));
        self.write_json_file(host, &msg_path, &message)?;

        self.deliver_to_members(
            host,
            room_id,
            &DeliveryEvent::RoomMessage {
                message: message.clone(),
            },
            from,
        )?;

        let deliveries = room
            .members
            .into_iter()
            .filter(|m| m != from)
            .map(|member| MemberDelivery {
                member,
                delivery: MessageDelivery::Delivered,
            })
            .collect();
        Ok(SentRoomMessage {
            message,
            deliveries,
        })
    }

    #[must_use]
    pub fn read_room_messages(
        &self,
        host: &dyn Host,
        room_id: &str,
        since: Option<&str>,
    ) -> Vec<RoomMessage> {
        let dir = self.room_messages_dir(host, room_id);
        let Ok(files) = host.read_dir(&dir) else {
            return Vec::new();
        };
        let mut messages = Vec::new();
        for file in files {
            if !file.ends_with(".json") {
                continue;
            }
            let file_path = join_path(host.path_style(), &dir, &file);
            let Ok(msg) = self.read_typed::<RoomMessage>(host, "RoomMessageSchema", &file_path)
            else {
                return Vec::new();
            };
            if since.is_none_or(|s| compare_code_units(&msg.timestamp, s) > 0) {
                messages.push(msg);
            }
        }
        messages.sort_by(
            |a, b| match compare_code_units(&a.timestamp, &b.timestamp) {
                x if x < 0 => std::cmp::Ordering::Less,
                x if x > 0 => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            },
        );
        messages
    }

    /// Sends a direct message and enqueues its delivery event.
    ///
    /// # Errors
    ///
    /// Returns `AGENT_NOT_FOUND` (for missing or ghost recipients) or host errors.
    pub fn send_dm(
        &self,
        host: &dyn Host,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<SentDm, StoreError> {
        if to != from {
            let Some(recipient) = self.get_agent(host, to) else {
                return Err(
                    CommsError::new(format!("Agent {to} not found"), CODE_AGENT_NOT_FOUND).into(),
                );
            };
            if recipient.visibility == Visibility::Ghost {
                return Err(
                    CommsError::new(format!("Cannot DM agent {to}"), CODE_AGENT_NOT_FOUND).into(),
                );
            }
        }
        let now = host.now_ms();
        let suffix = nanoid(host, MESSAGE_ID_SUFFIX_LENGTH)?;
        let id = format!("{now}-{suffix}");
        let message = DmMessage {
            id: id.clone(),
            from: from.to_owned(),
            to: to.to_owned(),
            content: content.to_owned(),
            timestamp: format_iso_timestamp_ms(now as i64),
            read_by: vec![from.to_owned()],
            streaming_behavior,
        };
        let dir = self.dm_dir(host, from, to);
        host.mkdir_p(&dir, None)?;
        let msg_path = join_path(host.path_style(), &dir, &format!("{id}.json"));
        self.write_json_file(host, &msg_path, &message)?;

        self.deliver(
            host,
            to,
            &DeliveryEvent::Dm {
                message: message.clone(),
            },
        )?;
        Ok(SentDm {
            message,
            delivery: MessageDelivery::Delivered,
        })
    }

    /// Enqueues `event` into `agent_id`'s delivery directory.
    ///
    /// # Errors
    ///
    /// Propagates host mkdir/write/RNG errors.
    pub fn deliver(
        &self,
        host: &dyn Host,
        agent_id: &str,
        event: &DeliveryEvent,
    ) -> Result<(), StoreError> {
        let dir = self.delivery_dir(host, agent_id);
        host.mkdir_p(&dir, None)?;
        let now = host.now_ms();
        let suffix = nanoid(host, MESSAGE_ID_SUFFIX_LENGTH)?;
        let file_path = join_path(host.path_style(), &dir, &format!("{now}-{suffix}.json"));
        self.write_json_file(host, &file_path, event)
    }

    /// Drains readable/unlinkable delivery events for `agent_id`, reporting bad files once per `reported` set.
    #[must_use]
    pub fn drain_delivery(
        &self,
        host: &dyn Host,
        agent_id: &str,
        reported: &mut HashSet<String>,
    ) -> Vec<DeliveryEvent> {
        let dir = self.delivery_dir(host, agent_id);
        let Ok(files) = host.read_dir(&dir) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for file in files {
            if !file.ends_with(".json") {
                continue;
            }
            let file_path = join_path(host.path_style(), &dir, &file);
            let Ok(event) =
                self.read_typed::<DeliveryEvent>(host, "DeliveryEventSchema", &file_path)
            else {
                report_delivery_file_once(
                    host,
                    reported,
                    &file_path,
                    "is not a readable delivery event; it was left in place",
                );
                continue;
            };
            if host.unlink(&file_path).is_err() {
                report_delivery_file_once(
                    host,
                    reported,
                    &file_path,
                    "could not be removed; its event was not returned",
                );
                continue;
            }
            events.push(event);
        }
        events.sort_by(|a, b| {
            let ta = match a {
                DeliveryEvent::RoomMessage { message } => message.timestamp.as_str(),
                DeliveryEvent::Dm { message } => message.timestamp.as_str(),
                _ => "",
            };
            let tb = match b {
                DeliveryEvent::RoomMessage { message } => message.timestamp.as_str(),
                DeliveryEvent::Dm { message } => message.timestamp.as_str(),
                _ => "",
            };
            match compare_code_units(ta, tb) {
                x if x < 0 => std::cmp::Ordering::Less,
                x if x > 0 => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            }
        });
        events
    }

    fn deliver_to_members(
        &self,
        host: &dyn Host,
        room_id: &str,
        event: &DeliveryEvent,
        exclude_agent: &str,
    ) -> Result<(), StoreError> {
        let Some(room) = self.get_room(host, room_id) else {
            return Ok(());
        };
        for member_id in &room.members {
            if member_id != exclude_agent {
                self.deliver(host, member_id, event)?;
            }
        }
        Ok(())
    }

    /// Creates the five store directories.
    ///
    /// # Errors
    ///
    /// Propagates host mkdir failures.
    pub fn init(&self, host: &dyn Host) -> Result<(), StoreError> {
        let s = host.path_style();
        let registry = join_path(s, &self.root, "registry");
        for dir in [
            join_path(s, &registry, "agents"),
            join_path(s, &registry, "rooms"),
            join_path(s, &self.root, "rooms"),
            join_path(s, &self.root, "dms"),
            join_path(s, &self.root, "delivery"),
        ] {
            host.mkdir_p(&dir, None)?;
        }
        Ok(())
    }
}

/// [`CommsStore`] implementation binding a [`FileStoreCore`] to a `&dyn Host`.
pub struct FileStore<'a> {
    core: FileStoreCore,
    host: &'a dyn Host,
    reported_delivery_files: RefCell<HashSet<String>>,
}

impl<'a> FileStore<'a> {
    /// Creates a [`FileStore`] backed by `host`.
    ///
    /// # Errors
    ///
    /// Returns an error if `root` is `None` and `host.home_dir()` fails.
    pub fn new(host: &'a dyn Host, root: Option<String>) -> Result<Self, StoreError> {
        Ok(Self {
            core: FileStoreCore::new(host, root)?,
            host,
            reported_delivery_files: RefCell::new(HashSet::new()),
        })
    }

    #[must_use]
    pub fn root(&self) -> &str {
        &self.core.root
    }

    #[must_use]
    pub fn agent_path(&self, id: &str) -> String {
        self.core.agent_path(self.host, id)
    }

    #[must_use]
    pub fn room_path(&self, id: &str) -> String {
        self.core.room_path(self.host, id)
    }

    #[must_use]
    pub fn room_messages_dir(&self, id: &str) -> String {
        self.core.room_messages_dir(self.host, id)
    }

    #[must_use]
    pub fn dm_dir(&self, a: &str, b: &str) -> String {
        self.core.dm_dir(self.host, a, b)
    }

    #[must_use]
    pub fn delivery_dir(&self, id: &str) -> String {
        self.core.delivery_dir(self.host, id)
    }

    #[must_use]
    pub fn identity_path(&self, harness: &str, cwd: &str) -> String {
        self.core.identity_path(self.host, harness, cwd)
    }
}

impl CommsStore for FileStore<'_> {
    fn read_identity(
        &self,
        harness: &str,
        cwd: &str,
    ) -> Result<Option<StoredIdentityRef>, StoreError> {
        Ok(self.core.read_identity(self.host, harness, cwd))
    }

    fn write_identity(&self, harness: &str, cwd: &str, id: &str) -> Result<(), StoreError> {
        self.core.write_identity(self.host, harness, cwd, id)
    }

    fn register_agent(&self, opts: RegisterAgentOptions) -> Result<AgentIdentity, StoreError> {
        self.core.register_agent(self.host, opts)
    }

    fn get_agent(&self, id: &str) -> Result<Option<AgentIdentity>, StoreError> {
        Ok(self.core.get_agent(self.host, id))
    }

    fn update_agent(&self, id: &str, patch: AgentPatch) -> Result<AgentIdentity, StoreError> {
        self.core.update_agent(self.host, id, patch)
    }

    fn list_agents(&self, requester_id: &str) -> Result<Vec<AgentIdentity>, StoreError> {
        self.core.list_agents(self.host, requester_id)
    }

    fn set_agent_offline(&self, id: &str) -> Result<(), StoreError> {
        self.core.set_agent_offline(self.host, id)
    }

    fn create_room(&self, opts: CreateRoomOptions) -> Result<Room, StoreError> {
        self.core.create_room(self.host, opts)
    }

    fn get_room(&self, id: &str) -> Result<Option<Room>, StoreError> {
        Ok(self.core.get_room(self.host, id))
    }

    fn list_rooms(&self, requester_id: &str) -> Result<Vec<Room>, StoreError> {
        Ok(self.core.list_rooms(self.host, requester_id))
    }

    fn join_room(&self, room_id: &str, agent_id: &str) -> Result<Room, StoreError> {
        self.core.join_room(self.host, room_id, agent_id)
    }

    fn leave_room(&self, room_id: &str, agent_id: &str) -> Result<(), StoreError> {
        self.core.leave_room(self.host, room_id, agent_id)
    }

    fn invite_to_room(
        &self,
        room_id: &str,
        target_id: &str,
        inviter_id: &str,
    ) -> Result<(), StoreError> {
        self.core
            .invite_to_room(self.host, room_id, target_id, inviter_id)
    }

    fn decline_invite(
        &self,
        room_id: &str,
        agent_id: &str,
        reason: &str,
    ) -> Result<(), StoreError> {
        self.core
            .decline_invite(self.host, room_id, agent_id, reason)
    }

    fn kick_from_room(
        &self,
        room_id: &str,
        target_id: &str,
        kicker_id: &str,
    ) -> Result<(), StoreError> {
        self.core
            .kick_from_room(self.host, room_id, target_id, kicker_id)
    }

    fn destroy_room(&self, room_id: &str, agent_id: &str) -> Result<(), StoreError> {
        self.core.destroy_room(self.host, room_id, agent_id)
    }

    fn send_room_message(
        &self,
        room_id: &str,
        from: &str,
        content: &str,
        options: Option<&SendRoomMessageOptions>,
    ) -> Result<SentRoomMessage, StoreError> {
        self.core
            .send_room_message(self.host, room_id, from, content, options)
    }

    fn read_room_messages(
        &self,
        room_id: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, StoreError> {
        Ok(self.core.read_room_messages(self.host, room_id, since))
    }

    fn send_dm(
        &self,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<SentDm, StoreError> {
        self.core
            .send_dm(self.host, from, to, content, streaming_behavior)
    }

    fn deliver(&self, agent_id: &str, event: &DeliveryEvent) -> Result<(), StoreError> {
        self.core.deliver(self.host, agent_id, event)
    }

    fn drain_delivery(&self, agent_id: &str) -> Result<Vec<DeliveryEvent>, StoreError> {
        let mut reported = self.reported_delivery_files.borrow_mut();
        Ok(self.core.drain_delivery(self.host, agent_id, &mut reported))
    }

    fn init(&self) -> Result<(), StoreError> {
        self.core.init(self.host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostError, MemoryHost};

    #[test]
    fn json_format_utf16_slug_and_dm_dir_sorting() {
        let host = MemoryHost::default();
        let store = FileStore::new(&host, None).unwrap();
        assert_eq!(store.root(), "/home/test/.agents/comms");

        // Surrogate pair U+1F680 emits two underscores matching JS /[^a-zA-Z0-9]/g.
        assert_eq!(
            store.identity_path("pi", "/tmp/🚀/x"),
            "/home/test/.agents/comms/identity/pi--_tmp____x.json"
        );

        // Astral UTF-16 ordering: U+10000 (lead 0xD800) < U+E000 (0xE000).
        let dm = store.dm_dir("\u{E000}", "\u{10000}");
        assert_eq!(dm, "/home/test/.agents/comms/dms/\u{10000}--\u{E000}");

        let a = store
            .register_agent(RegisterAgentOptions {
                name: "alice".to_owned(),
                harness: "pi".to_owned(),
                cwd: "/tmp/a".to_owned(),
                pid: 42,
                visibility: Visibility::Visible,
                tags: vec![],
            })
            .unwrap();
        let raw_agent = host.read_text(&store.agent_path(&a.id)).unwrap();
        assert!(!raw_agent.ends_with('\n'));
        assert!(raw_agent.contains("\"version\": 1,\n"));
        assert!(raw_agent.contains("\"pid\": 42,\n"));
        assert_eq!(
            host.file_snapshot(&store.agent_path(&a.id)).unwrap().mode,
            0o644
        );
    }

    #[test]
    fn rooms_crdt_corrupt_agent_and_drain_delivery_resilience() {
        let host = MemoryHost::default();
        let store = FileStore::new(&host, Some("/store".to_owned())).unwrap();
        store.init().unwrap();
        assert!(store.list_agents("who").unwrap().is_empty());

        let owner = store
            .register_agent(RegisterAgentOptions {
                name: "owner".to_owned(),
                harness: "pi".to_owned(),
                cwd: "/p".to_owned(),
                pid: 1,
                visibility: Visibility::Visible,
                tags: vec![],
            })
            .unwrap();
        let invitee = store
            .register_agent(RegisterAgentOptions {
                name: "inv".to_owned(),
                harness: "cc".to_owned(),
                cwd: "/i".to_owned(),
                pid: 2,
                visibility: Visibility::Visible,
                tags: vec![],
            })
            .unwrap();

        store
            .create_room(CreateRoomOptions {
                name: "room".to_owned(),
                r#type: RoomType::Public,
                owner: owner.id.clone(),
                description: "desc".to_owned(),
            })
            .unwrap();
        store
            .invite_to_room("room", &invitee.id, &owner.id)
            .unwrap();
        store.join_room("room", &invitee.id).unwrap();
        let sent = store
            .send_room_message("room", &owner.id, "hello", None)
            .unwrap();
        assert_eq!(sent.deliveries.len(), 1);
        assert_eq!(store.read_room_messages("room", None).unwrap().len(), 1);

        // Corrupt delivery + unlink error are reported once and healthy events still drain.
        let deliv_dir = store.delivery_dir(&invitee.id);
        let poison = join_path(host.path_style(), &deliv_dir, "0-poison.json");
        host.write_text(&poison, "{not json", None).unwrap();
        let stuck_evt = DeliveryEvent::MemberJoined {
            id: None,
            room: "room".to_owned(),
            agent: "other".to_owned(),
        };
        let stuck = join_path(host.path_style(), &deliv_dir, "1-stuck.json");
        host.write_text(&stuck, &to_pretty_json_ecma(&stuck_evt).unwrap(), None)
            .unwrap();
        host.set_unlink_error(&stuck, Some(HostError::other("busy")));

        let drained = store.drain_delivery(&invitee.id).unwrap();
        assert_eq!(drained.len(), 2); // invite + message
        let _ = store.drain_delivery(&invitee.id).unwrap();
        let stderr = host.stderr_lines();
        assert_eq!(
            stderr
                .iter()
                .filter(|l| l.contains("0-poison.json"))
                .count(),
            1
        );
        assert_eq!(
            stderr.iter().filter(|l| l.contains("1-stuck.json")).count(),
            1
        );

        // Corrupt agent record surfaces from list_agents (#32).
        let stale = join_path(host.path_style(), "/store/registry/agents", "stale.json");
        host.write_text(&stale, r#"{"id":"stale"}"#, None).unwrap();
        assert!(store.list_agents("any").is_err());
    }
}
