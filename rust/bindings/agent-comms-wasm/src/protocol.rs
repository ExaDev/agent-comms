//! WebAssembly bindings exposing `agent-comms-protocol` sans-IO mesh envelopes,
//! `InterAgentMessageEntry` projections, `agent_session_id` handoff pointers, and redaction rules.

use agent_comms_protocol::{
    DELIVERY_EVENT_CUSTOM_TYPE, DeliveryEventEnvelope, DmMessageEnvelope, EXTENSION_SCHEMA_URL,
    HANDOFF_POINTER_CUSTOM_TYPE, HARNESS_EXTENSION_ID, IdentitySlotRef,
    InterAgentMessageProjection, RoomMessageEnvelope, SessionHandoffPointer, redaction_rule_bundle,
};
use serde::Serialize;
use wasm_bindgen::prelude::*;

use crate::wave3a::to_js_err;
use crate::{js_to_serde, serde_to_js};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProtocolConstants {
    extension_schema_url: &'static str,
    harness_extension_id: &'static str,
    delivery_event_custom_type: &'static str,
    handoff_pointer_custom_type: &'static str,
}

/// Returns canonical `x-agent-comms` extension identifiers and schema URLs.
///
/// # Errors
///
/// Returns a JS `Error` if serialization fails.
#[wasm_bindgen(js_name = protocolConstants)]
pub fn wasm_protocol_constants() -> Result<JsValue, JsValue> {
    serde_to_js(&ProtocolConstants {
        extension_schema_url: EXTENSION_SCHEMA_URL,
        harness_extension_id: HARNESS_EXTENSION_ID,
        delivery_event_custom_type: DELIVERY_EVENT_CUSTOM_TYPE,
        handoff_pointer_custom_type: HANDOFF_POINTER_CUSTOM_TYPE,
    })
}

/// Validates and normalizes a [`RoomMessageEnvelope`] carrying optional `agentSessionId`/`streamId`.
///
/// # Errors
///
/// Throws a JS `Error` when `value` does not match `RoomMessageEnvelope`.
#[wasm_bindgen(js_name = parseRoomMessageEnvelope)]
pub fn wasm_parse_room_message_envelope(value: &JsValue) -> Result<JsValue, JsValue> {
    let envelope: RoomMessageEnvelope = js_to_serde(value)?;
    serde_to_js(&envelope)
}

/// Validates and normalizes a [`DmMessageEnvelope`] carrying optional `agentSessionId`/`streamId`.
///
/// # Errors
///
/// Throws a JS `Error` when `value` does not match `DmMessageEnvelope`.
#[wasm_bindgen(js_name = parseDmMessageEnvelope)]
pub fn wasm_parse_dm_message_envelope(value: &JsValue) -> Result<JsValue, JsValue> {
    let envelope: DmMessageEnvelope = js_to_serde(value)?;
    serde_to_js(&envelope)
}

/// Validates and normalizes a [`SessionHandoffPointer`].
///
/// # Errors
///
/// Throws a JS `Error` when `value` does not match `SessionHandoffPointer`.
#[wasm_bindgen(js_name = parseSessionHandoffPointer)]
pub fn wasm_parse_session_handoff_pointer(value: &JsValue) -> Result<JsValue, JsValue> {
    let pointer: SessionHandoffPointer = js_to_serde(value)?;
    serde_to_js(&pointer)
}

/// Validates and normalizes an [`IdentitySlotRef`].
///
/// # Errors
///
/// Throws a JS `Error` when `value` does not match `IdentitySlotRef`.
#[wasm_bindgen(js_name = parseIdentitySlotRef)]
pub fn wasm_parse_identity_slot_ref(value: &JsValue) -> Result<JsValue, JsValue> {
    let slot: IdentitySlotRef = js_to_serde(value)?;
    serde_to_js(&slot)
}

/// Validates and normalizes a [`DeliveryEventEnvelope`].
///
/// # Errors
///
/// Throws a JS `Error` when `value` does not match `DeliveryEventEnvelope`.
#[wasm_bindgen(js_name = parseDeliveryEventEnvelope)]
pub fn wasm_parse_delivery_event_envelope(value: &JsValue) -> Result<JsValue, JsValue> {
    let envelope: DeliveryEventEnvelope = js_to_serde(value)?;
    serde_to_js(&envelope)
}

/// Projects a [`RoomMessageEnvelope`] onto a canonical `InterAgentMessageProjection`.
///
/// # Errors
///
/// Throws a JS `Error` when `msg` is malformed or serialization fails.
#[wasm_bindgen(js_name = roomMessageToProjection)]
pub fn wasm_room_message_to_projection(msg: &JsValue, read: bool) -> Result<JsValue, JsValue> {
    let envelope: RoomMessageEnvelope = js_to_serde(msg)?;
    let projection = InterAgentMessageProjection::from_room_message(&envelope, read);
    serde_to_js(&projection)
}

/// Reconstructs a [`RoomMessageEnvelope`] from an [`InterAgentMessageProjection`].
///
/// # Errors
///
/// Throws a JS `Error` when required `x-agent-comms` annotations are absent or mismatched.
#[wasm_bindgen(js_name = projectionToRoomMessage)]
pub fn wasm_projection_to_room_message(projection: &JsValue) -> Result<JsValue, JsValue> {
    let proj: InterAgentMessageProjection = js_to_serde(projection)?;
    let envelope = proj.to_room_message().map_err(|err| to_js_err(&err))?;
    serde_to_js(&envelope)
}

/// Projects a [`DmMessageEnvelope`] onto a canonical `InterAgentMessageProjection`.
///
/// # Errors
///
/// Throws a JS `Error` when `msg` is malformed or serialization fails.
#[wasm_bindgen(js_name = dmMessageToProjection)]
pub fn wasm_dm_message_to_projection(msg: &JsValue, read: bool) -> Result<JsValue, JsValue> {
    let envelope: DmMessageEnvelope = js_to_serde(msg)?;
    let projection = InterAgentMessageProjection::from_dm_message(&envelope, read);
    serde_to_js(&projection)
}

/// Reconstructs a [`DmMessageEnvelope`] from an [`InterAgentMessageProjection`].
///
/// # Errors
///
/// Throws a JS `Error` when required `x-agent-comms` annotations are absent or mismatched.
#[wasm_bindgen(js_name = projectionToDmMessage)]
pub fn wasm_projection_to_dm_message(projection: &JsValue) -> Result<JsValue, JsValue> {
    let proj: InterAgentMessageProjection = js_to_serde(projection)?;
    let envelope = proj.to_dm_message().map_err(|err| to_js_err(&err))?;
    serde_to_js(&envelope)
}

/// Returns the canonical `x-agent-comms` secret redaction rule bundle.
///
/// # Errors
///
/// Returns a JS `Error` if serialization fails.
#[wasm_bindgen(js_name = redactionRuleBundle)]
pub fn wasm_redaction_rule_bundle() -> Result<JsValue, JsValue> {
    serde_to_js(&redaction_rule_bundle())
}
