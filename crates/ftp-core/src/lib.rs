//! FTP and FTPS destinations for Aktar (more-destinations.md in the Mac
//! repo, "FTP and FTPS"): any FTP server (vsftpd, ProFTPD, Pure-FTPd,
//! FileZilla Server, IIS, shared web hosting, NAS boxes, `rclone serve
//! ftp`), with a web server serving the same folder for links.
//!
//! This crate is shared by the desktop app (Windows and Linux) and the Mac
//! and iOS apps, which wrap it in their own types and wording: it knows
//! nothing of destinations, credentials or translations. Its source of
//! truth is the desktop repo (`crates/ftp-core`); the Mac repo keeps an
//! exact copy.
//!
//! The endpoint is `host`, `host:port` or `[v6address]:port` (21 when left
//! out, 990 for implicit FTPS), the folder is the base folder (absolute,
//! or relative to the login folder), and a key is a `/`-separated path
//! under it, never with `..`.
//!
//! FTPS is explicit (`AUTH TLS` on the normal port) or implicit (TLS from
//! the first byte); either way data connections are encrypted too (`PROT
//! P`), and a server that won't do either is refused rather than used in
//! clear. Certificates: see the `tls` module.
//!
//! Data connections are passive only: `EPSV` when the control connection
//! is IPv6 or the server lists it, else `PASV`, whose address is ignored
//! for the control connection's peer (`passive_target`). Transfers are
//! binary (`TYPE I`).
//!
//! Files go to `.<name>.aktar-part` next to their key and are renamed over
//! it once complete (`RNFR` / `RNTO`; servers that won't rename over a file
//! get `DELE` first); the part file is removed when an upload fails or is
//! cancelled. Up to two control connections per server, port, account and
//! TLS mode are pooled; a third operation waits. One idle for a minute is
//! closed with `QUIT`, and one idle for more than 30 s gets a `NOOP` before
//! it's used again. Dropped connections, network errors and the server's
//! "try again" answers (421, 425, 426, 450, 451) are tried again (three
//! tries in all); sign-in, permission and space errors aren't.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use suppaftp::tokio::AsyncRustlsFtpStream;
use suppaftp::types::FileType;
use suppaftp::{FtpError, Mode, Status};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub mod listing;
pub mod tls;

pub use tls::{certificate_fingerprint, normalize_fingerprint, trust_rule, CertificateIssue, TlsSeen, Trusted};

pub const DEFAULT_PORT: u16 = 21;
pub const IMPLICIT_PORT: u16 = 990;
/// The TCP connect (control and data connections) and the TLS handshake.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long each reply may take.
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
/// A data connection that moves nothing for this long fails the transfer.
const DATA_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A pooled connection nobody used for this long is closed with `QUIT`.
pub const IDLE_CLOSE: Duration = Duration::from_secs(60);
/// A pooled connection idle for longer than this gets a `NOOP` before use.
pub const NOOP_AFTER: Duration = Duration::from_secs(30);
/// Control connections per server and account.
pub const MAX_CONNECTIONS: usize = 2;
/// The waits before the second and third try, as for SFTP and S3.
pub const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
/// What's read from a local file (or a remote one) at a time.
const CHUNK: usize = 256 * 1024;
const PART_SUFFIX: &str = ".aktar-part";

// MARK: - Errors

/// What went wrong, as kinds the apps word in their own language. Hosts
/// are as `Client::display_host` shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The endpoint isn't `host`, `host:port` or `[v6]:port`.
    InvalidEndpoint,
    /// The folder has a `..` in it.
    FolderHasParent,
    /// A key that can't be a path under the folder (`..`, a line break).
    InvalidName(String),
    /// 530: the server didn't take the user name and password.
    AuthFailed,
    /// 421 while signing in: the server has as many connections as it takes.
    TooManyConnections,
    /// An `ftps` server refused `AUTH TLS` (or `PBSZ` / `PROT P`), so
    /// nothing was sent in clear.
    NoTls,
    /// The certificate failed the system's check and none is stored
    /// (`seen` is its fingerprint). Uploads never trust one on their own:
    /// Test Connection shows it.
    CertificateUntrusted { seen: String, issue: CertificateIssue },
    /// Another certificate than the stored one, which fails the system's
    /// check: refused before `USER` was sent.
    CertificateChanged { stored: String, seen: String, issue: CertificateIssue },
    /// The TLS handshake failed for another reason.
    Tls(String),
    /// 550 / 553 writing, or a refused `MKD`, `DELE`, `RNTO`.
    PermissionDenied,
    /// A folder that has to be there isn't (the base folder, or the folder
    /// being listed).
    FolderNotFound(String),
    /// The file isn't on the server.
    FileNotFound,
    /// The server refused the TCP connection.
    Refused { host: String },
    /// The server didn't answer in time while connecting.
    Timeout { host: String },
    /// The host name couldn't be looked up.
    HostNotFound { host: String },
    /// 425, or the data connection couldn't be opened: `announced` is the
    /// address the server gave (`PASV`), `used` the one connected to.
    DataConnection { announced: Option<String>, used: Option<String> },
    /// The connection dropped or broke, with what was said about it.
    Dropped(String),
    /// A reply (or a data connection) took longer than 60 s.
    ServerTimeout,
    /// 552 / 452: the server's disk or quota is full.
    OutOfSpace,
    /// Another answer, with its code and the server's text.
    ServerAnswered { code: u32, message: String },
    /// The file is over the size asked for.
    TooLarge,
    /// An only-if-new upload found a file at the key.
    AlreadyExists,
    /// The operation was cancelled (`CancelToken`).
    Cancelled,
    /// A local file couldn't be read or written.
    Local(String),
    Other(String),
}

impl Error {
    /// Network trouble, dropped connections and the server's "try again"
    /// answers (421, 425, 426, 450, 451); never a sign-in, permission,
    /// space or certificate error.
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Dropped(_)
            | Error::ServerTimeout
            | Error::Refused { .. }
            | Error::Timeout { .. }
            | Error::HostNotFound { .. }
            | Error::TooManyConnections
            | Error::DataConnection { .. } => true,
            Error::ServerAnswered { code, .. } => matches!(code, 421 | 425 | 426 | 450 | 451),
            _ => false,
        }
    }
}

/// Plain English, for logs; the apps word errors themselves.
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::InvalidEndpoint => write!(f, "The server isn't a host name."),
            Error::FolderHasParent => write!(f, "The folder can't contain \"..\"."),
            Error::InvalidName(name) => write!(f, "This name can't be used on an FTP server: {name}"),
            Error::AuthFailed => write!(f, "Could not sign in."),
            Error::TooManyConnections => write!(f, "Too many connections to this server."),
            Error::NoTls => write!(f, "This server doesn't offer FTPS."),
            Error::CertificateUntrusted { seen, issue } => write!(f, "The server's certificate isn't trusted ({seen}): {issue}."),
            Error::CertificateChanged { seen, .. } => write!(f, "The server's certificate has changed ({seen})."),
            Error::Tls(message) => write!(f, "TLS failed: {message}"),
            Error::PermissionDenied => write!(f, "Not allowed to write here."),
            Error::FolderNotFound(path) => write!(f, "Folder not found on the server ({path})."),
            Error::FileNotFound => write!(f, "The file isn't on the server."),
            Error::Refused { host } => write!(f, "{host} refused the connection."),
            Error::Timeout { host } => write!(f, "{host} didn't answer in time."),
            Error::HostNotFound { host } => write!(f, "{host} couldn't be found."),
            Error::DataConnection { announced, used } => write!(
                f,
                "The server couldn't open a data connection (announced {}, used {}).",
                announced.as_deref().unwrap_or("?"),
                used.as_deref().unwrap_or("?")
            ),
            Error::Dropped(message) => write!(f, "The connection broke: {message}"),
            Error::ServerTimeout => write!(f, "The server didn't answer in time."),
            Error::OutOfSpace => write!(f, "The server is out of space."),
            Error::ServerAnswered { code, message } => write!(f, "The server answered {code}: {message}"),
            Error::TooLarge => write!(f, "The object is too large."),
            Error::AlreadyExists => write!(f, "Something is already at this name."),
            Error::Cancelled => write!(f, "Cancelled."),
            Error::Local(message) | Error::Other(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T, E = Error> = std::result::Result<T, E>;

// MARK: - Endpoint, folder and keys

/// `host`, `host:port`, `[v6address]:port` or a bare IPv6 address, with an
/// `ftp://` (or `ftps://`, `ftpes://`) in front and a path after it
/// tolerated. The port is None when it's left out.
pub fn parse_endpoint(endpoint: &str) -> Result<(String, Option<u16>)> {
    let invalid = || Error::InvalidEndpoint;
    let mut text = endpoint.trim();
    for scheme in ["ftp://", "ftps://", "ftpes://"] {
        if text.len() >= scheme.len() && text[..scheme.len()].eq_ignore_ascii_case(scheme) {
            text = &text[scheme.len()..];
        }
    }
    if text.contains('@') {
        return Err(invalid());
    }
    let text = text.split('/').next().unwrap_or_default();
    if text.is_empty() {
        return Err(invalid());
    }
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or_else(invalid)?;
        match after {
            "" => (host.to_string(), None),
            after => (host.to_string(), Some(after.strip_prefix(':').ok_or_else(invalid)?)),
        }
    } else if text.matches(':').count() > 1 {
        (text.to_string(), None)
    } else {
        match text.split_once(':') {
            Some((host, port)) => (host.to_string(), Some(port)),
            None => (text.to_string(), None),
        }
    };
    let port = match port {
        None => None,
        Some(port) => Some(port.parse::<u16>().ok().filter(|port| *port > 0).ok_or_else(invalid)?),
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid());
    }
    Ok((host, port))
}

/// How a server is shown in messages: the host, with the port when it
/// isn't the mode's usual one (an IPv6 address in brackets then).
pub fn display_host(host: &str, port: u16, default_port: u16) -> String {
    if port == default_port {
        host.to_string()
    } else if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The base folder as paths are made from it: "" for the login folder,
/// "/" for the root, else without a trailing "/". `~/` is the login
/// folder too. `..` isn't allowed.
pub fn normalize_folder(folder: &str) -> Result<String> {
    let folder = folder.trim();
    let folder = folder.strip_prefix("~/").unwrap_or(if folder == "~" { "" } else { folder });
    if folder.contains(['\r', '\n', '\0']) {
        return Err(Error::InvalidName(folder.to_string()));
    }
    let absolute = folder.starts_with('/');
    let mut segments = Vec::new();
    for segment in folder.split('/') {
        match segment {
            "" | "." => {}
            ".." => return Err(Error::FolderHasParent),
            segment => segments.push(segment),
        }
    }
    let joined = segments.join("/");
    Ok(if absolute { format!("/{joined}") } else { joined })
}

/// The path of `key` under `base` (see `normalize_folder`). Empty and "."
/// segments are left out; a key with ".." or a line break is refused (a
/// line break would end the FTP command). The base itself is "." for the
/// login folder.
pub fn remote_path(base: &str, key: &str) -> Result<String> {
    if key.contains(['\r', '\n', '\0']) {
        return Err(Error::InvalidName(key.to_string()));
    }
    let mut segments = Vec::new();
    for segment in key.split('/') {
        match segment {
            "" | "." => {}
            ".." => return Err(Error::InvalidName(key.to_string())),
            segment => segments.push(segment),
        }
    }
    let joined = segments.join("/");
    Ok(match (base, joined.as_str()) {
        ("", "") => ".".into(),
        ("", rest) => rest.to_string(),
        (base, "") => base.to_string(),
        ("/", rest) => format!("/{rest}"),
        (base, rest) => format!("{base}/{rest}"),
    })
}

/// Where a file is written before it's renamed over `path`:
/// `<dir>/.<name>.aktar-part`.
pub fn part_path(path: &str) -> String {
    match path.rfind('/') {
        Some(index) => format!("{}.{}{PART_SUFFIX}", &path[..=index], &path[index + 1..]),
        None => format!(".{path}{PART_SUFFIX}"),
    }
}

/// A part file left by an upload, which listings leave out.
pub fn is_part_file(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(PART_SUFFIX) && name.len() > 1 + PART_SUFFIX.len()
}

/// The folders `path` is in below the base, from the top: for base
/// "/srv" and "/srv/a/b/c.txt", "/srv/a" and "/srv/a/b".
pub fn parent_folders(base: &str, path: &str) -> Vec<String> {
    let rest = match base {
        "" => path,
        "/" => path.strip_prefix('/').unwrap_or(path),
        base => path.strip_prefix(base).and_then(|rest| rest.strip_prefix('/')).unwrap_or(""),
    };
    let segments: Vec<&str> = rest.split('/').filter(|segment| !segment.is_empty()).collect();
    let mut folders = Vec::new();
    let mut current = match base {
        "" => String::new(),
        "/" => "/".to_string(),
        base => format!("{base}/"),
    };
    for segment in segments.iter().take(segments.len().saturating_sub(1)) {
        current.push_str(segment);
        folders.push(current.clone());
        current.push('/');
    }
    folders
}

/// "" or "a/b/": a folder key with exactly one trailing "/".
pub fn folder_prefix(raw: &str) -> String {
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

/// The passive address rule: the address in a `PASV` answer is ignored
/// and the control connection's peer is used with the announced port.
/// This fixes servers behind NAT that announce a private address and
/// means a server can't point the data connection at another host.
pub fn passive_target(control_peer: SocketAddr, announced: SocketAddr) -> SocketAddr {
    SocketAddr::new(control_peer.ip(), announced.port())
}

// MARK: - Progress and cancelling

/// Told how an upload goes: `start` with the file's size (again on each
/// try), then `advance` with each chunk's bytes as they're sent.
pub trait Progress: Send + Sync {
    fn start(&self, total: u64);
    fn advance(&self, bytes: u64);
}

/// Stops an upload or download from elsewhere: it ends with
/// `Error::Cancelled`, and an upload's part file is removed. Dropping the
/// operation's future does the same.
#[derive(Debug, Default)]
pub struct CancelToken {
    cancelled: AtomicBool,
    notify: tokio::sync::Notify,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Runs `operation` until `cancel` (if any) is cancelled.
async fn cancellable<T>(cancel: Option<&CancelToken>, operation: impl Future<Output = Result<T>>) -> Result<T> {
    match cancel {
        None => operation.await,
        Some(token) => {
            if token.is_cancelled() {
                return Err(Error::Cancelled);
            }
            tokio::select! {
                result = operation => result,
                () = token.cancelled() => Err(Error::Cancelled),
            }
        }
    }
}

// MARK: - Connections

/// Plain FTP, or FTPS with TLS asked for (`AUTH TLS`) or from the start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TlsMode {
    #[default]
    None,
    Explicit,
    Implicit,
}

impl TlsMode {
    pub fn default_port(self) -> u16 {
        match self {
            TlsMode::Implicit => IMPLICIT_PORT,
            _ => DEFAULT_PORT,
        }
    }
}

/// The addresses of the last passive data connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassiveAddress {
    /// What the server announced (`PASV`; for `EPSV`, its peer with the port).
    pub announced: Option<String>,
    /// What was connected to.
    pub used: Option<String>,
    /// The connect failed (or timed out).
    pub failed: bool,
}

/// What the server listed in `FEAT` that matters here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerFeatures {
    pub mlst: bool,
    pub epsv: bool,
    pub utf8: bool,
}

impl ServerFeatures {
    /// A whole `FEAT` answer: `211-...`, one feature per line (each
    /// starting with a space), `211 End`.
    pub fn from_feat_answer(answer: &str) -> Self {
        Self::from_feat(answer.lines().filter(|line| line.starts_with(' ')).filter_map(|line| line.split_whitespace().next()))
    }

    pub fn from_feat<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut features = Self::default();
        for name in names {
            match name.trim().to_ascii_uppercase().as_str() {
                "MLST" | "MLSD" => features.mlst = true,
                "EPSV" => features.epsv = true,
                "UTF8" => features.utf8 = true,
                _ => {}
            }
        }
        features
    }
}

/// One signed-in control connection.
pub struct Connection {
    ftp: AsyncRustlsFtpStream,
    /// The login folder (`PWD`), for going back after a `CWD`.
    home: Option<String>,
    features: ServerFeatures,
    passive: Arc<Mutex<PassiveAddress>>,
    tls: Option<Arc<tls::Connector>>,
    /// Folders made (or found there) through it, so each is asked for once.
    made_folders: HashSet<String>,
    /// The connection can't be trusted to be in step any more.
    broken: bool,
}

/// How an FTP error reads in the context it happened in.
#[derive(Debug, Clone, Copy)]
enum Ctx<'a> {
    /// Reading a file: 550 is "no such file".
    Read,
    /// Writing (`STOR`, `MKD`, `RNTO`, `DELE`): 550 / 553 is "not allowed".
    Write,
    /// Looking at a folder that has to be there.
    Folder(&'a str),
    /// Anything else.
    Other,
}

/// A reply's code and text.
fn reply_parts(response: &suppaftp::types::Response) -> (u32, String) {
    let text = String::from_utf8_lossy(&response.body).trim().to_string();
    let code = text.get(..3).and_then(|code| code.parse::<u32>().ok()).unwrap_or_else(|| response.status.code());
    let message = listing::reply_text(&text).to_string();
    (code, message)
}

fn timed_out() -> FtpError {
    FtpError::ConnectionError(std::io::Error::new(std::io::ErrorKind::TimedOut, "no answer in time"))
}

/// Waits for an FTP call's answer for `REPLY_TIMEOUT`.
async fn reply<T>(call: impl Future<Output = suppaftp::FtpResult<T>>) -> suppaftp::FtpResult<T> {
    tokio::time::timeout(REPLY_TIMEOUT, call).await.unwrap_or_else(|_| Err(timed_out()))
}

impl Connection {
    /// An FTP error as an `Error`; one that isn't a plain answer marks the
    /// connection broken.
    fn fail(&mut self, error: FtpError, ctx: Ctx<'_>) -> Error {
        let passive = std::mem::take(&mut *self.passive.lock().unwrap());
        match &error {
            FtpError::UnexpectedResponse(_) => {}
            _ => self.broken = true,
        }
        if passive.failed {
            return Error::DataConnection { announced: passive.announced, used: passive.used };
        }
        if let Some(seen) = self.tls.as_ref().map(|tls| tls.seen.lock().unwrap().clone()) {
            if let (FtpError::SecureError(_), Some(issue)) = (&error, seen.issue) {
                return Error::CertificateUntrusted { seen: seen.fingerprint.unwrap_or_default(), issue };
            }
        }
        match error {
            FtpError::UnexpectedResponse(response) => {
                let (code, message) = reply_parts(&response);
                match (code, ctx) {
                    // The server is closing the connection.
                    (421, _) => {
                        self.broken = true;
                        Error::ServerAnswered { code, message }
                    }
                    (530, _) => Error::AuthFailed,
                    (425, _) => Error::DataConnection { announced: passive.announced, used: passive.used },
                    (552 | 452, _) => Error::OutOfSpace,
                    (550, Ctx::Read) => Error::FileNotFound,
                    (550, Ctx::Folder(path)) => Error::FolderNotFound(path.to_string()),
                    // Some servers say 450 (rclone, some NAS boxes) or 501
                    // (pyftpdlib) for a path that isn't there.
                    (450 | 501, Ctx::Read) if mentions_missing(&message) => Error::FileNotFound,
                    (450 | 501, Ctx::Folder(path)) if mentions_missing(&message) => Error::FolderNotFound(path.to_string()),
                    (550 | 553, Ctx::Write) => Error::PermissionDenied,
                    _ if mentions_full_disk(&message) => Error::OutOfSpace,
                    _ => Error::ServerAnswered { code, message },
                }
            }
            FtpError::ConnectionError(error) => io_error(error),
            FtpError::SecureError(message) => Error::Tls(message),
            FtpError::BadResponse => Error::Dropped("the server's answer can't be read".into()),
            other => Error::Other(other.to_string()),
        }
    }

    async fn quit(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.ftp.quit()).await;
    }

    /// `NOOP`, for a connection that sat idle.
    async fn still_there(&mut self) -> bool {
        tokio::time::timeout(Duration::from_secs(10), self.ftp.noop()).await.is_ok_and(|result| result.is_ok())
    }

    /// What its TLS saw, for FTPS.
    pub fn tls_seen(&self) -> Option<TlsSeen> {
        self.tls.as_ref().map(|tls| tls.seen.lock().unwrap().clone())
    }
}

fn io_error(error: std::io::Error) -> Error {
    let message = error.to_string();
    match error.kind() {
        std::io::ErrorKind::TimedOut => Error::ServerTimeout,
        _ if mentions_full_disk(&message) => Error::OutOfSpace,
        _ => Error::Dropped(message),
    }
}

fn mentions_missing(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("not found") || message.contains("no such") || message.contains("not exist") || message.contains("doesn't exist")
}

fn mentions_full_disk(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("no space") || message.contains("quota") || message.contains("disk full")
}

/// Calls `$call` on the connection with the reply timeout, and maps an
/// error in context (marking the connection broken where it should be).
macro_rules! ftp {
    ($conn:expr, $ctx:expr, $call:expr) => {{
        let result = reply($call).await;
        result.map_err(|error| $conn.fail(error, $ctx))
    }};
}

// MARK: - Pool

struct Idle {
    id: u64,
    connection: Connection,
    since: Instant,
}

struct Slot {
    permits: Arc<tokio::sync::Semaphore>,
    idle: Vec<Idle>,
}

fn pool() -> &'static Mutex<HashMap<String, Slot>> {
    static POOL: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    POOL.get_or_init(Default::default)
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// How many idle connections are pooled right now.
pub fn pooled_connections() -> usize {
    pool().lock().unwrap().values().map(|slot| slot.idle.len()).sum()
}

/// Closes every idle pooled connection with `QUIT`.
pub async fn close_pooled_connections() {
    let idle: Vec<Idle> = pool().lock().unwrap().values_mut().flat_map(|slot| std::mem::take(&mut slot.idle)).collect();
    for idle in idle {
        idle.connection.quit().await;
    }
}

/// Drops every idle pooled connection without `QUIT`, as if the server
/// had closed them (for tests of the retry path).
pub fn drop_pooled_connections() {
    let idle: Vec<Idle> = pool().lock().unwrap().values_mut().flat_map(|slot| std::mem::take(&mut slot.idle)).collect();
    drop(idle);
}

/// A connection in use. Given back to the pool when dropped, unless an
/// operation was cut off on it (then it's closed) or a part file has to
/// go (then a fresh connection removes it).
struct Lease {
    connection: Option<Connection>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    key: String,
    target: Arc<Target>,
    /// An operation runs on it; still set when its future was dropped.
    in_flight: bool,
    /// A part file to remove if the lease ends before it's renamed.
    part: Option<String>,
}

impl Lease {
    fn connection(&mut self) -> &mut Connection {
        self.connection.as_mut().expect("a lease has its connection")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else { return };
        let permit = self.permit.take();
        let runtime = tokio::runtime::Handle::try_current().ok();
        if let Some(part) = self.part.take() {
            // The operation was cut off (or the connection broke) with the
            // part file on the server: a fresh connection removes it.
            let Some(runtime) = runtime else { return };
            let target = self.target.clone();
            runtime.spawn(async move {
                // On the same connection first: its next command waits for
                // the server to finish with the cut-off transfer, so the
                // part file is there to remove.
                let mut connection = connection;
                let removed = !connection.broken
                    && matches!(tokio::time::timeout(Duration::from_secs(15), connection.ftp.rm(&part)).await, Ok(Ok(())));
                if removed {
                    connection.quit().await;
                } else {
                    drop(connection);
                    if let Ok(mut fresh) = target.connect().await {
                        // The server may still be closing the file.
                        for wait in [0, 1, 2] {
                            tokio::time::sleep(Duration::from_secs(wait)).await;
                            if matches!(reply(fresh.ftp.rm(&part)).await, Ok(())) {
                                break;
                            }
                        }
                        fresh.quit().await;
                    }
                }
                drop(permit);
            });
            return;
        }
        if self.in_flight || connection.broken {
            return;
        }
        let id = next_id();
        if let Some(slot) = pool().lock().unwrap().get_mut(&self.key) {
            slot.idle.push(Idle { id, connection, since: Instant::now() });
        }
        drop(permit);
        if let Some(runtime) = runtime {
            let key = self.key.clone();
            runtime.spawn(async move {
                tokio::time::sleep(IDLE_CLOSE).await;
                let idle = {
                    let mut pool = pool().lock().unwrap();
                    let Some(slot) = pool.get_mut(&key) else { return };
                    let Some(index) = slot.idle.iter().position(|idle| idle.id == id) else { return };
                    slot.idle.remove(index)
                };
                idle.connection.quit().await;
            });
        }
    }
}

// MARK: - Client

/// Where and how to connect.
#[derive(Debug, Clone, Default)]
pub struct ClientConfig {
    /// See `parse_endpoint`.
    pub endpoint: String,
    /// The base folder; see `normalize_folder`.
    pub folder: String,
    /// Empty is `anonymous`.
    pub user: String,
    pub secret: String,
    pub tls: TlsMode,
    /// The certificate trusted on first use (`SHA256:...`), FTPS only.
    pub cert_fingerprint: Option<String>,
}

/// What a connection needs, shared with the leases (which may have to
/// connect again to remove a part file).
struct Target {
    host: String,
    port: u16,
    user: String,
    secret: String,
    tls: TlsMode,
    cert_fingerprint: Option<String>,
    quirks: Quirks,
}

/// Ways to act like an older server, for the tests: `PASV` even where
/// `EPSV` is offered, `LIST` even where `MLSD` is.
#[derive(Debug, Clone, Copy, Default)]
struct Quirks {
    pasv_only: bool,
    no_mlst: bool,
}

impl Target {
    fn display_host(&self) -> String {
        display_host(&self.host, self.port, self.tls.default_port())
    }

    /// Connects, sets up TLS (FTPS), signs in and gets the connection
    /// ready: `FEAT`, `OPTS UTF8 ON`, `TYPE I`, `PWD`, the passive mode.
    async fn connect(&self) -> Result<Connection> {
        let display = self.display_host();
        let addresses = match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((self.host.as_str(), self.port))).await {
            Err(_) => return Err(Error::Timeout { host: display }),
            Ok(Err(_)) => return Err(Error::HostNotFound { host: display }),
            Ok(Ok(addresses)) => addresses.collect::<Vec<_>>(),
        };
        if addresses.is_empty() {
            return Err(Error::HostNotFound { host: display });
        }
        let mut last = Error::HostNotFound { host: display.clone() };
        let mut stream = None;
        for address in &addresses {
            match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
                Err(_) => last = Error::Timeout { host: display.clone() },
                Ok(Err(error)) if error.kind() == std::io::ErrorKind::ConnectionRefused => last = Error::Refused { host: display.clone() },
                Ok(Err(error)) if error.kind() == std::io::ErrorKind::TimedOut => last = Error::Timeout { host: display.clone() },
                Ok(Err(error)) => last = Error::Dropped(error.to_string()),
                Ok(Ok(connected)) => {
                    stream = Some(connected);
                    break;
                }
            }
        }
        let Some(stream) = stream else { return Err(last) };
        let _ = stream.set_nodelay(true);
        let peer = stream.peer_addr().map_err(|error| Error::Dropped(error.to_string()))?;

        let connector = match self.tls {
            TlsMode::None => None,
            _ => Some(Arc::new(tls::Connector::new(self.cert_fingerprint.as_deref()).map_err(Error::Tls)?)),
        };
        let shared = || tls::SharedConnector(connector.clone().expect("FTPS has a connector"));
        let certificate_error = |error: FtpError| -> Error {
            let seen = connector.as_ref().map(|tls| tls.seen.lock().unwrap().clone()).unwrap_or_default();
            match (seen.issue, seen.fingerprint) {
                (Some(issue), Some(fingerprint)) => match self.cert_fingerprint.as_deref().and_then(normalize_fingerprint) {
                    Some(stored) => Error::CertificateChanged { stored, seen: fingerprint, issue },
                    None => Error::CertificateUntrusted { seen: fingerprint, issue },
                },
                _ => match error {
                    FtpError::ConnectionError(error) if error.kind() == std::io::ErrorKind::TimedOut => Error::Timeout { host: display.clone() },
                    FtpError::ConnectionError(error) => Error::Dropped(error.to_string()),
                    FtpError::SecureError(message) => Error::Tls(message),
                    // The greeting, or `AUTH TLS` / `PBSZ` / `PROT P`, refused.
                    FtpError::UnexpectedResponse(response) => match reply_parts(&response) {
                        (421, _) => Error::TooManyConnections,
                        (_, _) if !matches!(self.tls, TlsMode::None) => Error::NoTls,
                        (code, message) => Error::ServerAnswered { code, message },
                    },
                    other => Error::Dropped(other.to_string()),
                },
            }
        };

        let mut ftp = match self.tls {
            TlsMode::Implicit => {
                let connected = reply(AsyncRustlsFtpStream::connect_secure_implicit_with_stream(stream, shared(), &self.host)).await.map_err(&certificate_error)?;
                let mut ftp = connected;
                // suppaftp sends neither for implicit TLS, and data in
                // clear isn't an option: a server that refuses them (rclone)
                // fails as one without FTPS.
                for command in ["PBSZ 0", "PROT P"] {
                    reply(ftp.custom_command(command, &[Status::CommandOk])).await.map_err(|error| match error {
                        FtpError::UnexpectedResponse(_) => Error::NoTls,
                        other => certificate_error(other),
                    })?;
                }
                ftp
            }
            TlsMode::Explicit => {
                let plain = reply(AsyncRustlsFtpStream::connect_with_stream(stream)).await.map_err(|error| match error {
                    FtpError::UnexpectedResponse(response) if reply_parts(&response).0 == 421 => Error::TooManyConnections,
                    FtpError::ConnectionError(error) if error.kind() == std::io::ErrorKind::TimedOut => Error::Timeout { host: display.clone() },
                    other => Error::Dropped(other.to_string()),
                })?;
                // `AUTH TLS`, the handshake, `PBSZ 0`, `PROT P`.
                reply(plain.into_secure(shared(), &self.host)).await.map_err(&certificate_error)?
            }
            TlsMode::None => reply(AsyncRustlsFtpStream::connect_with_stream(stream)).await.map_err(|error| match error {
                FtpError::UnexpectedResponse(response) if reply_parts(&response).0 == 421 => Error::TooManyConnections,
                FtpError::ConnectionError(error) if error.kind() == std::io::ErrorKind::TimedOut => Error::Timeout { host: display.clone() },
                other => Error::Dropped(other.to_string()),
            })?,
        };

        let passive = Arc::new(Mutex::new(PassiveAddress::default()));
        let record = passive.clone();
        ftp = ftp.passive_stream_builder(move |announced: SocketAddr| {
            let record = record.clone();
            Box::pin(async move {
                let used = passive_target(peer, announced);
                *record.lock().unwrap() = PassiveAddress { announced: Some(announced.to_string()), used: Some(used.to_string()), failed: false };
                let connected = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(used)).await {
                    Err(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "the data connection timed out")),
                    Ok(result) => result,
                };
                connected.map_err(|error| {
                    record.lock().unwrap().failed = true;
                    FtpError::ConnectionError(error)
                })
            }) as Pin<Box<dyn Future<Output = suppaftp::FtpResult<TcpStream>> + Send + Sync>>
        });

        let user = if self.user.is_empty() { "anonymous" } else { self.user.as_str() };
        reply(ftp.login(user, self.secret.as_str())).await.map_err(|error| match error {
            FtpError::UnexpectedResponse(response) => match reply_parts(&response) {
                (421, _) => Error::TooManyConnections,
                (530 | 332 | 430, _) => Error::AuthFailed,
                (code, message) => Error::ServerAnswered { code, message },
            },
            FtpError::ConnectionError(error) => io_error(error),
            other => Error::Dropped(other.to_string()),
        })?;

        // `FEAT` read here rather than with suppaftp's `feat()`, which
        // refuses an answer with a blank line in it (rclone sends one). Not
        // expecting 211 makes suppaftp read the whole multi-line answer.
        let mut features = match reply(ftp.custom_command("FEAT", &[Status::Help])).await {
            Ok(response) => ServerFeatures::from_feat_answer(&String::from_utf8_lossy(&response.body)),
            Err(FtpError::UnexpectedResponse(response)) if reply_parts(&response).0 == 211 => {
                ServerFeatures::from_feat_answer(&String::from_utf8_lossy(&response.body))
            }
            Err(FtpError::UnexpectedResponse(_)) | Err(FtpError::BadResponse) => ServerFeatures::default(),
            Err(FtpError::ConnectionError(error)) => return Err(io_error(error)),
            Err(other) => return Err(Error::Dropped(other.to_string())),
        };
        if self.quirks.no_mlst {
            features.mlst = false;
        }
        if self.quirks.pasv_only {
            features.epsv = false;
        }
        if features.utf8 {
            let _ = reply(ftp.custom_command("OPTS UTF8 ON", &[Status::CommandOk, Status::CommandNotImplemented])).await;
        }
        reply(ftp.transfer_type(FileType::Binary)).await.map_err(|error| Error::Dropped(error.to_string()))?;
        ftp.set_mode(if (peer.is_ipv6() && !self.quirks.pasv_only) || features.epsv { Mode::ExtendedPassive } else { Mode::Passive });
        let home = reply(ftp.pwd()).await.ok();
        Ok(Connection { ftp, home, features, passive, tls: connector, made_folders: HashSet::new(), broken: false })
    }
}

/// One FTP destination's connection settings and operations. Cheap to
/// make: connections come from the shared pool.
pub struct Client {
    target: Arc<Target>,
    /// See `normalize_folder`.
    base: String,
}

/// What a folder holds, as far as a listing goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_folder: bool,
    pub size: i64,
    /// Unix milliseconds.
    pub last_modified: Option<i64>,
}

/// A file's size and when it was last written (Unix milliseconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileInfo {
    pub size: i64,
    pub last_modified: Option<i64>,
}

/// What Test Connection found.
pub enum TestOutcome {
    /// Connected and signed in, with the folder there.
    Connected(Box<TestSession>),
    /// The certificate fails the system's check and isn't the stored one
    /// (`stored`, if there is one): nothing was sent, `USER` included. The
    /// app asks whether to trust `seen`; with it saved as the fingerprint,
    /// Test Connection again signs in.
    CertificateUntrusted { stored: Option<String>, seen: String, issue: CertificateIssue },
}

/// Test Connection's own connection, kept open while the app checks the
/// test file's public link; `finish` deletes the file and closes it.
pub struct TestSession {
    connection: Connection,
    /// "TLS 1.3" or "TLS 1.2" for FTPS, None for plain FTP ("Not encrypted").
    pub encryption: Option<String>,
    /// The server's certificate (FTPS): its fingerprint, and whether it was
    /// accepted as the stored one rather than by the system.
    pub certificate_fingerprint: Option<String>,
    pub certificate_pinned: bool,
    /// Whether the test file could be written.
    pub writable: bool,
    /// Why it couldn't, when it couldn't.
    pub write_error: Option<Error>,
    /// The test file's key under the folder.
    pub test_key: String,
    /// The addresses of the test upload's data connection.
    pub passive: Option<PassiveAddress>,
    test_path: String,
}

impl TestSession {
    /// Deletes the test file and closes the connection.
    pub async fn finish(mut self) {
        if self.writable {
            let _ = reply(self.connection.ftp.rm(&self.test_path)).await;
        }
        self.connection.quit().await;
    }
}

impl Client {
    /// Refuses a server or folder that can't be right before anything is sent.
    pub fn new(config: ClientConfig) -> Result<Self> {
        let (host, port) = parse_endpoint(&config.endpoint)?;
        let port = port.unwrap_or(config.tls.default_port());
        let base = normalize_folder(&config.folder)?;
        Ok(Self {
            target: Arc::new(Target {
                host,
                port,
                user: config.user.trim().to_string(),
                secret: config.secret,
                tls: config.tls,
                cert_fingerprint: config.cert_fingerprint.as_deref().and_then(normalize_fingerprint).filter(|_| config.tls != TlsMode::None),
                quirks: Quirks::default(),
            }),
            base,
        })
    }

    #[cfg(test)]
    fn with_quirks(mut self, quirks: Quirks) -> Self {
        Arc::get_mut(&mut self.target).expect("a new client").quirks = quirks;
        self
    }

    pub fn host(&self) -> &str {
        &self.target.host
    }

    pub fn port(&self) -> u16 {
        self.target.port
    }

    pub fn tls(&self) -> TlsMode {
        self.target.tls
    }

    /// The base folder (`normalize_folder`).
    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn display_host(&self) -> String {
        self.target.display_host()
    }

    /// Which pooled connections this client can use: same server, port,
    /// account, secret, TLS mode and trusted certificate.
    pub fn pool_key(&self) -> String {
        let target = &self.target;
        let mut hash = Sha256::new();
        for part in [
            target.host.as_str(),
            &target.port.to_string(),
            &target.user,
            &target.secret,
            &format!("{:?} {:?}", target.tls, target.quirks),
            target.cert_fingerprint.as_deref().unwrap_or_default(),
        ] {
            hash.update(part.as_bytes());
            hash.update([0]);
        }
        hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The path of `key` under the base folder.
    pub fn path(&self, key: &str) -> Result<String> {
        remote_path(&self.base, key)
    }

    /// A pooled connection, or a new one once there's room for it.
    async fn lease(&self) -> Result<Lease> {
        let key = self.pool_key();
        let permits = pool()
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_insert_with(|| Slot { permits: Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS)), idle: Vec::new() })
            .permits
            .clone();
        let permit = permits.acquire_owned().await.map_err(|error| Error::Other(error.to_string()))?;
        loop {
            let idle = pool().lock().unwrap().get_mut(&key).and_then(|slot| slot.idle.pop());
            let Some(mut idle) = idle else { break };
            if idle.since.elapsed() > NOOP_AFTER && !idle.connection.still_there().await {
                continue;
            }
            return Ok(Lease { connection: Some(idle.connection), permit: Some(permit), key, target: self.target.clone(), in_flight: false, part: None });
        }
        let connection = self.target.connect().await?;
        Ok(Lease { connection: Some(connection), permit: Some(permit), key, target: self.target.clone(), in_flight: false, part: None })
    }

    /// Runs `operation` on a connection, tried again on a new one after a
    /// network error, a dropped connection or a "try again" answer
    /// (`RETRY_DELAYS`).
    async fn run<T, F, Fut>(&self, operation: F) -> Result<T>
    where
        F: Fn(Lease) -> Fut,
        Fut: Future<Output = (Lease, Result<T>)>,
    {
        let mut attempt = 0;
        loop {
            let result = match self.lease().await {
                Ok(mut lease) => {
                    lease.in_flight = true;
                    let (mut lease, result) = operation(lease).await;
                    lease.in_flight = false;
                    if result.as_ref().is_err_and(Error::is_retryable) {
                        lease.connection().broken = true;
                    }
                    drop(lease);
                    result
                }
                Err(error) => Err(error),
            };
            match result {
                Err(error) if error.is_retryable() && attempt < RETRY_DELAYS.len() => {
                    tokio::time::sleep(RETRY_DELAYS[attempt]).await;
                    attempt += 1;
                }
                result => return result,
            }
        }
    }

    /// Connects afresh, signs in, looks at the folder and writes a test
    /// file. A certificate that fails the check and isn't the stored one is
    /// reported before signing in, and nothing else is tried.
    pub async fn test_connection(&self) -> Result<TestOutcome> {
        let mut connection = match self.target.connect().await {
            Ok(connection) => connection,
            Err(Error::CertificateUntrusted { seen, issue }) => return Ok(TestOutcome::CertificateUntrusted { stored: None, seen, issue }),
            Err(Error::CertificateChanged { stored, seen, issue }) => return Ok(TestOutcome::CertificateUntrusted { stored: Some(stored), seen, issue }),
            Err(error) => return Err(error),
        };
        let base = self.path("")?;
        match folder_exists(&mut connection, &base).await {
            Ok(true) => {}
            Ok(false) => {
                connection.quit().await;
                return Err(Error::FolderNotFound(base));
            }
            Err(error) => {
                connection.quit().await;
                return Err(error);
            }
        }
        let test_key = format!("_aktar_test_{}.txt", &uuid::Uuid::new_v4().to_string().to_uppercase()[..8]);
        let test_path = self.path(&test_key)?;
        let written = store(&mut connection, &mut None, &test_path, &mut &b"aktar connection test"[..], None, true).await;
        let passive = Some(connection.passive.lock().unwrap().clone()).filter(|passive| passive.used.is_some());
        let seen = connection.tls_seen();
        Ok(TestOutcome::Connected(Box::new(TestSession {
            encryption: seen.as_ref().and_then(|seen| seen.protocol.clone()),
            certificate_fingerprint: seen.as_ref().and_then(|seen| seen.fingerprint.clone()),
            certificate_pinned: seen.as_ref().is_some_and(|seen| seen.pinned),
            writable: written.is_ok(),
            write_error: written.err(),
            test_key,
            passive,
            test_path,
            connection,
        })))
    }

    /// Streams the local file to its part file, counting the bytes sent
    /// into `progress`, then renames it over the key, after making the
    /// folders it goes in. With `only_if_new`, a file already at the key is
    /// left alone (`Error::AlreadyExists`). Returns the file's size.
    pub async fn upload(&self, local: &Path, key: &str, progress: Option<Arc<dyn Progress>>, only_if_new: bool, cancel: Option<&CancelToken>) -> Result<u64> {
        let byte_size = tokio::fs::metadata(local).await.map_err(|error| Error::Local(error.to_string()))?.len();
        if let Some(progress) = &progress {
            progress.start(byte_size);
        }
        let remote = self.path(key)?;
        let base = self.base.clone();
        let upload = self.run(|mut lease| {
            let remote = remote.clone();
            let base = base.clone();
            let progress = progress.clone();
            async move {
                let result = async {
                    let connection = lease.connection();
                    if only_if_new && file_info(connection, &remote).await?.is_some() {
                        return Err(Error::AlreadyExists);
                    }
                    if let Some(progress) = &progress {
                        progress.start(byte_size);
                    }
                    make_parents(connection, &base, &remote).await?;
                    let mut file = tokio::fs::File::open(local).await.map_err(|error| Error::Local(error.to_string()))?;
                    let Lease { connection, part, .. } = &mut lease;
                    store(connection.as_mut().expect("a lease has its connection"), part, &remote, &mut file, progress.as_deref(), !only_if_new).await
                }
                .await;
                (lease, result)
            }
        });
        cancellable(cancel, upload).await?;
        Ok(byte_size)
    }

    /// A small file from memory (thumbnails, share pages).
    pub async fn put_bytes(&self, key: &str, data: &[u8]) -> Result<()> {
        let remote = self.path(key)?;
        let base = self.base.clone();
        self.run(|mut lease| {
            let remote = remote.clone();
            let base = base.clone();
            async move {
                let result = async {
                    make_parents(lease.connection(), &base, &remote).await?;
                    let Lease { connection, part, .. } = &mut lease;
                    store(connection.as_mut().expect("a lease has its connection"), part, &remote, &mut &data[..], None, true).await
                }
                .await;
                (lease, result)
            }
        })
        .await
    }

    /// A small file and when it was last written, or None when it's not
    /// there (or is a folder). Anything over `max_bytes` is refused.
    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>> {
        let remote = self.path(key)?;
        self.run(|mut lease| {
            let remote = remote.clone();
            async move {
                let result = async {
                    let connection = lease.connection();
                    let Some(info) = file_info(connection, &remote).await? else { return Ok(None) };
                    if info.size as u64 > max_bytes {
                        return Err(Error::TooLarge);
                    }
                    let mut data = Vec::new();
                    match retrieve(connection, &remote, &mut data, max_bytes).await {
                        Ok(true) => Ok(Some((data, info.last_modified))),
                        Ok(false) => Ok(None),
                        Err(error) => Err(error),
                    }
                }
                .await;
                (lease, result)
            }
        })
        .await
    }

    /// Downloads the file at `key` to `destination`, stopping past
    /// `max_bytes` (the partial file is removed). False when there's no
    /// such file.
    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64, cancel: Option<&CancelToken>) -> Result<bool> {
        let remote = self.path(key)?;
        let download = self.run(|mut lease| {
            let remote = remote.clone();
            async move {
                let result = async {
                    let connection = lease.connection();
                    let Some(info) = file_info(connection, &remote).await? else { return Ok(false) };
                    if info.size as u64 > max_bytes {
                        return Err(Error::TooLarge);
                    }
                    let mut file = tokio::fs::File::create(destination).await.map_err(|error| Error::Local(error.to_string()))?;
                    let result = retrieve(connection, &remote, &mut file, max_bytes).await;
                    let flushed = file.flush().await.map_err(|error| Error::Local(error.to_string()));
                    drop(file);
                    match result.and_then(|found| flushed.map(|()| found)) {
                        Ok(true) => Ok(true),
                        other => {
                            let _ = tokio::fs::remove_file(destination).await;
                            other
                        }
                    }
                }
                .await;
                (lease, result)
            }
        });
        let result = cancellable(cancel, download).await;
        if matches!(result, Err(Error::Cancelled)) {
            let _ = tokio::fs::remove_file(destination).await;
        }
        result
    }

    /// `DELE`; 550 counts as done. A folder (a key ending in "/") goes with
    /// `RMD` only when it's empty, and never the base folder itself.
    pub async fn delete(&self, key: &str) -> Result<()> {
        let remote = self.path(key)?;
        let is_folder = key.ends_with('/');
        if is_folder && remote == self.path("")? {
            return Ok(());
        }
        self.run(|mut lease| {
            let remote = remote.clone();
            async move {
                let result = async {
                    let connection = lease.connection();
                    if is_folder {
                        connection.made_folders.retain(|folder| !(folder == &remote || folder.starts_with(&format!("{remote}/"))));
                        match list_folder(connection, &remote).await {
                            Ok(entries) if !entries.is_empty() => return Ok(()),
                            Ok(_) => {}
                            Err(Error::FolderNotFound(_)) => return Ok(()),
                            Err(error) => return Err(error),
                        }
                        return match ftp!(connection, Ctx::Write, connection.ftp.rmdir(&remote)) {
                            Ok(()) => Ok(()),
                            Err(Error::PermissionDenied) if !folder_exists(connection, &remote).await? => Ok(()),
                            Err(error) => Err(error),
                        };
                    }
                    match ftp!(connection, Ctx::Read, connection.ftp.rm(&remote)) {
                        Ok(()) | Err(Error::FileNotFound) => Ok(()),
                        Err(error) => Err(error),
                    }
                }
                .await;
                (lease, result)
            }
        })
        .await
    }

    /// Size and modification time, or None when there's no file (a folder
    /// isn't one).
    pub async fn info(&self, key: &str) -> Result<Option<FileInfo>> {
        let remote = self.path(key)?;
        self.run(|mut lease| {
            let remote = remote.clone();
            async move {
                let result = file_info(lease.connection(), &remote).await;
                (lease, result)
            }
        })
        .await
    }

    /// The folders and files directly in the folder `prefix` (a folder
    /// key, see `folder_prefix`); `.`, `..` and part files are left out. A
    /// folder that isn't there is `Error::FolderNotFound`.
    pub async fn list(&self, prefix: &str) -> Result<Vec<Entry>> {
        let remote = self.path(&folder_prefix(prefix))?;
        self.run(|mut lease| {
            let remote = remote.clone();
            async move {
                let result = list_folder(lease.connection(), &remote).await;
                (lease, result)
            }
        })
        .await
    }

    /// Downloaded and uploaded again through the app (FTP has no
    /// server-side copy), through a local temporary file, with the same
    /// part-file rule.
    pub async fn copy(&self, source_key: &str, destination_key: &str) -> Result<()> {
        let source = self.path(source_key)?;
        let destination = self.path(destination_key)?;
        let base = self.base.clone();
        let temporary = std::env::temp_dir().join(format!("aktar-ftp-copy-{}", uuid::Uuid::new_v4().simple()));
        let result = self
            .run(|mut lease| {
                let source = source.clone();
                let destination = destination.clone();
                let base = base.clone();
                let temporary = temporary.clone();
                async move {
                    let result = async {
                        let connection = lease.connection();
                        let mut file = tokio::fs::File::create(&temporary).await.map_err(|error| Error::Local(error.to_string()))?;
                        if !retrieve(connection, &source, &mut file, u64::MAX).await? {
                            return Err(Error::FileNotFound);
                        }
                        file.flush().await.map_err(|error| Error::Local(error.to_string()))?;
                        drop(file);
                        make_parents(connection, &base, &destination).await?;
                        let mut file = tokio::fs::File::open(&temporary).await.map_err(|error| Error::Local(error.to_string()))?;
                        let Lease { connection, part, .. } = &mut lease;
                        store(connection.as_mut().expect("a lease has its connection"), part, &destination, &mut file, None, true).await
                    }
                    .await;
                    (lease, result)
                }
            })
            .await;
        let _ = tokio::fs::remove_file(&temporary).await;
        result
    }

    /// A move on the server (`RNFR` / `RNTO`, replacing what's at the
    /// target), after making the target's folders.
    pub async fn rename(&self, source_key: &str, destination_key: &str) -> Result<()> {
        let source = self.path(source_key)?;
        let destination = self.path(destination_key)?;
        let base = self.base.clone();
        self.run(|mut lease| {
            let source = source.clone();
            let destination = destination.clone();
            let base = base.clone();
            async move {
                let result = async {
                    let connection = lease.connection();
                    make_parents(connection, &base, &destination).await?;
                    replace(connection, &source, &destination, true).await
                }
                .await;
                (lease, result)
            }
        })
        .await
    }

    /// `MKD` of the folder and each one it's in.
    pub async fn create_folder(&self, prefix: &str) -> Result<()> {
        let prefix = folder_prefix(prefix);
        if prefix.is_empty() {
            return Ok(());
        }
        let remote = self.path(&prefix)?;
        let base = self.base.clone();
        self.run(|mut lease| {
            let remote = remote.clone();
            let base = base.clone();
            async move {
                let result = async {
                    let connection = lease.connection();
                    make_parents(connection, &base, &remote).await?;
                    make_folder(connection, &remote).await
                }
                .await;
                (lease, result)
            }
        })
        .await
    }
}

// MARK: - Operations on a connection

/// Whether `path` is a folder: `MLST` where the server has it, else `CWD`
/// there and back to the login folder.
async fn folder_exists(connection: &mut Connection, path: &str) -> Result<bool> {
    if connection.features.mlst {
        return match ftp!(connection, Ctx::Read, connection.ftp.mlst(Some(path))) {
            Ok(line) => Ok(listing::parse_facts(&line).is_some_and(|facts| facts.is_folder())),
            Err(Error::FileNotFound) => Ok(false),
            Err(error) => Err(error),
        };
    }
    let exists = match ftp!(connection, Ctx::Read, connection.ftp.cwd(path)) {
        Ok(()) => true,
        Err(Error::FileNotFound) => false,
        Err(error) => return Err(error),
    };
    go_home(connection).await?;
    Ok(exists)
}

/// Back to the login folder after a `CWD`, so relative paths mean what
/// they meant.
async fn go_home(connection: &mut Connection) -> Result<()> {
    let home = connection.home.clone().unwrap_or_else(|| "/".into());
    ftp!(connection, Ctx::Other, connection.ftp.cwd(&home))
}

/// Size and modification time of a file, None when it isn't there or is a
/// folder: `MLST` where the server has it, else `SIZE` and `MDTM`.
async fn file_info(connection: &mut Connection, path: &str) -> Result<Option<FileInfo>> {
    if path.ends_with('/') {
        return Ok(None);
    }
    if connection.features.mlst {
        return match ftp!(connection, Ctx::Read, connection.ftp.mlst(Some(path))) {
            Ok(line) => Ok(listing::parse_facts(&line)
                .filter(|facts| !facts.is_folder())
                .map(|facts| FileInfo { size: facts.size.unwrap_or(0), last_modified: facts.modified })),
            Err(Error::FileNotFound) => Ok(None),
            Err(error) => Err(error),
        };
    }
    let size = match ftp!(connection, Ctx::Read, connection.ftp.custom_command(format!("SIZE {path}"), &[Status::File])) {
        Ok(response) => listing::reply_text(&String::from_utf8_lossy(&response.body)).parse::<i64>().ok(),
        Err(Error::FileNotFound) => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(size) = size else { return Ok(None) };
    // A few servers (rclone) give folders a size of 0; others say 550.
    if size == 0 && folder_exists(connection, path).await? {
        return Ok(None);
    }
    let modified = match ftp!(connection, Ctx::Read, connection.ftp.custom_command(format!("MDTM {path}"), &[Status::File])) {
        Ok(response) => listing::parse_timeval(listing::reply_text(&String::from_utf8_lossy(&response.body))),
        Err(Error::FileNotFound) => return Ok(None),
        // A server without MDTM still has the file.
        Err(Error::ServerAnswered { .. }) => None,
        Err(error) => return Err(error),
    };
    Ok(Some(FileInfo { size, last_modified: modified }))
}

/// Unix milliseconds now, for `LIST` dates without a year.
fn now_millis() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
}

/// `MLSD` of the folder where the server has it, else `CWD` there, `LIST`
/// and back; `.`, `..` and part files are left out.
async fn list_folder(connection: &mut Connection, path: &str) -> Result<Vec<Entry>> {
    let entries: Vec<Entry> = if connection.features.mlst {
        let lines = ftp!(connection, Ctx::Folder(path), connection.ftp.mlsd(Some(path)))?;
        lines.iter().filter_map(|line| listing::mlsd_entry(line)).collect()
    } else {
        match ftp!(connection, Ctx::Folder(path), connection.ftp.cwd(path)) {
            Ok(()) => {}
            Err(error) => return Err(error),
        }
        let lines = ftp!(connection, Ctx::Folder(path), connection.ftp.list(None));
        go_home(connection).await?;
        let now = now_millis();
        lines?.iter().filter_map(|line| listing::list_entry(line, now)).collect()
    };
    Ok(entries.into_iter().filter(|entry| !entry.name.contains('/') && !is_part_file(&entry.name)).collect())
}

/// `MKD` for each folder `path` is in, below the base (which has to exist:
/// a missing one is "folder not found").
async fn make_parents(connection: &mut Connection, base: &str, path: &str) -> Result<()> {
    for folder in parent_folders(base, path) {
        make_folder(connection, &folder).await?;
    }
    Ok(())
}

/// One `MKD`, unless this connection made the folder already. A refused
/// one (550 / 521, often "it exists") is fine: a later `STOR` says what's
/// wrong.
async fn make_folder(connection: &mut Connection, folder: &str) -> Result<()> {
    if connection.made_folders.contains(folder) {
        return Ok(());
    }
    match ftp!(connection, Ctx::Write, connection.ftp.mkdir(folder)) {
        Ok(()) | Err(Error::PermissionDenied) => {}
        Err(Error::ServerAnswered { code: 521, .. }) => {}
        Err(error) => return Err(error),
    }
    connection.made_folders.insert(folder.to_string());
    Ok(())
}

/// What a failed `STOR` means when it says 550 / 553: the folder may not
/// be there at all.
async fn explain_store_error(connection: &mut Connection, path: &str, error: Error) -> Error {
    if error != Error::PermissionDenied || connection.broken {
        return error;
    }
    let folder = match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(index) => path[..index].to_string(),
        None => ".".to_string(),
    };
    match folder_exists(connection, &folder).await {
        Ok(false) => Error::FolderNotFound(folder),
        _ => error,
    }
}

/// Writes `source` to the part file next to `path` (`STOR`), then renames
/// it over `path`. `progress` counts the bytes as they go. `part` holds the
/// part file's path while it's on the server, for the lease to remove if
/// it's cut off; a failure removes it here.
async fn store<R: AsyncRead + Unpin>(
    connection: &mut Connection,
    part: &mut Option<String>,
    path: &str,
    source: &mut R,
    progress: Option<&dyn Progress>,
    overwrite: bool,
) -> Result<()> {
    let part_file = part_path(path);
    *part = Some(part_file.clone());
    let result = send(connection, &part_file, source, progress).await;
    let result = match result {
        Ok(()) => replace(connection, &part_file, path, overwrite).await,
        Err(error) => Err(explain_store_error(connection, path, error).await),
    };
    if result.is_err() && !connection.broken {
        let _ = reply(connection.ftp.rm(&part_file)).await;
        *part = None;
    } else if result.is_ok() {
        *part = None;
    }
    result
}

/// `STOR` of `source` to `path`, streamed, with each write allowed
/// `DATA_IDLE_TIMEOUT`.
async fn send<R: AsyncRead + Unpin>(connection: &mut Connection, path: &str, source: &mut R, progress: Option<&dyn Progress>) -> Result<()> {
    let mut stream = ftp!(connection, Ctx::Write, connection.ftp.put_with_stream(path))?;
    let mut buffer = vec![0u8; CHUNK];
    let written: Result<()> = async {
        loop {
            let read = source.read(&mut buffer).await.map_err(|error| Error::Local(error.to_string()))?;
            if read == 0 {
                return Ok(());
            }
            match tokio::time::timeout(DATA_IDLE_TIMEOUT, stream.write_all(&buffer[..read])).await {
                Err(_) => return Err(Error::ServerTimeout),
                Ok(Err(error)) => return Err(io_error(error)),
                Ok(Ok(())) => {}
            }
            if let Some(progress) = progress {
                progress.advance(read as u64);
            }
        }
    }
    .await;
    match written {
        Ok(()) => ftp!(connection, Ctx::Write, stream.finish()),
        Err(Error::Local(message)) => {
            drop(stream);
            Err(Error::Local(message))
        }
        Err(error) => {
            // The server's answer (552 for a full disk, say) says more than
            // the broken data connection.
            match tokio::time::timeout(Duration::from_secs(10), stream.finish()).await {
                Ok(Err(reply @ FtpError::UnexpectedResponse(_))) => Err(connection.fail(reply, Ctx::Write)),
                _ => {
                    connection.broken = true;
                    Err(error)
                }
            }
        }
    }
}

/// `RETR` of `path` into `sink`, stopping past `max_bytes`. False when
/// there's no such file.
async fn retrieve<W: tokio::io::AsyncWrite + Unpin>(connection: &mut Connection, path: &str, sink: &mut W, max_bytes: u64) -> Result<bool> {
    let mut stream = match ftp!(connection, Ctx::Read, connection.ftp.retr_as_stream(path)) {
        Ok(stream) => stream,
        Err(Error::FileNotFound) => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut buffer = vec![0u8; CHUNK];
    let mut received = 0u64;
    let read: Result<()> = async {
        loop {
            let read = match tokio::time::timeout(DATA_IDLE_TIMEOUT, stream.read(&mut buffer)).await {
                Err(_) => return Err(Error::ServerTimeout),
                Ok(Err(error)) => return Err(io_error(error)),
                Ok(Ok(read)) => read,
            };
            if read == 0 {
                return Ok(());
            }
            received += read as u64;
            if received > max_bytes {
                return Err(Error::TooLarge);
            }
            sink.write_all(&buffer[..read]).await.map_err(|error| Error::Local(error.to_string()))?;
        }
    }
    .await;
    match read {
        Ok(()) => ftp!(connection, Ctx::Read, stream.finish()).map(|()| true),
        Err(error) => {
            // Closing the data connection early: the server's 426 (or 226)
            // is read before the next command.
            drop(stream);
            if !matches!(error, Error::TooLarge | Error::Local(_)) {
                connection.broken = true;
            }
            Err(error)
        }
    }
}

/// Moves `from` over `to`. Servers that won't rename over an existing file
/// (IIS, some NAS boxes) get `DELE` of the target first when `overwrite`;
/// without it, a refused rename onto an existing file is
/// `Error::AlreadyExists`.
async fn replace(connection: &mut Connection, from: &str, to: &str, overwrite: bool) -> Result<()> {
    match ftp!(connection, Ctx::Write, connection.ftp.rename(from, to)) {
        Ok(()) => Ok(()),
        Err(error @ (Error::PermissionDenied | Error::ServerAnswered { .. })) => {
            if file_info(connection, to).await?.is_none() {
                return Err(error);
            }
            if !overwrite {
                return Err(Error::AlreadyExists);
            }
            match ftp!(connection, Ctx::Read, connection.ftp.rm(to)) {
                Ok(()) | Err(Error::FileNotFound) => {}
                Err(error) => return Err(error),
            }
            ftp!(connection, Ctx::Write, connection.ftp.rename(from, to))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
