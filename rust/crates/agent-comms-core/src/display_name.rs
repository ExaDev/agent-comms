//! Display-name parsing, quoting, short IDs, and composite agent display-name formatting.

use agent_comms_types::{parse_display_name, parse_display_name_utf16};

/// Number of leading UTF-16 code units shown for a truncated peer or agent ID.
pub const SHORT_ID_LENGTH: usize = 12;

/// Slices the first [`SHORT_ID_LENGTH`] UTF-16 code units of an ID, preserving lone trailing surrogates.
#[must_use]
pub fn short_id_utf16(id: &[u16]) -> Vec<u16> {
    id.iter().copied().take(SHORT_ID_LENGTH).collect()
}

/// Slices the first [`SHORT_ID_LENGTH`] UTF-16 code units of a string (replacing unpaired trailing surrogates).
#[must_use]
pub fn short_id(id: &str) -> String {
    let units: Vec<u16> = id.encode_utf16().collect();
    String::from_utf16_lossy(&short_id_utf16(&units))
}

fn push_json_quoted_utf16(out: &mut Vec<u16>, text: &[u16]) {
    out.push(u16::from(b'"'));
    let mut index = 0;
    while index < text.len() {
        let unit = text[index];
        match unit {
            0x0022 => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'"'));
            }
            0x005C => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'\\'));
            }
            0x0008 => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'b'));
            }
            0x0009 => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b't'));
            }
            0x000A => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'n'));
            }
            0x000C => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'f'));
            }
            0x000D => {
                out.push(u16::from(b'\\'));
                out.push(u16::from(b'r'));
            }
            0x0000..=0x001F => {
                let escaped = format!("\\u{unit:04x}");
                out.extend(escaped.encode_utf16());
            }
            0xD800..=0xDBFF => {
                if let Some(&low) = text.get(index + 1)
                    && (0xDC00..=0xDFFF).contains(&low)
                {
                    out.push(unit);
                    out.push(low);
                    index += 2;
                    continue;
                }
                let escaped = format!("\\u{unit:04x}");
                out.extend(escaped.encode_utf16());
            }
            0xDC00..=0xDFFF => {
                let escaped = format!("\\u{unit:04x}");
                out.extend(escaped.encode_utf16());
            }
            _ => out.push(unit),
        }
        index += 1;
    }
    out.push(u16::from(b'"'));
}

/// Quotes a UTF-16 slice as a JSON string matching `JSON.stringify` (including lowercase `\uXXXX`
/// controls and lone surrogates), returning valid UTF-8.
pub(crate) fn json_quote_utf16_to_utf8(text: &[u16]) -> String {
    let mut out = Vec::with_capacity(text.len() + 2);
    push_json_quoted_utf16(&mut out, text);
    String::from_utf16(&out).unwrap_or_else(|_| String::from_utf16_lossy(&out))
}

/// Formats local petname and self-asserted name (omitting the prefix if valid names are absent).
#[must_use]
pub fn format_names_utf16(petname: Option<&[u16]>, self_name: Option<&[u16]>) -> Vec<u16> {
    let pet = petname.and_then(parse_display_name_utf16);
    let self_parsed = self_name.and_then(parse_display_name_utf16);
    let mut out = Vec::new();
    match (pet, self_parsed) {
        (Some(p), Some(s)) if p == s => out.extend(p),
        (Some(p), Some(s)) => {
            out.extend(p);
            out.push(0x0020);
            push_json_quoted_utf16(&mut out, &s);
        }
        (Some(p), None) => out.extend(p),
        (None, Some(s)) => push_json_quoted_utf16(&mut out, &s),
        (None, None) => {}
    }
    out
}

/// Formats the agent name label (`petname` + quoted `"selfName"`, omitting duplicate `selfName`).
#[must_use]
pub fn format_names(petname: Option<&str>, self_name: Option<&str>) -> String {
    let pet_u16 = petname
        .and_then(parse_display_name)
        .map(|s| s.encode_utf16().collect::<Vec<u16>>());
    let self_u16 = self_name
        .and_then(parse_display_name)
        .map(|s| s.encode_utf16().collect::<Vec<u16>>());
    String::from_utf16_lossy(&format_names_utf16(pet_u16.as_deref(), self_u16.as_deref()))
}

/// Formats `[petname] ["selfName"] shortId` in UTF-16 code units.
#[must_use]
pub fn format_display_name_utf16(
    petname: Option<&[u16]>,
    self_name: Option<&[u16]>,
    id: &[u16],
) -> Vec<u16> {
    let mut out = format_names_utf16(petname, self_name);
    let sid = short_id_utf16(id);
    if out.is_empty() {
        return sid;
    }
    out.push(0x0020);
    out.extend(sid);
    out
}

/// Formats `[petname] ["selfName"] shortId` from UTF-8 inputs.
#[must_use]
pub fn format_display_name(petname: Option<&str>, self_name: Option<&str>, id: &str) -> String {
    let names = format_names(petname, self_name);
    let sid = short_id(id);
    if names.is_empty() {
        sid
    } else {
        format!("{names} {sid}")
    }
}
