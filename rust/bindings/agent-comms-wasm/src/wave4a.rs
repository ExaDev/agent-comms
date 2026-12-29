//! Wasm bindings for Wave 4A (`#504`, `#505`, `#506`): room discovery extraction,
//! durable room-notice logs, room verb router, room lifecycle, room protocol, and room messaging.

use agent_comms_core::room_discovery::{
    DiscoveredRoom, HostedRoomAdvert, parse_hosted_room_advert,
};
use agent_comms_core::room_lifecycle::{
    CODE_JOIN_REFUSED, CODE_MALFORMED_RESPONSE, CODE_REFRESH_FAILED, build_refreshed_room,
    build_remote_joined_room, classify_present_dm_grant, parse_bearer_device_id, plan_create_room,
    plan_decline_invite, plan_destroy_room, plan_invite_to_room, plan_join_room_start,
    plan_kick_from_room, plan_leave_remote_room, plan_leave_room, plan_list_rooms,
    plan_refresh_room_members_start, plan_request_dm_access_start, prepare_dm_send_grant_mint,
    prepare_room_member_grant_mint, resolve_lifecycle_room_id,
};
use agent_comms_core::room_messaging::{
    build_dm_message, filter_room_messages, finish_send_dm_outcome, member_delivery_from_outcome,
    plan_send_dm_recipient, plan_send_room_message,
};
use agent_comms_core::room_notice_log::{
    RoomNoticeLogOptions, data_sync_head_key, encode_room_notice_cbor, plan_data_sync_append,
    prepare_room_notice_sign,
};
use agent_comms_core::room_protocol::{
    PendingRoomJoinTable, PendingRoomRequestEntry, PendingRoomRequestQueue, finish_flushed_request,
    plan_handle_room_invite_event, plan_handle_room_join_decision, plan_handle_room_join_gate,
    plan_handle_room_leave, plan_handle_room_members, plan_handle_room_notify,
    plan_handle_room_read, plan_handle_room_send, room_state_map_from_room,
};
use agent_comms_core::room_router::{FRAME_VERB, extract_params_verb};
use agent_comms_core::room_wire_extensions::{
    INVITEE_IS_MEMBER_EXT_KEY, RoomStateExtension, parse_room_state_extension,
};
use agent_comms_core::send_outcome::SendOutcome;
use agent_comms_core::wire_mesh_bridge::{
    FixedClock, VerifierIdentity, block_on_ready, token_data_from_cose_sign1,
};
use agent_comms_core::wire_protocol::is_mesh_message;
use agent_comms_types::{
    CommsError, Room, RoomMessage, RoomType, StreamingBehavior, TransientSendFailure, Visibility,
};
use js_sys::{Array, Object, Reflect, Uint8Array};
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;
use wire_mesh_kernel::domain::mint::MintError;
use wire_mesh_kernel::domain::room_path::{bytes_to_hex, device_id_from_hex, device_id_to_hex};
use wire_mesh_kernel::domain::tokens::{TokenVerdict, verify_capability_token};
use wire_mesh_kernel::wire::identity::DeviceId;
use wire_mesh_kernel::wire::room::MessageRef;

use crate::wave2a::{
    capability_token_to_js, err_comms, ok_js, parse_capability_token_js, prop_get, prop_set,
};
use crate::wave3a::{
    js_to_cose_token, js_to_device_id, js_to_identity_key, js_to_revocation_check, mint_refusal_js,
    to_js_err, token_claims_to_js, u64_ms_from_f64,
};
use crate::{comms_result_to_js, js_to_serde, serde_to_js};

fn is_plain_object(val: &JsValue) -> bool {
    !val.is_undefined() && !val.is_null() && val.is_object() && !Array::is_array(val)
}

fn as_nonneg_exact_int(val: &JsValue) -> Option<u64> {
    let n = val.as_f64()?;
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > (u64::MAX as f64) {
        return None;
    }
    Some(n as u64)
}

fn validate_device_bytes(val: &JsValue) -> Option<String> {
    if !val.is_instance_of::<Uint8Array>() {
        return None;
    }
    let bytes = Uint8Array::new(val).to_vec();
    let fixed: [u8; 32] = bytes.try_into().ok()?;
    Some(device_id_to_hex(&DeviceId(fixed)))
}

fn extract_room_state_ext(obj: &JsValue) -> Option<RoomStateExtension> {
    let raw = prop_get(obj, "room-state").ok()?;
    if !is_plain_object(&raw) {
        return None;
    }
    let mut map = Map::new();
    for key in ["name", "description", "type"] {
        if let Ok(v) = prop_get(&raw, key)
            && let Some(s) = v.as_string()
        {
            map.insert(key.to_owned(), Value::String(s));
        }
    }
    parse_room_state_extension(&Value::Object(map))
}

fn extract_inviter_agent_json(obj: &JsValue) -> Option<Value> {
    let raw = prop_get(obj, "inviter-agent").ok()?;
    if !is_plain_object(&raw) {
        return None;
    }
    let mut map = Map::new();
    for key in ["name", "cwd"] {
        if let Ok(v) = prop_get(&raw, key)
            && let Some(s) = v.as_string()
        {
            map.insert(key.to_owned(), Value::String(s));
        }
    }
    Some(Value::Object(map))
}

fn extract_members_hex_array(val: &JsValue) -> Option<Vec<String>> {
    if !Array::is_array(val) {
        return None;
    }
    let arr: &Array = val.unchecked_ref();
    let mut hexes = Vec::with_capacity(arr.length() as usize);
    for entry in arr.iter() {
        if !is_plain_object(&entry) {
            return None;
        }
        let dev = prop_get(&entry, "device").ok()?;
        let hex = validate_device_bytes(&dev)?;
        hexes.push(hex);
    }
    Some(hexes)
}

fn extract_outcome_code(outcome: &JsValue) -> String {
    prop_get(outcome, "code")
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| "undefined".to_owned())
}

fn js_to_room_vec(val: &JsValue) -> Result<Vec<Room>, JsValue> {
    if val.is_undefined() || val.is_null() {
        return Ok(Vec::new());
    }
    js_to_serde(val)
}

fn js_to_discovered_vec(val: &JsValue) -> Result<Vec<DiscoveredRoom>, JsValue> {
    if val.is_undefined() || val.is_null() {
        return Ok(Vec::new());
    }
    js_to_serde(val)
}

fn js_to_send_outcome(val: &JsValue) -> Result<SendOutcome, JsValue> {
    let kind = prop_get(val, "kind")?
        .as_string()
        .ok_or_else(|| to_js_err("SendOutcome.kind must be a string"))?;
    match kind.as_str() {
        "delivered" => Ok(SendOutcome::Delivered),
        "undelivered" => {
            let reason = match prop_get(val, "reason")?.as_string().as_deref() {
                Some("timeout") => TransientSendFailure::Timeout,
                Some("connection_lost") => TransientSendFailure::ConnectionLost,
                _ => TransientSendFailure::NotConnected,
            };
            Ok(SendOutcome::Undelivered { reason })
        }
        "refused" => {
            let code = prop_get(val, "code")?
                .as_string()
                .unwrap_or_else(|| "unknown".to_owned());
            let message = prop_get(val, "message").ok().and_then(|v| v.as_string());
            Ok(SendOutcome::Refused { code, message })
        }
        other => Err(to_js_err(&format!("Unknown SendOutcome.kind: {other}"))),
    }
}

fn js_to_room_type(val: &str) -> Result<RoomType, JsValue> {
    match val {
        "public" => Ok(RoomType::Public),
        "private" => Ok(RoomType::Private),
        "secret" => Ok(RoomType::Secret),
        other => Err(to_js_err(&format!("Unknown RoomType: {other}"))),
    }
}

fn error_code_js(code: &str) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::FALSE);
    prop_set(&obj, "code", &JsValue::from_str(code));
    obj.into()
}

fn validate_hosted_advert_js(candidate: &JsValue) -> Option<HostedRoomAdvert> {
    if !is_plain_object(candidate) {
        return None;
    }
    let mut map = Map::new();
    let path = prop_get(candidate, "path").ok()?.as_string()?;
    let name = prop_get(candidate, "name").ok()?.as_string()?;
    let room_type = prop_get(candidate, "type").ok()?.as_string()?;
    map.insert("path".to_owned(), Value::String(path));
    map.insert("name".to_owned(), Value::String(name));
    map.insert("type".to_owned(), Value::String(room_type));
    if Reflect::has(candidate, &JsValue::from_str("description")).unwrap_or(false) {
        let desc = prop_get(candidate, "description").ok()?;
        if !desc.is_undefined() {
            let s = desc.as_string()?;
            map.insert("description".to_owned(), Value::String(s));
        }
    }
    parse_hosted_room_advert(&Value::Object(map))
}

// ---------------------------------------------------------------------------
// Constants + room_discovery + shared token verify/mint helpers
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = frameVerb)]
#[must_use]
pub fn wasm_frame_verb() -> String {
    FRAME_VERB.to_owned()
}

#[wasm_bindgen(js_name = deviceIdFromHex)]
pub fn wasm_device_id_from_hex(hex: &str) -> Result<Uint8Array, JsValue> {
    let dev = device_id_from_hex(hex)
        .ok_or_else(|| to_js_err(&format!("Invalid device-id hex: {hex:?}")))?;
    Ok(Uint8Array::from(dev.0.as_slice()))
}

#[wasm_bindgen(js_name = deviceIdToHex)]
pub fn wasm_device_id_to_hex(bytes: &JsValue) -> Result<String, JsValue> {
    let dev = js_to_device_id(bytes)?;
    Ok(device_id_to_hex(&dev))
}

#[wasm_bindgen(js_name = extractDiscoveredRooms)]
pub fn wasm_extract_discovered_rooms(known_devices: &JsValue) -> Result<JsValue, JsValue> {
    let arr = Array::from(known_devices);
    let mut discovered = Vec::new();
    for entry in arr.iter() {
        if !is_plain_object(&entry) {
            continue;
        }
        let Some(device_id) = prop_get(&entry, "deviceId")
            .ok()
            .and_then(|v| v.as_string())
        else {
            continue;
        };
        let Ok(advert) = prop_get(&entry, "advert") else {
            continue;
        };
        if !is_plain_object(&advert) {
            continue;
        }
        let Ok(hosted) = prop_get(&advert, "room/hosted") else {
            continue;
        };
        if !Array::is_array(&hosted) {
            continue;
        }
        let hosted_arr: &Array = hosted.unchecked_ref();
        for candidate in hosted_arr.iter() {
            let Some(valid) = validate_hosted_advert_js(&candidate) else {
                continue;
            };
            discovered.push(DiscoveredRoom {
                path: valid.path,
                name: valid.name,
                r#type: valid.r#type,
                description: valid.description,
                owner_device_id: device_id.clone(),
            });
        }
    }
    serde_to_js(&discovered)
}

#[wasm_bindgen(js_name = verifyCapabilityTokenResolved)]
pub fn wasm_verify_capability_token_resolved(
    token: &JsValue,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
    revocation_entries: &JsValue,
    expected_bearer: JsValue,
) -> Result<JsValue, JsValue> {
    let cose = js_to_cose_token(token)?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let clock = FixedClock(u64_ms_from_f64(now_ms));
    let revocation = js_to_revocation_check(revocation_entries)?;
    let bearer = if expected_bearer.is_undefined() || expected_bearer.is_null() {
        None
    } else {
        Some(js_to_device_id(&expected_bearer)?)
    };

    let verdict = block_on_ready(verify_capability_token(
        &verifier,
        &clock,
        &revocation,
        &cose,
        bearer,
    ))
    .map_err(to_js_err)?;

    match verdict {
        TokenVerdict::Valid {
            claims,
            root_issuer,
            root_issuer_key,
            effective_expires,
        } => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "claims", &token_claims_to_js(&claims));
            prop_set(
                &obj,
                "rootIssuer",
                &Uint8Array::from(root_issuer.0.as_slice()).into(),
            );
            let root_key = Object::new();
            prop_set(
                &root_key,
                "alg",
                &JsValue::from_f64(root_issuer_key.alg as f64),
            );
            prop_set(
                &root_key,
                "public-key",
                &Uint8Array::from(root_issuer_key.public_key.as_slice()).into(),
            );
            prop_set(&obj, "rootIssuerKey", &root_key.into());
            prop_set(
                &obj,
                "effectiveExpires",
                &JsValue::from_f64(effective_expires as f64),
            );
            Ok(obj.into())
        }
        TokenVerdict::Invalid(reason) => Ok(mint_refusal_js(reason.reason_code())),
    }
}

#[wasm_bindgen(js_name = prepareRoomMemberGrantMint)]
pub fn wasm_prepare_room_member_grant_mint(
    issuer_device_id: &JsValue,
    issuer_identity_key: &JsValue,
    now_ms: f64,
    token_id: &[u8],
    bearer_hex: &str,
    room_path: &str,
) -> Result<JsValue, JsValue> {
    let issuer_id = js_to_device_id(issuer_device_id)?;
    let issuer_key = js_to_identity_key(issuer_identity_key)?;
    let bearer = parse_bearer_device_id(bearer_hex).map_err(|err| to_js_err(&err.message))?;
    match prepare_room_member_grant_mint(
        issuer_id,
        issuer_key,
        u64_ms_from_f64(now_ms),
        token_id.to_vec(),
        bearer,
        room_path,
    ) {
        Ok(prepared) => {
            let tok_data = token_data_from_cose_sign1(&prepared.unsigned_cose);
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "token", &capability_token_to_js(&tok_data));
            prop_set(
                &obj,
                "signingInput",
                &Uint8Array::from(prepared.signing_input.as_slice()).into(),
            );
            Ok(obj.into())
        }
        Err(MintError::Refused(reason)) => Ok(mint_refusal_js(reason.as_str())),
        Err(MintError::Port(err)) => Err(to_js_err(&err.to_string())),
    }
}

#[wasm_bindgen(js_name = prepareDmSendGrantMint)]
pub fn wasm_prepare_dm_send_grant_mint(
    user_device_id: &JsValue,
    user_identity_key: &JsValue,
    now_ms: f64,
    token_id: &[u8],
    bearer_hex: &str,
    delegations_remaining: Option<f64>,
) -> Result<JsValue, JsValue> {
    let user_id = js_to_device_id(user_device_id)?;
    let user_key = js_to_identity_key(user_identity_key)?;
    let bearer = parse_bearer_device_id(bearer_hex).map_err(|err| to_js_err(&err.message))?;
    let dr = delegations_remaining.map(u64_ms_from_f64);
    match prepare_dm_send_grant_mint(
        user_id,
        user_key,
        u64_ms_from_f64(now_ms),
        token_id.to_vec(),
        bearer,
        dr,
    ) {
        Ok(prepared) => {
            let tok_data = token_data_from_cose_sign1(&prepared.unsigned_cose);
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "token", &capability_token_to_js(&tok_data));
            prop_set(
                &obj,
                "signingInput",
                &Uint8Array::from(prepared.signing_input.as_slice()).into(),
            );
            Ok(obj.into())
        }
        Err(MintError::Refused(reason)) => Ok(mint_refusal_js(reason.as_str())),
        Err(MintError::Port(err)) => Err(to_js_err(&err.to_string())),
    }
}

// ---------------------------------------------------------------------------
// room_notice_log (#506)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = prepareRoomNoticeSign)]
pub fn wasm_prepare_room_notice_sign(
    poster_device_id: &JsValue,
    poster_identity_key: &JsValue,
    now_ms: f64,
    notice_id: &[u8],
    options: &JsValue,
) -> Result<JsValue, JsValue> {
    let poster_id = js_to_device_id(poster_device_id)?;
    let poster_key = js_to_identity_key(poster_identity_key)?;
    let room = prop_get(options, "room")?
        .as_string()
        .ok_or_else(|| to_js_err("RoomNotice options.room must be a string"))?;
    let token = js_to_cose_token(&prop_get(options, "token")?)?;
    let content_type = prop_get(options, "contentType")?
        .as_string()
        .ok_or_else(|| to_js_err("RoomNotice options.contentType must be a string"))?;
    let content_val = prop_get(options, "content")?;
    if !content_val.is_instance_of::<Uint8Array>() {
        return Err(to_js_err("RoomNotice options.content must be Uint8Array"));
    }
    let content = Uint8Array::new(&content_val).to_vec();

    let refs_val = prop_get(options, "refs")?;
    let refs = if refs_val.is_undefined() || refs_val.is_null() {
        None
    } else if Array::is_array(&refs_val) {
        let arr: &Array = refs_val.unchecked_ref();
        let mut parsed_refs = Vec::with_capacity(arr.length() as usize);
        for item in arr.iter() {
            let id_val = prop_get(&item, "id")?;
            if !id_val.is_instance_of::<Uint8Array>() {
                return Err(to_js_err("MessageRef.id must be Uint8Array"));
            }
            let relation = prop_get(&item, "relation")?
                .as_string()
                .ok_or_else(|| to_js_err("MessageRef.relation must be string"))?;
            parsed_refs.push(MessageRef {
                id: Uint8Array::new(&id_val).to_vec(),
                relation,
            });
        }
        Some(parsed_refs)
    } else {
        return Err(to_js_err("RoomNotice options.refs must be array"));
    };

    let vu_val = prop_get(options, "validUntil")?;
    let valid_until = if vu_val.is_undefined() || vu_val.is_null() {
        None
    } else {
        Some(as_nonneg_exact_int(&vu_val).ok_or_else(|| {
            to_js_err("RoomNotice options.validUntil must be non-negative integer")
        })?)
    };

    let prepared = prepare_room_notice_sign(
        poster_id,
        poster_key,
        u64_ms_from_f64(now_ms),
        notice_id.to_vec(),
        RoomNoticeLogOptions {
            room,
            token,
            content_type,
            content,
            refs,
            valid_until,
        },
    )
    .map_err(|msg| to_js_err(&msg))?;

    let cose_data = token_data_from_cose_sign1(&prepared.unsigned_notice);
    let out = Object::new();
    prop_set(&out, "notice", &capability_token_to_js(&cose_data));
    prop_set(
        &out,
        "signingInput",
        &Uint8Array::from(prepared.signing_input.as_slice()).into(),
    );
    Ok(out.into())
}

#[wasm_bindgen(js_name = encodeRoomNoticeCbor)]
pub fn wasm_encode_room_notice_cbor(notice: &JsValue) -> Result<Uint8Array, JsValue> {
    let cose = js_to_cose_token(notice)?;
    let bytes = encode_room_notice_cbor(&cose);
    Ok(Uint8Array::from(bytes.as_slice()))
}

#[wasm_bindgen(js_name = dataSyncHeadKey)]
pub fn wasm_data_sync_head_key(peer_device_id: &JsValue) -> Result<String, JsValue> {
    let peer = js_to_device_id(peer_device_id)?;
    Ok(data_sync_head_key(&peer))
}

#[wasm_bindgen(js_name = planDataSyncAppend)]
pub fn wasm_plan_data_sync_append(
    peer_device_id: &JsValue,
    existing_head_raw: Option<Vec<u8>>,
) -> Result<JsValue, JsValue> {
    let peer = js_to_device_id(peer_device_id)?;
    let plan = plan_data_sync_append(&peer, existing_head_raw.as_deref())
        .map_err(|msg| to_js_err(&msg))?;

    let have_frame = Object::new();
    prop_set(&have_frame, "type", &JsValue::from_str("data-have"));
    prop_set(
        &have_frame,
        "peer",
        &Uint8Array::from(plan.have_frame.peer.0.as_slice()).into(),
    );
    prop_set(
        &have_frame,
        "head-seq",
        &JsValue::from_f64(plan.have_frame.head_seq as f64),
    );

    let out = Object::new();
    prop_set(&out, "seq", &JsValue::from_f64(plan.seq as f64));
    prop_set(&out, "headKey", &JsValue::from_str(&plan.head_key));
    prop_set(&out, "entryKey", &JsValue::from_str(&plan.entry_key));
    prop_set(
        &out,
        "headBytes",
        &Uint8Array::from(plan.head_bytes.as_slice()).into(),
    );
    prop_set(&out, "haveFrame", &have_frame.into());
    Ok(out.into())
}

// ---------------------------------------------------------------------------
// room_router (#506)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = extractRouterMessage)]
pub fn wasm_extract_router_message(command: &JsValue) -> Result<JsValue, JsValue> {
    if !is_plain_object(command) {
        return Ok(JsValue::UNDEFINED);
    }
    if prop_get(command, "verb")?.as_string().as_deref() != Some(FRAME_VERB) {
        return Ok(JsValue::UNDEFINED);
    }
    let params = prop_get(command, "params")?;
    if !is_plain_object(&params) {
        return Ok(JsValue::UNDEFINED);
    }
    if !Reflect::has(&params, &JsValue::from_str("message")).unwrap_or(false) {
        return Ok(JsValue::UNDEFINED);
    }
    let message = prop_get(&params, "message")?;
    if !is_plain_object(&message) {
        return Ok(JsValue::UNDEFINED);
    }
    let Some(method) = prop_get(&message, "method")
        .ok()
        .and_then(|v| v.as_string())
    else {
        return Ok(JsValue::UNDEFINED);
    };
    let check_val = serde_json::json!({ "method": method });
    if !is_mesh_message(&check_val) {
        return Ok(JsValue::UNDEFINED);
    }
    Ok(message)
}

#[wasm_bindgen(js_name = planIncomingRouterRequest)]
pub fn wasm_plan_incoming_router_request(
    is_relayed: bool,
    handle_id: &str,
    command: &JsValue,
    registered_verbs: Vec<String>,
) -> Result<JsValue, JsValue> {
    let command_verb = if is_plain_object(command) {
        prop_get(command, "verb")?.as_string().unwrap_or_default()
    } else {
        String::new()
    };

    if command_verb == FRAME_VERB {
        let obj = Object::new();
        if is_relayed {
            prop_set(&obj, "kind", &JsValue::from_str("unsupportedVerb"));
            return Ok(obj.into());
        }
        let message = wasm_extract_router_message(command)?;
        if message.is_undefined() {
            prop_set(&obj, "kind", &JsValue::from_str("legacyNoopOk"));
            return Ok(obj.into());
        }
        let method = prop_get(&message, "method")?
            .as_string()
            .unwrap_or_default();
        let action = Object::new();
        match method.as_str() {
            "introduce" => {
                prop_set(&action, "kind", &JsValue::from_str("onIntroduction"));
                prop_set(&action, "peerId", &JsValue::from_str(handle_id));
                let dp = prop_get(&message, "dataPort").unwrap_or(JsValue::UNDEFINED);
                prop_set(&action, "dataPort", &dp);
            }
            "peer_list" => {
                prop_set(&action, "kind", &JsValue::from_str("onPeerList"));
                let peers = prop_get(&message, "peers").unwrap_or(JsValue::UNDEFINED);
                prop_set(&action, "peers", &peers);
            }
            "peer_joined" => {
                prop_set(&action, "kind", &JsValue::from_str("onPeerJoined"));
                let peer = prop_get(&message, "peer").unwrap_or(JsValue::UNDEFINED);
                prop_set(&action, "peer", &peer);
            }
            "become_coordinator" => {
                prop_set(&action, "kind", &JsValue::from_str("onBecomeCoordinator"));
                let peer_list = prop_get(&message, "peerList").unwrap_or(JsValue::UNDEFINED);
                prop_set(&action, "peerList", &peer_list);
            }
            "connect_request" => {
                prop_set(&action, "kind", &JsValue::from_str("ignoreConnectRequest"));
            }
            _ => {
                prop_set(&action, "kind", &JsValue::from_str("onMessage"));
                prop_set(&action, "message", &message);
            }
        }
        prop_set(&obj, "kind", &JsValue::from_str("legacyRoute"));
        prop_set(&obj, "action", &action.into());
        return Ok(obj.into());
    }

    let obj = Object::new();
    let params = if is_plain_object(command) {
        prop_get(command, "params").unwrap_or(JsValue::UNDEFINED)
    } else {
        JsValue::UNDEFINED
    };
    let verb = if is_plain_object(&params) {
        let mut map = Map::new();
        if let Ok(v) = prop_get(&params, "verb")
            && let Some(s) = v.as_string()
        {
            map.insert("verb".to_owned(), Value::String(s));
        }
        let val = Value::Object(map);
        extract_params_verb(Some(&val)).map(str::to_owned)
    } else {
        None
    };

    if let Some(v) = verb
        && registered_verbs.iter().any(|reg| reg == &v)
    {
        prop_set(&obj, "kind", &JsValue::from_str("dispatchRoomVerb"));
        prop_set(&obj, "verb", &JsValue::from_str(&v));
    } else {
        prop_set(&obj, "kind", &JsValue::from_str("unsupportedVerb"));
    }
    Ok(obj.into())
}

// ---------------------------------------------------------------------------
// room_lifecycle (#504)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = resolveLifecycleRoomId)]
pub fn wasm_resolve_lifecycle_room_id(
    local_rooms: &JsValue,
    discovered_rooms: &JsValue,
    room_id_or_name: &str,
) -> Result<JsValue, JsValue> {
    let local = js_to_room_vec(local_rooms)?;
    let discovered = js_to_discovered_vec(discovered_rooms)?;
    comms_result_to_js(resolve_lifecycle_room_id(
        &local,
        &discovered,
        room_id_or_name,
    ))
}

#[wasm_bindgen(js_name = planCreateRoom)]
pub fn wasm_plan_create_room(
    name: &str,
    room_type: &str,
    owner: &str,
    description: &str,
    created_at: &str,
    existing_room_ids: Vec<String>,
) -> Result<JsValue, JsValue> {
    let rt = js_to_room_type(room_type)?;
    comms_result_to_js(plan_create_room(
        name,
        rt,
        owner,
        description,
        created_at,
        &existing_room_ids,
    ))
}

#[wasm_bindgen(js_name = planListRooms)]
pub fn wasm_plan_list_rooms(
    requester_id: &str,
    local_rooms: &JsValue,
    discovered_rooms: &JsValue,
) -> Result<JsValue, JsValue> {
    let local = js_to_room_vec(local_rooms)?;
    let discovered = js_to_discovered_vec(discovered_rooms)?;
    serde_to_js(&plan_list_rooms(requester_id, &local, &discovered))
}

#[wasm_bindgen(js_name = planJoinRoomStart)]
pub fn wasm_plan_join_room_start(
    room_id_or_name: &str,
    agent_id: &str,
    peer_id: &str,
    local_rooms: &JsValue,
    discovered_rooms: &JsValue,
    has_room_token: bool,
) -> Result<JsValue, JsValue> {
    let local = js_to_room_vec(local_rooms)?;
    let discovered = js_to_discovered_vec(discovered_rooms)?;
    comms_result_to_js(plan_join_room_start(
        room_id_or_name,
        agent_id,
        peer_id,
        &local,
        &discovered,
        has_room_token,
    ))
}

#[wasm_bindgen(js_name = parseJoinRemoteRoomOutcome)]
pub fn wasm_parse_join_remote_room_outcome(
    room_path: &str,
    owner: &str,
    local_name: &str,
    outcome: &JsValue,
    created_at: &str,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(outcome) {
        return Ok(err_comms(&CommsError::new(
            format!("Join response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    }
    let result_str = prop_get(outcome, "result").ok().and_then(|v| v.as_string());
    if result_str.as_deref() != Some("ok") {
        let code = extract_outcome_code(outcome);
        return Ok(err_comms(&CommsError::new(
            format!("Join request for {room_path} was refused ({code})"),
            CODE_JOIN_REFUSED,
        )));
    }

    let Ok(granted_token_js) = prop_get(outcome, "granted-token") else {
        return Ok(err_comms(&CommsError::new(
            format!("Join response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    };
    if parse_capability_token_js(&granted_token_js).is_err() {
        return Ok(err_comms(&CommsError::new(
            format!("Join response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    }
    let Ok(members_val) = prop_get(outcome, "members") else {
        return Ok(err_comms(&CommsError::new(
            format!("Join response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    };
    let Some(member_hexes) = extract_members_hex_array(&members_val) else {
        return Ok(err_comms(&CommsError::new(
            format!("Join response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    };

    let room_state = extract_room_state_ext(outcome);
    let room = build_remote_joined_room(
        room_path,
        owner,
        local_name,
        &member_hexes,
        room_state.as_ref(),
        created_at,
    );
    let value = Object::new();
    prop_set(&value, "grantedToken", &granted_token_js);
    prop_set(&value, "room", &serde_to_js(&room)?);
    Ok(ok_js(&value.into()))
}

#[wasm_bindgen(js_name = planRefreshRoomMembersStart)]
pub fn wasm_plan_refresh_room_members_start(
    room_path: &str,
    has_token: bool,
) -> Result<JsValue, JsValue> {
    comms_result_to_js(plan_refresh_room_members_start(room_path, has_token))
}

#[wasm_bindgen(js_name = parseRefreshRoomMembersOutcome)]
pub fn wasm_parse_refresh_room_members_outcome(
    room_path: &str,
    owner: &str,
    local_name: &str,
    existing_room: &JsValue,
    outcome: &JsValue,
    created_at: &str,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(outcome) {
        return Ok(err_comms(&CommsError::new(
            format!("room.members response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    }
    let result_str = prop_get(outcome, "result").ok().and_then(|v| v.as_string());
    if result_str.as_deref() != Some("ok") {
        let code = extract_outcome_code(outcome);
        return Ok(err_comms(&CommsError::new(
            format!("room.members refresh for {room_path} failed ({code})"),
            CODE_REFRESH_FAILED,
        )));
    }
    let Ok(members_val) = prop_get(outcome, "members") else {
        return Ok(err_comms(&CommsError::new(
            format!("room.members response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    };
    let Some(member_hexes) = extract_members_hex_array(&members_val) else {
        return Ok(err_comms(&CommsError::new(
            format!("room.members response for {room_path} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    };

    let existing: Option<Room> = if existing_room.is_undefined() || existing_room.is_null() {
        None
    } else {
        Some(js_to_serde(existing_room)?)
    };
    let room_state = extract_room_state_ext(outcome);
    let refreshed = build_refreshed_room(
        room_path,
        owner,
        local_name,
        existing.as_ref(),
        &member_hexes,
        room_state.as_ref(),
        created_at,
    );
    comms_result_to_js(Ok(refreshed))
}

#[wasm_bindgen(js_name = planRequestDmAccessStart)]
pub fn wasm_plan_request_dm_access_start(
    peer_id: &str,
    counterpart: &str,
) -> Result<JsValue, JsValue> {
    comms_result_to_js(plan_request_dm_access_start(peer_id, counterpart))
}

#[wasm_bindgen(js_name = parseRequestDmAccessOutcome)]
pub fn wasm_parse_request_dm_access_outcome(
    counterpart: &str,
    outcome: &JsValue,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(outcome) {
        return Ok(err_comms(&CommsError::new(
            format!("DM access response from {counterpart} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    }
    let result_str = prop_get(outcome, "result").ok().and_then(|v| v.as_string());
    if result_str.as_deref() != Some("ok") {
        let code = extract_outcome_code(outcome);
        return Ok(err_comms(&CommsError::new(
            format!("DM access request to {counterpart} was refused ({code})"),
            CODE_JOIN_REFUSED,
        )));
    }
    let Ok(granted_token_js) = prop_get(outcome, "granted-token") else {
        return Ok(err_comms(&CommsError::new(
            format!("DM access response from {counterpart} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    };
    if parse_capability_token_js(&granted_token_js).is_err() {
        return Ok(err_comms(&CommsError::new(
            format!("DM access response from {counterpart} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    }
    let Ok(members_val) = prop_get(outcome, "members") else {
        return Ok(err_comms(&CommsError::new(
            format!("DM access response from {counterpart} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    };
    if extract_members_hex_array(&members_val).is_none() {
        return Ok(err_comms(&CommsError::new(
            format!("DM access response from {counterpart} was malformed"),
            CODE_MALFORMED_RESPONSE,
        )));
    }
    let value = Object::new();
    prop_set(&value, "grantedToken", &granted_token_js);
    Ok(ok_js(&value.into()))
}

#[wasm_bindgen(js_name = planLeaveRoom)]
pub fn wasm_plan_leave_room(
    room_id_or_name: &str,
    agent_id: &str,
    peer_id: &str,
    local_rooms: &JsValue,
    discovered_rooms: &JsValue,
) -> Result<JsValue, JsValue> {
    let local = js_to_room_vec(local_rooms)?;
    let discovered = js_to_discovered_vec(discovered_rooms)?;
    comms_result_to_js(plan_leave_room(
        room_id_or_name,
        agent_id,
        peer_id,
        &local,
        &discovered,
    ))
}

#[wasm_bindgen(js_name = planLeaveRemoteRoom)]
pub fn wasm_plan_leave_remote_room(
    room_path: &str,
    has_token: bool,
    reason: Option<String>,
) -> Result<JsValue, JsValue> {
    comms_result_to_js(plan_leave_remote_room(
        room_path,
        has_token,
        reason.as_deref(),
    ))
}

#[wasm_bindgen(js_name = planInviteToRoom)]
pub fn wasm_plan_invite_to_room(
    room_id_or_name: &str,
    target_id: &str,
    inviter_id: &str,
    local_rooms: &JsValue,
    discovered_rooms: &JsValue,
) -> Result<JsValue, JsValue> {
    let local = js_to_room_vec(local_rooms)?;
    let discovered = js_to_discovered_vec(discovered_rooms)?;
    comms_result_to_js(plan_invite_to_room(
        room_id_or_name,
        target_id,
        inviter_id,
        &local,
        &discovered,
    ))
}

#[wasm_bindgen(js_name = buildRoomInviteParams)]
pub fn wasm_build_room_invite_params(
    target_hex: &str,
    token: &JsValue,
    room: &JsValue,
    inviter_name: Option<String>,
    inviter_cwd: Option<String>,
) -> Result<JsValue, JsValue> {
    let dev = device_id_from_hex(target_hex)
        .ok_or_else(|| to_js_err(&format!("Invalid invitee hex: {target_hex:?}")))?;
    let parsed_room: Room = js_to_serde(room)?;
    let state_map = room_state_map_from_room(Some(&parsed_room));

    let params = Object::new();
    prop_set(&params, "verb", &JsValue::from_str("room.invite"));
    prop_set(
        &params,
        "invitee",
        &Uint8Array::from(dev.0.as_slice()).into(),
    );
    prop_set(&params, "token", token);
    let invitee_hex = device_id_to_hex(&dev);
    prop_set(
        &params,
        INVITEE_IS_MEMBER_EXT_KEY,
        &JsValue::from_bool(parsed_room.members.contains(&invitee_hex)),
    );
    if let Some(rs) = state_map.get("room-state") {
        prop_set(&params, "room-state", &serde_to_js(rs)?);
    }
    if let (Some(name), Some(cwd)) = (inviter_name, inviter_cwd) {
        let inv = Object::new();
        prop_set(&inv, "name", &JsValue::from_str(&name));
        prop_set(&inv, "cwd", &JsValue::from_str(&cwd));
        prop_set(&params, "inviter-agent", &inv.into());
    }
    Ok(params.into())
}

#[wasm_bindgen(js_name = planDeclineInvite)]
pub fn wasm_plan_decline_invite(
    room_id: &str,
    agent_id: &str,
    peer_id: &str,
) -> Result<JsValue, JsValue> {
    comms_result_to_js(plan_decline_invite(room_id, agent_id, peer_id))
}

#[wasm_bindgen(js_name = planKickFromRoom)]
pub fn wasm_plan_kick_from_room(
    room_id_or_name: &str,
    kicker_id: &str,
    local_rooms: &JsValue,
    discovered_rooms: &JsValue,
) -> Result<JsValue, JsValue> {
    let local = js_to_room_vec(local_rooms)?;
    let discovered = js_to_discovered_vec(discovered_rooms)?;
    comms_result_to_js(plan_kick_from_room(
        room_id_or_name,
        kicker_id,
        &local,
        &discovered,
    ))
}

#[wasm_bindgen(js_name = planDestroyRoom)]
pub fn wasm_plan_destroy_room(
    room_id_or_name: &str,
    agent_id: &str,
    local_rooms: &JsValue,
    discovered_rooms: &JsValue,
) -> Result<JsValue, JsValue> {
    let local = js_to_room_vec(local_rooms)?;
    let discovered = js_to_discovered_vec(discovered_rooms)?;
    comms_result_to_js(plan_destroy_room(
        room_id_or_name,
        agent_id,
        &local,
        &discovered,
    ))
}

#[wasm_bindgen(js_name = classifyPresentDmGrant)]
pub fn wasm_classify_present_dm_grant(
    device_verdict_ok: bool,
    device_reason: Option<String>,
    user_verdict_ok: bool,
    user_reason: Option<String>,
    user_root_issuer_hex: Option<String>,
    user_expires_ms: Option<f64>,
) -> Result<JsValue, JsValue> {
    comms_result_to_js(classify_present_dm_grant(
        device_verdict_ok,
        device_reason.as_deref(),
        user_verdict_ok,
        user_reason.as_deref(),
        user_root_issuer_hex.as_deref(),
        user_expires_ms.map(u64_ms_from_f64),
    ))
}

// ---------------------------------------------------------------------------
// room_protocol (#505)
// ---------------------------------------------------------------------------

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmPendingRoomRequestQueue {
    inner: PendingRoomRequestQueue<u64>,
    next_handle: u64,
}

#[wasm_bindgen]
impl WasmPendingRoomRequestQueue {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen(js_name = isEmpty)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    #[wasm_bindgen(js_name = allocHandle)]
    pub fn alloc_handle(&mut self) -> f64 {
        self.next_handle += 1;
        self.next_handle as f64
    }

    #[wasm_bindgen]
    pub fn enqueue(
        &mut self,
        member_id: &str,
        room_path: &str,
        params_handle: f64,
        queued_at_ms: f64,
        reason: &str,
        message_id: Option<String>,
    ) -> Result<JsValue, JsValue> {
        let transient = match reason {
            "timeout" => TransientSendFailure::Timeout,
            "connection_lost" => TransientSendFailure::ConnectionLost,
            _ => TransientSendFailure::NotConnected,
        };
        let evicted = self.inner.enqueue(
            member_id,
            PendingRoomRequestEntry {
                room_path: room_path.to_owned(),
                params: u64_ms_from_f64(params_handle),
                queued_at: u64_ms_from_f64(queued_at_ms),
                reason: transient,
                message_id,
            },
        );
        serde_to_js(&evicted)
    }

    #[wasm_bindgen]
    pub fn expire(&mut self, now_ms: f64) -> Result<JsValue, JsValue> {
        let expired = self.inner.expire(u64_ms_from_f64(now_ms));
        serde_to_js(&expired)
    }

    #[wasm_bindgen(js_name = takeMemberQueue)]
    pub fn take_member_queue(&mut self, member_id: &str) -> Result<JsValue, JsValue> {
        let taken = self.inner.take_member_queue(member_id);
        let arr = Array::new_with_length(taken.len() as u32);
        for (idx, item) in taken.into_iter().enumerate() {
            let obj = Object::new();
            prop_set(&obj, "roomPath", &JsValue::from_str(&item.room_path));
            prop_set(&obj, "paramsHandle", &JsValue::from_f64(item.params as f64));
            prop_set(&obj, "queuedAt", &JsValue::from_f64(item.queued_at as f64));
            let reason_str = match item.reason {
                TransientSendFailure::Timeout => "timeout",
                TransientSendFailure::NotConnected => "not_connected",
                TransientSendFailure::ConnectionLost => "connection_lost",
            };
            prop_set(&obj, "reason", &JsValue::from_str(reason_str));
            if let Some(mid) = item.message_id {
                prop_set(&obj, "messageId", &JsValue::from_str(&mid));
            }
            arr.set(idx as u32, obj.into());
        }
        Ok(arr.into())
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct WasmPendingRoomJoinTable {
    inner: PendingRoomJoinTable,
}

#[wasm_bindgen]
impl WasmPendingRoomJoinTable {
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[wasm_bindgen]
    pub fn insert(&mut self, room_path: &str, requester_id: &str) -> String {
        self.inner.insert(room_path, requester_id)
    }

    #[wasm_bindgen]
    pub fn remove(&mut self, key: &str) -> bool {
        self.inner.remove(key)
    }

    #[wasm_bindgen]
    pub fn list(&self) -> Result<JsValue, JsValue> {
        serde_to_js(&self.inner.list())
    }

    #[wasm_bindgen(js_name = requireKey)]
    pub fn require_key(&self, room_path: &str, requester_id: &str) -> Result<JsValue, JsValue> {
        comms_result_to_js(self.inner.require_key(room_path, requester_id))
    }
}

#[wasm_bindgen(js_name = extractRoomSendMessageId)]
#[must_use]
pub fn wasm_extract_room_send_message_id(params: &JsValue) -> JsValue {
    if !is_plain_object(params) {
        return JsValue::UNDEFINED;
    }
    if prop_get(params, "verb")
        .ok()
        .and_then(|v| v.as_string())
        .as_deref()
        != Some("room.send")
    {
        return JsValue::UNDEFINED;
    }
    let Ok(raw) = prop_get(params, "message-id") else {
        return JsValue::UNDEFINED;
    };
    if !raw.is_instance_of::<Uint8Array>() {
        return JsValue::UNDEFINED;
    }
    let hex = bytes_to_hex(&Uint8Array::new(&raw).to_vec());
    JsValue::from_str(&hex)
}

#[wasm_bindgen(js_name = planHandleRoomSend)]
pub fn wasm_plan_handle_room_send(
    peer_id: &str,
    handle_id: &str,
    room_path: &str,
    raw_params: &JsValue,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(raw_params) {
        return Ok(error_code_js("malformed_params"));
    }
    if prop_get(raw_params, "verb")
        .ok()
        .and_then(|v| v.as_string())
        .as_deref()
        != Some("room.send")
    {
        return Ok(error_code_js("malformed_params"));
    }
    let Ok(msg_id_val) = prop_get(raw_params, "message-id") else {
        return Ok(error_code_js("malformed_params"));
    };
    if !msg_id_val.is_instance_of::<Uint8Array>() {
        return Ok(error_code_js("malformed_params"));
    }
    let msg_id_bytes = Uint8Array::new(&msg_id_val).to_vec();

    let Ok(sent_at_val) = prop_get(raw_params, "sent-at") else {
        return Ok(error_code_js("malformed_params"));
    };
    let Some(sent_at) = sent_at_val.as_f64() else {
        return Ok(error_code_js("malformed_params"));
    };
    if !sent_at.is_finite() || sent_at < 0.0 || sent_at.fract() != 0.0 {
        return Ok(error_code_js("malformed_params"));
    }

    let Some(text) = prop_get(raw_params, "text")
        .ok()
        .and_then(|v| v.as_string())
    else {
        return Ok(error_code_js("malformed_params"));
    };

    if Reflect::has(raw_params, &JsValue::from_str("content-type")).unwrap_or(false) {
        let ct = prop_get(raw_params, "content-type")?;
        if !ct.is_undefined() && ct.as_string().is_none() {
            return Ok(error_code_js("malformed_params"));
        }
    }

    let mut reply_to_bytes: Option<Vec<u8>> = None;
    if Reflect::has(raw_params, &JsValue::from_str("refs")).unwrap_or(false) {
        let refs_val = prop_get(raw_params, "refs")?;
        if !refs_val.is_undefined() {
            if !Array::is_array(&refs_val) {
                return Ok(error_code_js("malformed_params"));
            }
            let arr: &Array = refs_val.unchecked_ref();
            for item in arr.iter() {
                if !is_plain_object(&item) {
                    return Ok(error_code_js("malformed_params"));
                }
                let Ok(ref_id) = prop_get(&item, "id") else {
                    return Ok(error_code_js("malformed_params"));
                };
                if !ref_id.is_instance_of::<Uint8Array>() {
                    return Ok(error_code_js("malformed_params"));
                }
                let Some(rel) = prop_get(&item, "relation").ok().and_then(|v| v.as_string()) else {
                    return Ok(error_code_js("malformed_params"));
                };
                if reply_to_bytes.is_none() && rel == "reply" {
                    reply_to_bytes = Some(Uint8Array::new(&ref_id).to_vec());
                }
            }
        }
    }

    let sb_json = prop_get(raw_params, "streaming-behavior")
        .ok()
        .and_then(|v| v.as_string())
        .map(Value::String);

    match plan_handle_room_send(
        peer_id,
        handle_id,
        room_path,
        &msg_id_bytes,
        sent_at,
        &text,
        reply_to_bytes.as_deref(),
        sb_json.as_ref(),
    ) {
        Ok(plan) => {
            let out = Object::new();
            prop_set(&out, "ok", &JsValue::TRUE);
            prop_set(&out, "plan", &serde_to_js(&plan)?);
            Ok(out.into())
        }
        Err(code) => Ok(error_code_js(code)),
    }
}

#[wasm_bindgen(js_name = planHandleRoomNotify)]
pub fn wasm_plan_handle_room_notify(
    room_path: &str,
    raw_params: &JsValue,
    sender_id: Option<String>,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(raw_params)
        || !Reflect::has(raw_params, &JsValue::from_str("event")).unwrap_or(false)
    {
        return Ok(error_code_js("malformed_params"));
    }
    let event_val = prop_get(raw_params, "event")?;
    let Ok(json_event) = js_to_serde::<Value>(&event_val) else {
        return Ok(error_code_js("malformed_params"));
    };
    match plan_handle_room_notify(sender_id.as_deref(), room_path, &json_event) {
        Ok(event) => {
            let out = Object::new();
            prop_set(&out, "ok", &JsValue::TRUE);
            prop_set(&out, "event", &serde_to_js(&event)?);
            Ok(out.into())
        }
        Err(code) => Ok(error_code_js(code)),
    }
}

#[wasm_bindgen(js_name = planHandleRoomRead)]
pub fn wasm_plan_handle_room_read(
    room_path: &str,
    handle_id: &str,
    raw_params: &JsValue,
    existing_ids_and_readers: &JsValue,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(raw_params) {
        return Ok(error_code_js("malformed_params"));
    }
    if prop_get(raw_params, "verb")
        .ok()
        .and_then(|v| v.as_string())
        .as_deref()
        != Some("room.read")
    {
        return Ok(error_code_js("malformed_params"));
    }
    let Ok(msgs_val) = prop_get(raw_params, "messages") else {
        return Ok(error_code_js("malformed_params"));
    };
    if !Array::is_array(&msgs_val) {
        return Ok(error_code_js("malformed_params"));
    }
    let msgs_arr: &Array = msgs_val.unchecked_ref();
    let mut msg_bytes = Vec::with_capacity(msgs_arr.length() as usize);
    for item in msgs_arr.iter() {
        if !item.is_instance_of::<Uint8Array>() {
            return Ok(error_code_js("malformed_params"));
        }
        msg_bytes.push(Uint8Array::new(&item).to_vec());
    }
    let Ok(at_val) = prop_get(raw_params, "at") else {
        return Ok(error_code_js("malformed_params"));
    };
    if as_nonneg_exact_int(&at_val).is_none() {
        return Ok(error_code_js("malformed_params"));
    }

    let existing: Vec<(String, Vec<String>)> =
        if existing_ids_and_readers.is_undefined() || existing_ids_and_readers.is_null() {
            Vec::new()
        } else {
            js_to_serde(existing_ids_and_readers)?
        };
    let plan = plan_handle_room_read(room_path, handle_id, &msg_bytes, &existing);
    let out = Object::new();
    prop_set(&out, "ok", &JsValue::TRUE);
    prop_set(&out, "plan", &serde_to_js(&plan)?);
    Ok(out.into())
}

#[wasm_bindgen(js_name = planHandleRoomMembers)]
pub fn wasm_plan_handle_room_members(
    room_path: &str,
    local_room: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed_room: Option<Room> = if local_room.is_undefined() || local_room.is_null() {
        None
    } else {
        Some(js_to_serde(local_room)?)
    };
    let plan = plan_handle_room_members(room_path, parsed_room.as_ref());
    let members = Array::new_with_length(plan.member_ids.len() as u32);
    for (idx, hex) in plan.member_ids.iter().enumerate() {
        let dev = device_id_from_hex(hex)
            .ok_or_else(|| to_js_err(&format!("Invalid member device hex: {hex:?}")))?;
        let m = Object::new();
        prop_set(&m, "device", &Uint8Array::from(dev.0.as_slice()).into());
        members.set(idx as u32, m.into());
    }
    let out = Object::new();
    prop_set(&out, "result", &JsValue::from_str("ok"));
    prop_set(&out, "members", &members.into());
    if let Some(ref rs) = plan.room_state {
        prop_set(&out, "room-state", &serde_to_js(rs)?);
    }
    Ok(out.into())
}

#[wasm_bindgen(js_name = buildRoomJoinOkResponse)]
pub fn wasm_build_room_join_ok_response(
    granted_token: &JsValue,
    member_hexes: Vec<String>,
    local_room: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed_room: Option<Room> = if local_room.is_undefined() || local_room.is_null() {
        None
    } else {
        Some(js_to_serde(local_room)?)
    };
    let members = Array::new_with_length(member_hexes.len() as u32);
    for (idx, hex) in member_hexes.iter().enumerate() {
        let dev = device_id_from_hex(hex)
            .ok_or_else(|| to_js_err(&format!("Invalid member device hex: {hex:?}")))?;
        let m = Object::new();
        prop_set(&m, "device", &Uint8Array::from(dev.0.as_slice()).into());
        members.set(idx as u32, m.into());
    }
    let out = Object::new();
    prop_set(&out, "result", &JsValue::from_str("ok"));
    prop_set(&out, "granted-token", granted_token);
    prop_set(&out, "members", &members.into());
    let state_map = room_state_map_from_room(parsed_room.as_ref());
    if let Some(rs) = state_map.get("room-state") {
        prop_set(&out, "room-state", &serde_to_js(rs)?);
    }
    Ok(out.into())
}

#[wasm_bindgen(js_name = planHandleRoomJoinGate)]
pub fn wasm_plan_handle_room_join_gate(
    peer_id: &str,
    room_path: &str,
    has_token: bool,
    dm_initiated_by_me: bool,
) -> Result<JsValue, JsValue> {
    comms_result_to_js(plan_handle_room_join_gate(
        peer_id,
        room_path,
        has_token,
        dm_initiated_by_me,
    ))
}

#[wasm_bindgen(js_name = planHandleRoomJoinDecision)]
pub fn wasm_plan_handle_room_join_decision(
    kind: &str,
    reason: Option<String>,
) -> Result<JsValue, JsValue> {
    match plan_handle_room_join_decision(kind, reason.as_deref()) {
        Some(err_resp) => serde_to_js(&err_resp),
        None => Ok(JsValue::UNDEFINED),
    }
}

#[wasm_bindgen(js_name = planHandleRoomInvite)]
pub fn wasm_plan_handle_room_invite(
    peer_id: &str,
    room_path: &str,
    raw_params: &JsValue,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(raw_params) {
        return Ok(error_code_js("malformed_params"));
    }
    if prop_get(raw_params, "verb")
        .ok()
        .and_then(|v| v.as_string())
        .as_deref()
        != Some("room.invite")
    {
        return Ok(error_code_js("malformed_params"));
    }
    let Ok(invitee_val) = prop_get(raw_params, "invitee") else {
        return Ok(error_code_js("malformed_params"));
    };
    if validate_device_bytes(&invitee_val).is_none() {
        return Ok(error_code_js("malformed_params"));
    }
    let Ok(token_js) = prop_get(raw_params, "token") else {
        return Ok(error_code_js("malformed_params"));
    };
    if parse_capability_token_js(&token_js).is_err() {
        return Ok(error_code_js("malformed_params"));
    }

    let raw_room_state = extract_room_state_ext(raw_params).map(|rs| {
        serde_json::json!({
            "name": rs.name,
            "description": rs.description,
            "type": rs.r#type,
        })
    });
    let raw_inviter = extract_inviter_agent_json(raw_params);
    let event = plan_handle_room_invite_event(
        peer_id,
        room_path,
        raw_room_state.as_ref(),
        raw_inviter.as_ref(),
    );

    let out = Object::new();
    prop_set(&out, "ok", &JsValue::TRUE);
    prop_set(&out, "token", &token_js);
    prop_set(&out, "event", &serde_to_js(&event)?);
    Ok(out.into())
}

#[wasm_bindgen(js_name = planHandleRoomLeave)]
pub fn wasm_plan_handle_room_leave(
    room_path: &str,
    handle_id: &str,
    raw_params: &JsValue,
    room_exists: bool,
    was_member: bool,
    was_invited: bool,
    decliner_name: Option<String>,
) -> Result<JsValue, JsValue> {
    if !is_plain_object(raw_params) {
        return Ok(error_code_js("malformed_params"));
    }
    if prop_get(raw_params, "verb")
        .ok()
        .and_then(|v| v.as_string())
        .as_deref()
        != Some("room.leave")
    {
        return Ok(error_code_js("malformed_params"));
    }
    let reason = prop_get(raw_params, "reason")
        .ok()
        .and_then(|v| v.as_string());
    let plan = plan_handle_room_leave(
        room_path,
        handle_id,
        room_exists,
        was_member,
        was_invited,
        reason.as_deref(),
        decliner_name.as_deref(),
    );
    let out = Object::new();
    prop_set(&out, "ok", &JsValue::TRUE);
    prop_set(&out, "plan", &serde_to_js(&plan)?);
    Ok(out.into())
}

#[wasm_bindgen(js_name = finishFlushedRequest)]
pub fn wasm_finish_flushed_request(
    member_id: &str,
    room_path: &str,
    message_id: Option<String>,
    outcome: &JsValue,
) -> Result<JsValue, JsValue> {
    let kind = prop_get(outcome, "kind")?
        .as_string()
        .unwrap_or_else(|| "undelivered".to_owned());
    let code_or_reason = if kind == "refused" {
        prop_get(outcome, "code").ok().and_then(|v| v.as_string())
    } else {
        prop_get(outcome, "reason").ok().and_then(|v| v.as_string())
    };
    serde_to_js(&finish_flushed_request(
        member_id,
        room_path,
        message_id.as_deref(),
        &kind,
        code_or_reason.as_deref(),
    ))
}

// ---------------------------------------------------------------------------
// room_messaging (#506)
// ---------------------------------------------------------------------------

#[wasm_bindgen(js_name = planSendRoomMessage)]
#[allow(clippy::too_many_arguments)]
pub fn wasm_plan_send_room_message(
    room_id: &str,
    room_exists: bool,
    is_member: bool,
    has_token: bool,
    from: &str,
    content: &str,
    message_id_bytes: &[u8],
    timestamp: &str,
    reply_to: Option<String>,
    streaming_behavior: Option<String>,
    room_members: Vec<String>,
) -> Result<JsValue, JsValue> {
    let sb = match streaming_behavior.as_deref() {
        Some("steer") => Some(StreamingBehavior::Steer),
        Some("followUp") => Some(StreamingBehavior::FollowUp),
        Some("info") => Some(StreamingBehavior::Info),
        _ => None,
    };
    let res = plan_send_room_message(
        room_id,
        room_exists,
        is_member,
        has_token,
        from,
        content,
        message_id_bytes,
        timestamp,
        reply_to.as_deref(),
        sb,
        &room_members,
    );
    match res {
        Ok(plan) => {
            let out = Object::new();
            prop_set(&out, "message", &serde_to_js(&plan.message)?);
            if let Some(rt) = plan.reply_to_bytes {
                prop_set(
                    &out,
                    "replyToBytes",
                    &Uint8Array::from(rt.as_slice()).into(),
                );
            }
            prop_set(&out, "recipients", &serde_to_js(&plan.recipients)?);
            Ok(ok_js(&out.into()))
        }
        Err(err) => Ok(err_comms(&err)),
    }
}

#[wasm_bindgen(js_name = buildRoomSendParams)]
pub fn wasm_build_room_send_params(
    message_id_bytes: &[u8],
    sent_at_ms: f64,
    text: &str,
    reply_to_bytes: Option<Vec<u8>>,
    streaming_behavior: Option<String>,
) -> JsValue {
    let params = Object::new();
    prop_set(&params, "verb", &JsValue::from_str("room.send"));
    prop_set(
        &params,
        "message-id",
        &Uint8Array::from(message_id_bytes).into(),
    );
    prop_set(
        &params,
        "sent-at",
        &JsValue::from_f64(u64_ms_from_f64(sent_at_ms) as f64),
    );
    prop_set(&params, "text", &JsValue::from_str(text));
    if let Some(rt) = reply_to_bytes {
        let entry = Object::new();
        prop_set(&entry, "id", &Uint8Array::from(rt.as_slice()).into());
        prop_set(&entry, "relation", &JsValue::from_str("reply"));
        let arr = Array::new_with_length(1);
        arr.set(0, entry.into());
        prop_set(&params, "refs", &arr.into());
    }
    if let Some(sb) = streaming_behavior {
        prop_set(&params, "streaming-behavior", &JsValue::from_str(&sb));
    }
    params.into()
}

#[wasm_bindgen(js_name = filterRoomMessages)]
pub fn wasm_filter_room_messages(
    messages: &JsValue,
    since: Option<String>,
) -> Result<JsValue, JsValue> {
    let parsed: Vec<RoomMessage> = if messages.is_undefined() || messages.is_null() {
        Vec::new()
    } else {
        js_to_serde(messages)?
    };
    serde_to_js(&filter_room_messages(&parsed, since.as_deref()))
}

#[wasm_bindgen(js_name = planSendDmRecipient)]
pub fn wasm_plan_send_dm_recipient(
    from: &str,
    to: &str,
    recipient_exists: bool,
    recipient_visibility: Option<String>,
) -> Result<JsValue, JsValue> {
    let vis = match recipient_visibility.as_deref() {
        Some("visible") => Some(Visibility::Visible),
        Some("hidden") => Some(Visibility::Hidden),
        Some("ghost") => Some(Visibility::Ghost),
        _ => None,
    };
    comms_result_to_js(plan_send_dm_recipient(from, to, recipient_exists, vis))
}

#[wasm_bindgen(js_name = buildDmMessage)]
pub fn wasm_build_dm_message(
    from: &str,
    to: &str,
    content: &str,
    message_id_bytes: &[u8],
    timestamp: &str,
    streaming_behavior: Option<String>,
) -> Result<JsValue, JsValue> {
    let sb = match streaming_behavior.as_deref() {
        Some("steer") => Some(StreamingBehavior::Steer),
        Some("followUp") => Some(StreamingBehavior::FollowUp),
        Some("info") => Some(StreamingBehavior::Info),
        _ => None,
    };
    serde_to_js(&build_dm_message(
        from,
        to,
        content,
        message_id_bytes,
        timestamp,
        sb,
    ))
}

#[wasm_bindgen(js_name = memberDeliveryFromOutcome)]
pub fn wasm_member_delivery_from_outcome(
    member: &str,
    outcome: &JsValue,
) -> Result<JsValue, JsValue> {
    let parsed = js_to_send_outcome(outcome)?;
    serde_to_js(&member_delivery_from_outcome(member, &parsed))
}

#[wasm_bindgen(js_name = finishSendDmOutcome)]
pub fn wasm_finish_send_dm_outcome(to: &str, outcome: &JsValue) -> Result<JsValue, JsValue> {
    let parsed = js_to_send_outcome(outcome)?;
    comms_result_to_js(finish_send_dm_outcome(to, &parsed))
}
