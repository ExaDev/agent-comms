//! URL-safe random identifier generator matching Node/Web `nanoid.ts` (`0-9`, `a-z`, `A-Z`, `_`, `-`).

use crate::host::{Host, HostError};

const ALPHABET: &[u8; 64] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_-";

/// Default identifier size when no explicit length is requested.
pub const DEFAULT_NANOID_SIZE: usize = 21;

/// Generates a random identifier of `size` characters over `ALPHABET` using modulo 64 per byte.
///
/// # Errors
///
/// Propagates [`HostError`] if the host entropy source fails.
pub fn nanoid(host: &dyn Host, size: usize) -> Result<String, HostError> {
    let mut bytes = vec![0u8; size];
    host.fill_random(&mut bytes)?;
    let mut out = String::with_capacity(size);
    for byte in bytes {
        out.push(char::from(ALPHABET[usize::from(byte % 64)]));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn generates_valid_alphabet_and_requested_length() {
        let host = MemoryHost::default();
        let id8 = nanoid(&host, 8).unwrap();
        assert_eq!(id8.len(), 8);
        assert!(id8.bytes().all(|b| ALPHABET.contains(&b)));

        let id32 = nanoid(&host, 32).unwrap();
        assert_eq!(id32.len(), 32);
        assert!(id32.bytes().all(|b| ALPHABET.contains(&b)));
        assert_ne!(id32, nanoid(&host, 32).unwrap());
    }
}
