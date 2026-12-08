//! Folder destinations (the Mac repo's docs/more-destinations.md, "Local
//! folder"): files are copied into a folder on this computer, such as one
//! a web server serves, a synced folder (OneDrive, Dropbox, Google Drive)
//! or a mounted NAS share.
//!
//! A file is copied to `<dir>/.<name>.aktar-part` first and renamed to its
//! name once it's all there, so a half-copied file never shows under its
//! name; "only if new" renames without replacing (`rename::rename_no_replace`).
//! Links are the Public Base URL with the key, or, without one, the file's
//! `file://` URL (`Capabilities::key_links` is false then).

mod rename;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::{probe, BucketListing, BucketObject, ConnectionResult, Progress, StorageError, UploadResult};
use crate::destinations::DestinationConfig;
use crate::output::resolve_public_url;
use crate::t;

pub use rename::rename_no_replace;

/// A recursive listing's page ends once it has this many files.
const RECURSIVE_PAGE_SIZE: usize = 1000;
const PART_SUFFIX: &str = ".aktar-part";

pub struct LocalProvider {
    config: DestinationConfig,
    root: PathBuf,
}

fn io_error(error: std::io::Error) -> StorageError {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => StorageError::Refused,
        std::io::ErrorKind::AlreadyExists => StorageError::AlreadyExists,
        std::io::ErrorKind::StorageFull => StorageError::OutOfSpace,
        _ => StorageError::Unknown(error.to_string()),
    }
}

/// Runs file work off the async threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, StorageError> + Send + 'static) -> Result<T, StorageError> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|error| StorageError::Unknown(error.to_string()))?
}

/// The folder's path as typed: absolute, or it can't be told apart from a
/// folder relative to wherever Aktar was started.
pub fn folder_path(endpoint: &str) -> Result<PathBuf, StorageError> {
    let trimmed = endpoint.trim();
    let path = PathBuf::from(trimmed);
    if trimmed.is_empty() || !path.is_absolute() {
        return Err(StorageError::Unknown(t!("Choose the folder, or enter its full path.")));
    }
    Ok(path)
}

/// Whether a destination folder is inside a watched folder or holds one:
/// Aktar would upload its own uploads again.
pub fn overlaps_watched_folder(folder: &Path, watched: &[PathBuf]) -> bool {
    let normalized = |path: &Path| -> PathBuf { std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()) };
    let folder = normalized(folder);
    watched.iter().map(|watched| normalized(watched)).any(|watched| folder.starts_with(&watched) || watched.starts_with(&folder))
}

/// The file a key names: each "/"-separated part under the folder. Parts
/// that would leave it ("..", ".", a drive or root, a "\" or ":" that
/// Windows reads as a separator or a stream) are refused.
fn relative_path(key: &str) -> Result<PathBuf, StorageError> {
    let refused = || StorageError::Unknown(t!("A name or path can’t have “.” or “..” as a folder or file name."));
    let mut path = PathBuf::new();
    for segment in key.split('/').filter(|segment| !segment.is_empty()) {
        if matches!(segment, "." | "..") || segment.contains(['\\', ':', '\0']) {
            return Err(refused());
        }
        path.push(segment);
    }
    if path.components().any(|component| !matches!(component, Component::Normal(_))) {
        return Err(refused());
    }
    Ok(path)
}

/// `.<name>.aktar-part` next to `target`.
fn part_path(target: &Path) -> PathBuf {
    let name = target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    target.with_file_name(format!(".{name}{PART_SUFFIX}"))
}

/// Copies `source` to `target` through a part file, counting into
/// `progress`; without `replace`, a file at `target` stays and the copy
/// fails with `AlreadyExists`. The part file goes on any failure.
fn write_through_part(source: &mut dyn Read, target: &Path, replace: bool, progress: Option<&Progress>) -> Result<u64, StorageError> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(io_error)?;
    }
    let part = part_path(target);
    let result = (|| {
        let mut out = std::fs::File::create(&part).map_err(io_error)?;
        let mut buffer = vec![0u8; 1 << 20];
        let mut written = 0u64;
        loop {
            let read = source.read(&mut buffer).map_err(io_error)?;
            if read == 0 {
                break;
            }
            out.write_all(&buffer[..read]).map_err(io_error)?;
            written += read as u64;
            if let Some(progress) = progress {
                progress.sent.fetch_add(read as u64, Ordering::Relaxed);
                progress.last_activity.store(crate::util::now_millis(), Ordering::Relaxed);
            }
        }
        out.sync_all().map_err(io_error)?;
        drop(out);
        if replace {
            std::fs::rename(&part, target).map_err(io_error)?;
        } else {
            rename_no_replace(&part, target).map_err(io_error)?;
        }
        Ok(written)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn modified_millis(metadata: &std::fs::Metadata) -> Option<i64> {
    let modified = metadata.modified().ok()?;
    let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// "" or "a/b/": a folder key with exactly one trailing "/".
fn folder_prefix(raw: &str) -> String {
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

/// The name a folder entry is listed under, or None for what isn't listed:
/// part files and other dot files. An iCloud placeholder
/// (`.<name>.icloud`) is listed as `<name>`.
fn listed_name(name: &str) -> Option<String> {
    if let Some(inner) = name.strip_prefix('.').and_then(|rest| rest.strip_suffix(".icloud")) {
        return (!inner.is_empty()).then(|| inner.to_string());
    }
    (!name.starts_with('.')).then(|| name.to_string())
}

impl LocalProvider {
    pub fn new(config: DestinationConfig) -> Result<Self, StorageError> {
        let root = folder_path(&config.endpoint)?;
        Ok(Self { config, root })
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    fn path(&self, key: &str) -> Result<PathBuf, StorageError> {
        Ok(self.root.join(relative_path(key)?))
    }

    /// The folder has to be there: a share that isn't mounted mustn't
    /// become an empty folder on the system drive.
    fn check_root(&self) -> Result<(), StorageError> {
        if self.root.is_dir() {
            Ok(())
        } else {
            Err(StorageError::RemoteFolderNotFound(self.root.display().to_string()))
        }
    }

    /// The link of the file at `key`: the Public Base URL with the key,
    /// or its `file://` URL.
    pub fn link(&self, key: &str) -> Result<String, StorageError> {
        if !self.config.public_base_url.trim().is_empty() {
            return Ok(resolve_public_url(&self.config.public_base_url, key));
        }
        let path = self.path(key)?;
        url::Url::from_file_path(&path).map(|url| url.to_string()).map_err(|()| StorageError::Unknown(path.display().to_string()))
    }

    /// The folder is there and writable (`.aktar-test` written and
    /// removed); with a Public Base URL, a test file is opened through it.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        self.check_root()?;
        let root = self.root.clone();
        let writable = blocking(move || {
            let test = root.join(".aktar-test");
            let written = std::fs::write(&test, b"aktar").is_ok();
            let _ = std::fs::remove_file(&test);
            Ok(written)
        })
        .await?;
        let mut public_link = None;
        if writable && !self.config.public_base_url.trim().is_empty() {
            let test_key = format!("_aktar_test_{}.txt", &uuid::Uuid::new_v4().to_string().to_uppercase()[..8]);
            self.put_bytes(&test_key, b"aktar connection test".to_vec(), "text/plain").await?;
            public_link = Some(probe(&resolve_public_url(&self.config.public_base_url, &test_key)).await);
            let _ = self.delete(&test_key).await;
        }
        Ok(ConnectionResult { bucket_reachable: true, writable, public_link, ..Default::default() })
    }

    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        _content_type: &str,
        progress: Arc<Progress>,
        only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        self.check_root()?;
        let target = self.path(object_key)?;
        let source = path.to_path_buf();
        let size = tokio::fs::metadata(&source).await.map_err(io_error)?.len();
        progress.start(size, 0);
        let counted = progress.clone();
        let written = blocking(move || {
            let mut file = std::fs::File::open(&source).map_err(io_error)?;
            write_through_part(&mut file, &target, !only_if_new, Some(&counted))
        })
        .await?;
        Ok(UploadResult {
            object_key: object_key.to_string(),
            public_url: self.link(object_key)?,
            byte_size: written as i64,
            deletion_url: None,
            thumbnail_url: None,
            remote: None,
        })
    }

    pub async fn put_bytes(&self, object_key: &str, data: Vec<u8>, _content_type: &str) -> Result<(), StorageError> {
        self.check_root()?;
        let target = self.path(object_key)?;
        blocking(move || write_through_part(&mut data.as_slice(), &target, true, None).map(|_| ())).await
    }

    pub async fn put_page(&self, object_key: &str, html: String) -> Result<(), StorageError> {
        self.put_bytes(object_key, html.into_bytes(), crate::share_page::CONTENT_TYPE).await
    }

    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, StorageError> {
        let path = self.path(key)?;
        blocking(move || {
            let metadata = match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => return Ok(None),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(io_error(error)),
            };
            if metadata.len() > max_bytes {
                return Err(StorageError::Unknown("The object is too large.".into()));
            }
            Ok(Some((std::fs::read(&path).map_err(io_error)?, modified_millis(&metadata))))
        })
        .await
    }

    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64) -> Result<bool, StorageError> {
        let (path, destination) = (self.path(key)?, destination.to_path_buf());
        blocking(move || {
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() && metadata.len() > max_bytes => Err(StorageError::Unknown("The object is too large.".into())),
                Ok(metadata) if metadata.is_file() => std::fs::copy(&path, &destination).map(|_| true).map_err(io_error),
                Ok(_) => Ok(false),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(io_error(error)),
            }
        })
        .await
    }

    /// Removes the file (one that isn't there counts as done); a folder
    /// key only when the folder is empty.
    pub async fn delete(&self, object_key: &str) -> Result<(), StorageError> {
        let path = self.path(object_key)?;
        let folder = object_key.ends_with('/');
        if path == self.root {
            return Ok(());
        }
        blocking(move || {
            let result = if folder { std::fs::remove_dir(&path) } else { std::fs::remove_file(&path) };
            match result {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                // Not empty: left as it is, as on WebDAV.
                Err(_) if folder => Ok(()),
                Err(error) => Err(io_error(error)),
            }
        })
        .await
    }

    pub async fn delete_many(&self, keys: &[String]) -> Result<(), StorageError> {
        for key in keys {
            self.delete(key).await?;
        }
        Ok(())
    }

    pub async fn object_exists(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.object_info(key).await?.is_some())
    }

    pub async fn object_info(&self, key: &str) -> Result<Option<BucketObject>, StorageError> {
        let path = self.path(key)?;
        let key = key.to_string();
        blocking(move || match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => Ok(Some(BucketObject { key, size: metadata.len() as i64, last_modified: modified_millis(&metadata), etag: None })),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(error)),
        })
        .await
    }

    /// The folder's folders and files, in one page. A folder that isn't
    /// there is empty, as on S3; only the destination's own folder missing
    /// is an error.
    pub async fn list(&self, prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        self.check_root()?;
        let prefix = folder_prefix(prefix);
        let path = self.path(&prefix)?;
        let listed_prefix = prefix.clone();
        let (folders, objects) = blocking(move || {
            let mut folders = Vec::new();
            let mut objects = Vec::new();
            let entries = match std::fs::read_dir(&path) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((folders, objects)),
                Err(error) => return Err(io_error(error)),
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(listed) = listed_name(&name) else { continue };
                let Ok(metadata) = entry.metadata() else { continue };
                if metadata.is_dir() {
                    folders.push(format!("{listed_prefix}{listed}/"));
                } else {
                    objects.push(BucketObject { key: format!("{listed_prefix}{listed}"), size: metadata.len() as i64, last_modified: modified_millis(&metadata), etag: None });
                }
            }
            folders.sort();
            objects.sort_by(|a: &BucketObject, b: &BucketObject| a.key.cmp(&b.key));
            Ok((folders, objects))
        })
        .await?;
        Ok(BucketListing { prefix, folders, objects, next_continuation_token: None })
    }

    /// Every file under `prefix`, a folder at a time, about a thousand
    /// files a page; the continuation token is the folders still to list.
    pub async fn list_recursively(&self, prefix: &str, continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        let prefix = folder_prefix(prefix);
        let mut pending: VecDeque<String> = match continuation_token {
            Some(token) => serde_json::from_str::<Vec<String>>(&token)
                .map_err(|_| StorageError::Unknown("The listing can't be continued.".into()))?
                .into_iter()
                .filter(|folder| folder.starts_with(&prefix))
                .collect(),
            None => VecDeque::from([prefix.clone()]),
        };
        let mut folders = Vec::new();
        let mut objects = Vec::new();
        while let Some(folder) = pending.pop_front() {
            let level = self.list(&folder, None).await?;
            objects.extend(level.objects);
            for child in level.folders {
                pending.push_back(child.clone());
                folders.push(child);
            }
            if objects.len() >= RECURSIVE_PAGE_SIZE {
                break;
            }
        }
        let next_continuation_token = (!pending.is_empty()).then(|| serde_json::to_string(&pending).unwrap_or_default());
        Ok(BucketListing { prefix, folders, objects, next_continuation_token })
    }

    /// A copy through a part file, replacing what's at the target.
    pub async fn copy(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        let (source, target) = (self.path(source_key)?, self.path(destination_key)?);
        blocking(move || {
            let mut file = std::fs::File::open(&source).map_err(io_error)?;
            write_through_part(&mut file, &target, true, None).map(|_| ())
        })
        .await
    }

    /// A rename, or a copy and delete when the target is on another
    /// volume (or the rename fails otherwise).
    pub async fn rename(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        let (source, target) = (self.path(source_key)?, self.path(destination_key)?);
        blocking(move || {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io_error)?;
            }
            if std::fs::rename(&source, &target).is_ok() {
                return Ok(());
            }
            let mut file = std::fs::File::open(&source).map_err(io_error)?;
            write_through_part(&mut file, &target, true, None)?;
            drop(file);
            std::fs::remove_file(&source).map_err(io_error)
        })
        .await
    }

    pub async fn create_folder(&self, prefix: &str) -> Result<(), StorageError> {
        self.check_root()?;
        let path = self.path(&folder_prefix(prefix))?;
        blocking(move || std::fs::create_dir_all(&path).map_err(io_error)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destinations::ProviderPreset;

    fn provider(root: &Path, public_base_url: &str) -> LocalProvider {
        let mut config: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "L", "name": "Folder", "preset": "localFolder", "endpoint": root.to_string_lossy(), "region": "", "bucket": "",
            "publicBaseURL": public_base_url, "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false,
        }))
        .unwrap();
        config.sanitize();
        assert_eq!(config.preset, ProviderPreset::LocalFolder);
        LocalProvider::new(config).unwrap()
    }

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("aktar-local-{}", crate::util::new_id()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn keys_stay_inside_the_folder() {
        assert_eq!(relative_path("a/b c.png").unwrap(), PathBuf::from("a").join("b c.png"));
        assert!(relative_path("a/../b").is_err());
        assert!(relative_path("./b").is_err());
        assert!(relative_path("a\\..\\b").is_err());
        assert!(relative_path("C:/x").is_err());
        assert!(folder_path("relative/folder").is_err());
        assert!(folder_path("").is_err());
    }

    #[test]
    fn lists_without_part_and_dot_files() {
        assert_eq!(listed_name("a.png").as_deref(), Some("a.png"));
        assert_eq!(listed_name(".a.png.aktar-part"), None);
        assert_eq!(listed_name(".DS_Store"), None);
        assert_eq!(listed_name(".photo.jpg.icloud").as_deref(), Some("photo.jpg"));
    }

    #[test]
    fn exclusive_rename_keeps_what_is_there() {
        let root = temp_root();
        let (part, target) = (root.join("part"), root.join("target"));
        std::fs::write(&part, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        let error = rename_no_replace(&part, &target).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        std::fs::remove_file(&target).unwrap();
        rename_no_replace(&part, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!part.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_watched_folders_in_either_direction() {
        let root = temp_root();
        let inner = root.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        assert!(overlaps_watched_folder(&inner, std::slice::from_ref(&root)));
        assert!(overlaps_watched_folder(&root, std::slice::from_ref(&inner)));
        assert!(!overlaps_watched_folder(&inner, &[root.join("other")]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn uploads_lists_moves_and_deletes() {
        let root = temp_root();
        let storage = provider(&root, "");
        let source = super::super::test_server::temp_file("in.txt", b"twelve bytes");
        let progress = Arc::new(Progress::default());
        let result = storage.upload(&source, "a/b c.txt", "text/plain", progress.clone(), false).await.unwrap();
        assert_eq!(progress.fraction(), Some(1.0));
        assert_eq!(std::fs::read(root.join("a").join("b c.txt")).unwrap(), b"twelve bytes");
        // No Public Base URL: the file:// URL.
        assert!(result.public_url.starts_with("file://") && result.public_url.ends_with("/a/b%20c.txt"), "{}", result.public_url);
        assert!(!storage.config().capabilities().key_links);
        // Only if new: the file there stays, and no part file is left.
        let refused = storage.upload(&source, "a/b c.txt", "text/plain", Arc::new(Progress::default()), true).await;
        assert!(matches!(refused, Err(StorageError::AlreadyExists)), "{refused:?}");
        std::fs::write(root.join("a").join(".hidden"), b"x").unwrap();
        let listing = storage.list("a/", None).await.unwrap();
        assert_eq!(listing.objects.iter().map(|object| object.key.as_str()).collect::<Vec<_>>(), ["a/b c.txt"]);
        assert_eq!(storage.list("", None).await.unwrap().folders, ["a/"]);
        assert_eq!(storage.object_info("a/b c.txt").await.unwrap().unwrap().size, 12);
        assert!(storage.rename("a/b c.txt", "d/e.txt").await.is_ok());
        assert!(!storage.object_exists("a/b c.txt").await.unwrap());
        storage.copy("d/e.txt", "d/f.txt").await.unwrap();
        let all = storage.list_recursively("", None).await.unwrap();
        assert_eq!(all.objects.len(), 2);
        assert_eq!(storage.get_small("d/f.txt", 100).await.unwrap().unwrap().0, b"twelve bytes");
        storage.delete("d/e.txt").await.unwrap();
        storage.delete("d/e.txt").await.unwrap();
        // A folder that isn't empty stays.
        storage.delete("d/").await.unwrap();
        assert!(root.join("d").join("f.txt").exists());
        let _ = std::fs::remove_dir_all(source.parent().unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn links_with_a_public_base_url_and_tests_the_folder() {
        let root = temp_root();
        let storage = provider(&root, "https://files.example.com/up");
        assert!(storage.config().capabilities().key_links && storage.config().capabilities().share_pages);
        assert_eq!(storage.link("a b.png").unwrap(), "https://files.example.com/up/a%20b.png");
        let plain = provider(&root, "");
        let result = plain.test_connection().await.unwrap();
        assert!(result.writable && result.public_link.is_none());
        assert!(!root.join(".aktar-test").exists());
        let missing = provider(&root.join("not-there"), "");
        assert!(matches!(missing.test_connection().await, Err(StorageError::RemoteFolderNotFound(_))));
        let _ = std::fs::remove_dir_all(&root);
    }
}
