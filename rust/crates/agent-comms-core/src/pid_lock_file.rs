//! PID-based lock files with host + start-marker staleness verification and takeover serialization.

use std::fmt;

use agent_comms_types::CommsError;

use crate::host::{Host, HostError, HostErrorKind};
use crate::ordered_json::hex_encode_lower;

const CLAIM_NONCE_BYTES: usize = 16;

/// Total time a writer waits for another process's write to the same file to finish.
pub const WRITE_LOCK_WAIT_MS: u64 = 5000;
/// Poll interval while waiting for a write lock.
pub const WRITE_LOCK_POLL_MS: u64 = 10;
/// Error code for [`WriteLockTimeoutError`].
pub const WRITE_LOCK_TIMEOUT: &str = "WRITE_LOCK_TIMEOUT";

/// Returned when the write lock of a file stays held by a live process beyond [`WRITE_LOCK_WAIT_MS`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteLockTimeoutError {
    pub file: String,
    pub message: String,
    pub code: String,
}

impl WriteLockTimeoutError {
    #[must_use]
    pub fn new(file: impl Into<String>) -> Self {
        let file = file.into();
        let lock = write_lock_for(&file);
        let message = format!(
            "Timed out waiting for another process to finish writing {file}; nothing was written. If no other agent-comms process is running, remove {lock}."
        );
        Self {
            file,
            message,
            code: WRITE_LOCK_TIMEOUT.to_owned(),
        }
    }

    #[must_use]
    pub fn into_comms_error(self) -> CommsError {
        CommsError::new(self.message, self.code)
    }
}

impl fmt::Display for WriteLockTimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WriteLockTimeoutError {}

/// Outcome of a single [`try_acquire_lock`] attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquireLockResult {
    Acquired,
    Busy { held_by: Option<u32> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LockHolder {
    pid: Option<u32>,
    host: Option<String>,
    start: Option<String>,
}

/// Parses leading base-10 integer matching JavaScript's `Number.parseInt(content.trim(), 10)`.
fn pid_of(content: &str) -> Option<u32> {
    let trimmed = content.trim();
    let mut digits_end = 0usize;
    for (idx, b) in trimmed.bytes().enumerate() {
        if b.is_ascii_digit() {
            digits_end = idx + 1;
        } else {
            break;
        }
    }
    if digits_end == 0 {
        return None;
    }
    trimmed[..digits_end].parse::<u32>().ok()
}

fn holder_of(content: &str) -> LockHolder {
    let mut lines = content.split('\n');
    let _pid_line = lines.next();
    let _nonce_line = lines.next();
    let host = lines.next().filter(|s| !s.is_empty()).map(str::to_owned);
    let start = lines.next().filter(|s| !s.is_empty()).map(str::to_owned);
    LockHolder {
        pid: pid_of(content),
        host,
        start,
    }
}

fn holder_may_be_alive(host: &dyn Host, holder: &LockHolder) -> bool {
    let Some(pid) = holder.pid else {
        return false;
    };
    let own_host = host.hostname();
    if let Some(ref recorded_host) = holder.host
        && recorded_host != &own_host
    {
        return true;
    }
    if !host.is_pid_alive(pid) {
        return false;
    }
    let Some(ref recorded_start) = holder.start else {
        return true;
    };
    let Some(current_start) = host.process_start_marker(pid) else {
        return true;
    };
    current_start == *recorded_start
}

fn read_lock_content(host: &dyn Host, lock_file: &str) -> Result<Option<String>, HostError> {
    match host.read_text(lock_file) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind == HostErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn read_lock_pid(host: &dyn Host, lock_file: &str) -> Result<Option<u32>, HostError> {
    Ok(read_lock_content(host, lock_file)?.and_then(|c| pid_of(&c)))
}

/// Returns the PID recorded at `lock_file` if its holder cannot be proven dead (including self).
///
/// # Errors
///
/// Propagates non-`NotFound` host read errors.
pub fn live_lock_holder(host: &dyn Host, lock_file: &str) -> Result<Option<u32>, HostError> {
    let Some(content) = read_lock_content(host, lock_file)? else {
        return Ok(None);
    };
    let holder = holder_of(&content);
    Ok(if holder_may_be_alive(host, &holder) {
        holder.pid
    } else {
        None
    })
}

fn is_stale(host: &dyn Host, content: &str) -> bool {
    let holder = holder_of(content);
    let own_host = host.hostname();
    let is_this_process = holder.pid == Some(host.pid())
        && (holder.host.is_none() || holder.host.as_deref() == Some(own_host.as_str()));
    is_this_process || !holder_may_be_alive(host, &holder)
}

fn claim_exclusive(host: &dyn Host, file: &str) -> Result<bool, HostError> {
    let pid = host.pid();
    let tmp_file = format!("{file}.{pid}.tmp");
    let mut nonce = [0u8; CLAIM_NONCE_BYTES];
    host.fill_random(&mut nonce)?;
    let own_host = host.hostname();
    let own_start = host.process_start_marker(pid).unwrap_or_default();
    let payload = format!(
        "{pid}\n{}\n{own_host}\n{own_start}\n",
        hex_encode_lower(&nonce)
    );
    host.write_text(&tmp_file, &payload, None)?;
    let res = host.link(&tmp_file, file);
    let _ = host.rm_force(&tmp_file);
    match res {
        Ok(()) => Ok(true),
        Err(err) if err.kind == HostErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err),
    }
}

fn remove_if_unchanged(
    host: &dyn Host,
    file: &str,
    expected_content: &str,
) -> Result<(), HostError> {
    if read_lock_content(host, file)?.as_deref() == Some(expected_content) {
        host.rm_force(file)?;
    }
    Ok(())
}

fn remove_stale_lock(
    host: &dyn Host,
    lock_file: &str,
    stale_content: &str,
) -> Result<bool, HostError> {
    let takeover_file = format!("{lock_file}.takeover");
    if !claim_exclusive(host, &takeover_file)? {
        if let Some(takeover) = read_lock_content(host, &takeover_file)?
            && is_stale(host, &takeover)
        {
            remove_if_unchanged(host, &takeover_file, &takeover)?;
        }
        return Ok(false);
    }
    let remove_res = remove_if_unchanged(host, lock_file, stale_content);
    let _ = host.rm_force(&takeover_file);
    remove_res?;
    Ok(true)
}

/// Attempts to claim `lock_file` exclusively, clearing a proven-stale claim under a `.takeover` guard.
///
/// # Errors
///
/// Propagates unexpected host I/O or RNG failures.
pub fn try_acquire_lock(host: &dyn Host, lock_file: &str) -> Result<AcquireLockResult, HostError> {
    if claim_exclusive(host, lock_file)? {
        return Ok(AcquireLockResult::Acquired);
    }
    let content = read_lock_content(host, lock_file)?;
    if let Some(ref c) = content
        && !is_stale(host, c)
    {
        return Ok(AcquireLockResult::Busy { held_by: pid_of(c) });
    }
    if let Some(ref c) = content
        && !remove_stale_lock(host, lock_file, c)?
    {
        return Ok(AcquireLockResult::Busy {
            held_by: read_lock_pid(host, lock_file)?,
        });
    }
    if claim_exclusive(host, lock_file)? {
        return Ok(AcquireLockResult::Acquired);
    }
    Ok(AcquireLockResult::Busy {
        held_by: read_lock_pid(host, lock_file)?,
    })
}

/// Releases `lock_file` only if this process on this host holds it.
///
/// # Errors
///
/// Propagates non-`NotFound` host read/remove errors.
pub fn release_lock_file(host: &dyn Host, lock_file: &str) -> Result<(), HostError> {
    let Some(content) = read_lock_content(host, lock_file)? else {
        return Ok(());
    };
    let holder = holder_of(&content);
    let own_host = host.hostname();
    if holder.pid == Some(host.pid())
        && (holder.host.is_none() || holder.host.as_deref() == Some(own_host.as_str()))
    {
        host.rm_force(lock_file)?;
    }
    Ok(())
}

/// Sibling `.write-lock` path serializing read-modify-writes to `file`.
#[must_use]
pub fn write_lock_for(file: &str) -> String {
    format!("{file}.write-lock")
}

/// Result of advancing a sans-IO [`WriteLockWaiter`] by one attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteLockStep {
    Acquired,
    Wait { delay_ms: u64 },
    TimedOut(WriteLockTimeoutError),
}

/// Sans-IO state machine for acquiring a file's `.write-lock` up to [`WRITE_LOCK_WAIT_MS`].
#[derive(Clone, Debug)]
pub struct WriteLockWaiter {
    file: String,
    lock_file: String,
    deadline_ms: u64,
}

impl WriteLockWaiter {
    #[must_use]
    pub fn new(file: impl Into<String>, now_ms: u64) -> Self {
        Self::with_deadline(file, now_ms.saturating_add(WRITE_LOCK_WAIT_MS))
    }

    #[must_use]
    pub fn with_deadline(file: impl Into<String>, deadline_ms: u64) -> Self {
        let file = file.into();
        let lock_file = write_lock_for(&file);
        Self {
            file,
            lock_file,
            deadline_ms,
        }
    }

    #[must_use]
    pub fn lock_file(&self) -> &str {
        &self.lock_file
    }

    /// Executes one non-blocking acquisition attempt and returns whether to run the critical
    /// section, wait [`WRITE_LOCK_POLL_MS`], or fail with [`WriteLockTimeoutError`].
    ///
    /// # Errors
    ///
    /// Propagates unexpected host I/O errors from [`try_acquire_lock`].
    pub fn step(&self, host: &dyn Host) -> Result<WriteLockStep, HostError> {
        if matches!(
            try_acquire_lock(host, &self.lock_file)?,
            AcquireLockResult::Acquired
        ) {
            return Ok(WriteLockStep::Acquired);
        }
        if host.now_ms() >= self.deadline_ms {
            return Ok(WriteLockStep::TimedOut(WriteLockTimeoutError::new(
                &self.file,
            )));
        }
        Ok(WriteLockStep::Wait {
            delay_ms: WRITE_LOCK_POLL_MS,
        })
    }
}

/// Error from synchronous [`with_write_lock`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WithWriteLockError<E> {
    Timeout(WriteLockTimeoutError),
    Host(HostError),
    Action(E),
}

/// Executes `action` synchronously while holding `write_lock_for(file)`.
///
/// # Errors
///
/// Returns `Timeout`, `Host`, or `Action` error while always releasing the lock if acquired.
pub fn with_write_lock<T, E>(
    host: &dyn Host,
    file: &str,
    action: impl FnOnce() -> Result<T, E>,
) -> Result<T, WithWriteLockError<E>> {
    let waiter = WriteLockWaiter::new(file, host.now_ms());
    loop {
        match waiter.step(host).map_err(WithWriteLockError::Host)? {
            WriteLockStep::Acquired => break,
            WriteLockStep::Wait { delay_ms } => host.sleep_ms(delay_ms),
            WriteLockStep::TimedOut(err) => return Err(WithWriteLockError::Timeout(err)),
        }
    }
    let result = action();
    let _ = release_lock_file(host, waiter.lock_file());
    result.map_err(WithWriteLockError::Action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn foreign_host_pid_reuse_and_self_staleness() {
        let host = MemoryHost::new("/home/u", "host-a", 100);
        host.set_process(200, Some("start-200"));

        // Foreign host with dead pid -> still busy.
        let nonce = "00".repeat(CLAIM_NONCE_BYTES);
        host.write_text("/a.lock", &format!("999\n{nonce}\nhost-b\nx\n"), None)
            .unwrap();
        assert_eq!(
            try_acquire_lock(&host, "/a.lock").unwrap(),
            AcquireLockResult::Busy { held_by: Some(999) }
        );
        assert_eq!(live_lock_holder(&host, "/a.lock").unwrap(), Some(999));

        // Recycled pid with mismatched start marker -> stale -> taken over.
        host.write_text(
            "/b.lock",
            &format!("200\n{nonce}\nhost-a\nold-start\n"),
            None,
        )
        .unwrap();
        assert_eq!(live_lock_holder(&host, "/b.lock").unwrap(), None);
        assert_eq!(
            try_acquire_lock(&host, "/b.lock").unwrap(),
            AcquireLockResult::Acquired
        );
        let written = host.read_text("/b.lock").unwrap();
        let parts: Vec<&str> = written.split('\n').collect();
        assert_eq!(parts[0], "100");
        assert_eq!(parts[1].len(), 32);
        assert_eq!(parts[2], "host-a");
        assert_eq!(parts[3], "start-self");

        // Foreign lock sharing our own pid is not removed by release_lock_file.
        host.write_text("/c.lock", &format!("100\n{nonce}\nhost-b\n\n"), None)
            .unwrap();
        release_lock_file(&host, "/c.lock").unwrap();
        assert!(host.exists("/c.lock"));
    }

    #[test]
    fn write_lock_times_out_when_live_holder_stays() {
        let host = MemoryHost::new("/home/u", "host-a", 100);
        host.set_process(200, Some("start-200"));
        let nonce = "00".repeat(CLAIM_NONCE_BYTES);
        host.write_text(
            "/f.json.write-lock",
            &format!("200\n{nonce}\nhost-a\nstart-200\n"),
            None,
        )
        .unwrap();

        let err = with_write_lock::<(), ()>(&host, "/f.json", || Ok(())).unwrap_err();
        let WithWriteLockError::Timeout(timeout) = err else {
            panic!("expected timeout, got {err:?}");
        };
        assert_eq!(timeout.code, WRITE_LOCK_TIMEOUT);
        assert!(timeout.message.contains("/f.json.write-lock"));
    }
}
