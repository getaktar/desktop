//! FTP and FTPS destinations (the Mac repo's docs/more-destinations.md,
//! "FTP and FTPS"): any FTP server, with a web server serving the same
//! folder for links.
//!
//! The FTP work is `aktar_ftp_core` (crates/ftp-core, shared with the Mac
//! app): paths, TLS trust, the connection pool, part files and retries.
//! This is the desktop's side of it: destinations and credentials in,
//! `StorageError`s (in the app's words) and bucket listings out.
//!
//! An FTPS server's certificate is checked against the system; one that
//! fails is trusted on first use like an SSH host key, but only through
//! Test Connection (uploads never trust a certificate on their own): the
//! result carries the certificate's fingerprint, and saving the form keeps
//! it as `tlsCertFingerprint`.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use aktar_ftp_core as core;
use core::{Client, ClientConfig, TestOutcome, TlsMode};

use super::{probe, BucketListing, BucketObject, ConnectionResult, Progress, StorageError, UploadResult};
use crate::credentials::StorageCredentials;
use crate::destinations::{DestinationConfig, FtpsMode, ProviderPreset};
use crate::output::resolve_public_url;
use crate::t;

/// A recursive listing's page ends once it has this many files.
const RECURSIVE_PAGE_SIZE: usize = 1000;

/// The TLS a destination asks for: none for `ftp`, explicit or implicit
/// for `ftps`.
pub fn tls_mode(config: &DestinationConfig) -> TlsMode {
    match (config.preset, config.ftps_mode.unwrap_or_default()) {
        (ProviderPreset::Ftps, FtpsMode::Implicit) => TlsMode::Implicit,
        (ProviderPreset::Ftps, FtpsMode::Explicit) => TlsMode::Explicit,
        _ => TlsMode::None,
    }
}

/// The core's error in the app's words.
fn storage_error(error: core::Error) -> StorageError {
    use core::Error as E;
    let retryable = error.is_retryable();
    match error {
        E::InvalidEndpoint => StorageError::Unknown(t!("Enter the server as a host name, such as files.example.com or files.example.com:2222.")),
        E::FolderHasParent => StorageError::Unknown(t!("The folder can’t contain “..”.")),
        E::InvalidName(key) => StorageError::Unknown(t!("This name can’t be used on an FTP server: {0}", key)),
        E::AuthFailed => StorageError::InvalidLogin,
        E::TooManyConnections => StorageError::Connection(t!("Too many connections to this server. Try again in a moment.")),
        E::NoTls => StorageError::Unknown(t!("This server doesn’t offer FTPS. Use FTP, or turn on TLS on the server.")),
        E::CertificateUntrusted { .. } => StorageError::Unknown(t!("The server’s certificate isn’t trusted. Run Test Connection to review it.")),
        E::CertificateChanged { seen, .. } => {
            StorageError::Unknown(t!("The server’s certificate has changed ({0}). If you expected this, run Test Connection again and save.", seen))
        }
        E::Tls(message) => StorageError::Connection(message),
        E::PermissionDenied => StorageError::Unknown(t!("Not allowed to write here.")),
        E::FolderNotFound(path) => StorageError::RemoteFolderNotFound(path),
        E::FileNotFound => StorageError::Unknown(t!("The file isn’t on the server.")),
        E::Refused { host } => StorageError::Unreachable(t!("{0} refused the connection. Check the server and port.", host)),
        E::Timeout { host } => StorageError::Unreachable(t!("{0} didn’t answer in time.", host)),
        E::HostNotFound { host } => StorageError::Unreachable(t!("{0} couldn’t be found. Check the server name.", host)),
        E::DataConnection { .. } => {
            StorageError::Connection(t!("The server couldn’t open a data connection. Check that passive mode is allowed through its firewall."))
        }
        E::Dropped(message) => StorageError::Connection(message),
        E::ServerTimeout => StorageError::Connection(t!("The server didn’t answer in time.")),
        E::OutOfSpace => StorageError::OutOfSpace,
        // 421, 425, 426, 450, 451: the server's "try again".
        E::ServerAnswered { code, message } if retryable => StorageError::Server(t!("The server answered: {0}", format!("{code} {message}"))),
        E::ServerAnswered { code, message } => StorageError::Unknown(t!("The server answered: {0}", format!("{code} {message}"))),
        E::TooLarge => StorageError::Unknown("The object is too large.".into()),
        E::AlreadyExists => StorageError::AlreadyExists,
        E::Cancelled => StorageError::Unknown("Cancelled.".into()),
        E::Local(message) | E::Other(message) => StorageError::Unknown(message),
    }
}

/// During an upload, a connection failure is an interrupted upload.
fn as_upload_error(error: StorageError) -> StorageError {
    match error {
        StorageError::Connection(message) => StorageError::Network(message),
        other => other,
    }
}

/// Counts an upload's bytes into the app's `Progress`.
struct ProgressSink(Arc<Progress>);

impl core::Progress for ProgressSink {
    fn start(&self, total: u64) {
        self.0.start(total, 0);
    }

    fn advance(&self, bytes: u64) {
        self.0.sent.fetch_add(bytes, Ordering::Relaxed);
        self.0.last_activity.store(crate::util::now_millis(), Ordering::Relaxed);
    }
}

pub struct FtpProvider {
    config: DestinationConfig,
    client: Client,
}

impl FtpProvider {
    /// Refuses a server or folder that can't be right before anything is sent.
    pub fn new(config: DestinationConfig, credentials: StorageCredentials) -> Result<Self, StorageError> {
        let client = Client::new(ClientConfig {
            endpoint: config.endpoint.clone(),
            folder: config.bucket.clone(),
            user: credentials.access_key_id,
            secret: credentials.secret_access_key,
            tls: tls_mode(&config),
            cert_fingerprint: config.tls_cert_fingerprint.clone(),
        })
        .map_err(storage_error)?;
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    /// Connects (showing the encryption, and for FTPS the certificate or
    /// the question whether to trust it), signs in, checks the folder,
    /// then the test upload, public link check and delete.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        match self.client.test_connection().await.map_err(storage_error)? {
            TestOutcome::CertificateUntrusted { stored, seen, issue } => {
                let mut notes = Vec::new();
                match &stored {
                    Some(stored) => notes.push(t!("The server’s certificate has changed. Saved: {0}. Now: {1}.", stored, seen.clone())),
                    None => notes.push(t!("The server’s certificate isn’t trusted by this device ({0}). Trust it?", seen.clone())),
                }
                notes.push(issue.to_string());
                Ok(ConnectionResult {
                    bucket_reachable: false,
                    writable: false,
                    notes,
                    tls_cert_fingerprint: Some(seen),
                    previous_tls_cert_fingerprint: stored,
                    ..Default::default()
                })
            }
            TestOutcome::Connected(session) => {
                let mut notes = vec![match &session.encryption {
                    Some(protocol) => t!("Encrypted ({0})", protocol),
                    None => t!("Not encrypted"),
                }];
                if let Some(fingerprint) = &session.certificate_fingerprint {
                    notes.push(t!("Server certificate: {0}", fingerprint));
                }
                if let Some(passive) = session.passive.as_ref().filter(|passive| passive.failed) {
                    notes.push(t!(
                        "Passive mode: the server announced {0}, Aktar connected to {1}.",
                        passive.announced.clone().unwrap_or_else(|| "?".into()),
                        passive.used.clone().unwrap_or_else(|| "?".into())
                    ));
                }
                let mut public_link = None;
                if session.writable && !self.config.public_base_url.trim().is_empty() {
                    public_link = Some(probe(&resolve_public_url(&self.config.public_base_url, &session.test_key)).await);
                }
                // Only a refused write makes the account read-only; any
                // other failure is the test's error.
                if let Some(error) = session.write_error.as_ref().filter(|error| !matches!(error, core::Error::PermissionDenied)) {
                    let error = storage_error(error.clone());
                    session.finish().await;
                    return Err(error);
                }
                let result = ConnectionResult {
                    bucket_reachable: true,
                    writable: session.writable,
                    public_link,
                    notes,
                    // Kept only for a certificate the system doesn't trust:
                    // one that passes needs no pin.
                    tls_cert_fingerprint: session.certificate_fingerprint.clone().filter(|_| session.certificate_pinned),
                    ..Default::default()
                };
                session.finish().await;
                Ok(result)
            }
        }
    }

    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        _content_type: &str,
        progress: Arc<Progress>,
        only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        let sink: Arc<dyn core::Progress> = Arc::new(ProgressSink(progress.clone()));
        let byte_size = self.client.upload(path, object_key, Some(sink), only_if_new, None).await.map_err(|error| as_upload_error(storage_error(error)))?;
        progress.sent.store(byte_size, Ordering::Relaxed);
        Ok(UploadResult {
            object_key: object_key.to_string(),
            public_url: resolve_public_url(&self.config.public_base_url, object_key),
            byte_size: byte_size as i64,
            deletion_url: None,
            thumbnail_url: None,
            remote: None,
        })
    }

    pub async fn put_bytes(&self, object_key: &str, data: Vec<u8>, _content_type: &str) -> Result<(), StorageError> {
        self.client.put_bytes(object_key, &data).await.map_err(storage_error)
    }

    pub async fn put_page(&self, object_key: &str, html: String) -> Result<(), StorageError> {
        self.put_bytes(object_key, html.into_bytes(), crate::share_page::CONTENT_TYPE).await
    }

    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, StorageError> {
        self.client.get_small(key, max_bytes).await.map_err(storage_error)
    }

    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64) -> Result<bool, StorageError> {
        self.client.download(key, destination, max_bytes, None).await.map_err(storage_error)
    }

    pub async fn delete(&self, object_key: &str) -> Result<(), StorageError> {
        self.client.delete(object_key).await.map_err(storage_error)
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
        let info = self.client.info(key).await.map_err(storage_error)?;
        Ok(info.map(|info| BucketObject { key: key.to_string(), size: info.size, last_modified: info.last_modified, etag: None }))
    }

    /// The folders and files directly in the folder, in one page; part
    /// files left out by the core. A folder that isn't there is empty.
    pub async fn list(&self, prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        let prefix = core::folder_prefix(prefix);
        let entries = match self.client.list(&prefix).await.map_err(storage_error) {
            Ok(entries) => entries,
            Err(StorageError::RemoteFolderNotFound(_)) if !prefix.is_empty() => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(listing(prefix, entries))
    }

    pub async fn list_recursively(&self, prefix: &str, continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        let prefix = core::folder_prefix(prefix);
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

    pub async fn copy(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        self.client.copy(source_key, destination_key).await.map_err(storage_error)
    }

    pub async fn rename(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        self.client.rename(source_key, destination_key).await.map_err(storage_error)
    }

    pub async fn create_folder(&self, prefix: &str) -> Result<(), StorageError> {
        self.client.create_folder(prefix).await.map_err(storage_error)
    }
}

/// A folder's entries as a bucket listing, sorted.
fn listing(prefix: String, entries: Vec<core::Entry>) -> BucketListing {
    let mut folders = Vec::new();
    let mut objects = Vec::new();
    for entry in entries {
        if entry.is_folder {
            folders.push(format!("{prefix}{}/", entry.name));
        } else {
            objects.push(BucketObject { key: format!("{prefix}{}", entry.name), size: entry.size, last_modified: entry.last_modified, etag: None });
        }
    }
    folders.sort();
    objects.sort_by(|a, b| a.key.cmp(&b.key));
    BucketListing { prefix, folders, objects, next_continuation_token: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(preset: &str, extra: serde_json::Value) -> DestinationConfig {
        let mut value = serde_json::json!({
            "id": "F", "name": "Host", "preset": preset, "endpoint": "ftp.example.com", "region": "", "bucket": "/www/files",
            "publicBaseURL": "https://files.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false,
        });
        for (key, field) in extra.as_object().unwrap() {
            value[key] = field.clone();
        }
        let mut config: DestinationConfig = serde_json::from_value(value).unwrap();
        config.sanitize();
        config
    }

    #[test]
    fn picks_the_tls_mode() {
        assert_eq!(tls_mode(&destination("ftp", serde_json::json!({"ftpsMode": "implicit"}))), TlsMode::None);
        assert_eq!(tls_mode(&destination("ftps", serde_json::json!({}))), TlsMode::Explicit);
        assert_eq!(tls_mode(&destination("ftps", serde_json::json!({"ftpsMode": "implicit"}))), TlsMode::Implicit);
    }

    #[test]
    fn builds_from_a_destination_and_refuses_bad_ones() {
        let credentials = StorageCredentials { access_key_id: "me".into(), secret_access_key: "pw".into(), ..Default::default() };
        assert!(FtpProvider::new(destination("ftps", serde_json::json!({})), credentials.clone()).is_ok());
        let bad = FtpProvider::new(destination("ftp", serde_json::json!({"endpoint": "ftp://me@host/x"})), credentials.clone());
        assert!(bad.is_err());
        let parent = FtpProvider::new(destination("ftp", serde_json::json!({"bucket": "/www/../etc"})), credentials);
        assert!(matches!(parent, Err(StorageError::Unknown(message)) if message.contains("..")));
    }

    #[test]
    fn words_core_errors() {
        use aktar_ftp_core::Error as E;
        assert!(matches!(storage_error(E::AuthFailed), StorageError::InvalidLogin));
        assert!(storage_error(E::NoTls).to_string().contains("doesn’t offer FTPS"));
        assert!(storage_error(E::CertificateUntrusted { seen: "SHA256:x".into(), issue: aktar_ftp_core::CertificateIssue::UnknownIssuer }).to_string().contains("Run Test Connection"));
        let changed = storage_error(E::CertificateChanged { stored: "SHA256:a".into(), seen: "SHA256:b".into(), issue: aktar_ftp_core::CertificateIssue::Expired });
        assert!(changed.to_string().contains("SHA256:b"));
        // The server's "try again" is retried; a refusal isn't.
        assert!(storage_error(E::ServerAnswered { code: 421, message: "busy".into() }).is_transient());
        assert!(!storage_error(E::ServerAnswered { code: 553, message: "no".into() }).is_transient());
        assert!(storage_error(E::DataConnection { announced: None, used: None }).is_transient());
        assert!(storage_error(E::Refused { host: "h".into() }).to_string().starts_with("h refused"));
        assert!(matches!(storage_error(E::AlreadyExists), StorageError::AlreadyExists));
        assert!(matches!(as_upload_error(storage_error(E::Dropped("x".into()))), StorageError::Network(_)));
    }

    #[test]
    fn lists_folders_before_files() {
        let entries = vec![
            aktar_ftp_core::Entry { name: "b.png".into(), is_folder: false, size: 3, last_modified: Some(1) },
            aktar_ftp_core::Entry { name: "sub".into(), is_folder: true, size: 0, last_modified: None },
            aktar_ftp_core::Entry { name: "a.png".into(), is_folder: false, size: 1, last_modified: None },
        ];
        let listing = listing("x/".into(), entries);
        assert_eq!(listing.folders, ["x/sub/"]);
        assert_eq!(listing.objects.iter().map(|object| object.key.as_str()).collect::<Vec<_>>(), ["x/a.png", "x/b.png"]);
    }

    /// Against `rclone serve ftp` (see the core's live tests); run with
    /// AKTAR_TEST_FTP=host:port and --ignored.
    #[tokio::test]
    #[ignore = "needs rclone serve ftp; set AKTAR_TEST_FTP"]
    async fn ftp_round_trip() {
        let Ok(endpoint) = std::env::var("AKTAR_TEST_FTP") else { return };
        let config = destination("ftp", serde_json::json!({"endpoint": endpoint, "bucket": "", "publicBaseURL": "http://127.0.0.1:1"}));
        let storage = FtpProvider::new(config, StorageCredentials { access_key_id: "u".into(), secret_access_key: "p".into(), ..Default::default() }).unwrap();
        let result = storage.test_connection().await.unwrap();
        assert!(result.writable, "{result:?}");
        let file = std::env::temp_dir().join(format!("aktar-ftp-{}.txt", crate::util::new_id()));
        std::fs::write(&file, b"twelve bytes").unwrap();
        storage.upload(&file, "a/b c.txt", "text/plain", Arc::new(Progress::default()), false).await.unwrap();
        assert_eq!(storage.object_info("a/b c.txt").await.unwrap().unwrap().size, 12);
        assert!(matches!(storage.upload(&file, "a/b c.txt", "text/plain", Arc::new(Progress::default()), true).await, Err(StorageError::AlreadyExists)));
        assert_eq!(storage.list("a/", None).await.unwrap().objects.len(), 1);
        storage.delete("a/b c.txt").await.unwrap();
        assert!(!storage.object_exists("a/b c.txt").await.unwrap());
        let _ = std::fs::remove_file(&file);
    }
}
