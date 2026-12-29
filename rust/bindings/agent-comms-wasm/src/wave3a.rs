//! Wasm bindings for Wave 3A (`#502` + `#503`): token text, room/DM/group-member
//! verification, delegation/mint preparation, membership proofs, name claims,
//! and issuer grouping verdict caches.

use std::collections::HashMap;

use agent_comms_core::device_membership::{
    prepare_group_membership_mint, prepare_revocation_entry_mint,
};
use agent_comms_core::device_membership_verification::{
    DEVICE_MEMBER_CAPABILITY, DeviceMembershipVerdict, GroupIssuerVerdict, group_path,
    identify_group_issuer, verify_device_membership,
};
use agent_comms_core::dm_send_delegation::prepare_dm_send_delegation_mint;
use agent_comms_core::dm_token_verification::{
    DM_SEND_CAPABILITY, DM_SEND_SCOPE_KIND, DmSendTokenVerdict, verify_dm_send_token,
};
use agent_comms_core::identity_store::CapabilityTokenData;
use agent_comms_core::issuer_grouping::{
    IssuerGroupingCore, MembershipProofField, VERDICT_CACHE_LIMIT,
};
use agent_comms_core::membership_proof::{
    IdentifiedMembershipProof, MAX_MEMBERSHIP_PROOF_LENGTH, MEMBERSHIP_PROOF_LIFETIME_MS,
    MembershipProofVerdict, decode_membership_proof, identify_membership_proof_issuer,
    verify_membership_proof,
};
use agent_comms_core::membership_proofs::{MembershipProofsCore, PROOF_REFRESH_INTERVAL_MS};
use agent_comms_core::name_claim::{
    MAX_NAME_CLAIM_LENGTH, NameClaimVerdict, finish_name_claim_mint_utf16,
    name_claim_signed_bytes_utf16, verify_name_claim,
};
use agent_comms_core::room_token_verification::{
    ROOM_MEMBER_CAPABILITY, RoomTokenVerdict, verify_room_token,
};
use agent_comms_core::self_name_claim::SelfNameClaimCore;
use agent_comms_core::token_text::{decode_token_text, encode_token_text};
use agent_comms_core::wire_mesh_bridge::{
    FixedClock, PreloadedRevocationCheck, VerifierIdentity, block_on_ready,
    collect_token_chain_ids, collect_token_chain_ids_from_bytes, cose_sign1_from_token_data,
    token_data_from_cose_sign1,
};
use js_sys::{Array, Function, JsString, Object, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;
use wire_mesh_kernel::domain::mint::MintError;
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::management::RevocationClaims;
use wire_mesh_kernel::wire::tokens::{CoseSign1, TokenClaims};

use crate::wave2a::{
    capability_token_to_js, err_comms, ok_js, parse_capability_token_js, prop_get, prop_set,
};

pub(crate) fn to_js_err(message: &str) -> JsValue {
    js_sys::Error::new(message).into()
}

pub(crate) fn read_bytes_prop(obj: &JsValue, key: &str) -> Result<Vec<u8>, JsValue> {
    let val = prop_get(obj, key)?;
    if val.is_undefined() || val.is_null() {
        return Err(to_js_err(&format!("missing byte array property {key}")));
    }
    Ok(Uint8Array::new(&val).to_vec())
}

pub(crate) fn read_optional_bytes_prop(
    obj: &JsValue,
    key: &str,
) -> Result<Option<Vec<u8>>, JsValue> {
    let val = prop_get(obj, key)?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    Ok(Some(Uint8Array::new(&val).to_vec()))
}

pub(crate) fn js_to_device_id(val: &JsValue) -> Result<DeviceId, JsValue> {
    let bytes = Uint8Array::new(val).to_vec();
    let fixed: [u8; 32] = bytes
        .try_into()
        .map_err(|_| to_js_err("DeviceId must be exactly 32 bytes"))?;
    Ok(DeviceId(fixed))
}

pub(crate) fn js_to_identity_key(val: &JsValue) -> Result<IdentityKey, JsValue> {
    let alg = prop_get(val, "alg")?
        .as_f64()
        .ok_or_else(|| to_js_err("identityKey.alg must be a number"))? as i64;
    let public_key = read_bytes_prop(val, "public-key")?;
    Ok(IdentityKey { alg, public_key })
}

pub(crate) fn js_to_cose_token(val: &JsValue) -> Result<CoseSign1, JsValue> {
    let data = parse_capability_token_js(val).map_err(|e| to_js_err(&e))?;
    Ok(cose_sign1_from_token_data(&data))
}

pub(crate) fn token_claims_to_js(claims: &TokenClaims) -> JsValue {
    let obj = Object::new();
    prop_set(
        &obj,
        "token-id",
        &Uint8Array::from(claims.token_id.as_slice()).into(),
    );
    prop_set(
        &obj,
        "issuer",
        &Uint8Array::from(claims.issuer.as_bytes().as_slice()).into(),
    );
    let issuer_key = Object::new();
    prop_set(
        &issuer_key,
        "alg",
        &JsValue::from_f64(claims.issuer_key.alg as f64),
    );
    prop_set(
        &issuer_key,
        "public-key",
        &Uint8Array::from(claims.issuer_key.public_key.as_slice()).into(),
    );
    prop_set(&obj, "issuer-key", &issuer_key.into());
    prop_set(
        &obj,
        "bearer",
        &Uint8Array::from(claims.bearer.as_bytes().as_slice()).into(),
    );
    prop_set(&obj, "capability", &JsValue::from_str(&claims.capability.0));
    let scope = Object::new();
    prop_set(&scope, "kind", &JsValue::from_str(&claims.scope.kind));
    if let Some(ref path) = claims.scope.path {
        prop_set(&scope, "path", &JsValue::from_str(path));
    }
    prop_set(&obj, "scope", &scope.into());
    prop_set(&obj, "expires", &JsValue::from_f64(claims.expires as f64));
    if let Some(nb) = claims.not_before {
        prop_set(&obj, "not-before", &JsValue::from_f64(nb as f64));
    }
    if let Some(vu) = claims.valid_until {
        prop_set(&obj, "valid-until", &JsValue::from_f64(vu as f64));
    }
    if let Some(ref cond) = claims.conditions {
        prop_set(
            &obj,
            "conditions",
            &Uint8Array::from(cond.as_slice()).into(),
        );
    }
    if let Some(ref parent) = claims.parent {
        prop_set(&obj, "parent", &Uint8Array::from(parent.as_slice()).into());
    }
    if let Some(dr) = claims.delegations_remaining {
        prop_set(&obj, "delegations-remaining", &JsValue::from_f64(dr as f64));
    }
    if let Some(ref ab) = claims.authorised_by {
        prop_set(
            &obj,
            "authorised-by",
            &Uint8Array::from(ab.as_slice()).into(),
        );
    }
    if let Some(ref gc) = claims.grants_capability {
        prop_set(&obj, "grants-capability", &JsValue::from_str(&gc.0));
    }
    if let Some(ref rc) = claims.requests_capability {
        prop_set(&obj, "requests-capability", &JsValue::from_str(&rc.0));
    }
    obj.into()
}

fn js_to_revocation_claims(val: &JsValue) -> Result<RevocationClaims, JsValue> {
    let token_id = read_bytes_prop(val, "token-id")?;
    let issuer = js_to_device_id(&prop_get(val, "issuer")?)?;
    let issuer_key = js_to_identity_key(&prop_get(val, "issuer-key")?)?;
    let revoked_at = prop_get(val, "revoked-at")?
        .as_f64()
        .ok_or_else(|| to_js_err("revocationClaims.revoked-at must be a number"))?;
    let authorization = read_optional_bytes_prop(val, "authorization")?;
    Ok(RevocationClaims {
        token_id,
        issuer,
        issuer_key,
        revoked_at: if revoked_at.is_finite() && revoked_at >= 0.0 {
            revoked_at as u64
        } else {
            0
        },
        authorization,
    })
}

pub(crate) fn js_to_revocation_check(
    entries_pairs: &JsValue,
) -> Result<PreloadedRevocationCheck, JsValue> {
    let outer = Array::from(entries_pairs);
    let mut map: HashMap<Vec<u8>, Vec<RevocationClaims>> = HashMap::new();
    for item in outer.iter() {
        let pair = Array::from(&item);
        if pair.length() != 2 {
            return Err(to_js_err("expected [tokenId, RevocationClaims[]] pair"));
        }
        let token_id = Uint8Array::new(&pair.get(0)).to_vec();
        let raw_list = Array::from(&pair.get(1));
        let mut parsed = Vec::with_capacity(raw_list.length() as usize);
        for raw_claim in raw_list.iter() {
            parsed.push(js_to_revocation_claims(&raw_claim)?);
        }
        map.insert(token_id, parsed);
    }
    Ok(PreloadedRevocationCheck::new(map))
}

pub(crate) fn u64_ms_from_f64(value: f64) -> u64 {
    if !value.is_finite() || value < 0.0 {
        0
    } else if value > (u64::MAX as f64) {
        u64::MAX
    } else {
        value as u64
    }
}

fn utf16_units_to_js_string(units: &[u16]) -> Result<JsValue, JsValue> {
    if let Ok(text) = String::from_utf16(units) {
        return Ok(JsValue::from_str(&text));
    }
    let global = js_sys::global();
    let string_ctor = Reflect::get(&global, &JsValue::from_str("String"))?;
    let from_char_code: Function =
        Reflect::get(&string_ctor, &JsValue::from_str("fromCharCode"))?.unchecked_into();
    let codes = Array::new_with_length(units.len() as u32);
    for (idx, &unit) in units.iter().enumerate() {
        codes.set(idx as u32, JsValue::from_f64(f64::from(unit)));
    }
    from_char_code.apply(&JsValue::UNDEFINED, &codes)
}

fn js_string_units(val: &JsValue, label: &str) -> Result<Vec<u16>, JsValue> {
    let s: JsString = val
        .clone()
        .dyn_into()
        .map_err(|_| to_js_err(&format!("expected string for {label}")))?;
    Ok(s.iter().collect())
}

pub(crate) fn mint_refusal_js(reason: &str) -> JsValue {
    let obj = Object::new();
    prop_set(&obj, "ok", &JsValue::FALSE);
    prop_set(&obj, "reason", &JsValue::from_str(reason));
    obj.into()
}

// ─── Constants ───────────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = wave3aConstants)]
pub fn wasm_wave3a_constants() -> JsValue {
    let obj = Object::new();
    prop_set(
        &obj,
        "ROOM_MEMBER_CAPABILITY",
        &JsValue::from_str(ROOM_MEMBER_CAPABILITY),
    );
    prop_set(
        &obj,
        "DM_SEND_CAPABILITY",
        &JsValue::from_str(DM_SEND_CAPABILITY),
    );
    prop_set(
        &obj,
        "DM_SEND_SCOPE_KIND",
        &JsValue::from_str(DM_SEND_SCOPE_KIND),
    );
    prop_set(
        &obj,
        "DEVICE_MEMBER_CAPABILITY",
        &JsValue::from_str(DEVICE_MEMBER_CAPABILITY),
    );
    prop_set(
        &obj,
        "MAX_MEMBERSHIP_PROOF_LENGTH",
        &JsValue::from_f64(MAX_MEMBERSHIP_PROOF_LENGTH as f64),
    );
    prop_set(
        &obj,
        "MEMBERSHIP_PROOF_LIFETIME_MS",
        &JsValue::from_f64(MEMBERSHIP_PROOF_LIFETIME_MS as f64),
    );
    prop_set(
        &obj,
        "PROOF_REFRESH_INTERVAL_MS",
        &JsValue::from_f64(PROOF_REFRESH_INTERVAL_MS as f64),
    );
    prop_set(
        &obj,
        "MAX_NAME_CLAIM_LENGTH",
        &JsValue::from_f64(MAX_NAME_CLAIM_LENGTH as f64),
    );
    prop_set(
        &obj,
        "VERDICT_CACHE_LIMIT",
        &JsValue::from_f64(VERDICT_CACHE_LIMIT as f64),
    );
    obj.into()
}

// ─── token_text.ts ───────────────────────────────────────────────────────────

#[wasm_bindgen(js_name = encodeTokenText)]
pub fn wasm_encode_token_text(token: &JsValue) -> Result<String, JsValue> {
    let parsed: CapabilityTokenData =
        parse_capability_token_js(token).map_err(|e| to_js_err(&e))?;
    Ok(encode_token_text(&parsed))
}

#[wasm_bindgen(js_name = decodeTokenTextResult)]
pub fn wasm_decode_token_text_result(text: &str) -> JsValue {
    match decode_token_text(text) {
        Ok(tok) => ok_js(&capability_token_to_js(&tok)),
        Err(err) => err_comms(&err),
    }
}

// ─── Chain ID collection & Verifiers (#502) ──────────────────────────────────

#[wasm_bindgen(js_name = collectTokenChainIds)]
pub fn wasm_collect_token_chain_ids(token: &JsValue) -> Result<Array, JsValue> {
    let cose = js_to_cose_token(token)?;
    let arr = Array::new();
    for id in collect_token_chain_ids(&cose) {
        arr.push(&Uint8Array::from(id.as_slice()).into());
    }
    Ok(arr)
}

#[wasm_bindgen(js_name = collectTokenChainIdsFromBytes)]
pub fn wasm_collect_token_chain_ids_from_bytes(bytes: &[u8]) -> Array {
    let arr = Array::new();
    for id in collect_token_chain_ids_from_bytes(bytes) {
        arr.push(&Uint8Array::from(id.as_slice()).into());
    }
    arr
}

#[wasm_bindgen(js_name = verifyRoomTokenResolved)]
pub fn wasm_verify_room_token_resolved(
    token: &JsValue,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
    revocation_entries: &JsValue,
    expected_bearer: &JsValue,
    room_path: &str,
) -> Result<JsValue, JsValue> {
    let cose = js_to_cose_token(token)?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let clock = FixedClock(u64_ms_from_f64(now_ms));
    let revocation = js_to_revocation_check(revocation_entries)?;
    let bearer = js_to_device_id(expected_bearer)?;

    let res = block_on_ready(verify_room_token(
        &verifier,
        &clock,
        &revocation,
        &cose,
        bearer,
        room_path,
    ))
    .map_err(to_js_err)?;

    match res {
        Ok(RoomTokenVerdict::Valid { claims }) => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "claims", &token_claims_to_js(&claims));
            Ok(ok_js(&obj.into()))
        }
        Ok(RoomTokenVerdict::Invalid(reason)) => Ok(ok_js(&mint_refusal_js(reason.reason_code()))),
        Err(comms_err) => Ok(err_comms(&comms_err)),
    }
}

#[wasm_bindgen(js_name = verifyDmSendTokenResolved)]
pub fn wasm_verify_dm_send_token_resolved(
    token: &JsValue,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
    revocation_entries: &JsValue,
    expected_bearer: &JsValue,
    user_principal_device_id: &JsValue,
) -> Result<JsValue, JsValue> {
    let cose = js_to_cose_token(token)?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let clock = FixedClock(u64_ms_from_f64(now_ms));
    let revocation = js_to_revocation_check(revocation_entries)?;
    let bearer = js_to_device_id(expected_bearer)?;
    let principal = js_to_device_id(user_principal_device_id)?;

    let verdict = block_on_ready(verify_dm_send_token(
        &verifier,
        &clock,
        &revocation,
        &cose,
        bearer,
        principal,
    ))
    .map_err(to_js_err)?;

    match verdict {
        DmSendTokenVerdict::Valid { claims } => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "claims", &token_claims_to_js(&claims));
            Ok(obj.into())
        }
        DmSendTokenVerdict::Invalid(reason) => Ok(mint_refusal_js(reason.reason_code())),
    }
}

#[wasm_bindgen(js_name = groupPath)]
pub fn wasm_group_path(issuer_device_id: &JsValue) -> Result<String, JsValue> {
    let dev = js_to_device_id(issuer_device_id)?;
    Ok(group_path(&dev))
}

#[wasm_bindgen(js_name = verifyDeviceMembershipResolved)]
pub fn wasm_verify_device_membership_resolved(
    token: &JsValue,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
    revocation_entries: &JsValue,
    expected_bearer: &JsValue,
    group_issuer_id: &JsValue,
) -> Result<JsValue, JsValue> {
    let cose = js_to_cose_token(token)?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let clock = FixedClock(u64_ms_from_f64(now_ms));
    let revocation = js_to_revocation_check(revocation_entries)?;
    let bearer = js_to_device_id(expected_bearer)?;
    let issuer = js_to_device_id(group_issuer_id)?;

    let verdict = block_on_ready(verify_device_membership(
        &verifier,
        &clock,
        &revocation,
        &cose,
        bearer,
        issuer,
    ))
    .map_err(to_js_err)?;

    match verdict {
        DeviceMembershipVerdict::Valid { claims, depth } => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "claims", &token_claims_to_js(&claims));
            prop_set(&obj, "depth", &JsValue::from_f64(depth as f64));
            Ok(obj.into())
        }
        DeviceMembershipVerdict::Invalid(reason) => Ok(mint_refusal_js(reason.reason_code())),
    }
}

#[wasm_bindgen(js_name = identifyGroupIssuerResolved)]
pub fn wasm_identify_group_issuer_resolved(
    token: &JsValue,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
    revocation_entries: &JsValue,
    expected_bearer: &JsValue,
) -> Result<JsValue, JsValue> {
    let cose = js_to_cose_token(token)?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let clock = FixedClock(u64_ms_from_f64(now_ms));
    let revocation = js_to_revocation_check(revocation_entries)?;
    let bearer = js_to_device_id(expected_bearer)?;

    let verdict = block_on_ready(identify_group_issuer(
        &verifier,
        &clock,
        &revocation,
        &cose,
        bearer,
    ))
    .map_err(to_js_err)?;

    match verdict {
        GroupIssuerVerdict::Valid {
            issuer_hex,
            claims,
            depth,
        } => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "issuerHex", &JsValue::from_str(&issuer_hex));
            prop_set(&obj, "claims", &token_claims_to_js(&claims));
            prop_set(&obj, "depth", &JsValue::from_f64(depth as f64));
            Ok(obj.into())
        }
        GroupIssuerVerdict::Invalid(reason) => Ok(mint_refusal_js(reason.reason_code())),
    }
}

// ─── Mint & Revocation Entry Preparation (#502) ─────────────────────────────

#[wasm_bindgen(js_name = prepareGroupMembershipMint)]
pub fn wasm_prepare_group_membership_mint(
    issuer_device_id: &JsValue,
    issuer_identity_key: &JsValue,
    now_ms: f64,
    token_id: &[u8],
    device_id: &JsValue,
    expires_ms: f64,
) -> Result<JsValue, JsValue> {
    let issuer_id = js_to_device_id(issuer_device_id)?;
    let issuer_key = js_to_identity_key(issuer_identity_key)?;
    let bearer = js_to_device_id(device_id)?;
    match prepare_group_membership_mint(
        issuer_id,
        issuer_key,
        u64_ms_from_f64(now_ms),
        token_id.to_vec(),
        bearer,
        u64_ms_from_f64(expires_ms),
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

#[wasm_bindgen(js_name = prepareDmSendDelegationMint)]
#[allow(clippy::too_many_arguments)]
pub fn wasm_prepare_dm_send_delegation_mint(
    user_device_id: &JsValue,
    user_identity_key: &JsValue,
    now_ms: f64,
    token_id: &[u8],
    parent: &JsValue,
    device_id: &JsValue,
    remote_user_principal_device_id: &JsValue,
    expires_ms: f64,
    delegations_remaining: Option<f64>,
) -> Result<JsValue, JsValue> {
    let user_id = js_to_device_id(user_device_id)?;
    let user_key = js_to_identity_key(user_identity_key)?;
    let parent_cose = js_to_cose_token(parent)?;
    let bearer = js_to_device_id(device_id)?;
    let remote = js_to_device_id(remote_user_principal_device_id)?;
    let dr = delegations_remaining.map(u64_ms_from_f64);
    match prepare_dm_send_delegation_mint(
        user_id,
        user_key,
        u64_ms_from_f64(now_ms),
        token_id.to_vec(),
        &parent_cose,
        bearer,
        remote,
        u64_ms_from_f64(expires_ms),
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

#[wasm_bindgen(js_name = prepareRevocationEntryMint)]
pub fn wasm_prepare_revocation_entry_mint(
    issuer_device_id: &JsValue,
    issuer_identity_key: &JsValue,
    token_id: &[u8],
    revoked_at_ms: f64,
) -> Result<JsValue, JsValue> {
    let issuer_id = js_to_device_id(issuer_device_id)?;
    let issuer_key = js_to_identity_key(issuer_identity_key)?;
    let prepared = prepare_revocation_entry_mint(
        issuer_id,
        issuer_key,
        token_id.to_vec(),
        u64_ms_from_f64(revoked_at_ms),
    )
    .map_err(|e| to_js_err(&e.to_string()))?;
    let tok_data = token_data_from_cose_sign1(&prepared.unsigned_cose);
    let obj = Object::new();
    prop_set(&obj, "entry", &capability_token_to_js(&tok_data));
    prop_set(
        &obj,
        "signingInput",
        &Uint8Array::from(prepared.signing_input.as_slice()).into(),
    );
    Ok(obj.into())
}

// ─── membership_proof.ts (#503) ──────────────────────────────────────────────

#[wasm_bindgen(js_name = decodeMembershipProofForRevocation)]
pub fn wasm_decode_membership_proof_for_revocation(proof: &JsValue) -> Result<JsValue, JsValue> {
    let s = proof
        .as_string()
        .ok_or_else(|| to_js_err("membership proof must be a string"))?;
    match decode_membership_proof(&s) {
        Ok(cose) => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            let tok_data = token_data_from_cose_sign1(&cose);
            prop_set(&obj, "token", &capability_token_to_js(&tok_data));
            let arr = Array::new();
            for id in collect_token_chain_ids(&cose) {
                arr.push(&Uint8Array::from(id.as_slice()).into());
            }
            prop_set(&obj, "tokenIds", &arr.into());
            Ok(obj.into())
        }
        Err(reason) => Ok(mint_refusal_js(reason)),
    }
}

#[wasm_bindgen(js_name = verifyMembershipProofResolved)]
pub fn wasm_verify_membership_proof_resolved(
    proof: &str,
    device_id: &JsValue,
    issuer_id: &JsValue,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
    revocation_entries: &JsValue,
) -> Result<JsValue, JsValue> {
    let dev = js_to_device_id(device_id)?;
    let issuer = js_to_device_id(issuer_id)?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let clock = FixedClock(u64_ms_from_f64(now_ms));
    let revocation = js_to_revocation_check(revocation_entries)?;

    let verdict = block_on_ready(verify_membership_proof(
        proof,
        dev,
        issuer,
        &verifier,
        &clock,
        &revocation,
    ))
    .map_err(to_js_err)?;

    match verdict {
        MembershipProofVerdict::Valid { expires } => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "expires", &JsValue::from_f64(expires as f64));
            Ok(obj.into())
        }
        MembershipProofVerdict::Invalid(reason) => Ok(mint_refusal_js(&reason)),
    }
}

#[wasm_bindgen(js_name = identifyMembershipProofIssuerResolved)]
pub fn wasm_identify_membership_proof_issuer_resolved(
    proof: &str,
    device_id: &JsValue,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
    revocation_entries: &JsValue,
) -> Result<JsValue, JsValue> {
    let dev = js_to_device_id(device_id)?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let clock = FixedClock(u64_ms_from_f64(now_ms));
    let revocation = js_to_revocation_check(revocation_entries)?;

    let verdict = block_on_ready(identify_membership_proof_issuer(
        proof,
        dev,
        &verifier,
        &clock,
        &revocation,
    ))
    .map_err(to_js_err)?;

    match verdict {
        IdentifiedMembershipProof::Valid {
            issuer_hex,
            expires,
        } => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "issuerHex", &JsValue::from_str(&issuer_hex));
            prop_set(&obj, "expires", &JsValue::from_f64(expires as f64));
            Ok(obj.into())
        }
        IdentifiedMembershipProof::Invalid(reason) => Ok(mint_refusal_js(&reason)),
    }
}

// ─── name_claim.ts (#503) ────────────────────────────────────────────────────

#[wasm_bindgen(js_name = nameClaimSignedBytes)]
pub fn wasm_name_claim_signed_bytes(
    subject: &JsValue,
    name: &JsValue,
    expires_ms: f64,
) -> Result<Uint8Array, JsValue> {
    let subject_u16 = js_string_units(subject, "subject")?;
    let name_u16 = js_string_units(name, "name")?;
    let bytes = name_claim_signed_bytes_utf16(&subject_u16, &name_u16, expires_ms);
    Ok(Uint8Array::from(bytes.as_slice()))
}

#[wasm_bindgen(js_name = finishNameClaimMint)]
pub fn wasm_finish_name_claim_mint(
    subject: &JsValue,
    name: &JsValue,
    expires_ms: f64,
    alg: f64,
    public_key: &[u8],
    signature: &[u8],
) -> Result<String, JsValue> {
    let subject_u16 = js_string_units(subject, "subject")?;
    let name_u16 = js_string_units(name, "name")?;
    Ok(finish_name_claim_mint_utf16(
        &subject_u16,
        &name_u16,
        expires_ms,
        alg as i64,
        public_key,
        signature,
    ))
}

#[wasm_bindgen(js_name = verifyNameClaimSync)]
pub fn wasm_verify_name_claim_sync(
    claim: &JsValue,
    subject: &str,
    verifier_device_id: &JsValue,
    verifier_identity_key: &JsValue,
    now_ms: f64,
) -> Result<JsValue, JsValue> {
    let claim_str = claim
        .as_string()
        .ok_or_else(|| to_js_err("claim must be a string"))?;
    let verifier = VerifierIdentity::new(
        js_to_device_id(verifier_device_id)?,
        js_to_identity_key(verifier_identity_key)?,
    );
    let verdict = block_on_ready(verify_name_claim(&claim_str, subject, &verifier, now_ms))
        .map_err(to_js_err)?;
    match verdict {
        NameClaimVerdict::Valid {
            name_utf16,
            expires,
        } => {
            let obj = Object::new();
            prop_set(&obj, "ok", &JsValue::TRUE);
            prop_set(&obj, "name", &utf16_units_to_js_string(&name_utf16)?);
            prop_set(&obj, "expires", &JsValue::from_f64(expires));
            Ok(obj.into())
        }
        NameClaimVerdict::Invalid(reason) => Ok(mint_refusal_js(reason)),
    }
}

// ─── Stateful State Machines (#503) ──────────────────────────────────────────

#[wasm_bindgen]
pub struct WasmMembershipProofs {
    inner: MembershipProofsCore,
}

#[wasm_bindgen]
impl WasmMembershipProofs {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            inner: MembershipProofsCore::new(),
        }
    }

    pub fn current(&self) -> Option<String> {
        self.inner.current().map(str::to_owned)
    }

    #[wasm_bindgen(js_name = beginRefresh)]
    pub fn begin_refresh(&mut self) -> bool {
        self.inner.begin_refresh()
    }

    #[wasm_bindgen(js_name = finishRefreshOk)]
    pub fn finish_refresh_ok(&mut self, proof: String) {
        self.inner.finish_refresh_ok(proof);
    }

    #[wasm_bindgen(js_name = finishRefreshErr)]
    pub fn finish_refresh_err(&mut self) {
        self.inner.finish_refresh_err();
    }

    #[wasm_bindgen(js_name = checkAccountMemberCache)]
    pub fn check_account_member_cache(
        &self,
        device_hex: &str,
        proof: &str,
        principal: &str,
        now_ms: f64,
    ) -> JsValue {
        match self.inner.check_account_member_cache(
            device_hex,
            proof,
            principal,
            u64_ms_from_f64(now_ms),
        ) {
            Some(flag) => JsValue::from_bool(flag),
            None => JsValue::UNDEFINED,
        }
    }

    #[wasm_bindgen(js_name = recordAccountMemberVerdict)]
    pub fn record_account_member_verdict(
        &mut self,
        device_hex: &str,
        proof: String,
        principal: String,
        expires_ms: Option<f64>,
    ) {
        self.inner.record_account_member_verdict(
            device_hex,
            proof,
            principal,
            expires_ms.map(u64_ms_from_f64),
        );
    }
}

impl Default for WasmMembershipProofs {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
pub struct WasmSelfNameClaim {
    inner: SelfNameClaimCore,
}

#[wasm_bindgen]
impl WasmSelfNameClaim {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            inner: SelfNameClaimCore::new(),
        }
    }

    pub fn current(&self) -> Option<String> {
        self.inner.current().map(str::to_owned)
    }

    #[wasm_bindgen(js_name = setClaim)]
    pub fn set_claim(&mut self, claim: Option<String>) {
        self.inner.set_claim(claim);
    }
}

impl Default for WasmSelfNameClaim {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
pub struct WasmIssuerGrouping {
    inner: IssuerGroupingCore,
}

#[wasm_bindgen]
impl WasmIssuerGrouping {
    #[wasm_bindgen(constructor)]
    pub fn new(field: &str) -> Result<Self, JsValue> {
        let parsed = MembershipProofField::parse(field)
            .ok_or_else(|| to_js_err(&format!("invalid MembershipProofField: {field}")))?;
        Ok(Self {
            inner: IssuerGroupingCore::new(parsed),
        })
    }

    #[wasm_bindgen(js_name = lookupVerdict)]
    pub fn lookup_verdict(&self, proof: &str, device_hex: &str, now_ms: f64) -> JsValue {
        match self.inner.lookup_verdict(proof, device_hex, now_ms) {
            Some(issuer) => {
                let obj = Object::new();
                prop_set(&obj, "hit", &JsValue::TRUE);
                if let Some(hex) = issuer {
                    prop_set(&obj, "issuer", &JsValue::from_str(hex));
                }
                obj.into()
            }
            None => {
                let obj = Object::new();
                prop_set(&obj, "hit", &JsValue::FALSE);
                obj.into()
            }
        }
    }

    #[wasm_bindgen(js_name = rememberVerdict)]
    pub fn remember_verdict(
        &mut self,
        proof: String,
        device_hex: String,
        issuer: Option<String>,
        until_ms: f64,
    ) {
        self.inner
            .remember_verdict(proof, device_hex, issuer, until_ms);
    }

    #[wasm_bindgen(js_name = lookupName)]
    pub fn lookup_name(&self, claim: &str, subject: &str, now_ms: f64) -> JsValue {
        match self.inner.lookup_name(claim, subject, now_ms) {
            Some(name) => {
                let obj = Object::new();
                prop_set(&obj, "hit", &JsValue::TRUE);
                if let Some(n) = name {
                    prop_set(&obj, "name", &JsValue::from_str(n));
                }
                obj.into()
            }
            None => {
                let obj = Object::new();
                prop_set(&obj, "hit", &JsValue::FALSE);
                obj.into()
            }
        }
    }

    #[wasm_bindgen(js_name = rememberName)]
    pub fn remember_name(
        &mut self,
        claim: String,
        subject: String,
        name: Option<String>,
        until_ms: f64,
    ) {
        self.inner.remember_name(claim, subject, name, until_ms);
    }

    #[wasm_bindgen(js_name = errorMessageFor)]
    pub fn error_message_for(&self, device_hex: &str) -> String {
        self.inner.error_message_for(device_hex)
    }
}
