//! SCP destinations (the Mac repo's docs/more-destinations.md, "SCP"): SSH
//! servers that run `scp` but may not offer SFTP (older NAS boxes and
//! routers, `scponly` accounts, embedded systems).
//!
//! The SSH connection, host key trust and sign-in are the SFTP core's, and
//! so is the SCP protocol (`aktar_sftp_core::scp`). Without shell commands
//! (`scpCommands`, found by Test Connection) files are written in place and
//! nothing can be checked or deleted; with them, uploads go through a part
//! file and `rm`, `stat` and `mkdir -p` work. Nothing is ever listed,
//! copied or renamed: anyone with a shell almost always has SFTP too.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use aktar_sftp_core as core;
use core::scp::{ScpClient, ScpTestOutcome};

use super::sftp::{as_upload_error, client_config, fingerprint_of, host_key_learner, storage_error, ProgressSink};
use super::{probe, BucketListing, BucketObject, ConnectionResult, Progress, StorageError, UploadResult};
use crate::credentials::StorageCredentials;
use crate::destinations::DestinationConfig;
use crate::output::resolve_public_url;
use crate::t;

pub struct ScpProvider {
    config: DestinationConfig,
    client: ScpClient,
}

impl ScpProvider {
    pub fn new(config: DestinationConfig, credentials: StorageCredentials) -> Result<Self, StorageError> {
        let commands = config.scp_commands == Some(true);
        let client = ScpClient::new(client_config(&config, credentials), commands).map_err(storage_error)?.with_host_key_listener(host_key_learner(&config));
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    /// Connects (shows the fingerprint), signs in, looks for SFTP, starts
    /// `scp` in the folder, writes the test file, checks its link, and
    /// tries `rm` on it: whether that runs is `scpCommands`.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        match self.client.test_connection().await.map_err(storage_error)? {
            ScpTestOutcome::HostKeyChanged { stored, seen } => Ok(ConnectionResult {
                bucket_reachable: false,
                writable: false,
                public_link: None,
                host_key_fingerprint: seen.as_deref().and_then(fingerprint_of),
                host_key: seen,
                previous_host_key_fingerprint: Some(stored.as_deref().and_then(fingerprint_of).unwrap_or_else(|| "?".to_string())),
                ..Default::default()
            }),
            ScpTestOutcome::Connected(session) => {
                let mut notes = Vec::new();
                if session.sftp_offered {
                    notes.push(t!("This server also offers SFTP, which can list and delete files. Use SFTP?"));
                }
                let mut public_link = None;
                if session.writable && !self.config.public_base_url.trim().is_empty() {
                    public_link = Some(probe(&resolve_public_url(&self.config.public_base_url, &session.test_key)).await);
                }
                let (host_key, fingerprint, writable, test_path) = (session.host_key.clone(), session.fingerprint.clone(), session.writable, session.test_path.clone());
                if let Some(error) = session.write_error.clone().filter(|error| !matches!(error, core::Error::PermissionDenied)) {
                    session.finish().await;
                    return Err(storage_error(error));
                }
                let commands = session.finish().await;
                if writable && !commands {
                    notes.push(t!("The test file stays at {0}. This server doesn’t run commands, so Aktar can’t delete uploads here.", test_path));
                }
                Ok(ConnectionResult {
                    bucket_reachable: true,
                    writable,
                    public_link,
                    host_key: Some(host_key),
                    host_key_fingerprint: Some(fingerprint),
                    notes,
                    scp_commands: Some(commands),
                    ..Default::default()
                })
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

    /// SCP gives no date.
    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, StorageError> {
        Ok(self.client.get_small(key, max_bytes).await.map_err(storage_error)?.map(|data| (data, None)))
    }

    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64) -> Result<bool, StorageError> {
        self.client.download(key, destination, max_bytes, None).await.map_err(storage_error)
    }

    /// `rm -f`; without shell commands, refused (`Capabilities::delete`).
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

    pub async fn list(&self, _prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        Err(StorageError::Unsupported)
    }

    pub async fn list_recursively(&self, _prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        Err(StorageError::Unsupported)
    }

    pub async fn copy(&self, _source_key: &str, _destination_key: &str) -> Result<(), StorageError> {
        Err(StorageError::Unsupported)
    }

    pub async fn create_folder(&self, prefix: &str) -> Result<(), StorageError> {
        self.client.create_folder(prefix).await.map_err(storage_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(extra: serde_json::Value) -> DestinationConfig {
        let mut value = serde_json::json!({
            "id": "C", "name": "Box", "preset": "scp", "endpoint": "box.example.com:2222", "region": "", "bucket": "files",
            "publicBaseURL": "https://files.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false,
        });
        for (key, field) in extra.as_object().unwrap() {
            value[key] = field.clone();
        }
        let mut config: DestinationConfig = serde_json::from_value(value).unwrap();
        config.sanitize();
        config
    }

    fn credentials() -> StorageCredentials {
        StorageCredentials { access_key_id: "me".into(), secret_access_key: "pw".into(), ..Default::default() }
    }

    #[test]
    fn follows_the_destinations_commands() {
        let plain = ScpProvider::new(destination(serde_json::json!({})), credentials()).unwrap();
        assert!(!plain.client.commands());
        let commands = ScpProvider::new(destination(serde_json::json!({"scpCommands": true})), credentials()).unwrap();
        assert!(commands.client.commands());
        assert!(ScpProvider::new(destination(serde_json::json!({"endpoint": "a b"})), credentials()).is_err());
    }

    #[tokio::test]
    async fn never_lists_or_copies() {
        let storage = ScpProvider::new(destination(serde_json::json!({"scpCommands": true})), credentials()).unwrap();
        assert!(matches!(storage.list("", None).await, Err(StorageError::Unsupported)));
        assert!(matches!(storage.copy("a", "b").await, Err(StorageError::Unsupported)));
    }

    #[test]
    fn words_scp_errors() {
        assert!(storage_error(aktar_sftp_core::Error::NoScp).to_string().contains("no scp"));
        assert!(storage_error(aktar_sftp_core::Error::ScpFolderRefused("x".into())).to_string().contains("Windows server"));
        assert!(storage_error(aktar_sftp_core::Error::NoCommands).to_string().contains("doesn’t run commands"));
        assert!(storage_error(aktar_sftp_core::Error::ScpAnswered("scp: oops".into())).to_string().contains("scp: oops"));
    }
}
