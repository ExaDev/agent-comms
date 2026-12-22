use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_comms::account::hidden_line_step;
use agent_comms::account::{ACCOUNT_PASSPHRASE_ENV, HiddenLineStep};
use agent_comms::args::{ACCOUNT_USAGE, CLI_USAGE_LINES, PAIRING_USAGE};
use agent_comms::std_host::{StdHost, write_file_exclusive_0600};
use agent_comms::web::pairing::PAIRING_SECRET_FILENAME;
use agent_comms_core::host::{Host, HostErrorKind};
use agent_comms_core::ordered_json::{
    OrderedJsonObject, OrderedJsonValue, hex_encode_lower, to_pretty_json_line,
};
use agent_comms_core::user_identity::load_or_create_user_identity;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-comms-cli-test-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_agent-comms")
}

fn make_executable(dir: &Path, name: &str) {
    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
    }
}

#[test]
fn std_host_pid_liveness_and_exclusive_write() {
    let host = StdHost::new();
    assert!(host.is_pid_alive(host.pid()));
    assert!(!host.is_pid_alive(0));
    assert!(!host.is_pid_alive(u32::MAX));

    let dir = TempDir::new("std-host");
    let target = dir.path.join("bundle.txt");
    let target_str = target.to_str().unwrap();
    write_file_exclusive_0600(target_str, "first\n").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let err = write_file_exclusive_0600(target_str, "second\n").unwrap_err();
    assert_eq!(err.kind, HostErrorKind::AlreadyExists);
    assert!(err.message.contains("EEXIST"), "{}", err.message);
    assert_eq!(fs::read_to_string(&target).unwrap(), "first\n");
}

#[test]
fn unknown_command_prints_usage_and_piped_default_serves_mcp_stdio() {
    let out = Command::new(bin_path())
        .arg("not-a-command")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stdout,
        format!("{}\n{}\n", CLI_USAGE_LINES[0], CLI_USAGE_LINES[1])
    );
    assert_eq!(stderr, "");

    let root = TempDir::new("piped-mcp-default");
    let home = root.path.join("home");
    let data = root.path.join("data");
    let cwd = root.path.join("cwd");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    let mut child = Command::new(bin_path())
        .current_dir(&cwd)
        .env_remove("CODEX_HOME")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("AGENT_COMMS_DATA_DIR", &data)
        .env("AGENT_COMMS_HUB_URL", "ws://127.0.0.1:1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"cli-test","version":"0"}}}}}}"#
        )
        .unwrap();
    }
    let mcp_out = child.wait_with_output().unwrap();
    assert!(
        mcp_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&mcp_out.stderr)
    );
    let mcp_stdout = String::from_utf8(mcp_out.stdout).unwrap();
    let first_line = mcp_stdout.lines().next().expect("MCP initialize reply");
    assert!(first_line.contains("\"serverInfo\""), "{mcp_stdout}");
}

#[test]
fn setup_exits_one_when_no_harnesses_detected() {
    let root = TempDir::new("none");
    let home = root.path.join("home");
    let cwd = root.path.join("cwd");
    let pkg = root.path.join("pkg");
    let empty_bin = root.path.join("empty-bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir_all(&pkg).unwrap();
    fs::create_dir_all(&empty_bin).unwrap();

    let out = Command::new(bin_path())
        .arg("setup")
        .current_dir(&cwd)
        .env_remove("CODEX_HOME")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PATH", &empty_bin)
        .env("AGENT_COMMS_PACKAGE_DIR", &pkg)
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout,
        "🔌 Agent Comms setup\n\nDetected harnesses:\n  ✗ pi\n  ✗ claude-code\n  ✗ codex\n  ✗ opencode\n\nNo supported harnesses found. Install one of: pi, Claude Code, Codex, OpenCode\n"
    );
}

#[test]
fn setup_status_and_remove_roundtrip_all_harnesses() {
    let root = TempDir::new("harnesses");
    let home = root.path.join("home");
    let cwd = root.path.join("cwd");
    let pkg = root.path.join("pkg");
    let stub_bin = root.path.join("bin");
    fs::create_dir_all(home.join(".pi/agent/extensions")).unwrap();
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir_all(&pkg).unwrap();
    fs::create_dir_all(&stub_bin).unwrap();
    for cmd in ["claude", "codex", "opencode"] {
        make_executable(&stub_bin, cmd);
    }

    // Seed pre-existing settings/configs to verify preservation and trimming.
    fs::write(
        home.join(".pi/agent/settings.json"),
        "{\n  \"theme\": \"dark\",\n  \"extensions\": [\n    \"/unrelated/Bridges/pi/agent-comms-extra\",\n    \"/legacy/agent-comms/src/bridges/pi\",\n    \"/other/plugin\"\n  ]\n}\n",
    )
    .unwrap();
    fs::write(
        cwd.join(".mcp.json"),
        "{\n  \"mcpServers\": {\n    \"other\": {\n      \"command\": \"echo\",\n      \"args\": [\"hi\"]\n    }\n  },\n  \"extra\": 42\n}\n",
    )
    .unwrap();
    fs::write(home.join(".codex/config.toml"), "model = \"gpt-5\"\n\n\n").unwrap();
    fs::write(
        cwd.join("opencode.json"),
        "{\n  \"theme\": \"nord\",\n  \"plugin\": [\n    \"/legacy/agent-comms/src/bridges/opencode/plugin.ts\",\n    \"/other/plugin.ts\"\n  ]\n}\n",
    )
    .unwrap();

    // Status before setup shows detected-but-not-configured warnings.
    let pre_status = Command::new(bin_path())
        .arg("status")
        .current_dir(&cwd)
        .env_remove("CODEX_HOME")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PATH", &stub_bin)
        .env("AGENT_COMMS_PACKAGE_DIR", &pkg)
        .output()
        .unwrap();
    assert!(pre_status.status.success());
    let pre_stdout = String::from_utf8(pre_status.stdout).unwrap();
    assert!(pre_stdout.contains("⚠ pi — detected but not configured"));
    assert!(pre_stdout.contains("⚠ claude-code — detected but not configured"));
    assert!(pre_stdout.contains("⚠ codex — detected but not configured"));
    assert!(pre_stdout.contains("⚠ opencode — detected but not configured"));

    // Setup configures all 4.
    let setup = Command::new(bin_path())
        .arg("setup")
        .current_dir(&cwd)
        .env_remove("CODEX_HOME")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PATH", &stub_bin)
        .env("AGENT_COMMS_PACKAGE_DIR", &pkg)
        .output()
        .unwrap();
    assert!(
        setup.status.success(),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let setup_stdout = String::from_utf8(setup.stdout).unwrap();
    assert!(setup_stdout.contains("✓ Done! 4 harnesses configured."));
    assert!(setup_stdout.contains("Bridges run via: npx agent-comms bridge <id>"));

    let pi_expected = pkg.join("native").join("pi.mjs");
    let opencode_expected = pkg.join("native").join("opencode.mjs");

    let expected_pi_settings = OrderedJsonObject::from(vec![
        (
            "theme".to_owned(),
            OrderedJsonValue::String("dark".to_owned()),
        ),
        (
            "extensions".to_owned(),
            OrderedJsonValue::Array(vec![
                OrderedJsonValue::String("/unrelated/Bridges/pi/agent-comms-extra".to_owned()),
                OrderedJsonValue::String("/legacy/agent-comms/src/bridges/pi".to_owned()),
                OrderedJsonValue::String("/other/plugin".to_owned()),
                OrderedJsonValue::String(pi_expected.to_string_lossy().into_owned()),
            ]),
        ),
    ]);
    assert_eq!(
        fs::read_to_string(home.join(".pi/agent/settings.json")).unwrap(),
        to_pretty_json_line(&expected_pi_settings)
    );
    assert_eq!(
        fs::read_to_string(cwd.join(".mcp.json")).unwrap(),
        "{\n  \"mcpServers\": {\n    \"other\": {\n      \"command\": \"echo\",\n      \"args\": [\n        \"hi\"\n      ]\n    },\n    \"agent-comms\": {\n      \"command\": \"npx\",\n      \"args\": [\n        \"agent-comms\",\n        \"bridge\",\n        \"claude-code\"\n      ]\n    }\n  },\n  \"extra\": 42\n}\n"
    );
    assert_eq!(
        fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
        "model = \"gpt-5\"\n# Agent Comms MCP tool server\n[mcp_servers.agent-comms]\ncommand = \"npx\"\nargs = [\"agent-comms\", \"bridge\", \"codex\"]\nenv_vars = [\"CODEX_HOME\"]\n"
    );
    let expected_opencode = OrderedJsonObject::from(vec![
        (
            "theme".to_owned(),
            OrderedJsonValue::String("nord".to_owned()),
        ),
        (
            "plugin".to_owned(),
            OrderedJsonValue::Array(vec![
                OrderedJsonValue::String(
                    "/legacy/agent-comms/src/bridges/opencode/plugin.ts".to_owned(),
                ),
                OrderedJsonValue::String("/other/plugin.ts".to_owned()),
                OrderedJsonValue::String(opencode_expected.to_string_lossy().into_owned()),
            ]),
        ),
    ]);
    assert_eq!(
        fs::read_to_string(cwd.join("opencode.json")).unwrap(),
        to_pretty_json_line(&expected_opencode)
    );

    // Second setup is idempotent.
    let setup_again = Command::new(bin_path())
        .arg("setup")
        .current_dir(&cwd)
        .env_remove("CODEX_HOME")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PATH", &stub_bin)
        .env("AGENT_COMMS_PACKAGE_DIR", &pkg)
        .output()
        .unwrap();
    assert!(setup_again.status.success());
    let again_stdout = String::from_utf8(setup_again.stdout).unwrap();
    assert!(again_stdout.contains("→ Already in"));

    // Status after setup shows configured across all 4.
    let post_status = Command::new(bin_path())
        .arg("status")
        .current_dir(&cwd)
        .env_remove("CODEX_HOME")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PATH", &stub_bin)
        .env("AGENT_COMMS_PACKAGE_DIR", &pkg)
        .output()
        .unwrap();
    assert!(post_status.status.success());
    let post_stdout = String::from_utf8(post_status.stdout).unwrap();
    assert!(post_stdout.contains("✓ pi — configured"));
    assert!(post_stdout.contains("✓ claude-code — configured"));
    assert!(post_stdout.contains("✓ codex — configured"));
    assert!(post_stdout.contains("✓ opencode — configured"));

    // Remove drops agent-comms entries while keeping unrelated config.
    let remove = Command::new(bin_path())
        .arg("remove")
        .current_dir(&cwd)
        .env_remove("CODEX_HOME")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PATH", &stub_bin)
        .env("AGENT_COMMS_PACKAGE_DIR", &pkg)
        .output()
        .unwrap();
    assert!(remove.status.success());
    let remove_stdout = String::from_utf8(remove.stdout).unwrap();
    assert!(remove_stdout.contains("Removed agent-comms from"));
    assert!(remove_stdout.contains("✓ Done!"));

    assert_eq!(
        fs::read_to_string(home.join(".pi/agent/settings.json")).unwrap(),
        "{\n  \"theme\": \"dark\",\n  \"extensions\": [\n    \"/other/plugin\"\n  ]\n}\n"
    );
    assert_eq!(
        fs::read_to_string(cwd.join(".mcp.json")).unwrap(),
        "{\n  \"mcpServers\": {\n    \"other\": {\n      \"command\": \"echo\",\n      \"args\": [\n        \"hi\"\n      ]\n    }\n  },\n  \"extra\": 42\n}\n"
    );
    assert_eq!(
        fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
        "model = \"gpt-5\"\n"
    );
    assert_eq!(
        fs::read_to_string(cwd.join("opencode.json")).unwrap(),
        "{\n  \"theme\": \"nord\",\n  \"plugin\": [\n    \"/other/plugin.ts\"\n  ]\n}\n"
    );
}

#[test]
fn account_export_import_and_error_paths() {
    let root = TempDir::new("account-cli");
    let machine_a = root.path.join("machine-a");
    let machine_b = root.path.join("machine-b");
    fs::create_dir_all(&machine_a).unwrap();
    fs::create_dir_all(&machine_b).unwrap();
    let bundle = root.path.join("account.bundle");

    // Seed machine_a and machine_b with distinct accounts first.
    let host = StdHost::new();
    let id_a = load_or_create_user_identity(
        &host,
        Some(&agent_comms_core::user_identity::UserIdentityOptions {
            dir: Some(machine_a.to_string_lossy().into_owned()),
        }),
    )
    .unwrap();
    let id_b = load_or_create_user_identity(
        &host,
        Some(&agent_comms_core::user_identity::UserIdentityOptions {
            dir: Some(machine_b.to_string_lossy().into_owned()),
        }),
    )
    .unwrap();
    let hex_a = hex_encode_lower(&id_a.device_id);
    let hex_b = hex_encode_lower(&id_b.device_id);
    assert_ne!(hex_a, hex_b);

    // Invalid account arguments print usage to stderr and exit 1.
    for args in [
        vec!["account"],
        vec!["account", "export"],
        vec!["account", "export", "a", "b"],
        vec!["account", "unknown"],
    ] {
        let bad = Command::new(bin_path()).args(&args).output().unwrap();
        assert!(!bad.status.success());
        assert_eq!(String::from_utf8(bad.stdout).unwrap(), "");
        assert_eq!(
            String::from_utf8(bad.stderr)
                .unwrap()
                .trim_end_matches('\n'),
            ACCOUNT_USAGE
        );
    }

    // Missing TTY without passphrase env var fails clearly on stderr.
    let no_tty = Command::new(bin_path())
        .args(["account", "export", bundle.to_str().unwrap()])
        .env("AGENT_COMMS_DATA_DIR", &machine_a)
        .env_remove(ACCOUNT_PASSPHRASE_ENV)
        .output()
        .unwrap();
    assert!(!no_tty.status.success());
    assert!(
        String::from_utf8(no_tty.stderr)
            .unwrap()
            .contains(ACCOUNT_PASSPHRASE_ENV)
    );

    // Weak passphrase is refused.
    let weak = Command::new(bin_path())
        .args(["account", "export", bundle.to_str().unwrap()])
        .env("AGENT_COMMS_DATA_DIR", &machine_a)
        .env(ACCOUNT_PASSPHRASE_ENV, "short")
        .output()
        .unwrap();
    assert!(!weak.status.success());
    assert!(!bundle.exists());

    // Valid export succeeds with 0600 and sealed bundle.
    let pass = "correct horse battery staple";
    let export = Command::new(bin_path())
        .args(["account", "export", bundle.to_str().unwrap()])
        .env("AGENT_COMMS_DATA_DIR", &machine_a)
        .env(ACCOUNT_PASSPHRASE_ENV, pass)
        .output()
        .unwrap();
    assert!(
        export.status.success(),
        "{}",
        String::from_utf8_lossy(&export.stderr)
    );
    let export_stdout = String::from_utf8(export.stdout).unwrap();
    assert!(export_stdout.contains(&format!("Exported account {hex_a} to")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&bundle).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let sealed_content = fs::read_to_string(&bundle).unwrap();
    assert!(!sealed_content.contains("PRIVATE KEY"));

    // Exporting over an existing file refuses with EEXIST and leaves bundle untouched.
    let overwrite = Command::new(bin_path())
        .args(["account", "export", bundle.to_str().unwrap()])
        .env("AGENT_COMMS_DATA_DIR", &machine_a)
        .env(ACCOUNT_PASSPHRASE_ENV, pass)
        .output()
        .unwrap();
    assert!(!overwrite.status.success());
    assert!(
        String::from_utf8(overwrite.stderr)
            .unwrap()
            .contains("EEXIST")
    );
    assert_eq!(fs::read_to_string(&bundle).unwrap(), sealed_content);

    // Wrong passphrase on import fails cleanly.
    let wrong = Command::new(bin_path())
        .args(["account", "import", bundle.to_str().unwrap()])
        .env("AGENT_COMMS_DATA_DIR", &machine_b)
        .env(ACCOUNT_PASSPHRASE_ENV, "not the right passphrase")
        .output()
        .unwrap();
    assert!(!wrong.status.success());

    // Valid import replaces machine_b and sets aside previous account cleanly.
    let import = Command::new(bin_path())
        .args(["account", "import", bundle.to_str().unwrap()])
        .env("AGENT_COMMS_DATA_DIR", &machine_b)
        .env(ACCOUNT_PASSPHRASE_ENV, pass)
        .output()
        .unwrap();
    assert!(
        import.status.success(),
        "{}",
        String::from_utf8_lossy(&import.stderr)
    );
    let import_stdout = String::from_utf8(import.stdout).unwrap();
    let replaced_file = machine_b.join(format!("user-identity.replaced-{hex_b}.json"));
    assert!(replaced_file.exists());
    assert!(import_stdout.contains(&format!("This machine now holds account {hex_a}.")));
    assert!(import_stdout.contains(&replaced_file.to_string_lossy().into_owned()));
    assert!(import_stdout.contains("Restart running agent-comms bridges so they use it."));

    let loaded_b = load_or_create_user_identity(
        &host,
        Some(&agent_comms_core::user_identity::UserIdentityOptions {
            dir: Some(machine_b.to_string_lossy().into_owned()),
        }),
    )
    .unwrap();
    assert_eq!(hex_encode_lower(&loaded_b.device_id), hex_a);
}

#[test]
fn hidden_line_step_matches_js_rules() {
    assert_eq!(
        hidden_line_step("sec", '\u{0003}'),
        HiddenLineStep::Failed("Cancelled".to_owned())
    );
    assert_eq!(
        hidden_line_step("", '\u{0004}'),
        HiddenLineStep::Failed("Cancelled: no input before end of input".to_owned())
    );
    assert_eq!(
        hidden_line_step("ok", '\u{0004}'),
        HiddenLineStep::Done("ok".to_owned())
    );
    assert_eq!(
        hidden_line_step("secrex", '\x08'),
        HiddenLineStep::Typing("secre".to_owned())
    );
    assert_eq!(
        hidden_line_step("secrex", '\x7f'),
        HiddenLineStep::Typing("secre".to_owned())
    );
    assert!(matches!(
        hidden_line_step("sec", '\x1b'),
        HiddenLineStep::Failed(_)
    ));
}

#[test]
fn user_cli_missing_args_print_usage_to_stderr_without_touching_mesh() {
    for (args, expected) in [
        (vec!["send"], "Usage: agent-comms send <room> <message>"),
        (
            vec!["send", "only-room"],
            "Usage: agent-comms send <room> <message>",
        ),
        (
            vec!["send", "--name", "Alice", "only-room"],
            "Usage: agent-comms send <room> <message>",
        ),
        (vec!["dm"], "Usage: agent-comms dm <agent-id> <message>"),
        (
            vec!["dm", "only-agent"],
            "Usage: agent-comms dm <agent-id> <message>",
        ),
        (
            vec!["read"],
            "Usage: agent-comms read <room> [--since <iso>]",
        ),
    ] {
        let out = Command::new(bin_path()).args(&args).output().unwrap();
        assert!(!out.status.success(), "expected failure for {args:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "");
        assert_eq!(String::from_utf8(out.stderr).unwrap().trim(), expected);
    }
}

#[test]
fn pairing_rotate_and_usage_errors_via_subprocess() {
    let dir = TempDir::new("pairing-rotate");
    let secret_path = dir.path.join(PAIRING_SECRET_FILENAME);

    for args in [
        vec!["pairing"],
        vec!["pairing", "rotate", "extra"],
        vec!["pairing", "unknown"],
    ] {
        let bad = Command::new(bin_path())
            .args(&args)
            .env("AGENT_COMMS_DATA_DIR", &dir.path)
            .output()
            .unwrap();
        assert!(!bad.status.success(), "expected failure for {args:?}");
        assert_eq!(String::from_utf8(bad.stdout).unwrap(), "");
        assert_eq!(String::from_utf8(bad.stderr).unwrap().trim(), PAIRING_USAGE);
    }
    assert!(!secret_path.exists());

    let first = Command::new(bin_path())
        .args(["pairing", "rotate"])
        .env("AGENT_COMMS_DATA_DIR", &dir.path)
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        String::from_utf8(first.stdout).unwrap().trim(),
        "The pairing secret has been replaced. A running bridge ends the hosted dashboard's open connections within a second, and every browser paired with the hosted dashboard must pair again, from each running bridge's /pair page."
    );
    assert_eq!(String::from_utf8(first.stderr).unwrap(), "");
    let secret_1 = fs::read_to_string(&secret_path).unwrap();
    assert!(!secret_1.trim().is_empty());

    let second = Command::new(bin_path())
        .args(["pairing", "rotate"])
        .env("AGENT_COMMS_DATA_DIR", &dir.path)
        .output()
        .unwrap();
    assert!(second.status.success());
    let secret_2 = fs::read_to_string(&secret_path).unwrap();
    assert_ne!(secret_1, secret_2);
}

#[test]
fn codex_setup_follows_codex_home_and_remove_keeps_what_is_not_ours() {
    let root = TempDir::new("codex-home");
    let codex_home = root.path.join("codex");
    let stub_bin = root.path.join("bin");
    fs::create_dir_all(&codex_home).unwrap();
    fs::create_dir_all(&stub_bin).unwrap();
    make_executable(&stub_bin, "codex");
    let config = codex_home.join("config.toml");
    // An install from before `env_vars` was written, beside values a line scanner misreads.
    let others = concat!(
        "note = \"\"\"\n[not a table]\nagent-comms = in prose\n\"\"\"\n",
        "args = [\"x\\\"[\"]\n",
        "\n# about the next table\n",
        "[mcp_servers.\"agent-comms.beta\"]\nkey = 1\n",
        "[mcp_servers]\nagent-comms-dev = { command = \"x\" }\n",
    );
    fs::write(
        &config,
        format!("{others}\n[mcp_servers.agent-comms]\ncommand = \"npx\"\nargs = [\n  \"a\",\n]\n"),
    )
    .unwrap();
    let run = |command: &str| {
        let output = Command::new(bin_path())
            .arg(command)
            .current_dir(&root.path)
            .env("HOME", &root.path)
            .env("USERPROFILE", &root.path)
            .env("CODEX_HOME", &codex_home)
            .env("PATH", &stub_bin)
            .output()
            .unwrap();
        assert!(output.status.success(), "{command}: {output:?}");
        fs::read_to_string(&config).unwrap()
    };
    assert!(run("setup").contains("env_vars = [\"CODEX_HOME\"]"));
    assert_eq!(run("remove"), others);

    let inline = "mcp_servers = { other = { command = \"x\" } }\n";
    fs::write(&config, inline).unwrap();
    assert!(run("setup").contains("agent-comms = { command = \"npx\""));
    assert_eq!(run("remove"), inline);
}
