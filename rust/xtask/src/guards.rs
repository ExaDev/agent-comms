//! Pure-Rust workspace governance and build helpers replacing legacy Python/POSIX scripts:
//! - `check-workspace`: verifies every member inherits workspace package/lint settings and no
//!   workspace crate directory is omitted from `rust/Cargo.toml`.
//! - `check-deny-allowlist`: verifies `[bans].allow` in `rust/deny.toml` matches the exact
//!   dependency graph reported by `cargo deny` and that every entry carries a non-empty reason.
//! - `build-bin`: builds the release native `agent-comms` binary into `bin/<platform>/`.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const INHERITED_KEYS: [&str; 3] = ["edition", "rust-version", "license"];

/// Verifies every workspace crate inherits `edition`, `rust-version`, `license`, and `[lints]`
/// from `rust/Cargo.toml`, and every crate under `rust/{crates,bindings,tests,xtask}` is a member.
///
/// # Errors
///
/// Returns an error listing every manifest or workspace discrepancy found.
pub fn check_workspace(rust_dir: &Path) -> Result<(), String> {
    let root_manifest_path = rust_dir.join("Cargo.toml");
    let root_manifest = fs::read_to_string(&root_manifest_path)
        .map_err(|e| format!("failed to read {}: {e}", root_manifest_path.display()))?;

    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(rust_dir)
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|e| format!("failed running cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let meta: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("failed parsing cargo metadata output: {e}"))?;
    let packages = meta
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| "cargo metadata missing packages array".to_owned())?;

    let mut members = BTreeMap::new();
    let mut member_dirs = BTreeSet::new();
    for pkg in packages {
        let Some(name) = pkg.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(manifest_path) = pkg.get("manifest_path").and_then(Value::as_str) else {
            continue;
        };
        let text = fs::read_to_string(manifest_path)
            .map_err(|e| format!("failed to read {manifest_path}: {e}"))?;
        if let Some(parent) = Path::new(manifest_path).parent()
            && let Ok(rel) = parent.strip_prefix(rust_dir)
        {
            member_dirs.insert(rel.to_string_lossy().replace('\\', "/"));
        }
        members.insert(name.to_owned(), text);
    }

    let mut problems = workspace_problems(&root_manifest, &members);

    for rel_parent in ["crates", "bindings", "tests"] {
        let dir = rust_dir.join(rel_parent);
        if !dir.is_dir() {
            continue;
        }
        let entries = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_dir() && path.join("Cargo.toml").is_file() {
                let rel = format!("{rel_parent}/{}", entry.file_name().to_string_lossy());
                if !member_dirs.contains(&rel) {
                    problems.push(format!(
                        "crate directory rust/{rel} is not included in rust/Cargo.toml workspace.members"
                    ));
                }
            }
        }
    }
    if rust_dir.join("xtask/Cargo.toml").is_file() && !member_dirs.contains("xtask") {
        problems.push("rust/xtask is missing from rust/Cargo.toml workspace.members".to_owned());
    }

    if problems.is_empty() {
        println!(
            "check-workspace passed: {} workspace members validated",
            members.len()
        );
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

fn workspace_problems(workspace_manifest: &str, members: &BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    let shared = toml_section(workspace_manifest, "workspace.package");
    for key in INHERITED_KEYS {
        let has_key = shared.as_deref().is_some_and(|body| {
            body.lines().any(|line| {
                let trimmed = line.trim_start();
                trimmed.starts_with(key) && trimmed[key.len()..].trim_start().starts_with('=')
            })
        });
        if !has_key {
            problems.push(format!("[workspace.package] does not set {key}"));
        }
    }
    if !workspace_manifest
        .lines()
        .any(|line| line.trim_start().starts_with("[workspace.lints"))
    {
        problems.push("[workspace.lints] is not set".to_owned());
    }
    if members.is_empty() {
        problems.push("the workspace has no member crates".to_owned());
    }
    for (name, manifest) in members {
        if !takes_workspace_lints(manifest) {
            problems.push(format!("{name}: [lints] workspace = true is missing"));
        }
        for key in INHERITED_KEYS {
            if !inherits_workspace_key(manifest, key) {
                problems.push(format!(
                    "{name}: {key} is not inherited with {key}.workspace = true"
                ));
            }
        }
    }
    problems
}

fn toml_section(text: &str, header: &str) -> Option<String> {
    let target = format!("[{header}]");
    let mut in_section = false;
    let mut body = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == target {
            in_section = true;
            continue;
        }
        if in_section {
            if trimmed.starts_with('[') {
                break;
            }
            body.push(line);
        }
    }
    in_section.then(|| body.join("\n"))
}

fn inherits_workspace_key(manifest: &str, key: &str) -> bool {
    manifest.lines().any(|line| {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix(key) else {
            return false;
        };
        let rest = rest.trim_start();
        if let Some(after_dot) = rest.strip_prefix('.') {
            return after_dot.trim_start().starts_with("workspace")
                && after_dot.contains('=')
                && after_dot.contains("true");
        }
        if let Some(after_eq) = rest.strip_prefix('=') {
            let v = after_eq.trim_start();
            return v.starts_with('{') && v.contains("workspace") && v.contains("true");
        }
        false
    })
}

fn takes_workspace_lints(manifest: &str) -> bool {
    if manifest.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with("lints") && t.contains("workspace") && t.contains("true")
    }) {
        return true;
    }
    toml_section(manifest, "lints").is_some_and(|section| {
        section.lines().any(|line| {
            let t = line.trim_start();
            !t.starts_with('#')
                && t.starts_with("workspace")
                && t[9..].trim_start().starts_with('=')
                && t.contains("true")
        })
    })
}

/// Ensures `[bans].allow` in `rust/deny.toml` contains every crate in the `cargo-deny` graph
/// and zero stale entries, with a non-empty `reason` on each entry.
///
/// # Errors
///
/// Returns an error if `cargo deny` fails to emit diagnostics or any allowlist drift exists.
pub fn check_deny_allowlist(rust_dir: &Path, args: &[String]) -> Result<(), String> {
    let mut manifest = rust_dir.join("Cargo.toml");
    let mut config = rust_dir.join("deny.toml");
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--manifest" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --manifest".to_owned())?;
                manifest = PathBuf::from(val);
                i += 2;
            }
            "--config" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --config".to_owned())?;
                config = PathBuf::from(val);
                i += 2;
            }
            other => {
                return Err(format!(
                    "unknown argument for check-deny-allowlist: {other}"
                ));
            }
        }
    }

    let config_text = fs::read_to_string(&config)
        .map_err(|e| format!("failed reading {}: {e}", config.display()))?;
    let (allowed, missing_reason) = parse_deny_allowlist(&config_text)?;

    let output = Command::new("cargo")
        .current_dir(rust_dir)
        .args([
            "deny",
            "--locked",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--config",
            &config.to_string_lossy(),
            "--format",
            "json",
            "-L",
            "info",
            "check",
            "bans",
        ])
        .output()
        .map_err(|e| format!("failed invoking cargo deny: {e}"))?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut allowed_diag = BTreeSet::new();
    let mut not_allowed_diag = BTreeSet::new();
    let mut saw_diag = false;

    for line in stderr.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record.get("type").and_then(Value::as_str) != Some("diagnostic") {
            continue;
        }
        saw_diag = true;
        let Some(fields) = record.get("fields") else {
            continue;
        };
        let code = fields.get("code").and_then(Value::as_str).unwrap_or("");
        let message = fields.get("message").and_then(Value::as_str).unwrap_or("");
        if let Some(crate_name) = extract_diag_crate_name(message) {
            if code == "allowed" {
                allowed_diag.insert(crate_name);
            } else if code == "not-allowed" {
                not_allowed_diag.insert(crate_name);
            }
        }
    }

    if !saw_diag {
        return Err(format!(
            "cargo deny reported no diagnostics for {}: {}",
            config.display(),
            stderr.chars().take(500).collect::<String>()
        ));
    }

    let mut in_graph = allowed_diag;
    in_graph.extend(not_allowed_diag.iter().cloned());

    let mut errors = Vec::new();
    for stale in allowed.difference(&in_graph) {
        errors.push(format!(
            "{} allows {stale}, which cargo-deny does not find in the dependency graph",
            config.display()
        ));
    }
    for unreasoned in &missing_reason {
        errors.push(format!(
            "{} allows {unreasoned} without a non-empty reason",
            config.display()
        ));
    }
    for missing in &not_allowed_diag {
        errors.push(format!(
            "{missing} is in the dependency graph and is not allowed by {}",
            config.display()
        ));
    }

    if errors.is_empty() {
        println!(
            "check-deny-allowlist passed: {} allowlist entries match dependency graph",
            allowed.len()
        );
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn extract_diag_crate_name(message: &str) -> Option<String> {
    let rest = message.strip_prefix("crate '")?;
    let name = rest.split(" = ").next()?;
    if name.is_empty() || name.contains(' ') {
        None
    } else {
        Some(name.to_owned())
    }
}

fn parse_deny_allowlist(text: &str) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let bans =
        toml_section(text, "bans").ok_or_else(|| "deny.toml missing [bans] section".to_owned())?;
    let mut in_allow = false;
    let mut allow_lines = Vec::new();
    for line in bans.lines() {
        let trimmed = line.trim();
        if !in_allow {
            if trimmed.starts_with("allow")
                && trimmed[5..].trim_start().starts_with('=')
                && trimmed.contains('[')
            {
                in_allow = true;
            }
            continue;
        }
        if trimmed == "]" {
            break;
        }
        allow_lines.push(line);
    }
    if !in_allow {
        return Err("deny.toml missing allow = [ array under [bans]".to_owned());
    }

    let mut allowed = BTreeSet::new();
    let mut missing_reason = BTreeSet::new();
    for line in allow_lines {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(after_crate) = t
            .strip_prefix('{')
            .map(str::trim_start)
            .and_then(|s| s.strip_prefix("crate"))
            .map(str::trim_start)
            .and_then(|s| s.strip_prefix('='))
            .map(str::trim_start)
            .and_then(|s| s.strip_prefix('"'))
            && let Some((name, rest)) = after_crate.split_once('"')
        {
            allowed.insert(name.to_owned());
            let has_reason = rest
                .split_once("reason")
                .map(|(_, after_r)| after_r.trim_start())
                .and_then(|s| s.strip_prefix('='))
                .map(str::trim_start)
                .and_then(|s| s.strip_prefix('"'))
                .and_then(|s| s.split_once('"'))
                .is_some_and(|(val, _)| !val.is_empty());
            if !has_reason {
                missing_reason.insert(name.to_owned());
            }
        } else if let Some(after_q) = t.strip_prefix('"')
            && let Some((name, _)) = after_q.split_once('"')
        {
            allowed.insert(name.to_owned());
            missing_reason.insert(name.to_owned());
        }
    }

    Ok((allowed, missing_reason))
}

/// Maps a Rust target triple (or current host OS/arch when `None`) to `(npm_platform, bin_name)`.
///
/// # Errors
///
/// Returns an error if the target or host OS/architecture is unsupported.
pub fn resolve_bin_platform(target: Option<&str>) -> Result<(&'static str, &'static str), String> {
    if let Some(triple) = target {
        if triple.starts_with("x86_64-unknown-linux-") {
            return Ok(("linux-x64", "agent-comms"));
        }
        if triple.starts_with("aarch64-unknown-linux-") {
            return Ok(("linux-arm64", "agent-comms"));
        }
        if triple == "aarch64-apple-darwin" {
            return Ok(("darwin-arm64", "agent-comms"));
        }
        if triple == "x86_64-apple-darwin" {
            return Ok(("darwin-x64", "agent-comms"));
        }
        if triple.starts_with("x86_64-pc-windows-") {
            return Ok(("win32-x64", "agent-comms.exe"));
        }
        if triple.starts_with("aarch64-pc-windows-") {
            return Ok(("win32-arm64", "agent-comms.exe"));
        }
        return Err(format!("unsupported binary target '{triple}'"));
    }

    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux-x64", "agent-comms")),
        ("linux", "aarch64") => Ok(("linux-arm64", "agent-comms")),
        ("macos", "aarch64") => Ok(("darwin-arm64", "agent-comms")),
        ("macos", "x86_64") => Ok(("darwin-x64", "agent-comms")),
        ("windows", "x86_64") => Ok(("win32-x64", "agent-comms.exe")),
        ("windows", "aarch64") => Ok(("win32-arm64", "agent-comms.exe")),
        (os, arch) => Err(format!("unsupported host OS/arch '{os}/{arch}'")),
    }
}

/// Builds the release native `agent-comms` binary and copies it to `bin/<platform>/agent-comms[.exe]`.
///
/// # Errors
///
/// Fails if `cargo build` fails or copying/chmod fails.
pub fn build_bin(rust_dir: &Path, root_dir: &Path, args: &[String]) -> Result<PathBuf, String> {
    if args.len() > 1 {
        return Err("usage: cargo run -p xtask -- build-bin [target]".to_owned());
    }
    let target = args.first().map(String::as_str);
    let (platform, bin_name) = resolve_bin_platform(target)?;
    let dest_dir = root_dir.join("bin").join(platform);
    let dest_bin = dest_dir.join(bin_name);
    if env::var("AGENT_COMMS_USE_PREBUILT_BIN").as_deref() == Ok("1") && dest_bin.is_file() {
        println!("using prebuilt binary at {}", dest_bin.display());
        return Ok(dest_bin);
    }

    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(rust_dir)
        .args(["build", "--locked", "--release", "--package", "agent-comms"]);
    if let Some(triple) = target {
        cmd.args(["--target", triple]);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("failed launching cargo build: {e}"))?;
    if !status.success() {
        return Err(format!("cargo build -p agent-comms failed with {status}"));
    }

    let target_root =
        env::var_os("CARGO_TARGET_DIR").map_or_else(|| rust_dir.join("target"), PathBuf::from);
    let built = match target {
        Some(triple) => target_root.join(triple).join("release").join(bin_name),
        None => target_root.join("release").join(bin_name),
    };
    if !built.is_file() {
        return Err(format!(
            "expected built release binary at {}, not found",
            built.display()
        ));
    }
    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("failed creating {}: {e}", dest_dir.display()))?;
    fs::copy(&built, &dest_bin).map_err(|e| {
        format!(
            "failed copying {} to {}: {e}",
            built.display(),
            dest_bin.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = fs::metadata(&dest_bin)
            .map_err(|e| format!("stat {}: {e}", dest_bin.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&dest_bin, perms)
            .map_err(|e| format!("chmod {}: {e}", dest_bin.display()))?;
    }
    println!("built native binary at {}", dest_bin.display());
    Ok(dest_bin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_deny_allowlist_checks_names_and_reasons() {
        let cfg = r#"
[bans]
multiple-versions = "deny"
allow = [
    { crate = "serde", reason = "Serialization." },
    { crate = "foo", reason = "" },
    "bar",
]
"#;
        let (allowed, missing) = parse_deny_allowlist(cfg).unwrap();
        assert_eq!(
            allowed,
            BTreeSet::from(["serde".to_owned(), "foo".to_owned(), "bar".to_owned()])
        );
        assert_eq!(
            missing,
            BTreeSet::from(["foo".to_owned(), "bar".to_owned()])
        );
    }

    #[test]
    fn workspace_problems_detects_missing_inheritance() {
        let root = r#"
[workspace.package]
edition = "2024"
rust-version = "1.99.1"
license = "MIT"
[workspace.lints.rust]
unsafe_code = "deny"
"#;
        let good = r#"
[package]
name = "ok-crate"
edition.workspace = true
rust-version.workspace = true
license.workspace = true
[lints]
workspace = true
"#;
        let bad = r#"
[package]
name = "bad-crate"
edition = "2024"
"#;
        let mut members = BTreeMap::new();
        members.insert("ok-crate".to_owned(), good.to_owned());
        members.insert("bad-crate".to_owned(), bad.to_owned());
        let errs = workspace_problems(root, &members);
        assert!(errs.iter().any(|e| e.contains("bad-crate: [lints]")));
        assert!(errs.iter().any(|e| e.contains("bad-crate: edition")));
        assert!(!errs.iter().any(|e| e.contains("ok-crate")));
    }

    #[test]
    fn resolve_bin_platform_maps_all_six_release_targets() {
        assert_eq!(
            resolve_bin_platform(Some("x86_64-unknown-linux-musl")).unwrap(),
            ("linux-x64", "agent-comms")
        );
        assert_eq!(
            resolve_bin_platform(Some("aarch64-unknown-linux-musl")).unwrap(),
            ("linux-arm64", "agent-comms")
        );
        assert_eq!(
            resolve_bin_platform(Some("aarch64-apple-darwin")).unwrap(),
            ("darwin-arm64", "agent-comms")
        );
        assert_eq!(
            resolve_bin_platform(Some("x86_64-apple-darwin")).unwrap(),
            ("darwin-x64", "agent-comms")
        );
        assert_eq!(
            resolve_bin_platform(Some("x86_64-pc-windows-msvc")).unwrap(),
            ("win32-x64", "agent-comms.exe")
        );
        assert_eq!(
            resolve_bin_platform(Some("aarch64-pc-windows-msvc")).unwrap(),
            ("win32-arm64", "agent-comms.exe")
        );
    }
}
