//! Native wire-mesh room protocol handlers, directed fan-out, retry queue,
//! and cryptographic revocation view for [`NativeMeshNode`] (`#635`).

use std::sync::{Arc, Weak};
use std::time::Duration;

use agent_comms_core::comms_store::{MemberDelivery, SentDm};
use agent_comms_core::delivery_engine::{
    DeliveryEffect, DeliveryTokenEnv, DirectedRoomPayload, record_room_member_op,
    refresh_room_membership,
};
use agent_comms_core::dm_token_verification::{DmSendTokenVerdict, verify_dm_send_token};
use agent_comms_core::host::Host;
use agent_comms_core::identity_store::{CapabilityTokenData, IdentityStoreError, TokenHolder};
use agent_comms_core::issuer_identity_file::IssuerIdentityError;
use agent_comms_core::mesh_store_shared::ROOM_TOKEN_LIFETIME_MS;
use agent_comms_core::room_lifecycle::{
    CODE_INVITE_FAILED, CODE_JOIN_REFUSED, CODE_LEAVE_FAILED, CODE_MALFORMED_RESPONSE,
    CODE_REFRESH_FAILED, build_refreshed_room, build_remote_joined_room, mint_room_member_grant,
    plan_refresh_room_members_start,
};
use agent_comms_core::room_messaging::member_delivery_from_outcome;
use agent_comms_core::room_path::{ParsedRoomPath, parse_room_path};
use agent_comms_core::room_protocol::{
    CODE_NOT_PENDING, FlushRetryDecision, MAX_ECMA_DATE_MS, PendingRoomJoinEntry,
    PendingRoomRequestEntry, RoomJoinGate, RoomLeavePlan, RoomSendReceivePlan,
    build_delivery_status_event, finish_flushed_request, plan_handle_room_invite_event,
    plan_handle_room_join_decision, plan_handle_room_join_gate, plan_handle_room_leave,
    plan_handle_room_members, plan_handle_room_notify, plan_handle_room_read,
    plan_handle_room_send, room_state_map_from_room, takes_part_in_room,
};
use agent_comms_core::room_token_verification::{
    ROOM_MEMBER_CAPABILITY, RoomTokenVerdict, verify_room_token,
};
use agent_comms_core::room_wire_extensions::{
    INVITEE_IS_MEMBER_EXT_KEY, RoomStateExtension, parse_room_state_extension,
};
use agent_comms_core::send_outcome::SendOutcome;
use agent_comms_core::wire_mesh_bridge::{cose_sign1_from_token_data, token_data_from_cose_sign1};
use agent_comms_types::{
    CODE_MINT_FAILED, CommsError, DeliveryEvent, MeshStatePatch, MessageDelivery, Room,
    StreamingBehavior,
};
use serde_json::Value;
use tokio::sync::{RwLock, oneshot};
use wire_mesh_kernel::domain::mint::mint_revocation_entry;
use wire_mesh_kernel::domain::revocation::{
    RevocationCheck, RevocationError, RevocationUnavailable, RevocationView,
};
use wire_mesh_kernel::domain::room_path::{bytes_to_hex, device_id_from_hex, device_id_to_hex};
use wire_mesh_kernel::ports::Identity;
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::management::{
    ManageCommand, ManageError, ManageOk, ManageOutcome, ManageParams, RevocationClaims,
    RevocationEntry,
};
use wire_mesh_kernel::wire::room::MessageRef;
use wire_mesh_kernel::wire::room_params::{
    RoomInvite, RoomJoinOk, RoomLeave, RoomMember as WireRoomMember, RoomMembersOk, RoomRead,
    RoomSend,
};
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb, CoseSign1};
use wire_mesh_kernel::wire::value::{CanonicalMap, CborValue};

use agent_comms_core::account_join::{ACCOUNT_JOIN_VERB, BeginRedeemStep, ParamField};
use agent_comms_core::data_directory::resolve_data_dir;
use agent_comms_core::user_identity::{UserIdentityOptions, read_account_contents};

use super::cbor_json::{cbor_to_json, json_to_cbor};
use super::runtime::{
    AccountInviteOutcome, NativeMeshCallbacks, NativeMeshNode, NativeRoomVerbHandler,
    PEER_SEND_WAIT, RuntimeInner, STUCK_SEND_LIMIT, SessionRequestContext, finish_or_leave,
    push_delivery_effect,
};

const ROOM_VERBS: [&str; 8] = [
    "room.join",
    "room.send",
    "room.read",
    "room.members",
    "room.invite",
    "room.leave",
    "room.notify",
    ACCOUNT_JOIN_VERB,
];

#[derive(Clone, Debug)]
pub(crate) enum RoomJoinDecision {
    Accept,
    Reject(Option<String>),
}

#[derive(Clone, Default)]
pub(crate) struct SharedRevocationView(Arc<RwLock<RevocationView>>);

impl SharedRevocationView {
    pub(crate) async fn verify_and_insert(
        &self,
        entry: &RevocationEntry,
        identity: &dyn Identity,
    ) -> Result<(), RevocationError> {
        let mut guard = self.0.write().await;
        guard.verify_and_insert(entry, identity).await
    }
}

#[async_trait::async_trait]
impl RevocationCheck for SharedRevocationView {
    async fn entries_for(
        &self,
        token_id: &[u8],
    ) -> Result<Vec<RevocationClaims>, RevocationUnavailable> {
        let guard = self.0.read().await;
        Ok(guard.entries_for(token_id).to_vec())
    }
}

struct WeakRoomVerbHandler {
    verb: &'static str,
    inner: Weak<RuntimeInner>,
}

#[async_trait::async_trait]
impl NativeRoomVerbHandler for WeakRoomVerbHandler {
    async fn handle(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(inner) = self.inner.upgrade() else {
            return ManageOutcome::Error(ManageError {
                code: "shutting_down".to_owned(),
                message: None,
            });
        };
        let node = NativeMeshNode::from_inner(inner);
        node.dispatch_room_verb(self.verb, request, context).await
    }
}

struct PendingJoinGuard {
    node: NativeMeshNode,
    key: String,
    seq: u64,
}

impl Drop for PendingJoinGuard {
    fn drop(&mut self) {
        let mut state = self.node.lock_state();
        if state
            .pending_join_resolvers
            .get(&self.key)
            .is_some_and(|(seq, _)| *seq == self.seq)
        {
            state.pending_join_resolvers.remove(&self.key);
            state.node.pending_room_joins.remove(&self.key);
        }
    }
}

/// Counts a room as being joined for as long as it lives, so that a join given up on ends too.
struct JoiningRoom {
    node: NativeMeshNode,
    room_path: String,
}

impl JoiningRoom {
    fn new(node: &NativeMeshNode, room_path: &str) -> Self {
        node.lock_state().joining_rooms.insert(room_path.to_owned());
        Self {
            node: node.clone(),
            room_path: room_path.to_owned(),
        }
    }
}

impl Drop for JoiningRoom {
    fn drop(&mut self) {
        self.node.lock_state().joining_rooms.remove(&self.room_path);
    }
}

pub(super) fn register_default_room_verb_handlers(
    callbacks: &mut NativeMeshCallbacks,
    weak: &Weak<RuntimeInner>,
) {
    for verb in ROOM_VERBS {
        callbacks
            .room_verb_handlers
            .entry(verb.to_owned())
            .or_insert_with(|| {
                Arc::new(WeakRoomVerbHandler {
                    verb,
                    inner: Weak::clone(weak),
                })
            });
    }
}

fn manage_error(code: &str, message: Option<String>) -> ManageOutcome {
    ManageOutcome::Error(ManageError {
        code: code.to_owned(),
        message,
    })
}

#[must_use]
pub(super) fn build_room_join_command() -> ManageCommand {
    let mut params = CanonicalMap::new();
    let _ = params.insert("verb".to_owned(), CborValue::Text("room.join".to_owned()));
    ManageCommand {
        verb: CapabilityVerb(ROOM_MEMBER_CAPABILITY.to_owned()),
        params: ManageParams::Json(params),
    }
}

#[must_use]
pub(super) fn build_room_members_command() -> ManageCommand {
    let mut params = CanonicalMap::new();
    let _ = params.insert(
        "verb".to_owned(),
        CborValue::Text("room.members".to_owned()),
    );
    ManageCommand {
        verb: CapabilityVerb(ROOM_MEMBER_CAPABILITY.to_owned()),
        params: ManageParams::Json(params),
    }
}

#[must_use]
pub(super) fn build_room_send_params(
    message_id: Vec<u8>,
    sent_at: u64,
    text: String,
    reply_to_bytes: Option<Vec<u8>>,
    streaming_behavior: Option<StreamingBehavior>,
) -> ManageParams {
    let refs = reply_to_bytes.map(|id| {
        vec![MessageRef {
            id,
            relation: "reply".to_owned(),
        }]
    });
    let mut extra = CanonicalMap::new();
    if let Some(sb) = streaming_behavior {
        let label = match sb {
            StreamingBehavior::Steer => "steer",
            StreamingBehavior::FollowUp => "followUp",
            StreamingBehavior::Info => "info",
        };
        let _ = extra.insert(
            "streaming-behavior".to_owned(),
            CborValue::Text(label.to_owned()),
        );
    }
    ManageParams::RoomSend(RoomSend {
        message_id,
        sent_at,
        text,
        content_type: None,
        refs,
        extra,
    })
}

#[must_use]
pub(super) fn build_room_read_params(messages: Vec<Vec<u8>>, at: u64) -> ManageParams {
    ManageParams::RoomRead(RoomRead {
        messages,
        at,
        extra: CanonicalMap::new(),
    })
}

pub(super) fn build_room_notify_params(event: &DeliveryEvent) -> Result<ManageParams, String> {
    let val = serde_json::to_value(event).map_err(|e| e.to_string())?;
    let mut params = CanonicalMap::new();
    params
        .insert("verb".to_owned(), CborValue::Text("room.notify".to_owned()))
        .map_err(|e| e.to_string())?;
    params
        .insert("event".to_owned(), json_to_cbor(&val)?)
        .map_err(|e| e.to_string())?;
    Ok(ManageParams::Json(params))
}

#[must_use]
pub(super) fn build_room_leave_params(reason: Option<&str>) -> ManageParams {
    let mut extra = CanonicalMap::new();
    if let Some(r) = reason {
        let _ = extra.insert("reason".to_owned(), CborValue::Text(r.to_owned()));
    }
    ManageParams::RoomLeave(RoomLeave { extra })
}

#[must_use]
pub(super) fn build_room_invite_params(
    invitee: DeviceId,
    token: CoseSign1,
    room: &Room,
    inviter_name: Option<&str>,
    inviter_cwd: Option<&str>,
) -> ManageParams {
    let mut extra = room_state_extra_from_room(Some(room));
    let invitee_hex = device_id_to_hex(&invitee);
    let _ = extra.insert(
        INVITEE_IS_MEMBER_EXT_KEY.to_owned(),
        CborValue::Bool(room.members.contains(&invitee_hex)),
    );
    if let (Some(name), Some(cwd)) = (inviter_name, inviter_cwd) {
        let mut inv = CanonicalMap::new();
        let _ = inv.insert(
            CborValue::Text("name".to_owned()),
            CborValue::Text(name.to_owned()),
        );
        let _ = inv.insert(
            CborValue::Text("cwd".to_owned()),
            CborValue::Text(cwd.to_owned()),
        );
        let _ = extra.insert("inviter-agent".to_owned(), CborValue::Map(inv));
    }
    ManageParams::RoomInvite(RoomInvite {
        invitee,
        token,
        extra,
    })
}

#[must_use]
pub(super) fn extract_room_send_message_id(params: &ManageParams) -> Option<String> {
    match params {
        ManageParams::RoomSend(rs) => Some(bytes_to_hex(&rs.message_id)),
        _ => None,
    }
}

fn room_state_extra_from_room(room: Option<&Room>) -> CanonicalMap<String, CborValue> {
    let mut extra = CanonicalMap::new();
    let state_map = room_state_map_from_room(room);
    if let Some(rs_val) = state_map.get("room-state")
        && let Ok(cbor) = json_to_cbor(rs_val)
    {
        let _ = extra.insert("room-state".to_owned(), cbor);
    }
    extra
}

fn extract_room_state_from_extra(
    extra: &CanonicalMap<String, CborValue>,
) -> Option<RoomStateExtension> {
    extra
        .get(&"room-state".to_owned())
        .map(cbor_to_json)
        .and_then(|v| parse_room_state_extension(&v))
}

fn wire_members_from_hexes(hexes: &[String]) -> Result<Vec<WireRoomMember>, String> {
    let mut members = Vec::with_capacity(hexes.len());
    for hex in hexes {
        let device =
            device_id_from_hex(hex).ok_or_else(|| format!("Invalid member device hex: {hex:?}"))?;
        members.push(WireRoomMember {
            device,
            extra: CanonicalMap::new(),
        });
    }
    Ok(members)
}

fn member_hexes_from_wire(members: &[WireRoomMember]) -> Vec<String> {
    members
        .iter()
        .map(|m| device_id_to_hex(&m.device))
        .collect()
}

pub(super) fn directed_payload_to_params(
    payload: DirectedRoomPayload,
) -> Result<ManageParams, String> {
    match payload {
        DirectedRoomPayload::RoomNotify { event } => build_room_notify_params(&event),
        DirectedRoomPayload::RoomRead { messages, at } => Ok(build_room_read_params(messages, at)),
    }
}

impl NativeMeshNode {
    pub(super) async fn dispatch_room_verb(
        &self,
        verb: &str,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        match verb {
            "room.join" => self.handle_room_join(request, context).await,
            "room.send" => self.handle_room_send(request, context).await,
            "room.read" => self.handle_room_read(request, context).await,
            "room.members" => self.handle_room_members(request, context).await,
            "room.invite" => self.handle_room_invite(request, context).await,
            "room.leave" => self.handle_room_leave(request, context).await,
            "room.notify" => self.handle_room_notify(request, context).await,
            ACCOUNT_JOIN_VERB => self.handle_account_join(request).await,
            _ => manage_error("unsupported_verb", None),
        }
    }

    /// Whether `token` is one `expected_bearer_hex` may use in the room at `room_path`.
    ///
    /// One this device signed has to be the grant it still has on record for the bearer. Removing a
    /// member removes that record, which outlasts a restart, as what is known of revocations does not.
    async fn verify_incoming_room_token(
        &self,
        room_path: &str,
        token: Option<&CoseSign1>,
        expected_bearer_hex: &str,
    ) -> Result<(), ManageOutcome> {
        let Some(token) = token else {
            return Err(manage_error("unauthorized", None));
        };
        let Some(expected_bearer) = device_id_from_hex(expected_bearer_hex) else {
            return Err(manage_error("unauthorized", None));
        };
        match verify_room_token(
            self.inner.wire_identity.as_ref(),
            self.inner.clock.as_ref(),
            &self.inner.revocation_view,
            token,
            expected_bearer,
            room_path,
        )
        .await
        {
            Ok(RoomTokenVerdict::Valid { claims }) => {
                let own_room = !matches!(
                    parse_room_path(room_path),
                    Ok(ParsedRoomPath::OwnerNamed { owner, .. }) if owner != self.peer_id()
                );
                if own_room
                    && self.issued_room_grant(room_path, expected_bearer_hex)
                        != Some(claims.token_id)
                {
                    return Err(manage_error("unauthorized", None));
                }
                Ok(())
            }
            Ok(RoomTokenVerdict::Invalid(_)) | Err(_) => Err(manage_error("unauthorized", None)),
        }
    }

    /// The id of the grant this device has on record for `member_hex` in the room at `room_path`.
    fn issued_room_grant(&self, room_path: &str, member_hex: &str) -> Option<Vec<u8>> {
        let state = self.lock_state();
        match state
            .node
            .load_issued_room_grant(&state.host, room_path, member_hex)
        {
            Ok(token_id) => token_id,
            Err(err) => {
                drop(state);
                self.emit_error(&err);
                None
            }
        }
    }

    /// Whether this device is in the room at `room_path`, or has asked to be and waits for the answer.
    fn takes_part_in(&self, room_path: &str) -> bool {
        let state = self.lock_state();
        state.joining_rooms.contains(room_path)
            || takes_part_in_room(
                self.peer_id(),
                room_path,
                state.node.delivery.rooms.get(room_path),
                state.node.room_token_holder(&state.host, room_path),
            )
    }

    /// The id to issue `bearer_hex` a token for the room under, which is the one it already has when it
    /// has one: a member is invited and then joins, and may join again, and ending its one grant has
    /// to end every token it was given. Two that are issued at once share it for the same reason.
    fn reserve_room_grant(
        &self,
        room_path: &str,
        bearer_hex: &str,
    ) -> Result<Vec<u8>, IdentityStoreError> {
        let mut state = self.lock_state();
        let host = state.host.clone();
        state
            .node
            .reserve_issued_room_grant(&host, room_path, bearer_hex)
    }

    /// Issues `bearer_hex` a `room:member` token under the grant it has on record.
    pub(super) async fn issue_room_member_token(
        &self,
        room_path: &str,
        bearer_hex: &str,
    ) -> Result<CoseSign1, CommsError> {
        let token_id = self
            .reserve_room_grant(room_path, bearer_hex)
            .map_err(|err| CommsError::new(err.to_string(), CODE_MINT_FAILED))?;
        self.sign_room_member_token(room_path, bearer_hex, token_id)
            .await
    }

    async fn sign_room_member_token(
        &self,
        room_path: &str,
        bearer_hex: &str,
        token_id: Vec<u8>,
    ) -> Result<CoseSign1, CommsError> {
        let bearer = device_id_from_hex(bearer_hex).ok_or_else(|| {
            CommsError::new(
                format!("invalid bearer device id: {bearer_hex}"),
                CODE_MINT_FAILED,
            )
        })?;
        let now_ms = self.inner.clock.now_unix_ms();
        let expires = now_ms.saturating_add(ROOM_TOKEN_LIFETIME_MS);
        mint_room_member_grant(
            self.inner.wire_identity.as_ref(),
            self.inner.clock.as_ref(),
            token_id,
            bearer,
            room_path,
            expires,
        )
        .await
        .map_err(|err| CommsError::new(err.to_string(), CODE_MINT_FAILED))
    }

    async fn handle_room_send(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(room_path) = request.scope.path else {
            return manage_error("missing_scope_path", None);
        };
        if let Err(outcome) = self
            .verify_incoming_room_token(&room_path, request.token.as_ref(), &context.peer_id)
            .await
        {
            return outcome;
        }
        if !self.takes_part_in(&room_path) {
            return manage_error("unauthorized", None);
        }
        let ManageParams::RoomSend(rs) = request.command.params else {
            return manage_error("malformed_params", None);
        };
        if rs.sent_at > MAX_ECMA_DATE_MS {
            return manage_error("malformed_params", None);
        }
        let reply_to_bytes = rs.refs.as_deref().and_then(|refs| {
            refs.iter()
                .find(|r| r.relation == "reply")
                .map(|r| r.id.as_slice())
        });
        let sb_json = rs
            .extra
            .get(&"streaming-behavior".to_owned())
            .and_then(|v| match v {
                CborValue::Text(s) => Some(Value::String(s.clone())),
                _ => None,
            });
        let Ok(plan) = plan_handle_room_send(
            self.peer_id(),
            &context.peer_id,
            &room_path,
            &rs.message_id,
            rs.sent_at as f64,
            &rs.text,
            reply_to_bytes,
            sb_json.as_ref(),
        ) else {
            return manage_error("malformed_params", None);
        };

        let effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            let event = match plan {
                RoomSendReceivePlan::Dm {
                    room_path,
                    message,
                    event,
                } => {
                    let mut list = state
                        .node
                        .delivery
                        .dms
                        .get(&room_path)
                        .cloned()
                        .unwrap_or_default();
                    if !list.iter().any(|m| m.id == message.id) {
                        list.push(message);
                        state.node.delivery.dms.set(room_path, list);
                    }
                    event
                }
                RoomSendReceivePlan::Room {
                    room_path,
                    message,
                    event,
                } => {
                    let mut list = state
                        .node
                        .delivery
                        .messages
                        .get(&room_path)
                        .cloned()
                        .unwrap_or_default();
                    if !list.iter().any(|m| m.id == message.id) {
                        list.push(message);
                        state.node.delivery.messages.set(room_path, list);
                    }
                    event
                }
            };
            let peer_id = state.node.peer_id.clone();
            let now_ms = state.host.now_ms();
            state.node.delivery.queue_delivery(&peer_id, event.clone());
            let dfx = state
                .node
                .delivery
                .fire_local_delivery(&peer_id, &event, now_ms);
            let mut out = Vec::with_capacity(dfx.len());
            for item in dfx {
                push_delivery_effect(item, &mut out);
            }
            out
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
        ManageOutcome::Ok(ManageOk::default())
    }

    async fn handle_room_notify(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(room_path) = request.scope.path else {
            return manage_error("missing_scope_path", None);
        };
        if let Err(outcome) = self
            .verify_incoming_room_token(&room_path, request.token.as_ref(), &context.peer_id)
            .await
        {
            return outcome;
        }
        if !self.takes_part_in(&room_path) {
            return manage_error("unauthorized", None);
        }
        let ManageParams::Json(map) = request.command.params else {
            return manage_error("malformed_params", None);
        };
        let Some(raw_event) = map.get(&"event".to_owned()) else {
            return manage_error("malformed_params", None);
        };
        let event_json = cbor_to_json(raw_event);
        let Ok(event) = plan_handle_room_notify(Some(&context.peer_id), &room_path, &event_json)
        else {
            return manage_error("malformed_params", None);
        };

        let effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            let peer_id = state.node.peer_id.clone();
            let now_ms = state.host.now_ms();
            state.node.delivery.queue_delivery(&peer_id, event.clone());
            let dfx = state
                .node
                .delivery
                .fire_local_delivery(&peer_id, &event, now_ms);
            let mut out = Vec::with_capacity(dfx.len());
            for item in dfx {
                push_delivery_effect(item, &mut out);
            }
            out
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
        ManageOutcome::Ok(ManageOk::default())
    }

    async fn handle_room_read(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(room_path) = request.scope.path else {
            return manage_error("missing_scope_path", None);
        };
        if let Err(outcome) = self
            .verify_incoming_room_token(&room_path, request.token.as_ref(), &context.peer_id)
            .await
        {
            return outcome;
        }
        if !self.takes_part_in(&room_path) {
            return manage_error("unauthorized", None);
        }
        let ManageParams::RoomRead(rr) = request.command.params else {
            return manage_error("malformed_params", None);
        };

        let effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            let existing: Vec<(String, Vec<String>)> = state
                .node
                .delivery
                .dms
                .get(&room_path)
                .map(|list| {
                    list.iter()
                        .map(|m| (m.id.clone(), m.read_by.clone()))
                        .collect()
                })
                .or_else(|| {
                    state.node.delivery.messages.get(&room_path).map(|list| {
                        list.iter()
                            .map(|m| (m.id.clone(), m.read_by.clone()))
                            .collect()
                    })
                })
                .unwrap_or_default();

            let plan = plan_handle_room_read(&room_path, &context.peer_id, &rr.messages, &existing);
            let peer_id = state.node.peer_id.clone();
            let now_ms = state.host.now_ms();
            let mut out = Vec::new();
            for update in plan.updates {
                if update.append_reader {
                    if plan.is_dm {
                        if let Some(list) = state.node.delivery.dms.get_mut(&room_path)
                            && let Some(msg) = list.get_mut(update.index)
                            && !msg.read_by.iter().any(|r| r == &context.peer_id)
                        {
                            msg.read_by.push(context.peer_id.clone());
                        }
                    } else if let Some(list) = state.node.delivery.messages.get_mut(&room_path)
                        && let Some(msg) = list.get_mut(update.index)
                        && !msg.read_by.iter().any(|r| r == &context.peer_id)
                    {
                        msg.read_by.push(context.peer_id.clone());
                    }
                }
                state
                    .node
                    .delivery
                    .queue_delivery(&peer_id, update.event.clone());
                for item in state
                    .node
                    .delivery
                    .fire_local_delivery(&peer_id, &update.event, now_ms)
                {
                    push_delivery_effect(item, &mut out);
                }
            }
            out
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
        ManageOutcome::Ok(ManageOk::default())
    }

    async fn handle_room_members(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(room_path) = request.scope.path else {
            return manage_error("missing_scope_path", None);
        };
        if let Err(outcome) = self
            .verify_incoming_room_token(&room_path, request.token.as_ref(), &context.peer_id)
            .await
        {
            return outcome;
        }
        let local_room = self
            .lock_state()
            .node
            .delivery
            .rooms
            .get(&room_path)
            .cloned();
        let plan = plan_handle_room_members(&room_path, local_room.as_ref());
        let Ok(members) = wire_members_from_hexes(&plan.member_ids) else {
            return manage_error(
                "internal_error",
                Some("invalid member device id".to_owned()),
            );
        };
        let extra = if plan.room_state.is_some() {
            room_state_extra_from_room(local_room.as_ref())
        } else {
            CanonicalMap::new()
        };
        ManageOutcome::Ok(RoomMembersOk { members, extra }.into_ok())
    }

    async fn handle_room_join(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(room_path) = request.scope.path else {
            return manage_error("missing_scope_path", None);
        };
        let dm_initiated_by_me = {
            let state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            state.node.dm_requests_initiated_by_me.contains(&room_path)
        };
        let Ok(gate) = plan_handle_room_join_gate(
            self.peer_id(),
            &room_path,
            request.token.is_some(),
            dm_initiated_by_me,
        ) else {
            return manage_error("malformed_params", None);
        };
        match gate {
            RoomJoinGate::Error { code } => manage_error(&code, None),
            RoomJoinGate::VerifyDmSendToken => {
                let Some(ref token) = request.token else {
                    return manage_error("unauthorized", None);
                };
                let user_principal_hex = self
                    .lock_state()
                    .node
                    .get_user_principal_id()
                    .map(str::to_owned);
                let Some(user_dev) = user_principal_hex.as_deref().and_then(device_id_from_hex)
                else {
                    return manage_error("unauthorized", None);
                };
                let Some(expected_bearer) = device_id_from_hex(&context.peer_id) else {
                    return manage_error("unauthorized", None);
                };
                let verdict = verify_dm_send_token(
                    self.inner.wire_identity.as_ref(),
                    self.inner.clock.as_ref(),
                    &self.inner.revocation_view,
                    token,
                    expected_bearer,
                    user_dev,
                )
                .await;
                if !matches!(verdict, DmSendTokenVerdict::Valid { .. }) {
                    return manage_error("unauthorized", None);
                }
                self.admit_room_join(&room_path, &context.peer_id, true)
                    .await
            }
            RoomJoinGate::AutoApprove => {
                self.admit_room_join(&room_path, &context.peer_id, true)
                    .await
            }
            RoomJoinGate::AwaitDecision => {
                self.admit_room_join(&room_path, &context.peer_id, false)
                    .await
            }
        }
    }

    async fn admit_room_join(
        &self,
        room_path: &str,
        requester_id: &str,
        auto_approve: bool,
    ) -> ManageOutcome {
        let decision = if auto_approve {
            None
        } else {
            let (tx, rx) = oneshot::channel::<RoomJoinDecision>();
            let (key, seq, timeout_ms, effects) = {
                let mut state = self.lock_state();
                if state.node.is_shut_down() {
                    return manage_error("shutting_down", None);
                }
                let seq = state.next_pending_join_seq;
                state.next_pending_join_seq = state.next_pending_join_seq.wrapping_add(1);
                let key = state
                    .node
                    .pending_room_joins
                    .insert(room_path, requester_id);
                if let Some((_, old_tx)) =
                    state.pending_join_resolvers.insert(key.clone(), (seq, tx))
                {
                    let _ = old_tx.send(RoomJoinDecision::Reject(Some(
                        "replaced by newer join request".to_owned(),
                    )));
                }
                let now_ms = state.host.now_ms();
                let peer_id = state.node.peer_id.clone();
                let event = DeliveryEvent::RoomJoinRequest {
                    room: room_path.to_owned(),
                    requester_id: requester_id.to_owned(),
                };
                state.node.delivery.queue_delivery(&peer_id, event.clone());
                let dfx = state
                    .node
                    .delivery
                    .fire_local_delivery(&peer_id, &event, now_ms);
                let mut effects = Vec::with_capacity(dfx.len());
                for item in dfx {
                    push_delivery_effect(item, &mut effects);
                }
                let timeout_ms = state.node.options.room_join_approval_timeout_ms;
                (key, seq, timeout_ms, effects)
            };
            let guard = PendingJoinGuard {
                node: self.clone(),
                key,
                seq,
            };
            if !effects.is_empty()
                && let Err(err) = self.execute_effects(effects).await
            {
                self.emit_error(&err);
            }
            let wait_res = tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await;
            drop(guard);
            match wait_res {
                Ok(Ok(RoomJoinDecision::Accept)) => None,
                Ok(Ok(RoomJoinDecision::Reject(reason))) => Some(("reject", reason)),
                Ok(Err(_)) => return manage_error("shutting_down", None),
                Err(_) => Some(("expired", None)),
            }
        };

        if let Some((kind, reason)) = decision
            && let Some(err_resp) = plan_handle_room_join_decision(kind, reason.as_deref())
        {
            return manage_error(err_resp.code, err_resp.message);
        }

        let token_id = match self.reserve_room_grant(room_path, requester_id) {
            Ok(token_id) => token_id,
            Err(IdentityStoreError::Issuer(IssuerIdentityError::WriteLockTimeout(_))) => {
                return manage_error("storage_busy", None);
            }
            Err(err) => {
                return manage_error("internal_error", Some(err.to_string()));
            }
        };
        let Ok(cose) = self
            .sign_room_member_token(room_path, requester_id, token_id)
            .await
        else {
            return manage_error("mint_failed", None);
        };

        let room = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            if let Some(mut room) = state.node.delivery.rooms.get(room_path).cloned() {
                room.version += 1.0;
                record_room_member_op(&mut room, false, true, requester_id);
                refresh_room_membership(&mut room);
                state
                    .node
                    .delivery
                    .rooms
                    .set(room_path.to_owned(), room.clone());
                Some(room)
            } else {
                None
            }
        };

        let member_hexes = room.as_ref().map_or_else(
            || vec![self.peer_id().to_owned(), requester_id.to_owned()],
            |r| r.members.clone(),
        );
        let Ok(members) = wire_members_from_hexes(&member_hexes) else {
            return manage_error(
                "internal_error",
                Some("invalid member device id".to_owned()),
            );
        };
        let extra = room_state_extra_from_room(room.as_ref());
        ManageOutcome::Ok(
            RoomJoinOk {
                granted_token: cose,
                members,
                extra,
            }
            .into_ok(),
        )
    }

    /// Stores the token of an invitation and tells the agent of it.
    ///
    /// Only the room's owner invites to it, and says whether it has this device as a member. If it does not, this device is not in the room until it joins, whatever a record of the room says. If it does, a device that is in the room stays in it, and one that never joined is still only invited: nobody else decides that this device joins a room.
    async fn handle_room_invite(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(room_path) = request.scope.path else {
            return manage_error("missing_scope_path", None);
        };
        if !matches!(
            parse_room_path(&room_path),
            Ok(ParsedRoomPath::OwnerNamed { owner, .. }) if owner == context.peer_id
        ) {
            return manage_error("unauthorized", None);
        }
        let ManageParams::RoomInvite(ri) = request.command.params else {
            return manage_error("malformed_params", None);
        };
        if let Err(outcome) = self
            .verify_incoming_room_token(&room_path, Some(&ri.token), self.peer_id())
            .await
        {
            return outcome;
        }
        let rs_json = ri.extra.get(&"room-state".to_owned()).map(cbor_to_json);
        let inv_json = ri.extra.get(&"inviter-agent".to_owned()).map(cbor_to_json);
        let event = plan_handle_room_invite_event(
            self.peer_id(),
            &room_path,
            rs_json.as_ref(),
            inv_json.as_ref(),
        );
        let token_data = token_data_from_cose_sign1(&ri.token);
        let owner_has_it_as_member = matches!(
            ri.extra.get(&INVITEE_IS_MEMBER_EXT_KEY.to_owned()),
            Some(CborValue::Bool(true))
        );

        let effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            let host = state.host.clone();
            let takes_part = takes_part_in_room(
                self.peer_id(),
                &room_path,
                state.node.delivery.rooms.get(&room_path),
                state.node.room_token_holder(&host, &room_path),
            );
            let holder = if owner_has_it_as_member && takes_part {
                TokenHolder::Member
            } else {
                TokenHolder::Invited
            };
            match state
                .node
                .store_room_token_detailed(&host, &room_path, &token_data, holder)
            {
                Ok(()) => {}
                Err(IdentityStoreError::Issuer(IssuerIdentityError::WriteLockTimeout(_))) => {
                    return manage_error("storage_busy", None);
                }
                Err(err) => {
                    return manage_error("internal_error", Some(err.to_string()));
                }
            }
            let peer_id = state.node.peer_id.clone();
            let now_ms = state.host.now_ms();
            state.node.delivery.queue_delivery(&peer_id, event.clone());
            let dfx = state
                .node
                .delivery
                .fire_local_delivery(&peer_id, &event, now_ms);
            let mut out = Vec::with_capacity(dfx.len());
            for item in dfx {
                push_delivery_effect(item, &mut out);
            }
            out
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
        ManageOutcome::Ok(ManageOk::default())
    }

    async fn handle_room_leave(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
        context: SessionRequestContext,
    ) -> ManageOutcome {
        let Some(room_path) = request.scope.path else {
            return manage_error("missing_scope_path", None);
        };
        if let Err(outcome) = self
            .verify_incoming_room_token(&room_path, request.token.as_ref(), &context.peer_id)
            .await
        {
            return outcome;
        }
        let ManageParams::RoomLeave(rl) = request.command.params else {
            return manage_error("malformed_params", None);
        };
        let reason = rl.extra.get(&"reason".to_owned()).and_then(|v| match v {
            CborValue::Text(s) => Some(s.as_str()),
            _ => None,
        });

        let apply_plan = {
            let state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            let room = state.node.delivery.rooms.get(&room_path).cloned();
            let was_member = room
                .as_ref()
                .is_some_and(|r| r.members.iter().any(|m| m == &context.peer_id));
            let was_invited = room
                .as_ref()
                .is_some_and(|r| r.invited.iter().any(|m| m == &context.peer_id));
            let decliner_name = state
                .node
                .get_agent(&state.host, &context.peer_id)
                .map(|a| a.name);
            plan_handle_room_leave(
                &room_path,
                &context.peer_id,
                room.is_some(),
                was_member,
                was_invited,
                reason,
                decliner_name.as_deref(),
            )
        };

        let (record_member_leave, record_invited_leave, notify_members, event) = match apply_plan {
            RoomLeavePlan::Error { code } => return manage_error(&code, None),
            RoomLeavePlan::NoopOk => return ManageOutcome::Ok(ManageOk::default()),
            RoomLeavePlan::Apply {
                record_member_leave,
                record_invited_leave,
                notify_members,
                event,
            } => (
                record_member_leave,
                record_invited_leave,
                notify_members,
                event,
            ),
        };

        self.revoke_member_grant(&room_path, &context.peer_id).await;

        let effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return manage_error("shutting_down", None);
            }
            let mut dfx: Vec<DeliveryEffect> = Vec::new();
            if let Some(mut room) = state.node.delivery.rooms.get(&room_path).cloned() {
                room.version += 1.0;
                if record_member_leave {
                    record_room_member_op(&mut room, false, false, &context.peer_id);
                }
                if record_invited_leave {
                    record_room_member_op(&mut room, true, false, &context.peer_id);
                }
                refresh_room_membership(&mut room);
                state
                    .node
                    .delivery
                    .rooms
                    .set(room_path.clone(), room.clone());
                dfx.extend(
                    state
                        .node
                        .delivery
                        .broadcast_patch(MeshStatePatch::RoomUpsert { room }),
                );
            }
            let host = state.host.clone();
            let now_ms = host.now_ms();
            let peer_id = state.node.peer_id.clone();
            if notify_members {
                let node = &mut state.node;
                let slot = node.effective_slot().clone();
                let env = DeliveryTokenEnv {
                    slot_store: &node.slot_store,
                    host: &host,
                    slot: &slot,
                };
                dfx.extend(node.delivery.deliver_to_room(
                    &room_path,
                    &event,
                    Some(&context.peer_id),
                    &env,
                ));
            } else {
                state.node.delivery.queue_delivery(&peer_id, event.clone());
                dfx.extend(
                    state
                        .node
                        .delivery
                        .fire_local_delivery(&peer_id, &event, now_ms),
                );
            }
            let mut out = Vec::with_capacity(dfx.len());
            for item in dfx {
                push_delivery_effect(item, &mut out);
            }
            out
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
        ManageOutcome::Ok(ManageOk::default())
    }

    /// Lists pending incoming `room.join` requests awaiting owner approval.
    #[must_use]
    pub fn list_pending_room_joins(&self) -> Vec<PendingRoomJoinEntry> {
        self.lock_state().node.list_pending_room_joins()
    }

    /// Approves a held incoming `room.join` request, minting and returning the member token.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] (`NOT_PENDING`) if no matching request is currently held open.
    pub fn accept_room_join(&self, room_path: &str, requester_id: &str) -> Result<(), CommsError> {
        let tx = {
            let mut state = self.lock_state();
            let key = state.node.accept_room_join(room_path, requester_id)?;
            state
                .pending_join_resolvers
                .remove(&key)
                .map(|(_, tx)| tx)
                .ok_or_else(|| {
                    CommsError::new(
                        format!("No pending room.join for {requester_id} on {room_path}"),
                        CODE_NOT_PENDING,
                    )
                })?
        };
        let _ = tx.send(RoomJoinDecision::Accept);
        Ok(())
    }

    /// Rejects a held incoming `room.join` request with an optional refusal reason.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] (`NOT_PENDING`) if no matching request is currently held open.
    pub fn reject_room_join(
        &self,
        room_path: &str,
        requester_id: &str,
        reason: Option<&str>,
    ) -> Result<(), CommsError> {
        let tx = {
            let mut state = self.lock_state();
            let (key, _) = state
                .node
                .reject_room_join(room_path, requester_id, reason)?;
            state
                .pending_join_resolvers
                .remove(&key)
                .map(|(_, tx)| tx)
                .ok_or_else(|| {
                    CommsError::new(
                        format!("No pending room.join for {requester_id} on {room_path}"),
                        CODE_NOT_PENDING,
                    )
                })?
        };
        let _ = tx.send(RoomJoinDecision::Reject(reason.map(str::to_owned)));
        Ok(())
    }

    pub(super) async fn join_remote_room(
        &self,
        room_path: &str,
        owner: &str,
        local_name: &str,
    ) -> Result<Room, CommsError> {
        let _joining = JoiningRoom::new(self, room_path);
        let outcome = self
            .send_room_request(
                owner,
                build_room_join_command(),
                CapabilityScope {
                    kind: "room".to_owned(),
                    path: Some(room_path.to_owned()),
                },
                None,
            )
            .await;
        let ok = match outcome {
            ManageOutcome::Ok(ok) => ok,
            ManageOutcome::Error(err) => {
                return Err(CommsError::new(
                    format!("Join request for {room_path} was refused ({})", err.code),
                    CODE_JOIN_REFUSED,
                ));
            }
        };
        let parsed = RoomJoinOk::from_ok(&ok).map_err(|_| {
            CommsError::new(
                format!("Join response for {room_path} was malformed"),
                CODE_MALFORMED_RESPONSE,
            )
        })?;
        let token_data = token_data_from_cose_sign1(&parsed.granted_token);
        let member_hexes = member_hexes_from_wire(&parsed.members);
        let room_state = extract_room_state_from_extra(&parsed.extra);

        let mut state = self.lock_state();
        let host = state.host.clone();
        let created_at = agent_comms_types::format_iso_timestamp_ms(host.now_ms() as i64);
        let room = build_remote_joined_room(
            room_path,
            owner,
            local_name,
            &member_hexes,
            room_state.as_ref(),
            &created_at,
        );
        state
            .node
            .store_room_token(&host, room_path, &token_data)
            .map_err(|msg| CommsError::new(msg, CODE_MINT_FAILED))?;
        state.node.record_remote_joined_room(room.clone());
        Ok(room)
    }

    /// Refreshes local membership and metadata of a remote named room via wire `room.members`.
    ///
    /// # Errors
    ///
    /// Returns `ROOM_NOT_FOUND`, `NOT_MEMBER`, `REFRESH_FAILED`, or `MALFORMED_RESPONSE`.
    pub async fn refresh_room_members(&self, room_path: &str) -> Result<Room, CommsError> {
        let (owner, local_name, token, existing) = {
            let state = self.lock_state();
            let token = state.node.load_room_token(&state.host, room_path);
            let start = plan_refresh_room_members_start(room_path, token.is_some())?;
            let Some(token) = token else {
                return Err(CommsError::new(
                    format!("No room:member token for {room_path}"),
                    agent_comms_types::CODE_NOT_MEMBER,
                ));
            };
            (
                start.owner,
                start.local_name,
                cose_sign1_from_token_data(&token),
                state.node.delivery.rooms.get(room_path).cloned(),
            )
        };
        let outcome = self
            .send_room_request(
                &owner,
                build_room_members_command(),
                CapabilityScope {
                    kind: "room".to_owned(),
                    path: Some(room_path.to_owned()),
                },
                Some(token),
            )
            .await;
        let ok = match outcome {
            ManageOutcome::Ok(ok) => ok,
            ManageOutcome::Error(err) => {
                return Err(CommsError::new(
                    format!("room.members refresh for {room_path} failed ({})", err.code),
                    CODE_REFRESH_FAILED,
                ));
            }
        };
        let parsed = RoomMembersOk::from_ok(&ok).map_err(|_| {
            CommsError::new(
                format!("room.members response for {room_path} was malformed"),
                CODE_MALFORMED_RESPONSE,
            )
        })?;
        let member_hexes = member_hexes_from_wire(&parsed.members);
        let room_state = extract_room_state_from_extra(&parsed.extra);

        let mut state = self.lock_state();
        let created_at = agent_comms_types::format_iso_timestamp_ms(state.host.now_ms() as i64);
        let refreshed = build_refreshed_room(
            room_path,
            &owner,
            &local_name,
            existing.as_ref(),
            &member_hexes,
            room_state.as_ref(),
            &created_at,
        );
        state
            .node
            .delivery
            .rooms
            .set(room_path.to_owned(), refreshed.clone());
        Ok(refreshed)
    }

    /// Executes the requester's half of two-round DM consent against `counterpart`.
    ///
    /// # Errors
    ///
    /// Returns `INVALID_NAME`, `JOIN_REFUSED`, or `MALFORMED_RESPONSE`.
    pub async fn request_dm_access(
        &self,
        counterpart: &str,
        dm_send_grant: Option<CoseSign1>,
    ) -> Result<(), CommsError> {
        let dm_path = self
            .lock_state()
            .node
            .begin_request_dm_access(counterpart)?;
        let outcome = self
            .send_room_request(
                counterpart,
                build_room_join_command(),
                CapabilityScope {
                    kind: "room".to_owned(),
                    path: Some(dm_path.clone()),
                },
                dm_send_grant,
            )
            .await;
        let ok = match outcome {
            ManageOutcome::Ok(ok) => ok,
            ManageOutcome::Error(err) => {
                return Err(CommsError::new(
                    format!(
                        "DM access request to {counterpart} was refused ({})",
                        err.code
                    ),
                    CODE_JOIN_REFUSED,
                ));
            }
        };
        let parsed = RoomJoinOk::from_ok(&ok).map_err(|_| {
            CommsError::new(
                format!("DM access response from {counterpart} was malformed"),
                CODE_MALFORMED_RESPONSE,
            )
        })?;
        let token_data = token_data_from_cose_sign1(&parsed.granted_token);
        let mut state = self.lock_state();
        let host = state.host.clone();
        state
            .node
            .store_room_token(&host, &dm_path, &token_data)
            .map_err(|msg| CommsError::new(msg, CODE_MINT_FAILED))
    }

    pub(super) async fn leave_remote_room(
        &self,
        room_path: &str,
        owner_id: &str,
        reason: Option<&str>,
    ) -> Result<(), CommsError> {
        let token = {
            let state = self.lock_state();
            let tok = state.node.load_room_token(&state.host, room_path);
            let _ = agent_comms_core::room_lifecycle::plan_leave_remote_room(
                room_path,
                tok.is_some(),
                reason,
            )?;
            let Some(tok) = tok else {
                return Err(CommsError::new(
                    format!("No room:member token for {room_path}"),
                    agent_comms_types::CODE_NOT_MEMBER,
                ));
            };
            cose_sign1_from_token_data(&tok)
        };
        let outcome = self
            .send_room_request(
                owner_id,
                ManageCommand {
                    verb: CapabilityVerb(ROOM_MEMBER_CAPABILITY.to_owned()),
                    params: build_room_leave_params(reason),
                },
                CapabilityScope {
                    kind: "room".to_owned(),
                    path: Some(room_path.to_owned()),
                },
                Some(token),
            )
            .await;
        match outcome {
            ManageOutcome::Ok(_) => {
                let mut state = self.lock_state();
                let host = state.host.clone();
                if let Err(err) = state.node.delete_room_token(&host, room_path) {
                    self.emit_error(&err);
                }
                let _ = state.node.delivery.rooms.remove(room_path);
                let _ = state.node.delivery.messages.remove(room_path);
                Ok(())
            }
            ManageOutcome::Error(err) => Err(CommsError::new(
                format!("Leaving {room_path} failed ({})", err.code),
                CODE_LEAVE_FAILED,
            )),
        }
    }

    pub(super) async fn send_wire_room_invite(
        &self,
        room: &Room,
        target_id: &str,
        inviter_name: Option<&str>,
        inviter_cwd: Option<&str>,
    ) -> Result<(), CommsError> {
        let Some(invitee) = device_id_from_hex(target_id) else {
            return Err(CommsError::new(
                format!("Invalid invitee hex: {target_id:?}"),
                agent_comms_types::errors::CODE_INVALID_NAME,
            ));
        };
        let cose = self.issue_room_member_token(&room.id, target_id).await?;
        let outcome = self
            .send_room_request(
                target_id,
                ManageCommand {
                    verb: CapabilityVerb(ROOM_MEMBER_CAPABILITY.to_owned()),
                    params: build_room_invite_params(
                        invitee,
                        cose,
                        room,
                        inviter_name,
                        inviter_cwd,
                    ),
                },
                CapabilityScope {
                    kind: "room".to_owned(),
                    path: Some(room.id.clone()),
                },
                None,
            )
            .await;
        match outcome {
            ManageOutcome::Ok(_) => Ok(()),
            ManageOutcome::Error(err) => Err(CommsError::new(
                format!(
                    "Invite to {target_id} for {} failed ({})",
                    room.id, err.code
                ),
                CODE_INVITE_FAILED,
            )),
        }
    }

    pub(crate) async fn record_revocation_entry(
        &self,
        entry: &RevocationEntry,
    ) -> Result<(), RevocationError> {
        self.inner
            .revocation_view
            .verify_and_insert(entry, self.inner.wire_identity.as_ref())
            .await
    }

    pub(super) async fn broadcast_revocation(&self, entries: Vec<RevocationEntry>) {
        if entries.is_empty() {
            return;
        }
        let sessions: Vec<Arc<wire_mesh_kernel::domain::Session>> = {
            let state = self.lock_state();
            state
                .peer_sessions
                .values()
                .map(|(_, s)| Arc::clone(s))
                .collect()
        };
        // A peer that has stopped reading must not keep a revocation from the others.
        let mut sends = tokio::task::JoinSet::new();
        for session in sessions {
            let entries = entries.clone();
            sends.spawn(async move {
                let _ = tokio::time::timeout(
                    STUCK_SEND_LIMIT,
                    session.send_revocation_announce(entries),
                )
                .await;
            });
        }
        finish_or_leave(sends, PEER_SEND_WAIT).await;
        if let Some(hub_session) = self.inner.hub.current_session() {
            let _ = hub_session.send_revocation_announce(entries).await;
        }
    }

    /// Ends `member_id`'s issued `room:member` grant in `room_id`, if one was recorded, and announces
    /// its revocation.
    ///
    /// The record goes first. This device takes no token without it, so the grant has ended here even
    /// when the revocation, which is for the other members, cannot be made.
    pub async fn revoke_member_grant(&self, room_id: &str, member_id: &str) {
        let Some(token_id) = self.issued_room_grant(room_id, member_id) else {
            return;
        };
        let deleted = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            state
                .node
                .delete_issued_room_grant(&host, room_id, member_id)
        };
        if let Err(err) = deleted {
            self.emit_error(&err.to_string());
        }
        let now_ms = self.inner.clock.now_unix_ms();
        let entry = match mint_revocation_entry(self.inner.wire_identity.as_ref(), token_id, now_ms)
            .await
        {
            Ok(e) => e,
            Err(err) => {
                self.emit_error(&format!("mint revocation failed: {err}"));
                return;
            }
        };
        if let Err(err) = self.record_revocation_entry(&entry).await {
            self.emit_error(&format!("record revocation failed: {err}"));
            return;
        }
        self.broadcast_revocation(vec![entry]).await;
    }

    async fn emit_local_delivery_events(&self, events: Vec<DeliveryEvent>) {
        if events.is_empty() {
            return;
        }
        let effects = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return;
            }
            let now_ms = state.host.now_ms();
            let peer_id = state.node.peer_id.clone();
            let mut fx = Vec::new();
            for event in events {
                state.node.delivery.queue_delivery(&peer_id, event.clone());
                for item in state
                    .node
                    .delivery
                    .fire_local_delivery(&peer_id, &event, now_ms)
                {
                    push_delivery_effect(item, &mut fx);
                }
            }
            fx
        };
        if !effects.is_empty()
            && let Err(err) = self.execute_effects(effects).await
        {
            self.emit_error(&err);
        }
    }

    pub(super) async fn expire_pending_room_requests(&self) {
        let now_ms = self.inner.clock.now_unix_ms();
        let events: Vec<DeliveryEvent> = {
            let mut state = self.lock_state();
            if state.pending_room_requests.is_empty() || state.node.is_shut_down() {
                return;
            }
            state
                .pending_room_requests
                .expire(now_ms)
                .into_iter()
                .filter_map(|item| item.delivery_event)
                .collect()
        };
        self.emit_local_delivery_events(events).await;
    }

    pub(super) async fn send_room_request_to_member(
        &self,
        member_id: &str,
        room_path: &str,
        token: CoseSign1,
        params: ManageParams,
    ) -> SendOutcome {
        self.expire_pending_room_requests().await;
        let command = ManageCommand {
            verb: CapabilityVerb(ROOM_MEMBER_CAPABILITY.to_owned()),
            params: params.clone(),
        };
        let scope = CapabilityScope {
            kind: "room".to_owned(),
            path: Some(room_path.to_owned()),
        };
        let outcome = self
            .send_room_request_classified(member_id, command, scope, Some(token))
            .await;
        if let SendOutcome::Undelivered { reason } = outcome {
            let queued_at = self.inner.clock.now_unix_ms();
            let message_id = extract_room_send_message_id(&params);
            let evicted_events: Vec<DeliveryEvent> = {
                let mut state = self.lock_state();
                if state.node.is_shut_down() {
                    Vec::new()
                } else {
                    state
                        .pending_room_requests
                        .enqueue(
                            member_id,
                            PendingRoomRequestEntry {
                                room_path: room_path.to_owned(),
                                params,
                                queued_at,
                                reason,
                                message_id,
                            },
                        )
                        .into_iter()
                        .filter_map(|ev| ev.delivery_event)
                        .collect()
                }
            };
            self.emit_local_delivery_events(evicted_events).await;
        }
        outcome
    }

    pub(super) async fn flush_pending_room_requests(&self, member_id: &str) {
        self.expire_pending_room_requests().await;
        let queue = {
            let mut state = self.lock_state();
            if state.node.is_shut_down() {
                return;
            }
            state.pending_room_requests.take_member_queue(member_id)
        };
        if queue.is_empty() {
            return;
        }

        let mut emitted = Vec::new();
        for pending in queue {
            let token_opt = {
                let state = self.lock_state();
                if state.node.is_shut_down() {
                    return;
                }
                state.node.load_room_token(&state.host, &pending.room_path)
            };
            let Some(token_data) = token_opt else {
                if let Some(ev) = build_delivery_status_event(
                    member_id,
                    &pending.room_path,
                    pending.message_id.as_deref(),
                    MessageDelivery::Dropped,
                ) {
                    emitted.push(ev);
                }
                continue;
            };
            let command = ManageCommand {
                verb: CapabilityVerb(ROOM_MEMBER_CAPABILITY.to_owned()),
                params: pending.params.clone(),
            };
            let scope = CapabilityScope {
                kind: "room".to_owned(),
                path: Some(pending.room_path.clone()),
            };
            let outcome = self
                .send_room_request_classified(
                    member_id,
                    command,
                    scope,
                    Some(cose_sign1_from_token_data(&token_data)),
                )
                .await;
            let (kind, code_or_reason) = match &outcome {
                SendOutcome::Delivered => ("delivered", None),
                SendOutcome::Refused { code, .. } => ("refused", Some(code.as_str())),
                SendOutcome::Undelivered { reason } => {
                    let r = match reason {
                        agent_comms_types::TransientSendFailure::Timeout => "timeout",
                        agent_comms_types::TransientSendFailure::ConnectionLost => {
                            "connection_lost"
                        }
                        agent_comms_types::TransientSendFailure::NotConnected => "not_connected",
                    };
                    ("undelivered", Some(r))
                }
            };
            match finish_flushed_request(
                member_id,
                &pending.room_path,
                pending.message_id.as_deref(),
                kind,
                code_or_reason,
            ) {
                FlushRetryDecision::DeliverStatus { event } => {
                    if let Some(ev) = event {
                        emitted.push(ev);
                    }
                }
                FlushRetryDecision::Requeue { reason } => {
                    let mut state = self.lock_state();
                    if state.node.is_shut_down() {
                        return;
                    }
                    for ev in state.pending_room_requests.enqueue(
                        member_id,
                        PendingRoomRequestEntry {
                            room_path: pending.room_path,
                            params: pending.params,
                            queued_at: pending.queued_at,
                            reason,
                            message_id: pending.message_id,
                        },
                    ) {
                        if let Some(dev) = ev.delivery_event {
                            emitted.push(dev);
                        }
                    }
                }
            }
        }
        self.emit_local_delivery_events(emitted).await;
    }

    pub(super) async fn send_dm_with_delivery_impl(
        &self,
        from: &str,
        to: &str,
        content: &str,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<SentDm, CommsError> {
        enum RouteChoice {
            SelfDm(String),
            RemoteDm {
                key: String,
                token: Option<CapabilityTokenData>,
            },
        }
        let route_choice = {
            let state = self.lock_state();
            let target = state.node.get_agent(&state.host, to);
            let route = agent_comms_core::room_messaging::plan_send_dm_recipient(
                from,
                to,
                target.is_some(),
                target.map(|a| a.visibility),
            )?;
            match route {
                agent_comms_core::room_messaging::SendDmRoute::SelfDm { key } => {
                    RouteChoice::SelfDm(key)
                }
                agent_comms_core::room_messaging::SendDmRoute::RemoteDm { key } => {
                    let tok = if from == self.inner.peer_id {
                        state.node.load_room_token(&state.host, &key)
                    } else {
                        None
                    };
                    RouteChoice::RemoteDm { key, token: tok }
                }
            }
        };

        match route_choice {
            RouteChoice::SelfDm(key) => {
                let (msg, effects) = {
                    let mut state = self.lock_state();
                    let host = state.host.clone();
                    let mut msg_bytes = [0u8; 16];
                    host.fill_random(&mut msg_bytes)
                        .map_err(|e| CommsError::new(e.message, "HOST_ERROR"))?;
                    let timestamp =
                        agent_comms_types::format_iso_timestamp_ms(host.now_ms() as i64);
                    let msg = agent_comms_core::room_messaging::build_dm_message(
                        from,
                        to,
                        content,
                        &msg_bytes,
                        &timestamp,
                        streaming_behavior,
                    );
                    let mut list = state
                        .node
                        .delivery
                        .dms
                        .get(&key)
                        .cloned()
                        .unwrap_or_default();
                    list.push(msg.clone());
                    state.node.delivery.dms.set(key, list);
                    let now_ms = host.now_ms();
                    let event = DeliveryEvent::Dm {
                        message: msg.clone(),
                    };
                    state.node.delivery.queue_delivery(to, event.clone());
                    let dfx = state.node.delivery.fire_local_delivery(to, &event, now_ms);
                    let mut effects = Vec::with_capacity(dfx.len());
                    for item in dfx {
                        push_delivery_effect(item, &mut effects);
                    }
                    (msg, effects)
                };
                if !effects.is_empty()
                    && let Err(err) = self.execute_effects(effects).await
                {
                    self.emit_error(&err);
                }
                Ok(SentDm {
                    message: msg,
                    delivery: MessageDelivery::Delivered,
                })
            }
            RouteChoice::RemoteDm { key, token } => {
                let tok = match token {
                    Some(t) => t,
                    None => {
                        self.request_dm_access(to, None).await?;
                        let state = self.lock_state();
                        state
                            .node
                            .load_room_token(&state.host, &key)
                            .ok_or_else(|| {
                                CommsError::new(
                                    format!("No room:member token for {key}"),
                                    agent_comms_types::CODE_NOT_MEMBER,
                                )
                            })?
                    }
                };
                let (msg, msg_bytes, sent_at_ms) = {
                    let mut state = self.lock_state();
                    let host = state.host.clone();
                    let mut msg_bytes = [0u8; 16];
                    host.fill_random(&mut msg_bytes)
                        .map_err(|e| CommsError::new(e.message, "HOST_ERROR"))?;
                    let now_unix = self.inner.clock.now_unix_ms();
                    let timestamp =
                        agent_comms_types::format_iso_timestamp_ms(host.now_ms() as i64);
                    let msg = agent_comms_core::room_messaging::build_dm_message(
                        from,
                        to,
                        content,
                        &msg_bytes,
                        &timestamp,
                        streaming_behavior,
                    );
                    let mut list = state
                        .node
                        .delivery
                        .dms
                        .get(&key)
                        .cloned()
                        .unwrap_or_default();
                    list.push(msg.clone());
                    state.node.delivery.dms.set(key.clone(), list);
                    (msg, msg_bytes, now_unix)
                };
                let params = build_room_send_params(
                    msg_bytes.to_vec(),
                    sent_at_ms,
                    content.to_owned(),
                    None,
                    streaming_behavior,
                );
                let outcome = self
                    .send_room_request_to_member(to, &key, cose_sign1_from_token_data(&tok), params)
                    .await;
                let delivery =
                    agent_comms_core::room_messaging::finish_send_dm_outcome(to, &outcome)?;
                Ok(SentDm {
                    message: msg,
                    delivery,
                })
            }
        }
    }

    pub(super) async fn send_room_message_with_deliveries_impl(
        &self,
        room_id_or_name: &str,
        from: &str,
        content: &str,
        reply_to: Option<&str>,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> Result<agent_comms_core::comms_store::SentRoomMessage, CommsError> {
        let (room_id, msg, msg_bytes, sent_at_ms, reply_to_bytes, recipients, token) = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            let room_id = state.node.resolve_room_id(room_id_or_name)?;
            let room = state.node.delivery.rooms.get(&room_id).cloned();
            let room_exists = room.is_some();
            let is_member = room
                .as_ref()
                .is_some_and(|r| r.members.iter().any(|m| m == from));
            let members = room.map_or_else(Vec::new, |r| r.members);
            let token_opt = if from == self.inner.peer_id {
                state.node.load_room_token(&host, &room_id)
            } else {
                None
            };
            let mut msg_bytes = [0u8; 16];
            host.fill_random(&mut msg_bytes)
                .map_err(|e| CommsError::new(e.message, "HOST_ERROR"))?;
            let sent_at_ms = self.inner.clock.now_unix_ms();
            let timestamp = agent_comms_types::format_iso_timestamp_ms(host.now_ms() as i64);
            let plan = agent_comms_core::room_messaging::plan_send_room_message(
                &room_id,
                room_exists,
                is_member,
                token_opt.is_some(),
                from,
                content,
                &msg_bytes,
                &timestamp,
                reply_to,
                streaming_behavior,
                &members,
            )?;
            let Some(token) = token_opt else {
                return Err(CommsError::new(
                    format!("No room:member token for {room_id}"),
                    agent_comms_types::CODE_NOT_MEMBER,
                ));
            };
            let mut list = state
                .node
                .delivery
                .messages
                .get(&room_id)
                .cloned()
                .unwrap_or_default();
            list.push(plan.message.clone());
            state.node.delivery.messages.set(room_id.clone(), list);
            (
                room_id,
                plan.message,
                msg_bytes,
                sent_at_ms,
                plan.reply_to_bytes,
                plan.recipients,
                token,
            )
        };

        let params = build_room_send_params(
            msg_bytes.to_vec(),
            sent_at_ms,
            content.to_owned(),
            reply_to_bytes,
            streaming_behavior,
        );
        let cose = cose_sign1_from_token_data(&token);
        let mut deliveries = Vec::with_capacity(recipients.len());
        for member_id in recipients {
            let outcome = self
                .send_room_request_to_member(&member_id, &room_id, cose.clone(), params.clone())
                .await;
            let pd = member_delivery_from_outcome(&member_id, &outcome);
            deliveries.push(MemberDelivery {
                member: pd.member,
                delivery: pd.delivery,
            });
        }
        Ok(agent_comms_core::comms_store::SentRoomMessage {
            message: msg,
            deliveries,
        })
    }

    async fn handle_account_join(
        &self,
        request: wire_mesh_kernel::domain::IncomingManageRequest,
    ) -> ManageOutcome {
        self.prune_expired_account_invites();
        let ManageParams::Json(ref map) = request.command.params else {
            return manage_error("invalid_invite", None);
        };
        let extract_param = |key: &str| match map.get(&key.to_owned()) {
            None | Some(CborValue::Null) => ParamField::Absent,
            Some(CborValue::Text(s)) => ParamField::Text(s.clone()),
            Some(_) => ParamField::InvalidType,
        };
        let code_param = extract_param("code");
        let label_param = extract_param("label");
        let machine_param = extract_param("machine");

        let outcome: Result<(String, String), ManageOutcome> = {
            let mut state = self.lock_state();
            let host = state.host.clone();
            match state
                .node
                .account_invites
                .begin_redeem(&code_param, &label_param, &machine_param)
            {
                BeginRedeemStep::Error { code } => Err(manage_error(code, None)),
                BeginRedeemStep::Ready { code, petname } => {
                    if let Some((machine, label)) = petname
                        && let Err(err) = state.node.set_petname(&host, &machine, &label)
                    {
                        Err(manage_error("invalid_label", Some(err.to_string())))
                    } else {
                        let slot_data_dir = state.node.effective_slot().data_dir.clone();
                        match resolve_data_dir(&host, slot_data_dir.as_deref(), None) {
                            Err(err) => Err(manage_error("account_unavailable", Some(err))),
                            Ok(data_dir) => {
                                let user_opts = UserIdentityOptions {
                                    dir: Some(data_dir),
                                };
                                match read_account_contents(&host, Some(&user_opts)) {
                                    Err(err) => Err(manage_error(
                                        "account_unavailable",
                                        Some(err.to_string()),
                                    )),
                                    Ok(contents) => match state
                                        .node
                                        .account_invites
                                        .commit_redeem(&host, &code, &contents)
                                    {
                                        Ok(sealed) => Ok((code, sealed)),
                                        Err(err) => {
                                            Err(manage_error("invite_refused", Some(err.message)))
                                        }
                                    },
                                }
                            }
                        }
                    }
                }
            }
        };

        match outcome {
            Ok((code, sealed)) => {
                let tx = self
                    .inner
                    .account_invite_settlers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&code);
                if let Some(sender) = tx {
                    let _ = sender.send(AccountInviteOutcome::Redeemed);
                }
                let mut extra = CanonicalMap::new();
                let _ = extra.insert("sealed".to_owned(), CborValue::Text(sealed));
                ManageOutcome::Ok(ManageOk { extra })
            }
            Err(err_outcome) => err_outcome,
        }
    }
}
