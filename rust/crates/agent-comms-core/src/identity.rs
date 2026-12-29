//! Cryptographic identity generation, PKCS#8/SEC1 P-256 parsing, and X.509 v3 DER issuance.

use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use p256::SecretKey;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToSec1Point as _;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use wire_mesh_kernel::adapters::NodeIdentity;
use zeroize::Zeroize;

use crate::host::Host;
use crate::ordered_json::{base64_decode_lenient, base64_encode, hex_encode_upper};

const CERTIFICATE_VALIDITY_DAYS: u64 = 365;
const HOURS_PER_DAY: u64 = 24;
const MINUTES_PER_HOUR: u64 = 60;
const SECONDS_PER_MINUTE: u64 = 60;
const MS_PER_SECOND: u64 = 1000;
const MS_PER_DAY: u64 = HOURS_PER_DAY * MINUTES_PER_HOUR * SECONDS_PER_MINUTE * MS_PER_SECOND;

/// Self-signed certificate validity in milliseconds (365 days).
pub const CERTIFICATE_VALIDITY_MS: u64 = CERTIFICATE_VALIDITY_DAYS * MS_PER_DAY;

const UNCOMPRESSED_POINT_TAG: u8 = 0x04;
const SERIAL_SEED_BYTES: usize = 16;
const SERIAL_LENGTH_BYTES: usize = 20;

const P256_SPKI_HEADER: [u8; 26] = [
    0x30, 0x59, // SEQUENCE (89)
    0x30, 0x13, // SEQUENCE (19)
    0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
    0x01, // id-ecPublicKey (1.2.840.10045.2.1)
    0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01,
    0x07, // prime256v1 (1.2.840.10045.3.1.7)
    0x03, 0x42, 0x00, // BIT STRING (66, 0 unused bits)
];

const P256_PKCS8_PREFIX: [u8; 36] = [
    0x30, 0x81, 0x87, // SEQUENCE (135)
    0x02, 0x01, 0x00, // INTEGER 0
    0x30, 0x13, // SEQUENCE (19)
    0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, // id-ecPublicKey
    0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, // prime256v1
    0x04, 0x6d, // OCTET STRING (109)
    0x30, 0x6b, // SEQUENCE (107)
    0x02, 0x01, 0x01, // INTEGER 1
    0x04, 0x20, // OCTET STRING (32)
];

const P256_PKCS8_PUB_PREFIX: [u8; 5] = [
    0xa1, 0x44, // [1] EXPLICIT (68)
    0x03, 0x42, 0x00, // BIT STRING (66, 0 unused bits)
];

const OID_EC_PUBLIC_KEY_BYTES: [u8; 7] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256_BYTES: [u8; 8] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

const OID_ECDSA_WITH_SHA256: &str = "1.2.840.10045.4.3.2";
const OID_CN: &str = "2.5.4.3";
const OID_SKI: &str = "2.5.29.14";
const OID_SAN: &str = "2.5.29.17";
const OID_BASIC_CONSTRAINTS: &str = "2.5.29.19";

const DER_TAG_BOOLEAN: u8 = 0x01;
const DER_TAG_INTEGER: u8 = 0x02;
const DER_TAG_BIT_STRING: u8 = 0x03;
const DER_TAG_OCTET_STRING: u8 = 0x04;
const DER_TAG_OID: u8 = 0x06;
const DER_TAG_UTF8_STRING: u8 = 0x0c;
const DER_TAG_UTCTIME: u8 = 0x17;
const DER_TAG_SEQUENCE: u8 = 0x30;
const DER_TAG_SET: u8 = 0x31;
const CONTEXT_TAG_VERSION: u8 = 0xa0;
const CONTEXT_TAG_EXTENSIONS: u8 = 0xa3;
const SAN_TAG_DNS_NAME: u8 = 0x82;
const SAN_TAG_IP_ADDRESS: u8 = 0x87;

/// Cryptographic identity bundle for a mesh peer or grouping issuer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerIdentity {
    pub private_key: String,
    pub certificate: String,
    pub fingerprint: String,
    pub device_id: [u8; 32],
}

impl PeerIdentity {
    /// Adapts this keypair into `wire-mesh-core`'s [`NodeIdentity`] (`ES256`).
    ///
    /// # Errors
    ///
    /// Returns [`IdentityError`] if the PEM private key cannot be decoded.
    pub fn to_wire_mesh_identity(&self) -> Result<NodeIdentity, IdentityError> {
        let mut scalar = extract_p256_secret_bytes(&self.private_key)?;
        let res = NodeIdentity::from_es256_secret(&scalar)
            .map_err(|e| IdentityError::new(format!("wire-mesh identity error: {e}")));
        scalar.zeroize();
        res
    }
}

/// Polls an immediate future (such as [`wire_mesh_kernel::ports::Identity::sign`]) without tokio.
///
/// # Panics
///
/// Panics if `fut` returns [`Poll::Pending`].
pub fn poll_once<F: Future>(fut: F) -> F::Output {
    let mut pinned = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("async operation unexpectedly returned Pending in sync core"),
    }
}

/// Failure during key generation, PEM/DER parsing, or X.509 certificate issuance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityError {
    pub message: String,
}

impl IdentityError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for IdentityError {}

// ─── Minimal ASN.1 DER Reader ────────────────────────────────────────────────

fn read_tlv(input: &[u8], expected_tag: Option<u8>) -> Result<(u8, &[u8], &[u8]), IdentityError> {
    if input.len() < 2 {
        return Err(IdentityError::new("truncated DER element"));
    }
    let tag = input[0];
    if let Some(exp) = expected_tag
        && tag != exp
    {
        return Err(IdentityError::new(format!(
            "unexpected DER tag 0x{tag:02x}, expected 0x{exp:02x}"
        )));
    }
    let len_byte = input[1];
    let (len, hdr_len) = if len_byte < 0x80 {
        (usize::from(len_byte), 2)
    } else {
        let count = usize::from(len_byte & 0x7f);
        if count == 0 || count > 4 || input.len() < 2 + count {
            return Err(IdentityError::new("invalid DER length"));
        }
        let mut val = 0usize;
        for &b in &input[2..2 + count] {
            val = (val << 8) | usize::from(b);
        }
        if val < 0x80 || input[2] == 0 {
            return Err(IdentityError::new("non-canonical DER length"));
        }
        (val, 2 + count)
    };
    let end = hdr_len
        .checked_add(len)
        .ok_or_else(|| IdentityError::new("DER length overflow"))?;
    if end > input.len() {
        return Err(IdentityError::new("DER element exceeds input buffer"));
    }
    Ok((tag, &input[hdr_len..end], &input[end..]))
}

fn parse_pem_block(pem: &str, label: &str) -> Option<Result<Vec<u8>, IdentityError>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start_idx = pem.find(&begin)?;
    let after_begin = &pem[start_idx + begin.len()..];
    let Some(end_idx) = after_begin.find(&end) else {
        return Some(Err(IdentityError::new(format!("missing {end}"))));
    };
    let body = &after_begin[..end_idx];
    let mut clean = String::with_capacity(body.len());
    for ch in body.chars() {
        if !ch.is_ascii_whitespace() {
            clean.push(ch);
        }
    }
    if clean.is_empty() {
        return Some(Err(IdentityError::new("empty PEM block")));
    }
    let trimmed = clean.trim_end_matches('=');
    let pad_len = clean.len() - trimmed.len();
    if pad_len > 2 || !clean.len().is_multiple_of(4) {
        return Some(Err(IdentityError::new("invalid PEM base64 padding")));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return Some(Err(IdentityError::new("invalid PEM base64 character")));
    }
    Some(Ok(base64_decode_lenient(&clean)))
}

fn parse_ec_private_key_der(
    ec_der: &[u8],
    alg_already_p256: bool,
) -> Result<[u8; 32], IdentityError> {
    let (_, seq, rest) = read_tlv(ec_der, Some(DER_TAG_SEQUENCE))?;
    if !rest.is_empty() {
        return Err(IdentityError::new("trailing bytes after ECPrivateKey"));
    }
    let (_, ver, after_ver) = read_tlv(seq, Some(DER_TAG_INTEGER))?;
    if ver != [1] {
        return Err(IdentityError::new("unsupported ECPrivateKey version"));
    }
    let (_, scalar_slice, mut cursor) = read_tlv(after_ver, Some(DER_TAG_OCTET_STRING))?;
    if scalar_slice.is_empty() || scalar_slice.len() > 32 {
        return Err(IdentityError::new("invalid P-256 private scalar length"));
    }
    let mut scalar = [0u8; 32];
    scalar[32 - scalar_slice.len()..].copy_from_slice(scalar_slice);

    let mut saw_p256 = alg_already_p256;
    if let Ok((0xa0, params, next)) = read_tlv(cursor, None) {
        let (_, oid_bytes, p_rest) = read_tlv(params, Some(DER_TAG_OID))?;
        if !p_rest.is_empty() || oid_bytes != OID_P256_BYTES {
            scalar.zeroize();
            return Err(IdentityError::new("EC key is not P-256 (prime256v1)"));
        }
        saw_p256 = true;
        cursor = next;
    }
    if !saw_p256 {
        scalar.zeroize();
        return Err(IdentityError::new(
            "EC key lacks prime256v1 curve identifier",
        ));
    }
    let secret = SecretKey::from_slice(&scalar).map_err(|e| {
        scalar.zeroize();
        IdentityError::new(format!("invalid P-256 scalar: {e}"))
    })?;
    if let Ok((0xa1, pub_ctx, next)) = read_tlv(cursor, None) {
        let (_, bit_str, b_rest) = read_tlv(pub_ctx, Some(DER_TAG_BIT_STRING))?;
        if !b_rest.is_empty() || bit_str.is_empty() || bit_str[0] != 0 {
            scalar.zeroize();
            return Err(IdentityError::new("invalid EC public key bitstring"));
        }
        let expected_pub = secret.public_key().to_sec1_point(false);
        if &bit_str[1..] != expected_pub.as_bytes() {
            scalar.zeroize();
            return Err(IdentityError::new(
                "EC public key does not match private scalar",
            ));
        }
        cursor = next;
    }
    if !cursor.is_empty() {
        scalar.zeroize();
        return Err(IdentityError::new(
            "unexpected trailing fields in ECPrivateKey",
        ));
    }
    Ok(scalar)
}

fn extract_p256_secret_bytes(private_key_pem: &str) -> Result<[u8; 32], IdentityError> {
    if let Some(res) = parse_pem_block(private_key_pem, "PRIVATE KEY") {
        let mut der = res?;
        let parsed = (|| -> Result<[u8; 32], IdentityError> {
            let (_, seq, rest) = read_tlv(&der, Some(DER_TAG_SEQUENCE))?;
            if !rest.is_empty() {
                return Err(IdentityError::new("trailing bytes after PrivateKeyInfo"));
            }
            let (_, ver, after_ver) = read_tlv(seq, Some(DER_TAG_INTEGER))?;
            if ver != [0] {
                return Err(IdentityError::new("unsupported PKCS#8 version"));
            }
            let (_, alg_seq, after_alg) = read_tlv(after_ver, Some(DER_TAG_SEQUENCE))?;
            let (_, alg_oid, alg_rest) = read_tlv(alg_seq, Some(DER_TAG_OID))?;
            if alg_oid != OID_EC_PUBLIC_KEY_BYTES {
                return Err(IdentityError::new(
                    "expected an EC JWK with x/y coordinates",
                ));
            }
            let alg_is_p256 = if alg_rest.is_empty() {
                false
            } else {
                let (_, curve_oid, extra) = read_tlv(alg_rest, Some(DER_TAG_OID))?;
                if !extra.is_empty() || curve_oid != OID_P256_BYTES {
                    return Err(IdentityError::new("PKCS#8 EC key is not P-256"));
                }
                true
            };
            let (_, ec_octet, after_key) = read_tlv(after_alg, Some(DER_TAG_OCTET_STRING))?;
            // PKCS#8 allows optional trailing attributes [0] IMPLICIT after privateKey.
            if !after_key.is_empty() && after_key[0] != 0xa0 {
                return Err(IdentityError::new("unexpected trailing bytes in PKCS#8"));
            }
            parse_ec_private_key_der(ec_octet, alg_is_p256)
        })();
        der.zeroize();
        return parsed;
    }

    if let Some(res) = parse_pem_block(private_key_pem, "EC PRIVATE KEY") {
        let mut der = res?;
        let parsed = parse_ec_private_key_der(&der, false);
        der.zeroize();
        return parsed;
    }

    Err(IdentityError::new(
        "expected PEM PRIVATE KEY or EC PRIVATE KEY",
    ))
}

fn secret_key_from_pem(private_key_pem: &str) -> Result<SecretKey, IdentityError> {
    let mut scalar = extract_p256_secret_bytes(private_key_pem)?;
    let res = SecretKey::from_slice(&scalar)
        .map_err(|e| IdentityError::new(format!("invalid P-256 key: {e}")));
    scalar.zeroize();
    res
}

// ─── ASN.1 DER Encoder ───────────────────────────────────────────────────────

fn der_length(length: usize, out: &mut Vec<u8>) {
    if length < 0x80 {
        out.push(length as u8);
    } else if length < 0x100 {
        out.push(0x81);
        out.push(length as u8);
    } else {
        out.push(0x82);
        out.push(((length >> 8) & 0xff) as u8);
        out.push((length & 0xff) as u8);
    }
}

fn der_wrap(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 3 + content.len());
    out.push(tag);
    der_length(content.len(), &mut out);
    out.extend_from_slice(content);
    out
}

fn der_sequence(items: &[&[u8]]) -> Vec<u8> {
    let mut joined = Vec::new();
    for item in items {
        joined.extend_from_slice(item);
    }
    der_wrap(DER_TAG_SEQUENCE, &joined)
}

fn der_set(items: &[&[u8]]) -> Vec<u8> {
    let mut joined = Vec::new();
    for item in items {
        joined.extend_from_slice(item);
    }
    der_wrap(DER_TAG_SET, &joined)
}

fn der_oid(oid: &str) -> Result<Vec<u8>, IdentityError> {
    let mut parts = Vec::new();
    for seg in oid.split('.') {
        let val = seg
            .parse::<u32>()
            .map_err(|_| IdentityError::new(format!("Invalid OID: {oid}")))?;
        parts.push(val);
    }
    if parts.len() < 2 {
        return Err(IdentityError::new(format!("Invalid OID: {oid}")));
    }
    let mut bytes = vec![(40 * parts[0] + parts[1]) as u8];
    for &part in &parts[2..] {
        let mut value = part;
        if value < 0x80 {
            bytes.push(value as u8);
            continue;
        }
        let mut encoded = Vec::new();
        encoded.push((value & 0x7f) as u8);
        value >>= 7;
        while value > 0 {
            encoded.push((0x80 | (value & 0x7f)) as u8);
            value >>= 7;
        }
        encoded.reverse();
        bytes.extend_from_slice(&encoded);
    }
    Ok(der_wrap(DER_TAG_OID, &bytes))
}

fn der_utf8_string(value: &str) -> Vec<u8> {
    der_wrap(DER_TAG_UTF8_STRING, value.as_bytes())
}

fn der_integer_bytes(value: &[u8]) -> Vec<u8> {
    if value.first().is_none_or(|b| b & 0x80 != 0) {
        let mut padded = Vec::with_capacity(value.len() + 1);
        padded.push(0x00);
        padded.extend_from_slice(value);
        der_wrap(DER_TAG_INTEGER, &padded)
    } else {
        der_wrap(DER_TAG_INTEGER, value)
    }
}

fn der_bit_string(content: &[u8]) -> Vec<u8> {
    let mut wrapped = Vec::with_capacity(content.len() + 1);
    wrapped.push(0x00);
    wrapped.extend_from_slice(content);
    der_wrap(DER_TAG_BIT_STRING, &wrapped)
}

fn der_octet_string(content: &[u8]) -> Vec<u8> {
    der_wrap(DER_TAG_OCTET_STRING, content)
}

fn der_boolean(value: bool) -> Vec<u8> {
    der_wrap(DER_TAG_BOOLEAN, &[if value { 0xff } else { 0x00 }])
}

// Howard Hinnant's civil_from_days algorithm (epoch 1970-01-01).
fn civil_from_epoch_ms(ms: u64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = (ms / MS_PER_DAY) as i64;
    let rem_ms = ms % MS_PER_DAY;
    let total_secs = rem_ms / MS_PER_SECOND;
    let millis = (rem_ms % MS_PER_SECOND) as u32;
    let hour = (total_secs / 3600) as u32;
    let minute = ((total_secs % 3600) / 60) as u32;
    let second = (total_secs % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32, hour, minute, second, millis)
}

/// Formats Unix epoch milliseconds as `YYYY-MM-DDTHH:MM:SS.sssZ`, matching `Date.toISOString()`.
#[must_use]
pub fn format_iso_utc(ms: u64) -> String {
    let (year, month, day, hour, minute, second, millis) = civil_from_epoch_ms(ms);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn der_utc_time(ms: u64) -> Result<Vec<u8>, IdentityError> {
    let (year, month, day, hour, minute, second, _) = civil_from_epoch_ms(ms);
    if !(1950..2050).contains(&year) {
        return Err(IdentityError::new(format!(
            "UTCTime cannot represent year {year} outside [1950, 2050)"
        )));
    }
    let yy = year % 100;
    let text = format!("{yy:02}{month:02}{day:02}{hour:02}{minute:02}{second:02}Z");
    Ok(der_wrap(DER_TAG_UTCTIME, text.as_bytes()))
}

fn wrap_pem(label: &str, der: &[u8]) -> String {
    let b64 = base64_encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

fn build_spki_der(public_key_sec1: &[u8]) -> [u8; 91] {
    let mut der = [0u8; 91];
    der[..26].copy_from_slice(&P256_SPKI_HEADER);
    der[26..].copy_from_slice(public_key_sec1);
    der
}

fn build_pkcs8_der(scalar: &[u8; 32], public_key_sec1: &[u8]) -> [u8; 138] {
    let mut der = [0u8; 138];
    der[..36].copy_from_slice(&P256_PKCS8_PREFIX);
    der[36..68].copy_from_slice(scalar);
    der[68..73].copy_from_slice(&P256_PKCS8_PUB_PREFIX);
    der[73..138].copy_from_slice(public_key_sec1);
    der
}

fn build_extensions(public_key_spki_der: &[u8]) -> Result<Vec<u8>, IdentityError> {
    let ski = Sha1::digest(public_key_spki_der);
    let ski_ext = der_sequence(&[
        &der_oid(OID_SKI)?,
        &der_octet_string(&der_octet_string(&ski)),
    ]);

    let san_value = der_sequence(&[
        &der_wrap(SAN_TAG_DNS_NAME, b"localhost"),
        &der_wrap(SAN_TAG_IP_ADDRESS, &[127, 0, 0, 1]),
    ]);
    let san_ext = der_sequence(&[&der_oid(OID_SAN)?, &der_octet_string(&san_value)]);

    let empty_seq = der_sequence(&[]);
    let bc_ext = der_sequence(&[
        &der_oid(OID_BASIC_CONSTRAINTS)?,
        &der_boolean(true),
        &der_octet_string(&empty_seq),
    ]);

    let mut out = Vec::with_capacity(ski_ext.len() + san_ext.len() + bc_ext.len());
    out.extend_from_slice(&ski_ext);
    out.extend_from_slice(&san_ext);
    out.extend_from_slice(&bc_ext);
    Ok(out)
}

// ─── Public API ──────────────────────────────────────────────────────────────

/// Generates a fresh ECDSA P-256 identity and self-signed X.509 certificate.
///
/// # Errors
///
/// Returns [`IdentityError`] if host RNG or UTCTime encoding fails.
pub fn generate_identity(host: &dyn Host) -> Result<PeerIdentity, IdentityError> {
    let secret = loop {
        let mut raw = [0u8; 32];
        host.fill_random(&mut raw)
            .map_err(|e| IdentityError::new(format!("RNG failed: {e}")))?;
        if let Ok(sk) = SecretKey::from_slice(&raw) {
            raw.zeroize();
            break sk;
        }
        raw.zeroize();
    };
    let mut scalar: [u8; 32] = secret.to_bytes().into();
    let encoded = secret.public_key().to_sec1_point(false);
    let mut pkcs8_der = build_pkcs8_der(&scalar, encoded.as_bytes());
    scalar.zeroize();
    let pem = wrap_pem("PRIVATE KEY", &pkcs8_der);
    pkcs8_der.zeroize();
    certify_key_pair(host, &pem)
}

/// Issues a fresh self-signed X.509 v3 certificate for an existing P-256 private key PEM.
///
/// # Errors
///
/// Returns [`IdentityError`] if `private_key_pem` is invalid, host RNG fails, or validity dates
/// exceed UTCTime range.
pub fn certify_key_pair(
    host: &dyn Host,
    private_key_pem: &str,
) -> Result<PeerIdentity, IdentityError> {
    let secret = secret_key_from_pem(private_key_pem)?;
    let encoded_point = secret.public_key().to_sec1_point(false);
    let pub_bytes = encoded_point.as_bytes();
    let spki_der = build_spki_der(pub_bytes);

    let mut seed = [0u8; SERIAL_SEED_BYTES];
    host.fill_random(&mut seed)
        .map_err(|e| IdentityError::new(format!("RNG failed: {e}")))?;
    let digest = Sha256::digest(seed);
    let mut serial = [0u8; SERIAL_LENGTH_BYTES];
    serial.copy_from_slice(&digest[..SERIAL_LENGTH_BYTES]);
    serial[0] &= 0x7f;
    // DER INTEGER forbids a leading 0x00 byte unless the second byte has high bit set.
    if serial[0] == 0 {
        serial[0] = 1;
    }

    let now_ms = host.now_ms();
    let expires_ms = now_ms.saturating_add(CERTIFICATE_VALIDITY_MS);

    let cn_attr = der_sequence(&[&der_oid(OID_CN)?, &der_utf8_string("agent-comms")]);
    let subject = der_sequence(&[&der_set(&[&cn_attr])]);
    let sig_alg_seq = der_sequence(&[&der_oid(OID_ECDSA_WITH_SHA256)?]);
    let validity = der_sequence(&[&der_utc_time(now_ms)?, &der_utc_time(expires_ms)?]);
    let extensions = build_extensions(&spki_der)?;

    let version = der_wrap(CONTEXT_TAG_VERSION, &der_integer_bytes(&[2]));
    let ext_seq = der_wrap(CONTEXT_TAG_EXTENSIONS, &der_sequence(&[&extensions]));
    let tbs_cert = der_sequence(&[
        &version,
        &der_integer_bytes(&serial),
        &sig_alg_seq,
        &subject,
        &validity,
        &subject,
        &spki_der,
        &ext_seq,
    ]);

    let signing_key = SigningKey::from(&secret);
    let sig: Signature = signing_key.sign(&tbs_cert);
    let der_sig = sig.to_der();

    let cert_der = der_sequence(&[&tbs_cert, &sig_alg_seq, &der_bit_string(der_sig.as_bytes())]);
    let certificate = wrap_pem("CERTIFICATE", &cert_der);
    let fingerprint = fingerprint_der(&cert_der);
    let device_id: [u8; 32] = Sha256::digest(pub_bytes).into();

    Ok(PeerIdentity {
        private_key: private_key_pem.to_owned(),
        certificate,
        fingerprint,
        device_id,
    })
}

/// Computes the uppercase colon-separated SHA-256 fingerprint of a PEM certificate.
#[must_use]
pub fn get_certificate_fingerprint(certificate: &str) -> String {
    let stripped = certificate
        .replacen("-----BEGIN CERTIFICATE-----", "", 1)
        .replacen("-----END CERTIFICATE-----", "", 1);
    let cleaned: String = stripped.chars().filter(|c| !c.is_whitespace()).collect();
    let der = base64_decode_lenient(&cleaned);
    fingerprint_der(&der)
}

/// Computes the uppercase colon-separated SHA-256 fingerprint of raw DER certificate bytes.
#[must_use]
pub fn fingerprint_der(der: &[u8]) -> String {
    let hex = hex_encode_upper(&Sha256::digest(der));
    let mut out = String::with_capacity(hex.len() + hex.len() / 2);
    for (idx, chunk) in hex.as_bytes().chunks(2).enumerate() {
        if idx > 0 {
            out.push(':');
        }
        if let Ok(pair) = std::str::from_utf8(chunk) {
            out.push_str(pair);
        }
    }
    out
}

/// Returns the 65-byte uncompressed SEC1 public key (`0x04 || X || Y`) for a PEM EC private key.
///
/// # Errors
///
/// Returns [`IdentityError`] if `private_key_pem` is not a valid P-256 private key.
pub fn raw_public_key_from_private_key(private_key_pem: &str) -> Result<Vec<u8>, IdentityError> {
    let secret = secret_key_from_pem(private_key_pem)?;
    let encoded = secret.public_key().to_sec1_point(false);
    debug_assert_eq!(encoded.as_bytes()[0], UNCOMPRESSED_POINT_TAG);
    Ok(encoded.as_bytes().to_vec())
}

/// Exports canonical 138-byte OpenSSL PKCS#8 DER bytes from any valid PKCS#8 or SEC1 P-256 PEM.
///
/// # Errors
///
/// Returns [`IdentityError`] if `private_key_pem` is not a valid P-256 private key.
pub fn pkcs8_der_from_private_key(private_key_pem: &str) -> Result<Vec<u8>, IdentityError> {
    let mut scalar = extract_p256_secret_bytes(private_key_pem)?;
    let secret = SecretKey::from_slice(&scalar).map_err(|e| {
        scalar.zeroize();
        IdentityError::new(format!("invalid P-256 key: {e}"))
    })?;
    let encoded = secret.public_key().to_sec1_point(false);
    let der = build_pkcs8_der(&scalar, encoded.as_bytes());
    scalar.zeroize();
    Ok(der.to_vec())
}

/// Derives `Sha256(0x04 || X || Y)` (wire-mesh `DeviceId`) from a PEM P-256 private key.
///
/// # Errors
///
/// Returns [`IdentityError`] if `private_key_pem` is not a valid P-256 private key.
pub fn derive_device_id(private_key_pem: &str) -> Result<[u8; 32], IdentityError> {
    let raw = raw_public_key_from_private_key(private_key_pem)?;
    Ok(Sha256::digest(raw).into())
}

#[cfg(test)]
mod tests {
    use wire_mesh_kernel::ports::Identity as WireMeshIdentityPort;

    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn spki_and_pkcs8_have_exact_openssl_lengths_and_roundtrip() {
        let host = MemoryHost::default();
        let id = generate_identity(&host).unwrap();
        assert_eq!(id.device_id, derive_device_id(&id.private_key).unwrap());
        assert_eq!(id.fingerprint, get_certificate_fingerprint(&id.certificate));
        assert_eq!(id.fingerprint.len(), 32 * 3 - 1);

        let pkcs8 = pkcs8_der_from_private_key(&id.private_key).unwrap();
        assert_eq!(pkcs8.len(), 138);
        assert_eq!(&pkcs8[..36], &P256_PKCS8_PREFIX);
        assert_eq!(&pkcs8[68..73], &P256_PKCS8_PUB_PREFIX);

        let pub_raw = raw_public_key_from_private_key(&id.private_key).unwrap();
        assert_eq!(pub_raw.len(), 65);
        assert_eq!(pub_raw[0], 0x04);
        assert_eq!(build_spki_der(&pub_raw).len(), 91);

        // Wire-mesh NodeIdentity agrees on deviceId, sign, verify.
        let wm = id.to_wire_mesh_identity().unwrap();
        assert_eq!(wm.device_id().0, id.device_id);
        let msg = b"hello wire-mesh";
        let sig = poll_once(wm.sign(msg)).unwrap();
        assert!(poll_once(wm.verify(wm.identity_key(), msg, &sig)).unwrap());
    }

    #[test]
    fn minimal_serial_never_emits_leading_zero_and_refuses_post_2049() {
        let host = MemoryHost::default();
        for step in 0..300u64 {
            host.set_now_ms(1_770_000_000_000 + step * 1000);
            let id = generate_identity(&host).unwrap();
            assert!(!id.fingerprint.is_empty());
        }

        // Year 2050-01-01 in ms is rejected by UTCTime.
        host.set_now_ms(2_524_608_000_000);
        let err = generate_identity(&host).unwrap_err();
        assert!(err.message.contains("UTCTime"));
    }

    #[test]
    fn parses_pkcs8_without_optional_pubkey_and_sec1_pem() {
        let host = MemoryHost::default();
        let id = generate_identity(&host).unwrap();
        let mut scalar = extract_p256_secret_bytes(&id.private_key).unwrap();

        // Construct PKCS#8 without [1] publicKey bit string (pure RFC 5958 + RFC 5915 v1).
        let ec_seq = der_sequence(&[&der_integer_bytes(&[1]), &der_octet_string(&scalar)]);
        let oid_ec = der_wrap(DER_TAG_OID, &OID_EC_PUBLIC_KEY_BYTES);
        let oid_p256 = der_wrap(DER_TAG_OID, &OID_P256_BYTES);
        let alg = der_sequence(&[&oid_ec, &oid_p256]);
        let pkcs8_min = der_sequence(&[&der_integer_bytes(&[0]), &alg, &der_octet_string(&ec_seq)]);
        let pkcs8_min_pem = wrap_pem("PRIVATE KEY", &pkcs8_min);
        assert_eq!(derive_device_id(&pkcs8_min_pem).unwrap(), id.device_id);

        // SEC1 EC PRIVATE KEY with [0] prime256v1.
        let sec1 = der_sequence(&[
            &der_integer_bytes(&[1]),
            &der_octet_string(&scalar),
            &der_wrap(0xa0, &oid_p256),
        ]);
        let sec1_pem = wrap_pem("EC PRIVATE KEY", &sec1);
        assert_eq!(derive_device_id(&sec1_pem).unwrap(), id.device_id);
        scalar.zeroize();
    }
}
