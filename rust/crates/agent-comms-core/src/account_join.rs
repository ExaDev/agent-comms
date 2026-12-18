//! Joining a new machine to an account (`#344`, `#510`).
//!
//! Handles issuer invite TTL caps, single-use in-memory invite tracking, join request petname
//! validation before spending the invite, sealed account key delivery, joiner label checks,
//! route wait/retry classification, and error formatting.

use agent_comms_types::{
    CODE_INVITE_REFUSED, CODE_INVITE_TTL_TOO_LONG, CommsError, parse_display_name,
    parse_iso_timestamp_ms, require_display_name,
};

use crate::account_bundle::{AccountContents, AccountInviteSecret, seal_account_key_for_invite};
use crate::connection_code::DEFAULT_CONNECTION_CODE_TTL_MS;
use crate::host::Host;
use crate::room_path::is_device_id;

/// Request verb (`params.verb`) sent by a joining machine to the invite issuer.
pub const ACCOUNT_JOIN_VERB: &str = "account.join";

/// Manage-command capability verb carrying the `account.join` request.
pub const ACCOUNT_JOIN_CAPABILITY_VERB: &str = "account:join";

/// Outcome error codes indicating no mesh route to the issuing device exists yet.
pub const NO_ROUTE_CODES: &[&str] = &["no_route", "not_connected"];

/// How long a join retries while waiting for a route to the issuing device to come up.
pub const JOIN_ROUTE_WAIT_MS: u64 = 30_000;

/// Interval between `account.join` route retry attempts.
pub const JOIN_ROUTE_RETRY_MS: u64 = 250;

/// Tri-state petname parameters supplied on an incoming `account.join` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamField {
    Absent,
    Text(String),
    InvalidType,
}

/// Validated petname from an incoming `account.join` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinerPetname {
    None,
    Valid { machine: String, label: String },
    Invalid,
}

/// Initial decision from [`AccountInviteTable::begin_redeem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BeginRedeemStep {
    Error {
        code: &'static str,
    },
    Ready {
        code: String,
        petname: Option<(String, String)>,
    },
}

/// Validates and defaults an account invite TTL (`INVITE_TTL_TOO_LONG` when above the cap).
///
/// # Errors
///
/// Returns `CommsError` with `CODE_INVITE_TTL_TOO_LONG` if `ttl_ms > DEFAULT_CONNECTION_CODE_TTL_MS`.
pub fn validate_invite_ttl(ttl_ms: Option<u64>) -> Result<u64, CommsError> {
    let resolved = ttl_ms.unwrap_or(DEFAULT_CONNECTION_CODE_TTL_MS);
    if resolved > DEFAULT_CONNECTION_CODE_TTL_MS {
        return Err(CommsError::new(
            format!(
                "An account invite can stay valid for at most {DEFAULT_CONNECTION_CODE_TTL_MS} ms, since whoever redeems it first takes the account key"
            ),
            CODE_INVITE_TTL_TOO_LONG,
        ));
    }
    Ok(resolved)
}

/// Validates an optional join label (`INVALID_NAME` before redeeming anything).
///
/// # Errors
///
/// Returns `CommsError` with `CODE_INVALID_NAME` if a provided label fails display-name rules.
pub fn validate_join_label(label: Option<&str>) -> Result<Option<String>, CommsError> {
    label
        .map(|raw| require_display_name(raw, "A machine label"))
        .transpose()
}

/// Validates optional `(label, machine)` pair carried on an incoming `account.join` request.
#[must_use]
pub fn parse_joiner_petname(label: &ParamField, machine: &ParamField) -> JoinerPetname {
    if *label == ParamField::Absent && *machine == ParamField::Absent {
        return JoinerPetname::None;
    }
    let (ParamField::Text(label_text), ParamField::Text(machine_text)) = (label, machine) else {
        return JoinerPetname::Invalid;
    };
    if !is_device_id(&machine_text.to_ascii_lowercase())
        || parse_display_name(label_text).as_deref() != Some(label_text.as_str())
    {
        return JoinerPetname::Invalid;
    }
    JoinerPetname::Valid {
        machine: machine_text.clone(),
        label: label_text.clone(),
    }
}

/// Returns whether a manage outcome represents a transient missing route.
#[must_use]
pub fn is_no_route_outcome(result: &str, code: Option<&str>) -> bool {
    result == "error" && code.is_some_and(|c| NO_ROUTE_CODES.contains(&c))
}

/// Returns whether `join` should sleep [`JOIN_ROUTE_RETRY_MS`] and retry `account.join`.
#[must_use]
pub fn should_retry_join_route(
    result: &str,
    code: Option<&str>,
    now_ms: u64,
    deadline_ms: u64,
) -> bool {
    is_no_route_outcome(result, code) && now_ms < deadline_ms
}

/// Extracts `sealed` from an `account.join` outcome, or maps refusal/malformed replies into
/// `INVITE_REFUSED`.
///
/// # Errors
///
/// Returns `CommsError` with `CODE_INVITE_REFUSED` if `result != "ok"` or `sealed` is missing.
pub fn extract_sealed_invite_reply(
    result: &str,
    sealed: Option<&str>,
    error_code: Option<&str>,
    error_message: Option<&str>,
) -> Result<String, CommsError> {
    if result == "ok"
        && let Some(sealed_text) = sealed
    {
        return Ok(sealed_text.to_owned());
    }
    let detail = if result == "error" {
        error_message.or(error_code).unwrap_or("error")
    } else {
        "no key in its answer"
    };
    Err(CommsError::new(
        format!("The issuing device refused the account invite ({detail})"),
        CODE_INVITE_REFUSED,
    ))
}

/// In-memory single-use account invite table held by the issuing store.
#[derive(Clone, Debug, Default)]
pub struct AccountInviteTable {
    invites: Vec<(String, AccountInviteSecret)>,
}

impl AccountInviteTable {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a newly minted invite secret.
    pub fn register(&mut self, secret: AccountInviteSecret) {
        let key = secret.code.clone();
        if let Some((_, slot)) = self.invites.iter_mut().find(|(c, _)| c == &key) {
            *slot = secret;
        } else {
            self.invites.push((key, secret));
        }
    }

    /// Removes every invite whose `expiresAt` has passed by `now_ms`, returning their codes in order.
    pub fn prune_expired(&mut self, now_ms: u64) -> Vec<String> {
        let mut expired = Vec::new();
        let mut idx = 0usize;
        while idx < self.invites.len() {
            let expires_ms = parse_iso_timestamp_ms(&self.invites[idx].1.expires_at);
            if expires_ms.is_some_and(|exp| i64::try_from(now_ms).is_ok_and(|now| exp > now)) {
                idx += 1;
                continue;
            }
            let (code, _) = self.invites.remove(idx);
            expired.push(code);
        }
        expired
    }

    /// Validates invite existence and optional petname WITHOUT removing the invite, so a failing
    /// `setPetname` or invalid label leaves the invite usable.
    #[must_use]
    pub fn begin_redeem(
        &self,
        code: &ParamField,
        label: &ParamField,
        machine: &ParamField,
    ) -> BeginRedeemStep {
        let ParamField::Text(code_str) = code else {
            return BeginRedeemStep::Error {
                code: "invalid_invite",
            };
        };
        if !self.invites.iter().any(|(c, _)| c == code_str) {
            return BeginRedeemStep::Error {
                code: "invalid_invite",
            };
        }
        let petname = match parse_joiner_petname(label, machine) {
            JoinerPetname::None => None,
            JoinerPetname::Valid { machine, label } => Some((machine, label)),
            JoinerPetname::Invalid => {
                return BeginRedeemStep::Error {
                    code: "invalid_label",
                };
            }
        };
        BeginRedeemStep::Ready {
            code: code_str.clone(),
            petname,
        }
    }

    /// Consumes `code` and seals `contents` for the invite redeemer.
    ///
    /// # Errors
    ///
    /// Returns [`CommsError`] if sealing fails or the invite disappeared.
    pub fn commit_redeem(
        &mut self,
        host: &dyn Host,
        code: &str,
        contents: &AccountContents,
    ) -> Result<String, CommsError> {
        let Some(pos) = self.invites.iter().position(|(c, _)| c == code) else {
            return Err(CommsError::new(
                "The issuing device refused the account invite (invalid_invite)",
                CODE_INVITE_REFUSED,
            ));
        };
        let (_, secret) = self.invites.remove(pos);
        seal_account_key_for_invite(host, contents, &secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_bundle::open_account_key_from_invite;
    use crate::host::MemoryHost;
    use agent_comms_types::CODE_INVALID_NAME;

    #[test]
    fn enforces_invite_ttl_cap_and_join_label_validation() {
        assert_eq!(
            validate_invite_ttl(None).unwrap(),
            DEFAULT_CONNECTION_CODE_TTL_MS
        );
        assert_eq!(validate_invite_ttl(Some(1000)).unwrap(), 1000);
        let err = validate_invite_ttl(Some(DEFAULT_CONNECTION_CODE_TTL_MS + 1)).unwrap_err();
        assert_eq!(err.code, CODE_INVITE_TTL_TOO_LONG);

        assert_eq!(validate_join_label(None).unwrap(), None);
        assert_eq!(
            validate_join_label(Some("  studio mac  ")).unwrap(),
            Some("studio mac".to_owned())
        );
        let name_err = validate_join_label(Some("bad\u{001b}[2Jlabel")).unwrap_err();
        assert_eq!(name_err.code, CODE_INVALID_NAME);
    }

    #[test]
    fn invalid_label_leaves_invite_unspent_until_valid_redeem_then_single_use() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let mut table = AccountInviteTable::new();
        let secret = AccountInviteSecret {
            code: "nonce-1".to_owned(),
            expires_at: "2099-01-01T00:00:00.000Z".to_owned(),
            device_id: "aa".repeat(32),
        };
        table.register(secret.clone());

        assert_eq!(
            table.begin_redeem(
                &ParamField::Text("nonce-1".to_owned()),
                &ParamField::Text("x".to_owned()),
                &ParamField::Text("not-a-device-id".to_owned()),
            ),
            BeginRedeemStep::Error {
                code: "invalid_label",
            }
        );
        assert_eq!(
            table.begin_redeem(
                &ParamField::Text("nonce-1".to_owned()),
                &ParamField::Absent,
                &ParamField::Text("a".repeat(64)),
            ),
            BeginRedeemStep::Error {
                code: "invalid_label",
            }
        );

        assert_eq!(
            table.begin_redeem(
                &ParamField::Text("nonce-1".to_owned()),
                &ParamField::Text("studio mac".to_owned()),
                &ParamField::Text("B".repeat(64)),
            ),
            BeginRedeemStep::Ready {
                code: "nonce-1".to_owned(),
                petname: Some(("B".repeat(64), "studio mac".to_owned())),
            }
        );

        let contents = AccountContents {
            private_key: "pem".to_owned(),
            display_name: Some("work account".to_owned()),
        };
        let sealed = table.commit_redeem(&host, "nonce-1", &contents).unwrap();
        assert_eq!(
            open_account_key_from_invite(&sealed, &secret).unwrap(),
            contents
        );

        // Second redeem of the same code is rejected.
        assert_eq!(
            table.begin_redeem(
                &ParamField::Text("nonce-1".to_owned()),
                &ParamField::Absent,
                &ParamField::Absent,
            ),
            BeginRedeemStep::Error {
                code: "invalid_invite",
            }
        );
    }

    #[test]
    fn prunes_expired_invites_retries_no_route_and_formats_refusal() {
        let mut table = AccountInviteTable::new();
        table.register(AccountInviteSecret {
            code: "c1".to_owned(),
            expires_at: "2026-01-01T00:00:10.000Z".to_owned(),
            device_id: "aa".repeat(32),
        });
        let exp_ms =
            u64::try_from(parse_iso_timestamp_ms("2026-01-01T00:00:10.000Z").unwrap()).unwrap();
        assert!(table.prune_expired(exp_ms - 1).is_empty());
        assert_eq!(table.prune_expired(exp_ms), vec!["c1"]);

        assert!(should_retry_join_route("error", Some("no_route"), 100, 200));
        assert!(should_retry_join_route(
            "error",
            Some("not_connected"),
            100,
            200
        ));
        assert!(!should_retry_join_route(
            "error",
            Some("no_route"),
            200,
            200
        ));
        assert!(!should_retry_join_route(
            "error",
            Some("invalid_invite"),
            100,
            200
        ));

        let refused =
            extract_sealed_invite_reply("error", None, Some("invalid_invite"), None).unwrap_err();
        assert_eq!(refused.code, CODE_INVITE_REFUSED);
        assert!(refused.message.contains("invalid_invite"));
    }
}
