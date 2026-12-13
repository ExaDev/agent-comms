//! Static dashboard asset loader supporting build-time embedding, explicit dist
//! directories, and simulated unbuilt (`503`) mode.

use std::fs;
use std::path::{Path, PathBuf};

use agent_comms_core::web_pairing::{
    ICON_FILENAMES, MESH_WORKER_PLACEHOLDER, frontend_asset_content_type,
};

include!(concat!(env!("OUT_DIR"), "/embedded_frontend_assets.rs"));

/// Controls where frontend dashboard assets are loaded from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WebAssetsSource {
    /// Serve the assets embedded at compile time, or `Unavailable` when `dist/` was unbuilt.
    #[default]
    Embedded,
    /// Serve directly from `dist_dir` on disk (returns `Unavailable` if required files are absent).
    Directory(PathBuf),
    /// Always treat the frontend bundle as unbuilt (`503 Service Unavailable`).
    Unavailable,
}

/// Binary asset payload and HTTP response metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetPayload {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub extra_headers: &'static [(&'static str, &'static str)],
}

/// Result of resolving a frontend asset route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetLookup {
    /// Asset exists and is ready to serve.
    Found(AssetPayload),
    /// The request targets a known frontend route, but the dashboard bundle is not built (`503`).
    Unavailable,
    /// The path is not a known frontend asset route (`404`).
    NotFound,
}

/// Loads dashboard frontend files from embedded bytes or disk.
#[derive(Clone, Debug)]
pub struct AssetLoader {
    source: WebAssetsSource,
}

const SW_HEADERS: &[(&str, &str)] = &[("Service-Worker-Allowed", "/")];
const IMMUTABLE_ASSET_HEADERS: &[(&str, &str)] = &[("Cache-Control", "public, max-age=604800")];

impl AssetLoader {
    /// Constructs a loader backed by `source`.
    #[must_use]
    pub const fn new(source: WebAssetsSource) -> Self {
        Self { source }
    }

    /// Looks up one HTTP pathname (already stripped of query string).
    #[must_use]
    pub fn resolve(&self, path: &str) -> AssetLookup {
        let Some(route) = parse_frontend_route(path) else {
            return AssetLookup::NotFound;
        };

        match &self.source {
            WebAssetsSource::Unavailable => AssetLookup::Unavailable,
            WebAssetsSource::Embedded => match embedded_frontend_assets() {
                Some(embedded) => lookup_embedded(&embedded, route),
                None => AssetLookup::Unavailable,
            },
            WebAssetsSource::Directory(dist_dir) => lookup_directory(dist_dir, route),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum FrontendRoute<'a> {
    IndexHtml,
    BundleJs,
    SwJs,
    MeshWorkerJs,
    ManifestJson,
    Icon(&'a str),
    Asset(&'a str),
}

fn parse_frontend_route(path: &str) -> Option<FrontendRoute<'_>> {
    match path {
        "/" | "/index.html" => Some(FrontendRoute::IndexHtml),
        "/bundle.js" => Some(FrontendRoute::BundleJs),
        "/sw.js" => Some(FrontendRoute::SwJs),
        "/mesh-worker.js" => Some(FrontendRoute::MeshWorkerJs),
        "/manifest.json" => Some(FrontendRoute::ManifestJson),
        _ => {
            if let Some(icon_name) = path.strip_prefix("/icons/") {
                return Some(FrontendRoute::Icon(icon_name));
            }
            if let Some(asset_name) = path.strip_prefix("/assets/") {
                return Some(FrontendRoute::Asset(asset_name));
            }
            None
        }
    }
}

fn is_safe_single_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

fn lookup_embedded(embedded: &EmbeddedFrontendAssets, route: FrontendRoute<'_>) -> AssetLookup {
    match route {
        FrontendRoute::IndexHtml => AssetLookup::Found(AssetPayload {
            bytes: embedded.index_html.to_vec(),
            content_type: "text/html; charset=utf-8",
            extra_headers: &[],
        }),
        FrontendRoute::BundleJs => AssetLookup::Found(AssetPayload {
            bytes: embedded.bundle_js.to_vec(),
            content_type: "application/javascript; charset=utf-8",
            extra_headers: &[],
        }),
        FrontendRoute::SwJs => AssetLookup::Found(AssetPayload {
            bytes: embedded.sw_js.to_vec(),
            content_type: "application/javascript; charset=utf-8",
            extra_headers: SW_HEADERS,
        }),
        FrontendRoute::MeshWorkerJs => AssetLookup::Found(AssetPayload {
            bytes: embedded
                .mesh_worker
                .unwrap_or(MESH_WORKER_PLACEHOLDER)
                .to_vec(),
            content_type: "application/javascript; charset=utf-8",
            extra_headers: &[],
        }),
        FrontendRoute::ManifestJson => AssetLookup::Found(AssetPayload {
            bytes: embedded.manifest_json.to_vec(),
            content_type: "application/manifest+json; charset=utf-8",
            extra_headers: &[],
        }),
        FrontendRoute::Icon(name) => {
            if !ICON_FILENAMES.contains(&name) {
                return AssetLookup::NotFound;
            }
            match embedded
                .icons
                .iter()
                .find(|(candidate, _)| *candidate == name)
            {
                Some((_, bytes)) => AssetLookup::Found(AssetPayload {
                    bytes: (*bytes).to_vec(),
                    content_type: "image/svg+xml",
                    extra_headers: IMMUTABLE_ASSET_HEADERS,
                }),
                None => AssetLookup::NotFound,
            }
        }
        FrontendRoute::Asset(name) => {
            if !is_safe_single_segment(name) {
                return AssetLookup::NotFound;
            }
            match embedded
                .assets
                .iter()
                .find(|(candidate, _)| *candidate == name)
            {
                Some((_, bytes)) => AssetLookup::Found(AssetPayload {
                    bytes: (*bytes).to_vec(),
                    content_type: frontend_asset_content_type(name),
                    extra_headers: IMMUTABLE_ASSET_HEADERS,
                }),
                None => AssetLookup::NotFound,
            }
        }
    }
}

fn is_directory_built(dist_dir: &Path) -> bool {
    dist_dir.join("index.html").is_file()
        && dist_dir.join("bundle.js").is_file()
        && dist_dir.join("sw.js").is_file()
        && dist_dir.join("manifest.json").is_file()
        && ICON_FILENAMES
            .iter()
            .all(|icon| dist_dir.join("icons").join(icon).is_file())
}

fn lookup_directory(dist_dir: &Path, route: FrontendRoute<'_>) -> AssetLookup {
    if !is_directory_built(dist_dir) {
        return AssetLookup::Unavailable;
    }

    match route {
        FrontendRoute::IndexHtml => read_file_asset(
            &dist_dir.join("index.html"),
            "text/html; charset=utf-8",
            &[],
        ),
        FrontendRoute::BundleJs => read_file_asset(
            &dist_dir.join("bundle.js"),
            "application/javascript; charset=utf-8",
            &[],
        ),
        FrontendRoute::SwJs => read_file_asset(
            &dist_dir.join("sw.js"),
            "application/javascript; charset=utf-8",
            SW_HEADERS,
        ),
        FrontendRoute::MeshWorkerJs => match fs::read(dist_dir.join("mesh-worker.js")) {
            Ok(bytes) => AssetLookup::Found(AssetPayload {
                bytes,
                content_type: "application/javascript; charset=utf-8",
                extra_headers: &[],
            }),
            Err(_) => AssetLookup::Found(AssetPayload {
                bytes: MESH_WORKER_PLACEHOLDER.to_vec(),
                content_type: "application/javascript; charset=utf-8",
                extra_headers: &[],
            }),
        },
        FrontendRoute::ManifestJson => read_file_asset(
            &dist_dir.join("manifest.json"),
            "application/manifest+json; charset=utf-8",
            &[],
        ),
        FrontendRoute::Icon(name) => {
            if !ICON_FILENAMES.contains(&name) {
                return AssetLookup::NotFound;
            }
            read_file_asset(
                &dist_dir.join("icons").join(name),
                "image/svg+xml",
                IMMUTABLE_ASSET_HEADERS,
            )
        }
        FrontendRoute::Asset(name) => {
            if !is_safe_single_segment(name) {
                return AssetLookup::NotFound;
            }
            let assets_dir = dist_dir.join("assets");
            let Ok(root_canonical) = fs::canonicalize(&assets_dir) else {
                return AssetLookup::NotFound;
            };
            let candidate = assets_dir.join(name);
            let Ok(file_canonical) = fs::canonicalize(&candidate) else {
                return AssetLookup::NotFound;
            };
            if !file_canonical.starts_with(&root_canonical) || !file_canonical.is_file() {
                return AssetLookup::NotFound;
            }
            read_file_asset(
                &file_canonical,
                frontend_asset_content_type(name),
                IMMUTABLE_ASSET_HEADERS,
            )
        }
    }
}

fn read_file_asset(
    path: &Path,
    content_type: &'static str,
    extra_headers: &'static [(&'static str, &'static str)],
) -> AssetLookup {
    match fs::read(path) {
        Ok(bytes) => AssetLookup::Found(AssetPayload {
            bytes,
            content_type,
            extra_headers,
        }),
        Err(_) => AssetLookup::NotFound,
    }
}
