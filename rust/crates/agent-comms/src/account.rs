//! `agent-comms account export <file>` and `agent-comms account import <file>`, plus hidden TTY passphrase input.

use std::io::{self, IsTerminal as _, Write};

use agent_comms_core::account_bundle::{open_account_bundle, seal_account_bundle};
use agent_comms_core::host::{Host, HostError};
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::user_identity::{
    import_account_key_sync, load_or_create_user_identity, read_account_contents,
};

/// Environment variable supplying the account bundle passphrase when no terminal is attached.
pub const ACCOUNT_PASSPHRASE_ENV: &str = "AGENT_COMMS_ACCOUNT_PASSPHRASE";

/// One step of reading a hidden passphrase line keystroke by keystroke.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenLineStep {
    Typing(String),
    Done(String),
    Failed(String),
}

const END_OF_TEXT: char = '\u{0003}';
const END_OF_TRANSMISSION: char = '\u{0004}';
const BACKSPACE: char = '\u{0008}';
const DELETE: char = '\u{007f}';
const FIRST_PRINTABLE: char = ' ';

/// Applies one character typed at a hidden prompt to the accumulated line so far.
#[must_use]
pub fn hidden_line_step(value: &str, ch: char) -> HiddenLineStep {
    if ch == '\r' || ch == '\n' {
        return HiddenLineStep::Done(value.to_owned());
    }
    if ch == END_OF_TEXT {
        return HiddenLineStep::Failed("Cancelled".to_owned());
    }
    if ch == END_OF_TRANSMISSION {
        return if value.is_empty() {
            HiddenLineStep::Failed("Cancelled: no input before end of input".to_owned())
        } else {
            HiddenLineStep::Done(value.to_owned())
        };
    }
    if ch == BACKSPACE || ch == DELETE {
        let mut next = value.to_owned();
        next.pop();
        return HiddenLineStep::Typing(next);
    }
    if ch < FIRST_PRINTABLE {
        return HiddenLineStep::Failed(
            "Arrow keys, Escape and other control keys cannot be used at this prompt, since they would be kept in it invisibly; start again and type it plainly".to_owned(),
        );
    }
    let mut next = value.to_owned();
    next.push(ch);
    HiddenLineStep::Typing(next)
}

/// Reads one line from the terminal without echo, returning a descriptive error when stdin is not a TTY.
///
/// # Errors
///
/// Returns an error if stdin is not a terminal, terminal raw mode fails, input contains invalid UTF-8
/// or control keys, or input is cancelled via Ctrl-C / Ctrl-D.
pub fn read_hidden_line_tty(prompt: &str) -> Result<String, String> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err(format!(
            "No terminal to ask on ({}); a bundle passphrase can be set in {ACCOUNT_PASSPHRASE_ENV} instead",
            prompt.trim()
        ));
    }
    let mut stderr = io::stderr();
    stderr
        .write_all(prompt.as_bytes())
        .map_err(|e| e.to_string())?;
    stderr.flush().map_err(|e| e.to_string())?;

    #[cfg(unix)]
    {
        read_hidden_unix(&stdin)
    }
    #[cfg(not(unix))]
    {
        read_hidden_fallback(&stdin)
    }
}

#[cfg(unix)]
fn read_hidden_unix(stdin: &io::Stdin) -> Result<String, String> {
    use std::io::Read as _;

    struct TermiosGuard<'a> {
        stdin: &'a io::Stdin,
        orig: rustix::termios::Termios,
    }

    impl Drop for TermiosGuard<'_> {
        fn drop(&mut self) {
            let _ = rustix::termios::tcsetattr(
                self.stdin,
                rustix::termios::OptionalActions::Now,
                &self.orig,
            );
            let _ = io::stderr().write_all(b"\n");
        }
    }

    let orig = rustix::termios::tcgetattr(stdin)
        .map_err(|e| format!("failed to read terminal settings: {e}"))?;
    let mut raw = orig.clone();
    raw.make_raw();
    let _guard = TermiosGuard { stdin, orig };
    rustix::termios::tcsetattr(stdin, rustix::termios::OptionalActions::Now, &raw)
        .map_err(|e| format!("failed to enter raw terminal mode: {e}"))?;

    let mut lock = stdin.lock();
    let mut value = String::new();
    let mut utf8_buf = [0u8; 4];
    let mut utf8_len = 0usize;
    let mut byte = [0u8; 1];

    loop {
        match lock.read(&mut byte) {
            Ok(0) => return Err("Cancelled: no input before end of input".to_owned()),
            Ok(_) => {
                utf8_buf[utf8_len] = byte[0];
                utf8_len += 1;
                match std::str::from_utf8(&utf8_buf[..utf8_len]) {
                    Ok(s) => {
                        for ch in s.chars() {
                            match hidden_line_step(&value, ch) {
                                HiddenLineStep::Typing(next) => value = next,
                                HiddenLineStep::Done(done) => return Ok(done),
                                HiddenLineStep::Failed(msg) => return Err(msg),
                            }
                        }
                        utf8_len = 0;
                    }
                    Err(e) if e.error_len().is_none() && utf8_len < utf8_buf.len() => {}
                    Err(_) => return Err("Invalid UTF-8 byte sequence at prompt".to_owned()),
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("failed reading passphrase from terminal: {e}")),
        }
    }
}

#[cfg(not(unix))]
fn read_hidden_fallback(stdin: &io::Stdin) -> Result<String, String> {
    let mut line = String::new();
    let n = stdin
        .read_line(&mut line)
        .map_err(|e| format!("failed reading passphrase from terminal: {e}"))?;
    let _ = io::stderr().write_all(b"\n");
    if n == 0 {
        return Err("Cancelled: no input before end of input".to_owned());
    }
    let mut value = String::new();
    for ch in line.chars() {
        match hidden_line_step(&value, ch) {
            HiddenLineStep::Typing(next) => value = next,
            HiddenLineStep::Done(done) => return Ok(done),
            HiddenLineStep::Failed(msg) => return Err(msg),
        }
    }
    Ok(value)
}

fn resolve_passphrase(
    host: &dyn Host,
    read_secret: &mut dyn FnMut(&str) -> Result<String, String>,
    confirm: bool,
) -> Result<String, String> {
    if let Some(from_env) = host.env_var(ACCOUNT_PASSPHRASE_ENV) {
        return Ok(from_env);
    }
    let first = read_secret("Account bundle passphrase: ")?;
    if !confirm {
        return Ok(first);
    }
    let second = read_secret("Repeat the passphrase: ")?;
    if first != second {
        return Err("The passphrases do not match".to_owned());
    }
    Ok(first)
}

/// Runs `agent-comms account export <file>`.
///
/// # Errors
///
/// Fails on identity errors, passphrase mismatch/weakness, or existing destination file (`EEXIST`).
pub fn run_account_export(
    host: &dyn Host,
    file: &str,
    read_secret: &mut dyn FnMut(&str) -> Result<String, String>,
    write_exclusive: &mut dyn FnMut(&str, &str) -> Result<(), HostError>,
    out: &mut dyn Write,
) -> Result<(), String> {
    let identity = load_or_create_user_identity(host, None).map_err(|e| e.to_string())?;
    let contents = read_account_contents(host, None).map_err(|e| e.to_string())?;
    let pass = resolve_passphrase(host, read_secret, true)?;
    let bundle = seal_account_bundle(host, &contents, &pass).map_err(|e| e.message)?;
    write_exclusive(file, &format!("{bundle}\n")).map_err(|e| e.message)?;
    let principal = hex_encode_lower(&identity.device_id);
    writeln!(
        out,
        "Exported account {principal} to {file}. Anyone with this file and its passphrase holds the account; import it on your other machine with `agent-comms account import {file}`, then delete it."
    )
    .map_err(|e| e.to_string())
}

/// Runs `agent-comms account import <file>`.
///
/// # Errors
///
/// Fails if reading `file`, decrypting/validating the bundle, or importing the key fails.
pub fn run_account_import(
    host: &dyn Host,
    file: &str,
    read_secret: &mut dyn FnMut(&str) -> Result<String, String>,
    out: &mut dyn Write,
) -> Result<(), String> {
    let raw = host.read_text(file).map_err(|e| e.message)?;
    let pass = resolve_passphrase(host, read_secret, false)?;
    let contents = open_account_bundle(&raw, &pass).map_err(|e| e.message)?;
    let result = import_account_key_sync(host, None, &contents).map_err(|e| e.to_string())?;
    let principal = hex_encode_lower(&result.identity.device_id);
    writeln!(out, "This machine now holds account {principal}.").map_err(|e| e.to_string())?;
    if let Some(replaced_file) = result.replaced_file {
        writeln!(
            out,
            "The account it held before was moved to {replaced_file}; it is still the only key that can revoke what that account issued."
        )
        .map_err(|e| e.to_string())?;
    }
    writeln!(out, "Restart running agent-comms bridges so they use it.").map_err(|e| e.to_string())
}
