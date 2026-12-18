//! Checks the packed npm tarball size against a CI release budget.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Packed tarball budget for Wave 7 (`#515`):
/// - Stripped `linux-x64` binary (`649,128` B raw, `329,624` B gzipped): `agent_comms::mesh`
///   (`tokio`/`rustls`) is unrouted from `main.rs` until switchover (`#525`/`#526`) and is
///   stripped by release LTO in `#515`.
/// - Measured package tarball (`npm pack --dry-run`): `4,613,239` packed bytes
///   (`14,516,699` unpacked bytes, 864 files).
/// - 8 MiB (`8_388_608` bytes) leaves headroom for 6-platform variance while catching bloat;
///   this budget will be re-measured and revised when `#525`/`#526` link `agent_comms::mesh`.
pub const MAX_PACKED_TARBALL_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackMetrics {
    pub size: u64,
    pub unpacked_size: Option<u64>,
    pub file_count: Option<usize>,
}

fn extract_entry(root_val: &Value) -> Result<&Value, String> {
    match root_val {
        Value::Array(items) => items
            .first()
            .ok_or_else(|| "npm pack --dry-run --json produced an empty array".to_owned()),
        Value::Object(map) => {
            if map.contains_key("size") {
                Ok(root_val)
            } else {
                map.values()
                    .next()
                    .ok_or_else(|| "npm pack --dry-run --json produced an empty object".to_owned())
            }
        }
        _ => Err("npm pack --dry-run --json did not return an array or object".to_owned()),
    }
}

/// Parses package byte metrics from `npm pack --dry-run --json` stdout.
///
/// # Errors
///
/// Returns a message if the JSON output is malformed or lacks a numeric `size` field.
pub fn parse_pack_metrics(raw: &[u8]) -> Result<PackMetrics, String> {
    let val: Value = serde_json::from_slice(raw)
        .map_err(|e| format!("failed to parse npm pack --dry-run --json output: {e}"))?;
    let entry = extract_entry(&val)?;
    let size = entry
        .get("size")
        .and_then(Value::as_u64)
        .ok_or_else(|| "npm pack --dry-run --json entry has no integer size".to_owned())?;
    let unpacked_size = entry.get("unpackedSize").and_then(Value::as_u64);
    let file_count = entry.get("files").and_then(Value::as_array).map(Vec::len);
    Ok(PackMetrics {
        size,
        unpacked_size,
        file_count,
    })
}

/// Evaluates `metrics` against `max_bytes`, returning a printable report on pass or an error on overrun.
///
/// # Errors
///
/// Returns an error naming both measured size and `max_bytes` if the tarball exceeds the budget.
pub fn enforce_budget(metrics: PackMetrics, max_bytes: u64) -> Result<String, String> {
    let unpacked = metrics
        .unpacked_size
        .map_or_else(|| "unknown".to_owned(), |v| format!("{v} B"));
    let files = metrics
        .file_count
        .map_or_else(|| "unknown".to_owned(), |v| v.to_string());
    let summary = format!(
        "package-size: packed {} bytes / budget {} bytes (unpacked {unpacked}, {files} files)",
        metrics.size, max_bytes
    );
    if metrics.size > max_bytes {
        return Err(format!(
            "{summary} — exceeds budget by {} bytes",
            metrics.size - max_bytes
        ));
    }
    Ok(summary)
}

/// Runs `npm pack --dry-run --json --ignore-scripts` in `root` and checks the tarball size budget.
///
/// # Errors
///
/// Fails if invoking `npm` fails, parsing fails, or the packed size exceeds `max_bytes`.
pub fn check_package_size(root: &Path, max_bytes: u64) -> Result<(), String> {
    let output = Command::new("npm")
        .args(["pack", "--dry-run", "--json", "--ignore-scripts"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("failed to run npm pack --dry-run --json: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "npm pack --dry-run --json exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metrics = parse_pack_metrics(&output.stdout)?;
    let line = enforce_budget(metrics, max_bytes)?;
    println!("{line}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_array_direct_and_keyed_object_pack_listings() {
        let arr = br#"[{"size":1000,"unpackedSize":2500,"files":[{"path":"a"},{"path":"b"}]}]"#;
        assert_eq!(
            parse_pack_metrics(arr).unwrap(),
            PackMetrics {
                size: 1000,
                unpacked_size: Some(2500),
                file_count: Some(2),
            }
        );

        let keyed = br#"{"agent-comms":{"size":4617847,"unpackedSize":14546325,"files":[{}]}}"#;
        assert_eq!(
            parse_pack_metrics(keyed).unwrap(),
            PackMetrics {
                size: 4_617_847,
                unpacked_size: Some(14_546_325),
                file_count: Some(1),
            }
        );

        let direct = br#"{"size":500}"#;
        assert_eq!(
            parse_pack_metrics(direct).unwrap(),
            PackMetrics {
                size: 500,
                unpacked_size: None,
                file_count: None,
            }
        );
    }

    #[test]
    fn enforces_max_tarball_budget() {
        let metrics = PackMetrics {
            size: 1024,
            unpacked_size: Some(4096),
            file_count: Some(10),
        };
        assert!(enforce_budget(metrics, 1024).is_ok());
        let err = enforce_budget(metrics, 1023).unwrap_err();
        assert!(err.contains("exceeds budget by 1 bytes"), "{err}");
    }
}
