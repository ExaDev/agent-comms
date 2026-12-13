//! Hosted-dashboard pairing secret store, ticket/session books, and `/ws/hello`
//! RFC 6455 challenge-response WebSocket exchange.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_comms_core::data_directory::resolve_data_dir;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::web_pairing::{
    HostedSessionBook, MAX_HELLO_MESSAGE_BYTES, NONCE_BYTES, PAIRING_SECRET_BYTES, ProofRole,
    ProofTranscript, TicketBook, compute_proof, encode_hello_reply, encode_hello_ticket, is_hex_32,
    parse_hello_auth, parse_hello_request, proof_matches,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::std_host::StdHost;

/// Filename holding the persistent 256-bit hosted-dashboard pairing secret.
pub const PAIRING_SECRET_FILENAME: &str = "web-pairing-secret";

const SECRET_FILE_MODE: u32 = 0o600;
const SECRET_DIR_MODE: u32 = 0o700;
const GROUP_AND_OTHER_BITS: u32 = 0o077;

const WS_OPCODE_CONTINUATION: u8 = 0x0;
const WS_OPCODE_TEXT: u8 = 0x1;
const WS_OPCODE_CLOSE: u8 = 0x8;
const WS_OPCODE_PING: u8 = 0x9;
const WS_OPCODE_PONG: u8 = 0xA;

const WS_CLOSE_NORMAL: u16 = 1000;
const WS_CLOSE_POLICY_VIOLATION: u16 = 1008;

/// Error opening, reading, or rotating the pairing secret file.
#[derive(Debug)]
pub struct PairingSecretError(String);

impl PairingSecretError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for PairingSecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PairingSecretError {}

impl From<String> for PairingSecretError {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<io::Error> for PairingSecretError {
    fn from(value: io::Error) -> Self {
        Self(value.to_string())
    }
}

fn random_hex(bytes_len: usize) -> Result<String, PairingSecretError> {
    let mut buf = vec![0u8; bytes_len];
    getrandom::fill(&mut buf)
        .map_err(|err| PairingSecretError::new(format!("random generation failed: {err}")))?;
    Ok(hex_encode_lower(&buf))
}

fn now_epoch_ms() -> u64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// Resolves the path to `web-pairing-secret` under `dir` (or `AGENT_COMMS_DATA_DIR` / `~/.agent-comms`).
///
/// # Errors
///
/// Returns [`PairingSecretError`] when `dir` (or `AGENT_COMMS_DATA_DIR`) is non-absolute or empty.
pub fn pairing_secret_file(dir: Option<&Path>) -> Result<PathBuf, PairingSecretError> {
    let explicit =
        match dir {
            Some(path) => Some(path.to_str().ok_or_else(|| {
                PairingSecretError::new("pairing directory path is not valid UTF-8")
            })?),
            None => None,
        };
    let resolved =
        resolve_data_dir(&StdHost::new(), explicit, None).map_err(PairingSecretError::new)?;
    Ok(PathBuf::from(resolved).join(PAIRING_SECRET_FILENAME))
}

fn is_owner_only(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current_uid = rustix::process::getuid().as_raw();
        meta.uid() == current_uid && (meta.mode() & GROUP_AND_OTHER_BITS) == 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// Ensures `dir` exists with owner-only `0o700` permissions on Unix and is owned by the current user.
///
/// # Errors
///
/// Fails if creating the directory fails, or on Unix if an existing directory belongs to a different UID.
pub fn ensure_secret_dir(dir: &Path) -> Result<(), PairingSecretError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if !dir.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(SECRET_DIR_MODE)
                .create(dir)?;
        }
        let meta = fs::metadata(dir)?;
        let current_uid = rustix::process::getuid().as_raw();
        if meta.uid() != current_uid {
            return Err(PairingSecretError::new(format!(
                "{} does not belong to this user, so the pairing secret is not kept in it",
                dir.display()
            )));
        }
        if (meta.mode() & GROUP_AND_OTHER_BITS) != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(SECRET_DIR_MODE))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)?;
        Ok(())
    }
}

fn write_secret_atomic(file: &Path, secret: &str) -> Result<(), PairingSecretError> {
    let parent = file.parent().ok_or_else(|| {
        PairingSecretError::new(format!("secret path {} has no parent", file.display()))
    })?;
    ensure_secret_dir(parent)?;

    let rand_suffix = random_hex(8)?;
    let tmp_path = parent.join(format!(".{PAIRING_SECRET_FILENAME}.tmp.{rand_suffix}"));
    let payload = format!("{secret}\n");

    let write_res: Result<(), io::Error> = (|| {
        #[cfg(unix)]
        let mut handle = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(SECRET_FILE_MODE)
                .open(&tmp_path)?
        };
        #[cfg(not(unix))]
        let mut handle = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;

        use std::io::Write;
        handle.write_all(payload.as_bytes())?;
        handle.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(PairingSecretError::from(err));
    }

    if let Err(err) = fs::rename(&tmp_path, file) {
        let _ = fs::remove_file(&tmp_path);
        return Err(PairingSecretError::from(err));
    }

    Ok(())
}

fn create_secret_exclusive(file: &Path, payload: &str) -> Result<bool, PairingSecretError> {
    #[cfg(unix)]
    let open_res = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(SECRET_FILE_MODE)
            .open(file)
    };
    #[cfg(not(unix))]
    let open_res = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file);

    let mut handle = match open_res {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(err) => return Err(PairingSecretError::from(err)),
    };

    use std::io::Write;
    handle.write_all(payload.as_bytes())?;
    handle.sync_all()?;
    Ok(true)
}

/// Replaces the pairing secret atomically so every previously paired browser must re-pair.
///
/// # Errors
///
/// Fails if resolving the data directory, ensuring owner-only directory permissions, or writing
/// the new secret file fails.
pub fn rotate_pairing_secret(dir: Option<&Path>) -> Result<(), PairingSecretError> {
    let file = pairing_secret_file(dir)?;
    let secret = random_hex(PAIRING_SECRET_BYTES)?;
    write_secret_atomic(&file, &secret)
}

/// Reads and validates an existing `web-pairing-secret`, returning `None` if missing, malformed,
/// or readable by anyone other than its owner.
#[must_use]
pub fn read_pairing_secret(file: &Path) -> Option<String> {
    let meta = fs::metadata(file).ok()?;
    if !is_owner_only(&meta) {
        return None;
    }
    let raw = fs::read_to_string(file).ok()?;
    let trimmed = raw.trim();
    if is_hex_32(trimmed) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub ino: u64,
    pub mtime_nanos: u128,
    pub len: u64,
}

fn stamp_of(file: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(file).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0u64;

    Some(FileStamp {
        ino,
        mtime_nanos: modified,
        len: meta.len(),
    })
}

type ReplacedHook = Arc<dyn Fn(&Path) + Send + Sync>;

struct StoreState {
    cached: Option<(String, Option<FileStamp>)>,
    generation: u64,
}

/// Reloadable local pairing secret store matching TS `openPairingSecret`.
pub struct PairingSecretStore {
    file: PathBuf,
    on_replaced: Option<ReplacedHook>,
    state: Mutex<StoreState>,
}

impl fmt::Debug for PairingSecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingSecretStore")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl PairingSecretStore {
    /// Opens (or creates exclusively on first start) the pairing secret file in `dir`.
    ///
    /// # Errors
    ///
    /// Returns [`PairingSecretError`] if `dir` is invalid or directory permissions belong to another user.
    pub fn open(
        dir: Option<&Path>,
        on_replaced: Option<ReplacedHook>,
    ) -> Result<Self, PairingSecretError> {
        let file = pairing_secret_file(dir)?;
        Ok(Self {
            file,
            on_replaced,
            state: Mutex::new(StoreState {
                cached: None,
                generation: 0,
            }),
        })
    }

    /// Returns the filesystem path of `web-pairing-secret`.
    #[must_use]
    pub fn file_path(&self) -> &Path {
        &self.file
    }

    /// Returns the current metadata stamp of the secret file if present.
    #[must_use]
    pub fn stamp(&self) -> Option<FileStamp> {
        stamp_of(&self.file)
    }

    /// Returns the monotonic secret rotation generation counter.
    #[must_use]
    pub fn generation(&self) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.generation
    }

    /// Returns the active 64-char hex secret, reloading or exclusively creating the file when needed.
    ///
    /// Increments `generation` whenever the file yields a secret distinct from the cached value.
    ///
    /// # Errors
    ///
    /// Returns [`PairingSecretError`] on I/O or permission errors.
    pub fn current(&self) -> Result<String, PairingSecretError> {
        let mut notify_replaced = false;
        let result = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let current_stamp = stamp_of(&self.file);
            if let Some((cached_secret, cached_stamp)) = &guard.cached
                && current_stamp.is_some()
                && *cached_stamp == current_stamp
            {
                return Ok(cached_secret.clone());
            }

            // Determine existence before reading so two racing processes do not overwrite a valid creation.
            let existed = self.file.exists();
            let loaded_secret = if let Some(existing) = read_pairing_secret(&self.file) {
                existing
            } else {
                let fresh = random_hex(PAIRING_SECRET_BYTES)?;
                if existed {
                    write_secret_atomic(&self.file, &fresh)?;
                    notify_replaced = true;
                    fresh
                } else {
                    if let Some(parent) = self.file.parent() {
                        ensure_secret_dir(parent)?;
                    }
                    let created_exclusively =
                        create_secret_exclusive(&self.file, &format!("{fresh}\n"))?;
                    if created_exclusively {
                        fresh
                    } else if let Some(winner) = read_pairing_secret(&self.file) {
                        winner
                    } else {
                        write_secret_atomic(&self.file, &fresh)?;
                        fresh
                    }
                }
            };

            if let Some((prev_secret, _)) = &guard.cached
                && prev_secret != &loaded_secret
            {
                guard.generation = guard.generation.saturating_add(1);
            }
            let new_stamp = stamp_of(&self.file);
            guard.cached = Some((loaded_secret.clone(), new_stamp));
            loaded_secret
        };

        if notify_replaced && let Some(cb) = &self.on_replaced {
            cb(&self.file);
        }
        Ok(result)
    }
}

/// Thread-safe runtime single-use ticket book bound to a [`PairingSecretStore`].
#[derive(Debug)]
pub struct PairingTicketBook {
    secret: Arc<PairingSecretStore>,
    inner: Mutex<TicketBook>,
}

impl PairingTicketBook {
    #[must_use]
    pub fn new(secret: Arc<PairingSecretStore>) -> Self {
        Self {
            secret,
            inner: Mutex::new(TicketBook::new()),
        }
    }

    /// Issues a single-use ticket bound to the current secret generation, or `None` when full.
    #[must_use]
    pub fn issue(&self) -> Option<String> {
        if self.secret.current().is_err() {
            return None;
        }
        let generation = self.secret.generation();
        let ticket = random_hex(NONCE_BYTES).ok()?;
        let mut book = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        book.issue(now_epoch_ms(), generation, ticket)
    }

    /// Consumes `presented` unconditionally if present; returns `true` only if valid under the
    /// currently active pairing secret generation.
    #[must_use]
    pub fn consume(&self, presented: Option<&str>) -> bool {
        let Some(token) = presented else {
            return false;
        };
        if self.secret.current().is_err() {
            return false;
        }
        let generation = self.secret.generation();
        let mut book = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        book.consume(now_epoch_ms(), generation, Some(token))
    }
}

/// Thread-safe registry of active hosted SSE sessions bound to a [`PairingSecretStore`].
#[derive(Debug)]
pub struct HostedSessions {
    secret: Arc<PairingSecretStore>,
    inner: Mutex<HostedSessionBook>,
}

impl HostedSessions {
    #[must_use]
    pub fn new(secret: Arc<PairingSecretStore>) -> Self {
        Self {
            secret,
            inner: Mutex::new(HostedSessionBook::new()),
        }
    }

    /// Opens a new hosted session bound to the current pairing secret generation.
    #[must_use]
    pub fn open<F>(&self, on_revoked: F) -> Option<String>
    where
        F: FnOnce() + Send + 'static,
    {
        if self.secret.current().is_err() {
            return None;
        }
        let generation = self.secret.generation();
        let token = random_hex(NONCE_BYTES).ok()?;
        let mut book = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        book.open(token.clone(), generation, Box::new(on_revoked));
        Some(token)
    }

    /// Closes a session cleanly without running its revocation callback.
    pub fn close(&self, token: &str) {
        let mut book = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        book.close(token);
    }

    /// Checks whether `presented` is valid for the current secret generation, revoking it
    /// (outside the lock) if the secret has rotated since the session opened.
    #[must_use]
    pub fn check(&self, presented: Option<&str>) -> bool {
        let Some(token) = presented else {
            return false;
        };
        if self.secret.current().is_err() {
            return false;
        }
        let generation = self.secret.generation();
        let (ok, revoke_cb) = {
            let mut book = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            book.check(generation, Some(token))
        };
        if let Some(cb) = revoke_cb {
            cb();
        }
        ok
    }

    /// Revokes every session whose secret generation is stale.
    pub fn sweep(&self) {
        if self.secret.current().is_err() {
            return;
        }
        let generation = self.secret.generation();
        let callbacks = {
            let mut book = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            book.sweep(generation)
        };
        for cb in callbacks {
            cb();
        }
    }

    /// Revokes every open session (called during server shutdown).
    pub fn close_all(&self) {
        let callbacks = {
            let mut book = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            book.close_all()
        };
        for cb in callbacks {
            cb();
        }
    }
}

/// Runs the bridge's side of the `/ws/hello` challenge-response exchange on an upgraded stream.
pub async fn serve_hello_websocket<S>(
    mut stream: S,
    secret_store: Arc<PairingSecretStore>,
    tickets: Arc<PairingTicketBook>,
    port: u16,
    timeout_ms: u64,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms.max(1));

    let outcome = run_hello_exchange(&mut stream, &secret_store, &tickets, port, deadline).await;
    let close_code = match outcome {
        Ok(()) => WS_CLOSE_NORMAL,
        Err(()) => WS_CLOSE_POLICY_VIOLATION,
    };
    let _ = tokio::time::timeout(
        Duration::from_millis(250),
        send_ws_close(&mut stream, close_code),
    )
    .await;
    let _ = stream.shutdown().await;
}

async fn run_hello_exchange<S>(
    stream: &mut S,
    secret_store: &PairingSecretStore,
    tickets: &PairingTicketBook,
    port: u16,
    deadline: tokio::time::Instant,
) -> Result<(), ()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let first_msg = read_ws_text_message(stream, deadline).await?;
    let hello = parse_hello_request(&first_msg).ok_or(())?;

    let secret = secret_store.current().map_err(|_| ())?;
    let generation = secret_store.generation();
    let bridge_nonce = random_hex(NONCE_BYTES).map_err(|_| ())?;
    let bridge_proof = compute_proof(
        &secret,
        &ProofTranscript {
            role: ProofRole::Bridge,
            client_nonce: &hello.nonce,
            bridge_nonce: &bridge_nonce,
            port,
        },
    )
    .ok_or(())?;

    let reply_json = encode_hello_reply(&bridge_nonce, &bridge_proof);
    tokio::time::timeout_at(deadline, send_ws_text(stream, &reply_json))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;

    let second_msg = read_ws_text_message(stream, deadline).await?;
    let auth = parse_hello_auth(&second_msg).ok_or(())?;

    let proven = proof_matches(
        &auth.proof,
        &secret,
        &ProofTranscript {
            role: ProofRole::Client,
            client_nonce: &hello.nonce,
            bridge_nonce: &bridge_nonce,
            port,
        },
    );
    if !proven {
        return Err(());
    }
    if secret_store.current().is_err() || secret_store.generation() != generation {
        return Err(());
    }

    let ticket = tickets.issue().ok_or(())?;
    let ticket_json = encode_hello_ticket(&ticket);
    tokio::time::timeout_at(deadline, send_ws_text(stream, &ticket_json))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;

    Ok(())
}

async fn read_ws_text_message<S>(
    stream: &mut S,
    deadline: tokio::time::Instant,
) -> Result<String, ()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut assembled: Option<Vec<u8>> = None;

    loop {
        let mut header = [0u8; 2];
        tokio::time::timeout_at(deadline, stream.read_exact(&mut header))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;

        let fin = (header[0] & 0x80) != 0;
        let rsv = header[0] & 0x70;
        let opcode = header[0] & 0x0f;
        let masked = (header[1] & 0x80) != 0;
        let len_code = header[1] & 0x7f;

        if rsv != 0 || !masked {
            return Err(());
        }

        let payload_len = match len_code {
            126 => {
                let mut ext = [0u8; 2];
                tokio::time::timeout_at(deadline, stream.read_exact(&mut ext))
                    .await
                    .map_err(|_| ())?
                    .map_err(|_| ())?;
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                tokio::time::timeout_at(deadline, stream.read_exact(&mut ext))
                    .await
                    .map_err(|_| ())?
                    .map_err(|_| ())?;
                let raw = u64::from_be_bytes(ext);
                usize::try_from(raw).map_err(|_| ())?
            }
            short => usize::from(short),
        };

        let is_control = (opcode & 0x08) != 0;
        if is_control {
            if !fin || payload_len > 125 {
                return Err(());
            }
        } else if payload_len > MAX_HELLO_MESSAGE_BYTES {
            return Err(());
        }

        let mut mask_key = [0u8; 4];
        tokio::time::timeout_at(deadline, stream.read_exact(&mut mask_key))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;

        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            tokio::time::timeout_at(deadline, stream.read_exact(&mut payload))
                .await
                .map_err(|_| ())?
                .map_err(|_| ())?;
            for (idx, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask_key[idx % 4];
            }
        }

        if is_control {
            match opcode {
                WS_OPCODE_PING => {
                    tokio::time::timeout_at(
                        deadline,
                        send_ws_frame(stream, WS_OPCODE_PONG, &payload),
                    )
                    .await
                    .map_err(|_| ())?
                    .map_err(|_| ())?;
                    continue;
                }
                WS_OPCODE_PONG => continue,
                WS_OPCODE_CLOSE => return Err(()),
                _ => return Err(()),
            }
        }

        match opcode {
            WS_OPCODE_TEXT => {
                if assembled.is_some() {
                    return Err(());
                }
                if fin {
                    return String::from_utf8(payload).map_err(|_| ());
                }
                assembled = Some(payload);
            }
            WS_OPCODE_CONTINUATION => {
                let buf = assembled.as_mut().ok_or(())?;
                if buf.len().saturating_add(payload.len()) > MAX_HELLO_MESSAGE_BYTES {
                    return Err(());
                }
                buf.extend_from_slice(&payload);
                if fin {
                    let full = assembled.take().ok_or(())?;
                    return String::from_utf8(full).map_err(|_| ());
                }
            }
            _ => return Err(()),
        }
    }
}

async fn send_ws_text<S>(stream: &mut S, text: &str) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    send_ws_frame(stream, WS_OPCODE_TEXT, text.as_bytes()).await
}

async fn send_ws_close<S>(stream: &mut S, code: u16) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    send_ws_frame(stream, WS_OPCODE_CLOSE, &code.to_be_bytes()).await
}

async fn send_ws_frame<S>(stream: &mut S, opcode: u8, payload: &[u8]) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let len = payload.len();
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0f));
    if len <= 125 {
        header.push(u8::try_from(len).unwrap_or(125));
    } else if len <= usize::from(u16::MAX) {
        header.push(126);
        header.extend_from_slice(&u16::try_from(len).unwrap_or(u16::MAX).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    stream.write_all(&header).await?;
    if !payload.is_empty() {
        stream.write_all(payload).await?;
    }
    stream.flush().await
}
