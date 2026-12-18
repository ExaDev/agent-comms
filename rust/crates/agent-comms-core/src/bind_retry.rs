//! Coordinator bind retry constants and error classification (`EADDRINUSE`, `ECONNREFUSED`).

/// Number of retries attempted after `EADDRINUSE` when racing to bind the coordinator port.
pub const BECOME_COORDINATOR_BIND_RETRIES: u32 = 5;
/// Delay in milliseconds between bind retries.
pub const BECOME_COORDINATOR_BIND_RETRY_DELAY_MS: u64 = 30;

/// Returns `true` if `errno_code` or `message` represents an address-already-in-use failure.
#[must_use]
pub fn is_addr_in_use(errno_code: Option<&str>, message: &str) -> bool {
    errno_code == Some("EADDRINUSE") || message.contains("EADDRINUSE")
}

/// Returns `true` if `errno_code` or `message` represents a refused TCP connection.
#[must_use]
pub fn is_connection_refused(errno_code: Option<&str>, message: &str) -> bool {
    errno_code == Some("ECONNREFUSED") || message.contains("ECONNREFUSED")
}
