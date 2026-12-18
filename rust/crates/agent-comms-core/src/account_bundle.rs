//! Account export bundle and one-time invite key sealing/opening (`#344`, `#498`).
//!
//! Produces and consumes the exact `agent-comms-account:v1:` passphrase bundle and
//! HKDF-SHA256 + AES-256-GCM invite envelopes shared with the TypeScript build.

use aes_gcm::{Aes256Gcm, KeyInit, Nonce, Tag, aead::AeadInPlace};
use hkdf::Hkdf;
use scrypt::{Params as ScryptParams, scrypt};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::host::Host;
use crate::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, base64_decode_lenient, base64url_decode_checked,
    base64url_encode, parse_json_ordered,
};
pub use crate::user_identity::AccountContents;
use agent_comms_types::{
    CODE_INVALID_BUNDLE, CODE_WEAK_PASSPHRASE, CODE_WRONG_PASSPHRASE, CommsError,
    parse_display_name,
};

/// Prefix identifying an exported passphrase-protected account bundle.
pub const ACCOUNT_BUNDLE_PREFIX: &str = "agent-comms-account:v1:";

/// Shortest acceptable export passphrase counted in UTF-16 code units, matching JavaScript `String.length`.
pub const MIN_ACCOUNT_PASSPHRASE_LENGTH: usize = 12;

const SCRYPT_COST_LOG2: u8 = 17;
const SCRYPT_COST: u32 = 1 << SCRYPT_COST_LOG2;
const SCRYPT_BLOCK_SIZE: u32 = 8;
const SCRYPT_PARALLELISM: u32 = 1;
const SALT_BYTES: usize = 16;
const KEY_BYTES: usize = 32;
const IV_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
const INVITE_KEY_INFO: &[u8] = b"agent-comms/account-invite/v1";

/// The fields of an account invite both ends know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountInviteSecret {
    pub code: String,
    pub expires_at: String,
    pub device_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SealedEnvelope {
    iv: [u8; IV_BYTES],
    tag: [u8; TAG_BYTES],
    ct: Vec<u8>,
}

fn contents_json(contents: &AccountContents) -> String {
    let mut obj = OrderedJsonObject::new();
    obj.set(
        "privateKey",
        OrderedJsonValue::String(contents.private_key.clone()),
    );
    if let Some(ref name) = contents.display_name {
        obj.set("displayName", OrderedJsonValue::String(name.clone()));
    }
    serde_json::to_string(&obj)
        .unwrap_or_else(|_| unreachable!("OrderedJson serialization is infallible"))
}

fn parse_contents(plaintext: &str, damaged_message: &str) -> Result<AccountContents, CommsError> {
    let parsed = parse_json_ordered(plaintext)
        .map_err(|_| CommsError::new(damaged_message, CODE_INVALID_BUNDLE))?;
    let Some(obj) = parsed.as_object() else {
        return Err(CommsError::new(damaged_message, CODE_INVALID_BUNDLE));
    };
    if obj
        .entries()
        .iter()
        .any(|(key, _)| key != "privateKey" && key != "displayName")
    {
        return Err(CommsError::new(damaged_message, CODE_INVALID_BUNDLE));
    }
    let Some(private_key) = obj.get_str("privateKey") else {
        return Err(CommsError::new(damaged_message, CODE_INVALID_BUNDLE));
    };
    let display_name = match obj.get("displayName") {
        None => None,
        Some(value) => {
            let Some(name) = value.as_str() else {
                return Err(CommsError::new(damaged_message, CODE_INVALID_BUNDLE));
            };
            if parse_display_name(name).as_deref() != Some(name) {
                return Err(CommsError::new(damaged_message, CODE_INVALID_BUNDLE));
            }
            Some(name.to_owned())
        }
    };
    Ok(AccountContents {
        private_key: private_key.to_owned(),
        display_name,
    })
}

fn trim_ecmascript(input: &str) -> &str {
    input.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{FEFF}')
}

fn seal_gcm(
    host: &dyn Host,
    key: &[u8; KEY_BYTES],
    plaintext: &str,
) -> Result<SealedEnvelope, CommsError> {
    let mut iv = [0u8; IV_BYTES];
    host.fill_random(&mut iv)
        .map_err(|err| CommsError::new(err.message, CODE_INVALID_BUNDLE))?;
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| CommsError::new("Failed to initialize AES-256-GCM", CODE_INVALID_BUNDLE))?;
    let nonce = Nonce::from(iv);
    let mut buffer = Zeroizing::new(plaintext.as_bytes().to_vec());
    let tag = cipher
        .encrypt_in_place_detached(&nonce, ACCOUNT_BUNDLE_PREFIX.as_bytes(), &mut buffer)
        .map_err(|_| CommsError::new("Failed to encrypt account contents", CODE_INVALID_BUNDLE))?;
    let tag_arr: [u8; TAG_BYTES] = tag
        .as_slice()
        .try_into()
        .map_err(|_| CommsError::new("Unexpected AES-GCM tag length", CODE_INVALID_BUNDLE))?;
    Ok(SealedEnvelope {
        iv,
        tag: tag_arr,
        ct: buffer.to_vec(),
    })
}

fn open_gcm(key: &[u8; KEY_BYTES], envelope: &SealedEnvelope) -> Option<String> {
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let nonce = Nonce::from(envelope.iv);
    let tag = Tag::from(envelope.tag);
    let mut buffer = Zeroizing::new(envelope.ct.clone());
    cipher
        .decrypt_in_place_detached(&nonce, ACCOUNT_BUNDLE_PREFIX.as_bytes(), &mut buffer, &tag)
        .ok()?;
    String::from_utf8(buffer.to_vec()).ok()
}

fn derive_passphrase_key(
    passphrase: &str,
    salt: &[u8; SALT_BYTES],
) -> Result<Zeroizing<[u8; KEY_BYTES]>, CommsError> {
    let params = ScryptParams::new(SCRYPT_COST_LOG2, SCRYPT_BLOCK_SIZE, SCRYPT_PARALLELISM)
        .map_err(|_| CommsError::new("Invalid scrypt parameters", CODE_INVALID_BUNDLE))?;
    let mut key = Zeroizing::new([0u8; KEY_BYTES]);
    scrypt(passphrase.as_bytes(), salt, &params, &mut *key)
        .map_err(|_| CommsError::new("scrypt key derivation failed", CODE_INVALID_BUNDLE))?;
    Ok(key)
}

fn derive_invite_key(invite: &AccountInviteSecret) -> Zeroizing<[u8; KEY_BYTES]> {
    let salt = format!("{}:{}", invite.expires_at, invite.device_id);
    let hk = Hkdf::<Sha256>::new(Some(salt.as_bytes()), invite.code.as_bytes());
    let mut key = Zeroizing::new([0u8; KEY_BYTES]);
    hk.expand(INVITE_KEY_INFO, &mut *key)
        .unwrap_or_else(|_| unreachable!("32-byte HKDF-SHA256 output is always within bound"));
    key
}

fn decode_exact_b64url<const N: usize>(obj: &OrderedJsonObject, key: &str) -> Option<[u8; N]> {
    let text = obj.get_str(key)?;
    let decoded = base64url_decode_checked(text)?;
    decoded.try_into().ok()
}

fn parse_gcm_fields(obj: &OrderedJsonObject) -> Option<SealedEnvelope> {
    let iv = decode_exact_b64url::<IV_BYTES>(obj, "iv")?;
    let tag = decode_exact_b64url::<TAG_BYTES>(obj, "tag")?;
    let ct_str = obj.get_str("ct")?;
    let ct = base64url_decode_checked(ct_str)?;
    Some(SealedEnvelope { iv, tag, ct })
}

fn is_exact_integer(val: &OrderedJsonValue, expected: u32) -> bool {
    let OrderedJsonValue::Number(num) = val else {
        return false;
    };
    num.as_u64() == Some(u64::from(expected)) || num.as_f64() == Some(f64::from(expected))
}

fn parse_passphrase_envelope(
    obj: &OrderedJsonObject,
) -> Option<([u8; SALT_BYTES], SealedEnvelope)> {
    if obj.len() != 8 {
        return None;
    }
    if obj.get_str("kdf") != Some("scrypt") {
        return None;
    }
    if !is_exact_integer(obj.get("n")?, SCRYPT_COST)
        || !is_exact_integer(obj.get("r")?, SCRYPT_BLOCK_SIZE)
        || !is_exact_integer(obj.get("p")?, SCRYPT_PARALLELISM)
    {
        return None;
    }
    let salt = decode_exact_b64url::<SALT_BYTES>(obj, "salt")?;
    let gcm = parse_gcm_fields(obj)?;
    Some((salt, gcm))
}

/// Seals `contents` under `passphrase` as a single `agent-comms-account:v1:` line.
///
/// # Errors
///
/// Returns `WEAK_PASSPHRASE` when `passphrase` is shorter than 12 UTF-16 code units, or `INVALID_BUNDLE` on RNG failure.
pub fn seal_account_bundle(
    host: &dyn Host,
    contents: &AccountContents,
    passphrase: &str,
) -> Result<String, CommsError> {
    if passphrase.encode_utf16().count() < MIN_ACCOUNT_PASSPHRASE_LENGTH {
        return Err(CommsError::new(
            format!(
                "An account export passphrase must be at least {MIN_ACCOUNT_PASSPHRASE_LENGTH} characters"
            ),
            CODE_WEAK_PASSPHRASE,
        ));
    }
    let mut salt = [0u8; SALT_BYTES];
    host.fill_random(&mut salt)
        .map_err(|err| CommsError::new(err.message, CODE_INVALID_BUNDLE))?;
    let key = derive_passphrase_key(passphrase, &salt)?;
    let plaintext = Zeroizing::new(contents_json(contents));
    let sealed = seal_gcm(host, &key, &plaintext)?;

    let mut obj = OrderedJsonObject::new();
    obj.set("kdf", OrderedJsonValue::String("scrypt".to_owned()));
    obj.set(
        "n",
        OrderedJsonValue::Number(serde_json::Number::from(SCRYPT_COST)),
    );
    obj.set(
        "r",
        OrderedJsonValue::Number(serde_json::Number::from(SCRYPT_BLOCK_SIZE)),
    );
    obj.set(
        "p",
        OrderedJsonValue::Number(serde_json::Number::from(SCRYPT_PARALLELISM)),
    );
    obj.set("salt", OrderedJsonValue::String(base64url_encode(&salt)));
    obj.set("iv", OrderedJsonValue::String(base64url_encode(&sealed.iv)));
    obj.set(
        "tag",
        OrderedJsonValue::String(base64url_encode(&sealed.tag)),
    );
    obj.set("ct", OrderedJsonValue::String(base64url_encode(&sealed.ct)));

    let json = serde_json::to_string(&obj)
        .unwrap_or_else(|_| unreachable!("OrderedJson serialization is infallible"));
    Ok(format!(
        "{ACCOUNT_BUNDLE_PREFIX}{}",
        base64url_encode(json.as_bytes())
    ))
}

/// Opens an exported passphrase bundle and validates its contents.
///
/// # Errors
///
/// Returns `INVALID_BUNDLE` for damaged bundles or rejected cost parameters, and `WRONG_PASSPHRASE` when authentication fails.
pub fn open_account_bundle(bundle: &str, passphrase: &str) -> Result<AccountContents, CommsError> {
    let text = trim_ecmascript(bundle);
    let Some(payload) = text.strip_prefix(ACCOUNT_BUNDLE_PREFIX) else {
        return Err(CommsError::new(
            "Not an agent-comms account bundle",
            CODE_INVALID_BUNDLE,
        ));
    };
    let raw_bytes = base64_decode_lenient(payload);
    let raw_str = String::from_utf8(raw_bytes)
        .map_err(|_| CommsError::new("The account bundle is damaged", CODE_INVALID_BUNDLE))?;
    let decoded = parse_json_ordered(&raw_str)
        .map_err(|_| CommsError::new("The account bundle is damaged", CODE_INVALID_BUNDLE))?;
    let Some(obj) = decoded.as_object() else {
        return Err(CommsError::new(
            "The account bundle is damaged",
            CODE_INVALID_BUNDLE,
        ));
    };
    let Some((salt, gcm)) = parse_passphrase_envelope(obj) else {
        return Err(CommsError::new(
            "The account bundle is damaged",
            CODE_INVALID_BUNDLE,
        ));
    };
    let key = derive_passphrase_key(passphrase, &salt)?;
    let Some(plaintext) = open_gcm(&key, &gcm) else {
        return Err(CommsError::new(
            "The passphrase does not open this account bundle",
            CODE_WRONG_PASSPHRASE,
        ));
    };
    let plaintext = Zeroizing::new(plaintext);
    parse_contents(&plaintext, "The account bundle is damaged")
}

/// Seals `contents` for the redeemer of `invite` using HKDF-SHA256 + AES-256-GCM.
///
/// # Errors
///
/// Returns `INVALID_BUNDLE` if host RNG fails.
pub fn seal_account_key_for_invite(
    host: &dyn Host,
    contents: &AccountContents,
    invite: &AccountInviteSecret,
) -> Result<String, CommsError> {
    let key = derive_invite_key(invite);
    let plaintext = Zeroizing::new(contents_json(contents));
    let sealed = seal_gcm(host, &key, &plaintext)?;
    let mut obj = OrderedJsonObject::new();
    obj.set("iv", OrderedJsonValue::String(base64url_encode(&sealed.iv)));
    obj.set(
        "tag",
        OrderedJsonValue::String(base64url_encode(&sealed.tag)),
    );
    obj.set("ct", OrderedJsonValue::String(base64url_encode(&sealed.ct)));
    let json = serde_json::to_string(&obj)
        .unwrap_or_else(|_| unreachable!("OrderedJson serialization is infallible"));
    Ok(base64url_encode(json.as_bytes()))
}

/// Opens a sealed invite payload and validates its contents.
///
/// # Errors
///
/// Returns `INVALID_BUNDLE` if the envelope is damaged, fails authentication, or contains invalid contents.
pub fn open_account_key_from_invite(
    sealed: &str,
    invite: &AccountInviteSecret,
) -> Result<AccountContents, CommsError> {
    let raw_bytes = base64_decode_lenient(sealed);
    let raw_str = String::from_utf8(raw_bytes)
        .map_err(|_| CommsError::new("The sealed account key is damaged", CODE_INVALID_BUNDLE))?;
    let decoded = parse_json_ordered(&raw_str)
        .map_err(|_| CommsError::new("The sealed account key is damaged", CODE_INVALID_BUNDLE))?;
    let plaintext = decoded
        .as_object()
        .filter(|obj| obj.len() == 3)
        .and_then(parse_gcm_fields)
        .and_then(|gcm| {
            let key = derive_invite_key(invite);
            open_gcm(&key, &gcm)
        })
        .ok_or_else(|| {
            CommsError::new(
                "The sealed account key does not open under this invite",
                CODE_INVALID_BUNDLE,
            )
        })?;
    let plaintext = Zeroizing::new(plaintext);
    parse_contents(&plaintext, "The sealed account key is damaged")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn passphrase_length_counts_utf16_and_bundle_roundtrips() {
        let host = MemoryHost::default();
        let contents = AccountContents {
            private_key: "-----BEGIN PRIVATE KEY-----\nTEST\n-----END PRIVATE KEY-----\n"
                .to_owned(),
            display_name: Some("Alice's Mac".to_owned()),
        };

        // 11 ASCII characters is refused.
        let weak = seal_account_bundle(&host, &contents, "12345678901").unwrap_err();
        assert_eq!(weak.code, CODE_WEAK_PASSPHRASE);

        // 6 astral emoji = 12 UTF-16 code units, matching JS String.length >= 12.
        let emoji_pass = "🔑🔒🛡🔐🗝🔏";
        assert_eq!(emoji_pass.encode_utf16().count(), 12);
        let bundle = seal_account_bundle(&host, &contents, emoji_pass).unwrap();
        assert!(bundle.starts_with(ACCOUNT_BUNDLE_PREFIX));

        // Verify exact envelope key order.
        let raw = base64_decode_lenient(&bundle[ACCOUNT_BUNDLE_PREFIX.len()..]);
        let decoded = parse_json_ordered(std::str::from_utf8(&raw).unwrap()).unwrap();
        let keys: Vec<&str> = decoded
            .as_object()
            .unwrap()
            .entries()
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(keys, vec!["kdf", "n", "r", "p", "salt", "iv", "tag", "ct"]);

        let opened = open_account_bundle(&bundle, emoji_pass).unwrap();
        assert_eq!(opened, contents);

        let wrong = open_account_bundle(&bundle, "wrong passphrase here").unwrap_err();
        assert_eq!(wrong.code, CODE_WRONG_PASSPHRASE);
    }

    #[test]
    fn refuses_bad_kdf_params_short_tags_and_bad_display_names() {
        let host = MemoryHost::default();
        let pass = "correct horse battery staple";
        let contents = AccountContents {
            private_key: "key".to_owned(),
            display_name: None,
        };
        let bundle = seal_account_bundle(&host, &contents, pass).unwrap();
        let raw = base64_decode_lenient(&bundle[ACCOUNT_BUNDLE_PREFIX.len()..]);
        let base_obj = parse_json_ordered(std::str::from_utf8(&raw).unwrap())
            .unwrap()
            .as_object()
            .unwrap()
            .clone();

        // Alter cost n to 1024.
        let mut bad_n = base_obj.clone();
        bad_n.set(
            "n",
            OrderedJsonValue::Number(serde_json::Number::from(1024)),
        );
        let bad_bundle = format!(
            "{ACCOUNT_BUNDLE_PREFIX}{}",
            base64url_encode(serde_json::to_string(&bad_n).unwrap().as_bytes())
        );
        assert_eq!(
            open_account_bundle(&bad_bundle, pass).unwrap_err().code,
            CODE_INVALID_BUNDLE
        );

        // Shorten tag by 1 byte.
        let mut short_tag = base_obj.clone();
        let tag_bytes = base64url_decode_checked(base_obj.get_str("tag").unwrap()).unwrap();
        short_tag.set(
            "tag",
            OrderedJsonValue::String(base64url_encode(&tag_bytes[..15])),
        );
        let short_bundle = format!(
            "{ACCOUNT_BUNDLE_PREFIX}{}",
            base64url_encode(serde_json::to_string(&short_tag).unwrap().as_bytes())
        );
        assert_eq!(
            open_account_bundle(&short_bundle, pass).unwrap_err().code,
            CODE_INVALID_BUNDLE
        );

        // Seal with invalid displayName -> refused on open.
        let bad_contents = AccountContents {
            private_key: "key".to_owned(),
            display_name: Some(" bad ".to_owned()),
        };
        let bad_name_bundle = seal_account_bundle(&host, &bad_contents, pass).unwrap();
        assert_eq!(
            open_account_bundle(&bad_name_bundle, pass)
                .unwrap_err()
                .code,
            CODE_INVALID_BUNDLE
        );
    }

    #[test]
    fn invite_seal_and_open_bind_secret_fields() {
        let host = MemoryHost::default();
        let contents = AccountContents {
            private_key: "pk".to_owned(),
            display_name: None,
        };
        let invite = AccountInviteSecret {
            code: "invite-code".to_owned(),
            expires_at: "2099-01-01T00:00:00.000Z".to_owned(),
            device_id: "ab".repeat(32),
        };
        let sealed = seal_account_key_for_invite(&host, &contents, &invite).unwrap();
        assert_eq!(
            open_account_key_from_invite(&sealed, &invite).unwrap(),
            contents
        );

        let wrong_invite = AccountInviteSecret {
            device_id: "cd".repeat(32),
            ..invite
        };
        assert_eq!(
            open_account_key_from_invite(&sealed, &wrong_invite)
                .unwrap_err()
                .code,
            CODE_INVALID_BUNDLE
        );
    }
}
