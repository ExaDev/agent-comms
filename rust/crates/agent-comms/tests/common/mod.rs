#![allow(dead_code)]

use std::net::Ipv4Addr;
use std::time::{SystemTime, UNIX_EPOCH};

use p256::SecretKey;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToSec1Point as _;
use rustls::RootCertStore;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

const P256_SPKI_HEADER: [u8; 26] = [
    0x30, 0x59, // SEQUENCE (89)
    0x30, 0x13, // SEQUENCE (19)
    0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, // id-ecPublicKey
    0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, // prime256v1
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

const OID_ECDSA_WITH_SHA256: [u8; 8] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_CN: [u8; 3] = [0x55, 0x04, 0x03];
const OID_KEY_USAGE: [u8; 3] = [0x55, 0x1d, 0x0f];
const OID_SUBJECT_ALT_NAME: [u8; 3] = [0x55, 0x1d, 0x11];
const OID_BASIC_CONSTRAINTS: [u8; 3] = [0x55, 0x1d, 0x13];
const OID_EXT_KEY_USAGE: [u8; 3] = [0x55, 0x1d, 0x25];
const OID_SERVER_AUTH: [u8; 8] = [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];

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

const MS_PER_SECOND: u64 = 1_000;
const MS_PER_DAY: u64 = 24 * 60 * 60 * MS_PER_SECOND;

pub struct GeneratedCa {
    pub secret: SecretKey,
    pub subject_der: Vec<u8>,
    pub cert_der: Vec<u8>,
}

impl GeneratedCa {
    pub fn generate(cn: &str) -> Self {
        let secret = generate_p256_secret();
        let spki = spki_from_secret(&secret);
        let subject_der = build_cn_name(cn);
        let serial = random_serial();
        let validity = build_validity();
        let sig_alg = der_sequence(&[&der_oid_raw(&OID_ECDSA_WITH_SHA256)]);

        let bc_val = der_sequence(&[&der_boolean(true)]);
        let bc_ext = der_sequence(&[
            &der_oid_raw(&OID_BASIC_CONSTRAINTS),
            &der_boolean(true),
            &der_octet_string(&bc_val),
        ]);
        // keyCertSign is bit 5 -> 0x04 with 2 unused trailing bits.
        let ku_val = der_wrap(DER_TAG_BIT_STRING, &[0x02, 0x04]);
        let ku_ext = der_sequence(&[
            &der_oid_raw(&OID_KEY_USAGE),
            &der_boolean(true),
            &der_octet_string(&ku_val),
        ]);
        let extensions = der_sequence(&[&bc_ext, &ku_ext]);
        let ext_wrapper = der_wrap(CONTEXT_TAG_EXTENSIONS, &extensions);
        let version = der_wrap(CONTEXT_TAG_VERSION, &der_integer_bytes(&[2]));

        let tbs_cert = der_sequence(&[
            &version,
            &der_integer_bytes(&serial),
            &sig_alg,
            &subject_der,
            &validity,
            &subject_der,
            &spki,
            &ext_wrapper,
        ]);

        let signing_key = SigningKey::from(&secret);
        let sig: Signature = signing_key.sign(&tbs_cert);
        let der_sig = sig.to_der();
        let cert_der = der_sequence(&[&tbs_cert, &sig_alg, &der_bit_string(der_sig.as_bytes())]);

        Self {
            secret,
            subject_der,
            cert_der,
        }
    }

    pub fn root_store(&self) -> RootCertStore {
        let mut store = RootCertStore::empty();
        store
            .add(CertificateDer::from(self.cert_der.clone()))
            .expect("add generated CA certificate to RootCertStore");
        store
    }

    pub fn sign_leaf(&self, cn: &str, dns_names: &[&str], ips: &[Ipv4Addr]) -> GeneratedLeaf {
        let secret = generate_p256_secret();
        let spki = spki_from_secret(&secret);
        let pkcs8_der = pkcs8_from_secret(&secret);
        let subject_der = build_cn_name(cn);
        let serial = random_serial();
        let validity = build_validity();
        let sig_alg = der_sequence(&[&der_oid_raw(&OID_ECDSA_WITH_SHA256)]);

        let bc_val = der_sequence(&[]);
        let bc_ext = der_sequence(&[
            &der_oid_raw(&OID_BASIC_CONSTRAINTS),
            &der_boolean(true),
            &der_octet_string(&bc_val),
        ]);
        // digitalSignature is bit 0 -> 0x80 with 7 unused trailing bits.
        let ku_val = der_wrap(DER_TAG_BIT_STRING, &[0x07, 0x80]);
        let ku_ext = der_sequence(&[
            &der_oid_raw(&OID_KEY_USAGE),
            &der_boolean(true),
            &der_octet_string(&ku_val),
        ]);
        let eku_val = der_sequence(&[&der_oid_raw(&OID_SERVER_AUTH)]);
        let eku_ext = der_sequence(&[
            &der_oid_raw(&OID_EXT_KEY_USAGE),
            &der_octet_string(&eku_val),
        ]);

        let mut san_entries = Vec::new();
        for dns in dns_names {
            san_entries.push(der_wrap(SAN_TAG_DNS_NAME, dns.as_bytes()));
        }
        for ip in ips {
            san_entries.push(der_wrap(SAN_TAG_IP_ADDRESS, &ip.octets()));
        }
        let san_refs: Vec<&[u8]> = san_entries.iter().map(Vec::as_slice).collect();
        let san_val = der_sequence(&san_refs);
        let san_ext = der_sequence(&[
            &der_oid_raw(&OID_SUBJECT_ALT_NAME),
            &der_octet_string(&san_val),
        ]);

        let extensions = der_sequence(&[&bc_ext, &ku_ext, &eku_ext, &san_ext]);
        let ext_wrapper = der_wrap(CONTEXT_TAG_EXTENSIONS, &extensions);
        let version = der_wrap(CONTEXT_TAG_VERSION, &der_integer_bytes(&[2]));

        let tbs_cert = der_sequence(&[
            &version,
            &der_integer_bytes(&serial),
            &sig_alg,
            &self.subject_der,
            &validity,
            &subject_der,
            &spki,
            &ext_wrapper,
        ]);

        let ca_signing_key = SigningKey::from(&self.secret);
        let sig: Signature = ca_signing_key.sign(&tbs_cert);
        let der_sig = sig.to_der();
        let cert_der = der_sequence(&[&tbs_cert, &sig_alg, &der_bit_string(der_sig.as_bytes())]);

        GeneratedLeaf {
            cert_der,
            pkcs8_der,
        }
    }
}

pub struct GeneratedLeaf {
    pub cert_der: Vec<u8>,
    pub pkcs8_der: Vec<u8>,
}

impl GeneratedLeaf {
    pub fn rustls_cert(&self) -> CertificateDer<'static> {
        CertificateDer::from(self.cert_der.clone())
    }

    pub fn rustls_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8_der.clone()))
    }

    pub fn cert_pem(&self) -> String {
        wrap_pem("CERTIFICATE", &self.cert_der)
    }

    pub fn key_pem(&self) -> String {
        wrap_pem("PRIVATE KEY", &self.pkcs8_der)
    }
}

fn generate_p256_secret() -> SecretKey {
    loop {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).expect("getrandom fill");
        if let Ok(secret) = SecretKey::from_bytes(&raw.into()) {
            return secret;
        }
    }
}

fn spki_from_secret(secret: &SecretKey) -> Vec<u8> {
    let encoded = secret.public_key().to_sec1_point(false);
    let mut out = Vec::with_capacity(P256_SPKI_HEADER.len() + encoded.as_bytes().len());
    out.extend_from_slice(&P256_SPKI_HEADER);
    out.extend_from_slice(encoded.as_bytes());
    out
}

fn pkcs8_from_secret(secret: &SecretKey) -> Vec<u8> {
    let encoded = secret.public_key().to_sec1_point(false);
    let scalar = secret.to_bytes();
    let mut out = Vec::with_capacity(138);
    out.extend_from_slice(&P256_PKCS8_PREFIX);
    out.extend_from_slice(scalar.as_slice());
    out.extend_from_slice(&P256_PKCS8_PUB_PREFIX);
    out.extend_from_slice(encoded.as_bytes());
    out
}

fn random_serial() -> [u8; 16] {
    let mut serial = [0u8; 16];
    getrandom::fill(&mut serial).expect("getrandom serial");
    serial[0] &= 0x7f;
    if serial[0] == 0 {
        serial[0] = 1;
    }
    serial
}

fn build_cn_name(cn: &str) -> Vec<u8> {
    let attr = der_sequence(&[
        &der_oid_raw(&OID_CN),
        &der_wrap(DER_TAG_UTF8_STRING, cn.as_bytes()),
    ]);
    der_sequence(&[&der_wrap(DER_TAG_SET, &attr)])
}

fn build_validity() -> Vec<u8> {
    let now_ms = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after unix epoch")
            .as_millis(),
    )
    .expect("timestamp fits u64");
    let not_before = now_ms.saturating_sub(MS_PER_DAY);
    let not_after = now_ms.saturating_add(30 * MS_PER_DAY);
    der_sequence(&[&der_utc_time(not_before), &der_utc_time(not_after)])
}

fn der_utc_time(ms: u64) -> Vec<u8> {
    let (year, month, day, hour, minute, second) = civil_from_epoch_ms(ms);
    let yy = year % 100;
    let formatted = format!("{yy:02}{month:02}{day:02}{hour:02}{minute:02}{second:02}Z");
    der_wrap(DER_TAG_UTCTIME, formatted.as_bytes())
}

fn civil_from_epoch_ms(ms: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (ms / MS_PER_DAY) as i64;
    let rem_ms = ms % MS_PER_DAY;
    let total_secs = rem_ms / MS_PER_SECOND;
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
    (year, m as u32, d as u32, hour, minute, second)
}

fn der_wrap(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + content.len());
    out.push(tag);
    if content.len() < 128 {
        out.push(content.len() as u8);
    } else if content.len() <= 0xff {
        out.push(0x81);
        out.push(content.len() as u8);
    } else {
        out.push(0x82);
        out.push(((content.len() >> 8) & 0xff) as u8);
        out.push((content.len() & 0xff) as u8);
    }
    out.extend_from_slice(content);
    out
}

fn der_sequence(items: &[&[u8]]) -> Vec<u8> {
    let total: usize = items.iter().map(|s| s.len()).sum();
    let mut buf = Vec::with_capacity(total);
    for item in items {
        buf.extend_from_slice(item);
    }
    der_wrap(DER_TAG_SEQUENCE, &buf)
}

fn der_integer_bytes(bytes: &[u8]) -> Vec<u8> {
    der_wrap(DER_TAG_INTEGER, bytes)
}

fn der_oid_raw(oid_bytes: &[u8]) -> Vec<u8> {
    der_wrap(DER_TAG_OID, oid_bytes)
}

fn der_boolean(val: bool) -> Vec<u8> {
    der_wrap(DER_TAG_BOOLEAN, &[if val { 0xff } else { 0x00 }])
}

fn der_octet_string(content: &[u8]) -> Vec<u8> {
    der_wrap(DER_TAG_OCTET_STRING, content)
}

fn der_bit_string(content: &[u8]) -> Vec<u8> {
    let mut wrapped = Vec::with_capacity(1 + content.len());
    wrapped.push(0x00);
    wrapped.extend_from_slice(content);
    der_wrap(DER_TAG_BIT_STRING, &wrapped)
}

fn wrap_pem(label: &str, der: &[u8]) -> String {
    let b64 = encode_base64(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        let line = std::str::from_utf8(chunk).expect("ascii base64");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
