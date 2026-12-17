//! Native CLI handlers for `agent-comms account invite` and `agent-comms account join` (`#344`).
//!
//! Spawns a transient hidden `"account"` mesh store so the inviting peer serves one-time
//! `account.join` requests until redeemed or expired and the joining peer trusts, fetches, seals,
//! imports, and shuts down cleanly without leaving behind stale identity locks.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::fs;
use std::io::Write;

use agent_comms_core::account_join::validate_join_label;
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::connection_code::{format_connection_code_line, parse_connection_code_str};
use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_types::{ConnectionCode, Visibility};

use crate::account::read_hidden_line_tty;
use crate::args::ACCOUNT_USAGE;
use crate::bridge_mesh::{
    BridgeMesh, BridgeMeshOptions, create_bridge_mesh, format_mesh_error_line,
};
use crate::https_client::{HttpsClient, fetch_pgp_public_key_by_fingerprint};
use crate::mesh::{AccountInviteOutcome, AccountJoinOptions, NativeMeshCallbacks};
use crate::std_host::StdHost;

const ACCOUNT_CLI_HARNESS: &str = "account";
const MS_PER_MINUTE: u64 = 60_000;
const NOT_AN_INVITE: &str =
    "That is not an account invite: paste the whole line `agent-comms account invite` printed";

/// Parsed options for `agent-comms account invite`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountInviteCliArgs {
    pub ttl_minutes: Option<u64>,
    pub sign_key_file: Option<String>,
}

/// Parsed options for `agent-comms account join`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountJoinCliArgs {
    pub public_key_file: Option<String>,
    pub fingerprint: Option<String>,
    pub label: Option<String>,
}

fn parse_flag_pairs<'a>(
    args: &'a [String],
    allowed: &[&str],
) -> Result<Vec<(&'a str, &'a str)>, String> {
    if !args.len().is_multiple_of(2) {
        return Err(ACCOUNT_USAGE.to_owned());
    }
    let mut pairs = Vec::with_capacity(args.len() / 2);
    let mut seen: Vec<&str> = Vec::new();
    for chunk in args.as_chunks::<2>().0 {
        let flag = chunk[0].as_str();
        let value = chunk[1].as_str();
        let Some(name) = flag.strip_prefix("--") else {
            return Err(ACCOUNT_USAGE.to_owned());
        };
        if !allowed.contains(&name) || seen.contains(&name) {
            return Err(ACCOUNT_USAGE.to_owned());
        }
        seen.push(name);
        pairs.push((name, value));
    }
    Ok(pairs)
}

/// Parses arguments following `agent-comms account invite`.
///
/// # Errors
///
/// Returns [`ACCOUNT_USAGE`] or an explicit `--ttl-minutes` error when arguments are malformed.
pub fn parse_account_invite_args(args: &[String]) -> Result<AccountInviteCliArgs, String> {
    let mut out = AccountInviteCliArgs::default();
    for (name, val) in parse_flag_pairs(args, &["ttl-minutes", "sign-key"])? {
        match name {
            "ttl-minutes" => {
                let parsed = val.parse::<u64>().ok().filter(|&n| n > 0).ok_or_else(|| {
                    format!("--ttl-minutes must be a whole number of minutes above zero, not {val}")
                })?;
                out.ttl_minutes = Some(parsed);
            }
            "sign-key" => {
                out.sign_key_file = Some(val.to_owned());
            }
            _ => return Err(ACCOUNT_USAGE.to_owned()),
        }
    }
    Ok(out)
}

/// Parses arguments following `agent-comms account join`.
///
/// # Errors
///
/// Returns [`ACCOUNT_USAGE`] or validation failures when options or `--label` are invalid.
pub fn parse_account_join_args(args: &[String]) -> Result<AccountJoinCliArgs, String> {
    let mut out = AccountJoinCliArgs::default();
    for (name, val) in parse_flag_pairs(args, &["public-key", "fingerprint", "label"])? {
        match name {
            "public-key" => out.public_key_file = Some(val.to_owned()),
            "fingerprint" => out.fingerprint = Some(val.to_owned()),
            "label" => out.label = Some(val.to_owned()),
            _ => return Err(ACCOUNT_USAGE.to_owned()),
        }
    }
    if let Some(ref label) = out.label {
        validate_join_label(Some(label)).map_err(|e| e.message)?;
    }
    Ok(out)
}

/// Parses a single JSON-encoded `ConnectionCode` line printed by `agent-comms account invite`.
///
/// # Errors
///
/// Returns [`NOT_AN_INVITE`] if parsing or schema validation fails.
pub fn parse_invite_line(raw: &str) -> Result<ConnectionCode, String> {
    parse_connection_code_str(raw.trim()).ok_or_else(|| NOT_AN_INVITE.to_owned())
}

struct HiddenAccountStore {
    mesh: BridgeMesh,
    agent_id: String,
}

impl HiddenAccountStore {
    async fn open() -> Result<Self, String> {
        let host = StdHost::new();
        let cwd = std::env::current_dir()
            .map_err(|err| format!("failed to resolve current directory: {err}"))?
            .to_string_lossy()
            .into_owned();
        let slot = IdentitySlot::from_env(&host, ACCOUNT_CLI_HARNESS, &cwd);
        let opts = BridgeMeshOptions {
            callbacks: NativeMeshCallbacks {
                on_error: Some(std::sync::Arc::new(|msg| {
                    let line = format_mesh_error_line(msg);
                    let _ = std::io::stderr().write_all(line.as_bytes());
                })),
                ..NativeMeshCallbacks::default()
            },
            ..BridgeMeshOptions::default()
        };
        let mesh = create_bridge_mesh(&slot, opts)?;
        if let Err(err) = mesh.node.init().await {
            mesh.shutdown().await;
            return Err(err);
        }
        let agent = match mesh
            .node
            .register_agent(&RegisterAgentInput {
                name: ACCOUNT_CLI_HARNESS.to_owned(),
                harness: ACCOUNT_CLI_HARNESS.to_owned(),
                cwd,
                pid: f64::from(std::process::id()),
                visibility: Visibility::Hidden,
                tags: Vec::new(),
            })
            .await
        {
            Ok(agent) => agent,
            Err(err) => {
                mesh.shutdown().await;
                return Err(err.message);
            }
        };
        Ok(Self {
            mesh,
            agent_id: agent.id,
        })
    }

    async fn close(self) {
        self.mesh.node.set_agent_offline(&self.agent_id).await;
        self.mesh.shutdown().await;
    }
}

/// Runs `agent-comms account invite ...` asynchronously, printing the one-time invite and waiting
/// until it is redeemed, expires, or receives an interrupt signal.
///
/// # Errors
///
/// Returns an error string on invalid flags, unreadable key file, terminal prompt failure, or mesh error.
pub async fn run_account_invite(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let parsed = parse_account_invite_args(args)?;
    let ttl_ms = parsed
        .ttl_minutes
        .map(|mins| mins.saturating_mul(MS_PER_MINUTE));

    let (private_key_armored, passphrase) = match parsed.sign_key_file {
        Some(ref path) => {
            let key = fs::read_to_string(path)
                .map_err(|err| format!("failed to read PGP private key \"{path}\": {err}"))?;
            let pass = read_hidden_line_tty("PGP key passphrase (press Enter if it has none): ")?;
            let pass_opt = if pass.is_empty() { None } else { Some(pass) };
            (Some(key), pass_opt)
        }
        None => (None, None),
    };

    let store = HiddenAccountStore::open().await?;
    let outcome = async {
        let handle = store
            .mesh
            .node
            .invite_to_account(ttl_ms, private_key_armored.as_deref(), passphrase.as_deref())
            .await
            .map_err(|e| e.message)?;

        let _ = writeln!(
            stdout,
            "Account invite, valid until {} and for one use. Whoever redeems it takes a full copy of this account, so give it only to your own new machine, out of band, and run `agent-comms account join` there. Keep this command running until then.",
            handle.code.expires_at
        );
        let _ = writeln!(stdout, "{}", format_connection_code_line(&handle.code));
        let _ = stdout.flush();

        tokio::select! {
            res = handle.settled => {
                match res {
                    Ok(AccountInviteOutcome::Redeemed) => {
                        let _ = writeln!(
                            stdout,
                            "The invite was redeemed: the new machine now holds this account."
                        );
                    }
                    Ok(AccountInviteOutcome::Expired) | Err(_) => {
                        let _ = writeln!(stdout, "The invite expired unused.");
                    }
                }
                Ok(())
            }
            sig = tokio::signal::ctrl_c() => {
                sig.map_err(|err| format!("signal listener error: {err}"))?;
                Ok(())
            }
        }
    }
    .await;

    store.close().await;
    outcome
}

/// Runs `agent-comms account join ...` asynchronously, reading the invite without terminal echo,
/// fetching any pinned key from `keys.openpgp.org` when needed, joining the issuing device, and
/// importing the account key onto this machine.
///
/// # Errors
///
/// Returns an error string on invalid flags/label, unreadable key file, terminal prompt failure,
/// invalid invite, keyserver failure, PGP verification refusal, or mesh join error.
pub async fn run_account_join(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let parsed = parse_account_join_args(args)?;
    let raw_invite = read_hidden_line_tty("Account invite: ")?;
    let invite = parse_invite_line(&raw_invite)?;

    let public_key_armored = match (
        parsed.public_key_file.as_deref(),
        parsed.fingerprint.as_deref(),
    ) {
        (Some(path), _) => Some(
            fs::read_to_string(path)
                .map_err(|err| format!("failed to read PGP public key \"{path}\": {err}"))?,
        ),
        (None, Some(fp)) if invite.signature.is_some() => {
            let client =
                HttpsClient::new().map_err(|err| format!("TLS initialisation failed: {err}"))?;
            let fetched = fetch_pgp_public_key_by_fingerprint(&client, fp).await?;
            Some(fetched)
        }
        (None, _) => None,
    };

    let store = HiddenAccountStore::open().await?;
    let result = store
        .mesh
        .node
        .join_account(
            &invite,
            &AccountJoinOptions {
                public_key_armored,
                expected_fingerprint: parsed.fingerprint,
                label: parsed.label,
            },
        )
        .await;
    store.close().await;

    let res = result.map_err(|e| e.message)?;
    let _ = writeln!(stdout, "This machine now holds account {}.", res.principal);
    if let Some(ref replaced) = res.replaced_file {
        let _ = writeln!(
            stdout,
            "The account it held before was moved to {replaced}; it is still the only key that can revoke what that account issued."
        );
    }
    let _ = writeln!(
        stdout,
        "Restart running agent-comms bridges so they use it."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vecs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_invite_and_join_flags_and_validates_ttl_and_label() {
        assert_eq!(
            parse_account_invite_args(&vecs(&["--ttl-minutes", "5", "--sign-key", "/k.asc"]))
                .expect("valid invite args"),
            AccountInviteCliArgs {
                ttl_minutes: Some(5),
                sign_key_file: Some("/k.asc".to_owned()),
            }
        );
        assert!(parse_account_invite_args(&vecs(&["--ttl-minutes", "0"])).is_err());
        assert!(parse_account_invite_args(&vecs(&["--ttl-minutes", "abc"])).is_err());
        assert!(parse_account_invite_args(&vecs(&["--unknown", "1"])).is_err());

        assert_eq!(
            parse_account_join_args(&vecs(&[
                "--public-key",
                "/pub.asc",
                "--fingerprint",
                "AABB",
                "--label",
                "workstation"
            ]))
            .expect("valid join args"),
            AccountJoinCliArgs {
                public_key_file: Some("/pub.asc".to_owned()),
                fingerprint: Some("AABB".to_owned()),
                label: Some("workstation".to_owned()),
            }
        );
        assert!(parse_account_join_args(&vecs(&["--label", "  \t  "])).is_err());
        assert!(parse_account_join_args(&vecs(&["--label"])).is_err());
        assert!(parse_invite_line("not json").is_err());
        assert!(
            parse_invite_line(
                r#"{"code":"n1","expiresAt":"2030-01-01T00:00:00.000Z","deviceId":"aa"}"#
            )
            .is_ok()
        );
    }
}
