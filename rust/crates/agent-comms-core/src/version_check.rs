//! Sans-IO npm release version comparison and drift state cache (`#166`, `#520`).

use serde_json::Value;

/// Public npm registry URL queried by [`VersionDriftChecker`](../../agent_comms/version_check/struct.VersionDriftChecker.html).
pub const NPM_REGISTRY_LATEST_VERSION_URL: &str = "https://registry.npmjs.org/agent-comms/latest";

/// Default timeout for a single npm registry latest-version fetch (5 seconds).
pub const REGISTRY_FETCH_TIMEOUT_MS: u64 = 5_000;

/// Default periodic npm version check interval (6 hours).
pub const DEFAULT_CHECK_INTERVAL_MS: u64 = 6 * 60 * 60 * 1_000;

/// Extracts the numeric `(major, minor, patch)` triple from an `"x.y.z[-pre][+build]"` string.
#[must_use]
pub fn parse_version_core(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['+', '-']).next().unwrap_or("");
    let mut parts = core.split('.');
    let major = parse_non_empty_uint(parts.next()?)?;
    let minor = parse_non_empty_uint(parts.next()?)?;
    let patch = parse_non_empty_uint(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn parse_non_empty_uint(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

/// Returns `true` iff both versions have valid `x.y.z` numeric cores and `latest > current`.
#[must_use]
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let Some(cur) = parse_version_core(current) else {
        return false;
    };
    let Some(lat) = parse_version_core(latest) else {
        return false;
    };
    lat > cur
}

/// Parses an npm registry `/latest` JSON payload and extracts its string `"version"` field.
#[must_use]
pub fn parse_npm_registry_latest_version(body: &str) -> Option<String> {
    let Value::Object(map) = serde_json::from_str::<Value>(body).ok()? else {
        return None;
    };
    map.get("version")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Stateful cache comparing a running version against the most recent fetched release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionDriftState {
    current_version: String,
    latest_known_version: Option<String>,
}

impl VersionDriftState {
    /// Creates a state tracker for `current_version` with no cached latest version yet.
    #[must_use]
    pub fn new(current_version: impl Into<String>) -> Self {
        Self {
            current_version: current_version.into(),
            latest_known_version: None,
        }
    }

    /// Returns the running version string.
    #[must_use]
    pub fn current_version(&self) -> &str {
        &self.current_version
    }

    /// Updates the cached latest version when `Some(v)` is observed; keeps previous cache on `None`.
    pub fn record_latest(&mut self, latest: Option<String>) {
        if let Some(version) = latest {
            self.latest_known_version = Some(version);
        }
    }

    /// Returns the cached latest version if it is strictly newer than [`Self::current_version`].
    #[must_use]
    pub fn newer_version_if_any(&self) -> Option<String> {
        let latest = self.latest_known_version.as_deref()?;
        if is_newer_version(&self.current_version, latest) {
            Some(latest.to_owned())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_cores_and_compares_semver() {
        assert!(is_newer_version("1.2.3", "2.0.0"));
        assert!(is_newer_version("1.2.3", "1.3.0"));
        assert!(is_newer_version("1.2.3", "1.2.4"));
        assert!(!is_newer_version("1.2.3", "1.2.3"));
        assert!(!is_newer_version("2.0.0", "1.9.9"));
        assert!(!is_newer_version("1.2.3", "not-a-version"));
        assert!(!is_newer_version("not-a-version", "1.2.3"));
        assert!(!is_newer_version("1.2", "1.3.0"));
        assert!(!is_newer_version("1.2.3.4", "2.0.0"));
        assert!(!is_newer_version("1..3", "2.0.0"));
        assert!(is_newer_version("1.2.3", "1.2.4-beta.1"));
        assert!(is_newer_version("1.2.3+build5", "1.2.4"));
    }

    #[test]
    fn parses_npm_registry_json_strictly() {
        assert_eq!(
            parse_npm_registry_latest_version(r#"{"name":"agent-comms","version":"10.1.0"}"#),
            Some("10.1.0".to_owned())
        );
        assert_eq!(
            parse_npm_registry_latest_version(r#"{"notVersion":"x"}"#),
            None
        );
        assert_eq!(parse_npm_registry_latest_version(r#"{"version":42}"#), None);
        assert_eq!(parse_npm_registry_latest_version("not json"), None);
        assert_eq!(parse_npm_registry_latest_version("[]"), None);
    }

    #[test]
    fn drift_state_caches_latest_and_preserves_across_failures() {
        let mut state = VersionDriftState::new("1.0.0");
        assert_eq!(state.newer_version_if_any(), None);

        state.record_latest(Some("1.1.0".to_owned()));
        assert_eq!(state.newer_version_if_any(), Some("1.1.0".to_owned()));

        // Failed check (None) preserves cached result.
        state.record_latest(None);
        assert_eq!(state.newer_version_if_any(), Some("1.1.0".to_owned()));

        // Non-newer version yields None.
        let mut ahead = VersionDriftState::new("2.0.0");
        ahead.record_latest(Some("1.9.0".to_owned()));
        assert_eq!(ahead.newer_version_if_any(), None);
        assert_eq!(DEFAULT_CHECK_INTERVAL_MS, 21_600_000);
    }
}
