//! Shared domain errors, schema validation issues, and display-name requirements.

use std::fmt;

use trilean_json_shape::PathSegment;

/// Maximum length of a display name in UTF-16 code units, matching JavaScript's `String.length`.
pub const MAX_DISPLAY_NAME_LENGTH: usize = 64;

pub const CODE_INVALID_NAME: &str = "INVALID_NAME";
pub const CODE_AGENT_NOT_FOUND: &str = "AGENT_NOT_FOUND";
pub const CODE_ROOM_EXISTS: &str = "ROOM_EXISTS";
pub const CODE_ROOM_NOT_FOUND: &str = "ROOM_NOT_FOUND";
pub const CODE_NOT_INVITED: &str = "NOT_INVITED";
pub const CODE_NOT_OWNER: &str = "NOT_OWNER";
pub const CODE_NOT_MEMBER: &str = "NOT_MEMBER";
pub const CODE_INVALID_POLICY: &str = "INVALID_POLICY";
pub const CODE_AMBIGUOUS_ROOM_NAME: &str = "AMBIGUOUS_ROOM_NAME";
pub const CODE_WEAK_PASSPHRASE: &str = "WEAK_PASSPHRASE";
pub const CODE_INVALID_BUNDLE: &str = "INVALID_BUNDLE";
pub const CODE_WRONG_PASSPHRASE: &str = "WRONG_PASSPHRASE";
pub const CODE_INVALID_TOKEN: &str = "INVALID_TOKEN";
pub const CODE_MINT_FAILED: &str = "MINT_FAILED";
pub const CODE_NOT_PENDING: &str = "NOT_PENDING";
pub const CODE_INVITE_TTL_TOO_LONG: &str = "INVITE_TTL_TOO_LONG";
pub const CODE_INVITE_REFUSED: &str = "INVITE_REFUSED";
pub const CODE_MESSAGE_TOO_LARGE: &str = "MESSAGE_TOO_LARGE";
pub const CODE_NOT_SUPPORTED: &str = "NOT_SUPPORTED";

/// Domain error raised by agent-comms operations; `code` stays an open string so peer-returned codes pass through unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommsError {
    pub message: String,
    pub code: String,
}

impl CommsError {
    #[must_use]
    pub fn new(message: impl Into<String>, code: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: code.into(),
        }
    }
}

impl fmt::Display for CommsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CommsError {}

/// One validation problem reported by a schema check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaIssue {
    pub path: Vec<PathSegment>,
    pub code: String,
    pub message: String,
}

/// Raised by `build_action` when `MCP_TOOL_PARAMS` validation rejects its input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidToolParamsError {
    pub issues: Vec<SchemaIssue>,
    pub message: String,
}

impl InvalidToolParamsError {
    #[must_use]
    pub fn new(issues: Vec<SchemaIssue>) -> Self {
        let formatted: Vec<String> = issues
            .iter()
            .map(|issue| {
                let path = if issue.path.is_empty() {
                    "(root)".to_owned()
                } else {
                    issue
                        .path
                        .iter()
                        .map(|segment| match segment {
                            PathSegment::Key(key) => key.clone(),
                            PathSegment::Index(index) => index.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(".")
                };
                format!("{path}: {}", issue.message)
            })
            .collect();
        let message = format!("Invalid parameters: {}", formatted.join("; "));
        Self { issues, message }
    }
}

impl fmt::Display for InvalidToolParamsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InvalidToolParamsError {}

const LAST_C0_CONTROL: u32 = 0x1f;
const DEL: u32 = 0x7f;
const LAST_C1_CONTROL: u32 = 0x9f;

const fn is_control_code(code: u32) -> bool {
    code <= LAST_C0_CONTROL || (code >= DEL && code <= LAST_C1_CONTROL)
}

/// Validates and normalises a display name represented as UTF-16 code units, matching JavaScript's `trim()`, `.length`, and `for..of` code-point rules.
#[must_use]
pub fn parse_display_name_utf16(raw: &[u16]) -> Option<Vec<u16>> {
    // ECMAScript String.prototype.trim removes WhiteSpace and LineTerminator code points;
    // since surrogates are not whitespace, trimming leading/trailing BMP whitespace & UTF-16 is identical.
    let trimmed = trim_ecmascript_utf16(raw);
    if trimmed.is_empty() || trimmed.len() > MAX_DISPLAY_NAME_LENGTH {
        return None;
    }
    // Check C0 / DEL / C1 controls. Control characters are all in the BMP (< 0x100), so checking single u16 units is exact.
    if trimmed.iter().any(|&unit| is_control_code(u32::from(unit))) {
        return None;
    }
    Some(trimmed.to_vec())
}

/// Validates and trims `raw` into a display name (1..=64 UTF-16 code units, free of C0/DEL/C1 control characters).
#[must_use]
pub fn parse_display_name(raw: &str) -> Option<String> {
    let units: Vec<u16> = raw.encode_utf16().collect();
    let parsed = parse_display_name_utf16(&units)?;
    String::from_utf16(&parsed).ok()
}

/// Returns `raw` trimmed when valid as a display name, or raises `INVALID_NAME` naming `what`.
///
/// # Errors
///
/// Returns [`CommsError`] with code `INVALID_NAME` if empty, over 64 UTF-16 code units, or containing control characters.
pub fn require_display_name(raw: &str, what: &str) -> Result<String, CommsError> {
    parse_display_name(raw).ok_or_else(|| {
        CommsError::new(
            format!(
                "{what} must be non-empty, at most {MAX_DISPLAY_NAME_LENGTH} characters, and free of control characters."
            ),
            CODE_INVALID_NAME,
        )
    })
}

/// Validates an agent's self-asserted name (`require_display_name` with `"An agent name"`).
///
/// # Errors
///
/// Returns [`CommsError`] with code `INVALID_NAME` if invalid.
pub fn require_agent_name(raw: &str) -> Result<String, CommsError> {
    require_display_name(raw, "An agent name")
}

fn is_ecmascript_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x0009 // TAB
            | 0x000A // LF
            | 0x000B // VT
            | 0x000C // FF
            | 0x000D // CR
            | 0x0020 // SPACE
            | 0x00A0 // NBSP
            | 0x1680
            | 0x2000
            ..=0x200A
            | 0x2028 // LS
            | 0x2029 // PS
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF // BOM
    )
}

fn trim_ecmascript_utf16(mut units: &[u16]) -> &[u16] {
    while let Some(&first) = units.first() {
        if is_ecmascript_whitespace(first) {
            units = &units[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = units.last() {
        if is_ecmascript_whitespace(last) {
            units = &units[..units.len() - 1];
        } else {
            break;
        }
    }
    units
}
