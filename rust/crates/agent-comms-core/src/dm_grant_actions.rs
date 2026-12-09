//! Action helpers for `dm_admit`, `dm_use_grant`, and `dm_revoke` (`#162`, `#510`).

use agent_comms_types::CommsError;
use async_trait::async_trait;

use crate::identity_store::CapabilityTokenData;
use crate::token_text::{decode_token_text, encode_token_text};

/// Further delegation depth permitted when admitting a user principal rather than one device.
pub const PRINCIPAL_DELEGATION_DEPTH: u64 = 1;

/// Error content returned when DM grants are unavailable on the active store.
pub const DM_GRANTS_UNAVAILABLE_MESSAGE: &str = "DM grants are not available on this store.";

/// Result matching `CommsResult` returned by DM grant tool actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmActionResult {
    pub content: String,
    pub is_error: bool,
}

/// Store capabilities needed by the native `dm_admit`, `dm_use_grant`, and `dm_revoke` handlers.
#[async_trait]
pub trait DmGrantStore: Send + Sync {
    async fn admit_agent_for_dm(
        &self,
        target: &str,
        delegation_depth: u64,
    ) -> Result<CapabilityTokenData, String>;

    async fn present_dm_grant(
        &self,
        target: &str,
        grant: &CapabilityTokenData,
    ) -> Result<(), String>;

    async fn revoke_agent_dm_access(&self, target: &str) -> Result<usize, String>;
}

/// Uniform error result when the store does not support DM grants.
#[must_use]
pub fn grants_unavailable() -> DmActionResult {
    DmActionResult {
        content: DM_GRANTS_UNAVAILABLE_MESSAGE.to_owned(),
        is_error: true,
    }
}

/// Delegation depth passed to `admitAgentForDm`.
#[must_use]
pub const fn dm_admit_delegation_depth(principal: bool) -> u64 {
    if principal {
        PRINCIPAL_DELEGATION_DEPTH
    } else {
        0
    }
}

/// Formats the `dm_admit` tool response carrying the encoded grant token text.
#[must_use]
pub fn format_dm_admit_result(
    target: &str,
    principal: bool,
    receiver_id: &str,
    grant: &CapabilityTokenData,
) -> DmActionResult {
    let who = if principal {
        format!("{target} and every device of that user")
    } else {
        target.to_owned()
    };
    let token_text = encode_token_text(grant);
    DmActionResult {
        content: format!(
            "Admitted {who} to DM you without asking again.\nGive them this grant, and have them call dm_use_grant with target {receiver_id} and this grant:\n{token_text}"
        ),
        is_error: false,
    }
}

/// Parses grant text before contacting the target peer (`INVALID_TOKEN` on malformed text).
///
/// # Errors
///
/// Returns `CommsError` with `CODE_INVALID_TOKEN` if `grant_text` is not a valid encoded token.
pub fn parse_dm_use_grant(grant_text: &str) -> Result<CapabilityTokenData, CommsError> {
    decode_token_text(grant_text)
}

/// Formats the `dm_use_grant` success response.
#[must_use]
pub fn format_dm_use_grant_result(target: &str) -> DmActionResult {
    DmActionResult {
        content: format!("DM access to {target} granted; you can now dm it."),
        is_error: false,
    }
}

/// Formats the `dm_revoke` response, returning an error when unreadable ledger entries may hide
/// an unrevoked grant.
#[must_use]
pub fn format_dm_revoke_result(target: &str, unreadable: usize) -> DmActionResult {
    if unreadable > 0 {
        return DmActionResult {
            content: format!(
                "Revoked every DM grant for {target} that the readable ledger entries record, but {unreadable} ledger entries cannot be read, so a grant recorded only in them is still valid. Repair or replace them from another machine's replica of the account, then revoke again."
            ),
            is_error: true,
        };
    }
    DmActionResult {
        content: format!("Revoked {target}'s DM grant."),
        is_error: false,
    }
}

/// Native async `dm_admit` action handler.
///
/// # Errors
///
/// Returns the underlying store error message if minting fails.
pub async fn dm_admit(
    store: Option<&dyn DmGrantStore>,
    target: &str,
    principal: bool,
    receiver_id: &str,
) -> Result<DmActionResult, String> {
    let Some(store) = store else {
        return Ok(grants_unavailable());
    };
    let grant = store
        .admit_agent_for_dm(target, dm_admit_delegation_depth(principal))
        .await?;
    Ok(format_dm_admit_result(
        target,
        principal,
        receiver_id,
        &grant,
    ))
}

/// Error returned by [`dm_use_grant`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DmUseGrantError {
    InvalidToken(CommsError),
    Store(String),
}

/// Native async `dm_use_grant` action handler.
///
/// # Errors
///
/// Returns [`DmUseGrantError::InvalidToken`] before contacting the peer on malformed token text,
/// or [`DmUseGrantError::Store`] if presenting the grant fails.
pub async fn dm_use_grant(
    store: Option<&dyn DmGrantStore>,
    target: &str,
    grant_text: &str,
) -> Result<DmActionResult, DmUseGrantError> {
    let Some(store) = store else {
        return Ok(grants_unavailable());
    };
    let grant = parse_dm_use_grant(grant_text).map_err(DmUseGrantError::InvalidToken)?;
    store
        .present_dm_grant(target, &grant)
        .await
        .map_err(DmUseGrantError::Store)?;
    Ok(format_dm_use_grant_result(target))
}

/// Native async `dm_revoke` action handler.
///
/// # Errors
///
/// Returns the underlying store error message if revoking fails.
pub async fn dm_revoke(
    store: Option<&dyn DmGrantStore>,
    target: &str,
) -> Result<DmActionResult, String> {
    let Some(store) = store else {
        return Ok(grants_unavailable());
    };
    let unreadable = store.revoke_agent_dm_access(target).await?;
    Ok(format_dm_revoke_result(target, unreadable))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_comms_types::CODE_INVALID_TOKEN;

    fn sample_token() -> CapabilityTokenData {
        CapabilityTokenData {
            protected_header: b"protected".to_vec(),
            alg: None,
            kid: None,
            payload: Some(b"payload".to_vec()),
            signature: b"signature".to_vec(),
        }
    }

    #[test]
    fn formats_admit_use_grant_revoke_and_unavailable() {
        let sender = "a".repeat(64);
        let receiver = "b".repeat(64);
        let grant = sample_token();

        let res = format_dm_admit_result(&sender, false, &receiver, &grant);
        assert!(!res.is_error);
        assert!(res.content.contains(&encode_token_text(&grant)));
        assert!(
            res.content
                .contains(&format!("dm_use_grant with target {receiver}"))
        );

        let principal_res = format_dm_admit_result(&sender, true, &receiver, &grant);
        assert!(principal_res.content.contains("every device of that user"));
        assert_eq!(dm_admit_delegation_depth(false), 0);
        assert_eq!(dm_admit_delegation_depth(true), 1);

        let err = parse_dm_use_grant("not a token").unwrap_err();
        assert_eq!(err.code, CODE_INVALID_TOKEN);

        let revoked = format_dm_revoke_result(&sender, 0);
        assert!(!revoked.is_error);
        assert!(revoked.content.contains(&sender));

        let partial = format_dm_revoke_result("someone", 2);
        assert!(partial.is_error);
        assert!(partial.content.contains("2 ledger entries cannot be read"));
        assert!(partial.content.contains("still valid"));

        assert_eq!(
            grants_unavailable(),
            DmActionResult {
                content: DM_GRANTS_UNAVAILABLE_MESSAGE.to_owned(),
                is_error: true,
            }
        );
    }
}
