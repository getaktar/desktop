//! Nextcloud destinations (the Mac repo's docs/more-destinations.md,
//! "Nextcloud"): WebDAV for the files (`WebdavProvider`), Nextcloud's OCS
//! Share API for the links. Probably ownCloud 10 too (the same API);
//! ownCloud Infinite Scale isn't covered.
//!
//! After each upload a public share is made for the file (or an existing
//! one reused, so Replace File and a second Copy Link don't pile them up);
//! its page (`/s/<token>`) or its `/download` is the link and the share's
//! id goes in the record (`RemoteIds::link_id`) so deleting removes it.
//! With `links: publicBaseURL` it's plain WebDAV.

use std::path::Path;
use std::sync::Arc;

use reqwest::Method;
use serde_json::Value;

use super::backend::Link;
use super::rest::{self, RequestExt, Answer};
use super::{probe, BucketListing, BucketObject, ConnectionResult, Progress, StorageError, UploadResult, WebdavProvider};
use crate::credentials::StorageCredentials;
use crate::destinations::{DestinationConfig, NextcloudLinks, NextcloudSettings};
use crate::history::RemoteIds;
use crate::output::{encode_copy_source, resolve_public_url};
use crate::t;

const SHARES_PATH: &str = "/ocs/v2.php/apps/files_sharing/api/v1/shares";
/// A public link.
const SHARE_TYPE_LINK: i64 = 3;

/// The WebDAV folder of a Nextcloud destination:
/// `<server>/remote.php/dav/files/<userId>/<folder>`. None until the user
/// id is known (Test Connection finds it).
pub fn webdav_endpoint(settings: &NextcloudSettings) -> Option<String> {
    let server = settings.server.trim().trim_end_matches('/');
    let user = settings.user_id.trim();
    if server.is_empty() || user.is_empty() {
        return None;
    }
    let server = if server.contains("://") { server.to_string() } else { format!("https://{server}") };
    let folder = settings.folder.trim().trim_matches('/');
    let mut endpoint = format!("{server}/remote.php/dav/files/{}", encode_copy_source(user));
    if !folder.is_empty() {
        endpoint.push('/');
        endpoint.push_str(&encode_copy_source(folder));
    }
    Some(endpoint)
}

pub struct NextcloudProvider {
    config: DestinationConfig,
    settings: NextcloudSettings,
    server: url::Url,
    login: String,
    password: String,
    /// The files, once the user id is known.
    dav: Option<WebdavProvider>,
}

impl NextcloudProvider {
    pub fn new(config: DestinationConfig, credentials: StorageCredentials) -> Result<Self, StorageError> {
        let settings = config.nextcloud.clone().ok_or_else(|| StorageError::Unknown(t!("Enter the server’s address, such as https://cloud.example.com.")))?;
        let server = rest::server_url(&settings.server)?;
        let dav = Self::dav_for(&config, &settings, &credentials)?;
        Ok(Self { config, settings, server, login: credentials.access_key_id, password: credentials.secret_access_key, dav })
    }

    fn dav_for(config: &DestinationConfig, settings: &NextcloudSettings, credentials: &StorageCredentials) -> Result<Option<WebdavProvider>, StorageError> {
        let Some(endpoint) = webdav_endpoint(settings) else { return Ok(None) };
        let mut dav_config = config.clone();
        dav_config.endpoint = endpoint;
        Ok(Some(WebdavProvider::new(dav_config, credentials.clone())?))
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    fn dav(&self) -> Result<&WebdavProvider, StorageError> {
        self.dav.as_ref().ok_or_else(|| StorageError::Unknown(t!("Run Test Connection first, so Aktar can find your Nextcloud user.")))
    }

    fn links(&self) -> NextcloudLinks {
        self.settings.links
    }

    /// The path the share API takes for a key: `/<folder>/<key>`.
    fn share_path(&self, key: &str) -> String {
        let folder = self.settings.folder.trim().trim_matches('/');
        let key = key.trim_start_matches('/');
        if folder.is_empty() {
            format!("/{key}")
        } else {
            format!("/{folder}/{key}")
        }
    }

    /// An OCS request with Basic authentication and the headers OCS wants.
    fn ocs(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        rest::client()
            .request(method, rest::join(&self.server, path))
            .basic_auth(&self.login, Some(&self.password))
            .header("OCS-APIRequest", "true")
            .header("Accept", "application/json")
            .timeout(rest::REQUEST_TIMEOUT)
    }

    /// The link of the file at `key`: its share's page or download, or the
    /// Public Base URL with the key.
    pub async fn link(&self, key: &str) -> Result<Link, StorageError> {
        if self.links() == NextcloudLinks::PublicBaseUrl {
            return Ok(Link { url: resolve_public_url(&self.config.public_base_url, key), remote: None });
        }
        let (url, id) = self.share(key).await?;
        let url = match self.links() {
            NextcloudLinks::Download => format!("{}/download", url.trim_end_matches('/')),
            _ => url,
        };
        Ok(Link { url, remote: Some(RemoteIds { link_id: Some(id), ..Default::default() }) })
    }

    /// The file's public share: an existing one, or a new read-only one.
    async fn share(&self, key: &str) -> Result<(String, String), StorageError> {
        let path = self.share_path(key);
        let query = [("path", path.as_str()), ("reshares", "false")];
        let existing = rest::send(|| self.ocs(Method::GET, SHARES_PATH).query(&query), true).await?;
        if existing.ok() {
            if let Some(found) = existing_link(&existing.json) {
                return Ok(found);
            }
        }
        let form = [("path", path.as_str()), ("shareType", "3"), ("permissions", "1")];
        let created = rest::send(|| self.ocs(Method::POST, SHARES_PATH).form(&form), false).await?;
        read_share(&created)
    }

    /// Removes a share; one that's gone counts as done.
    pub async fn delete_share(&self, id: &str) -> Result<(), StorageError> {
        let path = format!("{SHARES_PATH}/{}", encode_copy_source(id));
        let answer = rest::send(|| self.ocs(Method::DELETE, &path), true).await?;
        match answer.status.as_u16() {
            200..=299 | 404 => Ok(()),
            401 => Err(StorageError::InvalidLogin),
            _ => Err(share_error(&answer)),
        }
    }

    /// `status.php` (installed, its name and version), the user id from
    /// `cloud/user`, the folder (made when it isn't there), then a test
    /// upload, its share and link, and both deleted.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        let not_nextcloud = || StorageError::Unknown(t!("This doesn’t look like a Nextcloud server. Check the Server."));
        let status = rest::send(|| rest::client().get(rest::join(&self.server, "/status.php")).timeout(rest::REQUEST_TIMEOUT), true).await?;
        if !status.ok() || status.json.get("installed").and_then(Value::as_bool) != Some(true) {
            return Err(not_nextcloud());
        }
        let product = status.json.get("productname").and_then(Value::as_str).unwrap_or("Nextcloud");
        let version = status.json.get("versionstring").and_then(Value::as_str).unwrap_or_default();
        let mut notes = vec![format!("{product} {version}").trim().to_string()];

        let user = rest::send(|| self.ocs(Method::GET, "/ocs/v2.php/cloud/user"), true).await?;
        if user.status.as_u16() == 401 {
            return Err(StorageError::InvalidLogin);
        }
        let user_id = user.json.pointer("/ocs/data/id").and_then(rest::text_of).ok_or_else(|| share_error(&user))?;

        let mut settings = self.settings.clone();
        settings.user_id = user_id.clone();
        let credentials = StorageCredentials { access_key_id: self.login.clone(), secret_access_key: self.password.clone(), ..Default::default() };
        let dav = Self::dav_for(&self.config, &settings, &credentials)?.ok_or_else(not_nextcloud)?;
        if !dav.folder_exists().await? {
            let mut root_settings = settings.clone();
            root_settings.folder = String::new();
            let root = Self::dav_for(&self.config, &root_settings, &credentials)?.ok_or_else(not_nextcloud)?;
            root.create_folder(&settings.folder).await?;
            notes.push(t!("Made the folder {0}.", settings.folder.trim_matches('/')));
        }
        let tester = NextcloudProvider { config: self.config.clone(), settings, server: self.server.clone(), login: self.login.clone(), password: self.password.clone(), dav: Some(dav) };

        let test_key = format!("_aktar_test_{}.txt", &uuid::Uuid::new_v4().to_string().to_uppercase()[..8]);
        let writable = match tester.dav()?.put_bytes(&test_key, b"aktar connection test".to_vec(), "text/plain").await {
            Ok(()) => true,
            Err(StorageError::Refused) => false,
            Err(error) => return Err(error),
        };
        let mut public_link = None;
        if writable {
            let linked = tester.link(&test_key).await;
            if let Ok(link) = &linked {
                if self.links() != NextcloudLinks::PublicBaseUrl {
                    notes.push(t!("Share link: {0}", link.url));
                }
                public_link = Some(probe(&link.url).await);
                let _ = tester.forget(link.remote.as_ref()).await;
            }
            let _ = tester.dav()?.delete(&test_key).await;
            linked?;
        }
        Ok(ConnectionResult { bucket_reachable: true, writable, public_link, notes, nextcloud_user_id: Some(user_id), ..Default::default() })
    }

    async fn forget(&self, remote: Option<&RemoteIds>) -> Result<(), StorageError> {
        match remote.and_then(|remote| remote.link_id.as_deref()) {
            Some(id) => self.delete_share(id).await,
            None => Ok(()),
        }
    }

    /// The file over WebDAV, then its link. A link that couldn't be made
    /// fails the upload with the share API's reason; the file stays, and
    /// Retry makes the link (Replace File then reuses the share).
    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        content_type: &str,
        progress: Arc<Progress>,
        only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        let mut result = self.dav()?.upload(path, object_key, content_type, progress, only_if_new).await?;
        let link = self.link(object_key).await?;
        result.public_url = link.url;
        result.remote = link.remote;
        Ok(result)
    }

    pub async fn put_bytes(&self, object_key: &str, data: Vec<u8>, content_type: &str) -> Result<(), StorageError> {
        self.dav()?.put_bytes(object_key, data, content_type).await
    }

    pub async fn put_page(&self, object_key: &str, html: String) -> Result<(), StorageError> {
        self.dav()?.put_page(object_key, html).await
    }

    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, StorageError> {
        self.dav()?.get_small(key, max_bytes).await
    }

    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64) -> Result<bool, StorageError> {
        self.dav()?.download(key, destination, max_bytes).await
    }

    pub async fn delete(&self, object_key: &str) -> Result<(), StorageError> {
        self.dav()?.delete(object_key).await
    }

    pub async fn delete_many(&self, keys: &[String]) -> Result<(), StorageError> {
        self.dav()?.delete_many(keys).await
    }

    pub async fn object_exists(&self, key: &str) -> Result<bool, StorageError> {
        self.dav()?.object_exists(key).await
    }

    pub async fn object_info(&self, key: &str) -> Result<Option<BucketObject>, StorageError> {
        self.dav()?.object_info(key).await
    }

    pub async fn list(&self, prefix: &str, continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        self.dav()?.list(prefix, continuation_token).await
    }

    pub async fn list_recursively(&self, prefix: &str, continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        self.dav()?.list_recursively(prefix, continuation_token).await
    }

    pub async fn copy(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        self.dav()?.copy(source_key, destination_key).await
    }

    pub async fn create_folder(&self, prefix: &str) -> Result<(), StorageError> {
        self.dav()?.create_folder(prefix).await
    }
}

/// An existing public link in a `GET .../shares` answer: its URL and id.
fn existing_link(json: &Value) -> Option<(String, String)> {
    json.pointer("/ocs/data")?.as_array()?.iter().find_map(|share| {
        let link = share.get("share_type").and_then(Value::as_i64) == Some(SHARE_TYPE_LINK);
        let url = share.get("url").and_then(Value::as_str).filter(|url| !url.is_empty())?;
        link.then(|| Some((url.to_string(), share.get("id").and_then(rest::text_of)?)))?
    })
}

/// The new share's URL and id, or why there's none.
fn read_share(answer: &Answer) -> Result<(String, String), StorageError> {
    if answer.status.as_u16() == 401 {
        return Err(StorageError::InvalidLogin);
    }
    let code = answer.json.pointer("/ocs/meta/statuscode").and_then(Value::as_i64);
    let data = answer.json.pointer("/ocs/data");
    let url = data.and_then(|data| data.get("url")).and_then(Value::as_str).filter(|url| !url.is_empty());
    let id = data.and_then(|data| data.get("id")).and_then(rest::text_of);
    match (answer.ok(), code, url, id) {
        (true, Some(200) | None, Some(url), Some(id)) => Ok((url.to_string(), id)),
        _ => Err(share_error(answer)),
    }
}

/// A share request that failed, in the spec's words: a password the
/// server insists on, a file it can't share, or the status.
fn share_error(answer: &Answer) -> StorageError {
    let code = answer.json.pointer("/ocs/meta/statuscode").and_then(Value::as_i64).map(|code| code as u16).unwrap_or(answer.status.as_u16());
    // The message, from JSON or the XML an older server may still send.
    let message = answer.json.pointer("/ocs/meta/message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| answer.text.clone());
    let status = answer.status.as_u16();
    if (matches!(status, 400 | 403) || matches!(code, 400 | 403)) && message.to_ascii_lowercase().contains("password") {
        return StorageError::Unknown(t!("Your Nextcloud requires a password on public links. Ask the admin to turn that off, or use Public Base URL links."));
    }
    if status == 404 || code == 404 {
        return StorageError::Unknown(t!("Nextcloud couldn’t share the file."));
    }
    rest::status_error(answer.status)
}

#[cfg(test)]
mod tests {
    use super::super::test_server::{requests, serve, temp_file, Reply};
    use super::*;

    fn provider(server: &str, user_id: &str, links: &str) -> NextcloudProvider {
        let mut config: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "N", "name": "Cloud", "preset": "nextcloud", "endpoint": "", "region": "", "bucket": "",
            "publicBaseURL": "", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false,
            "nextcloud": { "server": server, "userId": user_id, "folder": "Aktar", "links": links },
        }))
        .unwrap();
        config.sanitize();
        let credentials = StorageCredentials { access_key_id: "me".into(), secret_access_key: "app-pass".into(), ..Default::default() };
        NextcloudProvider::new(config, credentials).unwrap()
    }

    #[test]
    fn builds_the_webdav_folder() {
        let settings = NextcloudSettings { server: "https://example.com/nextcloud/".into(), user_id: "me@example.com".into(), folder: "/My Files/".into(), links: NextcloudLinks::Page };
        assert_eq!(webdav_endpoint(&settings).as_deref(), Some("https://example.com/nextcloud/remote.php/dav/files/me%40example.com/My%20Files"));
        assert_eq!(webdav_endpoint(&NextcloudSettings { user_id: String::new(), ..settings }), None);
    }

    #[test]
    fn reads_share_answers() {
        let list = serde_json::json!({"ocs": {"meta": {"statuscode": 200}, "data": [
            {"id": "1", "share_type": 0, "url": null},
            {"id": 7, "share_type": 3, "url": "https://cloud.example.com/s/AbC"}
        ]}});
        assert_eq!(existing_link(&list), Some(("https://cloud.example.com/s/AbC".into(), "7".into())));
        assert_eq!(existing_link(&serde_json::json!({"ocs": {"data": []}})), None);
        let answer = |status: u16, text: &str| Answer {
            status: reqwest::StatusCode::from_u16(status).unwrap(),
            json: serde_json::from_str(text).unwrap_or(Value::Null),
            text: text.into(),
            headers: Default::default(),
        };
        let created = answer(200, r#"{"ocs":{"meta":{"statuscode":200},"data":{"id":"12","url":"https://c.example.com/s/X"}}}"#);
        assert_eq!(read_share(&created).unwrap(), ("https://c.example.com/s/X".into(), "12".into()));
        let password = answer(403, r#"{"ocs":{"meta":{"statuscode":403,"message":"Password needs to be set"},"data":[]}}"#);
        assert!(read_share(&password).unwrap_err().to_string().contains("requires a password"));
        // The XML an error may still come as.
        let xml = answer(400, "<?xml version=\"1.0\"?><ocs><meta><statuscode>400</statuscode><message>Enforced password protection</message></meta></ocs>");
        assert!(read_share(&xml).unwrap_err().to_string().contains("requires a password"));
        let missing = answer(404, r#"{"ocs":{"meta":{"statuscode":404,"message":"Wrong path"}}}"#);
        assert_eq!(read_share(&missing).unwrap_err().to_string(), "Nextcloud couldn’t share the file.");
        assert!(matches!(read_share(&answer(401, "")), Err(StorageError::InvalidLogin)));
    }

    #[tokio::test]
    async fn uploads_then_shares_and_reuses_a_share() {
        let (server, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("MKCOL", _) => Reply::text(201, ""),
            ("PUT", _) => Reply::text(201, ""),
            ("GET", SHARES_PATH) if request.query("path").as_deref() == Some("/Aktar/a/b.png") => {
                Reply::json(200, r#"{"ocs":{"meta":{"statuscode":200},"data":[{"id":"5","share_type":3,"url":"https://c.example.com/s/OLD"}]}}"#)
            }
            ("GET", SHARES_PATH) => Reply::json(200, r#"{"ocs":{"meta":{"statuscode":200},"data":[]}}"#),
            ("POST", SHARES_PATH) => Reply::json(200, r#"{"ocs":{"meta":{"statuscode":200},"data":{"id":"9","url":"https://c.example.com/s/NEW"}}}"#),
            ("DELETE", _) => Reply::json(404, "{}"),
            _ => Reply::text(500, ""),
        })
        .await;
        let storage = provider(&server, "me", "download");
        let file = temp_file("c.png", b"png");
        let result = storage.upload(&file, "c.png", "image/png", Arc::new(Progress::default()), false).await.unwrap();
        assert_eq!(result.public_url, "https://c.example.com/s/NEW/download");
        assert_eq!(result.remote.unwrap().link_id.as_deref(), Some("9"));
        let seen = requests(&log);
        let post = seen.iter().find(|request| request.method == "POST").unwrap();
        assert_eq!(post.form("path").as_deref(), Some("/Aktar/c.png"));
        assert_eq!((post.form("shareType").as_deref(), post.form("permissions").as_deref()), (Some("3"), Some("1")));
        assert_eq!(post.header("ocs-apirequest"), Some("true"));
        assert!(post.header("authorization").unwrap().starts_with("Basic "));
        assert!(seen.iter().any(|request| request.method == "PUT" && request.path() == "/remote.php/dav/files/me/Aktar/c.png"));
        // An existing public share is reused.
        let page = provider(&server, "me", "page");
        let link = page.link("a/b.png").await.unwrap();
        assert_eq!((link.url.as_str(), link.remote.unwrap().link_id.as_deref()), ("https://c.example.com/s/OLD", Some("5")));
        // A share that's gone counts as deleted.
        page.delete_share("5").await.unwrap();
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[tokio::test]
    async fn test_connection_finds_the_user_and_makes_the_folder() {
        let (server, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/status.php") => Reply::json(200, r#"{"installed":true,"productname":"Nextcloud","versionstring":"31.0.2"}"#),
            ("GET", "/ocs/v2.php/cloud/user") => Reply::json(200, r#"{"ocs":{"meta":{"statuscode":200},"data":{"id":"real-id"}}}"#),
            ("PROPFIND", _) => Reply::text(404, ""),
            ("MKCOL", _) | ("PUT", _) => Reply::text(201, ""),
            ("GET", SHARES_PATH) => Reply::json(200, r#"{"ocs":{"data":[]}}"#),
            ("POST", SHARES_PATH) => Reply::json(200, r#"{"ocs":{"meta":{"statuscode":200},"data":{"id":"3","url":"https://c.example.com/s/T"}}}"#),
            ("DELETE", _) => Reply::text(204, ""),
            _ => Reply::text(500, ""),
        })
        .await;
        let result = provider(&server, "", "page").test_connection().await.unwrap();
        assert_eq!(result.nextcloud_user_id.as_deref(), Some("real-id"));
        assert!(result.writable);
        assert!(result.notes.iter().any(|note| note == "Nextcloud 31.0.2"));
        assert!(result.notes.iter().any(|note| note.contains("https://c.example.com/s/T")));
        let seen = requests(&log);
        assert!(seen.iter().any(|request| request.method == "MKCOL" && request.path() == "/remote.php/dav/files/real-id/Aktar/"));
        assert!(seen.iter().any(|request| request.method == "DELETE" && request.path() == format!("{SHARES_PATH}/3")));
    }

    #[tokio::test]
    async fn test_connection_tells_other_servers_and_wrong_logins() {
        let (server, _) = serve(|_| Reply::text(404, "nope")).await;
        let error = provider(&server, "", "page").test_connection().await.unwrap_err();
        assert!(error.to_string().contains("doesn’t look like a Nextcloud"), "{error}");
        let (server, _) = serve(|request| match request.path() {
            "/status.php" => Reply::json(200, r#"{"installed":true}"#),
            _ => Reply::json(401, "{}"),
        })
        .await;
        assert!(matches!(provider(&server, "", "page").test_connection().await, Err(StorageError::InvalidLogin)));
    }
}
