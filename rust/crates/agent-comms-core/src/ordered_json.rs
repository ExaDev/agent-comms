//! Insertion-order-preserving JSON DOM and byte codecs (base64 + hex).
//!
//! Used by identity/token persistence files so unknown JSON fields and key ordering survive
//! certificate renewals and read-modify-write updates unchanged (`{ ...current, ...patch }`).

use std::fmt;

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Insertion-order-preserving JSON object backed by key-value pairs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrderedJsonObject {
    entries: Vec<(String, OrderedJsonValue)>,
}

impl OrderedJsonObject {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn entries(&self) -> &[(String, OrderedJsonValue)] {
        &self.entries
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&OrderedJsonValue> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    #[must_use]
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(OrderedJsonValue::as_str)
    }

    #[must_use]
    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }

    /// Sets `key` to `value`, updating in place if already present or appending otherwise.
    pub fn set(&mut self, key: impl Into<String>, value: OrderedJsonValue) {
        let key = key.into();
        if let Some((_, slot)) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            *slot = value;
        } else {
            self.entries.push((key, value));
        }
    }

    /// Removes `key`, returning its previous value if present.
    pub fn remove(&mut self, key: &str) -> Option<OrderedJsonValue> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        Some(self.entries.remove(pos).1)
    }

    /// JavaScript `{ ...self, ...other }` object spread preserving first-seen key order.
    pub fn merge_from(&mut self, other: OrderedJsonObject) {
        for (k, v) in other.entries {
            self.set(k, v);
        }
    }
}

impl From<Vec<(String, OrderedJsonValue)>> for OrderedJsonObject {
    fn from(entries: Vec<(String, OrderedJsonValue)>) -> Self {
        let mut obj = Self::new();
        for (k, v) in entries {
            obj.set(k, v);
        }
        obj
    }
}

/// Arbitrary JSON value preserving object key insertion order.
#[derive(Clone, Debug, PartialEq)]
pub enum OrderedJsonValue {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<OrderedJsonValue>),
    Object(OrderedJsonObject),
}

impl OrderedJsonValue {
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(n) => n.as_i64(),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_array(&self) -> Option<&[OrderedJsonValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_object(&self) -> Option<&OrderedJsonObject> {
        match self {
            Self::Object(obj) => Some(obj),
            _ => None,
        }
    }
}

impl Serialize for OrderedJsonObject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for (k, v) in &self.entries {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl Serialize for OrderedJsonValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(b) => serializer.serialize_bool(*b),
            Self::Number(n) => n.serialize(serializer),
            Self::String(s) => serializer.serialize_str(s),
            Self::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Self::Object(obj) => obj.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for OrderedJsonObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjVisitor;
        impl<'de> Visitor<'de> for ObjVisitor {
            type Value = OrderedJsonObject;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut obj = OrderedJsonObject::new();
                while let Some((k, v)) = map.next_entry::<String, OrderedJsonValue>()? {
                    obj.set(k, v);
                }
                Ok(obj)
            }
        }
        deserializer.deserialize_map(ObjVisitor)
    }
}

impl<'de> Deserialize<'de> for OrderedJsonValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;
        impl<'de> Visitor<'de> for ValueVisitor {
            type Value = OrderedJsonValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any valid JSON value")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Bool(v))
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Number(serde_json::Number::from(v)))
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Number(serde_json::Number::from(v)))
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(v)
                    .map(OrderedJsonValue::Number)
                    .ok_or_else(|| serde::de::Error::custom("non-finite JSON number"))
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::String(v.to_owned()))
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::String(v))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Null)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedJsonValue::Null)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(elem) = seq.next_element()? {
                    items.push(elem);
                }
                Ok(OrderedJsonValue::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut obj = OrderedJsonObject::new();
                while let Some((k, v)) = map.next_entry::<String, OrderedJsonValue>()? {
                    obj.set(k, v);
                }
                Ok(OrderedJsonValue::Object(obj))
            }
        }
        deserializer.deserialize_any(ValueVisitor)
    }
}

/// Parses JSON text into an [`OrderedJsonValue`].
///
/// # Errors
///
/// Returns `serde_json::Error` if `raw` is not valid JSON.
pub fn parse_json_ordered(raw: &str) -> Result<OrderedJsonValue, serde_json::Error> {
    serde_json::from_str(raw)
}

/// Serializes any [`Serialize`] value with 2-space pretty indentation and a trailing newline,
/// matching `${JSON.stringify(value, null, 2)}\n`.
#[must_use]
pub fn to_pretty_json_line<T: Serialize>(value: &T) -> String {
    let mut body = serde_json::to_string_pretty(value)
        .unwrap_or_else(|_| unreachable!("OrderedJson serialization is infallible"));
    body.push('\n');
    body
}

/// Serializes any [`Serialize`] value using ECMAScript number formatting (`Value`) with
/// 2-space indentation and no trailing newline, matching `JSON.stringify(data, null, 2)`.
///
/// # Errors
///
/// Returns `serde_json::Error` if serialization fails or produces non-finite numbers.
pub fn to_pretty_json_ecma<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let compact = serde_json::to_string(value)?;
    let ecma_val: trilean_json_shape::Value = serde_json::from_str(&compact)?;
    serde_json::to_string_pretty(&ecma_val)
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encodes `bytes` as standard padded base64 (RFC 4648).
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(B64_ALPHABET[((triple >> 18) & 0x3f) as usize]));
        out.push(char::from(B64_ALPHABET[((triple >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(B64_ALPHABET[((triple >> 6) & 0x3f) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(B64_ALPHABET[(triple & 0x3f) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

/// Encodes `bytes` as unpadded base64url (RFC 4648 section 5), matching Node's `Buffer.toString("base64url")`.
#[must_use]
pub fn base64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(
            B64URL_ALPHABET[((triple >> 18) & 0x3f) as usize],
        ));
        out.push(char::from(
            B64URL_ALPHABET[((triple >> 12) & 0x3f) as usize],
        ));
        if chunk.len() > 1 {
            out.push(char::from(B64URL_ALPHABET[((triple >> 6) & 0x3f) as usize]));
        }
        if chunk.len() > 2 {
            out.push(char::from(B64URL_ALPHABET[(triple & 0x3f) as usize]));
        }
    }
    out
}

/// Whether `input` consists exclusively of unpadded base64url alphabet characters (`/^[A-Za-z0-9_-]*$/`).
#[must_use]
pub fn is_base64url_chars(input: &str) -> bool {
    input
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Decodes unpadded base64url after validating every byte belongs to `[A-Za-z0-9_-]`.
#[must_use]
pub fn base64url_decode_checked(input: &str) -> Option<Vec<u8>> {
    if !is_base64url_chars(input) {
        return None;
    }
    Some(base64_decode_lenient(input))
}

const fn b64_val(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Decodes base64/base64url leniently, matching Node's `Buffer.from(text, "base64")`:
/// skips non-alphabet characters and stops at `=`.
#[must_use]
pub fn base64_decode_lenient(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut quad = [0u8; 4];
    let mut count = 0usize;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        if let Some(val) = b64_val(byte) {
            quad[count] = val;
            count += 1;
            if count == 4 {
                let n = (u32::from(quad[0]) << 18)
                    | (u32::from(quad[1]) << 12)
                    | (u32::from(quad[2]) << 6)
                    | u32::from(quad[3]);
                out.push(((n >> 16) & 0xff) as u8);
                out.push(((n >> 8) & 0xff) as u8);
                out.push((n & 0xff) as u8);
                count = 0;
            }
        }
    }
    if count == 2 {
        let n = (u32::from(quad[0]) << 18) | (u32::from(quad[1]) << 12);
        out.push(((n >> 16) & 0xff) as u8);
    } else if count == 3 {
        let n = (u32::from(quad[0]) << 18) | (u32::from(quad[1]) << 12) | (u32::from(quad[2]) << 6);
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
    }
    out
}

/// Decodes `bytes` to lowercase hexadecimal.
#[must_use]
pub fn hex_encode_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

/// Encodes `bytes` to uppercase hexadecimal.
#[must_use]
pub fn hex_encode_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordered_json_preserves_insertion_order_and_spread() {
        let raw = r#"{"z":1,"a":{"nestedB":2,"nestedA":3},"m":[true,null]}"#;
        let parsed = parse_json_ordered(raw).expect("valid json");
        let obj = parsed.as_object().expect("object");
        let mut next = obj.clone();
        next.set("a", OrderedJsonValue::String("replaced".to_owned()));
        next.set("extra", OrderedJsonValue::Bool(false));
        let keys: Vec<&str> = next.entries().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["z", "a", "m", "extra"]);
        let formatted = to_pretty_json_line(&next);
        assert!(formatted.starts_with("{\n  \"z\": 1,\n  \"a\": \"replaced\","));
        assert!(formatted.ends_with('\n'));
    }

    #[test]
    fn base64_and_hex_roundtrip() {
        for len in 0..=8 {
            let input: Vec<u8> = (0..len).map(|i| (i * 37) as u8).collect();
            let encoded = base64_encode(&input);
            assert_eq!(base64_decode_lenient(&encoded), input);
            assert_eq!(base64_decode_lenient(encoded.trim_end_matches('=')), input);
        }
        assert_eq!(hex_encode_lower(&[0x0a, 0xff]), "0aff");
        assert_eq!(hex_encode_upper(&[0x0a, 0xff]), "0AFF");
    }
}
