//! Standard OS/filesystem host adapter for the native `agent-comms` binary.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_comms_core::host::{FileStat, Host, HostError, HostErrorKind, PathStyle};

#[cfg(target_os = "linux")]
const PROC_STAT_START_TIME_INDEX: usize = 19;

/// Native [`Host`] implementation backed by `std` and platform syscalls (`rustix` on Unix).
#[derive(Debug, Default, Clone)]
pub struct StdHost {
    hostname: OnceLock<String>,
    own_start_marker: OnceLock<Option<String>>,
}

impl StdHost {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn resolve_hostname() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(val) = env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    if let Ok(out) = Command::new("hostname").output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !text.is_empty() {
            return text;
        }
    }
    "localhost".to_owned()
}

fn read_process_start_marker(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close_paren = stat.rfind(')')?;
        let rest = stat.get(close_paren + 2..)?;
        rest.split(' ')
            .nth(PROC_STAT_START_TIME_INDEX)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let out = Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .env("LC_ALL", "C")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let collapsed = String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if collapsed.is_empty() {
            None
        } else {
            Some(collapsed)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

fn map_io_error(err: &io::Error, path: &str, op: &str) -> HostError {
    match err.kind() {
        io::ErrorKind::NotFound => HostError::not_found(path),
        io::ErrorKind::AlreadyExists => HostError::already_exists(path),
        io::ErrorKind::IsADirectory => HostError::is_a_directory(path),
        io::ErrorKind::NotADirectory => HostError::new(
            HostErrorKind::NotADirectory,
            Some("ENOTDIR"),
            format!("ENOTDIR: not a directory, {op} '{path}'"),
        ),
        io::ErrorKind::PermissionDenied => HostError::new(
            HostErrorKind::PermissionDenied,
            Some("EPERM"),
            format!("EPERM: operation not permitted, {op} '{path}'"),
        ),
        _ => HostError::new(
            HostErrorKind::Other,
            None::<&str>,
            format!("{err} ({path})"),
        ),
    }
}

/// Creates a brand-new file with owner-only permissions (`0o600` on Unix), failing with `EEXIST` if it already exists.
///
/// # Errors
///
/// Returns [`HostError`] (`AlreadyExists` / `EEXIST` if the target file exists, or I/O error).
pub fn write_file_exclusive_0600(path: &str, content: &str) -> Result<(), HostError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|err| map_io_error(&err, path, "open"))?;
    file.write_all(content.as_bytes())
        .map_err(|err| map_io_error(&err, path, "write"))
}

impl Host for StdHost {
    fn path_style(&self) -> PathStyle {
        #[cfg(windows)]
        {
            PathStyle::Windows
        }
        #[cfg(not(windows))]
        {
            PathStyle::Posix
        }
    }

    fn home_dir(&self) -> Result<String, HostError> {
        #[cfg(windows)]
        {
            if let Ok(val) = env::var("USERPROFILE")
                && !val.is_empty()
            {
                return Ok(val);
            }
            if let (Ok(drive), Ok(home_path)) = (env::var("HOMEDRIVE"), env::var("HOMEPATH")) {
                let combined = format!("{drive}{home_path}");
                if !combined.is_empty() {
                    return Ok(combined);
                }
            }
        }
        if let Ok(val) = env::var("HOME")
            && !val.is_empty()
        {
            return Ok(val);
        }
        env::home_dir()
            .and_then(|p| p.to_str().map(str::to_owned))
            .ok_or_else(|| {
                HostError::new(
                    HostErrorKind::Other,
                    None::<&str>,
                    "cannot determine home directory",
                )
            })
    }

    fn env_var(&self, name: &str) -> Option<String> {
        env::var(name).ok()
    }

    fn hostname(&self) -> String {
        self.hostname.get_or_init(resolve_hostname).clone()
    }

    fn pid(&self) -> u32 {
        std::process::id()
    }

    fn is_pid_alive(&self, pid: u32) -> bool {
        #[cfg(unix)]
        {
            let Ok(raw) = i32::try_from(pid) else {
                return false;
            };
            let Some(target) = rustix::process::Pid::from_raw(raw) else {
                return false;
            };
            matches!(
                rustix::process::test_kill_process(target),
                Ok(()) | Err(rustix::io::Errno::PERM)
            )
        }
        #[cfg(not(unix))]
        {
            if pid == 0 {
                return false;
            }
            if pid == self.pid() {
                return true;
            }
            let Ok(out) = Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .output()
            else {
                return false;
            };
            if !out.status.success() {
                return false;
            }
            let pid_text = pid.to_string();
            String::from_utf8_lossy(&out.stdout).lines().any(|line| {
                let needle = format!(",\"{pid_text}\",");
                line.contains(&needle)
            })
        }
    }

    fn process_start_marker(&self, pid: u32) -> Option<String> {
        if pid == self.pid() {
            return self
                .own_start_marker
                .get_or_init(|| read_process_start_marker(pid))
                .clone();
        }
        read_process_start_marker(pid)
    }

    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    fn fill_random(&self, dest: &mut [u8]) -> Result<(), HostError> {
        getrandom::fill(dest).map_err(|err| {
            HostError::new(
                HostErrorKind::Other,
                None::<&str>,
                format!("getrandom: {err}"),
            )
        })
    }

    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn log_stderr(&self, message: &str) {
        eprintln!("{message}");
    }

    fn write_stderr(&self, chunk: &str) {
        let _ = io::stderr().write_all(chunk.as_bytes());
    }

    fn exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    fn read_text(&self, path: &str) -> Result<String, HostError> {
        fs::read_to_string(path).map_err(|err| map_io_error(&err, path, "open"))
    }

    fn read_dir(&self, dir: &str) -> Result<Vec<String>, HostError> {
        let entries = fs::read_dir(dir).map_err(|err| map_io_error(&err, dir, "scandir"))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| map_io_error(&err, dir, "scandir"))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    fn write_text(&self, path: &str, content: &str, mode: Option<u32>) -> Result<(), HostError> {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(m);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut file = opts
            .open(path)
            .map_err(|err| map_io_error(&err, path, "open"))?;
        file.write_all(content.as_bytes())
            .map_err(|err| map_io_error(&err, path, "write"))
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), HostError> {
        fs::rename(from, to).map_err(|err| map_io_error(&err, to, "rename"))
    }

    fn link(&self, src: &str, dst: &str) -> Result<(), HostError> {
        fs::hard_link(src, dst).map_err(|err| map_io_error(&err, dst, "link"))
    }

    fn unlink(&self, path: &str) -> Result<(), HostError> {
        fs::remove_file(path).map_err(|err| map_io_error(&err, path, "unlink"))
    }

    fn rm_force(&self, path: &str) -> Result<(), HostError> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(map_io_error(&err, path, "rm")),
        }
    }

    fn rm_recursive(&self, path: &str) -> Result<(), HostError> {
        match fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotADirectory => self.rm_force(path),
            Err(err) => Err(map_io_error(&err, path, "rm")),
        }
    }

    fn mkdir_p(&self, dir: &str, mode: Option<u32>) -> Result<(), HostError> {
        if dir.is_empty() {
            return Ok(());
        }
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::DirBuilderExt as _;
            return fs::DirBuilder::new()
                .recursive(true)
                .mode(m)
                .create(dir)
                .map_err(|err| map_io_error(&err, dir, "mkdir"));
        }
        #[cfg(not(unix))]
        let _ = mode;
        fs::create_dir_all(dir).map_err(|err| map_io_error(&err, dir, "mkdir"))
    }

    fn stat(&self, path: &str) -> Result<FileStat, HostError> {
        let meta = fs::metadata(path).map_err(|err| map_io_error(&err, path, "stat"))?;
        #[cfg(unix)]
        let ino = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let ino = 0;
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        Ok(FileStat {
            ino,
            mtime_ms,
            size: meta.len(),
            is_dir: meta.is_dir(),
        })
    }
}
