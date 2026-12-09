//! Abstract [`CommsStore`] trait and supporting store types (`#499`).

use std::fmt;

use agent_comms_types::{
    AgentIdentity, AgentStatus, CommsError, DeliveryEvent, DmMessage, MessageDelivery, Room,
    RoomMessage, RoomType, StreamingBehavior, Visibility,
};

use crate::host::HostError;

/// Stored identity handle (`{ id }`) written by [`CommsStore::write_identity`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredIdentityRef {
    pub id: String,
}

/// Parameters for registering an agent in a [`CommsStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterAgentOptions {
    pub name: String,
    pub harness: String,
    pub cwd: String,
    pub pid: u32,
    pub visibility: Visibility,
    pub tags: Vec<String>,
}

/// Mutable fields passed to [`CommsStore::update_agent`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentPatch {
    pub name: Option<String>,
    pub visibility: Option<Visibility>,
    pub status: Option<AgentStatus>,
    pub tags: Option<Vec<String>>,
    pub pid: Option<u32>,
}

/// Parameters for creating a room in a [`CommsStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateRoomOptions {
    pub name: String,
    pub r#type: RoomType,
    pub owner: String,
    pub description: String,
}

/// Optional settings when sending a room message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendRoomMessageOptions {
    pub reply_to: Option<String>,
    pub streaming_behavior: Option<StreamingBehavior>,
    pub durable: Option<bool>,
}

/// Per-member delivery outcome reported for a room message send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberDelivery {
    pub member: String,
    pub delivery: MessageDelivery,
}

/// Room message together with per-recipient delivery outcomes.
#[derive(Clone, Debug, PartialEq)]
pub struct SentRoomMessage {
    pub message: RoomMessage,
    pub deliveries: Vec<MemberDelivery>,
}

/// Direct message together with recipient delivery outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct SentDm {
    pub message: DmMessage,
    pub delivery: MessageDelivery,
}

/// Error surfaced by [`CommsStore`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    Comms(CommsError),
    Host(HostError),
    InvalidRecord(String),
}

impl StoreError {
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Comms(err) => Some(&err.code),
            Self::Host(err) => err.code.as_deref(),
            Self::InvalidRecord(_) => None,
        }
    }
}

impl From<CommsError> for StoreError {
    fn from(err: CommsError) -> Self {
        Self::Comms(err)
    }
}

impl From<HostError> for StoreError {
    fn from(err: HostError) -> Self {
        Self::Host(err)
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Comms(err) => err.fmt(f),
            Self::Host(err) => err.fmt(f),
            Self::InvalidRecord(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for StoreError {}

/// Synchronous sans-IO trait mirroring TypeScript `CommsStore`.
pub trait CommsStore {
    /// Reads the stored `{ id }` identity file for `(harness, cwd)`, if present and valid.
    ///
    /// # Errors
    ///
    /// Propagates store errors.
    fn read_identity(
        &self,
        harness: &str,
        cwd: &str,
    ) -> Result<Option<StoredIdentityRef>, StoreError>;

    /// Writes the `{ id }` identity file for `(harness, cwd)`.
    ///
    /// # Errors
    ///
    /// Propagates host I/O or serialisation errors.
    fn write_identity(&self, harness: &str, cwd: &str, id: &str) -> Result<(), StoreError>;

    /// Registers a new agent or updates the existing `(harness, cwd)` identity.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Comms`] for invalid names or [`StoreError::Host`] on I/O failures.
    fn register_agent(&self, opts: RegisterAgentOptions) -> Result<AgentIdentity, StoreError>;

    /// Looks up an agent by id, returning `None` if absent or unreadable.
    ///
    /// # Errors
    ///
    /// Propagates store errors.
    fn get_agent(&self, id: &str) -> Result<Option<AgentIdentity>, StoreError>;

    /// Updates mutable fields of an existing agent and bumps its version.
    ///
    /// # Errors
    ///
    /// Returns `AGENT_NOT_FOUND` or `INVALID_NAME` via [`StoreError::Comms`].
    fn update_agent(&self, id: &str, patch: AgentPatch) -> Result<AgentIdentity, StoreError>;

    /// Lists all visible agents (and the requester even if ghost).
    ///
    /// # Errors
    ///
    /// Surfaces corrupt agent records or directory errors (other than missing registry dir).
    fn list_agents(&self, requester_id: &str) -> Result<Vec<AgentIdentity>, StoreError>;

    /// Marks `id` offline and bumps its version if present.
    ///
    /// # Errors
    ///
    /// Propagates host write failures.
    fn set_agent_offline(&self, id: &str) -> Result<(), StoreError>;

    /// Creates a room and initialises its messages directory.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_EXISTS` or host write failures.
    fn create_room(&self, opts: CreateRoomOptions) -> Result<Room, StoreError>;

    /// Looks up a room by id, returning `None` if absent or unreadable.
    ///
    /// # Errors
    ///
    /// Propagates store errors.
    fn get_room(&self, id: &str) -> Result<Option<Room>, StoreError>;

    /// Lists non-secret rooms plus secret rooms containing `requester_id`.
    ///
    /// # Errors
    ///
    /// Propagates store errors.
    fn list_rooms(&self, requester_id: &str) -> Result<Vec<Room>, StoreError>;

    /// Joins `agent_id` to `room_id`, subscribing the agent and notifying other members.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_INVITED`, or host errors.
    fn join_room(&self, room_id: &str, agent_id: &str) -> Result<Room, StoreError>;

    /// Removes `agent_id` from `room_id` and destroys the room if its owner leaves it empty.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND` or host errors.
    fn leave_room(&self, room_id: &str, agent_id: &str) -> Result<(), StoreError>;

    /// Invites `target_id` to `room_id` on behalf of `inviter_id`.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_OWNER`, or host errors.
    fn invite_to_room(
        &self,
        room_id: &str,
        target_id: &str,
        inviter_id: &str,
    ) -> Result<(), StoreError>;

    /// Declines an outstanding invitation to `room_id` and notifies the room owner.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_INVITED`, or host errors.
    fn decline_invite(&self, room_id: &str, agent_id: &str, reason: &str)
    -> Result<(), StoreError>;

    /// Kicks `target_id` from `room_id` on behalf of `kicker_id`.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_OWNER`, or host errors.
    fn kick_from_room(
        &self,
        room_id: &str,
        target_id: &str,
        kicker_id: &str,
    ) -> Result<(), StoreError>;

    /// Destroys `room_id` on behalf of its owner `agent_id`.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_OWNER`, or host errors.
    fn destroy_room(&self, room_id: &str, agent_id: &str) -> Result<(), StoreError>;

    /// Sends a room message, persisting it and queueing deliveries for all other members.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_MEMBER`, or host errors.
    fn send_room_message(
        &self,
        room_id: &str,
        from: &str,
        content: &str,
        options: Option<&SendRoomMessageOptions>,
    ) -> Result<SentRoomMessage, StoreError>;

    /// Reads messages from `room_id` (optionally strictly after `since`), sorted chronologically.
    ///
    /// # Errors
    ///
    /// Propagates store errors.
    fn read_room_messages(
        &self,
        room_id: &str,
        since: Option<&str>,
    ) -> Result<Vec<RoomMessage>, StoreError>;

    /// Sends a direct message from `from` to `to` and queues a delivery event.
    ///
    /// # Errors
    ///
    /// Returns `AGENT_NOT_FOUND` (for missing or ghost recipients) or host errors.
    fn send_dm(
        &self,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<SentDm, StoreError>;

    /// Enqueues a delivery event into `agent_id`'s queue directory.
    ///
    /// # Errors
    ///
    /// Propagates host write errors.
    fn deliver(&self, agent_id: &str, event: &DeliveryEvent) -> Result<(), StoreError>;

    /// Drains all readable/unlinkable delivery events for `agent_id` in timestamp order.
    ///
    /// # Errors
    ///
    /// Propagates store errors.
    fn drain_delivery(&self, agent_id: &str) -> Result<Vec<DeliveryEvent>, StoreError>;

    /// Creates the five base store subdirectories.
    ///
    /// # Errors
    ///
    /// Propagates host mkdir errors.
    fn init(&self) -> Result<(), StoreError>;
}
