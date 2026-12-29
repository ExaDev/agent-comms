//! Bidirectional conversions between JSON (`agent-comms-core`) and canonical
//! CBOR / wire-mesh types (`wire-mesh-wire` / `wire-mesh-core`), plus loopback
//! address and `EADDRINUSE` classification helpers.

use std::net::{IpAddr, Ipv6Addr};

use agent_comms_core::mesh_node::{GossipDirectoryEntry, ManageResponseOutcome};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::room_router::FRAME_VERB;
use agent_comms_types::MeshMessage;
use serde_json::{Map, Number, Value};
use wire_mesh_kernel::domain::topology::DirectoryEntry;
use wire_mesh_kernel::wire::management::{
    ManageCommand, ManageError, ManageOk, ManageOutcome, ManageParams,
};
use wire_mesh_kernel::wire::tokens::CapabilityVerb;
use wire_mesh_kernel::wire::value::{CanonicalMap, CborValue};

const MAX_SAFE_INTEGER_F64: f64 = 9_007_199_254_740_991.0;

/// Converts an arbitrary JSON value into `wire_mesh_kernel::wire::value::CborValue`.
/// Integral finite `f64` values within JavaScript's exact integer range are mapped
/// to `UInt` or `Int` so numeric fields like `dataPort` and `version` round-trip
/// cleanly in CDE CBOR.
///
/// # Errors
///
/// Returns a message if a floating-point value is non-finite, fractional, or outside
/// safe integer range, or if a map contains duplicate keys.
pub fn json_to_cbor(value: &Value) -> Result<CborValue, String> {
    match value {
        Value::Null => Ok(CborValue::Null),
        Value::Bool(flag) => Ok(CborValue::Bool(*flag)),
        Value::Number(num) => {
            if let Some(u) = num.as_u64() {
                Ok(CborValue::UInt(u))
            } else if let Some(i) = num.as_i64() {
                if i >= 0 {
                    Ok(CborValue::UInt(i as u64))
                } else {
                    Ok(CborValue::Int(i))
                }
            } else if let Some(f) = num.as_f64() {
                if !f.is_finite()
                    || f.fract() != 0.0
                    || !(-MAX_SAFE_INTEGER_F64..=MAX_SAFE_INTEGER_F64).contains(&f)
                {
                    return Err(format!(
                        "number {f} cannot be represented in wire-mesh CDE CBOR"
                    ));
                }
                if f >= 0.0 {
                    Ok(CborValue::UInt(f as u64))
                } else {
                    Ok(CborValue::Int(f as i64))
                }
            } else {
                Err("unsupported JSON number".to_owned())
            }
        }
        Value::String(text) => Ok(CborValue::Text(text.clone())),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_cbor(item)?);
            }
            Ok(CborValue::Array(out))
        }
        Value::Object(obj) => {
            let mut map = CanonicalMap::new();
            for (k, v) in obj {
                map.insert(CborValue::Text(k.clone()), json_to_cbor(v)?)
                    .map_err(|err| err.to_string())?;
            }
            Ok(CborValue::Map(map))
        }
    }
}

/// Converts a JSON object map into a text-keyed `CanonicalMap`.
///
/// # Errors
///
/// Propagates `json_to_cbor` or duplicate-key errors.
pub fn json_map_to_canonical_string_map(
    obj: &Map<String, Value>,
) -> Result<CanonicalMap<String, CborValue>, String> {
    let mut map = CanonicalMap::new();
    for (k, v) in obj {
        map.insert(k.clone(), json_to_cbor(v)?)
            .map_err(|err| err.to_string())?;
    }
    Ok(map)
}

/// Converts a JSON gossip-extension map into `wire_mesh_kernel::Session::send_gossip_update` pairs.
///
/// # Errors
///
/// Propagates `json_to_cbor` conversion failures.
pub fn json_map_to_extension_pairs(
    obj: &Map<String, Value>,
) -> Result<Vec<(String, CborValue)>, String> {
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        out.push((k.clone(), json_to_cbor(v)?));
    }
    Ok(out)
}

/// Converts a `CborValue` into `serde_json::Value`.
#[must_use]
pub fn cbor_to_json(value: &CborValue) -> Value {
    match value {
        CborValue::Null => Value::Null,
        CborValue::Bool(flag) => Value::Bool(*flag),
        CborValue::Int(i) => Value::Number(Number::from(*i)),
        CborValue::UInt(u) => Value::Number(Number::from(*u)),
        CborValue::Bytes(bytes) => Value::Array(
            bytes
                .iter()
                .map(|b| Value::Number(Number::from(*b)))
                .collect(),
        ),
        CborValue::Text(text) => Value::String(text.clone()),
        CborValue::Array(items) => Value::Array(items.iter().map(cbor_to_json).collect()),
        CborValue::Map(map) => {
            let mut obj = Map::new();
            for (k, v) in map.iter() {
                let key = match k {
                    CborValue::Text(s) => s.clone(),
                    CborValue::Int(i) => i.to_string(),
                    CborValue::UInt(u) => u.to_string(),
                    other => serde_json::to_string(&cbor_to_json(other)).unwrap_or_default(),
                };
                obj.insert(key, cbor_to_json(v));
            }
            Value::Object(obj)
        }
    }
}

/// Serializes an incoming `ManageCommand` into the `{ "verb", "params" }` JSON
/// shape expected by `agent_comms_core::mesh_node::MeshNode` and `RoomRouterCore`.
#[must_use]
pub fn manage_command_to_json(command: &ManageCommand) -> Value {
    let params_val = match &command.params {
        ManageParams::Json(map) => {
            let mut obj = Map::new();
            for (k, v) in map.iter() {
                obj.insert(k.clone(), cbor_to_json(v));
            }
            Value::Object(obj)
        }
        other => {
            let bytes = minicbor::to_vec(other).unwrap_or_default();
            let mut decoder = minicbor::Decoder::new(&bytes);
            match CborValue::decode_strict(&mut decoder) {
                Ok(cbor) => cbor_to_json(&cbor),
                Err(_) => Value::Object(Map::new()),
            }
        }
    };
    let mut root = Map::new();
    root.insert("verb".to_owned(), Value::String(command.verb.0.clone()));
    root.insert("params".to_owned(), params_val);
    Value::Object(root)
}

/// Wraps a `MeshMessage` into the single `FRAME_VERB` `ManageCommand` used for
/// direct agent-comms frame carriage over `wire-mesh`.
///
/// # Errors
///
/// Returns an error if serialization to JSON or canonical CBOR fails.
pub fn build_frame_command(message: &MeshMessage) -> Result<ManageCommand, String> {
    let msg_json = serde_json::to_value(message).map_err(|err| err.to_string())?;
    let mut params = CanonicalMap::new();
    params
        .insert("message".to_owned(), json_to_cbor(&msg_json)?)
        .map_err(|err| err.to_string())?;
    Ok(ManageCommand {
        verb: CapabilityVerb(FRAME_VERB.to_owned()),
        params: ManageParams::Json(params),
    })
}

/// Converts a verified `wire-mesh` gossip `DirectoryEntry` into an
/// `agent_comms_core::mesh_node::GossipDirectoryEntry`.
#[must_use]
pub fn peer_advert_to_gossip_entry(entry: &DirectoryEntry) -> GossipDirectoryEntry {
    let device_hex = hex_encode_lower(entry.device.as_bytes());
    let mut advert = Map::new();
    for (k, v) in entry.advert.extra.iter() {
        advert.insert(k.clone(), cbor_to_json(v));
    }
    advert.insert("device".to_owned(), Value::String(device_hex.clone()));
    advert.insert(
        "addresses".to_owned(),
        Value::Array(
            entry
                .advert
                .addresses
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    advert.insert(
        "snapshot-seconds".to_owned(),
        Value::Number(Number::from(entry.advert.snapshot_seconds)),
    );
    let raw_advert = Value::Object(advert.clone());
    GossipDirectoryEntry {
        device_id: device_hex,
        snapshot_seconds: entry.advert.snapshot_seconds,
        advert,
        raw_advert,
    }
}

/// Converts `agent_comms_core::mesh_node::ManageResponseOutcome` into a
/// `wire_mesh_kernel::wire::management::ManageOutcome`.
#[must_use]
pub fn manage_outcome_from_core(outcome: &ManageResponseOutcome) -> ManageOutcome {
    if outcome.result == "ok" {
        ManageOutcome::Ok(ManageOk {
            extra: CanonicalMap::new(),
        })
    } else {
        ManageOutcome::Error(ManageError {
            code: outcome
                .code
                .clone()
                .unwrap_or_else(|| "internal_error".to_owned()),
            message: outcome.message.clone(),
        })
    }
}

/// Converts a `wire_mesh_kernel::wire::management::ManageOutcome` into
/// `agent_comms_core::mesh_node::ManageResponseOutcome`.
#[must_use]
pub fn manage_outcome_to_core(outcome: &ManageOutcome) -> ManageResponseOutcome {
    match outcome {
        ManageOutcome::Ok(_) => ManageResponseOutcome {
            result: "ok".to_owned(),
            code: None,
            message: None,
        },
        ManageOutcome::Error(err) => ManageResponseOutcome {
            result: "error".to_owned(),
            code: Some(err.code.clone()),
            message: err.message.clone(),
        },
    }
}

/// Returns `true` only for literal loopback IPv4 (`127.0.0.0/8`), IPv6 (`::1`),
/// or IPv4-mapped IPv6 (`::ffff:127.0.0.0/104`) addresses; hostnames such as
/// `"localhost"` return `false` to match `src/core/loopback-address.ts`.
#[must_use]
pub fn is_loopback_address(host: &str) -> bool {
    let trimmed = host.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let Ok(ip) = stripped.parse::<IpAddr>() else {
        return false;
    };
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => is_ipv6_or_mapped_loopback(v6),
    }
}

fn is_ipv6_or_mapped_loopback(v6: Ipv6Addr) -> bool {
    v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
}

/// Formats `host` and `port` as a `host:port` dial/bind string, bracketing IPv6
/// literals when not already bracketed.
#[must_use]
pub fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') && !host.ends_with(']') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Classifies whether an error string from `wire_mesh_tokio::adapters::TlsTransport::listen`
/// represents an address-already-in-use bind failure.
#[must_use]
pub fn is_addr_in_use_transport_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    message.contains("EADDRINUSE")
        || lower.contains("address already in use")
        || lower.contains("only one usage of each socket address")
        || lower.contains("os error 98")
        || lower.contains("os error 48")
        || lower.contains("os error 10048")
}
