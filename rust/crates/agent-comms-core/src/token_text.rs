//! Compact, single-line text representation (`base64url(JSON)`) of capability tokens
//! so tokens can be pasted in messages and parsed back cleanly.

use agent_comms_types::{CODE_INVALID_TOKEN, CommsError};
use wire_mesh_kernel::wire::tokens::CoseSign1;

use crate::identity_store::{
    CapabilityTokenData, SerializedCapabilityToken, deserialize_token,
    is_serialized_capability_token, serialize_token,
};
use crate::ordered_json::{base64_decode_lenient, base64url_encode, parse_json_ordered};
use crate::wire_mesh_bridge::{cose_sign1_from_token_data, token_data_from_cose_sign1};

/// Trims leading and trailing ECMAScript whitespace (`String.prototype.trim`).
fn trim_ecmascript(input: &str) -> &str {
    input.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{FEFF}')
}

/// Encodes a [`CapabilityTokenData`] as a single whitespace-free base64url line.
#[must_use]
pub fn encode_token_text(token: &CapabilityTokenData) -> String {
    let serialized = serialize_token(token);
    let json =
        serde_json::to_string(&serialized.to_json_value()).unwrap_or_else(|_| "[]".to_owned());
    base64url_encode(json.as_bytes())
}

/// Encodes a [`CoseSign1`] token as a single whitespace-free base64url line.
#[must_use]
pub fn encode_cose_token_text(token: &CoseSign1) -> String {
    encode_token_text(&token_data_from_cose_sign1(token))
}

/// Decodes a token text line back into [`CapabilityTokenData`].
///
/// # Errors
///
/// Returns `CommsError` with code `INVALID_TOKEN` if the input does not decode to a valid
/// serialized capability-token tuple.
pub fn decode_token_text(text: &str) -> Result<CapabilityTokenData, CommsError> {
    let trimmed = trim_ecmascript(text);
    let decoded_bytes = base64_decode_lenient(trimmed);
    let decoded_str = String::from_utf8_lossy(&decoded_bytes);
    let parsed = parse_json_ordered(&decoded_str)
        .map_err(|_| CommsError::new("Text is not a valid capability token", CODE_INVALID_TOKEN))?;
    if !is_serialized_capability_token(&parsed) {
        return Err(CommsError::new(
            "Text is not a valid capability token",
            CODE_INVALID_TOKEN,
        ));
    }
    let Some(serialized) = SerializedCapabilityToken::from_json_value(&parsed) else {
        return Err(CommsError::new(
            "Text is not a valid capability token",
            CODE_INVALID_TOKEN,
        ));
    };
    Ok(deserialize_token(&serialized))
}

/// Decodes a token text line directly into a `wire_mesh_wire` [`CoseSign1`].
///
/// # Errors
///
/// Returns `CommsError` with code `INVALID_TOKEN` if the input does not decode cleanly.
pub fn decode_cose_token_text(text: &str) -> Result<CoseSign1, CommsError> {
    decode_token_text(text).map(|data| cose_sign1_from_token_data(&data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_token() -> CapabilityTokenData {
        CapabilityTokenData {
            protected_header: b"protected".to_vec(),
            alg: None,
            kid: Some(b"key-id".to_vec()),
            payload: Some(b"payload".to_vec()),
            signature: b"signature".to_vec(),
        }
    }

    #[test]
    fn round_trips_a_token_with_and_without_payload() {
        let tok = sample_token();
        let encoded = encode_token_text(&tok);
        assert!(!encoded.contains(char::is_whitespace));
        assert_eq!(decode_token_text(&encoded).expect("decode"), tok);
        assert_eq!(
            decode_token_text(&format!("  {encoded}\n")).expect("trimmed decode"),
            tok
        );

        let detached = CapabilityTokenData {
            payload: None,
            kid: None,
            ..tok
        };
        let encoded_detached = encode_token_text(&detached);
        assert_eq!(
            decode_token_text(&encoded_detached).expect("detached decode"),
            detached
        );
    }

    #[test]
    fn rejects_invalid_token_texts() {
        let tok = sample_token();
        let truncated = &encode_token_text(&tok)[..10];
        for bad in ["", "not a token", "e30", truncated] {
            let err = decode_token_text(bad).expect_err("should reject");
            assert_eq!(err.code, CODE_INVALID_TOKEN);
            assert!(err.message.contains("not a valid capability token"));
        }
    }
}
