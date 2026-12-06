//! SCP destinations (more-destinations.md in the Mac repo, "SCP"): SSH
//! servers that offer `scp` but not the SFTP subsystem (older NAS boxes
//! and routers, `scponly`-style accounts, embedded systems).
//!
//! The SSH connection, the host key check, the sign-in and the pool are
//! the SFTP client's (`Client`): an SCP and an SFTP destination on the same
//! server and account share a connection. Files go up with the classic SCP
//! protocol (`scp -t`, which every `scp` binary still speaks on the server
//! side) and come down with its sink side (`scp -f`).
//!
//! Where the server runs a few POSIX shell commands (`commands`, found by
//! Test Connection's `rm` probe), files go to a part file moved over the
//! key with `mv`, delete is `rm`, exists / info is `stat` (else `ls -ln`)
//! and folders are made with `mkdir -p`. Without them a file is written in
//! place and can't be deleted or looked at (`Error::NoCommands`).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::{
    cancellable, fingerprint, folder_prefix, host_key_text, part_path, remote_path, CancelToken, Client, ClientConfig,
    Connection, Error, FileInfo, Progress, Result, CHUNK,
};

/// How long one command (or one step of the SCP protocol) may take.
const STEP_TIMEOUT: Duration = Duration::from_secs(60);

/// `'...'` for a POSIX shell: a `'` is written `'\''`.
pub fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// A path as SCP and the commands get it: the base folder's path for the
/// key, refusing names the protocol can't carry (a line break ends an SCP
/// record).
pub fn scp_path(base: &str, key: &str) -> Result<String> {
    if key.contains(['\n', '\r', '\0']) || base.contains(['\n', '\r', '\0']) {
        return Err(Error::InvalidName(key.to_string()));
    }
    remote_path(base, key)
}

/// The folder records and the file record of an upload of `key` (a path
/// under the folder `scp -t` was started in): `D0755 0 <name>` for each
/// folder it's in, `C0644 <size> <name>` for the file (named `file_name`,
/// which may be a part file's), and how many `E` records close the folders.
pub fn upload_records(key: &str, file_name: &str, size: u64) -> Result<(Vec<String>, String, usize)> {
    if key.contains(['\n', '\r', '\0']) || file_name.contains(['\n', '\r', '\0', '/']) || file_name.is_empty() {
        return Err(Error::InvalidName(key.to_string()));
    }
    let segments: Vec<&str> = key.split('/').filter(|segment| !segment.is_empty() && *segment != ".").collect();
    if segments.contains(&"..") || segments.is_empty() {
        return Err(Error::InvalidName(key.to_string()));
    }
    let folders: Vec<String> = segments[..segments.len() - 1].iter().map(|name| format!("D0755 0 {name}\n")).collect();
    let count = folders.len();
    Ok((folders, format!("C0644 {size} {file_name}\n"), count))
}

/// A `C` record from `scp -f`: mode, size and name.
pub fn parse_file_record(line: &str) -> Option<(u32, u64, String)> {
    let rest = line.strip_prefix('C')?.trim_end_matches('\n');
    let mut parts = rest.splitn(3, ' ');
    let mode = u32::from_str_radix(parts.next()?, 8).ok()?;
    let size = parts.next()?.parse::<u64>().ok()?;
    let name = parts.next()?.to_string();
    Some((mode, size, name))
}

/// What the server said to a command that didn't run: its shell can't
/// find it.
fn is_missing_command(status: Option<u32>, stderr: &str) -> bool {
    status == Some(127) || stderr.contains("command not found") || stderr.contains(": not found")
}

/// An exec channel, read message by message.
struct Exec {
    channel: Channel<Msg>,
    buffer: Vec<u8>,
    stderr: Vec<u8>,
    status: Option<u32>,
    closed: bool,
}

impl Exec {
    async fn start(connection: &Connection, command: &str) -> Result<Self> {
        let channel = tokio::time::timeout(STEP_TIMEOUT, connection.handle().channel_open_session())
            .await
            .map_err(|_| Error::ServerTimeout)?
            .map_err(|error| Error::Dropped(error.to_string()))?;
        channel.exec(true, command).await.map_err(|error| Error::Dropped(error.to_string()))?;
        Ok(Self { channel, buffer: Vec::new(), stderr: Vec::new(), status: None, closed: false })
    }

    /// One more message into the buffers; false once the channel is done.
    async fn pull(&mut self) -> Result<bool> {
        if self.closed {
            return Ok(false);
        }
        match tokio::time::timeout(STEP_TIMEOUT, self.channel.wait()).await {
            Err(_) => Err(Error::ServerTimeout),
            Ok(None) | Ok(Some(ChannelMsg::Close)) => {
                self.closed = true;
                Ok(false)
            }
            Ok(Some(ChannelMsg::Data { data })) => {
                self.buffer.extend_from_slice(&data);
                Ok(true)
            }
            Ok(Some(ChannelMsg::ExtendedData { data, .. })) => {
                self.stderr.extend_from_slice(&data);
                Ok(true)
            }
            Ok(Some(ChannelMsg::ExitStatus { exit_status })) => {
                self.status = Some(exit_status);
                Ok(true)
            }
            Ok(Some(ChannelMsg::Failure)) => {
                // The exec request itself was refused.
                self.status.get_or_insert(127);
                Ok(true)
            }
            Ok(Some(_)) => Ok(true),
        }
    }

    /// Everything until the channel closes.
    async fn finish(mut self) -> Result<(Option<u32>, Vec<u8>, String)> {
        let _ = self.channel.eof().await;
        while self.pull().await? {}
        Ok((self.status, self.buffer, String::from_utf8_lossy(&self.stderr).trim().to_string()))
    }

    async fn send(&self, data: &[u8]) -> Result<()> {
        match tokio::time::timeout(STEP_TIMEOUT, self.channel.data(data)).await {
            Err(_) => Err(Error::ServerTimeout),
            Ok(result) => result.map_err(|error| Error::Dropped(error.to_string())),
        }
    }

    /// `n` bytes of standard output, or None once the channel ended.
    async fn take(&mut self, n: usize) -> Result<Option<Vec<u8>>> {
        while self.buffer.len() < n {
            if !self.pull().await? {
                return Ok(None);
            }
        }
        Ok(Some(self.buffer.drain(..n).collect()))
    }

    /// A line of standard output, without its `\n`.
    async fn line(&mut self) -> Result<Option<String>> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                return Ok(Some(String::from_utf8_lossy(&line[..line.len() - 1]).into_owned()));
            }
            if !self.pull().await? {
                return Ok(None);
            }
        }
    }

    /// The other side's answer to a step: `\0` is fine, `\1` or `\2` and
    /// a line is its error, shown as it is.
    async fn ack(&mut self) -> Result<()> {
        let Some(byte) = self.take(1).await? else { return Err(self.ended()) };
        match byte[0] {
            0 => Ok(()),
            1 | 2 => {
                let message = self.line().await?.unwrap_or_default();
                Err(scp_message_error(&message))
            }
            other => {
                // Not the protocol: a shell's greeting or error text.
                let mut text = vec![other];
                if let Some(line) = self.line().await? {
                    text.extend_from_slice(line.as_bytes());
                }
                Err(Error::ScpAnswered(String::from_utf8_lossy(&text).trim().to_string()))
            }
        }
    }

    /// Why the channel ended before the protocol did.
    fn ended(&self) -> Error {
        let stderr = String::from_utf8_lossy(&self.stderr).trim().to_string();
        if is_missing_command(self.status, &stderr) {
            return Error::NoScp;
        }
        if stderr.is_empty() {
            Error::Dropped(format!("scp ended ({})", self.status.map(|status| status.to_string()).unwrap_or_else(|| "no status".into())))
        } else {
            scp_message_error(&stderr)
        }
    }
}

/// An error line from `scp` (or the shell), as an `Error`.
fn scp_message_error(message: &str) -> Error {
    let message = message.trim().trim_start_matches("scp: ").to_string();
    let lower = message.to_ascii_lowercase();
    if lower.contains("permission denied") {
        Error::PermissionDenied
    } else if lower.contains("no space") || lower.contains("quota") || lower.contains("disk full") {
        Error::OutOfSpace
    } else {
        Error::ScpAnswered(message)
    }
}

/// Runs a shell command; its status, standard output and error.
async fn command(connection: &Connection, line: &str) -> Result<(Option<u32>, Vec<u8>, String)> {
    let exec = Exec::start(connection, line).await?;
    exec.finish().await
}

/// `scp -r -d -t '<folder>'` with its first answer read. `-d` makes `scp`
/// check that the folder is one: without it a missing folder would become
/// the name of what's sent. An `scp` that doesn't know `-d` gets the
/// command without it.
async fn start_sink(connection: &Connection, folder: &str) -> Result<Exec> {
    let mut exec = Exec::start(connection, &format!("scp -r -d -t {}", shell_quote(folder))).await?;
    match exec.ack().await {
        Ok(()) => Ok(exec),
        Err(Error::ScpAnswered(message)) if mentions_bad_option(&message) => {
            let _ = exec.channel.close().await;
            let mut exec = Exec::start(connection, &format!("scp -r -t {}", shell_quote(folder))).await?;
            exec.ack().await?;
            Ok(exec)
        }
        Err(error) => {
            let _ = exec.channel.close().await;
            Err(error)
        }
    }
}

fn mentions_bad_option(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("illegal option") || lower.contains("unknown option") || lower.contains("invalid option") || lower.starts_with("usage")
}

/// Sends `source` (`size` bytes) as `file_name` at `key`'s place under the
/// folder: the folder records, the file, the closing records. Returns
/// once the server has the file.
async fn send_file<R: AsyncRead + Unpin>(
    connection: &Connection,
    folder: &str,
    key: &str,
    file_name: &str,
    source: &mut R,
    size: u64,
    progress: Option<&dyn Progress>,
) -> Result<()> {
    let (folders, file, closing) = upload_records(key, file_name, size)?;
    let mut exec = start_sink(connection, folder).await?;
    for record in &folders {
        exec.send(record.as_bytes()).await?;
        exec.ack().await?;
    }
    exec.send(file.as_bytes()).await?;
    exec.ack().await?;
    let mut buffer = vec![0u8; CHUNK];
    let mut sent = 0u64;
    while sent < size {
        let want = CHUNK.min((size - sent) as usize);
        let read = source.read(&mut buffer[..want]).await.map_err(|error| Error::Local(error.to_string()))?;
        if read == 0 {
            return Err(Error::Local("The file got shorter while it was sent.".into()));
        }
        exec.send(&buffer[..read]).await?;
        sent += read as u64;
        if let Some(progress) = progress {
            progress.advance(read as u64);
        }
    }
    exec.send(&[0]).await?;
    exec.ack().await?;
    for _ in 0..closing {
        exec.send(b"E\n").await?;
        exec.ack().await?;
    }
    let (status, _, stderr) = exec.finish().await?;
    match status {
        Some(0) | None => Ok(()),
        Some(_) if stderr.is_empty() => Ok(()),
        Some(_) => Err(scp_message_error(&stderr)),
    }
}

/// `scp -f '<path>'` into `sink`, refusing past `max_bytes`. False when
/// the file isn't there.
async fn receive_file<W: tokio::io::AsyncWrite + Unpin>(connection: &Connection, path: &str, sink: &mut W, max_bytes: u64) -> Result<bool> {
    let mut exec = Exec::start(connection, &format!("scp -f {}", shell_quote(path))).await?;
    exec.send(&[0]).await?;
    let record = loop {
        let Some(byte) = exec.take(1).await? else { return Err(exec.ended()) };
        match byte[0] {
            b'C' => break format!("C{}", exec.line().await?.unwrap_or_default()),
            // Times (`-p`), not asked for, but harmless.
            b'T' => {
                exec.line().await?;
                exec.send(&[0]).await?;
            }
            1 | 2 => {
                let message = exec.line().await?.unwrap_or_default();
                let lower = message.to_ascii_lowercase();
                let _ = exec.channel.close().await;
                if lower.contains("no such file") || lower.contains("not a regular file") || lower.contains("is a directory") {
                    return Ok(false);
                }
                return Err(scp_message_error(&message));
            }
            other => return Err(Error::ScpAnswered(format!("unexpected {other:#04x} from scp -f"))),
        }
    };
    let Some((_, size, _)) = parse_file_record(&record) else { return Err(Error::ScpAnswered(record)) };
    if size > max_bytes {
        let _ = exec.channel.close().await;
        return Err(Error::TooLarge);
    }
    exec.send(&[0]).await?;
    let mut left = size;
    while left > 0 {
        if exec.buffer.is_empty() && !exec.pull().await? {
            return Err(Error::Dropped("scp ended before the file did".into()));
        }
        let take = exec.buffer.len().min(left as usize);
        let chunk: Vec<u8> = exec.buffer.drain(..take).collect();
        sink.write_all(&chunk).await.map_err(|error| Error::Local(error.to_string()))?;
        left -= take as u64;
    }
    exec.ack().await?;
    exec.send(&[0]).await?;
    let _ = exec.finish().await;
    Ok(true)
}

/// `test -e`, `test -d`, then `stat -c '%s %Y'` (GNU, BusyBox), `stat -f
/// '%z %m'` (BSD, macOS) or the size from `ls -ln` (others): None when
/// there's no file (a folder isn't one).
async fn stat(connection: &Connection, path: &str) -> Result<Option<FileInfo>> {
    let quoted = shell_quote(path);
    let script = format!(
        "test -e {quoted} || test -L {quoted} || exit 3; test -d {quoted} && exit 4; stat -c '%s %Y' -- {quoted} 2>/dev/null || stat -f '%z %m' -- {quoted} 2>/dev/null || ls -ln -- {quoted}"
    );
    let (status, stdout, stderr) = command(connection, &script).await?;
    match status {
        Some(3 | 4) => return Ok(None),
        Some(0) => {}
        _ if is_missing_command(status, &stderr) => return Err(Error::NoCommands),
        _ => return Err(Error::ScpAnswered(stderr)),
    }
    let text = String::from_utf8_lossy(&stdout);
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() == 2 {
        if let (Ok(size), Ok(seconds)) = (words[0].parse::<i64>(), words[1].parse::<i64>()) {
            return Ok(Some(FileInfo { size, last_modified: Some(seconds * 1000) }));
        }
    }
    // `-rw-r--r-- 1 1000 1000 1234 Dec  6 10:15 name`: the size is the fifth.
    match words.get(4).and_then(|size| size.parse::<i64>().ok()) {
        Some(size) => Ok(Some(FileInfo { size, last_modified: None })),
        None => Err(Error::ScpAnswered(text.trim().to_string())),
    }
}

/// Runs a command that changes something; a non-zero status is an error.
async fn change(connection: &Connection, line: &str) -> Result<()> {
    let (status, _, stderr) = command(connection, line).await?;
    match status {
        Some(0) => Ok(()),
        _ if is_missing_command(status, &stderr) => Err(Error::NoCommands),
        _ => Err(scp_message_error(if stderr.is_empty() { "the command failed" } else { &stderr })),
    }
}

/// One SCP destination: the SFTP client's connection, host key and pool,
/// with SCP for files and shell commands where the server runs them.
pub struct ScpClient {
    client: Client,
    commands: bool,
}

/// What Test Connection found.
pub enum ScpTestOutcome {
    /// Connected and signed in, with `scp` running in the folder.
    Connected(Box<ScpTestSession>),
    /// The server shows another key than the stored one: nothing was sent.
    HostKeyChanged { stored: Option<String>, seen: Option<String> },
}

/// Test Connection's own connection, kept open while the app checks the
/// test file's public link; `finish` tries to delete it with `rm`, which
/// tells whether the server runs commands.
pub struct ScpTestSession {
    connection: Arc<Connection>,
    pub host_key: String,
    pub fingerprint: String,
    /// The server offers SFTP too (which can list and delete).
    pub sftp_offered: bool,
    /// Whether the test file could be written, and why not.
    pub writable: bool,
    pub write_error: Option<Error>,
    /// The test file's key under the folder, and its path on the server.
    pub test_key: String,
    pub test_path: String,
}

impl ScpTestSession {
    /// `rm -f -- '<test file>'`: true when it ran (the server runs
    /// commands; the test file is gone), false when it didn't (the test
    /// file stays). Closes the connection.
    pub async fn finish(self) -> bool {
        let commands = matches!(command(&self.connection, &format!("rm -f -- {}", shell_quote(&self.test_path))).await, Ok((Some(0), _, _)));
        self.connection.close().await;
        commands
    }
}

impl ScpClient {
    /// `commands`: the destination's `scpCommands` (Test Connection's
    /// finding; false when missing).
    pub fn new(config: ClientConfig, commands: bool) -> Result<Self> {
        Ok(Self { client: Client::new(config)?, commands })
    }

    /// See `Client::with_host_key_listener`.
    pub fn with_host_key_listener(mut self, listener: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.client = self.client.with_host_key_listener(listener);
        self
    }

    /// The SSH client underneath (host, port, base folder, pool key).
    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn commands(&self) -> bool {
        self.commands
    }

    /// The path of `key` under the base folder.
    pub fn path(&self, key: &str) -> Result<String> {
        scp_path(self.client.base(), key)
    }

    /// The folder `scp -t` starts in: the base, "." for the login folder.
    fn folder(&self) -> String {
        match self.client.base() {
            "" => ".".into(),
            base => base.to_string(),
        }
    }

    /// Connects afresh (shows the key), signs in, looks for SFTP, starts
    /// `scp -t` in the folder and writes a test file (in place: whether
    /// commands run isn't known yet). A server whose key isn't the stored
    /// one is reported before signing in.
    pub async fn test_connection(&self) -> Result<ScpTestOutcome> {
        let client = &self.client;
        let attempt = if client.has_unreadable_host_key() { Err(Error::HostKeyChanged { stored: None, seen: None }) } else { client.connect(client.stored_host_key.clone()).await };
        let connection = match attempt {
            Ok(connection) => Arc::new(connection),
            Err(Error::HostKeyChanged { seen, .. }) => {
                let shown = client.seen_key().await.map(|key| host_key_text(&key)).or(seen);
                return Ok(ScpTestOutcome::HostKeyChanged { stored: client.stored_host_key.as_ref().map(host_key_text), seen: shown });
            }
            Err(error) => return Err(error),
        };
        let sftp_offered = connection.offers_sftp().await;
        let folder = self.folder();
        match start_sink(&connection, &folder).await {
            Ok(exec) => {
                let _ = exec.finish().await;
            }
            Err(error) => {
                connection.close().await;
                return Err(match error {
                    Error::ScpAnswered(message) => {
                        let lower = message.to_ascii_lowercase();
                        if lower.contains("no such file") || lower.contains("not a directory") {
                            Error::FolderNotFound(folder)
                        } else {
                            Error::ScpFolderRefused(message)
                        }
                    }
                    other => other,
                });
            }
        }
        let test_key = format!("_aktar_test_{}.txt", &uuid::Uuid::new_v4().to_string().to_uppercase()[..8]);
        let test_path = self.path(&test_key)?;
        let content = b"aktar connection test";
        let written = send_file(&connection, &folder, &test_key, &test_key, &mut &content[..], content.len() as u64, None).await;
        Ok(ScpTestOutcome::Connected(Box::new(ScpTestSession {
            host_key: host_key_text(connection.host_key()),
            fingerprint: fingerprint(connection.host_key()),
            sftp_offered,
            writable: written.is_ok(),
            write_error: written.err(),
            test_key,
            test_path,
            connection,
        })))
    }

    /// Streams the local file to the key, counting the bytes sent into
    /// `progress`. With commands: through a part file moved over the key
    /// (`mv -f`; with `only_if_new`, `test -e` first and `mv` without
    /// `-f`), the part file removed on failure or cancel. Without: written
    /// in place, and `only_if_new` can't be checked (`Error::NoCommands`).
    /// Returns the file's size.
    pub async fn upload(&self, local: &Path, key: &str, progress: Option<Arc<dyn Progress>>, only_if_new: bool, cancel: Option<&CancelToken>) -> Result<u64> {
        let byte_size = tokio::fs::metadata(local).await.map_err(|error| Error::Local(error.to_string()))?.len();
        if let Some(progress) = &progress {
            progress.start(byte_size);
        }
        if only_if_new && !self.commands {
            return Err(Error::NoCommands);
        }
        let target = self.path(key)?;
        let upload = self.client.run(|connection| {
            let target = target.clone();
            let progress = progress.clone();
            async move {
                if let Some(progress) = &progress {
                    progress.start(byte_size);
                }
                let mut file = tokio::fs::File::open(local).await.map_err(|error| Error::Local(error.to_string()))?;
                self.put(&connection, key, &target, &mut file, byte_size, progress.as_deref(), only_if_new).await
            }
        });
        cancellable(cancel, upload).await?;
        Ok(byte_size)
    }

    /// One upload on a connection: in place, or through a part file.
    #[allow(clippy::too_many_arguments)]
    async fn put<R: AsyncRead + Unpin>(
        &self,
        connection: &Arc<Connection>,
        key: &str,
        target: &str,
        source: &mut R,
        size: u64,
        progress: Option<&dyn Progress>,
        only_if_new: bool,
    ) -> Result<()> {
        let folder = self.folder();
        let name = key.rsplit('/').find(|segment| !segment.is_empty()).unwrap_or(key);
        if !self.commands {
            return send_file(connection, &folder, key, name, source, size, progress).await;
        }
        if only_if_new && stat(connection, target).await?.is_some() {
            return Err(Error::AlreadyExists);
        }
        let part = part_path(target);
        let part_name = part.rsplit('/').next().unwrap_or(&part).to_string();
        let mut guard = PartRemover { connection: Some(connection.clone()), path: part.clone() };
        send_file(connection, &folder, key, &part_name, source, size, progress).await?;
        let moved = if only_if_new {
            change(connection, &format!("test -e {target_q} && exit 17; mv -- {part_q} {target_q}", target_q = shell_quote(target), part_q = shell_quote(&part))).await
        } else {
            change(connection, &format!("mv -f -- {} {}", shell_quote(&part), shell_quote(target))).await
        };
        match moved {
            Ok(()) => {
                guard.disarm();
                Ok(())
            }
            Err(error) => {
                // `exit 17`: something got there meanwhile.
                if only_if_new && stat(connection, target).await.ok().flatten().is_some() {
                    return Err(Error::AlreadyExists);
                }
                Err(error)
            }
        }
    }

    /// A small file from memory (thumbnails, share pages).
    pub async fn put_bytes(&self, key: &str, data: &[u8]) -> Result<()> {
        let target = self.path(key)?;
        self.client
            .run(|connection| {
                let target = target.clone();
                async move { self.put(&connection, key, &target, &mut &data[..], data.len() as u64, None, false).await }
            })
            .await
    }

    /// A small file, or None when it's not there. Anything over
    /// `max_bytes` is refused. (No modification time: `scp -f` without
    /// `-p` doesn't send it.)
    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<Vec<u8>>> {
        let path = self.path(key)?;
        self.client
            .run(|connection| {
                let path = path.clone();
                async move {
                    let mut data = Vec::new();
                    Ok(receive_file(&connection, &path, &mut data, max_bytes).await?.then_some(data))
                }
            })
            .await
    }

    /// Downloads the file at `key` to `destination`, refusing past
    /// `max_bytes` (the partial file is removed). False when there's no
    /// such file.
    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64, cancel: Option<&CancelToken>) -> Result<bool> {
        let path = self.path(key)?;
        let download = self.client.run(|connection| {
            let path = path.clone();
            async move {
                let mut file = tokio::fs::File::create(destination).await.map_err(|error| Error::Local(error.to_string()))?;
                let result = receive_file(&connection, &path, &mut file, max_bytes).await;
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
        });
        let result = cancellable(cancel, download).await;
        if matches!(result, Err(Error::Cancelled)) {
            let _ = tokio::fs::remove_file(destination).await;
        }
        result
    }

    /// `rm -f`, or for a folder key `rmdir` (only when empty; never the
    /// base folder). Without commands: `Error::NoCommands`.
    pub async fn delete(&self, key: &str) -> Result<()> {
        if !self.commands {
            return Err(Error::NoCommands);
        }
        let path = self.path(key)?;
        let is_folder = key.ends_with('/');
        if is_folder && path == self.path("")? {
            return Ok(());
        }
        self.client
            .run(|connection| {
                let path = path.clone();
                async move {
                    if is_folder {
                        // Not empty (or not there): left alone.
                        let _ = command(&connection, &format!("rmdir -- {}", shell_quote(&path))).await?;
                        return Ok(());
                    }
                    change(&connection, &format!("rm -f -- {}", shell_quote(&path))).await
                }
            })
            .await
    }

    /// Size and modification time (`stat`), or None when there's no file.
    /// Without commands: `Error::NoCommands`.
    pub async fn info(&self, key: &str) -> Result<Option<FileInfo>> {
        if !self.commands {
            return Err(Error::NoCommands);
        }
        let path = self.path(key)?;
        self.client
            .run(|connection| {
                let path = path.clone();
                async move { stat(&connection, &path).await }
            })
            .await
    }

    /// `mkdir -p` of the folder. Without commands: `Error::NoCommands`.
    pub async fn create_folder(&self, prefix: &str) -> Result<()> {
        if !self.commands {
            return Err(Error::NoCommands);
        }
        let prefix = folder_prefix(prefix);
        if prefix.is_empty() {
            return Ok(());
        }
        let path = self.path(&prefix)?;
        self.client
            .run(|connection| {
                let path = path.clone();
                async move { change(&connection, &format!("mkdir -p -- {}", shell_quote(&path))).await }
            })
            .await
    }
}

/// Removes a part file that never got moved (an upload that failed, or
/// was dropped when it was cancelled).
struct PartRemover {
    connection: Option<Arc<Connection>>,
    path: String,
}

impl PartRemover {
    fn disarm(&mut self) {
        self.connection = None;
    }
}

impl Drop for PartRemover {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let path = std::mem::take(&mut self.path);
        runtime.spawn(async move {
            // The server may still be writing it.
            for wait in [0, 1, 2] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                let _ = command(&connection, &format!("rm -f -- {}", shell_quote(&path))).await;
                if !matches!(stat(&connection, &path).await, Ok(Some(_))) {
                    break;
                }
            }
        });
    }
}
