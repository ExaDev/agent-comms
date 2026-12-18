//! Syncs `server.json`, `.claude-plugin/plugin.json`, and `.claude-plugin/marketplace.json`
//! versions from `package.json`, preserving JSON key ordering and two-space formatting.

use std::fs;
use std::path::Path;

use agent_comms_core::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, parse_json_ordered, to_pretty_json_line,
};

fn read_json_object(path: &Path, label: &str) -> Result<OrderedJsonObject, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("failed to read {label}: {e}"))?;
    let val = parse_json_ordered(&raw).map_err(|e| format!("failed to parse {label}: {e}"))?;
    val.as_object()
        .cloned()
        .ok_or_else(|| format!("{label} must contain a JSON object"))
}

fn require_string(obj: &OrderedJsonObject, key: &str, label: &str) -> Result<String, String> {
    obj.get_str(key)
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} must be a string"))
}

/// Synchronizes release manifest versions in `root` from `package.json`.
///
/// # Errors
///
/// Returns a descriptive message if any manifest is unreadable, invalid, or mismatched in name/identifier.
pub fn sync_release_metadata(root: &Path) -> Result<(), String> {
    let package_path = root.join("package.json");
    let plugin_path = root.join(".claude-plugin/plugin.json");
    let marketplace_path = root.join(".claude-plugin/marketplace.json");
    let server_path = root.join("server.json");

    let package_obj = read_json_object(&package_path, "package.json")?;
    let mut plugin_obj = read_json_object(&plugin_path, ".claude-plugin/plugin.json")?;
    let mut marketplace_obj =
        read_json_object(&marketplace_path, ".claude-plugin/marketplace.json")?;
    let mut server_obj = read_json_object(&server_path, "server.json")?;

    let package_version = require_string(&package_obj, "version", "package.json version")?;
    let mcp_name = require_string(&package_obj, "mcpName", "package.json mcpName")?;
    let package_name = require_string(&package_obj, "name", "package.json name")?;
    let server_name = require_string(&server_obj, "name", "server.json name")?;
    let server_version = require_string(&server_obj, "version", "server.json version")?;
    let plugin_version =
        require_string(&plugin_obj, "version", ".claude-plugin/plugin.json version")?;

    let marketplace_plugins = marketplace_obj
        .get("plugins")
        .and_then(OrderedJsonValue::as_array)
        .ok_or(".claude-plugin/marketplace.json must declare a plugins array")?
        .to_vec();

    let mut matched_index = None;
    let mut matched_version = None;
    for (idx, item) in marketplace_plugins.iter().enumerate() {
        if let Some(obj) = item.as_object()
            && obj.get_str("name") == Some(package_name.as_str())
        {
            let ver = require_string(
                obj,
                "version",
                &format!(".claude-plugin/marketplace.json plugins[name={package_name}].version"),
            )?;
            matched_index = Some(idx);
            matched_version = Some(ver);
            break;
        }
    }
    let matched_idx = matched_index.ok_or_else(|| {
        format!(".claude-plugin/marketplace.json has no plugin entry named \"{package_name}\"")
    })?;
    let marketplace_plugin_version = matched_version.unwrap_or_default();

    if server_name != mcp_name {
        return Err(format!(
            "server.json name ({server_name}) must match package.json mcpName ({mcp_name})"
        ));
    }

    let packages = server_obj
        .get("packages")
        .and_then(OrderedJsonValue::as_array)
        .ok_or("server.json must define exactly one package entry")?
        .to_vec();
    if packages.len() != 1 {
        return Err("server.json must define exactly one package entry".to_owned());
    }
    let mut package_entry = packages[0]
        .as_object()
        .cloned()
        .ok_or("server.json package entry must be an object")?;
    let registry_type = require_string(
        &package_entry,
        "registryType",
        "server.json package entry registryType",
    )?;
    let identifier = require_string(
        &package_entry,
        "identifier",
        "server.json package entry identifier",
    )?;
    let package_entry_version = require_string(
        &package_entry,
        "version",
        "server.json package entry version",
    )?;

    if registry_type != "npm" {
        return Err("server.json package entry must use registryType=\"npm\"".to_owned());
    }
    if identifier != package_name {
        return Err(format!(
            "server.json package identifier ({identifier}) must match package.json name ({package_name})"
        ));
    }

    let needs_server_write =
        server_version != package_version || package_entry_version != package_version;
    let needs_plugin_write = plugin_version != package_version;
    let needs_marketplace_write = marketplace_plugin_version != package_version;

    if needs_server_write {
        server_obj.set("version", OrderedJsonValue::String(package_version.clone()));
        package_entry.set("version", OrderedJsonValue::String(package_version.clone()));
        server_obj.set(
            "packages",
            OrderedJsonValue::Array(vec![OrderedJsonValue::Object(package_entry)]),
        );
        fs::write(&server_path, to_pretty_json_line(&server_obj))
            .map_err(|e| format!("failed to write server.json: {e}"))?;
    }
    if needs_plugin_write {
        plugin_obj.set("version", OrderedJsonValue::String(package_version.clone()));
        fs::write(&plugin_path, to_pretty_json_line(&plugin_obj))
            .map_err(|e| format!("failed to write .claude-plugin/plugin.json: {e}"))?;
    }
    if needs_marketplace_write {
        let mut updated_plugins = marketplace_plugins;
        if let Some(mut entry) = updated_plugins[matched_idx].as_object().cloned() {
            entry.set("version", OrderedJsonValue::String(package_version));
            updated_plugins[matched_idx] = OrderedJsonValue::Object(entry);
        }
        marketplace_obj.set("plugins", OrderedJsonValue::Array(updated_plugins));
        fs::write(&marketplace_path, to_pretty_json_line(&marketplace_obj))
            .map_err(|e| format!("failed to write .claude-plugin/marketplace.json: {e}"))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(label: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "xtask-release-meta-{label}-{}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn seed_manifests(root: &Path, target_version: &str, other_version: &str) {
        fs::write(
            root.join("package.json"),
            format!(
                "{{\n  \"name\": \"agent-comms\",\n  \"mcpName\": \"io.github.ExaDev/agent-comms\",\n  \"version\": \"{target_version}\"\n}}\n"
            ),
        )
        .unwrap();
        fs::write(
            root.join(".claude-plugin/plugin.json"),
            format!("{{\n  \"name\": \"agent-comms\",\n  \"version\": \"{other_version}\"\n}}\n"),
        )
        .unwrap();
        fs::write(
            root.join(".claude-plugin/marketplace.json"),
            format!(
                "{{\n  \"plugins\": [\n    {{\n      \"name\": \"agent-comms\",\n      \"version\": \"{other_version}\"\n    }}\n  ]\n}}\n"
            ),
        )
        .unwrap();
        fs::write(
            root.join("server.json"),
            format!(
                "{{\n  \"name\": \"io.github.ExaDev/agent-comms\",\n  \"packages\": [\n    {{\n      \"registryType\": \"npm\",\n      \"identifier\": \"agent-comms\",\n      \"version\": \"{other_version}\"\n    }}\n  ],\n  \"version\": \"{other_version}\"\n}}\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn syncs_versions_preserving_order_and_skips_when_current() {
        let dir = TempRoot::new("sync");
        seed_manifests(&dir.0, "2.0.0", "1.0.0");

        sync_release_metadata(&dir.0).unwrap();

        assert_eq!(
            fs::read_to_string(dir.0.join(".claude-plugin/plugin.json")).unwrap(),
            "{\n  \"name\": \"agent-comms\",\n  \"version\": \"2.0.0\"\n}\n"
        );
        assert_eq!(
            fs::read_to_string(dir.0.join(".claude-plugin/marketplace.json")).unwrap(),
            "{\n  \"plugins\": [\n    {\n      \"name\": \"agent-comms\",\n      \"version\": \"2.0.0\"\n    }\n  ]\n}\n"
        );
        assert_eq!(
            fs::read_to_string(dir.0.join("server.json")).unwrap(),
            "{\n  \"name\": \"io.github.ExaDev/agent-comms\",\n  \"packages\": [\n    {\n      \"registryType\": \"npm\",\n      \"identifier\": \"agent-comms\",\n      \"version\": \"2.0.0\"\n    }\n  ],\n  \"version\": \"2.0.0\"\n}\n"
        );

        // Overwrite with sentinel whitespace to prove no write happens when versions already match.
        let untouched = "{\n  \"name\": \"agent-comms\",\n  \"version\": \"2.0.0\"   \n}\n";
        fs::write(dir.0.join(".claude-plugin/plugin.json"), untouched).unwrap();
        sync_release_metadata(&dir.0).unwrap();
        assert_eq!(
            fs::read_to_string(dir.0.join(".claude-plugin/plugin.json")).unwrap(),
            untouched
        );
    }

    #[test]
    fn refuses_mismatched_server_name() {
        let dir = TempRoot::new("bad-name");
        seed_manifests(&dir.0, "2.0.0", "1.0.0");
        fs::write(
            dir.0.join("server.json"),
            "{\"name\":\"wrong\",\"packages\":[{\"registryType\":\"npm\",\"identifier\":\"agent-comms\",\"version\":\"1.0.0\"}],\"version\":\"1.0.0\"}\n",
        )
        .unwrap();
        let err = sync_release_metadata(&dir.0).unwrap_err();
        assert!(err.contains("must match package.json mcpName"), "{err}");
    }
}
