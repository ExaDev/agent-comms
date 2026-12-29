//! Sans-IO room lifecycle, CRUD, remote join/leave/refresh/invite, kick/destroy,
//! and DM consent/grant helpers (`#504`).

use std::collections::HashSet;

use agent_comms_types::errors::{
    CODE_MINT_FAILED, CODE_NOT_INVITED, CODE_NOT_MEMBER, CODE_NOT_OWNER, CODE_ROOM_EXISTS,
    CODE_ROOM_NOT_FOUND,
};
use agent_comms_types::{CommsError, OrderedMap, Room, RoomType};
use serde::Serialize;
use wire_mesh_kernel::domain::mint::{MintCapabilityToken, MintError, mint_capability_token};
use wire_mesh_kernel::domain::room_path::{device_id_from_hex, device_id_to_hex};
use wire_mesh_kernel::ports::{Clock, CoreError, Identity};
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb, CoseSign1};

use crate::delegation_policy::resolve_delegations_remaining;
use crate::dm_token_verification::{DM_SEND_CAPABILITY, DM_SEND_SCOPE_KIND};
use crate::identity_store::TokenHolder;
use crate::mesh_store_shared::{DM_SEND_GRANT_LIFETIME_MS, ROOM_TOKEN_LIFETIME_MS};
use crate::room_discovery::{DiscoveredRoom, discovered_room_placeholder};
use crate::room_lookup::{RoomLookupEntry, resolve_room_id};
use crate::room_path::{
    ParsedRoomPath, dm_room_path, owner_named_room_path, parse_room_path, slug_room_name,
};
use crate::room_token_verification::{ROOM_MEMBER_CAPABILITY, room_member_delegation_policy};
use crate::room_wire_extensions::RoomStateExtension;
use crate::wire_mesh_bridge::{
    CaptureSigningIdentity, FixedClock, PreparedCoseSign1, block_on_ready,
};

/// Rejection reason for a token whose bearer does not match the inspected identity.
pub const BEARER_MISMATCH: &str = "bearer_mismatch";

/// Custom `CommsError` code when `declineInvite` is called for another agent.
pub const CODE_NOT_SELF: &str = "NOT_SELF";
/// Custom `CommsError` code for malformed remote join/refresh responses.
pub const CODE_MALFORMED_RESPONSE: &str = "MALFORMED_RESPONSE";
/// Custom `CommsError` code when a remote room join request is refused.
pub const CODE_JOIN_REFUSED: &str = "JOIN_REFUSED";
/// Custom `CommsError` code when a remote `room.members` refresh fails.
pub const CODE_REFRESH_FAILED: &str = "REFRESH_FAILED";
/// Custom `CommsError` code when a remote `room.leave` fails.
pub const CODE_LEAVE_FAILED: &str = "LEAVE_FAILED";
/// Custom `CommsError` code when sending `room.invite` fails.
pub const CODE_INVITE_FAILED: &str = "INVITE_FAILED";
/// Custom `CommsError` code when a presented DM grant is expired, revoked, or malformed.
pub const CODE_GRANT_REJECTED: &str = "GRANT_REJECTED";
/// Custom `CommsError` code when a presented DM grant belongs to neither device nor user.
pub const CODE_GRANT_NOT_FOR_US: &str = "GRANT_NOT_FOR_US";
/// Custom `CommsError` code when sub-delegating a received DM grant fails.
pub const CODE_DELEGATION_FAILED: &str = "DELEGATION_FAILED";

/// Plan emitted by [`plan_create_room`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRoomPlan {
    pub room_id: String,
    pub room: Room,
}

/// Branching plan returned by [`plan_join_room_start`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum JoinRoomStartPlan {
    Remote {
        room_id: String,
        owner: String,
        local_name: String,
    },
    Local {
        room_id: String,
        record_invited_leave: bool,
    },
}

/// Metadata validated at the start of [`plan_refresh_room_members_start`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshRoomMembersStart {
    pub owner: String,
    pub local_name: String,
}

/// Branching plan returned by [`plan_leave_room`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LeaveRoomPlan {
    Remote {
        room_id: String,
        owner: String,
    },
    Local {
        room_id: String,
        broadcast_agent_upsert: bool,
        is_owner: bool,
    },
}

/// Plan returned by [`plan_leave_remote_room`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveRemotePlan {
    pub room_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Plan returned by [`plan_invite_to_room`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteToRoomPlan {
    pub room_id: String,
    pub record_invited_join: bool,
}

/// Plan returned by [`plan_destroy_room`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DestroyRoomPlan {
    pub room_id: String,
    pub member_ids: Vec<String>,
    /// Who was invited and has not joined. They hold a token for the room too.
    pub invited_ids: Vec<String>,
}

/// Plan returned by [`classify_present_dm_grant`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PresentDmGrantPlan {
    UseDirect,
    DelegateToDevice {
        root_issuer_hex: String,
        expires: u64,
    },
}

/// Mints a non-delegable root `room:member` capability token over an async [`Identity`].
///
/// # Errors
///
/// Returns [`MintError`] if validation refuses or signing fails.
pub async fn mint_room_member_grant(
    issuer: &dyn Identity,
    clock: &dyn Clock,
    token_id: Vec<u8>,
    bearer: DeviceId,
    room_path: &str,
    expires: u64,
) -> Result<CoseSign1, MintError> {
    let bearer_hex = device_id_to_hex(&bearer);
    let delegations = resolve_delegations_remaining(
        &room_member_delegation_policy(),
        ROOM_MEMBER_CAPABILITY,
        &bearer_hex,
        Some(0.0),
    )
    .map(|v| v as u64);
    mint_capability_token(MintCapabilityToken {
        identity: issuer,
        clock,
        token_id,
        bearer,
        capability: CapabilityVerb(ROOM_MEMBER_CAPABILITY.to_owned()),
        scope: CapabilityScope {
            kind: "room".to_owned(),
            path: Some(room_path.to_owned()),
        },
        expires,
        not_before: None,
        delegations_remaining: delegations,
        parent: None,
        conditions: None,
        authorised_by: None,
        grants_capability: None,
        requests_capability: None,
    })
    .await
}

/// Synchronously validates and assembles an unsigned `room:member` `COSE_Sign1` + `Sig_structure`
/// bytes for external signing.
///
/// # Errors
///
/// Returns a [`MintError`] if candidate construction or sync capture fails.
pub fn prepare_room_member_grant_mint(
    issuer_id: DeviceId,
    issuer_key: IdentityKey,
    now_ms: u64,
    token_id: Vec<u8>,
    bearer: DeviceId,
    room_path: &str,
) -> Result<PreparedCoseSign1, MintError> {
    let capture = CaptureSigningIdentity::new(issuer_id, issuer_key);
    let clock = FixedClock(now_ms);
    let expires = now_ms.saturating_add(ROOM_TOKEN_LIFETIME_MS);
    let unsigned_cose = block_on_ready(mint_room_member_grant(
        &capture, &clock, token_id, bearer, room_path, expires,
    ))
    .map_err(|msg| MintError::Port(CoreError::Crypto(msg.to_owned())))??;
    let signing_input = capture.take_signing_input().ok_or_else(|| {
        MintError::Port(CoreError::Crypto(
            "missing captured room:member signing input".to_owned(),
        ))
    })?;
    Ok(PreparedCoseSign1 {
        unsigned_cose,
        signing_input,
    })
}

/// Mints a root `dm:send` capability token signed by the local user principal over an async
/// [`Identity`].
///
/// # Errors
///
/// Returns [`MintError`] if validation refuses or signing fails.
pub async fn mint_dm_send_grant(
    user_identity: &dyn Identity,
    clock: &dyn Clock,
    token_id: Vec<u8>,
    bearer: DeviceId,
    delegations_remaining: Option<u64>,
    expires: u64,
) -> Result<CoseSign1, MintError> {
    let user_hex = device_id_to_hex(user_identity.device_id());
    mint_capability_token(MintCapabilityToken {
        identity: user_identity,
        clock,
        token_id,
        bearer,
        capability: CapabilityVerb(DM_SEND_CAPABILITY.to_owned()),
        scope: CapabilityScope {
            kind: DM_SEND_SCOPE_KIND.to_owned(),
            path: Some(user_hex),
        },
        expires,
        not_before: None,
        delegations_remaining: Some(delegations_remaining.unwrap_or(0)),
        parent: None,
        conditions: None,
        authorised_by: None,
        grants_capability: None,
        requests_capability: None,
    })
    .await
}

/// Synchronously validates and assembles an unsigned `dm:send` `COSE_Sign1` + `Sig_structure`
/// bytes for external signing.
///
/// # Errors
///
/// Returns a [`MintError`] if candidate construction or sync capture fails.
pub fn prepare_dm_send_grant_mint(
    user_id: DeviceId,
    user_key: IdentityKey,
    now_ms: u64,
    token_id: Vec<u8>,
    bearer: DeviceId,
    delegations_remaining: Option<u64>,
) -> Result<PreparedCoseSign1, MintError> {
    let capture = CaptureSigningIdentity::new(user_id, user_key);
    let clock = FixedClock(now_ms);
    let expires = now_ms.saturating_add(DM_SEND_GRANT_LIFETIME_MS);
    let unsigned_cose = block_on_ready(mint_dm_send_grant(
        &capture,
        &clock,
        token_id,
        bearer,
        delegations_remaining,
        expires,
    ))
    .map_err(|msg| MintError::Port(CoreError::Crypto(msg.to_owned())))??;
    let signing_input = capture.take_signing_input().ok_or_else(|| {
        MintError::Port(CoreError::Crypto(
            "missing captured dm:send signing input".to_owned(),
        ))
    })?;
    Ok(PreparedCoseSign1 {
        unsigned_cose,
        signing_input,
    })
}

fn lookup_entries(
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
) -> Vec<RoomLookupEntry> {
    let mut entries: Vec<RoomLookupEntry> = local_rooms
        .iter()
        .map(|room| RoomLookupEntry {
            id: room.id.clone(),
            name: room.name.clone(),
        })
        .collect();
    entries.extend(discovered_rooms.iter().map(|d| RoomLookupEntry {
        id: d.path.clone(),
        name: d.name.clone(),
    }));
    entries
}

/// Resolves a room ID or bare name against local rooms plus gossip-discovered rooms.
///
/// # Errors
///
/// Returns [`CommsError`] (`AMBIGUOUS_ROOM_NAME`) when multiple distinct candidates share the name.
pub fn resolve_lifecycle_room_id(
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
    room_id_or_name: &str,
) -> Result<String, CommsError> {
    let entries = lookup_entries(local_rooms, discovered_rooms);
    resolve_room_id(&entries, room_id_or_name)
}

/// Plans `createRoom`, validating room-name slugging and uniqueness.
///
/// # Errors
///
/// Returns `INVALID_NAME` if slugging fails or owner is not valid hex, or `ROOM_EXISTS` if already created.
pub fn plan_create_room(
    name: &str,
    room_type: RoomType,
    owner: &str,
    description: &str,
    created_at: &str,
    existing_room_ids: &[String],
) -> Result<CreateRoomPlan, CommsError> {
    let slug_name = slug_room_name(name)?;
    let local_name = if room_type == RoomType::Secret {
        format!("_{slug_name}")
    } else {
        slug_name.clone()
    };
    let id = owner_named_room_path(owner, &local_name)?;
    if existing_room_ids.iter().any(|existing| existing == &id) {
        return Err(CommsError::new(
            format!("Room {id} already exists"),
            CODE_ROOM_EXISTS,
        ));
    }

    let mut member_joins = OrderedMap::default();
    member_joins.set(owner.to_owned(), 1.0);
    let room = Room {
        id: id.clone(),
        version: 1.0,
        name: slug_name,
        r#type: room_type,
        owner: owner.to_owned(),
        created_at: created_at.to_owned(),
        description: description.to_owned(),
        members: vec![owner.to_owned()],
        invited: Vec::new(),
        member_joins,
        member_leaves: OrderedMap::default(),
        invited_joins: OrderedMap::default(),
        invited_leaves: OrderedMap::default(),
    };
    Ok(CreateRoomPlan { room_id: id, room })
}

/// Filters visible local rooms (`secret` visible only to members) and appends discovered placeholders.
#[must_use]
pub fn plan_list_rooms(
    requester_id: &str,
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
) -> Vec<Room> {
    let mut local_ids: HashSet<&str> = HashSet::with_capacity(local_rooms.len());
    let mut result = Vec::with_capacity(local_rooms.len() + discovered_rooms.len());
    for room in local_rooms {
        local_ids.insert(room.id.as_str());
        if room.r#type == RoomType::Secret && !room.members.iter().any(|m| m == requester_id) {
            continue;
        }
        result.push(room.clone());
    }
    for discovered in discovered_rooms {
        if local_ids.contains(discovered.path.as_str()) {
            continue;
        }
        result.push(discovered_room_placeholder(discovered));
    }
    result
}

/// Whether `peer_id` can join a room on `record`, what this device holds of it, without asking the owner. `token` is what it is to the room by the token it holds.
///
/// The record may be older than the invitation, and then does not know of it: it still has the device as a member from before it was removed, or does not have it as invited to a room that is not public.
#[must_use]
pub fn joins_on_record(peer_id: &str, record: Option<&Room>, token: Option<TokenHolder>) -> bool {
    let names = |ids: &[String]| ids.iter().any(|id| id == peer_id);
    match token {
        None => false,
        Some(TokenHolder::Member) => true,
        Some(TokenHolder::Invited) => record.is_some_and(|room| {
            !names(&room.members) && (room.r#type == RoomType::Public || names(&room.invited))
        }),
    }
}

/// Plans `joinRoom`, selecting either the remote `room.join` round-trip or local CRDT admission.
///
/// # Errors
///
/// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_INVITED`.
pub fn plan_join_room_start(
    room_id_or_name: &str,
    agent_id: &str,
    peer_id: &str,
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
    has_room_token: bool,
) -> Result<JoinRoomStartPlan, CommsError> {
    let room_id = resolve_lifecycle_room_id(local_rooms, discovered_rooms, room_id_or_name)?;
    let local_room = local_rooms.iter().find(|r| r.id == room_id);
    if (agent_id == peer_id && !has_room_token) || local_room.is_none() {
        if agent_id != peer_id {
            return Err(CommsError::new(
                format!("Room {room_id} not found"),
                CODE_ROOM_NOT_FOUND,
            ));
        }
        let ParsedRoomPath::OwnerNamed { owner, local_name } = parse_room_path(&room_id)? else {
            return Err(CommsError::new(
                format!("Room {room_id} not found"),
                CODE_ROOM_NOT_FOUND,
            ));
        };
        return Ok(JoinRoomStartPlan::Remote {
            room_id,
            owner,
            local_name,
        });
    }

    let Some(room) = local_room else {
        unreachable!("checked is_none above");
    };
    let already_member = room.members.iter().any(|m| m == agent_id);
    if !already_member
        && room.r#type != RoomType::Public
        && !room.invited.iter().any(|i| i == agent_id)
        && room.owner != agent_id
    {
        return Err(CommsError::new(
            format!("Not invited to room {room_id}"),
            CODE_NOT_INVITED,
        ));
    }
    let record_invited_leave = already_member || room.r#type != RoomType::Public;
    Ok(JoinRoomStartPlan::Local {
        room_id,
        record_invited_leave,
    })
}

fn parse_room_type_str(raw: &str) -> RoomType {
    match raw {
        "private" => RoomType::Private,
        "secret" => RoomType::Secret,
        _ => RoomType::Public,
    }
}

/// Builds the local [`Room`] stored after a remote `room.join` succeeds.
#[must_use]
pub fn build_remote_joined_room(
    room_path: &str,
    owner: &str,
    local_name: &str,
    member_hexes: &[String],
    room_state: Option<&RoomStateExtension>,
    created_at: &str,
) -> Room {
    let mut member_joins = OrderedMap::default();
    for member in member_hexes {
        member_joins.set(member.clone(), 1.0);
    }
    Room {
        id: room_path.to_owned(),
        version: 1.0,
        name: room_state
            .map(|s| s.name.clone())
            .unwrap_or_else(|| local_name.to_owned()),
        r#type: room_state
            .map(|s| parse_room_type_str(&s.r#type))
            .unwrap_or(RoomType::Public),
        owner: owner.to_owned(),
        created_at: created_at.to_owned(),
        description: room_state
            .map(|s| s.description.clone())
            .unwrap_or_default(),
        members: member_hexes.to_vec(),
        invited: Vec::new(),
        member_joins,
        member_leaves: OrderedMap::default(),
        invited_joins: OrderedMap::default(),
        invited_leaves: OrderedMap::default(),
    }
}

/// Validates preconditions for `refreshRoomMembers`.
///
/// # Errors
///
/// Returns `ROOM_NOT_FOUND` for non-owner-named paths or `NOT_MEMBER` when no token is held.
pub fn plan_refresh_room_members_start(
    room_path: &str,
    has_token: bool,
) -> Result<RefreshRoomMembersStart, CommsError> {
    let ParsedRoomPath::OwnerNamed { owner, local_name } = parse_room_path(room_path)? else {
        return Err(CommsError::new(
            format!("Room {room_path} not found"),
            CODE_ROOM_NOT_FOUND,
        ));
    };
    if !has_token {
        return Err(CommsError::new(
            format!("No room:member token for {room_path}"),
            CODE_NOT_MEMBER,
        ));
    }
    Ok(RefreshRoomMembersStart { owner, local_name })
}

/// Builds the refreshed [`Room`] record from `room.members` response data and optional existing state.
#[must_use]
pub fn build_refreshed_room(
    room_path: &str,
    owner: &str,
    local_name: &str,
    existing: Option<&Room>,
    member_hexes: &[String],
    room_state: Option<&RoomStateExtension>,
    created_at: &str,
) -> Room {
    let mut member_joins = OrderedMap::default();
    for member in member_hexes {
        member_joins.set(member.clone(), 1.0);
    }
    Room {
        id: room_path.to_owned(),
        version: existing.map_or(1.0, |r| r.version + 1.0),
        name: room_state
            .map(|s| s.name.clone())
            .or_else(|| existing.map(|r| r.name.clone()))
            .unwrap_or_else(|| local_name.to_owned()),
        r#type: room_state
            .map(|s| parse_room_type_str(&s.r#type))
            .or_else(|| existing.map(|r| r.r#type))
            .unwrap_or(RoomType::Public),
        owner: owner.to_owned(),
        created_at: existing
            .map(|r| r.created_at.clone())
            .unwrap_or_else(|| created_at.to_owned()),
        description: room_state
            .map(|s| s.description.clone())
            .or_else(|| existing.map(|r| r.description.clone()))
            .unwrap_or_default(),
        members: member_hexes.to_vec(),
        invited: existing.map(|r| r.invited.clone()).unwrap_or_default(),
        member_joins,
        member_leaves: OrderedMap::default(),
        invited_joins: existing
            .map(|r| r.invited_joins.clone())
            .unwrap_or_default(),
        invited_leaves: existing
            .map(|r| r.invited_leaves.clone())
            .unwrap_or_default(),
    }
}

/// Computes the canonical DM path for `requestDmAccess`.
///
/// # Errors
///
/// Returns `INVALID_NAME` if either participant ID is malformed or identical.
pub fn plan_request_dm_access_start(
    peer_id: &str,
    counterpart: &str,
) -> Result<String, CommsError> {
    dm_room_path(peer_id, counterpart)
}

/// Plans `leaveRoom`, choosing remote `room.leave` vs local CRDT departure.
///
/// # Errors
///
/// Returns `AMBIGUOUS_ROOM_NAME` or `ROOM_NOT_FOUND`.
pub fn plan_leave_room(
    room_id_or_name: &str,
    agent_id: &str,
    peer_id: &str,
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
) -> Result<LeaveRoomPlan, CommsError> {
    let room_id = resolve_lifecycle_room_id(local_rooms, discovered_rooms, room_id_or_name)?;
    let room = local_rooms
        .iter()
        .find(|r| r.id == room_id)
        .ok_or_else(|| CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND))?;
    if agent_id == peer_id && room.owner != peer_id {
        return Ok(LeaveRoomPlan::Remote {
            room_id,
            owner: room.owner.clone(),
        });
    }
    Ok(LeaveRoomPlan::Local {
        room_id,
        broadcast_agent_upsert: agent_id == peer_id,
        is_owner: room.owner == agent_id,
    })
}

/// Validates preconditions for `leaveRemoteRoom`.
///
/// # Errors
///
/// Returns `NOT_MEMBER` when no room token is held for `room_path`.
pub fn plan_leave_remote_room(
    room_path: &str,
    has_token: bool,
    reason: Option<&str>,
) -> Result<LeaveRemotePlan, CommsError> {
    if !has_token {
        return Err(CommsError::new(
            format!("No room:member token for {room_path}"),
            CODE_NOT_MEMBER,
        ));
    }
    Ok(LeaveRemotePlan {
        room_path: room_path.to_owned(),
        reason: reason.map(str::to_owned),
    })
}

/// Validates preconditions for `inviteToRoom`.
///
/// # Errors
///
/// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
pub fn plan_invite_to_room(
    room_id_or_name: &str,
    target_id: &str,
    inviter_id: &str,
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
) -> Result<InviteToRoomPlan, CommsError> {
    let room_id = resolve_lifecycle_room_id(local_rooms, discovered_rooms, room_id_or_name)?;
    let room = local_rooms
        .iter()
        .find(|r| r.id == room_id)
        .ok_or_else(|| CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND))?;
    if room.owner != inviter_id {
        return Err(CommsError::new(
            "Only the room owner can invite",
            CODE_NOT_OWNER,
        ));
    }
    let record_invited_join = !room.invited.iter().any(|i| i == target_id)
        && !room.members.iter().any(|m| m == target_id);
    Ok(InviteToRoomPlan {
        room_id,
        record_invited_join,
    })
}

/// Validates preconditions for `declineInvite` and returns the room owner ID to notify.
///
/// # Errors
///
/// Returns `NOT_SELF` when declining for another agent or `ROOM_NOT_FOUND` for non-owner paths.
pub fn plan_decline_invite(
    room_id: &str,
    agent_id: &str,
    peer_id: &str,
) -> Result<String, CommsError> {
    if agent_id != peer_id {
        return Err(CommsError::new(
            format!("Cannot decline an invite on behalf of {agent_id}"),
            CODE_NOT_SELF,
        ));
    }
    let ParsedRoomPath::OwnerNamed { owner, .. } = parse_room_path(room_id)? else {
        return Err(CommsError::new(
            format!("Room {room_id} not found"),
            CODE_ROOM_NOT_FOUND,
        ));
    };
    Ok(owner)
}

/// Validates preconditions for `kickFromRoom` and returns the resolved room ID.
///
/// # Errors
///
/// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
pub fn plan_kick_from_room(
    room_id_or_name: &str,
    kicker_id: &str,
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
) -> Result<String, CommsError> {
    let room_id = resolve_lifecycle_room_id(local_rooms, discovered_rooms, room_id_or_name)?;
    let room = local_rooms
        .iter()
        .find(|r| r.id == room_id)
        .ok_or_else(|| CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND))?;
    if room.owner != kicker_id {
        return Err(CommsError::new(
            "Only the room owner can kick",
            CODE_NOT_OWNER,
        ));
    }
    Ok(room_id)
}

/// Validates preconditions for `destroyRoom` and returns the resolved room ID and member list.
///
/// # Errors
///
/// Returns `AMBIGUOUS_ROOM_NAME`, `ROOM_NOT_FOUND`, or `NOT_OWNER`.
pub fn plan_destroy_room(
    room_id_or_name: &str,
    agent_id: &str,
    local_rooms: &[Room],
    discovered_rooms: &[DiscoveredRoom],
) -> Result<DestroyRoomPlan, CommsError> {
    let room_id = resolve_lifecycle_room_id(local_rooms, discovered_rooms, room_id_or_name)?;
    let room = local_rooms
        .iter()
        .find(|r| r.id == room_id)
        .ok_or_else(|| CommsError::new(format!("Room {room_id} not found"), CODE_ROOM_NOT_FOUND))?;
    if room.owner != agent_id {
        return Err(CommsError::new(
            "Only the room owner can destroy",
            CODE_NOT_OWNER,
        ));
    }
    Ok(DestroyRoomPlan {
        room_id,
        member_ids: room.members.clone(),
        invited_ids: room.invited.clone(),
    })
}

/// Maps device + user-principal verification verdicts in `presentDmGrant` to direct-use,
/// delegation, or the exact `GRANT_REJECTED` / `GRANT_NOT_FOR_US` error.
///
/// # Errors
///
/// Returns `GRANT_REJECTED` or `GRANT_NOT_FOR_US`.
pub fn classify_present_dm_grant(
    device_verdict_ok: bool,
    device_reason: Option<&str>,
    user_verdict_ok: bool,
    user_reason: Option<&str>,
    user_root_issuer_hex: Option<&str>,
    user_expires: Option<u64>,
) -> Result<PresentDmGrantPlan, CommsError> {
    if device_verdict_ok {
        return Ok(PresentDmGrantPlan::UseDirect);
    }
    let dev_reason = device_reason.unwrap_or("unknown");
    if dev_reason != BEARER_MISMATCH {
        return Err(CommsError::new(
            format!("The DM grant cannot be used ({dev_reason})"),
            CODE_GRANT_REJECTED,
        ));
    }
    if user_verdict_ok {
        let root_issuer_hex = user_root_issuer_hex
            .ok_or_else(|| CommsError::new("Missing user grant root issuer", CODE_MINT_FAILED))?
            .to_owned();
        let expires = user_expires
            .ok_or_else(|| CommsError::new("Missing user grant expiry", CODE_MINT_FAILED))?;
        return Ok(PresentDmGrantPlan::DelegateToDevice {
            root_issuer_hex,
            expires,
        });
    }
    let usr_reason = user_reason.unwrap_or("unknown");
    if usr_reason == BEARER_MISMATCH {
        return Err(CommsError::new(
            "The DM grant was not issued to this device or its user",
            CODE_GRANT_NOT_FOR_US,
        ));
    }
    Err(CommsError::new(
        format!("The DM grant cannot be used ({usr_reason})"),
        CODE_GRANT_REJECTED,
    ))
}

/// Checks if a string bearer hex parses as a valid 32-byte `DeviceId`, returning `CommsError` if not.
///
/// # Errors
///
/// Returns `MINT_FAILED` if `bearer_hex` is malformed.
pub fn parse_bearer_device_id(bearer_hex: &str) -> Result<DeviceId, CommsError> {
    device_id_from_hex(bearer_hex).ok_or_else(|| {
        CommsError::new(
            format!("Invalid bearer device ID: {bearer_hex:?}"),
            CODE_MINT_FAILED,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room_discovery::HostedRoomType;
    use wire_mesh_kernel::adapters::NodeIdentity;
    use wire_mesh_kernel::domain::revocation::RevocationView;
    use wire_mesh_kernel::domain::tokens::{TokenVerdict, verify_capability_token};

    const OWNER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn create_list_and_secret_room_visibility() {
        let plan = plan_create_room(
            "My Secret!",
            RoomType::Secret,
            OWNER,
            "hidden room",
            "2026-01-01T00:00:00.000Z",
            &[],
        )
        .expect("create plan");
        assert_eq!(plan.room_id, format!("{OWNER}/_My-Secret"));
        assert_eq!(plan.room.name, "My-Secret");
        assert_eq!(plan.room.members, vec![OWNER.to_owned()]);

        let dup = plan_create_room(
            "My Secret!",
            RoomType::Secret,
            OWNER,
            "hidden",
            "2026-01-01T00:00:00.000Z",
            std::slice::from_ref(&plan.room_id),
        )
        .expect_err("duplicate must fail");
        assert_eq!(dup.code, CODE_ROOM_EXISTS);

        let visible_to_owner = plan_list_rooms(OWNER, std::slice::from_ref(&plan.room), &[]);
        assert_eq!(visible_to_owner.len(), 1);
        let visible_to_other = plan_list_rooms(OTHER, &[plan.room], &[]);
        assert!(visible_to_other.is_empty());

        let discovered = vec![DiscoveredRoom {
            path: format!("{OTHER}/pub"),
            name: "pub".to_owned(),
            r#type: HostedRoomType::Public,
            description: Some("open".to_owned()),
            owner_device_id: OTHER.to_owned(),
        }];
        let listed = plan_list_rooms(OWNER, &[], &discovered);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].version, 0.0);
        assert_eq!(listed[0].description, "open");
    }

    #[test]
    fn ambiguous_name_resolution_preserves_insertion_order_and_dedups() {
        let mut r1 = plan_create_room("gen", RoomType::Public, OWNER, "", "t", &[])
            .unwrap()
            .room;
        r1.name = "general".to_owned();
        let d1 = DiscoveredRoom {
            path: r1.id.clone(),
            name: "general".to_owned(),
            r#type: HostedRoomType::Public,
            description: None,
            owner_device_id: OWNER.to_owned(),
        };
        let d2 = DiscoveredRoom {
            path: format!("{OTHER}/gen"),
            name: "general".to_owned(),
            r#type: HostedRoomType::Public,
            description: None,
            owner_device_id: OTHER.to_owned(),
        };
        assert_eq!(
            resolve_lifecycle_room_id(
                std::slice::from_ref(&r1),
                std::slice::from_ref(&d1),
                "general"
            )
            .unwrap(),
            r1.id
        );
        let err = resolve_lifecycle_room_id(&[r1.clone()], &[d1, d2.clone()], "general")
            .expect_err("two distinct hosts must trigger ambiguity");
        assert_eq!(err.code, "AMBIGUOUS_ROOM_NAME");
        assert!(err.message.contains(&format!("{}, {}", r1.id, d2.path)));
    }

    #[test]
    fn mint_grants_produce_non_delegable_room_and_dm_tokens() {
        block_on_ready(async {
            let owner = NodeIdentity::generate_es256();
            let member = NodeIdentity::generate_es256();
            let room_path = format!("{}/gen", device_id_to_hex(owner.device_id()));
            let clock = FixedClock(1_893_456_000_000);
            let token = mint_room_member_grant(
                &owner,
                &clock,
                vec![9; 16],
                *member.device_id(),
                &room_path,
                1_893_456_060_000,
            )
            .await
            .expect("mint room grant");
            let verdict = verify_capability_token(
                &owner,
                &clock,
                &RevocationView::new(),
                &token,
                Some(*member.device_id()),
            )
            .await;
            match verdict {
                TokenVerdict::Valid { claims, .. } => {
                    assert_eq!(claims.capability.0, "room:member");
                    assert_eq!(claims.delegations_remaining, Some(0));
                }
                TokenVerdict::Invalid(reason) => panic!("unexpected rejection: {reason:?}"),
            }
        })
        .expect("future ready");
    }

    #[test]
    fn classify_present_dm_grant_handles_all_branches() {
        assert_eq!(
            classify_present_dm_grant(true, None, false, None, None, None).unwrap(),
            PresentDmGrantPlan::UseDirect
        );
        assert_eq!(
            classify_present_dm_grant(false, Some("expired"), false, None, None, None)
                .unwrap_err()
                .code,
            CODE_GRANT_REJECTED
        );
        assert_eq!(
            classify_present_dm_grant(
                false,
                Some("bearer_mismatch"),
                true,
                None,
                Some(OWNER),
                Some(99)
            )
            .unwrap(),
            PresentDmGrantPlan::DelegateToDevice {
                root_issuer_hex: OWNER.to_owned(),
                expires: 99,
            }
        );
        assert_eq!(
            classify_present_dm_grant(
                false,
                Some("bearer_mismatch"),
                false,
                Some("bearer_mismatch"),
                None,
                None
            )
            .unwrap_err()
            .code,
            CODE_GRANT_NOT_FOR_US
        );
        assert_eq!(
            classify_present_dm_grant(
                false,
                Some("bearer_mismatch"),
                false,
                Some("revoked"),
                None,
                None
            )
            .unwrap_err()
            .code,
            CODE_GRANT_REJECTED
        );
    }
}
