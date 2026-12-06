//! The storage a destination's files go to, whatever kind it is
//! (docs/storage-backends.md and docs/more-destinations.md in the Mac
//! repo). Callers build one with `backend` instead of naming a provider, so
//! another kind only adds a variant here and its own module.
//!
//! An enum rather than a trait object: the methods are async, and a trait
//! with async methods can't be made into `dyn` without boxing every future.

use std::path::Path;
use std::sync::Arc;

use super::ftp::FtpProvider;
use super::github::GithubProvider;
use super::http::HttpUploaderProvider;
use super::immich::ImmichProvider;
use super::local::LocalProvider;
use super::nextcloud::NextcloudProvider;
use super::pcloud::PcloudProvider;
use super::scp::ScpProvider;
use super::{BucketListing, BucketObject, ConnectionResult, Progress, S3Provider, SftpProvider, StorageError, UploadResult, WebdavProvider};
use crate::credentials::StorageCredentials;
use crate::destinations::{DestinationConfig, ProviderPreset, StorageKind};
use crate::history::{RemoteIds, UploadRecord};
use crate::output::resolve_public_url;

pub enum Backend {
    S3(S3Provider),
    Webdav(WebdavProvider),
    Sftp(SftpProvider),
    /// A custom uploader: uploads only; everything by key is
    /// `StorageError::Unsupported` (`Capabilities::keys`).
    Http(HttpUploaderProvider),
    /// WebDAV with links from Nextcloud's share API. Boxed: it holds a
    /// WebDAV provider of its own.
    Nextcloud(Box<NextcloudProvider>),
    /// FTP and FTPS (crates/ftp-core).
    Ftp(FtpProvider),
    /// SCP (crates/sftp-core's `scp`): no listing, copying or renaming.
    Scp(ScpProvider),
    Github(GithubProvider),
    /// Like a custom uploader: no keys, deleted through its record.
    Immich(ImmichProvider),
    Pcloud(PcloudProvider),
    Local(LocalProvider),
}

/// A link the storage made for a file, and what it named it by.
#[derive(Debug, Clone, Default)]
pub struct Link {
    pub url: String,
    pub remote: Option<RemoteIds>,
}

/// The backend for `config`'s kind of storage. It can't fail for S3 (the
/// SDK checks the endpoint only when a request goes out); the other kinds
/// refuse settings that can't be right before anything is sent.
pub fn backend(config: &DestinationConfig, credentials: &StorageCredentials) -> Result<Backend, StorageError> {
    let (config, credentials) = (config.clone(), credentials.clone());
    if config.preset == ProviderPreset::Nextcloud {
        return Ok(Backend::Nextcloud(Box::new(NextcloudProvider::new(config, credentials)?)));
    }
    match config.kind() {
        StorageKind::S3 => Ok(Backend::S3(S3Provider::new(config, credentials))),
        StorageKind::Webdav => Ok(Backend::Webdav(WebdavProvider::new(config, credentials)?)),
        StorageKind::Sftp => Ok(Backend::Sftp(SftpProvider::new(config, credentials)?)),
        StorageKind::Http => Ok(Backend::Http(HttpUploaderProvider::new(config, credentials))),
        StorageKind::Github => Ok(Backend::Github(GithubProvider::new(config, credentials)?)),
        StorageKind::Immich => Ok(Backend::Immich(ImmichProvider::new(config, credentials)?)),
        StorageKind::Pcloud => Ok(Backend::Pcloud(PcloudProvider::new(config, credentials)?)),
        StorageKind::Local => Ok(Backend::Local(LocalProvider::new(config)?)),
        StorageKind::Ftp => Ok(Backend::Ftp(FtpProvider::new(config, credentials)?)),
        StorageKind::Scp => Ok(Backend::Scp(ScpProvider::new(config, credentials)?)),
    }
}

/// The same call on every kind that addresses files by key; a kind
/// without keys (a custom uploader, Immich) can't be asked.
macro_rules! keyed {
    ($self:expr, $provider:ident => $call:expr) => {
        match $self {
            Backend::S3($provider) => $call,
            Backend::Webdav($provider) => $call,
            Backend::Sftp($provider) => $call,
            Backend::Nextcloud($provider) => $call,
            Backend::Github($provider) => $call,
            Backend::Pcloud($provider) => $call,
            Backend::Local($provider) => $call,
            Backend::Ftp($provider) => $call,
            Backend::Scp($provider) => $call,
            Backend::Http(_) | Backend::Immich(_) => Err(StorageError::Unsupported),
        }
    };
}

impl Backend {
    pub fn config(&self) -> &DestinationConfig {
        match self {
            Backend::S3(provider) => provider.config(),
            Backend::Webdav(provider) => provider.config(),
            Backend::Sftp(provider) => provider.config(),
            Backend::Http(provider) => provider.config(),
            Backend::Nextcloud(provider) => provider.config(),
            Backend::Github(provider) => provider.config(),
            Backend::Immich(provider) => provider.config(),
            Backend::Pcloud(provider) => provider.config(),
            Backend::Local(provider) => provider.config(),
            Backend::Ftp(provider) => provider.config(),
            Backend::Scp(provider) => provider.config(),
        }
    }

    /// The S3 provider behind this backend, for what only S3 can do
    /// (presigned URLs, lifecycle rules, CORS, multipart sessions). Callers
    /// check the destination's capability for that first; this is None for
    /// any other kind either way.
    pub fn as_s3(&self) -> Option<&S3Provider> {
        match self {
            Backend::S3(provider) => Some(provider),
            _ => None,
        }
    }

    /// `as_s3` for an operation the destination's capability allows, as in
    /// `backend.s3_if(destination.capabilities().temporary_links)`: None
    /// when it doesn't.
    pub fn s3_if(&self, capability: bool) -> Option<&S3Provider> {
        if capability {
            self.as_s3()
        } else {
            None
        }
    }

    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        match self {
            Backend::S3(provider) => provider.test_connection().await,
            Backend::Webdav(provider) => provider.test_connection().await,
            Backend::Sftp(provider) => provider.test_connection().await,
            Backend::Http(provider) => provider.test_connection().await,
            Backend::Nextcloud(provider) => provider.test_connection().await,
            Backend::Github(provider) => provider.test_connection().await,
            Backend::Immich(provider) => provider.test_connection().await,
            Backend::Pcloud(provider) => provider.test_connection().await,
            Backend::Local(provider) => provider.test_connection().await,
            Backend::Ftp(provider) => provider.test_connection().await,
            Backend::Scp(provider) => provider.test_connection().await,
        }
    }

    /// Uploads a file in one request. With `only_if_new`, where the
    /// storage can (`Capabilities::conditional_writes`), nothing at the key
    /// is written over and `StorageError::AlreadyExists` says so.
    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        content_type: &str,
        progress: Arc<Progress>,
        only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        match self {
            Backend::S3(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Webdav(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Sftp(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Http(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Nextcloud(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Github(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Immich(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Pcloud(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Local(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Ftp(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
            Backend::Scp(provider) => provider.upload(path, object_key, content_type, progress, only_if_new).await,
        }
    }

    /// One small write from memory, such as a thumbnail.
    pub async fn put_bytes(&self, object_key: &str, data: Vec<u8>, content_type: &str) -> Result<(), StorageError> {
        keyed!(self, provider => provider.put_bytes(object_key, data, content_type).await)
    }

    /// A share page, which opens inline and is written again on Replace File.
    pub async fn put_page(&self, object_key: &str, html: String) -> Result<(), StorageError> {
        keyed!(self, provider => provider.put_page(object_key, html).await)
    }

    /// A small file and when it was last written, or None when it's not there.
    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, StorageError> {
        keyed!(self, provider => provider.get_small(key, max_bytes).await)
    }

    /// Downloads a file to `destination`; false when it's not there.
    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64) -> Result<bool, StorageError> {
        keyed!(self, provider => provider.download(key, destination, max_bytes).await)
    }

    pub async fn delete(&self, object_key: &str) -> Result<(), StorageError> {
        keyed!(self, provider => provider.delete(object_key).await)
    }

    pub async fn delete_many(&self, keys: &[String]) -> Result<(), StorageError> {
        keyed!(self, provider => provider.delete_many(keys).await)
    }

    pub async fn object_exists(&self, key: &str) -> Result<bool, StorageError> {
        keyed!(self, provider => provider.object_exists(key).await)
    }

    /// The file at exactly `key` (size, last written), or None.
    pub async fn object_info(&self, key: &str) -> Result<Option<BucketObject>, StorageError> {
        keyed!(self, provider => provider.object_info(key).await)
    }

    /// The size of the file at exactly `key`, or None when there's none.
    /// Watched folders check it before moving an uploaded original away.
    pub async fn object_size(&self, key: &str) -> Result<Option<i64>, StorageError> {
        Ok(self.object_info(key).await?.map(|object| object.size))
    }

    /// When the file at exactly `key` was last written (Unix milliseconds),
    /// or None when it's not there.
    pub async fn last_modified(&self, key: &str) -> Result<Option<i64>, StorageError> {
        Ok(self.object_info(key).await?.map(|object| object.last_modified.unwrap_or_default()))
    }

    /// One level under `prefix`: its folders and the files directly in it.
    pub async fn list(&self, prefix: &str, continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        keyed!(self, provider => provider.list(prefix, continuation_token).await)
    }

    /// Every key under `prefix`, however deep, a page at a time.
    pub async fn list_recursively(&self, prefix: &str, continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        keyed!(self, provider => provider.list_recursively(prefix, continuation_token).await)
    }

    pub async fn copy(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        keyed!(self, provider => provider.copy(source_key, destination_key).await)
    }

    /// Moves a file within the storage where it can do that by itself
    /// (SFTP's rename, a commit on GitHub, pCloud's renamefile, a local
    /// rename); false when it can't, and the caller copies and deletes
    /// instead.
    pub async fn rename(&self, source_key: &str, destination_key: &str) -> Result<bool, StorageError> {
        match self {
            Backend::Sftp(provider) => provider.rename(source_key, destination_key).await.map(|()| true),
            Backend::Github(provider) => provider.rename(source_key, destination_key).await.map(|()| true),
            Backend::Pcloud(provider) => provider.rename(source_key, destination_key).await.map(|()| true),
            Backend::Local(provider) => provider.rename(source_key, destination_key).await.map(|()| true),
            Backend::Ftp(provider) => provider.rename(source_key, destination_key).await.map(|()| true),
            Backend::S3(_) | Backend::Webdav(_) | Backend::Nextcloud(_) | Backend::Scp(_) => Ok(false),
            Backend::Http(_) | Backend::Immich(_) => Err(StorageError::Unsupported),
        }
    }

    pub async fn create_folder(&self, prefix: &str) -> Result<(), StorageError> {
        keyed!(self, provider => provider.create_folder(prefix).await)
    }

    /// The link a file at `key` is reached by, without a request: the
    /// public base URL with the key appended. Only right where the
    /// destination has `Capabilities::key_links`; elsewhere see `link`.
    pub fn public_url(&self, key: &str) -> String {
        resolve_public_url(&self.config().public_base_url, key)
    }

    /// The link of the file at `key`, made by the storage where it isn't
    /// the key's (a Nextcloud share, a pCloud public link, a local file's
    /// `file://` URL), else `public_url`.
    pub async fn link(&self, key: &str) -> Result<Link, StorageError> {
        match self {
            Backend::Nextcloud(provider) => provider.link(key).await,
            Backend::Pcloud(provider) => provider.link(key).await,
            Backend::Local(provider) => Ok(Link { url: provider.link(key)?, remote: None }),
            Backend::Http(_) | Backend::Immich(_) => Err(StorageError::Unsupported),
            _ => Ok(Link { url: self.public_url(key), remote: None }),
        }
    }

    /// Deletes an upload of a kind without keys, through what its record
    /// keeps: a custom uploader's deletion link, Immich's shared link and
    /// asset.
    pub async fn delete_record(&self, record: &UploadRecord) -> Result<(), StorageError> {
        match self {
            Backend::Http(provider) => match record.deletion_url.as_deref() {
                Some(deletion_url) => provider.delete_link(deletion_url).await,
                None => Err(StorageError::Unknown(crate::t!("The server gave no deletion link for this file, so Aktar can’t delete it."))),
            },
            Backend::Immich(provider) => provider.delete_upload(record.remote.as_ref()).await,
            _ => Err(StorageError::Unsupported),
        }
    }

    /// Before an upload of a kind with keys is deleted by key: what else
    /// the storage made for it goes first (a Nextcloud share, a pCloud
    /// public link). Nothing for the other kinds.
    pub async fn forget_links(&self, remote: Option<&RemoteIds>) -> Result<(), StorageError> {
        let Some(link_id) = remote.and_then(|remote| remote.link_id.as_deref()) else { return Ok(()) };
        match self {
            Backend::Nextcloud(provider) => provider.delete_share(link_id).await,
            Backend::Pcloud(provider) => provider.delete_public_link(link_id).await,
            _ => Ok(()),
        }
    }
}
