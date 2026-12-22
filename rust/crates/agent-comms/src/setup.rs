//! Harness detection and config management (`setup`, `status`, `remove`) for pi, Claude Code, Codex, and OpenCode.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use agent_comms_core::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, parse_json_ordered, to_pretty_json_line,
};

/// Explicit package-dir override set by `host-node.mjs` and tests.
pub const PACKAGE_DIR_ENV: &str = "AGENT_COMMS_PACKAGE_DIR";

/// Paths and environment inputs needed by `setup`, `status`, and `remove`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupEnv {
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub pkg_dir: PathBuf,
    pub path_env: Option<OsString>,
    /// `CODEX_HOME`, where Codex reads its configuration instead of `~/.codex`.
    pub codex_home: Option<PathBuf>,
}

/// Resolves the package root containing `src/bridges/{pi,opencode}`:
/// `AGENT_COMMS_PACKAGE_DIR` first, otherwise walking ancestors of the running
/// executable for `package.json` with `"name": "agent-comms"`, falling back to
/// two levels above the executable's directory (`<pkg>/bin/<platform>/agent-comms`).
#[must_use]
pub fn resolve_pkg_dir() -> PathBuf {
    if let Some(dir) = env::var_os(PACKAGE_DIR_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Ok(exe) = env::current_exe() {
        for ancestor in exe.ancestors() {
            let pkg_json = ancestor.join("package.json");
            if let Ok(raw) = fs::read_to_string(&pkg_json)
                && let Ok(val) = parse_json_ordered(&raw)
                && val.as_object().and_then(|obj| obj.get_str("name")) == Some("agent-comms")
            {
                return ancestor.to_path_buf();
            }
        }
        if let Some(fallback) = exe.parent().and_then(Path::parent).and_then(Path::parent) {
            return fallback.to_path_buf();
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn command_on_path(name: &str, path_env: Option<&OsString>) -> bool {
    let Some(raw) = path_env else {
        return false;
    };
    for dir in env::split_paths(raw) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return true;
        }
        #[cfg(windows)]
        {
            let exts = env::var_os("PATHEXT")
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned());
            for ext in exts.split(';').filter(|e| !e.is_empty()) {
                let with_ext = dir.join(format!("{name}{ext}"));
                if is_executable_file(&with_ext) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn read_json_object_or_empty(path: &Path) -> Option<OrderedJsonObject> {
    let raw = fs::read_to_string(path).ok()?;
    let val = parse_json_ordered(&raw).ok()?;
    val.as_object().cloned()
}

fn write_json_file(
    path: &Path,
    obj: &OrderedJsonObject,
    out: &mut dyn Write,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    let body = to_pretty_json_line(obj);
    fs::write(path, body).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    writeln!(out, "  → Wrote {}", path.display()).map_err(|e| e.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CheckResult {
    configured: bool,
    details: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HarnessId {
    Pi,
    ClaudeCode,
    Codex,
    OpenCode,
}

impl HarnessId {
    const ALL: [Self; 4] = [Self::Pi, Self::ClaudeCode, Self::Codex, Self::OpenCode];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Pi => "pi",
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
        }
    }

    fn detect(self, env: &SetupEnv) -> bool {
        match self {
            Self::Pi => env
                .home
                .join(".pi")
                .join("agent")
                .join("extensions")
                .exists(),
            Self::ClaudeCode => command_on_path("claude", env.path_env.as_ref()),
            Self::Codex => command_on_path("codex", env.path_env.as_ref()),
            Self::OpenCode => command_on_path("opencode", env.path_env.as_ref()),
        }
    }

    fn configure(self, env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
        match self {
            Self::Pi => configure_pi(env, out),
            Self::ClaudeCode => configure_claude_code(env, out),
            Self::Codex => configure_codex(env, out),
            Self::OpenCode => configure_opencode(env, out),
        }
    }

    fn remove(self, env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
        match self {
            Self::Pi => remove_pi(env, out),
            Self::ClaudeCode => remove_claude_code(env, out),
            Self::Codex => remove_codex(env, out),
            Self::OpenCode => remove_opencode(env, out),
        }
    }

    fn check(self, env: &SetupEnv) -> CheckResult {
        match self {
            Self::Pi => check_pi(env),
            Self::ClaudeCode => check_claude_code(env),
            Self::Codex => check_codex(env),
            Self::OpenCode => check_opencode(env),
        }
    }
}

/// Runs `agent-comms setup`, returning `Ok(true)` on success or `Ok(false)` when no harness is detected.
///
/// # Errors
///
/// Returns `Err` if reading/writing config files or writing stdout fails.
pub fn run_setup(env: &SetupEnv, out: &mut dyn Write) -> Result<bool, String> {
    writeln!(out, "🔌 Agent Comms setup\n").map_err(|e| e.to_string())?;
    let detected: Vec<HarnessId> = HarnessId::ALL
        .iter()
        .copied()
        .filter(|h| h.detect(env))
        .collect();

    writeln!(out, "Detected harnesses:").map_err(|e| e.to_string())?;
    for h in HarnessId::ALL {
        let mark = if detected.contains(&h) { "✓" } else { "✗" };
        writeln!(out, "  {mark} {}", h.as_str()).map_err(|e| e.to_string())?;
    }

    if detected.is_empty() {
        writeln!(
            out,
            "\nNo supported harnesses found. Install one of: pi, Claude Code, Codex, OpenCode"
        )
        .map_err(|e| e.to_string())?;
        return Ok(false);
    }

    writeln!(out).map_err(|e| e.to_string())?;
    for &h in &detected {
        writeln!(out, "Configuring {}...", h.as_str()).map_err(|e| e.to_string())?;
        h.configure(env, out)?;
    }

    let plural = if detected.len() == 1 { "" } else { "es" };
    writeln!(
        out,
        "\n✓ Done! {} harness{plural} configured.",
        detected.len()
    )
    .map_err(|e| e.to_string())?;
    writeln!(out, "\nBridges run via: npx agent-comms bridge <id>").map_err(|e| e.to_string())?;
    Ok(true)
}

/// Runs `agent-comms status`.
///
/// # Errors
///
/// Returns `Err` if writing to `out` fails.
pub fn run_status(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "🔌 Agent Comms status\n").map_err(|e| e.to_string())?;
    for h in HarnessId::ALL {
        let installed = h.detect(env);
        if !installed {
            writeln!(out, "  ✗ {} — not found", h.as_str()).map_err(|e| e.to_string())?;
            continue;
        }
        let res = h.check(env);
        if res.configured {
            writeln!(out, "  ✓ {} — configured", h.as_str()).map_err(|e| e.to_string())?;
        } else {
            writeln!(out, "  ⚠ {} — detected but not configured", h.as_str())
                .map_err(|e| e.to_string())?;
        }
        for detail in res.details {
            writeln!(out, "    {detail}").map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Runs `agent-comms remove`.
///
/// # Errors
///
/// Returns `Err` if writing/updating config files or writing stdout fails.
pub fn run_remove(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "🔌 Agent Comms removal\n").map_err(|e| e.to_string())?;
    for h in HarnessId::ALL {
        if h.detect(env) {
            writeln!(out, "Removing {}...", h.as_str()).map_err(|e| e.to_string())?;
            h.remove(env, out)?;
        }
    }
    writeln!(out, "\n✓ Done!").map_err(|e| e.to_string())?;
    Ok(())
}

// ─── pi ───────────────────────────────────────────────────────────────────────

fn pi_settings_path(env: &SetupEnv) -> PathBuf {
    env.home.join(".pi").join("agent").join("settings.json")
}

fn pi_bridge_dir(env: &SetupEnv) -> String {
    env.pkg_dir
        .join("native")
        .join("pi.mjs")
        .to_string_lossy()
        .into_owned()
}

fn string_list_field(obj: &OrderedJsonObject, key: &str) -> Option<Vec<String>> {
    let arr = obj.get(key)?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_str()?.to_owned());
    }
    Some(out)
}

fn set_string_list_field(obj: &mut OrderedJsonObject, key: &str, items: Vec<String>) {
    obj.set(
        key,
        OrderedJsonValue::Array(items.into_iter().map(OrderedJsonValue::String).collect()),
    );
}

fn configure_pi(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let settings_path = pi_settings_path(env);
    let mut settings = read_json_object_or_empty(&settings_path).unwrap_or_default();
    let bridge_dir = pi_bridge_dir(env);
    let mut extensions = string_list_field(&settings, "extensions").unwrap_or_default();

    if extensions.contains(&bridge_dir) {
        writeln!(out, "  → Already in {}", settings_path.display()).map_err(|e| e.to_string())?;
    } else {
        extensions.push(bridge_dir);
        set_string_list_field(&mut settings, "extensions", extensions);
        write_json_file(&settings_path, &settings, out)?;
    }
    Ok(())
}

fn remove_pi(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let settings_path = pi_settings_path(env);
    let mut settings = read_json_object_or_empty(&settings_path).unwrap_or_default();
    if let Some(extensions) = string_list_field(&settings, "extensions") {
        let bridge_entry = pi_bridge_dir(env);
        let legacy_bridge_entry = env
            .pkg_dir
            .join("src")
            .join("bridges")
            .join("pi")
            .to_string_lossy()
            .into_owned();
        let filtered: Vec<String> = extensions
            .into_iter()
            .filter(|entry| {
                let normalized = entry.to_lowercase().replace('\\', "/");
                let segments: Vec<&str> = normalized.split('/').collect();
                let matches_legacy_pi = segments
                    .iter()
                    .position(|&s| s == "bridges")
                    .is_some_and(|idx| segments.get(idx + 1) == Some(&"pi"))
                    && normalized.contains("agent-comms");
                let matches_native_pi =
                    segments
                        .iter()
                        .position(|&s| s == "native")
                        .is_some_and(|idx| {
                            matches!(
                                segments.get(idx + 1).copied(),
                                Some("pi" | "pi.mjs" | "pi.cjs")
                            )
                        })
                        && normalized.contains("agent-comms");
                !(matches_legacy_pi
                    || matches_native_pi
                    || entry == &bridge_entry
                    || entry == &legacy_bridge_entry)
            })
            .collect();
        set_string_list_field(&mut settings, "extensions", filtered);
        write_json_file(&settings_path, &settings, out)?;
    }
    Ok(())
}

fn check_pi(env: &SetupEnv) -> CheckResult {
    let settings_path = pi_settings_path(env);
    let settings = read_json_object_or_empty(&settings_path).unwrap_or_default();
    let bridge_dir = pi_bridge_dir(env);
    let configured =
        string_list_field(&settings, "extensions").is_some_and(|ext| ext.contains(&bridge_dir));
    CheckResult {
        configured,
        details: if configured {
            vec![format!("Extension: {bridge_dir}")]
        } else {
            vec![format!("Not in {} extensions", settings_path.display())]
        },
    }
}

// ─── Claude Code ──────────────────────────────────────────────────────────────

fn claude_mcp_path(env: &SetupEnv) -> PathBuf {
    env.cwd.join(".mcp.json")
}

fn configure_claude_code(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let mcp_path = claude_mcp_path(env);
    let mut config = read_json_object_or_empty(&mcp_path).unwrap_or_default();
    let mut servers = config
        .get("mcpServers")
        .and_then(OrderedJsonValue::as_object)
        .cloned()
        .unwrap_or_default();

    let mut entry = OrderedJsonObject::new();
    entry.set("command", OrderedJsonValue::String("npx".to_owned()));
    entry.set(
        "args",
        OrderedJsonValue::Array(vec![
            OrderedJsonValue::String("agent-comms".to_owned()),
            OrderedJsonValue::String("bridge".to_owned()),
            OrderedJsonValue::String("claude-code".to_owned()),
        ]),
    );
    servers.set("agent-comms", OrderedJsonValue::Object(entry));
    config.set("mcpServers", OrderedJsonValue::Object(servers));

    write_json_file(&mcp_path, &config, out)
}

fn remove_claude_code(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let mcp_path = claude_mcp_path(env);
    let Some(mut config) = read_json_object_or_empty(&mcp_path) else {
        return Ok(());
    };
    let Some(mut servers) = config
        .get("mcpServers")
        .and_then(OrderedJsonValue::as_object)
        .cloned()
    else {
        return Ok(());
    };
    if servers.remove("agent-comms").is_some() {
        config.set("mcpServers", OrderedJsonValue::Object(servers));
        write_json_file(&mcp_path, &config, out)?;
        writeln!(out, "  Removed agent-comms from {}", mcp_path.display())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn check_claude_code(env: &SetupEnv) -> CheckResult {
    let mcp_path = claude_mcp_path(env);
    let config = read_json_object_or_empty(&mcp_path).unwrap_or_default();
    let command = config
        .get("mcpServers")
        .and_then(OrderedJsonValue::as_object)
        .and_then(|servers| servers.get("agent-comms"))
        .and_then(OrderedJsonValue::as_object)
        .and_then(|entry| entry.get_str("command"))
        .map(str::to_owned);

    match command {
        Some(cmd) => CheckResult {
            configured: true,
            details: vec![
                format!("Config: {}", mcp_path.display()),
                format!("Command: {cmd}"),
            ],
        },
        None => CheckResult {
            configured: false,
            details: vec![format!("Not in {}", mcp_path.display())],
        },
    }
}

// ─── Codex ────────────────────────────────────────────────────────────────────

fn codex_toml_path(env: &SetupEnv) -> PathBuf {
    env.codex_home
        .clone()
        .unwrap_or_else(|| env.home.join(".codex"))
        .join("config.toml")
}

/// Codex passes an MCP server only a few variables; the bridge queues messages under this one.
const CODEX_ENV_LINE: &str = "env_vars = [\"CODEX_HOME\"]";

const CODEX_SERVER: [&str; 2] = ["mcp_servers", "agent-comms"];

/// The parts of a dotted TOML key or table header, unquoted: `a."b.c"` is `a` then `b.c`.
fn toml_key(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut quote = None;
    for ch in text.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => parts
                .iter_mut()
                .rev()
                .take(1)
                .for_each(|part| part.push(ch)),
            None if matches!(ch, '"' | '\'') => quote = Some(ch),
            None if ch == '.' => parts.push(String::new()),
            None if matches!(ch, '=' | ']' | '#') => break,
            None if ch == '[' || ch.is_whitespace() => {}
            None => parts
                .iter_mut()
                .rev()
                .take(1)
                .for_each(|part| part.push(ch)),
        }
    }
    parts
}

/// How many more `[` and `{` than `]` and `}` a line opens, outside strings and comments.
fn bracket_balance(line: &str) -> i32 {
    let mut balance = 0;
    let mut quote = None;
    for ch in line.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => {}
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '#' => break,
                '[' | '{' => balance += 1,
                ']' | '}' => balance -= 1,
                _ => {}
            },
        }
    }
    balance
}

/// `content` without the `agent-comms` server, in whichever form it was written, and nothing else.
fn without_codex_server(content: &str) -> String {
    let is_server = |parts: &[String]| parts.iter().take(2).eq(CODEX_SERVER.iter());
    let mut table: Vec<String> = Vec::new();
    // Brackets left open by a value that runs over several lines, and whether it is dropped.
    let (mut open, mut dropping) = (0, false);
    let kept: Vec<&str> = content
        .split('\n')
        .filter(|line| {
            let trimmed = line.trim();
            if open > 0 {
                open += bracket_balance(trimmed);
                return !dropping;
            }
            if trimmed == "# Agent Comms MCP tool server" {
                return false;
            }
            // Comments and blank lines may belong to the table that follows.
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return true;
            }
            if trimmed.starts_with('[') {
                table = toml_key(trimmed);
                return !is_server(&table);
            }
            open = bracket_balance(trimmed);
            let mut key = table.clone();
            key.extend(toml_key(trimmed));
            dropping = is_server(&key);
            !dropping
        })
        .collect();
    format!("{}\n", kept.join("\n").trim_end())
}

const CODEX_BLOCK: &str = concat!(
    "# Agent Comms MCP tool server\n",
    "[mcp_servers.agent-comms]\n",
    "command = \"npx\"\n",
    "args = [\"agent-comms\", \"bridge\", \"codex\"]\n",
    "env_vars = [\"CODEX_HOME\"]",
);

fn configure_codex(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let toml_path = codex_toml_path(env);
    if toml_path.exists() {
        let content = fs::read_to_string(&toml_path)
            .map_err(|e| format!("failed to read {}: {e}", toml_path.display()))?;
        let lines: Vec<&str> = content.split('\n').collect();
        let table = lines
            .iter()
            .position(|line| line.trim().starts_with('[') && toml_key(line.trim()) == CODEX_SERVER);
        let lacks_env = table.filter(|at| {
            !lines[at + 1..]
                .iter()
                .take_while(|line| !line.trim_start().starts_with('['))
                .any(|line| line.trim_start().starts_with("env_vars"))
        });
        if let Some(at) = lacks_env {
            let mut next = lines.clone();
            next.insert(at + 1, CODEX_ENV_LINE);
            fs::write(&toml_path, next.join("\n"))
                .map_err(|e| format!("failed to write {}: {e}", toml_path.display()))?;
            writeln!(out, "  → Updated {}", toml_path.display()).map_err(|e| e.to_string())?;
        } else if content.contains("agent-comms") {
            writeln!(out, "  → Already in {}", toml_path.display()).map_err(|e| e.to_string())?;
        } else {
            let next = format!("{}\n{CODEX_BLOCK}\n", content.trim_end());
            fs::write(&toml_path, next)
                .map_err(|e| format!("failed to write {}: {e}", toml_path.display()))?;
            writeln!(out, "  → Appended MCP server to {}", toml_path.display())
                .map_err(|e| e.to_string())?;
        }
    } else {
        if let Some(parent) = toml_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        fs::write(&toml_path, format!("{CODEX_BLOCK}\n"))
            .map_err(|e| format!("failed to write {}: {e}", toml_path.display()))?;
        writeln!(out, "  → Created {}", toml_path.display()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn remove_codex(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let toml_path = codex_toml_path(env);
    if !toml_path.exists() {
        return Ok(());
    }
    let content = fs::read_to_string(&toml_path)
        .map_err(|e| format!("failed to read {}: {e}", toml_path.display()))?;
    let next = without_codex_server(&content);
    fs::write(&toml_path, next)
        .map_err(|e| format!("failed to write {}: {e}", toml_path.display()))?;
    writeln!(out, "  Removed agent-comms from {}", toml_path.display())
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn check_codex(env: &SetupEnv) -> CheckResult {
    let toml_path = codex_toml_path(env);
    if !toml_path.exists() {
        return CheckResult {
            configured: false,
            details: vec![format!("{} not found", toml_path.display())],
        };
    }
    let ok = fs::read_to_string(&toml_path)
        .map(|raw| raw.contains("agent-comms"))
        .unwrap_or(false);
    CheckResult {
        configured: ok,
        details: vec![if ok {
            format!("MCP server in {}", toml_path.display())
        } else {
            format!("Not in {}", toml_path.display())
        }],
    }
}

// ─── OpenCode ─────────────────────────────────────────────────────────────────

fn opencode_config_path(env: &SetupEnv) -> PathBuf {
    env.cwd.join("opencode.json")
}

fn opencode_plugin_path(env: &SetupEnv) -> String {
    env.pkg_dir
        .join("native")
        .join("opencode.mjs")
        .to_string_lossy()
        .into_owned()
}

fn configure_opencode(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let config_path = opencode_config_path(env);
    let mut config = read_json_object_or_empty(&config_path).unwrap_or_default();
    let bridge_dir = opencode_plugin_path(env);
    let mut plugins = string_list_field(&config, "plugin").unwrap_or_default();

    if plugins.contains(&bridge_dir) {
        writeln!(out, "  → Already in {}", config_path.display()).map_err(|e| e.to_string())?;
    } else {
        plugins.push(bridge_dir);
        set_string_list_field(&mut config, "plugin", plugins);
        write_json_file(&config_path, &config, out)?;
    }
    Ok(())
}

fn remove_opencode(env: &SetupEnv, out: &mut dyn Write) -> Result<(), String> {
    let config_path = opencode_config_path(env);
    let Some(mut config) = read_json_object_or_empty(&config_path) else {
        return Ok(());
    };
    let bridge_dir = opencode_plugin_path(env);
    let legacy_bridge_path = env
        .pkg_dir
        .join("src")
        .join("bridges")
        .join("opencode")
        .join("plugin.ts")
        .to_string_lossy()
        .into_owned();
    if let Some(plugins) = string_list_field(&config, "plugin") {
        let filtered: Vec<String> = plugins
            .into_iter()
            .filter(|p| {
                let normalized = p.to_lowercase().replace('\\', "/");
                let is_agent_comms = normalized.contains("agent-comms");
                let matches_legacy =
                    is_agent_comms && normalized.ends_with("/src/bridges/opencode/plugin.ts");
                let matches_native = is_agent_comms
                    && (normalized.ends_with("/native/opencode.mjs")
                        || normalized.ends_with("/native/opencode.cjs"));
                p != &bridge_dir && p != &legacy_bridge_path && !matches_legacy && !matches_native
            })
            .collect();
        set_string_list_field(&mut config, "plugin", filtered);
        write_json_file(&config_path, &config, out)?;
        writeln!(out, "  Removed agent-comms from {}", config_path.display())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn check_opencode(env: &SetupEnv) -> CheckResult {
    let config_path = opencode_config_path(env);
    let config = read_json_object_or_empty(&config_path).unwrap_or_default();
    let bridge_dir = opencode_plugin_path(env);
    let configured =
        string_list_field(&config, "plugin").is_some_and(|plugins| plugins.contains(&bridge_dir));
    CheckResult {
        configured,
        details: if configured {
            vec![format!("Plugin: {bridge_dir}")]
        } else {
            vec![format!("Not in {}", config_path.display())]
        },
    }
}
