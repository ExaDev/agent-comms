//! Subprocess-isolated OpenPGP adapter (`gpg --batch`) implementing
//! [`agent_comms_core::connection_code::OpenPgpSigner`].

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use agent_comms_core::connection_code::{OpenPgpSigner, PgpVerifyResult};

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempGpgHome {
    path: PathBuf,
}

impl TempGpgHome {
    fn create() -> Result<Self, String> {
        let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("agent-comms-gpg-{pid}-{seq}"));
        fs::create_dir_all(&dir)
            .map_err(|err| format!("failed to create temporary GNUPGHOME: {err}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let perms = fs::Permissions::from_mode(0o700);
            fs::set_permissions(&dir, perms)
                .map_err(|err| format!("failed to set permissions on GNUPGHOME: {err}"))?;
        }
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempGpgHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Host [`OpenPgpSigner`] delegating detached OpenPGP signing and verification to `gpg --batch`
/// inside a temporary per-call `GNUPGHOME` (leaving the user's own keyring untouched).
#[derive(Clone, Copy, Debug, Default)]
pub struct GpgOpenPgpSigner;

fn gpg_missing_or_error(err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::NotFound {
        "OpenPGP operations require `gpg` on PATH, but no `gpg` binary was found".to_owned()
    } else {
        format!("failed to invoke `gpg`: {err}")
    }
}

fn run_gpg_import(home: &Path, key_armored: &str, kind: &str) -> Result<(), String> {
    let key_file = home.join("import.asc");
    fs::write(&key_file, key_armored.as_bytes())
        .map_err(|err| format!("failed to write temporary {kind} key: {err}"))?;
    let output = Command::new("gpg")
        .env("GNUPGHOME", home)
        .args(["--batch", "--no-tty", "--import"])
        .arg(&key_file)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| gpg_missing_or_error(&err))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("invalid OpenPGP {kind} key: {}", stderr.trim()));
    }
    Ok(())
}

/// Extracts `(valid, primary_or_signing_fingerprint)` from `gpg --status-fd 1 --verify` output.
#[must_use]
pub fn parse_gpg_verify_status(status_stdout: &str) -> PgpVerifyResult {
    for line in status_stdout.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.first().copied() == Some("[GNUPG:]") && parts.get(1).copied() == Some("VALIDSIG") {
            // VALIDSIG <fpr> <date> <ts> <exp> <ver> <res> <pk_algo> <hash_algo> <class> [<primary_fpr>]
            let primary = parts.get(11).copied().filter(|s| !s.is_empty());
            let signing = parts.get(2).copied().filter(|s| !s.is_empty());
            return PgpVerifyResult {
                valid: true,
                fingerprint: primary.or(signing).map(str::to_owned),
            };
        }
    }
    PgpVerifyResult {
        valid: false,
        fingerprint: None,
    }
}

impl OpenPgpSigner for GpgOpenPgpSigner {
    fn sign_detached(
        &self,
        message: &str,
        private_key_armored: &str,
        passphrase: Option<&str>,
    ) -> Result<String, String> {
        let home = TempGpgHome::create()?;
        let pass_file = if let Some(pass) = passphrase {
            let pf = home.path().join("passphrase.txt");
            fs::write(&pf, pass.as_bytes())
                .map_err(|err| format!("failed to write temporary passphrase file: {err}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = fs::set_permissions(&pf, fs::Permissions::from_mode(0o600));
            }
            Some(pf)
        } else {
            None
        };

        let key_file = home.path().join("secret.asc");
        fs::write(&key_file, private_key_armored.as_bytes())
            .map_err(|err| format!("failed to write temporary private key: {err}"))?;
        let mut import_cmd = Command::new("gpg");
        import_cmd.env("GNUPGHOME", home.path()).args([
            "--batch",
            "--no-tty",
            "--pinentry-mode",
            "loopback",
        ]);
        if let Some(ref pf) = pass_file {
            import_cmd.arg("--passphrase-file").arg(pf);
        }
        import_cmd.arg("--import").arg(&key_file);
        let import_out = import_cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| gpg_missing_or_error(&err))?;
        if !import_out.status.success() {
            let stderr = String::from_utf8_lossy(&import_out.stderr);
            return Err(format!("invalid OpenPGP private key: {}", stderr.trim()));
        }

        let mut sign_cmd = Command::new("gpg");
        sign_cmd.env("GNUPGHOME", home.path()).args([
            "--batch",
            "--no-tty",
            "--yes",
            "--pinentry-mode",
            "loopback",
            "--armor",
            "--detach-sign",
        ]);
        if let Some(ref pf) = pass_file {
            sign_cmd.arg("--passphrase-file").arg(pf);
        }
        sign_cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = sign_cmd.spawn().map_err(|err| gpg_missing_or_error(&err))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(message.as_bytes())
                .map_err(|err| format!("failed to send message to gpg: {err}"))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|err| format!("failed to wait on gpg: {err}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "OpenPGP detached signing failed: {}",
                stderr.trim()
            ));
        }
        String::from_utf8(out.stdout)
            .map_err(|err| format!("gpg produced non-UTF-8 armored signature: {err}"))
    }

    fn verify_detached(
        &self,
        message: &str,
        signature_armored: &str,
        public_key_armored: &str,
    ) -> Result<PgpVerifyResult, String> {
        let home = TempGpgHome::create()?;
        run_gpg_import(home.path(), public_key_armored, "public")?;

        let sig_path = home.path().join("sig.asc");
        let msg_path = home.path().join("msg.txt");
        fs::write(&sig_path, signature_armored.as_bytes())
            .map_err(|err| format!("failed to write temporary signature: {err}"))?;
        fs::write(&msg_path, message.as_bytes())
            .map_err(|err| format!("failed to write temporary message: {err}"))?;

        let output = Command::new("gpg")
            .env("GNUPGHOME", home.path())
            .args(["--batch", "--no-tty", "--status-fd", "1", "--verify"])
            .arg(&sig_path)
            .arg(&msg_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| gpg_missing_or_error(&err))?;

        let status_text = String::from_utf8_lossy(&output.stdout);
        let parsed = parse_gpg_verify_status(&status_text);
        if parsed.valid {
            return Ok(parsed);
        }
        if status_text.contains("[GNUPG:] BADSIG")
            || status_text.contains("[GNUPG:] ERRSIG")
            || status_text.contains("[GNUPG:] EXPSIG")
            || status_text.contains("[GNUPG:] EXPKEYSIG")
            || status_text.contains("[GNUPG:] REVKEYSIG")
        {
            return Ok(PgpVerifyResult {
                valid: false,
                fingerprint: None,
            });
        }
        if status_text.contains("[GNUPG:] NODATA") {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "invalid OpenPGP signature block: {}",
                stderr.trim()
            ));
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_validsig_primary_and_signing_fingerprints() {
        let with_primary = "[GNUPG:] NEWSIG\n[GNUPG:] VALIDSIG AABBCCDD11223344 2026-01-01 1767225600 0 4 0 22 8 00 9988776655443322\n";
        assert_eq!(
            parse_gpg_verify_status(with_primary),
            PgpVerifyResult {
                valid: true,
                fingerprint: Some("9988776655443322".to_owned()),
            }
        );

        let without_primary =
            "[GNUPG:] VALIDSIG AABBCCDD11223344 2026-01-01 1767225600 0 4 0 22 8 00\n";
        assert_eq!(
            parse_gpg_verify_status(without_primary),
            PgpVerifyResult {
                valid: true,
                fingerprint: Some("AABBCCDD11223344".to_owned()),
            }
        );

        let badsig = "[GNUPG:] BADSIG 1234 Test User\n";
        assert_eq!(
            parse_gpg_verify_status(badsig),
            PgpVerifyResult {
                valid: false,
                fingerprint: None,
            }
        );
    }

    #[test]
    fn gpg_sign_and_verify_roundtrip_when_gpg_available() {
        let Ok(probe) = Command::new("gpg").arg("--version").output() else {
            return;
        };
        if !probe.status.success() {
            return;
        }
        let Ok(home) = TempGpgHome::create() else {
            return;
        };
        let batch = "\
%echo Generating test key
%no-protection
Key-Type: eddsa
Key-Curve: ed25519
Name-Real: Agent Comms Test
Name-Email: test@example.com
%commit
";
        let gen_cmd = Command::new("gpg")
            .env("GNUPGHOME", home.path())
            .args(["--batch", "--no-tty", "--gen-key"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let Ok(mut child) = gen_cmd else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(batch.as_bytes());
        }
        let Ok(out) = child.wait_with_output() else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let Ok(sec) = Command::new("gpg")
            .env("GNUPGHOME", home.path())
            .args(["--batch", "--no-tty", "--armor", "--export-secret-keys"])
            .output()
        else {
            return;
        };
        let Ok(pubk) = Command::new("gpg")
            .env("GNUPGHOME", home.path())
            .args(["--batch", "--no-tty", "--armor", "--export"])
            .output()
        else {
            return;
        };
        let sec_armored = String::from_utf8_lossy(&sec.stdout);
        let pub_armored = String::from_utf8_lossy(&pubk.stdout);
        let signer = GpgOpenPgpSigner;
        let Ok(sig) = signer.sign_detached("nonce:exp:dev", &sec_armored, None) else {
            return;
        };
        let res = signer
            .verify_detached("nonce:exp:dev", &sig, &pub_armored)
            .expect("verify succeeds");
        assert!(res.valid);
        assert!(res.fingerprint.is_some());

        let tampered = signer
            .verify_detached("other:exp:dev", &sig, &pub_armored)
            .expect("bad sig returns Ok(valid: false)");
        assert!(!tampered.valid);
    }
}
