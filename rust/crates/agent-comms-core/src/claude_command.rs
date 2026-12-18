//! Process comm classification for detecting live Claude Code parent processes.

/// Returns `true` if `comm` refers to the Claude Code binary itself or a versioned Claude binary.
#[must_use]
pub fn is_claude_code_comm(comm: &str) -> bool {
    if comm == "claude" || comm.ends_with("/claude") {
        return true;
    }
    if let Some((_, version)) = comm.rsplit_once("/claude/versions/") {
        return !version.is_empty()
            && version
                .split('.')
                .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()));
    }
    false
}
