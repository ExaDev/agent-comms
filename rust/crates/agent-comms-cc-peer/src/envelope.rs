//! Canonical `<cross-session-message>` envelope encoding, body escaping, and strict parsing.

use serde::{Deserialize, Serialize};

use crate::error::{CcPeerError, HOP_ID_HEX_LENGTH, MAX_HOP_CHAIN_GRAMMAR};

/// Outer XML-like element tag enclosing every `cc-peer` user message payload.
pub const ENVELOPE_TAG: &str = "cross-session-message";

/// Sender permission-mode attestation carried inside `from-mode` / `from_mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FromMode {
    Bypass,
    Prompting,
}

impl FromMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bypass => "bypass",
            Self::Prompting => "prompting",
        }
    }
}

/// Validated attributes serialised onto `<cross-session-message ...>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeAttributes {
    pub from: String,
    pub from_session: Option<String>,
    pub hop_chain: Option<Vec<String>>,
    pub from_name: Option<String>,
    pub from_mode: Option<FromMode>,
}

/// Decoded envelope attributes and raw (still escaped) body extracted by [`parse_envelope`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedEnvelope {
    pub from: Option<String>,
    pub from_session: Option<String>,
    pub hop_chain: Option<Vec<String>>,
    pub from_name: Option<String>,
    pub from_mode: Option<FromMode>,
    pub body: String,
}

/// Checks `^[A-Za-z0-9%:_/.\-]{1,300}$` used by `from` and wire `from` fields.
#[must_use]
pub fn is_valid_envelope_address(value: &str) -> bool {
    let len = value.len();
    (1..=300).contains(&len)
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'%' | b':' | b'_' | b'/' | b'.' | b'\\' | b'-')
        })
}

/// Checks `^[A-Za-z0-9_-]{1,80}$` used by `from-session`.
#[must_use]
pub fn is_valid_from_session(value: &str) -> bool {
    let len = value.len();
    (1..=80).contains(&len)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Checks `^[0-9a-f]{24}$` used by each entry of `hop-chain`.
#[must_use]
pub fn is_valid_hop_id(value: &str) -> bool {
    value.len() == HOP_ID_HEX_LENGTH
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Checks `^[^"<>\n\r]{1,80}$` (counting UTF-16 code units, matching JavaScript regex).
#[must_use]
pub fn is_valid_from_name(value: &str) -> bool {
    let utf16_len = value.encode_utf16().count();
    (1..=80).contains(&utf16_len)
        && !value
            .chars()
            .any(|c| matches!(c, '"' | '<' | '>' | '\n' | '\r'))
}

/// Escapes closing `</cross-session-message` sequences inside `body` to `<\\` (idempotent).
#[must_use]
pub fn escape_body(body: &str) -> String {
    body.replace(&format!("</{ENVELOPE_TAG}"), "<\\")
}

/// Builds a canonical `<cross-session-message ...>` envelope.
///
/// Strips `"` from `from_name` before validation (matching `serializeAttributes`), rejects
/// attributes whose values violate the receiver's strict grammar, and emits attributes in the exact
/// canonical order: `from`, `from-session`, `hop-chain`, `from-name`, `from-mode`.
///
/// # Errors
///
/// Returns [`CcPeerError::InvalidEnvelope`] if any attribute violates `envelope-attributes.schema.json`
/// or would prevent round-tripping through [`parse_envelope`].
pub fn build_envelope(attrs: &EnvelopeAttributes, body: &str) -> Result<String, CcPeerError> {
    if !is_valid_envelope_address(&attrs.from) {
        return Err(CcPeerError::InvalidEnvelope(format!(
            "invalid envelope 'from' address: '{}'",
            attrs.from
        )));
    }
    if let Some(session) = attrs.from_session.as_deref()
        && !is_valid_from_session(session)
    {
        return Err(CcPeerError::InvalidEnvelope(format!(
            "invalid envelope 'fromSession': '{session}'"
        )));
    }
    if let Some(chain) = attrs.hop_chain.as_deref() {
        if chain.len() > MAX_HOP_CHAIN_GRAMMAR {
            return Err(CcPeerError::InvalidEnvelope(format!(
                "hopChain exceeds {MAX_HOP_CHAIN_GRAMMAR} entries (got {})",
                chain.len()
            )));
        }
        for id in chain {
            if !is_valid_hop_id(id) {
                return Err(CcPeerError::InvalidEnvelope(format!(
                    "invalid hopChain id '{id}'"
                )));
            }
        }
    }
    let cleaned_name = attrs.from_name.as_deref().map(|raw| raw.replace('"', ""));
    if let Some(name) = cleaned_name.as_deref() {
        if let Some(raw) = attrs.from_name.as_deref()
            && raw.encode_utf16().count() > 80
        {
            return Err(CcPeerError::InvalidEnvelope(
                "fromName exceeds 80 characters".to_owned(),
            ));
        }
        if !is_valid_from_name(name) {
            return Err(CcPeerError::InvalidEnvelope(format!(
                "invalid envelope 'fromName': '{name}'"
            )));
        }
    }

    let mut attr_str = format!(" from=\"{}\"", attrs.from);
    if let Some(session) = attrs.from_session.as_deref() {
        attr_str.push_str(&format!(" from-session=\"{session}\""));
    }
    if let Some(chain) = attrs.hop_chain.as_deref()
        && !chain.is_empty()
    {
        attr_str.push_str(&format!(" hop-chain=\"{}\"", chain.join(",")));
    }
    if let Some(name) = cleaned_name.as_deref() {
        attr_str.push_str(&format!(" from-name=\"{name}\""));
    }
    if let Some(mode) = attrs.from_mode {
        attr_str.push_str(&format!(" from-mode=\"{}\"", mode.as_str()));
    }

    let escaped = escape_body(body);
    Ok(format!(
        "<{ENVELOPE_TAG}{attr_str}>\n{escaped}\n</{ENVELOPE_TAG}>"
    ))
}

/// Strictly parses `<cross-session-message ...>\n<body>\n</cross-session-message>`, enforcing
/// canonical attribute ordering (`from`, `from-session`, `hop-chain`, `from-name`, `from-mode`).
///
/// Mirrors `parseEnvelope` (`ENVELOPE_RE`): returns `None` if tags are missing, attributes are
/// out of order or duplicated, or any attribute fails grammar validation.
#[must_use]
pub fn parse_envelope(content: &str) -> Option<ParsedEnvelope> {
    let open_prefix = format!("<{ENVELOPE_TAG}");
    let close_suffix = format!("\n</{ENVELOPE_TAG}>");

    let after_prefix = content.strip_prefix(&open_prefix)?;
    let opening_gt_rel = after_prefix.find(">\n")?;
    let header_rest = &after_prefix[..opening_gt_rel];
    let opening_end = open_prefix.len() + opening_gt_rel + 2;
    let closing_start = content.len().checked_sub(close_suffix.len())?;
    if !content.ends_with(&close_suffix) || opening_end > closing_start {
        return None;
    }
    let body = content[opening_end..closing_start].to_owned();

    let mut cursor = header_rest;
    let from = take_attr(&mut cursor, " from=\"")?;
    if let Some(ref val) = from
        && !is_valid_envelope_address(val)
    {
        return None;
    }

    let from_session = take_attr(&mut cursor, " from-session=\"")?;
    if let Some(ref val) = from_session
        && !is_valid_from_session(val)
    {
        return None;
    }

    let hop_chain_raw = take_attr(&mut cursor, " hop-chain=\"")?;
    let hop_chain = match hop_chain_raw {
        Some(raw) => {
            let parts: Vec<String> = raw.split(',').map(str::to_owned).collect();
            if parts.is_empty() || parts.len() > MAX_HOP_CHAIN_GRAMMAR {
                return None;
            }
            if !parts.iter().all(|id| is_valid_hop_id(id)) {
                return None;
            }
            Some(parts)
        }
        None => None,
    };

    let from_name = take_attr(&mut cursor, " from-name=\"")?;
    if let Some(ref val) = from_name
        && !is_valid_from_name(val)
    {
        return None;
    }

    let from_mode_raw = take_attr(&mut cursor, " from-mode=\"")?;
    let from_mode = match from_mode_raw.as_deref() {
        Some("bypass") => Some(FromMode::Bypass),
        Some("prompting") => Some(FromMode::Prompting),
        Some(_) => return None,
        None => None,
    };

    if !cursor.is_empty() {
        return None;
    }

    Some(ParsedEnvelope {
        from,
        from_session,
        hop_chain,
        from_name,
        from_mode,
        body,
    })
}

fn take_attr(cursor: &mut &str, prefix: &str) -> Option<Option<String>> {
    let Some(after_eq) = cursor.strip_prefix(prefix) else {
        return Some(None);
    };
    let end_quote = after_eq.find('"')?;
    let val = &after_eq[..end_quote];
    *cursor = &after_eq[end_quote + 1..];
    Some(Some(val.to_owned()))
}
