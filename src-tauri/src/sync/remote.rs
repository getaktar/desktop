//! The storage sync lives in, as the engine needs it: get, put (whole
//! files, never half of one where the storage allows), a conditional put
//! for `sync.json`, a recursive listing, delete. `BackendRemote` is a
//! destination's backend; the tests also use `MemoryRemote`, which can
//! fail and cut writes on purpose.

#![allow(async_fn_in_trait)]

use std::sync::Arc;
use std::time::Duration;

use crate::destinations::StorageKind;
use crate::storage::{Backend, Progress, StorageError};

/// A listed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub key: String,
    pub size: i64,
    pub last_modified: Option<i64>,
}

/// A failure of the storage; `offline` when the network is down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteError {
    pub message: String,
    pub retryable: bool,
}

impl RemoteError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), retryable: true }
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<StorageError> for RemoteError {
    fn from(error: StorageError) -> Self {
        let retryable = !matches!(error, StorageError::InvalidCredentials | StorageError::AccessDenied | StorageError::BucketNotFound(_) | StorageError::Unsupported);
        Self { message: error.to_string(), retryable }
    }
}

pub trait Remote {
    /// The file and when it was written, None when it isn't there.
    async fn get(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, RemoteError>;
    /// Writes the whole file, replacing what's there.
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<(), RemoteError>;
    /// Writes only if nothing is there: Some(false) when something was.
    /// None where the storage can't do that.
    async fn put_new(&self, key: &str, data: Vec<u8>) -> Result<Option<bool>, RemoteError>;
    /// Every file under `prefix`, however deep.
    async fn list(&self, prefix: &str) -> Result<Vec<Listed>, RemoteError>;
    async fn delete(&self, key: &str) -> Result<(), RemoteError>;
    async fn delete_many(&self, keys: &[String]) -> Result<(), RemoteError> {
        for key in keys {
            self.delete(key).await?;
        }
        Ok(())
    }
    /// How long to wait before reading back a `sync.json` written without
    /// a conditional write.
    fn settle(&self) -> Duration {
        Duration::from_secs(2)
    }
}

/// Whether a destination's kind can hold sync: it puts, gets, lists and
/// deletes by key.
pub fn eligible(destination: &crate::destinations::DestinationConfig) -> Result<(), &'static str> {
    let capabilities = destination.capabilities();
    match destination.kind() {
        StorageKind::S3 | StorageKind::Webdav | StorageKind::Sftp | StorageKind::Ftp | StorageKind::Local => {}
        StorageKind::Http | StorageKind::Immich | StorageKind::Github | StorageKind::Pcloud | StorageKind::Scp => {
            return Err(if !capabilities.keys { "read" } else { "list" });
        }
    }
    if !capabilities.list {
        return Err("list");
    }
    if !capabilities.keys || !capabilities.delete {
        return Err("read");
    }
    Ok(())
}

pub struct BackendRemote {
    backend: Backend,
    conditional: bool,
}

impl BackendRemote {
    pub fn new(backend: Backend) -> Self {
        let conditional = backend.config().capabilities().conditional_writes;
        Self { backend, conditional }
    }
}

impl Remote for BackendRemote {
    async fn get(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, RemoteError> {
        Ok(self.backend.get_small(key, max_bytes).await?)
    }

    async fn put(&self, key: &str, data: Vec<u8>) -> Result<(), RemoteError> {
        if let Backend::Webdav(provider) = &self.backend {
            // A temporary name in the same folder, then MOVE over the
            // real one.
            let (folder, name) = crate::bucket::split_key(key);
            let temporary = format!("{folder}.{name}.tmp-{}", crate::share_page::random_alphanumeric(8));
            provider.put_bytes(&temporary, data, "application/octet-stream").await?;
            if let Err(error) = provider.move_replacing(&temporary, key).await {
                let _ = provider.delete(&temporary).await;
                return Err(error.into());
            }
            return Ok(());
        }
        Ok(self.backend.put_bytes(key, data, "application/octet-stream").await?)
    }

    async fn put_new(&self, key: &str, data: Vec<u8>) -> Result<Option<bool>, RemoteError> {
        if !self.conditional {
            return Ok(None);
        }
        let file = tempfile_with(&data).map_err(|error| RemoteError::new(error.to_string()))?;
        let result = self.backend.upload(file.path(), key, "application/json", Arc::new(Progress::default()), true).await;
        match result {
            Ok(_) => Ok(Some(true)),
            Err(StorageError::AlreadyExists) => Ok(Some(false)),
            Err(error) => Err(error.into()),
        }
    }

    async fn list(&self, prefix: &str) -> Result<Vec<Listed>, RemoteError> {
        let mut listed = Vec::new();
        let mut token = None;
        loop {
            let page = self.backend.list_recursively(prefix, token).await?;
            listed.extend(page.objects.into_iter().filter(|object| !object.key.ends_with('/')).map(|object| Listed {
                key: object.key,
                size: object.size,
                last_modified: object.last_modified,
            }));
            match page.next_continuation_token {
                Some(next) => token = Some(next),
                None => break,
            }
        }
        Ok(listed)
    }

    async fn delete(&self, key: &str) -> Result<(), RemoteError> {
        Ok(self.backend.delete(key).await?)
    }

    async fn delete_many(&self, keys: &[String]) -> Result<(), RemoteError> {
        if keys.is_empty() {
            return Ok(());
        }
        Ok(self.backend.delete_many(keys).await?)
    }
}

/// No storage: for work that only touches the tables here.
pub struct MissingRemote;

impl Remote for MissingRemote {
    async fn get(&self, _key: &str, _max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, RemoteError> {
        Err(RemoteError::new("no storage"))
    }

    async fn put(&self, _key: &str, _data: Vec<u8>) -> Result<(), RemoteError> {
        Err(RemoteError::new("no storage"))
    }

    async fn put_new(&self, _key: &str, _data: Vec<u8>) -> Result<Option<bool>, RemoteError> {
        Err(RemoteError::new("no storage"))
    }

    async fn list(&self, _prefix: &str) -> Result<Vec<Listed>, RemoteError> {
        Err(RemoteError::new("no storage"))
    }

    async fn delete(&self, _key: &str) -> Result<(), RemoteError> {
        Err(RemoteError::new("no storage"))
    }
}

/// A file in the temporary folder that's deleted when dropped.
struct TemporaryFile(std::path::PathBuf);

impl TemporaryFile {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn tempfile_with(data: &[u8]) -> std::io::Result<TemporaryFile> {
    let path = std::env::temp_dir().join(format!("aktar-sync-{}.json", crate::util::new_id()));
    std::fs::write(&path, data)?;
    Ok(TemporaryFile(path))
}

/// Key -> (bytes, when written).
#[cfg(test)]
pub type MemoryFiles = std::collections::BTreeMap<String, (Vec<u8>, i64)>;

/// Storage in memory, for the tests: shared between "devices" by cloning,
/// with failures on demand.
#[cfg(test)]
#[derive(Clone, Default)]
pub struct MemoryRemote {
    pub files: Arc<std::sync::Mutex<MemoryFiles>>,
    /// Fail every request while set (offline).
    pub offline: Arc<std::sync::atomic::AtomicBool>,
    /// The next put stores only half the bytes, then fails (killed
    /// during a write).
    pub cut_next_put: Arc<std::sync::atomic::AtomicBool>,
    pub conditional: bool,
    pub clock: Arc<std::sync::atomic::AtomicI64>,
    pub requests: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl MemoryRemote {
    fn check(&self) -> Result<(), RemoteError> {
        self.requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.offline.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(RemoteError::new("offline"));
        }
        Ok(())
    }

    fn now(&self) -> i64 {
        self.clock.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn set_now(&self, now: i64) {
        self.clock.store(now, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn keys(&self) -> Vec<String> {
        self.files.lock().unwrap().keys().cloned().collect()
    }

    pub fn write_raw(&self, key: &str, data: Vec<u8>, at: i64) {
        self.files.lock().unwrap().insert(key.to_string(), (data, at));
    }

    pub fn read_raw(&self, key: &str) -> Option<Vec<u8>> {
        self.files.lock().unwrap().get(key).map(|(data, _)| data.clone())
    }
}

#[cfg(test)]
impl Remote for MemoryRemote {
    async fn get(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, RemoteError> {
        self.check()?;
        match self.files.lock().unwrap().get(key) {
            Some((data, _)) if data.len() as u64 > max_bytes => Err(RemoteError::new("too large")),
            Some((data, at)) => Ok(Some((data.clone(), Some(*at)))),
            None => Ok(None),
        }
    }

    async fn put(&self, key: &str, data: Vec<u8>) -> Result<(), RemoteError> {
        self.check()?;
        if self.cut_next_put.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let half = data[..data.len() / 2].to_vec();
            self.files.lock().unwrap().insert(key.to_string(), (half, self.now()));
            return Err(RemoteError::new("connection lost"));
        }
        self.files.lock().unwrap().insert(key.to_string(), (data, self.now()));
        Ok(())
    }

    async fn put_new(&self, key: &str, data: Vec<u8>) -> Result<Option<bool>, RemoteError> {
        if !self.conditional {
            return Ok(None);
        }
        self.check()?;
        let mut files = self.files.lock().unwrap();
        if files.contains_key(key) {
            return Ok(Some(false));
        }
        files.insert(key.to_string(), (data, self.now()));
        Ok(Some(true))
    }

    async fn list(&self, prefix: &str) -> Result<Vec<Listed>, RemoteError> {
        self.check()?;
        Ok(self
            .files
            .lock()
            .unwrap()
            .iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(key, (data, at))| Listed { key: key.clone(), size: data.len() as i64, last_modified: Some(*at) })
            .collect())
    }

    async fn delete(&self, key: &str) -> Result<(), RemoteError> {
        self.check()?;
        self.files.lock().unwrap().remove(key);
        Ok(())
    }

    fn settle(&self) -> Duration {
        Duration::ZERO
    }
}
