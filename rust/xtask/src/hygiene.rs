//! Repository pure-Rust source guard allowing non-Rust source files strictly under the
//! scoped browser web console SPA (`src/bridges/user/web/frontend/` and `src/bridges/user/web/vite.config.ts`).

use std::fs;
use std::path::{Path, PathBuf};

const PRUNED_TOP_DIRS: [&str; 8] = [
    ".git",
    ".turbo",
    "bin",
    "dist",
    "generated",
    "node_modules",
    "rust/target",
    "src/bridges/user/web/dist",
];

const DISALLOWED_EXTS: [&str; 7] = ["ts", "tsx", "js", "mjs", "cjs", "py", "sh"];

/// Returns `true` when `rel` (forward-slash relative path from repo root) is explicitly permitted
/// to hold TypeScript/JavaScript source under the scoped browser SPA exception.
#[must_use]
pub fn is_allowed_rel_path(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/");
    normalized == "src/bridges/user/web/vite.config.ts"
        || normalized.starts_with("src/bridges/user/web/frontend/")
}

/// Walks the repository root and fails if any `.ts`, `.tsx`, `.js`, `.mjs`, `.cjs`, `.py`, or `.sh`
/// file exists outside `src/bridges/user/web/{frontend/,vite.config.ts}`.
///
/// # Errors
///
/// Returns an error listing every disallowed non-Rust file or I/O failure.
pub fn run(args: &[String]) -> Result<(), String> {
    if !args.is_empty() {
        return Err(
            "usage: cargo run --manifest-path rust/Cargo.toml -p xtask -- hygiene".to_owned(),
        );
    }
    let repo_root = repo_root()?;
    let mut violations = Vec::new();
    walk(&repo_root, &repo_root, &mut violations)?;
    violations.sort();
    if violations.is_empty() {
        println!("hygiene check passed: zero disallowed non-Rust source files outside scoped SPA");
        Ok(())
    } else {
        Err(format!(
            "disallowed non-Rust source files found outside src/bridges/user/web/{{frontend/,vite.config.ts}}:\n  {}",
            violations.join("\n  ")
        ))
    }
}

fn repo_root() -> Result<PathBuf, String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask could not locate repository root".to_owned())
}

fn is_pruned_rel(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/");
    PRUNED_TOP_DIRS
        .iter()
        .any(|p| normalized == *p || normalized.starts_with(&format!("{p}/")))
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if is_pruned_rel(&rel) {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if file_type.is_dir() {
            walk(root, &path, out)?;
        } else if file_type.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && DISALLOWED_EXTS.contains(&ext)
            && !is_allowed_rel_path(&rel)
        {
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_permits_only_scoped_browser_spa() {
        assert!(is_allowed_rel_path("src/bridges/user/web/vite.config.ts"));
        assert!(is_allowed_rel_path(
            "src/bridges/user/web/frontend/main.tsx"
        ));
        assert!(is_allowed_rel_path(
            "src/bridges/user/web/frontend/client/pairing-handshake.ts"
        ));

        assert!(!is_allowed_rel_path("host-node.mjs"));
        assert!(!is_allowed_rel_path("hooks/drain.sh"));
        assert!(!is_allowed_rel_path("scripts/rust.sh"));
        assert!(!is_allowed_rel_path("scripts/check-deny-allowlist.py"));
        assert!(!is_allowed_rel_path("src/cli-main.ts"));
        assert!(!is_allowed_rel_path("src/bridges/pi/extension.ts"));
        assert!(!is_allowed_rel_path("src/bridges/opencode/plugin.ts"));
        assert!(!is_allowed_rel_path("src/bridges/user/web/server.ts"));
        assert!(!is_allowed_rel_path("vitest.config.ts"));
    }
}
