//! Platform-aware Unix domain socket, Windows named pipe, registry, and key-file paths.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::hex_encode_lower;

/// Named-pipe prefix required on Windows hosts (`\\.\pipe\`).
pub const WINDOWS_PIPE_PREFIX: &str = r"\\.\pipe\";

/// Lowercase SHA-256 prefix length used when namespacing explicit `socket_dir` on Windows pipes.
pub const PIPE_NAMESPACE_HEX_LENGTH: usize = 8;

/// Target OS family governing UDS vs Windows named-pipe addressing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Posix,
    Windows,
}

impl Platform {
    /// Returns the compile-time host platform.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Posix
        }
    }
}

/// Optional filesystem path overrides matching `cc-peer`'s `PathConfig`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket_dir: Option<String>,
}

/// Candidate POSIX socket directories in priority order, matching `socketDirCandidates()`.
#[must_use]
pub fn socket_dir_candidates(config: &PathConfig, xdg_runtime_dir: Option<&str>) -> Vec<String> {
    if let Some(socket_dir) = config.socket_dir.as_deref() {
        return vec![socket_dir.to_owned()];
    }
    let mut dirs = vec![
        "/tmp/cc-socks".to_owned(),
        "/private/tmp/cc-socks".to_owned(),
    ];
    if let Some(runtime_dir) = xdg_runtime_dir
        && !runtime_dir.is_empty()
    {
        dirs.push(format!("{runtime_dir}/cc-socks"));
    }
    dirs
}

/// Session registry directory (`<home_dir>/.claude/sessions`).
#[must_use]
pub fn sessions_dir(home_dir: &str) -> String {
    if home_dir == "/" || home_dir == "\\" {
        return format!("{home_dir}.claude/sessions");
    }
    let trimmed = home_dir.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return "/.claude/sessions".to_owned();
    }
    format!("{trimmed}/.claude/sessions")
}

/// Short, deterministic SHA-256 namespace distinguishing `socket_dir` values inside Windows pipe names.
#[must_use]
pub fn pipe_namespace(socket_dir: &str) -> String {
    let digest = Sha256::digest(socket_dir.as_bytes());
    let hex = hex_encode_lower(&digest);
    hex[..PIPE_NAMESPACE_HEX_LENGTH].to_owned()
}

/// Canonical inbox socket path (or Windows named pipe) for `pid`.
#[must_use]
pub fn socket_path_for_pid(pid: u32, config: &PathConfig, platform: Platform) -> String {
    match platform {
        Platform::Windows => {
            if let Some(socket_dir) = config.socket_dir.as_deref() {
                let ns = pipe_namespace(socket_dir);
                format!("{WINDOWS_PIPE_PREFIX}cc-peer-{ns}-{pid}")
            } else {
                format!("{WINDOWS_PIPE_PREFIX}cc-peer-{pid}")
            }
        }
        Platform::Posix => {
            let dir = config.socket_dir.as_deref().unwrap_or("/tmp/cc-socks");
            format!("{dir}/{pid}.sock")
        }
    }
}

/// Registry JSON path `<home_dir>/.claude/sessions/<pid>.json`.
#[must_use]
pub fn registry_file_path(pid: u32, home_dir: &str) -> String {
    format!("{}/{pid}.json", sessions_dir(home_dir))
}

/// Extracts the owning process PID from a canonical POSIX socket path or Windows pipe name.
#[must_use]
pub fn pid_from_socket_path(socket_path: &str) -> u32 {
    if let Some(after_prefix) = socket_path.strip_prefix(WINDOWS_PIPE_PREFIX) {
        let Some((_, pid_part)) = after_prefix.rsplit_once('-') else {
            return 0;
        };
        return pid_part.parse::<u32>().unwrap_or(0);
    }
    let base = match socket_path.rsplit_once('/') {
        Some((_, b)) => b,
        None => socket_path,
    };
    let stem = base.strip_suffix(".sock").unwrap_or(base);
    stem.parse::<u32>().unwrap_or(0)
}

/// Per-socket authentication key file path (`<pid>.<sha256(socket_path)>.key`).
#[must_use]
pub fn key_file_path(socket_path: &str, home_dir: &str) -> String {
    let digest = Sha256::digest(socket_path.as_bytes());
    let hash = hex_encode_lower(&digest);
    let pid = pid_from_socket_path(socket_path);
    format!("{}/{pid}.{hash}.key", sessions_dir(home_dir))
}

/// Parses `<pid>.json` filenames inside `.claude/sessions/`, returning `Some(pid)` only for
/// positive integers matching `^\d+\.json$`.
#[must_use]
pub fn is_registry_filename(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".json")?;
    if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pid = stem.parse::<u32>().ok()?;
    (pid > 0).then_some(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_posix_and_windows_paths_consistently() {
        let default_cfg = PathConfig::default();
        assert_eq!(
            socket_dir_candidates(&default_cfg, Some("/run/user/1000")),
            vec![
                "/tmp/cc-socks",
                "/private/tmp/cc-socks",
                "/run/user/1000/cc-socks"
            ]
        );
        assert_eq!(
            socket_path_for_pid(42, &default_cfg, Platform::Posix),
            "/tmp/cc-socks/42.sock"
        );
        assert_eq!(
            socket_path_for_pid(42, &default_cfg, Platform::Windows),
            r"\\.\pipe\cc-peer-42"
        );

        let scoped_cfg = PathConfig {
            home_dir: Some("/home/alice/".to_owned()),
            socket_dir: Some("/tmp/custom-socks".to_owned()),
        };
        assert_eq!(
            socket_dir_candidates(&scoped_cfg, Some("/run/user/1000")),
            vec!["/tmp/custom-socks"]
        );
        let posix_sock = socket_path_for_pid(123, &scoped_cfg, Platform::Posix);
        assert_eq!(posix_sock, "/tmp/custom-socks/123.sock");
        assert_eq!(pid_from_socket_path(&posix_sock), 123);

        let win_pipe = socket_path_for_pid(123, &scoped_cfg, Platform::Windows);
        let ns = pipe_namespace("/tmp/custom-socks");
        assert_eq!(ns.len(), PIPE_NAMESPACE_HEX_LENGTH);
        assert_eq!(win_pipe, format!(r"\\.\pipe\cc-peer-{ns}-123"));
        assert_eq!(pid_from_socket_path(&win_pipe), 123);

        let key_path = key_file_path("/tmp/custom-socks/123.sock", "/home/alice/");
        assert!(key_path.starts_with("/home/alice/.claude/sessions/123."));
        assert!(key_path.ends_with(".key"));
        assert_eq!(
            registry_file_path(123, "/home/alice"),
            "/home/alice/.claude/sessions/123.json"
        );
        assert_eq!(is_registry_filename("123.json"), Some(123));
        assert_eq!(is_registry_filename("0.json"), None);
        assert_eq!(is_registry_filename("123.45.key"), None);
    }
}
