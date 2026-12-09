//! Incremental newline-delimited framing buffer for stdio JSON-RPC streams.

use std::fmt;

use crate::protocol::STDIO_DEFAULT_MAX_BUFFER_BYTES;

/// Failure returned when buffering or decoding a stdio byte chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FramingError {
    /// Buffered input exceeded the configured maximum byte limit.
    BufferOverflow { max_bytes: usize },
    /// A line could not be decoded as valid UTF-8.
    InvalidUtf8,
}

impl fmt::Display for FramingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BufferOverflow { max_bytes } => {
                write!(f, "ReadBuffer exceeded maximum size of {max_bytes} bytes")
            }
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 sequence in stdio line"),
        }
    }
}

impl std::error::Error for FramingError {}

/// Incremental newline-delimited UTF-8 line reader matching stdio MCP framing.
#[derive(Clone, Debug)]
pub struct LineBuffer {
    buf: Vec<u8>,
    max_bytes: usize,
}

impl Default for LineBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl LineBuffer {
    /// Creates a [`LineBuffer`] with [`STDIO_DEFAULT_MAX_BUFFER_BYTES`] capacity limit.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            max_bytes: STDIO_DEFAULT_MAX_BUFFER_BYTES,
        }
    }

    /// Creates a [`LineBuffer`] with a caller-specified maximum buffered byte limit.
    #[must_use]
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
        }
    }

    /// Clears any buffered incomplete line bytes.
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Returns the number of currently buffered incomplete bytes.
    #[must_use]
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// Appends `chunk` and extracts all complete non-empty lines.
    ///
    /// Strips a single trailing `\r` from `\r\n` lines and skips whitespace-only lines.
    ///
    /// # Errors
    ///
    /// Returns [`FramingError::BufferOverflow`] after clearing the buffer if appending `chunk`
    /// would exceed the configured limit, or [`FramingError::InvalidUtf8`] if a complete line is
    /// not valid UTF-8 (while discarding that invalid line).
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Result<Vec<String>, FramingError> {
        if self.buf.len().saturating_add(chunk.len()) > self.max_bytes {
            self.buf.clear();
            return Err(FramingError::BufferOverflow {
                max_bytes: self.max_bytes,
            });
        }
        self.buf.extend_from_slice(chunk);

        let mut lines = Vec::new();
        let mut cursor = 0usize;
        while let Some(rel_nl) = self.buf[cursor..].iter().position(|&b| b == b'\n') {
            let nl = cursor + rel_nl;
            let raw_line = &self.buf[cursor..nl];
            let stripped = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            cursor = nl + 1;
            let Ok(text) = std::str::from_utf8(stripped) else {
                self.buf.drain(..cursor);
                return Err(FramingError::InvalidUtf8);
            };
            if !text.trim().is_empty() {
                lines.push(text.to_owned());
            }
        }
        if cursor > 0 {
            self.buf.drain(..cursor);
        }
        Ok(lines)
    }

    /// Flushes any trailing unterminated bytes at EOF.
    ///
    /// # Errors
    ///
    /// Returns [`FramingError::InvalidUtf8`] if the remaining bytes are not valid UTF-8.
    pub fn finish(&mut self) -> Result<Option<String>, FramingError> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        let raw = std::mem::take(&mut self.buf);
        let stripped = raw.strip_suffix(b"\r").unwrap_or(&raw);
        let text = std::str::from_utf8(stripped).map_err(|_| FramingError::InvalidUtf8)?;
        if text.trim().is_empty() {
            Ok(None)
        } else {
            Ok(Some(text.to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassembles_chunked_crlf_and_skips_blank_lines() {
        let mut reader = LineBuffer::new();
        assert!(
            reader
                .push_bytes(b"{\"jsonrpc\":\"2.0\"")
                .unwrap()
                .is_empty()
        );
        let first = reader
            .push_bytes(b",\"id\":1}\r\n   \r\n{\"id\":2}\n{\"id\":")
            .unwrap();
        assert_eq!(first, vec!["{\"jsonrpc\":\"2.0\",\"id\":1}", "{\"id\":2}"]);
        let rest = reader.finish().unwrap();
        assert_eq!(rest.as_deref(), Some("{\"id\":"));
        assert_eq!(reader.buffered_len(), 0);
    }

    #[test]
    fn rejects_overflow_and_clears_buffer() {
        let mut reader = LineBuffer::with_max_bytes(8);
        assert!(reader.push_bytes(b"12345").unwrap().is_empty());
        assert_eq!(
            reader.push_bytes(b"6789"),
            Err(FramingError::BufferOverflow { max_bytes: 8 })
        );
        assert_eq!(reader.buffered_len(), 0);
        assert_eq!(reader.push_bytes(b"ok\n").unwrap(), vec!["ok"]);
    }

    #[test]
    fn rejects_invalid_utf8_and_recovers_stream() {
        let mut reader = LineBuffer::new();
        assert_eq!(
            reader.push_bytes(&[0xff, 0xfe, b'\n', b'a', b'\n']),
            Err(FramingError::InvalidUtf8)
        );
        // Trailing bytes after the bad line were preserved cleanly.
        assert_eq!(reader.push_bytes(b"").unwrap(), vec!["a"]);
        assert_eq!(reader.finish().unwrap(), None);

        let mut eof_reader = LineBuffer::new();
        assert!(eof_reader.push_bytes(&[0xff]).unwrap().is_empty());
        assert_eq!(eof_reader.finish(), Err(FramingError::InvalidUtf8));
    }
}
