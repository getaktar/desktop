//! The local API that companion tools (the Raycast extension) talk to. It's
//! off until the user turns it on in Settings > Integrations or approves a
//! connection request, listens on 127.0.0.1 only, and every request needs
//! a token: the Default one or a named one per client (`tokens`), all in
//! Credential Manager. Requests are written to the access log
//! (`access_log`). The protocol is the same
//! as the Mac app's, so the same extension works with both.

mod access_log;
mod capture_routes;
mod router;
mod server;
mod tokens;

pub(crate) use router::staged_name;
pub use access_log::Entry as AccessLogEntry;
pub use tokens::{Access, ApiToken, TokenInfo};

use std::path::Path;
use std::sync::Mutex;

use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use serde::Serialize;
use tauri::async_runtime::JoinHandle;

use crate::core::{events, SharedCore};
use crate::credentials;
use access_log::AccessLog;
use tokens::{Client, Tokens};

pub const API_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Status {
    Off,
    Starting,
    Running,
    Failed { message: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalApiState {
    pub enabled: bool,
    pub port: u16,
    /// The Default token, which Settings shows and copies as before.
    pub token: String,
    pub status: Status,
    /// Default first, without their secrets.
    pub tokens: Vec<TokenInfo>,
    pub keep_access_log: bool,
}

pub struct LocalApiService {
    status: Mutex<Status>,
    tokens: Mutex<Tokens>,
    server: Mutex<Option<JoinHandle<()>>>,
    access_log: AccessLog,
}

impl LocalApiService {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            status: Mutex::new(Status::Off),
            tokens: Mutex::new(Tokens::default()),
            server: Mutex::new(None),
            access_log: AccessLog::new(data_dir),
        }
    }

    /// The Default token: what the pairing flows hand out.
    pub fn token(&self) -> String {
        self.tokens.lock().unwrap().default.clone()
    }
}

/// For `credentials`, which reads the stored array.
pub fn decode_stored_tokens(data: &[u8]) -> Vec<ApiToken> {
    tokens::decode_stored(data)
}

pub fn state(core: &SharedCore) -> LocalApiState {
    let settings = core.settings.get();
    let tokens = core.local_api.tokens.lock().unwrap();
    LocalApiState {
        enabled: settings.local_api_enabled,
        port: settings.local_api_port,
        token: tokens.default.clone(),
        status: core.local_api.status.lock().unwrap().clone(),
        tokens: tokens.list(),
        keep_access_log: settings.keep_access_log,
    }
}

pub fn start(core: &SharedCore) {
    let named = credentials::load_api_tokens().unwrap_or_else(|error| {
        log::warn!("Could not read the local API tokens: {error}");
        Vec::new()
    });
    let default = credentials::load_api_token().unwrap_or_default();
    *core.local_api.tokens.lock().unwrap() = Tokens::new(default, named, core.settings.get().api_default_token_last_used);
    let trimmed = core.clone();
    std::thread::spawn(move || {
        if trimmed.settings.get().keep_access_log {
            trimmed.local_api.access_log.trim();
        } else {
            trimmed.local_api.access_log.clear();
        }
    });
    restart(core);
}

pub fn set_enabled(core: &SharedCore, enabled: bool) {
    if core.settings.get().local_api_enabled == enabled {
        return;
    }
    core.settings.update(|settings| settings.local_api_enabled = enabled);
    restart(core);
}

pub fn set_port(core: &SharedCore, port: u16) -> Result<(), String> {
    if port < 1024 {
        return Err(crate::t!("The port must be a number between 1024 and 65535."));
    }
    if core.settings.get().local_api_port != port {
        core.settings.update(|settings| settings.local_api_port = port);
        restart(core);
    }
    Ok(())
}

/// Replaces the Default token; anything connected with it has to
/// reconnect. Named tokens stay.
pub fn regenerate_token(core: &SharedCore) {
    let token = generate_token();
    credentials::save_api_token(&token);
    {
        let mut tokens = core.local_api.tokens.lock().unwrap();
        tokens.default = token;
        tokens.default_last_used = None;
    }
    core.settings.update(|settings| settings.api_default_token_last_used = None);
    core.notify(events::LOCAL_API_CHANGED);
}

/// Makes a named token and returns its secret, which is shown once and
/// never again. The stored list is read again first, so a list that
/// couldn't be read at launch is never written over.
pub fn create_token(core: &SharedCore, name: &str, access: Access) -> Result<String, String> {
    let stored = credentials::load_api_tokens().map_err(|error| error.to_string())?;
    let mut tokens = core.local_api.tokens.lock().unwrap();
    // Keep the uses noted since launch.
    let mut named: Vec<ApiToken> = stored
        .into_iter()
        .map(|token| tokens.named.iter().find(|known| known.id == token.id).cloned().unwrap_or(token))
        .collect();
    let name = tokens::check_name(name, &named)?;
    let secret = tokens::new_token();
    named.push(ApiToken {
        id: tokens::token_id(&secret),
        name,
        token: secret.clone(),
        access,
        created_at: crate::util::iso8601(crate::util::now_millis()),
        last_used_at: None,
    });
    credentials::save_api_tokens(&named).map_err(|error| error.to_string())?;
    tokens.named = named;
    drop(tokens);
    core.notify(events::LOCAL_API_CHANGED);
    Ok(secret)
}

/// Deletes a named token at once: requests already running with it finish,
/// later ones get 401.
pub fn revoke_token(core: &SharedCore, id: &str) -> Result<(), String> {
    let mut tokens = core.local_api.tokens.lock().unwrap();
    let named: Vec<ApiToken> = tokens.named.iter().filter(|token| token.id != id).cloned().collect();
    if named.len() == tokens.named.len() {
        return Ok(());
    }
    // Removed from memory first, so it stops working even if the store
    // can't be written.
    tokens.named = named.clone();
    drop(tokens);
    core.notify(events::LOCAL_API_CHANGED);
    credentials::save_api_tokens(&named).map_err(|error| error.to_string())
}

/// Notes the token's use; `lastUsedAt` is written at most once a minute.
fn touch(core: &SharedCore, client: &Client) {
    let mut tokens = core.local_api.tokens.lock().unwrap();
    if !tokens.touch(client, crate::util::now_millis()) {
        return;
    }
    if client.is_default {
        let last_used = tokens.default_last_used.clone();
        drop(tokens);
        core.settings.update(|settings| settings.api_default_token_last_used = last_used);
        return;
    }
    let named = tokens.named.clone();
    drop(tokens);
    std::thread::spawn(move || {
        if let Err(error) = credentials::save_api_tokens(&named) {
            log::debug!("Could not note a token's use: {error}");
        }
    });
}

/// Adds a request to the access log, unless the user turned it off.
fn log_access(core: &SharedCore, entry: access_log::Entry) {
    if core.settings.get().keep_access_log {
        core.local_api.access_log.append(&entry);
    }
}

pub fn access_log(core: &SharedCore) -> Vec<AccessLogEntry> {
    core.local_api.access_log.latest(access_log::SHOWN)
}

pub fn clear_access_log(core: &SharedCore) {
    core.local_api.access_log.clear();
}

pub fn access_log_path(core: &SharedCore) -> std::path::PathBuf {
    core.local_api.access_log.path().to_path_buf()
}

/// Keep an Access Log: off also deletes the file.
pub fn set_keep_access_log(core: &SharedCore, keep: bool) {
    core.settings.update(|settings| settings.keep_access_log = keep);
    if !keep {
        core.local_api.access_log.clear();
    }
    core.notify(events::LOCAL_API_CHANGED);
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn set_status(core: &SharedCore, status: Status) {
    *core.local_api.status.lock().unwrap() = status;
    core.notify(events::LOCAL_API_CHANGED);
}

fn restart(core: &SharedCore) {
    if let Some(server) = core.local_api.server.lock().unwrap().take() {
        server.abort();
    }
    let settings = core.settings.get();
    if !settings.local_api_enabled {
        set_status(core, Status::Off);
        return;
    }
    {
        let mut tokens = core.local_api.tokens.lock().unwrap();
        if tokens.default.is_empty() {
            tokens.default = generate_token();
            credentials::save_api_token(&tokens.default);
        }
    }
    set_status(core, Status::Starting);

    let port = settings.local_api_port;
    let server_core = core.clone();
    let handle = tauri::async_runtime::spawn(async move {
        // The previous listener is dropped when its task is aborted; give
        // the socket a moment to be released before binding the same port.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        match listen(port) {
            Ok(listener) => {
                set_status(&server_core, Status::Running);
                server::serve(listener, port, server_core).await;
            }
            Err(error) => set_status(&server_core, Status::Failed { message: bind_error_message(&error) }),
        }
    });
    *core.local_api.server.lock().unwrap() = Some(handle);
}

/// Binds 127.0.0.1:`port` for this process alone. Windows otherwise lets
/// another program bind the same address on top (SO_REUSEADDR), which could
/// then receive the requests, bearer token included.
fn listen(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};
        let enabled: i32 = 1;
        let result = unsafe {
            setsockopt(
                socket.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                (&enabled as *const i32).cast(),
                std::mem::size_of::<i32>() as i32,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    // On Linux and macOS SO_REUSEADDR only lets a new listener take a port
    // whose old connections are still in TIME_WAIT (reopening the app within
    // a minute of a request); it never lets two listeners share it.
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(std::net::SocketAddr::from(([127, 0, 0, 1], port)))?;
    socket.listen(128)
}

fn bind_error_message(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        // WSAEACCES: Hyper-V, WSL, or Docker reserved a range of ports that
        // includes this one ("netsh int ipv4 show excludedportrange").
        Some(10013) => crate::t!("Windows has reserved this port for another feature. Pick a different port."),
        // WSAEADDRINUSE
        Some(10048) => crate::t!("Another app is already using this port. Pick a different port."),
        _ => error.to_string(),
    }
}
