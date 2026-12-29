//! Claude Code pending-event store, wake marker, and pure-Rust hook drain runner
//! (`src/bridges/claude-code/pending.ts` + `hooks/drain.sh`, `cbc3932` / `b399b38`).

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_comms_core::bridge_pure::{
    extract_streaming_behavior, is_actionable_event, quote_delivery_event,
};
use agent_comms_core::host::Host as _;
use agent_comms_types::{DeliveryEvent, StreamingBehavior};

use crate::std_host::StdHost;

const MAX_PID_ANCESTORS: usize = 10;
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Directory holding Claude Code pending-delivery JSONL files under `home`.
#[must_use]
pub fn pending_dir(home: &Path) -> PathBuf {
    home.join(".agents").join("bus").join("pending")
}

/// Replaces non-alphanumeric characters in `cwd` with `_`, matching `hooks/drain.sh` and `pending.ts`.
#[must_use]
pub fn cwd_slug(cwd: &str) -> String {
    cwd.chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

/// Computes the pending JSONL path for `(cwd, claude_pid)` under `home`.
#[must_use]
pub fn pending_file_path(cwd: &str, claude_pid: Option<u32>, home: &Path) -> PathBuf {
    let slug = cwd_slug(cwd);
    let name = match claude_pid {
        Some(pid) => format!("claude-code--{slug}--{pid}.jsonl"),
        None => format!("claude-code--{slug}.jsonl"),
    };
    pending_dir(home).join(name)
}

/// Companion wake-marker file `<pending>.wake`.
#[must_use]
pub fn wake_marker_path(pending_file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.wake", pending_file.display()))
}

/// Companion Stop-hook waiter lock `<pending>.waiter`.
#[must_use]
pub fn waiter_file_path(pending_file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.waiter", pending_file.display()))
}

/// Returns whether `event` should wake an idle Claude Code session (`Stop` `--wait` hook).
#[must_use]
pub fn wakes_session(event: &DeliveryEvent) -> bool {
    is_actionable_event(event) && extract_streaming_behavior(event) != Some(StreamingBehavior::Info)
}

/// Appends one formatted event line to `pending_file` and, when actionable, writes `.wake` afterwards.
///
/// # Errors
///
/// Propagates directory or file creation/write failures.
pub fn record_pending_event(pending_file: &Path, event: &DeliveryEvent) -> Result<bool, String> {
    if let Some(parent) = pending_file.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create pending dir {}: {err}", parent.display()))?;
    }
    let line = quote_delivery_event(event);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(pending_file)
        .map_err(|err| {
            format!(
                "failed to open pending file {}: {err}",
                pending_file.display()
            )
        })?;
    writeln!(file, "{line}").map_err(|err| {
        format!(
            "failed to append pending event to {}: {err}",
            pending_file.display()
        )
    })?;
    drop(file);

    let wakes = wakes_session(event);
    if wakes {
        let wake = wake_marker_path(pending_file);
        fs::write(&wake, b"")
            .map_err(|err| format!("failed to write wake marker {}: {err}", wake.display()))?;
    }
    Ok(wakes)
}

/// Clears the wake marker first and atomically renames + reads `pending_file`.
///
/// Removing `.wake` prior to renaming avoids stranding an event written concurrently with the
/// rename without a wake marker.
///
/// # Errors
///
/// Propagates unexpected filesystem errors other than `NotFound`.
pub fn drain_pending_events(pending_file: &Path) -> Result<Vec<String>, String> {
    let _ = fs::remove_file(wake_marker_path(pending_file));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let draining = PathBuf::from(format!(
        "{}.draining-{}-{nanos}",
        pending_file.display(),
        std::process::id()
    ));
    match fs::rename(pending_file, &draining) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(format!(
                "failed to atomically rename {} to {}: {err}",
                pending_file.display(),
                draining.display()
            ));
        }
    }
    let content = fs::read_to_string(&draining)
        .map_err(|err| format!("failed to read drained file {}: {err}", draining.display()))?;
    let _ = fs::remove_file(&draining);
    Ok(content
        .lines()
        // Indentation marks the continuation of a message, so only the end is trimmed.
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

fn parse_session_suffix_pid(suffix: &str) -> Option<u32> {
    let rest = suffix.strip_prefix("--")?;
    let digits_end = rest.find(".jsonl")?;
    let tail = &rest[digits_end + ".jsonl".len()..];
    if !tail.is_empty() && tail != ".wake" && tail != ".waiter" {
        return None;
    }
    let pid_str = &rest[..digits_end];
    if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pid = pid_str.parse::<u32>().ok()?;
    if pid <= 1 { None } else { Some(pid) }
}

/// Best-effort cleanup of stale pending/wake/waiter files whose Claude Code PID is dead.
pub fn cleanup_stale_pending_files(cwd: &str, home: &Path) {
    let dir = pending_dir(home);
    let prefix = format!("claude-code--{}", cwd_slug(cwd));
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let host = StdHost::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(suffix) = name_str.strip_prefix(&prefix) else {
            continue;
        };
        let Some(pid) = parse_session_suffix_pid(suffix) else {
            continue;
        };
        if !host.is_pid_alive(pid) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn is_claude_process_name(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed == "claude" || trimmed.ends_with("/claude") {
        return true;
    }
    if let Some((_, tail)) = trimmed.rsplit_once("/claude/versions/") {
        return tail.chars().next().is_some_and(|ch| ch.is_ascii_digit());
    }
    false
}

/// Walks up ancestor PIDs to locate the owning Claude Code CLI process when launched inside it.
#[must_use]
pub fn find_claude_pid() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let mut pid = parent_pid_self()?;
        for _ in 0..MAX_PID_ANCESTORS {
            if pid <= 1 {
                return None;
            }
            if linux_pid_matches_claude(pid) {
                return Some(pid);
            }
            pid = linux_parent_pid(pid)?;
        }
        None
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let mut pid = parent_pid_self()?;
        for _ in 0..MAX_PID_ANCESTORS {
            if pid <= 1 {
                return None;
            }
            let out = std::process::Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "ppid=,comm="])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let trimmed = text.trim();
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let ppid = parts.next()?.trim().parse::<u32>().ok()?;
            let comm = parts.next()?.trim();
            if is_claude_process_name(comm) {
                return Some(pid);
            }
            pid = ppid;
        }
        None
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(unix)]
fn parent_pid_self() -> Option<u32> {
    let raw = rustix::process::getppid()?.as_raw_nonzero().get();
    u32::try_from(raw).ok()
}

#[cfg(target_os = "linux")]
fn linux_parent_pid(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = stat.rfind(')')?;
    let after = stat.get(rparen + 1..)?.trim_start();
    // fields: <state> <ppid> ...
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse::<u32>().ok()
}

#[cfg(target_os = "linux")]
fn linux_pid_matches_claude(pid: u32) -> bool {
    if let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline"))
        && let Some(arg0_bytes) = cmdline.split(|b| *b == 0).next()
        && let Ok(arg0) = std::str::from_utf8(arg0_bytes)
        && is_claude_process_name(arg0)
    {
        return true;
    }
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .is_some_and(|comm| is_claude_process_name(&comm))
}

struct WaiterGuard {
    waiter_path: PathBuf,
    own_pid: String,
}

impl WaiterGuard {
    fn is_owner(&self) -> bool {
        fs::read_to_string(&self.waiter_path)
            .ok()
            .is_some_and(|s| s.trim() == self.own_pid)
    }
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if self.is_owner() {
            let _ = fs::remove_file(&self.waiter_path);
        }
    }
}

/// Formats drained events onto `stderr` and returns exit code `2` when present (`0` otherwise).
#[must_use]
pub fn run_drain(
    wait: bool,
    cwd: &str,
    claude_pid: Option<u32>,
    home: &Path,
    stderr: &mut dyn Write,
) -> u8 {
    let pending = pending_file_path(cwd, claude_pid, home);
    if !wait {
        return match drain_pending_events(&pending) {
            Ok(lines) if !lines.is_empty() => emit_drained(&lines, stderr),
            _ => 0,
        };
    }

    let Some(target_claude_pid) = claude_pid else {
        return 0;
    };
    let Some(parent) = pending.parent() else {
        return 0;
    };
    if fs::create_dir_all(parent).is_err() {
        return 0;
    }
    let waiter_path = waiter_file_path(&pending);
    let own_pid = std::process::id().to_string();
    if fs::write(&waiter_path, own_pid.as_bytes()).is_err() {
        return 0;
    }
    let guard = WaiterGuard {
        waiter_path,
        own_pid,
    };
    let wake = wake_marker_path(&pending);
    let host = StdHost::new();

    while guard.is_owner() && host.is_pid_alive(target_claude_pid) {
        if wake.exists()
            && let Ok(lines) = drain_pending_events(&pending)
            && !lines.is_empty()
        {
            return emit_drained(&lines, stderr);
        }
        thread::sleep(WAIT_POLL_INTERVAL);
    }
    0
}

fn emit_drained(lines: &[String], stderr: &mut dyn Write) -> u8 {
    let _ = writeln!(stderr, "Pending agent-comms messages:");
    for line in lines {
        let _ = writeln!(stderr, "  {}", marked(line));
    }
    2
}

/// `line` with the message marker, unless it continues the message above.
#[must_use]
pub fn marked(line: &str) -> String {
    if line.starts_with(' ') {
        line.to_owned()
    } else {
        format!("📬 {line}")
    }
}

/// Puts drained lines back, ahead of anything recorded since, when they did not reach the agent
/// after all. `wake` restores the marker that woke an idle session for them.
///
/// # Errors
///
/// Propagates directory or file creation/write failures.
pub fn restore_pending_lines(
    pending_file: &Path,
    lines: &[String],
    wake: bool,
) -> Result<(), String> {
    if lines.is_empty() {
        return Ok(());
    }
    let failed =
        |err: std::io::Error| format!("failed to restore {}: {err}", pending_file.display());
    let since = PathBuf::from(format!(
        "{}.restoring-{}",
        pending_file.display(),
        std::process::id()
    ));
    let newer = match fs::rename(pending_file, &since) {
        Ok(()) => fs::read_to_string(&since).map_err(failed)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(failed(err)),
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(pending_file)
        .map_err(failed)?;
    for line in lines {
        writeln!(file, "{line}").map_err(failed)?;
    }
    file.write_all(newer.as_bytes()).map_err(failed)?;
    let _ = fs::remove_file(&since);
    if wake {
        fs::write(wake_marker_path(pending_file), b"").map_err(failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_comms_types::{DmMessage, MessageDelivery, RoomMessage};

    fn make_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "agent-comms-drain-{name}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn dm_event(behavior: Option<StreamingBehavior>) -> DeliveryEvent {
        DeliveryEvent::Dm {
            message: DmMessage {
                id: "m1".to_owned(),
                from: "alice".to_owned(),
                to: "bob".to_owned(),
                content: "hello".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                read_by: Vec::new(),
                streaming_behavior: behavior,
            },
        }
    }

    #[test]
    fn restored_lines_come_back_first_and_wake_again() {
        let home = make_dir("restore");
        let pending = pending_file_path("/tmp/repo", Some(7), &home);
        record_pending_event(&pending, &dm_event(None)).expect("record");
        let lines = drain_pending_events(&pending).expect("drain");
        record_pending_event(&pending, &dm_event(Some(StreamingBehavior::Info))).expect("record");

        restore_pending_lines(&pending, &lines, true).expect("restore");
        assert!(wake_marker_path(&pending).exists());
        let back = drain_pending_events(&pending).expect("drain again");
        assert_eq!(back.len(), 2);
        assert_eq!(back.first(), lines.first());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn pending_record_wake_and_atomic_drain_exit_codes() {
        let home = make_dir("drain");
        let pending = pending_file_path("/tmp/my repo", Some(4242), &home);
        let wake = wake_marker_path(&pending);

        let mut stderr = Vec::new();
        assert_eq!(
            run_drain(false, "/tmp/my repo", Some(4242), &home, &mut stderr),
            0
        );
        assert!(stderr.is_empty());

        // Informational status event appends without creating wake marker.
        let status = DeliveryEvent::DeliveryStatus {
            id: None,
            message_id: "m0".to_owned(),
            agent: "alice".to_owned(),
            delivery: MessageDelivery::Delivered,
            room: None,
        };
        assert!(!record_pending_event(&pending, &status).expect("record status"));
        assert!(!wake.exists());

        // Actionable DM with steer creates wake marker.
        assert!(
            record_pending_event(&pending, &dm_event(Some(StreamingBehavior::Steer)))
                .expect("record dm")
        );
        assert!(wake.exists());

        // Info hint on DM stays non-waking.
        let room_info = DeliveryEvent::RoomMessage {
            message: RoomMessage {
                id: "m2".to_owned(),
                from: "alice".to_owned(),
                room: "lobby".to_owned(),
                content: "fyi".to_owned(),
                timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
                reply_to: None,
                read_by: Vec::new(),
                streaming_behavior: Some(StreamingBehavior::Info),
            },
        };
        assert!(!wakes_session(&room_info));

        stderr.clear();
        let code = run_drain(false, "/tmp/my repo", Some(4242), &home, &mut stderr);
        assert_eq!(code, 2);
        let text = String::from_utf8(stderr).expect("utf8");
        assert!(text.contains("Pending agent-comms messages:"));
        assert!(text.contains("📬 [DM from alice]: hello"));
        assert!(!pending.exists());
        assert!(!wake.exists());

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn waiter_exits_when_claude_pid_is_absent_and_cleanup_removes_dead_pids() {
        let home = make_dir("waiter");
        let mut stderr = Vec::new();
        assert_eq!(run_drain(true, "/tmp/proj", None, &home, &mut stderr), 0);

        let dead_pending = pending_file_path("/tmp/proj", Some(999_999_999), &home);
        fs::create_dir_all(dead_pending.parent().expect("parent")).expect("mkdir");
        fs::write(&dead_pending, b"stale\n").expect("write dead");
        fs::write(wake_marker_path(&dead_pending), b"").expect("write wake");
        fs::write(waiter_file_path(&dead_pending), b"1").expect("write waiter");

        cleanup_stale_pending_files("/tmp/proj", &home);
        assert!(!dead_pending.exists());
        assert!(!wake_marker_path(&dead_pending).exists());
        assert!(!waiter_file_path(&dead_pending).exists());

        assert!(is_claude_process_name("claude"));
        assert!(is_claude_process_name("/usr/local/bin/claude"));
        assert!(is_claude_process_name(
            "/home/u/.local/share/claude/versions/2.1.336"
        ));
        assert!(!is_claude_process_name("/bin/bash"));

        let _ = fs::remove_dir_all(&home);
    }
}
