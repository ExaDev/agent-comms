//! Host abstraction layer (`Host` trait + deterministic `MemoryHost`) for filesystem, clock, process, and RNG access.
//!
//! `agent-comms-core` stays sans-IO (`no std::fs`, `no SystemTime::now`, `no OsRng`, `no tokio`):
//! callers at the edge supply either a real host adapter (`NodeHost` via Wasm, or native `StdHost`)
//! or [`MemoryHost`] for deterministic in-memory unit and fault-injection tests.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// Path syntax conventions for pure path helpers parameterized across POSIX and Windows hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    Posix,
    Windows,
}

/// Coarse classification of host I/O failures so core logic never string-matches OS messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostErrorKind {
    NotFound,
    AlreadyExists,
    PermissionDenied,
    IsADirectory,
    NotADirectory,
    Other,
}

/// Error returned by [`Host`] operations, carrying optional POSIX/Windows errno code (e.g. `"ENOENT"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostError {
    pub kind: HostErrorKind,
    pub code: Option<String>,
    pub message: String,
}

impl HostError {
    #[must_use]
    pub fn new(
        kind: HostErrorKind,
        code: Option<impl Into<String>>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            code: code.map(Into::into),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn not_found(path: &str) -> Self {
        Self::new(
            HostErrorKind::NotFound,
            Some("ENOENT"),
            format!("ENOENT: no such file or directory, '{path}'"),
        )
    }

    #[must_use]
    pub fn already_exists(path: &str) -> Self {
        Self::new(
            HostErrorKind::AlreadyExists,
            Some("EEXIST"),
            format!("EEXIST: file already exists, '{path}'"),
        )
    }

    #[must_use]
    pub fn is_a_directory(path: &str) -> Self {
        Self::new(
            HostErrorKind::IsADirectory,
            Some("EISDIR"),
            format!("EISDIR: illegal operation on a directory, '{path}'"),
        )
    }

    #[must_use]
    pub fn other(message: impl Into<String>) -> Self {
        Self::new(HostErrorKind::Other, None::<String>, message)
    }

    /// Infer [`HostErrorKind`] from a POSIX/Node errno code string.
    #[must_use]
    pub fn kind_from_code(code: &str) -> HostErrorKind {
        match code {
            "ENOENT" => HostErrorKind::NotFound,
            "EEXIST" => HostErrorKind::AlreadyExists,
            "EACCES" | "EPERM" => HostErrorKind::PermissionDenied,
            "EISDIR" => HostErrorKind::IsADirectory,
            "ENOTDIR" => HostErrorKind::NotADirectory,
            _ => HostErrorKind::Other,
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostError {}

/// Metadata subset returned by [`Host::stat`], matching Node's `fs.statSync` fields used by trust stamps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileStat {
    pub ino: u64,
    pub mtime_ms: f64,
    pub size: u64,
    pub is_dir: bool,
}

/// Platform interface provided by edge runtimes (`NodeHost`, `StdHost`, or [`MemoryHost`]).
pub trait Host {
    fn path_style(&self) -> PathStyle;
    fn home_dir(&self) -> Result<String, HostError>;
    fn env_var(&self, name: &str) -> Option<String>;
    fn hostname(&self) -> String;
    fn pid(&self) -> u32;
    fn is_pid_alive(&self, pid: u32) -> bool;
    fn process_start_marker(&self, pid: u32) -> Option<String>;
    fn now_ms(&self) -> u64;
    fn fill_random(&self, dest: &mut [u8]) -> Result<(), HostError>;
    fn sleep_ms(&self, ms: u64);
    fn log_stderr(&self, message: &str);
    fn write_stderr(&self, chunk: &str) {
        self.log_stderr(chunk.trim_end_matches('\n'));
    }

    fn exists(&self, path: &str) -> bool;
    fn read_text(&self, path: &str) -> Result<String, HostError>;
    fn read_dir(&self, dir: &str) -> Result<Vec<String>, HostError>;
    fn write_text(&self, path: &str, content: &str, mode: Option<u32>) -> Result<(), HostError>;
    fn rename(&self, from: &str, to: &str) -> Result<(), HostError>;
    fn link(&self, src: &str, dst: &str) -> Result<(), HostError>;
    fn unlink(&self, path: &str) -> Result<(), HostError>;
    fn rm_force(&self, path: &str) -> Result<(), HostError>;
    fn rm_recursive(&self, path: &str) -> Result<(), HostError>;
    fn mkdir_p(&self, dir: &str, mode: Option<u32>) -> Result<(), HostError>;
    fn stat(&self, path: &str) -> Result<FileStat, HostError>;
}

const fn is_sep(style: PathStyle, ch: char) -> bool {
    match style {
        PathStyle::Posix => ch == '/',
        PathStyle::Windows => ch == '/' || ch == '\\',
    }
}

/// Matches Node's `path.posix.isAbsolute` / `path.win32.isAbsolute`.
#[must_use]
pub fn is_absolute_path(style: PathStyle, path: &str) -> bool {
    let bytes = path.as_bytes();
    match style {
        PathStyle::Posix => bytes.first() == Some(&b'/'),
        PathStyle::Windows => {
            if matches!(bytes.first(), Some(b'/' | b'\\')) {
                return true;
            }
            bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'/' | b'\\')
        }
    }
}

/// Joins a base directory and a relative child path segment using the host's separator.
#[must_use]
pub fn join_path(style: PathStyle, base: &str, child: &str) -> String {
    let sep = match style {
        PathStyle::Posix => '/',
        PathStyle::Windows => '\\',
    };
    let child_trimmed = child.trim_start_matches(|c| is_sep(style, c));
    if base.is_empty() {
        return child.to_owned();
    }
    if child_trimmed.is_empty() {
        return base.to_owned();
    }
    let already_ends_with_sep = base.chars().next_back().is_some_and(|c| is_sep(style, c));
    if already_ends_with_sep {
        format!("{base}{child_trimmed}")
    } else {
        format!("{base}{sep}{child_trimmed}")
    }
}

/// Returns the parent directory of `path`, matching Node's `path.dirname`.
#[must_use]
pub fn dirname_path(style: PathStyle, path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let trimmed = path.trim_end_matches(|c| is_sep(style, c));
    if trimmed.is_empty() {
        return match style {
            PathStyle::Posix => "/".to_owned(),
            PathStyle::Windows => "\\".to_owned(),
        };
    }
    if style == PathStyle::Windows
        && trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return format!("{trimmed}\\");
    }
    if let Some(pos) = trimmed.rfind(|c| is_sep(style, c)) {
        let prefix = &trimmed[..pos];
        if prefix.is_empty() {
            return match style {
                PathStyle::Posix => "/".to_owned(),
                PathStyle::Windows => trimmed[..=pos].to_owned(),
            };
        }
        if style == PathStyle::Windows
            && prefix.len() == 2
            && prefix.as_bytes()[0].is_ascii_alphabetic()
            && prefix.as_bytes()[1] == b':'
        {
            return format!("{prefix}\\");
        }
        return prefix.to_owned();
    }
    ".".to_owned()
}

/// Returns the final path component of `path`, matching Node's `path.basename`.
#[must_use]
pub fn basename_path(style: PathStyle, path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let without_drive = if style == PathStyle::Windows
        && path.len() >= 2
        && path.as_bytes()[0].is_ascii_alphabetic()
        && path.as_bytes()[1] == b':'
    {
        &path[2..]
    } else {
        path
    };
    let trimmed = without_drive.trim_end_matches(|c| is_sep(style, c));
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(pos) = trimmed.rfind(|c| is_sep(style, c)) {
        trimmed[pos + 1..].to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// In-memory file metadata exposed for unit tests.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryFile {
    pub content: String,
    pub mode: u32,
    pub ino: u64,
    pub mtime_ms: f64,
}

type OnReadHook = Box<dyn FnMut(&MemoryHost, &str)>;
type OnLinkHook = Box<dyn FnMut(&MemoryHost, &str, &str) -> Result<(), HostError>>;

struct MemoryState {
    path_style: PathStyle,
    home_dir: String,
    env: HashMap<String, String>,
    hostname: String,
    pid: u32,
    alive_pids: HashMap<u32, Option<String>>,
    now_ms: u64,
    rng_state: u64,
    next_ino: u64,
    files: HashMap<String, MemoryFile>,
    dirs: HashSet<String>,
    dir_modes: HashMap<String, u32>,
    stderr: Vec<String>,
    read_errors: HashMap<String, HostError>,
    unlink_errors: HashMap<String, HostError>,
    fail_next_link: Option<HostError>,
    on_read: Option<OnReadHook>,
    on_link: Option<OnLinkHook>,
}

/// Deterministic in-memory [`Host`] implementation with injectable faults for sans-IO tests.
pub struct MemoryHost {
    state: RefCell<MemoryState>,
}

impl Default for MemoryHost {
    fn default() -> Self {
        Self::new("/home/test", "test-host", 1000)
    }
}

impl MemoryHost {
    /// Creates a POSIX memory host at epoch `1_770_000_000_000` (2026-02-02) with `pid` alive.
    #[must_use]
    pub fn new(home_dir: &str, hostname: &str, pid: u32) -> Self {
        let mut alive_pids = HashMap::new();
        alive_pids.insert(pid, Some("start-self".to_owned()));
        let mut dirs = HashSet::new();
        dirs.insert("/".to_owned());
        Self {
            state: RefCell::new(MemoryState {
                path_style: PathStyle::Posix,
                home_dir: home_dir.to_owned(),
                env: HashMap::new(),
                hostname: hostname.to_owned(),
                pid,
                alive_pids,
                now_ms: 1_770_000_000_000,
                rng_state: 0x9E37_79B9_7F4A_7C15,
                next_ino: 1,
                files: HashMap::new(),
                dirs,
                dir_modes: HashMap::new(),
                stderr: Vec::new(),
                read_errors: HashMap::new(),
                unlink_errors: HashMap::new(),
                fail_next_link: None,
                on_read: None,
                on_link: None,
            }),
        }
    }

    pub fn set_path_style(&self, style: PathStyle) {
        self.state.borrow_mut().path_style = style;
    }

    pub fn set_env(&self, name: &str, value: Option<&str>) {
        let mut st = self.state.borrow_mut();
        match value {
            Some(v) => {
                st.env.insert(name.to_owned(), v.to_owned());
            }
            None => {
                st.env.remove(name);
            }
        }
    }

    pub fn set_now_ms(&self, now_ms: u64) {
        self.state.borrow_mut().now_ms = now_ms;
    }

    pub fn advance_ms(&self, delta: u64) {
        let mut st = self.state.borrow_mut();
        st.now_ms = st.now_ms.saturating_add(delta);
    }

    pub fn set_pid(&self, pid: u32, start_marker: Option<&str>) {
        let mut st = self.state.borrow_mut();
        st.pid = pid;
        st.alive_pids.insert(pid, start_marker.map(str::to_owned));
    }

    pub fn set_process(&self, pid: u32, start_marker: Option<&str>) {
        self.state
            .borrow_mut()
            .alive_pids
            .insert(pid, start_marker.map(str::to_owned));
    }

    pub fn remove_process(&self, pid: u32) {
        self.state.borrow_mut().alive_pids.remove(&pid);
    }

    pub fn set_read_error(&self, path: &str, err: Option<HostError>) {
        let mut st = self.state.borrow_mut();
        match err {
            Some(e) => {
                st.read_errors.insert(normalize(path), e);
            }
            None => {
                st.read_errors.remove(&normalize(path));
            }
        }
    }

    pub fn set_unlink_error(&self, path: &str, err: Option<HostError>) {
        let mut st = self.state.borrow_mut();
        match err {
            Some(e) => {
                st.unlink_errors.insert(normalize(path), e);
            }
            None => {
                st.unlink_errors.remove(&normalize(path));
            }
        }
    }

    pub fn fail_next_link_with(&self, err: HostError) {
        self.state.borrow_mut().fail_next_link = Some(err);
    }

    pub fn set_on_read(&self, hook: Option<OnReadHook>) {
        self.state.borrow_mut().on_read = hook;
    }

    pub fn set_on_link(&self, hook: Option<OnLinkHook>) {
        self.state.borrow_mut().on_link = hook;
    }

    pub fn insert_dir(&self, path: &str) {
        self.state.borrow_mut().dirs.insert(normalize(path));
    }

    #[must_use]
    pub fn file_snapshot(&self, path: &str) -> Option<MemoryFile> {
        self.state.borrow().files.get(&normalize(path)).cloned()
    }

    #[must_use]
    pub fn stderr_lines(&self) -> Vec<String> {
        self.state.borrow().stderr.clone()
    }

    #[must_use]
    pub fn dir_mode(&self, path: &str) -> Option<u32> {
        self.state.borrow().dir_modes.get(&normalize(path)).copied()
    }
}

fn normalize(path: &str) -> String {
    if path == "/" {
        return "/".to_owned();
    }
    let mut parts: Vec<&str> = Vec::new();
    let abs = path.starts_with('/');
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    if abs {
        format!("/{}", parts.join("/"))
    } else if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

impl Host for MemoryHost {
    fn path_style(&self) -> PathStyle {
        self.state.borrow().path_style
    }

    fn home_dir(&self) -> Result<String, HostError> {
        Ok(self.state.borrow().home_dir.clone())
    }

    fn env_var(&self, name: &str) -> Option<String> {
        self.state.borrow().env.get(name).cloned()
    }

    fn hostname(&self) -> String {
        self.state.borrow().hostname.clone()
    }

    fn pid(&self) -> u32 {
        self.state.borrow().pid
    }

    fn is_pid_alive(&self, pid: u32) -> bool {
        self.state.borrow().alive_pids.contains_key(&pid)
    }

    fn process_start_marker(&self, pid: u32) -> Option<String> {
        self.state
            .borrow()
            .alive_pids
            .get(&pid)
            .and_then(|marker| marker.clone())
    }

    fn now_ms(&self) -> u64 {
        self.state.borrow().now_ms
    }

    fn fill_random(&self, dest: &mut [u8]) -> Result<(), HostError> {
        let mut st = self.state.borrow_mut();
        for chunk in dest.chunks_mut(8) {
            // SplitMix64 deterministic PRNG for tests.
            st.rng_state = st.rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = st.rng_state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let bytes = z.to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        Ok(())
    }

    fn sleep_ms(&self, ms: u64) {
        self.advance_ms(ms);
    }

    fn log_stderr(&self, message: &str) {
        self.state.borrow_mut().stderr.push(message.to_owned());
    }

    fn write_stderr(&self, chunk: &str) {
        self.state.borrow_mut().stderr.push(chunk.to_owned());
    }

    fn exists(&self, path: &str) -> bool {
        let key = normalize(path);
        let st = self.state.borrow();
        st.files.contains_key(&key) || st.dirs.contains(&key)
    }

    fn read_text(&self, path: &str) -> Result<String, HostError> {
        let key = normalize(path);
        let hook = self.state.borrow_mut().on_read.take();
        if let Some(mut f) = hook {
            f(self, &key);
            if self.state.borrow().on_read.is_none() {
                self.state.borrow_mut().on_read = Some(f);
            }
        }
        let st = self.state.borrow();
        if let Some(err) = st.read_errors.get(&key) {
            return Err(err.clone());
        }
        if st.dirs.contains(&key) {
            return Err(HostError::is_a_directory(path));
        }
        st.files
            .get(&key)
            .map(|f| f.content.clone())
            .ok_or_else(|| HostError::not_found(path))
    }

    fn read_dir(&self, dir: &str) -> Result<Vec<String>, HostError> {
        let key = normalize(dir);
        let st = self.state.borrow();
        if st.files.contains_key(&key) {
            return Err(HostError::new(
                HostErrorKind::NotADirectory,
                Some("ENOTDIR"),
                format!("ENOTDIR: not a directory, scandir '{dir}'"),
            ));
        }
        if !st.dirs.contains(&key) {
            return Err(HostError::not_found(dir));
        }
        let prefix = if key == "/" {
            "/".to_owned()
        } else {
            format!("{key}/")
        };
        let mut names = HashSet::new();
        for path in st.files.keys().chain(st.dirs.iter()) {
            if let Some(rest) = path.strip_prefix(&prefix)
                && !rest.is_empty()
                && !rest.contains('/')
            {
                names.insert(rest.to_owned());
            }
        }
        let mut entries: Vec<String> = names.into_iter().collect();
        entries.sort();
        Ok(entries)
    }

    fn write_text(&self, path: &str, content: &str, mode: Option<u32>) -> Result<(), HostError> {
        let key = normalize(path);
        let mut st = self.state.borrow_mut();
        if st.dirs.contains(&key) {
            return Err(HostError::is_a_directory(path));
        }
        let ino = st.next_ino;
        st.next_ino += 1;
        let mtime_ms = st.now_ms as f64;
        let existing_mode = st.files.get(&key).map(|f| f.mode);
        let resolved_mode = mode.or(existing_mode).unwrap_or(0o644) & 0o777;
        st.files.insert(
            key,
            MemoryFile {
                content: content.to_owned(),
                mode: resolved_mode,
                ino,
                mtime_ms,
            },
        );
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), HostError> {
        let src = normalize(from);
        let dst = normalize(to);
        let mut st = self.state.borrow_mut();
        let file = st
            .files
            .remove(&src)
            .ok_or_else(|| HostError::not_found(from))?;
        st.files.insert(dst, file);
        Ok(())
    }

    fn link(&self, src: &str, dst: &str) -> Result<(), HostError> {
        let src_key = normalize(src);
        let dst_key = normalize(dst);
        let hook = self.state.borrow_mut().on_link.take();
        if let Some(mut f) = hook {
            let res = f(self, &src_key, &dst_key);
            if self.state.borrow().on_link.is_none() {
                self.state.borrow_mut().on_link = Some(f);
            }
            res?;
        }
        let mut st = self.state.borrow_mut();
        if let Some(err) = st.fail_next_link.take() {
            return Err(err);
        }
        if st.files.contains_key(&dst_key) || st.dirs.contains(&dst_key) {
            return Err(HostError::already_exists(dst));
        }
        let file = st
            .files
            .get(&src_key)
            .cloned()
            .ok_or_else(|| HostError::not_found(src))?;
        st.files.insert(dst_key, file);
        Ok(())
    }

    fn unlink(&self, path: &str) -> Result<(), HostError> {
        let key = normalize(path);
        let mut st = self.state.borrow_mut();
        if let Some(err) = st.unlink_errors.get(&key) {
            return Err(err.clone());
        }
        if st.dirs.contains(&key) {
            return Err(HostError::new(
                HostErrorKind::PermissionDenied,
                Some("EPERM"),
                format!("EPERM: operation not permitted, unlink '{path}'"),
            ));
        }
        if st.files.remove(&key).is_none() {
            return Err(HostError::not_found(path));
        }
        Ok(())
    }

    fn rm_force(&self, path: &str) -> Result<(), HostError> {
        let key = normalize(path);
        let mut st = self.state.borrow_mut();
        st.files.remove(&key);
        st.dirs.remove(&key);
        Ok(())
    }

    fn rm_recursive(&self, path: &str) -> Result<(), HostError> {
        let key = normalize(path);
        let prefix = if key == "/" {
            "/".to_owned()
        } else {
            format!("{key}/")
        };
        let mut st = self.state.borrow_mut();
        st.files.retain(|p, _| p != &key && !p.starts_with(&prefix));
        st.dirs.retain(|p| p != &key && !p.starts_with(&prefix));
        st.dir_modes
            .retain(|p, _| p != &key && !p.starts_with(&prefix));
        st.read_errors
            .retain(|p, _| p != &key && !p.starts_with(&prefix));
        st.unlink_errors
            .retain(|p, _| p != &key && !p.starts_with(&prefix));
        Ok(())
    }

    fn mkdir_p(&self, dir: &str, mode: Option<u32>) -> Result<(), HostError> {
        let key = normalize(dir);
        let mut st = self.state.borrow_mut();
        let resolved_mode = mode.unwrap_or(0o755) & 0o777;
        let mut current = String::new();
        for seg in key.split('/') {
            if seg.is_empty() {
                current.push('/');
                st.dirs.insert("/".to_owned());
                continue;
            }
            if current.ends_with('/') || current.is_empty() {
                current.push_str(seg);
            } else {
                current.push('/');
                current.push_str(seg);
            }
            if st.files.contains_key(&current) {
                return Err(HostError::already_exists(&current));
            }
            if st.dirs.insert(current.clone()) {
                st.dir_modes.insert(current.clone(), resolved_mode);
            }
        }
        Ok(())
    }

    fn stat(&self, path: &str) -> Result<FileStat, HostError> {
        let key = normalize(path);
        let st = self.state.borrow();
        if let Some(f) = st.files.get(&key) {
            return Ok(FileStat {
                ino: f.ino,
                mtime_ms: f.mtime_ms,
                size: f.content.len() as u64,
                is_dir: false,
            });
        }
        if st.dirs.contains(&key) {
            return Ok(FileStat {
                ino: 0,
                mtime_ms: 0.0,
                size: 0,
                is_dir: true,
            });
        }
        Err(HostError::not_found(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_helpers_handle_posix_and_windows() {
        assert!(is_absolute_path(PathStyle::Posix, "/tmp/a"));
        assert!(!is_absolute_path(PathStyle::Posix, "./tmp"));
        assert!(!is_absolute_path(PathStyle::Posix, "~/x"));
        assert!(is_absolute_path(PathStyle::Windows, r"C:\Users\me"));
        assert!(is_absolute_path(PathStyle::Windows, "C:/Users/me"));
        assert!(is_absolute_path(PathStyle::Windows, r"\\server\share"));
        assert!(!is_absolute_path(PathStyle::Windows, "data"));

        assert_eq!(
            join_path(PathStyle::Posix, "/home/u", ".agent-comms"),
            "/home/u/.agent-comms"
        );
        assert_eq!(join_path(PathStyle::Posix, "/", "tmp"), "/tmp");
        assert_eq!(join_path(PathStyle::Windows, r"C:\a", "b"), r"C:\a\b");

        assert_eq!(dirname_path(PathStyle::Posix, "/a/b/c.json"), "/a/b");
        assert_eq!(dirname_path(PathStyle::Posix, "/file.json"), "/");
        assert_eq!(
            dirname_path(PathStyle::Windows, r"C:\dir\file.json"),
            r"C:\dir"
        );
        assert_eq!(dirname_path(PathStyle::Windows, r"C:\file.json"), r"C:\");

        assert_eq!(basename_path(PathStyle::Posix, ""), "");
        assert_eq!(basename_path(PathStyle::Posix, "/"), "");
        assert_eq!(basename_path(PathStyle::Posix, "///"), "");
        assert_eq!(basename_path(PathStyle::Posix, "/a/b/"), "b");
        assert_eq!(basename_path(PathStyle::Posix, "/a/b"), "b");
        assert_eq!(basename_path(PathStyle::Posix, "b"), "b");
        assert_eq!(basename_path(PathStyle::Windows, ""), "");
        assert_eq!(basename_path(PathStyle::Windows, r"C:\"), "");
        assert_eq!(basename_path(PathStyle::Windows, "C:"), "");
        assert_eq!(basename_path(PathStyle::Windows, r"C:\a\b\"), "b");
        assert_eq!(basename_path(PathStyle::Windows, "C:foo"), "foo");
        assert_eq!(basename_path(PathStyle::Windows, r"\\"), "");
    }
}
