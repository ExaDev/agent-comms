//! Delegation policy resolution determining `delegationsRemaining` for minted capability tokens.

use std::collections::HashMap;

use serde::Deserialize;

/// Rules governing which capabilities may be further delegated by recipients.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationPolicy {
    #[serde(default)]
    pub non_delegable: Vec<String>,
    #[serde(default)]
    pub per_agent_overrides: HashMap<String, Vec<String>>,
}

/// Computes the effective delegation count for `capability` granted to `bearer`.
#[must_use]
pub fn resolve_delegations_remaining(
    policy: &DelegationPolicy,
    capability: &str,
    bearer: &str,
    requested: Option<f64>,
) -> Option<f64> {
    let blocked_list = policy
        .per_agent_overrides
        .get(bearer)
        .unwrap_or(&policy.non_delegable);
    if blocked_list.iter().any(|item| item == capability) {
        Some(0.0)
    } else {
        requested
    }
}
