//! Self display name claims (`name-claim.ts`), preserving exact ECMAScript JSON
//! formatting, lone-surrogate escaping, and self-certifying signature checks.

use agent_comms_types::parse_display_name_utf16;
use wire_mesh_kernel::domain::identity_key::{ed25519_public_key, es256_public_key};
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::ports::{Clock, CoreError, Identity};
use wire_mesh_kernel::wire::identity::IdentityKey;

use crate::display_name::json_quote_utf16_to_utf8;
use crate::ordered_json::{base64_decode_lenient, base64url_encode};

/// Domain separator signed inside every name claim payload.
pub const NAME_CLAIM_CONTEXT: &str = "agent-comms/name-claim/v1";

/// Maximum accepted claim text length in UTF-16 code units.
pub const MAX_NAME_CLAIM_LENGTH: usize = 2048;

/// Formats a finite `f64` identically to ECMAScript `Number.prototype.toString()` /
/// `JSON.stringify` (`trilean_json_shape::Value::Number`).
#[must_use]
pub fn format_ecma_number(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_owned();
    }
    trilean_json_shape::Value::Number(value).to_string()
}

/// Computes the exact signed UTF-8 JSON bytes
/// `JSON.stringify(["agent-comms/name-claim/v1", subject, name, expires])`
/// from UTF-16 code-unit slices.
#[must_use]
pub fn name_claim_signed_bytes_utf16(
    subject_utf16: &[u16],
    name_utf16: &[u16],
    expires: f64,
) -> Vec<u8> {
    let ctx = json_quote_utf16_to_utf8(&NAME_CLAIM_CONTEXT.encode_utf16().collect::<Vec<_>>());
    let subject_q = json_quote_utf16_to_utf8(subject_utf16);
    let name_q = json_quote_utf16_to_utf8(name_utf16);
    let expires_s = format_ecma_number(expires);
    format!("[{ctx},{subject_q},{name_q},{expires_s}]").into_bytes()
}

/// Computes the signed bytes for UTF-8 inputs.
#[must_use]
pub fn name_claim_signed_bytes(subject: &str, name: &str, expires: f64) -> Vec<u8> {
    let s_u16: Vec<u16> = subject.encode_utf16().collect();
    let n_u16: Vec<u16> = name.encode_utf16().collect();
    name_claim_signed_bytes_utf16(&s_u16, &n_u16, expires)
}

/// Encodes a signed name-claim envelope in the exact JSON key order
/// `{subject,name,expires,alg,publicKey,signature}` and base64url-encodes it.
#[must_use]
pub fn finish_name_claim_mint_utf16(
    subject_utf16: &[u16],
    name_utf16: &[u16],
    expires: f64,
    alg: i64,
    public_key: &[u8],
    signature: &[u8],
) -> String {
    let subject_q = json_quote_utf16_to_utf8(subject_utf16);
    let name_q = json_quote_utf16_to_utf8(name_utf16);
    let expires_s = format_ecma_number(expires);
    let alg_s = alg.to_string();
    let pk_q = json_quote_utf16_to_utf8(
        &base64url_encode(public_key)
            .encode_utf16()
            .collect::<Vec<_>>(),
    );
    let sig_q = json_quote_utf16_to_utf8(
        &base64url_encode(signature)
            .encode_utf16()
            .collect::<Vec<_>>(),
    );
    let json = format!(
        "{{\"subject\":{subject_q},\"name\":{name_q},\"expires\":{expires_s},\"alg\":{alg_s},\"publicKey\":{pk_q},\"signature\":{sig_q}}}"
    );
    base64url_encode(json.as_bytes())
}

/// Mints a fresh self display name claim using `issuer`.
///
/// # Errors
///
/// Returns `CoreError` if signing fails.
pub async fn mint_name_claim(
    issuer: &dyn Identity,
    clock: &dyn Clock,
    name: &str,
    lifetime_ms: u64,
) -> Result<String, CoreError> {
    let subject = device_id_to_hex(issuer.device_id());
    let subject_u16: Vec<u16> = subject.encode_utf16().collect();
    let name_u16: Vec<u16> = name.encode_utf16().collect();
    let expires = (clock.now_unix_ms() + lifetime_ms) as f64;
    let payload = name_claim_signed_bytes_utf16(&subject_u16, &name_u16, expires);
    let sig = issuer.sign(&payload).await?;
    Ok(finish_name_claim_mint_utf16(
        &subject_u16,
        &name_u16,
        expires,
        issuer.identity_key().alg,
        &issuer.identity_key().public_key,
        &sig,
    ))
}

/// Verdict returned by [`verify_name_claim`].
#[derive(Debug, Clone, PartialEq)]
pub enum NameClaimVerdict {
    Valid { name_utf16: Vec<u16>, expires: f64 },
    Invalid(&'static str),
}

impl NameClaimVerdict {
    #[must_use]
    pub fn lossy_name(&self) -> Option<String> {
        match self {
            Self::Valid { name_utf16, .. } => Some(String::from_utf16_lossy(name_utf16)),
            Self::Invalid(_) => None,
        }
    }
}

/// Verifies a self display name claim against `subject` at `clock_now_ms`.
pub async fn verify_name_claim(
    claim: &str,
    subject: &str,
    identity: &dyn Identity,
    clock_now_ms: f64,
) -> NameClaimVerdict {
    if claim.encode_utf16().count() > MAX_NAME_CLAIM_LENGTH {
        return NameClaimVerdict::Invalid("too_long");
    }
    let decoded_bytes = base64_decode_lenient(claim);
    let decoded_str = String::from_utf8_lossy(&decoded_bytes);
    let Some(parsed) = parse_name_claim_wire(&decoded_str) else {
        return NameClaimVerdict::Invalid("not_a_claim");
    };

    let expected_subject: Vec<u16> = subject.to_lowercase().encode_utf16().collect();
    if parsed.subject_utf16 != expected_subject {
        return NameClaimVerdict::Invalid("wrong_subject");
    }
    if parsed.expires <= clock_now_ms {
        return NameClaimVerdict::Invalid("expired");
    }
    let Some(cleaned_name) = parse_display_name_utf16(&parsed.name_utf16) else {
        return NameClaimVerdict::Invalid("unusable_name");
    };
    if cleaned_name != parsed.name_utf16 {
        return NameClaimVerdict::Invalid("unusable_name");
    }

    let pk_str = String::from_utf16_lossy(&parsed.public_key_utf16);
    let public_key = base64_decode_lenient(&pk_str);
    let key_owner = device_id_to_hex(&identity.derive_device_id(&public_key));
    let subject_lower = subject.to_lowercase();
    if key_owner != subject_lower {
        return NameClaimVerdict::Invalid("wrong_key");
    }

    // Validate algorithm and public-key encoding before signature verification so unsupported
    // algorithms or corrupt public keys report `unusable_key` (matching WebCrypto importKey).
    if parsed.alg.fract() != 0.0 || parsed.alg < (i64::MIN as f64) || parsed.alg > (i64::MAX as f64)
    {
        return NameClaimVerdict::Invalid("unusable_key");
    }
    let alg = parsed.alg as i64;
    let key_valid = match alg {
        IdentityKey::ALG_ES256 => es256_public_key(&public_key).is_ok(),
        IdentityKey::ALG_ED25519 => ed25519_public_key(&public_key).is_ok(),
        _ => false,
    };
    if !key_valid {
        return NameClaimVerdict::Invalid("unusable_key");
    }

    let sig_str = String::from_utf16_lossy(&parsed.signature_utf16);
    let signature = base64_decode_lenient(&sig_str);
    let signed_bytes =
        name_claim_signed_bytes_utf16(&parsed.subject_utf16, &parsed.name_utf16, parsed.expires);
    let verified = identity
        .verify(&IdentityKey { alg, public_key }, &signed_bytes, &signature)
        .await;
    match verified {
        Ok(true) => NameClaimVerdict::Valid {
            name_utf16: parsed.name_utf16,
            expires: parsed.expires,
        },
        Ok(false) => NameClaimVerdict::Invalid("bad_signature"),
        Err(CoreError::Crypto(msg)) if msg.contains("signature") => {
            NameClaimVerdict::Invalid("bad_signature")
        }
        Err(_) => NameClaimVerdict::Invalid("unusable_key"),
    }
}

// ---------------------------------------------------------------------------
// Minimal RFC 8259 JSON parser preserving UTF-16 code units (including lone
// surrogates from \uXXXX) for `name-claim` wire objects.
// ---------------------------------------------------------------------------

struct ParsedNameClaimWire {
    subject_utf16: Vec<u16>,
    name_utf16: Vec<u16>,
    expires: f64,
    alg: f64,
    public_key_utf16: Vec<u16>,
    signature_utf16: Vec<u16>,
}

enum MiniJsonVal {
    NullOrBool,
    Number(f64),
    StringUtf16(Vec<u16>),
    Container,
}

fn parse_name_claim_wire(input: &str) -> Option<ParsedNameClaimWire> {
    let mut parser = JsonScanner::new(input);
    parser.skip_ws();
    if parser.next_byte()? != b'{' {
        return None;
    }
    parser.skip_ws();

    let mut subject: Option<Vec<u16>> = None;
    let mut name: Option<Vec<u16>> = None;
    let mut expires: Option<f64> = None;
    let mut alg: Option<f64> = None;
    let mut public_key: Option<Vec<u16>> = None;
    let mut signature: Option<Vec<u16>> = None;

    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    loop {
        parser.skip_ws();
        let key_units = parser.parse_string_utf16()?;
        let key = String::from_utf16(&key_units).ok();
        parser.skip_ws();
        if parser.next_byte()? != b':' {
            return None;
        }
        parser.skip_ws();
        let val = parser.parse_value()?;
        if let Some(k) = key.as_deref() {
            match (k, val) {
                ("subject", MiniJsonVal::StringUtf16(s)) => subject = Some(s),
                ("subject", _) => return None,
                ("name", MiniJsonVal::StringUtf16(s)) => name = Some(s),
                ("name", _) => return None,
                ("expires", MiniJsonVal::Number(n)) => expires = Some(n),
                ("expires", _) => return None,
                ("alg", MiniJsonVal::Number(n)) => alg = Some(n),
                ("alg", _) => return None,
                ("publicKey", MiniJsonVal::StringUtf16(s)) => public_key = Some(s),
                ("publicKey", _) => return None,
                ("signature", MiniJsonVal::StringUtf16(s)) => signature = Some(s),
                ("signature", _) => return None,
                _ => {}
            }
        }
        parser.skip_ws();
        match parser.next_byte()? {
            b',' => {}
            b'}' => break,
            _ => return None,
        }
    }
    parser.skip_ws();
    if !parser.is_eof() {
        return None;
    }

    Some(ParsedNameClaimWire {
        subject_utf16: subject?,
        name_utf16: name?,
        expires: expires?,
        alg: alg?,
        public_key_utf16: public_key?,
        signature_utf16: signature?,
    })
}

struct JsonScanner<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonScanner<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek_byte() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_string_utf16(&mut self) -> Option<Vec<u16>> {
        if self.next_byte()? != b'"' {
            return None;
        }
        let mut out = Vec::new();
        while !self.is_eof() {
            let b = self.bytes[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                0x00..=0x1F => return None,
                b'\\' => {
                    self.pos += 1;
                    let esc = self.next_byte()?;
                    match esc {
                        b'"' => out.push(u16::from(b'"')),
                        b'\\' => out.push(u16::from(b'\\')),
                        b'/' => out.push(u16::from(b'/')),
                        b'b' => out.push(0x0008),
                        b'f' => out.push(0x000C),
                        b'n' => out.push(0x000A),
                        b'r' => out.push(0x000D),
                        b't' => out.push(0x0009),
                        b'u' => {
                            let hex = self.src.get(self.pos..self.pos + 4)?;
                            if hex.len() != 4 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                                return None;
                            }
                            let unit = u16::from_str_radix(hex, 16).ok()?;
                            self.pos += 4;
                            out.push(unit);
                        }
                        _ => return None,
                    }
                }
                _ => {
                    let ch = self.src[self.pos..].chars().next()?;
                    self.pos += ch.len_utf8();
                    let mut buf = [0u16; 2];
                    out.extend_from_slice(ch.encode_utf16(&mut buf));
                }
            }
        }
        None
    }

    fn parse_number(&mut self) -> Option<f64> {
        let start = self.pos;
        if self.peek_byte() == Some(b'-') {
            self.pos += 1;
        }
        match self.next_byte()? {
            b'0' => {}
            b'1'..=b'9' => {
                while self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        if self.peek_byte() == Some(b'.') {
            self.pos += 1;
            if !self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            while self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            while self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let slice = &self.src[start..self.pos];
        let num: f64 = serde_json::from_str(slice).ok()?;
        num.is_finite().then_some(num)
    }

    fn parse_value(&mut self) -> Option<MiniJsonVal> {
        self.skip_ws();
        match self.peek_byte()? {
            b'"' => self.parse_string_utf16().map(MiniJsonVal::StringUtf16),
            b'{' => self.skip_object().map(|()| MiniJsonVal::Container),
            b'[' => self.skip_array().map(|()| MiniJsonVal::Container),
            b't' => {
                if self.src[self.pos..].starts_with("true") {
                    self.pos += 4;
                    Some(MiniJsonVal::NullOrBool)
                } else {
                    None
                }
            }
            b'f' => {
                if self.src[self.pos..].starts_with("false") {
                    self.pos += 5;
                    Some(MiniJsonVal::NullOrBool)
                } else {
                    None
                }
            }
            b'n' => {
                if self.src[self.pos..].starts_with("null") {
                    self.pos += 4;
                    Some(MiniJsonVal::NullOrBool)
                } else {
                    None
                }
            }
            b'-' | b'0'..=b'9' => self.parse_number().map(MiniJsonVal::Number),
            _ => None,
        }
    }

    fn skip_array(&mut self) -> Option<()> {
        if self.next_byte()? != b'[' {
            return None;
        }
        self.skip_ws();
        if self.peek_byte() == Some(b']') {
            self.pos += 1;
            return Some(());
        }
        loop {
            self.skip_ws();
            self.parse_value()?;
            self.skip_ws();
            match self.next_byte()? {
                b',' => {}
                b']' => return Some(()),
                _ => return None,
            }
        }
    }

    fn skip_object(&mut self) -> Option<()> {
        if self.next_byte()? != b'{' {
            return None;
        }
        self.skip_ws();
        if self.peek_byte() == Some(b'}') {
            self.pos += 1;
            return Some(());
        }
        loop {
            self.skip_ws();
            self.parse_string_utf16()?;
            self.skip_ws();
            if self.next_byte()? != b':' {
                return None;
            }
            self.skip_ws();
            self.parse_value()?;
            self.skip_ws();
            match self.next_byte()? {
                b',' => {}
                b'}' => return Some(()),
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire_mesh_bridge::{FixedClock, VerifierIdentity, block_on_ready};
    use wire_mesh_kernel::adapters::NodeIdentity;

    const NOW_MS: u64 = 1_893_456_000_000;
    const TTL_MS: u64 = 60_000;

    fn edit_wire_json(
        claim: &str,
        patch: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) -> String {
        let bytes = base64_decode_lenient(claim);
        let mut obj: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(&bytes).unwrap();
        patch(&mut obj);
        base64url_encode(serde_json::to_string(&obj).unwrap().as_bytes())
    }

    #[test]
    fn mints_and_verifies_name_claim_and_all_failure_reasons() {
        let machine = NodeIdentity::generate_es256();
        let other = NodeIdentity::generate_es256();
        let verifier = NodeIdentity::generate_es256();
        let verifier_port =
            VerifierIdentity::new(*verifier.device_id(), verifier.identity_key().clone());
        let subject = device_id_to_hex(machine.device_id());
        let clock = FixedClock(NOW_MS);

        let claim = block_on_ready(mint_name_claim(&machine, &clock, "joe-mbp", TTL_MS))
            .unwrap()
            .unwrap();
        let ok = block_on_ready(verify_name_claim(
            &claim,
            &subject,
            &verifier_port,
            NOW_MS as f64,
        ))
        .unwrap();
        assert_eq!(ok.lossy_name().as_deref(), Some("joe-mbp"));

        // Wrong subject
        let other_hex = device_id_to_hex(other.device_id());
        assert_eq!(
            block_on_ready(verify_name_claim(
                &claim,
                &other_hex,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("wrong_subject")
        );

        // Relabelled subject => wrong_key
        let relabelled = edit_wire_json(&claim, |m| {
            m.insert(
                "subject".into(),
                serde_json::Value::String(other_hex.clone()),
            );
        });
        assert_eq!(
            block_on_ready(verify_name_claim(
                &relabelled,
                &other_hex,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("wrong_key")
        );

        // Tampered name => bad_signature
        let renamed = edit_wire_json(&claim, |m| {
            m.insert(
                "name".into(),
                serde_json::Value::String("someone-else".into()),
            );
        });
        assert_eq!(
            block_on_ready(verify_name_claim(
                &renamed,
                &subject,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("bad_signature")
        );

        // Truncated signature => bad_signature (not unusable_key)
        let bad_sig = edit_wire_json(&claim, |m| {
            m.insert("signature".into(), serde_json::Value::String("AQID".into()));
        });
        assert_eq!(
            block_on_ready(verify_name_claim(
                &bad_sig,
                &subject,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("bad_signature")
        );

        // Unsupported alg => unusable_key
        let bad_alg = edit_wire_json(&claim, |m| {
            m.insert("alg".into(), serde_json::Value::from(-99));
        });
        assert_eq!(
            block_on_ready(verify_name_claim(
                &bad_alg,
                &subject,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("unusable_key")
        );

        // Expired
        assert_eq!(
            block_on_ready(verify_name_claim(
                &claim,
                &subject,
                &verifier_port,
                (NOW_MS + TTL_MS + 1) as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("expired")
        );

        // Control chars => unusable_name
        let evil = block_on_ready(mint_name_claim(&machine, &clock, "evil\u{001b}[2J", TTL_MS))
            .unwrap()
            .unwrap();
        assert_eq!(
            block_on_ready(verify_name_claim(
                &evil,
                &subject,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("unusable_name")
        );

        // Too long and not a claim
        assert_eq!(
            block_on_ready(verify_name_claim(
                &"a".repeat(MAX_NAME_CLAIM_LENGTH + 1),
                &subject,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("too_long")
        );
        assert_eq!(
            block_on_ready(verify_name_claim(
                "not a claim",
                &subject,
                &verifier_port,
                NOW_MS as f64
            ))
            .unwrap(),
            NameClaimVerdict::Invalid("not_a_claim")
        );
    }

    #[test]
    fn lone_surrogate_and_ecma_number_match_js_json_stringify() {
        let name_u16 = [b'a' as u16, 0xD800, b'b' as u16];
        let subject_u16: Vec<u16> = "0".repeat(64).encode_utf16().collect();
        let bytes = name_claim_signed_bytes_utf16(&subject_u16, &name_u16, 1_893_456_000_000.5);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains(r#""a\ud800b""#));
        assert!(text.ends_with("1893456000000.5]"));
    }
}
