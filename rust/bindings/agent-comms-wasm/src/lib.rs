//! WebAssembly bindings exposing `agent-comms-types` schemas and `agent-comms-core` pure logic.

mod protocol;
mod wave2a;
mod wave2b;
mod wave3a;
mod wave3b;
mod wave4a;
mod wave4b;
mod wave4c;
mod wave4d;
mod wave5a;
mod wave5b;
pub use protocol::*;
pub use wave2a::*;
pub use wave2b::*;
pub use wave3a::*;
pub use wave3b::*;
pub use wave4a::*;
pub use wave4b::*;
pub use wave4c::*;
pub use wave4d::*;
pub use wave5a::*;
pub use wave5b::*;

use std::cell::RefCell;
use std::collections::HashMap;

use agent_comms_core::agent_table::{AgentTableRow, agent_table};
use agent_comms_core::bind_retry::{
    is_addr_in_use as core_is_addr_in_use, is_connection_refused as core_is_connection_refused,
};
use agent_comms_core::bridge_pure::{
    BuildActionError, build_action, extract_streaming_behavior, format_delivery_event,
    is_actionable_event,
};
use agent_comms_core::claude_command::is_claude_code_comm as core_is_claude_code_comm;
use agent_comms_core::dashboard_pure::{
    BrowserLocation, DeepLinkRoom, ParsedInput, ProjectTreeAgentInput, ProjectTreeRoomInput,
    UrlSyncState, build_project_tree, delivery_event_to_message, format_time, has_connected_before,
    is_served_by_bridge, parse_deep_link, parse_input, resolve_parsed_deep_link,
    room_message_to_display, route_parsed_input, should_auto_connect, sync_url,
};
use agent_comms_core::default_command::resolve_default_command;
use agent_comms_core::delegation_policy::{DelegationPolicy, resolve_delegations_remaining};
use agent_comms_core::display_name::{
    format_display_name_utf16, format_names_utf16, short_id_utf16,
};
use agent_comms_core::error_reporting::{MeshErrorCause, describe_mesh_error, format_mesh_error};
use agent_comms_core::gossip_extensions::{
    RoomForHostedAdvert, hosted_room_adverts, summarise_agent_self_advert, summarise_hosted_rooms,
};
use agent_comms_core::machine_list_groups::group_agents_by_machine;
use agent_comms_core::mesh_store_shared::{merge_message_histories, resolve_hub_url};
use agent_comms_core::ordering::{compare_code_units_utf16, compare_display_names_utf16};
use agent_comms_core::relay_selection::{SelectRelayInput, select_relay};
use agent_comms_core::request_timeouts::manage_request_timeout_ms;
use agent_comms_core::room_discovery::{HostedRoomAdvert, is_hosted_room_advert};
use agent_comms_core::room_lookup::{RoomLookupEntry, resolve_room_id};
use agent_comms_core::room_path::{
    dm_room_path, is_device_id, is_local_room_name, owner_named_room_path, parse_room_path,
    slug_room_name,
};
use agent_comms_core::room_wire_extensions::{
    InviterAgentExtension, RoomStateExtension, inviter_agent_extension,
    parse_inviter_agent_extension, parse_room_state_extension, room_state_extension,
};
use agent_comms_core::send_outcome::{
    SendOutcome, classify_manage_outcome, describe_delivery_for, describe_refusal,
    transient_outcome_code,
};
use agent_comms_core::version_report::{
    PeerVersions, format_listed_agent_versions, format_self_version_lines, handle_query_version,
};
use agent_comms_core::web_access::{
    AuthoriseConfig, AuthoriseRequest, access_cookie_name, access_urls, authorise,
    canonical_address, is_hosted_dashboard_origin, is_loopback_address, is_own_client,
    is_wildcard_host, local_web_url, requires_access_token, resolve_web_bind_host, tokens_match,
    url_host, wildcard_after_resolve,
};
use agent_comms_core::wire_protocol::{
    build_command, encode_line, extract_message, is_mesh_message, normalise_wire_state,
};
use agent_comms_types::{
    CommsError, DeliveryEvent, MeshMessage, NetworkInterface, RoomMessage, SchemaIssue,
    is_iso_timestamp, parse_display_name_utf16, parse_iso_timestamp_ms, read as schema_read,
    require_agent_name, require_display_name,
};
use js_sys::{Array, Function, JsString, Object, Reflect};
use serde::Serialize;
use serde::de::DeserializeOwned;
use trilean_json_shape::{PathSegment, Shape, Value as ShapeValue};
use wasm_bindgen::prelude::*;

const MAX_NESTING_DEPTH: usize = 64;
const MAX_ARRAY_LENGTH: usize = 100_000;
const MAX_VALUES: usize = 1_000_000;
const MAX_STRING_UNITS: usize = 4_194_304;
const MAX_TEXT_UNITS: usize = 16_777_216;

thread_local! {
    static HELPERS: RefCell<Option<(Function, Function)>> = const { RefCell::new(None) };
}

fn helpers() -> Result<(Function, Function), JsValue> {
    HELPERS.with(|cell| {
        if let Some(found) = cell.borrow().as_ref() {
            return Ok(found.clone());
        }
        let global = js_sys::global();
        let lookup = |constructor: &str, name: &str| -> Result<Function, JsValue> {
            let ctor = Reflect::get(&global, &JsValue::from_str(constructor))?;
            Ok(Reflect::get(&ctor, &JsValue::from_str(name))?.unchecked_into())
        };
        let found = (lookup("Array", "isArray")?, lookup("Object", "keys")?);
        *cell.borrow_mut() = Some(found.clone());
        Ok(found)
    })
}

#[derive(Default)]
struct Budget {
    values: usize,
    text: usize,
}

struct FoundIssue {
    path: Vec<PathSegment>,
    code: &'static str,
    message: String,
}

fn make_issue(path: &[PathSegment], message: impl Into<String>) -> FoundIssue {
    FoundIssue {
        path: path.to_vec(),
        code: "invalid_type",
        message: message.into(),
    }
}

fn host_failure(path: &[PathSegment]) -> FoundIssue {
    make_issue(path, "the value could not be read: reading it threw")
}

fn kind_of(value: &JsValue) -> &'static str {
    if value.is_undefined() {
        "undefined"
    } else if value.is_null() {
        "null"
    } else if value.is_bigint() {
        "a bigint"
    } else if value.is_symbol() {
        "a symbol"
    } else if value.is_function() {
        "a function"
    } else if value.as_bool().is_some() {
        "a boolean"
    } else if value.as_f64().is_some() {
        "a number"
    } else if value.is_string() {
        "a string"
    } else {
        "an object"
    }
}

fn is_plain(object: &Object) -> Result<bool, JsValue> {
    let prototype = Reflect::get_prototype_of(object)?;
    Ok(prototype.is_null() || prototype == Reflect::get_prototype_of(&Object::new())?)
}

fn has_unpaired_surrogate(string: &JsString) -> bool {
    let units: Vec<u16> = string.iter().collect();
    let mut at = 0;
    while at < units.len() {
        match units[at] {
            0xD800..=0xDBFF => {
                if units
                    .get(at + 1)
                    .is_some_and(|next| (0xDC00..=0xDFFF).contains(next))
                {
                    at += 1;
                } else {
                    return true;
                }
            }
            0xDC00..=0xDFFF => return true,
            _ => {}
        }
        at += 1;
    }
    false
}

fn text_of(
    string: &JsString,
    what: &str,
    path: &[PathSegment],
    budget: &mut Budget,
) -> Result<String, FoundIssue> {
    let units = string.length() as usize;
    if units > MAX_STRING_UNITS {
        return Err(make_issue(
            path,
            format!("{what} exceeds maximum length of {MAX_STRING_UNITS} code units"),
        ));
    }
    budget.text = budget.text.saturating_add(units);
    if budget.text > MAX_TEXT_UNITS {
        return Err(make_issue(path, "total text exceeds limit"));
    }
    let text = String::from(string);
    if text.contains('\u{FFFD}') && has_unpaired_surrogate(string) {
        return Err(make_issue(
            path,
            format!("{what} holds an unpaired surrogate"),
        ));
    }
    Ok(text)
}

fn read_shape_value(
    value: &JsValue,
    path: &mut Vec<PathSegment>,
    depth: usize,
    budget: &mut Budget,
) -> Result<ShapeValue, FoundIssue> {
    budget.values += 1;
    if budget.values > MAX_VALUES {
        return Err(make_issue(path, "value exceeds element limit"));
    }
    if value.is_null() {
        return Ok(ShapeValue::Null);
    }
    if let Some(flag) = value.as_bool() {
        return Ok(ShapeValue::Bool(flag));
    }
    if let Some(number) = value.as_f64() {
        return if number.is_finite() {
            Ok(ShapeValue::Number(number))
        } else {
            Err(make_issue(
                path,
                "expected a finite number, found NaN or an infinity",
            ))
        };
    }
    if let Some(string) = value.dyn_ref::<JsString>() {
        return text_of(string, "a string", path, budget).map(ShapeValue::String);
    }
    let (is_array_fn, keys_fn) = helpers().map_err(|_| host_failure(path))?;
    let is_array = value.is_object()
        && is_array_fn
            .call1(&JsValue::UNDEFINED, value)
            .map_err(|_| host_failure(path))?
            .as_bool()
            == Some(true);
    if !is_array && !value.is_object() {
        return Err(make_issue(
            path,
            format!("expected a JSON value, found {}", kind_of(value)),
        ));
    }
    if depth >= MAX_NESTING_DEPTH {
        return Err(make_issue(
            path,
            format!("value exceeds maximum nesting depth of {MAX_NESTING_DEPTH}"),
        ));
    }
    if is_array {
        let array: &Array = value.unchecked_ref();
        let length = Reflect::get(array, &JsValue::from_str("length"))
            .ok()
            .and_then(|found| found.as_f64())
            .filter(|found| found.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(found))
            .ok_or_else(|| host_failure(path))? as u32;
        if length as usize > MAX_ARRAY_LENGTH {
            return Err(make_issue(
                path,
                format!("array length {length} exceeds maximum {MAX_ARRAY_LENGTH}"),
            ));
        }
        let mut elements = Vec::new();
        for index in 0..length {
            path.push(PathSegment::Index(index as usize));
            let read = match Reflect::get_u32(array, index) {
                Err(_) => Err(host_failure(path)),
                Ok(elem) if elem.is_undefined() => {
                    Err(make_issue(path, "expected a JSON value, found undefined"))
                }
                Ok(elem) => read_shape_value(&elem, path, depth + 1, budget),
            };
            path.pop();
            elements.push(read?);
        }
        return Ok(ShapeValue::Array(elements));
    }

    let object: &Object = value.unchecked_ref();
    if !is_plain(object).map_err(|_| host_failure(path))? {
        return Err(make_issue(
            path,
            "expected a plain object, found an object of another kind",
        ));
    }
    let keys: Array = keys_fn
        .call1(&JsValue::UNDEFINED, object)
        .map_err(|_| host_failure(path))?
        .unchecked_into();
    let mut members = Vec::new();
    for key in keys.iter() {
        let Some(key_text) = key.dyn_ref::<JsString>() else {
            continue;
        };
        let name = text_of(key_text, "an object key", path, budget)?;
        let member = Reflect::get(object, &key).map_err(|_| host_failure(path))?;
        if member.is_undefined() {
            continue;
        }
        path.push(PathSegment::Key(name.clone()));
        let read = read_shape_value(&member, path, depth + 1, budget);
        path.pop();
        members.push((name, read?));
    }
    Ok(ShapeValue::Object(members))
}

fn set_prop(object: &Object, key: &str, value: &JsValue) {
    let _ = Reflect::set(object, &JsValue::from_str(key), value);
}

fn define_data_prop(object: &Object, key: &str, value: &JsValue) {
    let descriptor = Object::new();
    set_prop(&descriptor, "value", value);
    for flag in ["writable", "enumerable", "configurable"] {
        set_prop(&descriptor, flag, &JsValue::TRUE);
    }
    Object::define_property(object, &JsValue::from_str(key), &descriptor);
}

fn write_shape_value(value: &ShapeValue) -> JsValue {
    match value {
        ShapeValue::Null => JsValue::NULL,
        ShapeValue::Bool(flag) => JsValue::from_bool(*flag),
        ShapeValue::Number(number) => JsValue::from_f64(*number),
        ShapeValue::String(text) => JsValue::from_str(text),
        ShapeValue::Array(elements) => elements
            .iter()
            .map(write_shape_value)
            .collect::<Array>()
            .into(),
        ShapeValue::Object(members) => {
            let object = Object::new();
            for (key, entry) in members {
                define_data_prop(&object, key, &write_shape_value(entry));
            }
            object.into()
        }
    }
}

fn serde_to_shape(value: &serde_json::Value) -> ShapeValue {
    match value {
        serde_json::Value::Null => ShapeValue::Null,
        serde_json::Value::Bool(flag) => ShapeValue::Bool(*flag),
        serde_json::Value::Number(num) => ShapeValue::Number(num.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(text) => ShapeValue::String(text.clone()),
        serde_json::Value::Array(elems) => {
            ShapeValue::Array(elems.iter().map(serde_to_shape).collect())
        }
        serde_json::Value::Object(map) => ShapeValue::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), serde_to_shape(v)))
                .collect(),
        ),
    }
}

fn shape_to_serde(value: &ShapeValue) -> serde_json::Value {
    match value {
        ShapeValue::Null => serde_json::Value::Null,
        ShapeValue::Bool(flag) => serde_json::Value::Bool(*flag),
        ShapeValue::Number(num) => {
            if num.is_finite()
                && num.fract() == 0.0
                && *num >= -9_007_199_254_740_991.0
                && *num <= 9_007_199_254_740_991.0
            {
                let int = *num as i64;
                if int >= 0 {
                    serde_json::Value::Number(serde_json::Number::from(int as u64))
                } else {
                    serde_json::Value::Number(serde_json::Number::from(int))
                }
            } else {
                serde_json::Number::from_f64(*num)
                    .map_or(serde_json::Value::Null, serde_json::Value::Number)
            }
        }
        ShapeValue::String(text) => serde_json::Value::String(text.clone()),
        ShapeValue::Array(elems) => {
            serde_json::Value::Array(elems.iter().map(shape_to_serde).collect())
        }
        ShapeValue::Object(members) => {
            let mut map = serde_json::Map::new();
            for (k, v) in members {
                map.insert(k.clone(), shape_to_serde(v));
            }
            serde_json::Value::Object(map)
        }
    }
}

pub(crate) fn js_to_shape(value: &JsValue) -> Result<ShapeValue, JsValue> {
    read_shape_value(value, &mut Vec::new(), 0, &mut Budget::default())
        .map_err(|issue| js_sys::Error::new(&issue.message).into())
}

pub(crate) fn js_to_serde<T: DeserializeOwned>(value: &JsValue) -> Result<T, JsValue> {
    let shape = js_to_shape(value)?;
    serde_json::from_value(shape_to_serde(&shape))
        .map_err(|err| js_sys::Error::new(&err.to_string()).into())
}

pub(crate) fn serde_to_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let json = serde_json::to_value(value).map_err(|err| js_sys::Error::new(&err.to_string()))?;
    Ok(write_shape_value(&serde_to_shape(&json)))
}

fn issues_array(issues: Vec<SchemaIssue>) -> Array {
    issues
        .into_iter()
        .map(|issue| {
            let obj = Object::new();
            set_prop(&obj, "code", &JsValue::from_str(&issue.code));
            set_prop(&obj, "message", &JsValue::from_str(&issue.message));
            let path: Array = issue
                .path
                .iter()
                .map(|seg| match seg {
                    PathSegment::Key(key) => JsValue::from_str(key),
                    PathSegment::Index(idx) => JsValue::from_f64(*idx as f64),
                })
                .collect();
            set_prop(&obj, "path", &path.into());
            JsValue::from(obj)
        })
        .collect()
}

fn found_issues_to_js(issues: &[FoundIssue]) -> JsValue {
    let list: Array = issues
        .iter()
        .map(|found| {
            let obj = Object::new();
            set_prop(&obj, "code", &JsValue::from_str(found.code));
            set_prop(&obj, "message", &JsValue::from_str(&found.message));
            let path: Array = found
                .path
                .iter()
                .map(|seg| match seg {
                    PathSegment::Key(key) => JsValue::from_str(key),
                    PathSegment::Index(idx) => JsValue::from_f64(*idx as f64),
                })
                .collect();
            set_prop(&obj, "path", &path.into());
            JsValue::from(obj)
        })
        .collect();
    let answer = Object::new();
    set_prop(&answer, "issues", &list.into());
    answer.into()
}

pub(crate) fn comms_result_to_js<T: Serialize>(
    res: Result<T, CommsError>,
) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    match res {
        Ok(value) => {
            set_prop(&obj, "ok", &JsValue::TRUE);
            set_prop(&obj, "value", &serde_to_js(&value)?);
        }
        Err(err) => {
            set_prop(&obj, "ok", &JsValue::FALSE);
            set_prop(&obj, "code", &JsValue::from_str(&err.code));
            set_prop(&obj, "message", &JsValue::from_str(&err.message));
        }
    }
    Ok(obj.into())
}

/// Validates and normalises a JavaScript value under schema `name`, returning `{ value }` or `{ issues }`.
///
/// # Errors
///
/// Throws if `name` is not a registered schema.
#[wasm_bindgen(js_name = readSchema)]
pub fn read_schema(name: &str, value: &JsValue) -> Result<JsValue, JsValue> {
    let converted = match read_shape_value(value, &mut Vec::new(), 0, &mut Budget::default()) {
        Ok(converted) => converted,
        Err(found) => return Ok(found_issues_to_js(&[found])),
    };
    match schema_read(name, &converted) {
        None => Err(js_sys::Error::new(&format!("no schema is called {name}")).into()),
        Some(Ok(read)) => {
            let answer = Object::new();
            set_prop(&answer, "value", &write_shape_value(&read));
            Ok(answer.into())
        }
        Some(Err(issues)) => {
            let answer = Object::new();
            set_prop(&answer, "issues", &issues_array(issues).into());
            Ok(answer.into())
        }
    }
}

#[wasm_bindgen(js_name = compareCodeUnits)]
pub fn wasm_compare_code_units(a: &JsString, b: &JsString) -> i8 {
    let left: Vec<u16> = a.iter().collect();
    let right: Vec<u16> = b.iter().collect();
    compare_code_units_utf16(&left, &right)
}

#[wasm_bindgen(js_name = compareDisplayNames)]
pub fn wasm_compare_display_names(a: &JsString, b: &JsString) -> i8 {
    let left: Vec<u16> = a.iter().collect();
    let right: Vec<u16> = b.iter().collect();
    compare_display_names_utf16(&left, &right)
}

#[wasm_bindgen(js_name = parseDisplayName)]
pub fn wasm_parse_display_name(raw: &JsValue) -> Option<JsString> {
    let text = raw.dyn_ref::<JsString>()?;
    let units: Vec<u16> = text.iter().collect();
    parse_display_name_utf16(&units).map(|parsed| JsString::from_char_code(&parsed))
}

#[wasm_bindgen(js_name = requireDisplayName)]
pub fn wasm_require_display_name(raw: &str, what: &str) -> Result<JsValue, JsValue> {
    comms_result_to_js(require_display_name(raw, what))
}

#[wasm_bindgen(js_name = requireAgentName)]
pub fn wasm_require_agent_name(raw: &str) -> Result<JsValue, JsValue> {
    comms_result_to_js(require_agent_name(raw))
}

#[wasm_bindgen(js_name = shortId)]
pub fn wasm_short_id(id: &JsString) -> JsString {
    let units: Vec<u16> = id.iter().collect();
    JsString::from_char_code(&short_id_utf16(&units))
}

fn read_opt_js_string(obj: &JsValue, key: &str) -> Option<Vec<u16>> {
    let prop = Reflect::get(obj, &JsValue::from_str(key)).ok()?;
    let js_str = prop.dyn_ref::<JsString>()?;
    Some(js_str.iter().collect())
}

#[wasm_bindgen(js_name = formatNames)]
pub fn wasm_format_names(parts: &JsValue) -> JsString {
    let pet = read_opt_js_string(parts, "petname");
    let self_name = read_opt_js_string(parts, "selfName");
    JsString::from_char_code(&format_names_utf16(pet.as_deref(), self_name.as_deref()))
}

#[wasm_bindgen(js_name = formatDisplayName)]
pub fn wasm_format_display_name(parts: &JsValue) -> JsString {
    let id = read_opt_js_string(parts, "id").unwrap_or_default();
    let pet = read_opt_js_string(parts, "petname");
    let self_name = read_opt_js_string(parts, "selfName");
    JsString::from_char_code(&format_display_name_utf16(
        pet.as_deref(),
        self_name.as_deref(),
        &id,
    ))
}

#[wasm_bindgen(js_name = isIsoTimestamp)]
pub fn wasm_is_iso_timestamp(text: &str) -> bool {
    is_iso_timestamp(text)
}

#[wasm_bindgen(js_name = parseIsoTimestampMs)]
pub fn wasm_parse_iso_timestamp_ms(text: &str) -> Option<f64> {
    parse_iso_timestamp_ms(text).map(|ms| ms as f64)
}

#[wasm_bindgen(js_name = isDeviceId)]
pub fn wasm_is_device_id(text: &str) -> bool {
    is_device_id(text)
}

#[wasm_bindgen(js_name = isLocalRoomName)]
pub fn wasm_is_local_room_name(name: &str) -> bool {
    is_local_room_name(name)
}

#[wasm_bindgen(js_name = ownerNamedRoomPath)]
pub fn wasm_owner_named_room_path(owner: &str, local_name: &str) -> Result<JsValue, JsValue> {
    comms_result_to_js(owner_named_room_path(owner, local_name))
}

#[wasm_bindgen(js_name = dmRoomPath)]
pub fn wasm_dm_room_path(a: &str, b: &str) -> Result<JsValue, JsValue> {
    comms_result_to_js(dm_room_path(a, b))
}

#[wasm_bindgen(js_name = parseRoomPath)]
pub fn wasm_parse_room_path(path: &str) -> Result<JsValue, JsValue> {
    comms_result_to_js(parse_room_path(path))
}

#[wasm_bindgen(js_name = slugRoomName)]
pub fn wasm_slug_room_name(name: &str) -> Result<JsValue, JsValue> {
    comms_result_to_js(slug_room_name(name))
}

#[wasm_bindgen(js_name = resolveRoomId)]
pub fn wasm_resolve_room_id(rooms: &JsValue, name_or_id: &str) -> Result<JsValue, JsValue> {
    let entries: Vec<RoomLookupEntry> = js_to_serde(rooms)?;
    comms_result_to_js(resolve_room_id(&entries, name_or_id))
}

#[wasm_bindgen(js_name = isHostedRoomAdvert)]
pub fn wasm_is_hosted_room_advert(value: &JsValue) -> bool {
    js_to_shape(value).is_ok_and(|shape| is_hosted_room_advert(&shape))
}

#[wasm_bindgen(js_name = buildCommand)]
pub fn wasm_build_command(payload: &JsValue) -> Result<JsValue, JsValue> {
    let shape = js_to_shape(payload)?;
    let msg = MeshMessage::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid MeshMessage: {e:?}")))?;
    serde_to_js(&build_command(&msg))
}

#[wasm_bindgen(js_name = encodeMessage)]
pub fn wasm_encode_message(msg: &JsValue) -> Result<String, JsValue> {
    let shape = js_to_shape(msg)?;
    let parsed = MeshMessage::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid MeshMessage: {e:?}")))?;
    encode_line(&parsed).map_err(|e| js_sys::Error::new(&e.to_string()).into())
}

#[wasm_bindgen(js_name = isMeshMessage)]
pub fn wasm_is_mesh_message(value: &JsValue) -> bool {
    let Ok(shape) = js_to_shape(value) else {
        return false;
    };
    is_mesh_message(&shape_to_serde(&shape))
}

#[wasm_bindgen(js_name = extractMessage)]
pub fn wasm_extract_message(command: &JsValue) -> JsValue {
    let Ok(shape) = js_to_shape(command) else {
        return JsValue::UNDEFINED;
    };
    let Some(msg) = extract_message(&shape_to_serde(&shape)) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&msg).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = normaliseWireState)]
pub fn wasm_normalise_wire_state(value: &JsValue) -> Result<JsValue, JsValue> {
    let shape = js_to_shape(value)?;
    let normalised = normalise_wire_state(shape_to_serde(&shape));
    serde_to_js(&normalised)
}

#[wasm_bindgen(js_name = resolveHubUrl)]
pub fn wasm_resolve_hub_url(raw: Option<String>) -> Result<JsValue, JsValue> {
    comms_result_to_js(resolve_hub_url(raw.as_deref()))
}

#[wasm_bindgen(js_name = mergeMessageHistories)]
pub fn wasm_merge_message_histories(local: &JsValue, remote: &JsValue) -> Result<JsValue, JsValue> {
    let l: Vec<serde_json::Value> = js_to_serde(local)?;
    let r: Vec<serde_json::Value> = js_to_serde(remote)?;
    serde_to_js(&merge_message_histories(&l, &r))
}

#[wasm_bindgen(js_name = buildAction)]
pub fn wasm_build_action(params: &JsValue) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    let shape = match read_shape_value(params, &mut Vec::new(), 0, &mut Budget::default()) {
        Ok(s) => s,
        Err(found) => {
            let err = agent_comms_types::InvalidToolParamsError::new(vec![SchemaIssue {
                path: found.path,
                code: found.code.to_owned(),
                message: found.message,
            }]);
            set_prop(&obj, "ok", &JsValue::FALSE);
            set_prop(&obj, "kind", &JsValue::from_str("invalid_params"));
            set_prop(&obj, "message", &JsValue::from_str(&err.message));
            set_prop(&obj, "issues", &issues_array(err.issues).into());
            return Ok(obj.into());
        }
    };
    match build_action(&shape) {
        Ok(action) => {
            set_prop(&obj, "ok", &JsValue::TRUE);
            set_prop(&obj, "value", &serde_to_js(&action)?);
        }
        Err(BuildActionError::InvalidParams(err)) => {
            set_prop(&obj, "ok", &JsValue::FALSE);
            set_prop(&obj, "kind", &JsValue::from_str("invalid_params"));
            set_prop(&obj, "message", &JsValue::from_str(&err.message));
            set_prop(&obj, "issues", &issues_array(err.issues).into());
        }
        Err(BuildActionError::MissingField(err)) => {
            set_prop(&obj, "ok", &JsValue::FALSE);
            set_prop(&obj, "kind", &JsValue::from_str("missing_field"));
            set_prop(&obj, "message", &JsValue::from_str(&err.message));
        }
    }
    Ok(obj.into())
}

#[wasm_bindgen(js_name = extractStreamingBehavior)]
pub fn wasm_extract_streaming_behavior(event: &JsValue) -> Result<Option<String>, JsValue> {
    let shape = js_to_shape(event)?;
    let parsed = DeliveryEvent::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid DeliveryEvent: {e:?}")))?;
    serde_json::to_value(extract_streaming_behavior(&parsed))
        .map(|v| v.as_str().map(str::to_owned))
        .map_err(|e| js_sys::Error::new(&e.to_string()).into())
}

#[wasm_bindgen(js_name = formatDeliveryEvent)]
pub fn wasm_format_delivery_event(event: &JsValue) -> Result<String, JsValue> {
    let shape = js_to_shape(event)?;
    let parsed = DeliveryEvent::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid DeliveryEvent: {e:?}")))?;
    Ok(format_delivery_event(&parsed))
}

#[wasm_bindgen(js_name = isActionableEvent)]
pub fn wasm_is_actionable_event(event: &JsValue) -> Result<bool, JsValue> {
    let shape = js_to_shape(event)?;
    let parsed = DeliveryEvent::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid DeliveryEvent: {e:?}")))?;
    Ok(is_actionable_event(&parsed))
}

#[wasm_bindgen(js_name = transientOutcomeCode)]
pub fn wasm_transient_outcome_code(code: &str) -> Result<Option<String>, JsValue> {
    serde_json::to_value(transient_outcome_code(code))
        .map(|v| v.as_str().map(str::to_owned))
        .map_err(|e| js_sys::Error::new(&e.to_string()).into())
}

#[wasm_bindgen(js_name = classifyManageOutcome)]
pub fn wasm_classify_manage_outcome(
    result: &str,
    code: Option<String>,
    message: Option<String>,
) -> Result<JsValue, JsValue> {
    serde_to_js(&classify_manage_outcome(
        result,
        code.as_deref(),
        message.as_deref(),
    ))
}

#[wasm_bindgen(js_name = describeRefusal)]
pub fn wasm_describe_refusal(code: &str, message: Option<String>) -> String {
    describe_refusal(code, message.as_deref())
}

#[wasm_bindgen(js_name = describeDeliveryFor)]
pub fn wasm_describe_delivery_for(target: &str, outcome: &JsValue) -> Result<String, JsValue> {
    let val: serde_json::Value = js_to_serde(outcome)?;
    let kind = val
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let parsed = match kind {
        "delivered" => SendOutcome::Delivered,
        "undelivered" => {
            let reason_shape =
                serde_to_shape(val.get("reason").unwrap_or(&serde_json::Value::Null));
            let reason = agent_comms_types::TransientSendFailure::from_json(&reason_shape)
                .map_err(|e| js_sys::Error::new(&format!("invalid TransientSendFailure: {e:?}")))?;
            SendOutcome::Undelivered { reason }
        }
        "refused" => SendOutcome::Refused {
            code: val
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            message: val
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        },
        other => return Err(js_sys::Error::new(&format!("unknown outcome kind {other:?}")).into()),
    };
    Ok(describe_delivery_for(target, &parsed))
}

#[wasm_bindgen(js_name = resolveDefaultCommand)]
pub fn wasm_resolve_default_command(
    args: &JsValue,
    stdin_is_terminal: bool,
) -> Result<JsValue, JsValue> {
    let argv: Vec<String> = js_to_serde(args)?;
    serde_to_js(&resolve_default_command(&argv, stdin_is_terminal))
}

#[wasm_bindgen(js_name = isClaudeCodeComm)]
pub fn wasm_is_claude_code_comm(comm: &str) -> bool {
    core_is_claude_code_comm(comm)
}

#[wasm_bindgen(js_name = resolveDelegationsRemaining)]
pub fn wasm_resolve_delegations_remaining(
    policy: &JsValue,
    capability: &str,
    bearer: &str,
    requested: Option<f64>,
) -> Result<Option<f64>, JsValue> {
    let parsed: DelegationPolicy = js_to_serde(policy)?;
    Ok(resolve_delegations_remaining(
        &parsed, capability, bearer, requested,
    ))
}

#[wasm_bindgen(js_name = manageRequestTimeoutMs)]
pub fn wasm_manage_request_timeout_ms(params_verb: Option<String>, approval_window_ms: f64) -> f64 {
    manage_request_timeout_ms(params_verb.as_deref(), approval_window_ms)
}

#[wasm_bindgen(js_name = selectRelay)]
pub fn wasm_select_relay(input: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: SelectRelayInput = js_to_serde(input)?;
    serde_to_js(&select_relay(&parsed))
}

#[wasm_bindgen(js_name = hostedRoomAdverts)]
pub fn wasm_hosted_room_adverts(rooms: &JsValue, owner: &str) -> Result<JsValue, JsValue> {
    let parsed: Vec<RoomForHostedAdvert> = js_to_serde(rooms)?;
    serde_to_js(&hosted_room_adverts(&parsed, owner))
}

#[wasm_bindgen(js_name = summariseHostedRooms)]
pub fn wasm_summarise_hosted_rooms(adverts: &JsValue) -> Result<JsValue, JsValue> {
    let shape = js_to_shape(adverts)?;
    let parsed = Vec::<HostedRoomAdvert>::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid HostedRoomAdvert list: {e:?}")))?;
    serde_to_js(&summarise_hosted_rooms(&parsed))
}

#[wasm_bindgen(js_name = summariseAgentSelfAdvert)]
pub fn wasm_summarise_agent_self_advert(advert: &JsValue) -> JsValue {
    let Ok(map) = js_to_serde::<serde_json::Map<String, serde_json::Value>>(advert) else {
        return JsValue::UNDEFINED;
    };
    let Some(summary) = summarise_agent_self_advert(&map) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&summary).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = roomStateExtension)]
pub fn wasm_room_state_extension(room: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Option<RoomStateExtension> = if room.is_null() || room.is_undefined() {
        None
    } else {
        Some(js_to_serde(room)?)
    };
    serde_to_js(&room_state_extension(parsed.as_ref()))
}

#[wasm_bindgen(js_name = parseRoomStateExtension)]
pub fn wasm_parse_room_state_extension(value: &JsValue) -> JsValue {
    let Ok(json) = js_to_serde::<serde_json::Value>(value) else {
        return JsValue::UNDEFINED;
    };
    let Some(ext) = parse_room_state_extension(&json) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&ext).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = inviterAgentExtension)]
pub fn wasm_inviter_agent_extension(inviter: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: InviterAgentExtension = js_to_serde(inviter)?;
    serde_to_js(&inviter_agent_extension(&parsed))
}

#[wasm_bindgen(js_name = parseInviterAgentExtension)]
pub fn wasm_parse_inviter_agent_extension(value: &JsValue) -> JsValue {
    let Ok(json) = js_to_serde::<serde_json::Value>(value) else {
        return JsValue::UNDEFINED;
    };
    let Some(ext) = parse_inviter_agent_extension(&json) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&ext).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = describeMeshError)]
pub fn wasm_describe_mesh_error(cause: &JsValue) -> JsValue {
    let Ok(parsed) = js_to_serde::<MeshErrorCause>(cause) else {
        return JsValue::UNDEFINED;
    };
    let Some(described) = describe_mesh_error(&parsed) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&described).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = formatMeshError)]
pub fn wasm_format_mesh_error(message: &str) -> String {
    format_mesh_error(message)
}

#[wasm_bindgen(js_name = isAddrInUse)]
pub fn wasm_is_addr_in_use(errno_code: Option<String>, message: &str) -> bool {
    core_is_addr_in_use(errno_code.as_deref(), message)
}

#[wasm_bindgen(js_name = isConnectionRefused)]
pub fn wasm_is_connection_refused(errno_code: Option<String>, message: &str) -> bool {
    core_is_connection_refused(errno_code.as_deref(), message)
}

#[wasm_bindgen(js_name = agentTable)]
pub fn wasm_agent_table(rows: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: Vec<AgentTableRow> = js_to_serde(rows)?;
    serde_to_js(&agent_table(&parsed))
}

#[wasm_bindgen(js_name = groupAgentsByMachine)]
pub fn wasm_group_agents_by_machine(
    agents: &JsValue,
    machines: &JsValue,
    own_machine: Option<String>,
    namer: &Function,
) -> Result<JsValue, JsValue> {
    let parsed_agents: Vec<String> = js_to_serde(agents)?;
    let parsed_map: Option<HashMap<String, String>> =
        if machines.is_null() || machines.is_undefined() {
            None
        } else {
            let pairs: Vec<[String; 2]> = js_to_serde(machines)?;
            Some(pairs.into_iter().map(|[a, m]| (a, m)).collect())
        };
    let groups = group_agents_by_machine(
        &parsed_agents,
        parsed_map.as_ref(),
        own_machine.as_deref(),
        |id| {
            namer
                .call1(&JsValue::UNDEFINED, &JsValue::from_str(id))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| id.to_owned())
        },
    );
    serde_to_js(&groups)
}

#[wasm_bindgen(js_name = formatSelfVersionLines)]
pub fn wasm_format_self_version_lines(versions: &JsValue) -> Result<JsValue, JsValue> {
    let parsed: PeerVersions = js_to_serde(versions)?;
    serde_to_js(&format_self_version_lines(&parsed))
}

#[wasm_bindgen(js_name = formatListedAgentVersions)]
pub fn wasm_format_listed_agent_versions(versions: &JsValue) -> Result<String, JsValue> {
    let parsed: PeerVersions = js_to_serde(versions)?;
    Ok(format_listed_agent_versions(&parsed))
}

#[wasm_bindgen(js_name = handleQueryVersionOutcome)]
pub fn wasm_handle_query_version_outcome(
    has_query_fn: bool,
    version: Option<String>,
    error_msg: Option<String>,
    device: &str,
) -> Result<JsValue, JsValue> {
    let outcome = if !has_query_fn {
        None
    } else if let Some(ver) = version {
        Some(Ok(ver))
    } else {
        Some(Err(error_msg.unwrap_or_default()))
    };
    serde_to_js(&handle_query_version(
        outcome.as_ref().map(|r| match r {
            Ok(v) => Ok(v.as_str()),
            Err(e) => Err(e.as_str()),
        }),
        device,
    ))
}

#[wasm_bindgen(js_name = accessCookieName)]
pub fn wasm_access_cookie_name(port: u16) -> String {
    access_cookie_name(port)
}

#[wasm_bindgen(js_name = isHostedDashboardOrigin)]
pub fn wasm_is_hosted_dashboard_origin(origin: &str) -> bool {
    is_hosted_dashboard_origin(origin)
}

#[wasm_bindgen(js_name = canonicalAddress)]
pub fn wasm_canonical_address(address: &str) -> String {
    canonical_address(address)
}

#[wasm_bindgen(js_name = isLoopbackAddress)]
pub fn wasm_is_loopback_address(address: &str) -> bool {
    is_loopback_address(address)
}

#[wasm_bindgen(js_name = isWildcardHost)]
pub fn wasm_is_wildcard_host(host: &str) -> bool {
    is_wildcard_host(host)
}

#[wasm_bindgen(js_name = urlHost)]
pub fn wasm_url_host(address: &str) -> String {
    url_host(address)
}

#[wasm_bindgen(js_name = localWebUrl)]
pub fn wasm_local_web_url(bind_host: &str, port: u16) -> String {
    local_web_url(bind_host, port)
}

#[wasm_bindgen(js_name = resolveWebBindHost)]
pub fn wasm_resolve_web_bind_host(
    explicit: Option<String>,
    env: &JsValue,
) -> Result<JsValue, JsValue> {
    let map: HashMap<String, String> = if env.is_null() || env.is_undefined() {
        HashMap::new()
    } else {
        js_to_serde(env)?
    };
    comms_result_to_js(resolve_web_bind_host(explicit.as_deref(), &map))
}

#[wasm_bindgen(js_name = requiresAccessToken)]
pub fn wasm_requires_access_token(bind_host: &str) -> bool {
    requires_access_token(bind_host)
}

#[wasm_bindgen(js_name = wildcardAfterResolve)]
pub fn wasm_wildcard_after_resolve(bind_host: &str) -> Result<JsValue, JsValue> {
    serde_to_js(&wildcard_after_resolve(bind_host))
}

#[wasm_bindgen(js_name = tokensMatch)]
pub fn wasm_tokens_match(provided: &str, expected: &str) -> bool {
    tokens_match(provided, expected)
}

#[wasm_bindgen(js_name = isOwnClient)]
pub fn wasm_is_own_client(
    remote_address: &str,
    local_client_addresses: &JsValue,
) -> Result<bool, JsValue> {
    let list: Vec<String> = js_to_serde(local_client_addresses)?;
    Ok(is_own_client(remote_address, &list))
}

#[wasm_bindgen(js_name = accessUrls)]
pub fn wasm_access_urls(cfg: &JsValue, interfaces: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_cfg: AuthoriseConfig = js_to_serde(cfg)?;
    let parsed_ifaces: Vec<NetworkInterface> = js_to_serde(interfaces)?;
    serde_to_js(&access_urls(&parsed_cfg, &parsed_ifaces))
}

#[wasm_bindgen(js_name = authorise)]
pub fn wasm_authorise(cfg: &JsValue, req: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_cfg: AuthoriseConfig = js_to_serde(cfg)?;
    let parsed_req: AuthoriseRequest = js_to_serde(req)?;
    serde_to_js(&authorise(&parsed_cfg, &parsed_req))
}

#[wasm_bindgen(js_name = hasConnectedBefore)]
pub fn wasm_has_connected_before(flag: Option<String>) -> bool {
    has_connected_before(flag.as_deref())
}

#[wasm_bindgen(js_name = isServedByBridge)]
pub fn wasm_is_served_by_bridge(loc: &JsValue) -> Result<bool, JsValue> {
    let parsed: BrowserLocation = js_to_serde(loc)?;
    Ok(is_served_by_bridge(&parsed))
}

#[wasm_bindgen(js_name = shouldAutoConnect)]
pub fn wasm_should_auto_connect(
    loc: &JsValue,
    connected_flag: Option<String>,
) -> Result<bool, JsValue> {
    let parsed: BrowserLocation = js_to_serde(loc)?;
    Ok(should_auto_connect(&parsed, connected_flag.as_deref()))
}

#[wasm_bindgen(js_name = parseInput)]
pub fn wasm_parse_input(
    raw: &str,
    current_room: Option<String>,
    dm_target: Option<String>,
) -> Result<JsValue, JsValue> {
    serde_to_js(&parse_input(
        raw,
        current_room.as_deref(),
        dm_target.as_deref(),
    ))
}

#[wasm_bindgen(js_name = routeParsedInput)]
pub fn wasm_route_parsed_input(
    raw: &str,
    current_room: Option<String>,
    dm_target: Option<String>,
) -> Result<JsValue, JsValue> {
    let parsed = parse_input(raw, current_room.as_deref(), dm_target.as_deref());
    serde_to_js(&route_parsed_input(&parsed))
}

#[wasm_bindgen(js_name = routeActionOnly)]
pub fn wasm_route_action_only(action: &JsValue) -> Result<JsValue, JsValue> {
    let val: serde_json::Value = js_to_serde(action)?;
    let kind = val
        .get("action")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let fake_parsed = match kind {
        "join_room" => ParsedInput::Action {
            action: agent_comms_core::dashboard_pure::DashboardAction::JoinRoom {
                room: val
                    .get("room")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            },
        },
        "leave_room" => ParsedInput::Action {
            action: agent_comms_core::dashboard_pure::DashboardAction::LeaveRoom {
                room: val
                    .get("room")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            },
        },
        _ => ParsedInput::Ignored,
    };
    serde_to_js(&route_parsed_input(&fake_parsed))
}

#[wasm_bindgen(js_name = formatTime)]
pub fn wasm_format_time(timestamp: &str) -> String {
    format_time(timestamp)
}

#[wasm_bindgen(js_name = roomMessageToDisplay)]
pub fn wasm_room_message_to_display(msg: &JsValue) -> Result<JsValue, JsValue> {
    let shape = js_to_shape(msg)?;
    let parsed = RoomMessage::from_json(&shape)
        .map_err(|e| js_sys::Error::new(&format!("invalid RoomMessage: {e:?}")))?;
    serde_to_js(&room_message_to_display(&parsed))
}

#[wasm_bindgen(js_name = deliveryEventToMessage)]
pub fn wasm_delivery_event_to_message(event: &JsValue, current_room: Option<String>) -> JsValue {
    let Ok(shape) = js_to_shape(event) else {
        return JsValue::UNDEFINED;
    };
    let Ok(parsed) = DeliveryEvent::from_json(&shape) else {
        return JsValue::UNDEFINED;
    };
    let Some(msg) = delivery_event_to_message(&parsed, current_room.as_deref()) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&msg).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = buildProjectTree)]
pub fn wasm_build_project_tree(agents: &JsValue, rooms: &JsValue) -> Result<JsValue, JsValue> {
    let parsed_agents: Vec<ProjectTreeAgentInput> = js_to_serde(agents)?;
    let parsed_rooms: Vec<ProjectTreeRoomInput> = js_to_serde(rooms)?;
    serde_to_js(&build_project_tree(&parsed_agents, &parsed_rooms))
}

#[wasm_bindgen(js_name = parseDeepLink)]
pub fn wasm_parse_deep_link(search: &str) -> JsValue {
    let Some(link) = parse_deep_link(search) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&link).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = resolveParsedDeepLink)]
pub fn wasm_resolve_parsed_deep_link(search: &str, rooms: &JsValue) -> JsValue {
    let Ok(parsed_rooms) = js_to_serde::<Vec<DeepLinkRoom>>(rooms) else {
        return JsValue::UNDEFINED;
    };
    let Some(res) = resolve_parsed_deep_link(search, &parsed_rooms) else {
        return JsValue::UNDEFINED;
    };
    serde_to_js(&res).unwrap_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(js_name = syncUrl)]
pub fn wasm_sync_url(state: &JsValue) -> Result<String, JsValue> {
    let parsed: UrlSyncState = js_to_serde(state)?;
    Ok(sync_url(&parsed))
}
