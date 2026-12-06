//! Immich destinations (the Mac repo's docs/more-destinations.md,
//! "Immich"): photos and videos go to a self-hosted Immich library and are
//! linked through Immich's shared links.
//!
//! Like a custom uploader, Immich names its assets, so nothing is
//! addressed by key (`Capabilities::keys` is false). An upload keeps the
//! asset's id, the shared link's id and whether the asset was new
//! (`RemoteIds`): deleting removes the link, and the asset only when this
//! upload made it (a duplicate that was already in the library stays).
//! Assets go to Immich's own trash (`force: false`).

use std::path::Path;
use std::sync::Arc;

use reqwest::Method;
use serde_json::{json, Value};

use super::rest::{self, Answer, CountedFile};
use super::{probe, ConnectionResult, Progress, StorageError, UploadResult};
use crate::credentials::StorageCredentials;
use crate::destinations::{DestinationConfig, ImmichLinks};
use crate::history::RemoteIds;
use crate::t;

/// What the API key needs (or "all").
pub const PERMISSIONS: [&str; 5] = ["asset.upload", "asset.delete", "asset.share", "sharedLink.create", "sharedLink.delete"];

/// Photo and video types Immich takes (its `server/media-types`), by
/// extension; a file's MIME type of image/* or video/* passes too.
const MEDIA_EXTENSIONS: &[&str] = &[
    "3fr", "ari", "arw", "avif", "bmp", "cap", "cin", "cr2", "cr3", "crw", "dcr", "dng", "erf", "fff", "gif", "heic", "heif", "hif", "iiq", "insp", "jp2", "jpe",
    "jpeg", "jpg", "jxl", "k25", "kdc", "mrw", "nef", "nrw", "orf", "ori", "pef", "png", "psd", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "svg", "tif",
    "tiff", "webp", "x3f", "3gp", "3gpp", "avi", "flv", "insv", "m2t", "m2ts", "m4v", "mkv", "mov", "mp4", "mpe", "mpeg", "mpg", "mts", "mxf", "ts", "vob", "webm",
    "wmv",
];

/// Whether Immich takes a file: photos and videos only.
pub fn takes(filename: &str, content_type: &str) -> bool {
    let extension = filename.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();
    MEDIA_EXTENSIONS.contains(&extension.as_str()) || content_type.starts_with("image/") || content_type.starts_with("video/")
}

pub struct ImmichProvider {
    config: DestinationConfig,
    server: url::Url,
    key: String,
}

impl ImmichProvider {
    pub fn new(config: DestinationConfig, credentials: StorageCredentials) -> Result<Self, StorageError> {
        let server = rest::server_url(&config.endpoint)?;
        Ok(Self { config, server, key: credentials.secret_access_key })
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        rest::client().request(method, rest::join(&self.server, path)).header("x-api-key", &self.key).header("Accept", "application/json")
    }

    /// Where shared links point: the Public Base URL (Immich's External
    /// Domain), else the server.
    fn link_base(&self) -> String {
        let base = self.config.public_base_url.trim().trim_end_matches('/');
        if base.is_empty() {
            self.server.as_str().trim_end_matches('/').to_string()
        } else if base.contains("://") {
            base.to_string()
        } else {
            format!("https://{base}")
        }
    }

    /// The link of an asset shared with `key`.
    fn link(&self, asset: &str, key: &str) -> String {
        match self.config.immich_links.unwrap_or_default() {
            ImmichLinks::Page => format!("{}/share/{key}", self.link_base()),
            ImmichLinks::Original => format!("{}/api/assets/{asset}/original?key={key}", self.link_base()),
        }
    }

    /// Ping, the API key and what it may do, the version and External
    /// Domain, then a test photo, its shared link and both deleted.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        let ping = rest::send(|| self.request(Method::GET, "/api/server/ping").timeout(rest::REQUEST_TIMEOUT), true).await?;
        if ping.json.get("res").and_then(Value::as_str) != Some("pong") {
            return Err(StorageError::Unknown(t!("This doesn’t look like an Immich server.")));
        }
        let me = rest::send(|| self.request(Method::GET, "/api/api-keys/me").timeout(rest::REQUEST_TIMEOUT), true).await?;
        if !me.ok() {
            return Err(immich_error(&me));
        }
        let granted: Vec<&str> = me.json.get("permissions").and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        if !granted.contains(&"all") {
            let missing: Vec<&str> = PERMISSIONS.iter().copied().filter(|permission| !granted.contains(permission)).collect();
            if !missing.is_empty() {
                return Err(StorageError::Unknown(t!("The API key is missing these permissions: {0}", missing.join(", "))));
            }
        }
        let mut notes = Vec::new();
        let about = rest::send(|| self.request(Method::GET, "/api/server/about").timeout(rest::REQUEST_TIMEOUT), true).await?;
        if let Some(version) = about.json.get("version").and_then(Value::as_str) {
            notes.push(format!("Immich {version}"));
        }
        // Deprecated in 3.4.2; a 404 is fine.
        let config = rest::send(|| self.request(Method::GET, "/api/server/config").timeout(rest::REQUEST_TIMEOUT), true).await;
        let external_domain = config.ok().and_then(|answer| answer.json.get("externalDomain").and_then(Value::as_str).map(str::to_string)).filter(|domain| !domain.is_empty());

        let folder = std::env::temp_dir().join(format!("aktar-immich-test-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).map_err(|error| StorageError::Unknown(error.to_string()))?;
        let file = folder.join("aktar-test.png");
        let uploaded = async {
            std::fs::write(&file, super::http::TEST_PNG).map_err(|error| StorageError::Unknown(error.to_string()))?;
            self.upload(&file, "aktar-test.png", "image/png", Arc::new(Progress::default()), false).await
        }
        .await;
        let _ = std::fs::remove_dir_all(&folder);
        let uploaded = uploaded?;
        let public_link = Some(probe(&uploaded.public_url).await);
        let _ = self.delete_upload(uploaded.remote.as_ref()).await;
        notes.push(t!("The test photo went to Immich’s trash."));
        Ok(ConnectionResult {
            bucket_reachable: true,
            writable: true,
            public_link,
            uploaded_link: Some(uploaded.public_url),
            notes,
            external_domain,
            ..Default::default()
        })
    }

    /// The asset (multipart, streamed), then a shared link for it. Sent
    /// again after a network error or a 5xx too: Immich knows an asset by
    /// its checksum and answers "duplicate" with the same one.
    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        content_type: &str,
        progress: Arc<Progress>,
        _only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        let filename = crate::util::last_component(object_key).to_string();
        if !takes(&filename, content_type) {
            return Err(StorageError::Unknown(t!("Immich takes only photos and videos.")));
        }
        let metadata = tokio::fs::metadata(path).await.map_err(|error| StorageError::Unknown(error.to_string()))?;
        let modified = metadata.modified().ok().map(chrono::DateTime::<chrono::Local>::from).unwrap_or_else(chrono::Local::now);
        let created = metadata.created().ok().map(chrono::DateTime::<chrono::Local>::from).unwrap_or(modified);
        let fields = vec![
            ("deviceAssetId".to_string(), format!("aktar-{}", uuid::Uuid::new_v4())),
            ("deviceId".to_string(), "aktar".to_string()),
            ("fileCreatedAt".to_string(), created.to_rfc3339()),
            ("fileModifiedAt".to_string(), modified.to_rfc3339()),
            ("filename".to_string(), filename.clone()),
        ];
        let (body_path, body_type) = rest::multipart_file(fields, "assetData", &filename, content_type, path).await?;
        let sent = async {
            let body = CountedFile::open(&body_path, progress).await?;
            let answer = rest::send(|| self.request(Method::POST, "/api/assets").header("Content-Type", &body_type).header("Content-Length", body.size).body(body.body()), true)
                .await
                .map_err(rest::as_upload_error)?;
            body.done();
            Ok::<_, StorageError>(answer)
        }
        .await;
        let _ = tokio::fs::remove_file(&body_path).await;
        let answer = sent?;
        if !answer.ok() {
            return Err(immich_error(&answer));
        }
        let asset = answer.json.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).ok_or_else(|| immich_error(&answer))?.to_string();
        let created = answer.json.get("status").and_then(Value::as_str) == Some("created");
        let share = json!({ "type": "INDIVIDUAL", "assetIds": [asset], "allowDownload": true, "showMetadata": false });
        let shared = rest::send(|| self.request(Method::POST, "/api/shared-links").timeout(rest::REQUEST_TIMEOUT).json(&share), false).await?;
        let (Some(link_id), Some(key)) = (shared.json.get("id").and_then(Value::as_str), shared.json.get("key").and_then(Value::as_str)) else {
            // The asset is in the library; without a link the upload has
            // nothing to hand out, so a new one goes again.
            if created {
                let _ = self.delete_upload(Some(&RemoteIds { id: Some(asset), link_id: None, created: Some(true) })).await;
            }
            return Err(immich_error(&shared));
        };
        Ok(UploadResult {
            object_key: object_key.to_string(),
            public_url: self.link(&asset, key),
            byte_size: metadata.len() as i64,
            deletion_url: None,
            thumbnail_url: None,
            remote: Some(RemoteIds { id: Some(asset), link_id: Some(link_id.to_string()), created: Some(created) }),
        })
    }

    /// The shared link (gone counts as done), then the asset, only when
    /// this upload made it, into Immich's trash.
    pub async fn delete_upload(&self, remote: Option<&RemoteIds>) -> Result<(), StorageError> {
        let Some(remote) = remote else {
            return Err(StorageError::Unknown(t!("Aktar doesn’t know this upload’s Immich asset, so it can’t delete it.")));
        };
        if let Some(link) = &remote.link_id {
            let path = format!("/api/shared-links/{link}");
            let answer = rest::send(|| self.request(Method::DELETE, &path).timeout(rest::REQUEST_TIMEOUT), true).await?;
            if !answer.ok() && answer.status.as_u16() != 404 {
                return Err(immich_error(&answer));
            }
        }
        if let (Some(asset), Some(true)) = (&remote.id, remote.created) {
            let body = json!({ "ids": [asset], "force": false });
            let answer = rest::send(|| self.request(Method::DELETE, "/api/assets").timeout(rest::REQUEST_TIMEOUT).json(&body), true).await?;
            if !answer.ok() && answer.status.as_u16() != 404 {
                return Err(immich_error(&answer));
            }
        }
        Ok(())
    }
}

/// Immich's answers in the spec's words; its own message where it names
/// what's wrong (a missing permission, an unsupported type).
fn immich_error(answer: &Answer) -> StorageError {
    let message = answer.json.get("message").and_then(|message| match message {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => Some(items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    });
    match answer.status.as_u16() {
        401 => StorageError::Unknown(t!("The API key is wrong.")),
        403 | 400 => StorageError::Unknown(message.unwrap_or_else(|| t!("The server answered with HTTP {0}.", answer.status.as_u16()))),
        413 => StorageError::Unknown(t!("The file is too large for this server (check the reverse proxy’s upload limit).")),
        _ if answer.ok() => StorageError::Unknown(t!("The server’s answer couldn’t be read.")),
        _ => rest::status_error(answer.status),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_server::{requests, serve, temp_file, Reply};
    use super::*;

    fn provider(server: &str, links: Option<&str>, public_base_url: &str) -> ImmichProvider {
        let mut config: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "I", "name": "Photos", "preset": "immich", "endpoint": server, "region": "", "bucket": "",
            "publicBaseURL": public_base_url, "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false, "immichLinks": links,
        }))
        .unwrap();
        config.sanitize();
        ImmichProvider::new(config, StorageCredentials { secret_access_key: "key-1".into(), ..Default::default() }).unwrap()
    }

    #[test]
    fn takes_photos_and_videos_only() {
        assert!(takes("a.HEIC", "application/octet-stream") && takes("clip.mp4", "") && takes("x.bin", "image/png"));
        assert!(!takes("notes.pdf", "application/pdf"));
        let capabilities = provider("https://photos.example.com", None, "").config().capabilities();
        assert!(!capabilities.keys && capabilities.delete && !capabilities.share_pages && !capabilities.list);
    }

    #[tokio::test]
    async fn uploads_shares_and_deletes_only_what_it_made() {
        let (server, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("POST", "/api/assets") if request.text().contains("dup.png") => Reply::json(200, r#"{"id":"asset-old","status":"duplicate"}"#),
            ("POST", "/api/assets") => Reply::json(201, r#"{"id":"asset-1","status":"created"}"#),
            ("POST", "/api/shared-links") => Reply::json(201, r#"{"id":"link-1","key":"K3y"}"#),
            ("DELETE", _) => Reply::text(204, ""),
            _ => Reply::json(500, "{}"),
        })
        .await;
        let storage = provider(&server, Some("original"), "https://share.example.com");
        let file = temp_file("p.png", b"png");
        let result = storage.upload(&file, "p.png", "image/png", Arc::new(Progress::default()), false).await.unwrap();
        assert_eq!(result.public_url, "https://share.example.com/api/assets/asset-1/original?key=K3y");
        let remote = result.remote.unwrap();
        assert_eq!((remote.id.as_deref(), remote.link_id.as_deref(), remote.created), (Some("asset-1"), Some("link-1"), Some(true)));
        let seen = requests(&log);
        let upload = &seen[0];
        assert_eq!(upload.header("x-api-key"), Some("key-1"));
        let body = upload.text();
        for field in ["name=\"assetData\"; filename=\"p.png\"", "name=\"deviceId\"", "name=\"fileCreatedAt\"", "name=\"filename\"\r\n\r\np.png"] {
            assert!(body.contains(field), "{field}");
        }
        let share = seen[1].json();
        assert_eq!((share["type"].as_str(), share["assetIds"][0].as_str(), share["allowDownload"].as_bool()), (Some("INDIVIDUAL"), Some("asset-1"), Some(true)));
        storage.delete_upload(Some(&remote)).await.unwrap();
        let deleted = requests(&log);
        assert_eq!(deleted[2].path(), "/api/shared-links/link-1");
        assert_eq!(deleted[3].json(), serde_json::json!({"ids": ["asset-1"], "force": false}));

        // A duplicate: its link goes, the asset that was there stays.
        let page = provider(&server, None, "");
        let dup_file = temp_file("dup.png", b"png");
        let dup = page.upload(&dup_file, "dup.png", "image/png", Arc::new(Progress::default()), false).await.unwrap();
        assert_eq!(dup.public_url, format!("{server}/share/K3y"));
        assert_eq!(dup.remote.as_ref().unwrap().created, Some(false));
        let before = requests(&log).len();
        page.delete_upload(dup.remote.as_ref()).await.unwrap();
        assert_eq!(requests(&log).len(), before + 1);
        // Not a photo: refused before sending.
        let pdf = temp_file("a.pdf", b"%PDF");
        assert!(page.upload(&pdf, "a.pdf", "application/pdf", Arc::new(Progress::default()), false).await.unwrap_err().to_string().contains("only photos"));
        for path in [file, dup_file, pdf] {
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[tokio::test]
    async fn test_connection_checks_the_server_and_key() {
        let (server, _) = serve(|_| Reply::json(200, r#"{"hello":"world"}"#)).await;
        assert!(provider(&server, None, "").test_connection().await.unwrap_err().to_string().contains("Immich server"));
        let (server, _) = serve(|request| match request.path() {
            "/api/server/ping" => Reply::json(200, r#"{"res":"pong"}"#),
            "/api/api-keys/me" => Reply::json(200, r#"{"permissions":["asset.upload","asset.share"]}"#),
            _ => Reply::json(404, "{}"),
        })
        .await;
        let error = provider(&server, None, "").test_connection().await.unwrap_err().to_string();
        assert!(error.contains("asset.delete") && error.contains("sharedLink.create") && !error.contains("asset.upload,"), "{error}");
        let (server, _) = serve(|request| match request.path() {
            "/api/server/ping" => Reply::json(200, r#"{"res":"pong"}"#),
            _ => Reply::json(401, r#"{"message":"Invalid API key"}"#),
        })
        .await;
        assert_eq!(provider(&server, None, "").test_connection().await.unwrap_err().to_string(), "The API key is wrong.");
        let (server, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/api/server/ping") => Reply::json(200, r#"{"res":"pong"}"#),
            ("GET", "/api/api-keys/me") => Reply::json(200, r#"{"permissions":["all"]}"#),
            ("GET", "/api/server/about") => Reply::json(200, r#"{"version":"v3.4.2"}"#),
            ("GET", "/api/server/config") => Reply::json(200, r#"{"externalDomain":"https://photos.example.com"}"#),
            ("POST", "/api/assets") => Reply::json(201, r#"{"id":"a","status":"created"}"#),
            ("POST", "/api/shared-links") => Reply::json(201, r#"{"id":"l","key":"k"}"#),
            ("DELETE", _) => Reply::text(204, ""),
            _ => Reply::json(404, "{}"),
        })
        .await;
        let result = provider(&server, None, "").test_connection().await.unwrap();
        assert_eq!(result.external_domain.as_deref(), Some("https://photos.example.com"));
        assert!(result.notes.iter().any(|note| note == "Immich v3.4.2"));
        assert_eq!(requests(&log).iter().filter(|request| request.method == "DELETE").count(), 2);
    }
}
