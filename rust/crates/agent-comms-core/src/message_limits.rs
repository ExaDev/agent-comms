//! Wire/tool message byte limits matching HTTP body and dashboard WebSocket payload caps.

use agent_comms_types::{CODE_MESSAGE_TOO_LARGE, CommsError};

pub const BYTES_PER_KIB: usize = 1024;
pub const KIB_PER_MIB: usize = 1024;

/// Maximum UTF-8 bytes allowed in one HTTP body, dashboard WebSocket message, or sent message.
pub const MAX_MESSAGE_BYTES: usize = KIB_PER_MIB * BYTES_PER_KIB;

/// Rejects `content` before anything is sent if its UTF-8 byte length exceeds [`MAX_MESSAGE_BYTES`].
///
/// The error message states only the byte count and limit, never echoing `content`.
///
/// # Errors
///
/// Returns [`CommsError`] with [`CODE_MESSAGE_TOO_LARGE`] when `content.len() > MAX_MESSAGE_BYTES`.
pub fn require_message_within_limit(content: &str) -> Result<(), CommsError> {
    let bytes = content.len();
    if bytes > MAX_MESSAGE_BYTES {
        return Err(CommsError::new(
            format!(
                "The message is {bytes} bytes and the limit is {MAX_MESSAGE_BYTES} bytes; nothing was sent. Send it in shorter parts."
            ),
            CODE_MESSAGE_TOO_LARGE,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_up_to_limit_inclusive() {
        let exact = "a".repeat(MAX_MESSAGE_BYTES);
        assert!(require_message_within_limit(&exact).is_ok());
    }

    #[test]
    fn rejects_ascii_one_byte_over_limit_without_echoing_content() {
        let too_big = "secret".repeat(MAX_MESSAGE_BYTES / 6 + 1);
        let bytes = too_big.len();
        let err = require_message_within_limit(&too_big).expect_err("must reject");
        assert_eq!(err.code, CODE_MESSAGE_TOO_LARGE);
        assert_eq!(
            err.message,
            format!(
                "The message is {bytes} bytes and the limit is {MAX_MESSAGE_BYTES} bytes; nothing was sent. Send it in shorter parts."
            )
        );
        assert!(!err.message.contains("secret"));
    }

    #[test]
    fn rejects_multibyte_utf8_by_byte_count_not_char_count() {
        let count = MAX_MESSAGE_BYTES / 2 + 1;
        let text = "\u{00e9}".repeat(count);
        assert!(text.chars().count() < MAX_MESSAGE_BYTES);
        let err = require_message_within_limit(&text).expect_err("must reject by UTF-8 bytes");
        assert_eq!(err.code, CODE_MESSAGE_TOO_LARGE);
        assert!(err.message.contains(&format!("{} bytes", count * 2)));
    }
}
