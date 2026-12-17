//! Native CLI handler for `agent-comms gateway redeem`.
//!
//! Reads a JSON [`ConnectionCode`] without terminal echo, optionally fetches the issuer's
//! armored PGP key from `keys.openpgp.org` when pinned by `--fingerprint`, requires explicit
//! terminal confirmation (`yes`), redeems the single-use nonce in [`ConnectionCodeLedger`], and
//! records the device in [`GatewayTrust`].

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::fs;
use std::io::{self, BufRead as _, IsTerminal as _, Write as _};

use agent_comms_core::connection_code::{
    ConnectionCodeLedger, OpenPgpSigner, RedeemConnectionCodeOptions, parse_connection_code_str,
};
use agent_comms_core::gateway_trust::{
    FileGatewayTrustBackend, GatewayTrust, GatewayTrustLocation,
};
use agent_comms_core::host::Host;
use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_core::pgp_keyserver::KEYSERVER_BASE_URL;

use crate::account::read_hidden_line_tty;
use crate::https_client::{HttpsClient, fetch_pgp_public_key_by_fingerprint};
use crate::pgp_cli::GpgOpenPgpSigner;
use crate::std_host::StdHost;

/// Usage banner for `agent-comms gateway`.
pub const GATEWAY_USAGE: &str = "\
Usage: agent-comms gateway redeem [--public-key <file>] [--fingerprint <hex>]

Redeem a single-use connection code and trust the issuing device.

Options:
  --public-key <file>   Armored OpenPGP public key file to verify a signed code against
  --fingerprint <hex>   Trusted OpenPGP key fingerprint (fetches key from keys.openpgp.org unless --public-key is given)
  -h, --help            Show this help text";

/// Parsed options for `agent-comms gateway redeem`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GatewayRedeemArgs {
    pub public_key_file: Option<String>,
    pub fingerprint: Option<String>,
}

/// Host I/O abstraction for testing `agent-comms gateway redeem` deterministically.
pub trait GatewayCliIo {
    fn is_tty(&self) -> bool;
    fn write_stdout(&mut self, line: &str);
    fn write_stderr(&mut self, line: &str);
    fn read_hidden_line(&mut self, prompt: &str) -> Result<String, String>;
    fn read_confirm_line(&mut self, prompt: &str) -> Result<String, String>;
    fn read_text_file(&self, path: &str) -> Result<String, String>;
    fn fetch_public_key_by_fingerprint(&self, fingerprint: &str) -> Result<String, String>;
    fn host(&self) -> &dyn Host;
    fn signer(&self) -> &dyn OpenPgpSigner;
    fn trust_location(&self) -> GatewayTrustLocation {
        GatewayTrustLocation {
            dir: None,
            data_dir: None,
        }
    }
}

/// Real OS/network [`GatewayCliIo`] implementation for CLI execution.
#[derive(Debug, Default)]
pub struct RealGatewayCliIo {
    host: StdHost,
    signer: GpgOpenPgpSigner,
}

impl RealGatewayCliIo {
    #[must_use]
    pub fn new() -> Self {
        Self {
            host: StdHost::new(),
            signer: GpgOpenPgpSigner,
        }
    }
}

impl GatewayCliIo for RealGatewayCliIo {
    fn is_tty(&self) -> bool {
        io::stdin().is_terminal() && io::stderr().is_terminal()
    }

    fn write_stdout(&mut self, line: &str) {
        let _ = writeln!(io::stdout(), "{line}");
    }

    fn write_stderr(&mut self, line: &str) {
        let _ = writeln!(io::stderr(), "{line}");
    }

    fn read_hidden_line(&mut self, prompt: &str) -> Result<String, String> {
        read_hidden_line_tty(prompt)
    }

    fn read_confirm_line(&mut self, prompt: &str) -> Result<String, String> {
        {
            let mut stderr = io::stderr().lock();
            stderr
                .write_all(prompt.as_bytes())
                .map_err(|err| format!("failed to write confirmation prompt: {err}"))?;
            stderr
                .flush()
                .map_err(|err| format!("failed to flush confirmation prompt: {err}"))?;
        }
        let mut line = String::new();
        io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|err| format!("failed to read confirmation response: {err}"))?;
        Ok(line.trim().to_owned())
    }

    fn read_text_file(&self, path: &str) -> Result<String, String> {
        fs::read_to_string(path).map_err(|err| format!("failed to read \"{path}\": {err}"))
    }

    fn fetch_public_key_by_fingerprint(&self, fingerprint: &str) -> Result<String, String> {
        let client =
            HttpsClient::new().map_err(|err| format!("TLS initialisation failed: {err}"))?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("failed to start async runtime: {err}"))?;
        rt.block_on(fetch_pgp_public_key_by_fingerprint(&client, fingerprint))
    }

    fn host(&self) -> &dyn Host {
        &self.host
    }

    fn signer(&self) -> &dyn OpenPgpSigner {
        &self.signer
    }
}

/// Parses arguments following `agent-comms gateway`.
///
/// Returns `Ok(None)` when `-h`/`--help` is requested.
///
/// # Errors
///
/// Returns an error string when the subcommand or flags are invalid.
pub fn parse_gateway_subcommand(args: &[String]) -> Result<Option<GatewayRedeemArgs>, String> {
    let Some(first) = args.first() else {
        return Err("Missing gateway subcommand. Expected: redeem".to_owned());
    };
    if first == "-h" || first == "--help" {
        return Ok(None);
    }
    if first != "redeem" {
        return Err(format!(
            "Unknown gateway subcommand \"{first}\". Expected: redeem"
        ));
    }

    let mut parsed = GatewayRedeemArgs::default();
    let mut i = 1usize;
    while i < args.len() {
        let flag = args[i].as_str();
        if flag == "-h" || flag == "--help" {
            return Ok(None);
        }
        if let Some(val) = flag.strip_prefix("--public-key=") {
            if val.trim().is_empty() {
                return Err("Option \"--public-key\" requires a file path".to_owned());
            }
            parsed.public_key_file = Some(val.to_owned());
            i += 1;
            continue;
        }
        if flag == "--public-key" {
            let Some(val) = args.get(i + 1) else {
                return Err("Option \"--public-key\" requires a file path".to_owned());
            };
            if val.trim().is_empty() {
                return Err("Option \"--public-key\" requires a file path".to_owned());
            }
            parsed.public_key_file = Some(val.clone());
            i += 2;
            continue;
        }
        if let Some(val) = flag.strip_prefix("--fingerprint=") {
            if val.trim().is_empty() {
                return Err("Option \"--fingerprint\" requires a hex fingerprint".to_owned());
            }
            parsed.fingerprint = Some(val.to_owned());
            i += 1;
            continue;
        }
        if flag == "--fingerprint" {
            let Some(val) = args.get(i + 1) else {
                return Err("Option \"--fingerprint\" requires a hex fingerprint".to_owned());
            };
            if val.trim().is_empty() {
                return Err("Option \"--fingerprint\" requires a hex fingerprint".to_owned());
            }
            parsed.fingerprint = Some(val.clone());
            i += 2;
            continue;
        }
        return Err(format!("Unknown option for gateway redeem: {flag}"));
    }

    Ok(Some(parsed))
}

fn gateway_slot() -> IdentitySlot {
    IdentitySlot::new("gateway-cli", "redeem")
}

/// Executes `agent-comms gateway redeem` using an injected [`GatewayCliIo`].
///
/// # Errors
///
/// Returns a human-readable error if TTY preconditions, input parsing, PGP verification, ledger
/// redemption, or trust persistence fail.
pub fn redeem_connection_code_with_io(
    opts: &GatewayRedeemArgs,
    io: &mut dyn GatewayCliIo,
) -> Result<String, String> {
    if !io.is_tty() {
        return Err(
            "agent-comms gateway redeem requires an interactive terminal (hidden prompt + yes confirmation)".to_owned(),
        );
    }

    let public_key_armored = match (opts.public_key_file.as_deref(), opts.fingerprint.as_deref()) {
        (Some(path), _) => Some(io.read_text_file(path)?),
        (None, Some(fp)) => {
            io.write_stderr(&format!(
                "Fetching PGP public key for fingerprint {fp} from {KEYSERVER_BASE_URL}..."
            ));
            Some(io.fetch_public_key_by_fingerprint(fp)?)
        }
        (None, None) => None,
    };

    let raw = io.read_hidden_line("Paste connection code: ")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("No connection code provided".to_owned());
    }
    let Some(candidate) = parse_connection_code_str(trimmed) else {
        return Err("Invalid connection code JSON payload".to_owned());
    };

    io.write_stderr(&format!("Device ID: {}", candidate.device_id));
    io.write_stderr(&format!("Expires at: {}", candidate.expires_at));
    if candidate.signature.is_some() {
        io.write_stderr("Signature: present (PGP detached signature)");
    } else {
        io.write_stderr(
            "Signature: NONE (unsigned bearer code — trusting this device relies solely on who handed you the code)",
        );
    }

    let confirm = io.read_confirm_line("Type \"yes\" to redeem and trust this device: ")?;
    if confirm.trim() != "yes" {
        return Err("Aborted; device was not trusted".to_owned());
    }

    let host = io.host();
    let signer = io.signer();
    let mut ledger = ConnectionCodeLedger::new(host, Some(gateway_slot()))?;
    let result = ledger
        .redeem(
            host,
            Some(signer),
            &candidate,
            &RedeemConnectionCodeOptions {
                public_key_armored: public_key_armored.as_deref(),
                expected_fingerprint: opts.fingerprint.as_deref(),
                now_ms: None,
            },
        )
        .map_err(|err| err.to_string())?;

    let loc = io.trust_location();
    let backend = FileGatewayTrustBackend::new(host, &loc);
    let mut trust = GatewayTrust::with_host(host, Some(&loc))?;
    trust.add(host.now_ms(), Some(&backend), &result.device_id)?;

    let summary = match result.fingerprint {
        Some(ref fp) => format!(
            "Trusted device {} (verified PGP fingerprint {fp})",
            result.device_id
        ),
        None => format!("Trusted device {} (unsigned code)", result.device_id),
    };
    io.write_stdout(&summary);
    Ok(result.device_id)
}

/// Runs `agent-comms gateway ...` against [`GatewayCliIo`], returning a process exit code.
pub fn run_gateway_command(args: &[String], io: &mut dyn GatewayCliIo) -> i32 {
    match parse_gateway_subcommand(args) {
        Ok(None) => {
            io.write_stdout(GATEWAY_USAGE);
            0
        }
        Ok(Some(opts)) => match redeem_connection_code_with_io(&opts, io) {
            Ok(_) => 0,
            Err(err) => {
                io.write_stderr(&err);
                1
            }
        },
        Err(err) => {
            io.write_stderr(&err);
            io.write_stderr(GATEWAY_USAGE);
            2
        }
    }
}

/// Native entrypoint for `agent-comms gateway <args>`.
#[must_use]
pub fn run_gateway_cli(args: &[String]) -> i32 {
    let mut io = RealGatewayCliIo::new();
    run_gateway_command(args, &mut io)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    use agent_comms_core::connection_code::GenerateConnectionCodeOptions;
    use agent_comms_core::host::MemoryHost;

    struct FakeSigner;

    impl OpenPgpSigner for FakeSigner {
        fn sign_detached(
            &self,
            message: &str,
            private_key_armored: &str,
            _passphrase: Option<&str>,
        ) -> Result<String, String> {
            Ok(format!("SIG:{private_key_armored}:{message}"))
        }

        fn verify_detached(
            &self,
            message: &str,
            signature_armored: &str,
            public_key_armored: &str,
        ) -> Result<agent_comms_core::connection_code::PgpVerifyResult, String> {
            let expected = format!("SIG:{public_key_armored}:{message}");
            if signature_armored == expected {
                Ok(agent_comms_core::connection_code::PgpVerifyResult {
                    valid: true,
                    fingerprint: Some(format!("FP:{public_key_armored}")),
                })
            } else {
                Ok(agent_comms_core::connection_code::PgpVerifyResult {
                    valid: false,
                    fingerprint: None,
                })
            }
        }
    }

    struct FakeIo {
        tty: bool,
        hidden_input: String,
        confirm_input: String,
        files: HashMap<String, String>,
        keyserver: HashMap<String, String>,
        fetched_fps: RefCell<Vec<String>>,
        stdout: Vec<String>,
        stderr: Vec<String>,
        host: MemoryHost,
        signer: FakeSigner,
        trust_dir: String,
    }

    impl FakeIo {
        fn new(now_ms: u64) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let host = MemoryHost::default();
            host.set_now_ms(now_ms);
            Self {
                tty: true,
                hidden_input: String::new(),
                confirm_input: "yes".to_owned(),
                files: HashMap::new(),
                keyserver: HashMap::new(),
                fetched_fps: RefCell::new(Vec::new()),
                stdout: Vec::new(),
                stderr: Vec::new(),
                host,
                signer: FakeSigner,
                trust_dir: format!("/trust-{n}"),
            }
        }
    }

    impl GatewayCliIo for FakeIo {
        fn is_tty(&self) -> bool {
            self.tty
        }

        fn write_stdout(&mut self, line: &str) {
            self.stdout.push(line.to_owned());
        }

        fn write_stderr(&mut self, line: &str) {
            self.stderr.push(line.to_owned());
        }

        fn read_hidden_line(&mut self, _prompt: &str) -> Result<String, String> {
            Ok(self.hidden_input.clone())
        }

        fn read_confirm_line(&mut self, _prompt: &str) -> Result<String, String> {
            Ok(self.confirm_input.clone())
        }

        fn read_text_file(&self, path: &str) -> Result<String, String> {
            self.files
                .get(path)
                .cloned()
                .ok_or_else(|| format!("missing test file: {path}"))
        }

        fn fetch_public_key_by_fingerprint(&self, fingerprint: &str) -> Result<String, String> {
            self.fetched_fps.borrow_mut().push(fingerprint.to_owned());
            self.keyserver
                .get(fingerprint)
                .cloned()
                .ok_or_else(|| format!("keyserver 404 for {fingerprint}"))
        }

        fn host(&self) -> &dyn Host {
            &self.host
        }

        fn signer(&self) -> &dyn OpenPgpSigner {
            &self.signer
        }

        fn trust_location(&self) -> GatewayTrustLocation {
            GatewayTrustLocation {
                dir: Some(self.trust_dir.clone()),
                data_dir: None,
            }
        }
    }

    #[test]
    fn parses_redeem_help_and_rejects_bad_flags() {
        assert_eq!(
            parse_gateway_subcommand(&["--help".to_owned()]).unwrap(),
            None
        );
        assert_eq!(
            parse_gateway_subcommand(&[
                "redeem".to_owned(),
                "--public-key".to_owned(),
                "/tmp/k.asc".to_owned(),
                "--fingerprint=AABB".to_owned(),
            ])
            .unwrap(),
            Some(GatewayRedeemArgs {
                public_key_file: Some("/tmp/k.asc".to_owned()),
                fingerprint: Some("AABB".to_owned()),
            })
        );
        assert!(parse_gateway_subcommand(&[]).is_err());
        assert!(parse_gateway_subcommand(&["bogus".to_owned()]).is_err());
        assert!(parse_gateway_subcommand(&["redeem".to_owned(), "--nope".to_owned()]).is_err());
    }

    #[test]
    fn redeems_signed_code_via_keyserver_and_refuses_abort_or_non_tty() {
        let now = 1_770_000_000_000u64;
        let mut io = FakeIo::new(now);
        let mut issuer = ConnectionCodeLedger::new(&io.host, None).unwrap();
        let code = issuer
            .generate(
                &io.host,
                Some(&FakeSigner),
                "peer-abc",
                &GenerateConnectionCodeOptions {
                    ttl_ms: Some(60_000),
                    private_key_armored: Some("k1"),
                    now_ms: Some(now as i64),
                    ..Default::default()
                },
            )
            .unwrap();
        io.hidden_input = serde_json::to_string(&code).unwrap();
        io.keyserver.insert("FP:k1".to_owned(), "k1".to_owned());

        // Non-TTY fails immediately before reading or mutating trust.
        io.tty = false;
        assert_eq!(
            run_gateway_command(
                &[
                    "redeem".to_owned(),
                    "--fingerprint".to_owned(),
                    "FP:k1".to_owned(),
                ],
                &mut io,
            ),
            1
        );

        // Declined confirmation leaves trust empty and ledger unconsumed.
        io.tty = true;
        io.confirm_input = "no".to_owned();
        assert_eq!(
            run_gateway_command(
                &[
                    "redeem".to_owned(),
                    "--fingerprint".to_owned(),
                    "FP:k1".to_owned(),
                ],
                &mut io,
            ),
            1
        );
        let mut trust_before =
            GatewayTrust::with_host(&io.host, Some(&io.trust_location())).unwrap();
        assert!(
            !trust_before
                .is_trusted(io.host.now_ms(), None, "peer-abc")
                .unwrap()
        );

        // Confirmed redemption fetches from keyserver, verifies signature, and trusts device.
        io.confirm_input = "yes".to_owned();
        assert_eq!(
            run_gateway_command(
                &[
                    "redeem".to_owned(),
                    "--fingerprint".to_owned(),
                    "FP:k1".to_owned(),
                ],
                &mut io,
            ),
            0
        );
        let mut trust_after =
            GatewayTrust::with_host(&io.host, Some(&io.trust_location())).unwrap();
        assert!(
            trust_after
                .is_trusted(io.host.now_ms(), None, "peer-abc")
                .unwrap()
        );
    }
}
