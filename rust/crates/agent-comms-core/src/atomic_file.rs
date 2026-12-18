//! Whole-file atomic writes and exclusive creation via temp sibling + rename / hard-link.

use crate::host::{Host, HostError, HostErrorKind};
use crate::ordered_json::hex_encode_lower;

fn temporary_sibling(host: &dyn Host, file_path: &str) -> Result<String, HostError> {
    let mut rand = [0u8; 8];
    host.fill_random(&mut rand)?;
    Ok(format!(
        "{file_path}.{}.{}.tmp",
        host.pid(),
        hex_encode_lower(&rand)
    ))
}

/// Writes `content` to a temporary sibling file with `mode` and atomically renames it into `file_path`.
///
/// # Errors
///
/// Propagates host random-generation, write, or rename failures.
pub fn write_file_atomic(
    host: &dyn Host,
    file_path: &str,
    content: &str,
    mode: u32,
) -> Result<(), HostError> {
    let tmp = temporary_sibling(host, file_path)?;
    host.write_text(&tmp, content, Some(mode))?;
    host.rename(&tmp, file_path)
}

/// Creates `file_path` with `content` only if nothing exists there yet, using write-temp then `link`.
///
/// Returns `Ok(false)` when another writer created `file_path` first (`EEXIST`). Always unlinks the
/// temporary sibling when `link` returns `Ok(())` or `AlreadyExists`.
///
/// # Errors
///
/// Propagates non-`AlreadyExists` host errors.
pub fn create_file_exclusive(
    host: &dyn Host,
    file_path: &str,
    content: &str,
    mode: u32,
) -> Result<bool, HostError> {
    let tmp = temporary_sibling(host, file_path)?;
    host.write_text(&tmp, content, Some(mode))?;
    let link_res = host.link(&tmp, file_path);
    match link_res {
        Ok(()) => {
            host.unlink(&tmp)?;
            Ok(true)
        }
        Err(err) if err.kind == HostErrorKind::AlreadyExists => {
            host.unlink(&tmp)?;
            Ok(false)
        }
        Err(err) => {
            let _ = host.unlink(&tmp);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn atomic_write_and_exclusive_create_handle_races() {
        let host = MemoryHost::default();
        write_file_atomic(&host, "/a.json", "{\"v\":1}\n", 0o600).unwrap();
        assert_eq!(host.read_text("/a.json").unwrap(), "{\"v\":1}\n");
        assert_eq!(host.file_snapshot("/a.json").unwrap().mode, 0o600);

        assert!(create_file_exclusive(&host, "/b.json", "winner", 0o600).unwrap());
        assert!(!create_file_exclusive(&host, "/b.json", "loser", 0o600).unwrap());
        assert_eq!(host.read_text("/b.json").unwrap(), "winner");
    }
}
