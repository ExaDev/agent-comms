//! Resolution of the persistent mesh data directory (`AGENT_COMMS_DATA_DIR`).

use crate::host::{Host, is_absolute_path, join_path};

/// Environment variable selecting the persistent base directory for keys, trust, and ledgers.
pub const DATA_DIR_ENV_VAR: &str = "AGENT_COMMS_DATA_DIR";

/// Explicit directory first, then environment (`AGENT_COMMS_DATA_DIR`, trimmed; blank treated as unset),
/// then `${home}/.agent-comms`. Non-absolute results (including blank explicit directories) are rejected.
///
/// When `env_override` is `Some(value)` it supplies the environment variable value directly (letting callers
/// test or pass an explicit env map); `None` reads `host.env_var(DATA_DIR_ENV_VAR)`.
///
/// # Errors
///
/// Returns an error string naming [`DATA_DIR_ENV_VAR`] if the resolved directory is not absolute,
/// or if reading the home directory fails when falling back.
pub fn resolve_data_dir(
    host: &dyn Host,
    explicit_dir: Option<&str>,
    env_override: Option<Option<&str>>,
) -> Result<String, String> {
    let style = host.path_style();
    let configured_owned = match env_override {
        Some(v) => v.map(|s| s.trim().to_owned()),
        None => host.env_var(DATA_DIR_ENV_VAR).map(|s| s.trim().to_owned()),
    };
    let resolved = if let Some(dir) = explicit_dir {
        dir.to_owned()
    } else if let Some(configured) = configured_owned.filter(|s| !s.is_empty()) {
        configured
    } else {
        let home = host.home_dir().map_err(|e| e.to_string())?;
        join_path(style, &home, ".agent-comms")
    };
    if !is_absolute_path(style, &resolved) {
        return Err(format!(
            "{DATA_DIR_ENV_VAR} or explicit dir must be an absolute path"
        ));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{MemoryHost, PathStyle};

    #[test]
    fn defaults_and_trims_env() {
        let host = MemoryHost::new("/home/alice", "h", 1);
        assert_eq!(
            resolve_data_dir(&host, None, Some(None)).unwrap(),
            "/home/alice/.agent-comms"
        );
        assert_eq!(
            resolve_data_dir(&host, None, Some(Some("   "))).unwrap(),
            "/home/alice/.agent-comms"
        );
        assert_eq!(
            resolve_data_dir(&host, None, Some(Some(" /tmp/private mesh "))).unwrap(),
            "/tmp/private mesh"
        );
    }

    #[test]
    fn explicit_wins_and_rejects_relative_without_fallback() {
        let host = MemoryHost::new("/home/alice", "h", 1);
        assert_eq!(
            resolve_data_dir(&host, Some("/tmp/trailing "), Some(Some("/tmp/other"))).unwrap(),
            "/tmp/trailing "
        );
        for bad in ["", " ", "data", "./data", "../data", "~/x"] {
            let err = resolve_data_dir(&host, Some(bad), Some(Some("/tmp/valid"))).unwrap_err();
            assert_eq!(
                err,
                "AGENT_COMMS_DATA_DIR or explicit dir must be an absolute path"
            );
        }
        host.set_path_style(PathStyle::Windows);
        assert_eq!(
            resolve_data_dir(&host, Some(r"C:\mesh\data"), None).unwrap(),
            r"C:\mesh\data"
        );
    }
}
