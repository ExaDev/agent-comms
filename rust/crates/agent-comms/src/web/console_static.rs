//! Safe static file handler for the optional `/web-console` mount with symlink escape containment.

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use agent_comms_core::web_pairing::web_console_content_type;

use crate::web::request_handling::WebResponse;

/// URL path prefix where `wire-mesh-web-console` is mounted when resolved.
pub const WEB_CONSOLE_MOUNT: &str = "/web-console";

/// Resolves the `wire-mesh-web-console` distribution directory from an explicit override,
/// `AGENT_COMMS_WEB_CONSOLE_DIST`, or a nearby workspace `node_modules/wire-mesh-web-console/dist`.
#[must_use]
pub fn resolve_web_console_dist(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return canonical_dist_if_valid(dir);
    }

    if let Some(env_dir) = env::var_os("AGENT_COMMS_WEB_CONSOLE_DIST")
        && !env_dir.is_empty()
    {
        return canonical_dist_if_valid(Path::new(&env_dir));
    }

    let mut search_roots = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        search_roots.push(cwd);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        search_roots.push(dir.to_path_buf());
    }

    for root in search_roots {
        for ancestor in root.ancestors() {
            let candidate = ancestor.join("node_modules/wire-mesh-web-console/dist");
            if let Some(valid) = canonical_dist_if_valid(&candidate) {
                return Some(valid);
            }
        }
    }

    None
}

fn canonical_dist_if_valid(dir: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(dir).ok()?;
    if canonical.join("index.html").is_file() {
        Some(canonical)
    } else {
        None
    }
}

/// Serves `GET`/`HEAD` requests matching `/web-console` or `/web-console/...`.
///
/// Returns `None` if `req_path` is outside the `/web-console` mount, traverses outside
/// `dist_root` (including via symlinks), or does not resolve to an existing file.
#[must_use]
pub fn serve_web_console(dist_root: &Path, req_path: &str) -> Option<WebResponse> {
    if req_path == WEB_CONSOLE_MOUNT {
        return Some(WebResponse::redirect(302, "/web-console/"));
    }
    let suffix = req_path.strip_prefix("/web-console/")?;

    let relative_path = if suffix.is_empty() {
        PathBuf::from("index.html")
    } else {
        let mut clean = PathBuf::new();
        for raw_segment in suffix.split('/') {
            let segment = percent_decode(raw_segment)?;
            if segment.is_empty()
                || segment == "."
                || segment == ".."
                || segment.contains('/')
                || segment.contains('\\')
                || segment.contains('\0')
            {
                return None;
            }
            let part = Path::new(&segment);
            let mut components = part.components();
            match (components.next(), components.next()) {
                (Some(Component::Normal(os)), None) => clean.push(os),
                _ => return None,
            }
        }
        clean
    };

    let root_canonical = fs::canonicalize(dist_root).ok()?;
    let target = root_canonical.join(&relative_path);
    let target_canonical = fs::canonicalize(&target).ok()?;

    if !target_canonical.starts_with(&root_canonical) || !target_canonical.is_file() {
        return None;
    }

    let bytes = fs::read(&target_canonical).ok()?;
    let ext = target_canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let content_type = web_console_content_type(&ext);

    Some(WebResponse::bytes(200, content_type, bytes))
}

fn percent_decode(input: &str) -> Option<String> {
    let raw = input.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut idx = 0;
    while idx < raw.len() {
        if raw[idx] == b'%' {
            if idx + 2 >= raw.len() {
                return None;
            }
            let hi = hex_val(raw[idx + 1])?;
            let lo = hex_val(raw[idx + 2])?;
            out.push((hi << 4) | lo);
            idx += 3;
        } else {
            out.push(raw[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
