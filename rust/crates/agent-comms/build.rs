//! Embeds the built web dashboard (`src/bridges/user/web/dist` or `AGENT_COMMS_WEB_DIST`)
//! into the native binary when present, falling back to `None` when unbuilt so pure-Rust
//! checkouts compile and serve the expected 503 response cleanly.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const REQUIRED_ROOT_FILES: &[&str] = &["index.html", "bundle.js", "sw.js", "manifest.json"];
const REQUIRED_ICON_FILES: &[&str] = &["icon-96x96.svg", "icon-192x192.svg", "icon-512x512.svg"];

fn rust_string_literal(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn canonical_path_literal(path: &Path) -> Option<String> {
    let canonical = fs::canonicalize(path).ok()?;
    let text = canonical.to_str()?;
    Some(rust_string_literal(text))
}

fn collect_dist_literals(dist_dir: &Path) -> Option<EmbeddedPaths> {
    if !dist_dir.is_dir() {
        return None;
    }

    let mut root_files = Vec::with_capacity(REQUIRED_ROOT_FILES.len());
    for name in REQUIRED_ROOT_FILES {
        let candidate = dist_dir.join(name);
        if candidate.exists() {
            println!("cargo:rerun-if-changed={}", candidate.display());
        }
        if !candidate.is_file() {
            return None;
        }
        root_files.push((*name, canonical_path_literal(&candidate)?));
    }

    let icons_dir = dist_dir.join("icons");
    if icons_dir.exists() {
        println!("cargo:rerun-if-changed={}", icons_dir.display());
    }
    let mut icon_files = Vec::with_capacity(REQUIRED_ICON_FILES.len());
    for name in REQUIRED_ICON_FILES {
        let candidate = icons_dir.join(name);
        if candidate.exists() {
            println!("cargo:rerun-if-changed={}", candidate.display());
        }
        if !candidate.is_file() {
            return None;
        }
        icon_files.push((*name, canonical_path_literal(&candidate)?));
    }

    let worker_path = dist_dir.join("mesh-worker.js");
    if worker_path.exists() {
        println!("cargo:rerun-if-changed={}", worker_path.display());
    }
    let mesh_worker = if worker_path.is_file() {
        Some(canonical_path_literal(&worker_path)?)
    } else {
        None
    };

    let assets_dir = dist_dir.join("assets");
    let mut asset_files = Vec::new();
    if assets_dir.is_dir() {
        println!("cargo:rerun-if-changed={}", assets_dir.display());
        let Ok(entries) = fs::read_dir(&assets_dir) else {
            return None;
        };
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && let Some(file_name) = entry.file_name().to_str()
            {
                names.push(file_name.to_owned());
            }
        }
        names.sort();
        for file_name in names {
            let candidate = assets_dir.join(&file_name);
            println!("cargo:rerun-if-changed={}", candidate.display());
            if let Some(literal) = canonical_path_literal(&candidate) {
                asset_files.push((file_name, literal));
            }
        }
    }

    Some(EmbeddedPaths {
        index_html: root_files.remove(0).1,
        bundle_js: root_files.remove(0).1,
        sw_js: root_files.remove(0).1,
        manifest_json: root_files.remove(0).1,
        mesh_worker,
        icons: icon_files,
        assets: asset_files,
    })
}

struct EmbeddedPaths {
    index_html: String,
    bundle_js: String,
    sw_js: String,
    manifest_json: String,
    mesh_worker: Option<String>,
    icons: Vec<(&'static str, String)>,
    assets: Vec<(String, String)>,
}

fn parse_json_string_at(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => out.push(esc as char),
                }
                i += 1;
            }
            _ => {
                let s = std::str::from_utf8(&bytes[i..]).ok()?;
                let ch = s.chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

fn skip_json_ws(bytes: &[u8], mut idx: usize) -> usize {
    while let Some(b) = bytes.get(idx) {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            idx += 1;
        } else {
            break;
        }
    }
    idx
}

fn extract_top_level_json_string(src: &str, key: &str) -> Option<String> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut expect_key = false;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'{' => {
                depth += 1;
                expect_key = depth == 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                expect_key = false;
                i += 1;
            }
            b'[' => {
                depth += 1;
                expect_key = false;
                i += 1;
            }
            b']' => {
                depth = depth.saturating_sub(1);
                expect_key = false;
                i += 1;
            }
            b',' => {
                expect_key = depth == 1;
                i += 1;
            }
            b'"' => {
                let (s, next) = parse_json_string_at(bytes, i)?;
                if depth == 1 && expect_key {
                    let colon_idx = skip_json_ws(bytes, next);
                    if bytes.get(colon_idx) == Some(&b':') {
                        let val_idx = skip_json_ws(bytes, colon_idx + 1);
                        if s == key && bytes.get(val_idx) == Some(&b'"') {
                            return parse_json_string_at(bytes, val_idx).map(|(val, _)| val);
                        }
                    }
                    expect_key = false;
                }
                i = next;
            }
            _ => i += 1,
        }
    }
    None
}

fn resolve_package_version(manifest_dir: &Path) -> String {
    let pkg_json = manifest_dir.join("../../../package.json");
    if pkg_json.exists() {
        println!("cargo:rerun-if-changed={}", pkg_json.display());
        if let Ok(raw) = fs::read_to_string(&pkg_json)
            && let Some(ver) = extract_top_level_json_string(&raw, "version")
        {
            let trimmed = ver.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned())
}

fn main() {
    println!("cargo:rerun-if-env-changed=AGENT_COMMS_WEB_DIST");

    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set by Cargo"),
    );
    let package_version = resolve_package_version(&manifest_dir);
    println!("cargo:rustc-env=AGENT_COMMS_PACKAGE_VERSION={package_version}");
    let dist_dir = env::var_os("AGENT_COMMS_WEB_DIST")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../../../src/bridges/user/web/dist"));

    if dist_dir.exists() {
        println!("cargo:rerun-if-changed={}", dist_dir.display());
    } else if let Some(parent) = dist_dir.parent()
        && parent.exists()
    {
        println!("cargo:rerun-if-changed={}", parent.display());
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set by Cargo"));
    let generated_path = out_dir.join("embedded_frontend_assets.rs");

    let generated = match collect_dist_literals(&dist_dir) {
        Some(paths) => {
            let worker_expr = match &paths.mesh_worker {
                Some(literal) => format!("Some(include_bytes!({literal}))"),
                None => "None".to_owned(),
            };
            let mut icon_entries = String::new();
            for (name, literal) in &paths.icons {
                let name_lit = rust_string_literal(name);
                icon_entries.push_str(&format!(
                    "        ({name_lit}, include_bytes!({literal})),\n"
                ));
            }
            let mut asset_entries = String::new();
            for (name, literal) in &paths.assets {
                let name_lit = rust_string_literal(name);
                asset_entries.push_str(&format!(
                    "        ({name_lit}, include_bytes!({literal})),\n"
                ));
            }

            format!(
                "pub(crate) struct EmbeddedFrontendAssets {{
    pub index_html: &'static [u8],
    pub bundle_js: &'static [u8],
    pub sw_js: &'static [u8],
    pub manifest_json: &'static [u8],
    pub mesh_worker: Option<&'static [u8]>,
    pub icons: &'static [(&'static str, &'static [u8])],
    pub assets: &'static [(&'static str, &'static [u8])],
}}

pub(crate) fn embedded_frontend_assets() -> Option<EmbeddedFrontendAssets> {{
    const ICONS: &[(&str, &[u8])] = &[
{icon_entries}    ];
    const ASSETS: &[(&str, &[u8])] = &[
{asset_entries}    ];
    Some(EmbeddedFrontendAssets {{
        index_html: include_bytes!({index_html}),
        bundle_js: include_bytes!({bundle_js}),
        sw_js: include_bytes!({sw_js}),
        manifest_json: include_bytes!({manifest_json}),
        mesh_worker: {worker_expr},
        icons: ICONS,
        assets: ASSETS,
    }})
}}
",
                index_html = paths.index_html,
                bundle_js = paths.bundle_js,
                sw_js = paths.sw_js,
                manifest_json = paths.manifest_json,
            )
        }
        None => "pub(crate) struct EmbeddedFrontendAssets {
    pub index_html: &'static [u8],
    pub bundle_js: &'static [u8],
    pub sw_js: &'static [u8],
    pub manifest_json: &'static [u8],
    pub mesh_worker: Option<&'static [u8]>,
    pub icons: &'static [(&'static str, &'static [u8])],
    pub assets: &'static [(&'static str, &'static [u8])],
}

pub(crate) fn embedded_frontend_assets() -> Option<EmbeddedFrontendAssets> {
    None
}
"
        .to_owned(),
    };

    fs::write(&generated_path, generated).expect("failed to write embedded_frontend_assets.rs");
}
