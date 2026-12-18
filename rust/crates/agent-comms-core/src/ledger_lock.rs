//! Sans-IO file lock acquisition state machine for the shared machine account-ledger lock.

use crate::host::{Host, HostError};
use crate::pid_lock_file::{AcquireLockResult, try_acquire_lock};

/// How long an append waits for another process's append to finish, in seconds.
pub const LEDGER_LOCK_WAIT_SECONDS: u64 = 10;
/// Total budget in milliseconds ([`LEDGER_LOCK_WAIT_SECONDS`] * 1000).
pub const LEDGER_LOCK_WAIT_MS: u64 = LEDGER_LOCK_WAIT_SECONDS * 1000;
/// Retry interval in milliseconds while another live process holds the ledger lock.
pub const LEDGER_LOCK_RETRY_MS: u64 = 20;

/// Result of one [`LedgerLockClaimer::step`] attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedgerLockStep {
    Acquired,
    Wait { delay_ms: u64 },
    TimedOut { message: String },
}

/// Sans-IO claim loop for `createFileLedgerLock`'s cross-process PID lock file.
#[derive(Clone, Debug)]
pub struct LedgerLockClaimer {
    lock_file: String,
    deadline_ms: u64,
}

impl LedgerLockClaimer {
    #[must_use]
    pub fn new(lock_file: impl Into<String>, now_ms: u64) -> Self {
        Self::with_deadline(lock_file, now_ms.saturating_add(LEDGER_LOCK_WAIT_MS))
    }

    #[must_use]
    pub fn with_deadline(lock_file: impl Into<String>, deadline_ms: u64) -> Self {
        Self {
            lock_file: lock_file.into(),
            deadline_ms,
        }
    }

    /// Runs one lock acquisition attempt, returning `Acquired`, `Wait`, or `TimedOut`.
    ///
    /// # Errors
    ///
    /// Propagates unexpected host I/O errors from [`try_acquire_lock`].
    pub fn step(&self, host: &dyn Host) -> Result<LedgerLockStep, HostError> {
        match try_acquire_lock(host, &self.lock_file)? {
            AcquireLockResult::Acquired => Ok(LedgerLockStep::Acquired),
            AcquireLockResult::Busy { held_by } => {
                if host.now_ms() >= self.deadline_ms {
                    let pid_str = held_by.map_or_else(|| "undefined".to_owned(), |p| p.to_string());
                    return Ok(LedgerLockStep::TimedOut {
                        message: format!(
                            "account ledger lock {} is still held by pid {pid_str} after {LEDGER_LOCK_WAIT_SECONDS}s",
                            self.lock_file
                        ),
                    });
                }
                Ok(LedgerLockStep::Wait {
                    delay_ms: LEDGER_LOCK_RETRY_MS,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn ledger_lock_times_out_with_exact_message() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        host.set_process(42, Some("s42"));
        host.write_text(
            "/ledger.lock",
            &format!("42\n{}\nhost-a\ns42\n", "00".repeat(16)),
            None,
        )
        .unwrap();
        let claimer = LedgerLockClaimer::new("/ledger.lock", host.now_ms());
        loop {
            match claimer.step(&host).unwrap() {
                LedgerLockStep::Acquired => panic!("should not acquire live lock"),
                LedgerLockStep::Wait { delay_ms } => {
                    assert_eq!(delay_ms, 20);
                    host.advance_ms(delay_ms);
                }
                LedgerLockStep::TimedOut { message } => {
                    assert_eq!(
                        message,
                        "account ledger lock /ledger.lock is still held by pid 42 after 10s"
                    );
                    break;
                }
            }
        }
    }
}
