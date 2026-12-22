//! pCloud destinations (the Mac repo's docs/more-destinations.md,
//! "pCloud"): files go into a folder of the user's pCloud through its API,
//! and links are pCloud public links (pages with a download button; the API
//! gives no permanent direct file links), so `Capabilities::key_links` is
//! false and each link is a request.
//!
//! Signing in is OAuth's token flow (no client secret in the app): the
//! browser goes to pCloud's authorize page and comes back on
//! `aktar://pcloud#access_token=...&hostname=...` (see `deeplink`). The
//! hostname (`api.pcloud.com` in the US, `eapi.pcloud.com` in Europe) is
//! the destination's endpoint, the token its secret.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Method;
use serde_json::Value;

use super::backend::Link;
use super::rest::{self, RequestExt, CountedFile};
use super::{probe, BucketListing, BucketObject, ConnectionResult, Progress, StorageError, UploadResult};
use crate::credentials::StorageCredentials;
use crate::destinations::DestinationConfig;
use crate::history::RemoteIds;
use crate::t;

/// Aktar's app registered with pCloud (redirect `aktar://pcloud`). If this
/// were empty, "Sign in with pCloud" would say it isn't configured in this
/// build.
pub const CLIENT_ID: &str = "k5XVD2l2EiV";
pub const REDIRECT_URI: &str = "aktar://pcloud";
pub const DEFAULT_FOLDER: &str = "/Aktar";
/// The waits before trying a call pCloud answered 5000 / 5001 again.
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

pub fn is_configured() -> bool {
    !CLIENT_ID.is_empty()
}

/// The page that asks the user to let Aktar in, or None without a client id.
pub fn authorize_url(state: &str) -> Option<String> {
    if !is_configured() {
        return None;
    }
    let mut url = url::Url::parse("https://my.pcloud.com/oauth2/authorize").ok()?;
    url.query_pairs_mut()
        .append_pair("client_id", CLIENT_ID)
        .append_pair("response_type", "token")
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("state", state);
    Some(url.to_string())
}

/// What the sign-in's redirect carried.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignIn {
    pub access_token: String,
    /// The API host, which becomes the endpoint.
    pub hostname: String,
    #[serde(skip)]
    pub state: Option<String>,
}

/// Reads `aktar://pcloud#access_token=...&locationid=...&hostname=...`. Only
/// pCloud's own API hosts are taken (a link from elsewhere can't point the
/// token at another server); without a hostname, `locationid` 2 is Europe.
pub fn parse_redirect(link: &str) -> Option<SignIn> {
    let fragment = link.split_once('#')?.1;
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(fragment.as_bytes()).into_owned().collect();
    let get = |name: &str| pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.trim().to_string()).filter(|value| !value.is_empty());
    let access_token = get("access_token")?;
    let hostname = match get("hostname").map(|host| host.to_ascii_lowercase()) {
        Some(host) if host == "api.pcloud.com" || host == "eapi.pcloud.com" => host,
        Some(_) => return None,
        None if get("locationid").as_deref() == Some("2") => "eapi.pcloud.com".into(),
        None => "api.pcloud.com".into(),
    };
    Some(SignIn { access_token, hostname, state: get("state") })
}

/// pCloud's error codes in the spec's words; 5000 / 5001 are its own
/// trouble and tried again.
fn pcloud_error(code: i64, message: &str) -> StorageError {
    match code {
        1000 | 2000 | 2094 => StorageError::Unknown(t!("pCloud signed you out. Sign in again.")),
        2003 => StorageError::Refused,
        2005 => StorageError::Unknown(t!("Folder not found.")),
        2008 => StorageError::OutOfSpace,
        2014 => StorageError::Unknown(t!("Verify your pCloud email address to make public links.")),
        4000 => StorageError::Unknown(t!("Too many sign-in attempts. Wait a few minutes.")),
        5000 | 5001 => StorageError::Server(format!("pCloud: {message} ({code})")),
        _ => StorageError::Unknown(format!("pCloud: {message} ({code})")),
    }
}

/// Codes that mean "no such file or folder". 2055 ("File or folder not
/// found.") is what pCloud answers `stat` with now; its docs only list the
/// older codes.
const MISSING: [i64; 4] = [2002, 2005, 2009, 2055];

pub struct PcloudProvider {
    config: DestinationConfig,
    api: url::Url,
    token: String,
    folder: String,
}

impl PcloudProvider {
    pub fn new(config: DestinationConfig, credentials: StorageCredentials) -> Result<Self, StorageError> {
        let api = rest::server_url(&config.endpoint)?;
        let folder = match config.bucket.trim().trim_end_matches('/') {
            "" => DEFAULT_FOLDER.to_string(),
            folder if folder.starts_with('/') => folder.to_string(),
            folder => format!("/{folder}"),
        };
        if crate::bucket::has_dot_segment(&folder) {
            return Err(StorageError::Unknown(t!("The folder can’t contain “..”.")));
        }
        Ok(Self { config, api, token: credentials.secret_access_key, folder })
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    /// `<folder>/<key>`, refusing "." and "..".
    fn path(&self, key: &str) -> Result<String, StorageError> {
        if crate::bucket::has_dot_segment(key) {
            return Err(StorageError::Unknown(t!("A name or path can’t have “.” or “..” as a folder or file name.")));
        }
        let key = key.trim_matches('/');
        Ok(if key.is_empty() { self.folder.clone() } else { format!("{}/{key}", self.folder) })
    }

    fn request(&self, method: Method, call: &str) -> reqwest::RequestBuilder {
        rest::client().request(method, rest::join(&self.api, &format!("/{call}"))).query(&[("access_token", self.token.as_str())])
    }

    /// One API call and its `result` code (5000 / 5001 tried again).
    async fn call_code(&self, call: &str, params: &[(&str, &str)]) -> Result<(i64, Value), StorageError> {
        let mut attempt = 0;
        loop {
            let answer = rest::send(|| self.request(Method::GET, call).query(params).timeout(rest::REQUEST_TIMEOUT), true).await?;
            if !answer.ok() {
                return Err(rest::status_error(answer.status));
            }
            let code = answer.json.get("result").and_then(Value::as_i64).ok_or_else(|| StorageError::Unknown(t!("The server’s answer couldn’t be read.")))?;
            if matches!(code, 5000 | 5001) && attempt < RETRY_DELAYS.len() {
                tokio::time::sleep(RETRY_DELAYS[attempt]).await;
                attempt += 1;
                continue;
            }
            return Ok((code, answer.json));
        }
    }

    /// One API call; its `result` 0 is success, anything else an error.
    async fn call(&self, call: &str, params: &[(&str, &str)]) -> Result<Value, StorageError> {
        let (code, json) = self.call_code(call, params).await?;
        check(&json).map(|()| json).map_err(|error| if code == 0 { StorageError::Unknown(error.to_string()) } else { error })
    }

    /// `call` where a missing file or folder is None.
    async fn call_found(&self, call: &str, params: &[(&str, &str)]) -> Result<Option<Value>, StorageError> {
        let (code, json) = self.call_code(call, params).await?;
        if MISSING.contains(&code) {
            return Ok(None);
        }
        check(&json).map(|()| Some(json))
    }

    /// Makes `folder` (absolute) and each folder above it; its folder id.
    async fn make_folders(&self, folder: &str) -> Result<String, StorageError> {
        let mut path = String::new();
        let mut id = "0".to_string();
        for segment in folder.split('/').filter(|segment| !segment.is_empty()) {
            path.push('/');
            path.push_str(segment);
            let json = self.call("createfolderifnotexists", &[("path", &path)]).await?;
            id = json.pointer("/metadata/folderid").and_then(rest::text_of).unwrap_or_default();
        }
        Ok(id)
    }

    fn parent(path: &str) -> &str {
        path.rsplit_once('/').map_or("/", |(parent, _)| if parent.is_empty() { "/" } else { parent })
    }

    /// The file's public link, made (or found) for its id.
    async fn public_link(&self, file_id: &str) -> Result<(String, Option<String>), StorageError> {
        let json = self.call("getfilepublink", &[("fileid", file_id)]).await?;
        let link = json.get("link").and_then(Value::as_str).filter(|link| !link.is_empty()).ok_or_else(|| StorageError::Unknown(t!("The server’s answer couldn’t be read.")))?;
        Ok((link.to_string(), json.get("linkid").and_then(rest::text_of)))
    }

    pub async fn link(&self, key: &str) -> Result<Link, StorageError> {
        let path = self.path(key)?;
        let stat = self.call("stat", &[("path", &path)]).await?;
        let file_id = stat.pointer("/metadata/fileid").and_then(rest::text_of).unwrap_or_default();
        let (url, link_id) = self.public_link(&file_id).await?;
        Ok(Link { url, remote: Some(RemoteIds { id: Some(file_id), link_id, created: None }) })
    }

    pub async fn delete_public_link(&self, link_id: &str) -> Result<(), StorageError> {
        let (code, json) = self.call_code("deletepublink", &[("linkid", link_id)]).await?;
        // A link that's gone (pCloud's 7xxx) counts as done.
        if (7000..8000).contains(&code) {
            return Ok(());
        }
        check(&json)
    }

    /// `userinfo` (email and quota), the folder, a test upload, its public
    /// link and both deleted.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        let user = self.call("userinfo", &[]).await?;
        let mut notes = Vec::new();
        if let Some(email) = user.get("email").and_then(Value::as_str) {
            let gib = |bytes: Option<f64>| bytes.map(|bytes| format!("{:.1} GB", bytes / 1_000_000_000.0)).unwrap_or_default();
            notes.push(t!("Signed in as {0} ({1} of {2} used).", email, gib(user.get("usedquota").and_then(Value::as_f64)), gib(user.get("quota").and_then(Value::as_f64))));
        }
        self.make_folders(&self.folder).await?;
        let folder = std::env::temp_dir().join(format!("aktar-pcloud-test-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).map_err(|error| StorageError::Unknown(error.to_string()))?;
        let file = folder.join("aktar-test.png");
        let test_key = format!("_aktar_test_{}.png", &uuid::Uuid::new_v4().to_string().to_uppercase()[..8]);
        let uploaded = async {
            std::fs::write(&file, super::http::TEST_PNG).map_err(|error| StorageError::Unknown(error.to_string()))?;
            self.upload(&file, &test_key, "image/png", Arc::new(Progress::default()), false).await
        }
        .await;
        let _ = std::fs::remove_dir_all(&folder);
        let uploaded = uploaded?;
        let public_link = Some(probe(&uploaded.public_url).await);
        if let Some(link_id) = uploaded.remote.as_ref().and_then(|remote| remote.link_id.as_deref()) {
            let _ = self.delete_public_link(link_id).await;
        }
        let _ = self.delete(&test_key).await;
        Ok(ConnectionResult { bucket_reachable: true, writable: true, public_link, uploaded_link: Some(uploaded.public_url), notes, ..Default::default() })
    }

    /// The folders, then `uploadfile` (multipart, streamed), then its
    /// public link. A name that's taken is replaced (the old file and its
    /// link go first) unless `only_if_new`.
    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        content_type: &str,
        progress: Arc<Progress>,
        only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        let target = self.path(object_key)?;
        let (parent, name) = (Self::parent(&target).to_string(), crate::util::last_component(&target).to_string());
        let folder_id = self.make_folders(&parent).await.map_err(rest::as_upload_error)?;
        if self.call_found("stat", &[("path", &target)]).await?.is_some() {
            if only_if_new {
                return Err(StorageError::AlreadyExists);
            }
            self.call("deletefile", &[("path", &target)]).await?;
        }
        let (body_path, body_type) = rest::multipart_file(Vec::new(), "file", &name, content_type, path).await?;
        let sent = async {
            let body = CountedFile::open(&body_path, progress).await?;
            let params = [("folderid", folder_id.as_str()), ("filename", name.as_str()), ("nopartial", "1")];
            let answer = rest::send(
                || self.request(Method::POST, "uploadfile").query(&params).header("Content-Type", &body_type).header("Content-Length", body.size).body(body.body()),
                true,
            )
            .await
            .map_err(rest::as_upload_error)?;
            body.done();
            Ok::<_, StorageError>((answer, body.size))
        }
        .await;
        let _ = tokio::fs::remove_file(&body_path).await;
        let (answer, _) = sent?;
        if !answer.ok() {
            return Err(rest::status_error(answer.status));
        }
        check(&answer.json)?;
        let file_id = answer
            .json
            .pointer("/fileids/0")
            .and_then(rest::text_of)
            .or_else(|| answer.json.pointer("/metadata/0/fileid").and_then(rest::text_of))
            .ok_or_else(|| StorageError::Unknown(t!("The server’s answer couldn’t be read.")))?;
        let size = tokio::fs::metadata(path).await.map(|metadata| metadata.len()).unwrap_or_default();
        let (url, link_id) = self.public_link(&file_id).await?;
        Ok(UploadResult {
            object_key: object_key.to_string(),
            public_url: url,
            byte_size: size as i64,
            deletion_url: None,
            thumbnail_url: None,
            remote: Some(RemoteIds { id: Some(file_id), link_id, created: None }),
        })
    }

    pub async fn put_bytes(&self, object_key: &str, data: Vec<u8>, content_type: &str) -> Result<(), StorageError> {
        let file = std::env::temp_dir().join(format!("aktar-pcloud-put-{}", crate::util::new_id()));
        tokio::fs::write(&file, data).await.map_err(|error| StorageError::Unknown(error.to_string()))?;
        let result = self.upload(&file, object_key, content_type, Arc::new(Progress::default()), false).await;
        let _ = tokio::fs::remove_file(&file).await;
        result.map(|_| ())
    }

    pub async fn put_page(&self, object_key: &str, html: String) -> Result<(), StorageError> {
        self.put_bytes(object_key, html.into_bytes(), crate::share_page::CONTENT_TYPE).await
    }

    /// `getfilelink`, then the file from the host it names.
    async fn fetch(&self, key: &str) -> Result<Option<reqwest::Response>, StorageError> {
        let path = self.path(key)?;
        let Some(json) = self.call_found("getfilelink", &[("path", &path)]).await? else { return Ok(None) };
        let host = json.pointer("/hosts/0").and_then(Value::as_str).unwrap_or_default();
        let file_path = json.get("path").and_then(Value::as_str).unwrap_or_default();
        let url = if host.contains("://") { format!("{host}{file_path}") } else { format!("https://{host}{file_path}") };
        let response = rest::client().get(url).send().await.map_err(rest::connection_error)?;
        if !response.status().is_success() {
            return Err(rest::status_error(response.status()));
        }
        Ok(Some(response))
    }

    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, StorageError> {
        let Some(mut response) = self.fetch(key).await? else { return Ok(None) };
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(rest::connection_error)? {
            data.extend_from_slice(&chunk);
            if data.len() as u64 > max_bytes {
                return Err(StorageError::Unknown("The object is too large.".into()));
            }
        }
        Ok(Some((data, None)))
    }

    pub async fn download(&self, key: &str, destination: &Path, max_bytes: u64) -> Result<bool, StorageError> {
        let Some((data, _)) = self.get_small(key, max_bytes).await? else { return Ok(false) };
        tokio::fs::write(destination, data).await.map_err(|error| StorageError::Unknown(error.to_string()))?;
        Ok(true)
    }

    /// `deletefile` (one that's gone counts as done); a folder key with
    /// `deletefolder`, which leaves a folder that isn't empty.
    pub async fn delete(&self, object_key: &str) -> Result<(), StorageError> {
        let path = self.path(object_key)?;
        if object_key.ends_with('/') {
            if path == self.folder {
                return Ok(());
            }
            let (code, json) = self.call_code("deletefolder", &[("path", &path)]).await?;
            // Gone, or not empty (2006): left as it is.
            return if MISSING.contains(&code) || code == 2006 { Ok(()) } else { check(&json) };
        }
        self.call_found("deletefile", &[("path", &path)]).await.map(|_| ())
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
        let Some(json) = self.call_found("stat", &[("path", &path)]).await? else { return Ok(None) };
        let Some(metadata) = json.get("metadata").filter(|metadata| metadata.get("isfolder").and_then(Value::as_bool) != Some(true)) else { return Ok(None) };
        Ok(Some(object(key.to_string(), metadata)))
    }

    pub async fn list(&self, prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        let prefix = folder_prefix(prefix);
        let path = self.path(&prefix)?;
        let mut listing = BucketListing { prefix: prefix.clone(), folders: Vec::new(), objects: Vec::new(), next_continuation_token: None };
        let Some(json) = self.call_found("listfolder", &[("path", &path)]).await? else { return Ok(listing) };
        collect(json.pointer("/metadata/contents"), &prefix, false, &mut listing);
        Ok(listing)
    }

    pub async fn list_recursively(&self, prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        let prefix = folder_prefix(prefix);
        let path = self.path(&prefix)?;
        let mut listing = BucketListing { prefix: prefix.clone(), folders: Vec::new(), objects: Vec::new(), next_continuation_token: None };
        let Some(json) = self.call_found("listfolder", &[("path", &path), ("recursive", "1")]).await? else { return Ok(listing) };
        collect(json.pointer("/metadata/contents"), &prefix, true, &mut listing);
        Ok(listing)
    }

    pub async fn copy(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        let (from, to) = (self.path(source_key)?, self.path(destination_key)?);
        self.make_folders(Self::parent(&to)).await?;
        self.call("copyfile", &[("path", &from), ("topath", &to)]).await.map(|_| ())
    }

    /// A public link follows its file, so short links need nothing.
    pub async fn rename(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        let (from, to) = (self.path(source_key)?, self.path(destination_key)?);
        self.make_folders(Self::parent(&to)).await?;
        self.call("renamefile", &[("path", &from), ("topath", &to)]).await.map(|_| ())
    }

    pub async fn create_folder(&self, prefix: &str) -> Result<(), StorageError> {
        let path = self.path(&folder_prefix(prefix))?;
        self.make_folders(&path).await.map(|_| ())
    }
}

/// `result` 0, or the error it is.
fn check(json: &Value) -> Result<(), StorageError> {
    match json.get("result").and_then(Value::as_i64) {
        Some(0) => Ok(()),
        Some(code) => Err(pcloud_error(code, json.get("error").and_then(Value::as_str).unwrap_or_default())),
        None => Err(StorageError::Unknown(t!("The server’s answer couldn’t be read."))),
    }
}

fn object(key: String, metadata: &Value) -> BucketObject {
    BucketObject {
        key,
        size: metadata.get("size").and_then(Value::as_i64).unwrap_or_default(),
        last_modified: metadata
            .get("modified")
            .and_then(Value::as_str)
            .and_then(|date| chrono::DateTime::parse_from_rfc2822(date.trim()).ok())
            .map(|date| date.timestamp_millis()),
        etag: None,
    }
}

/// A `listfolder` answer's entries under `prefix`, nested ones too when
/// `deep`.
fn collect(contents: Option<&Value>, prefix: &str, deep: bool, listing: &mut BucketListing) {
    for entry in contents.and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = entry.get("name").and_then(Value::as_str) else { continue };
        if entry.get("isfolder").and_then(Value::as_bool) == Some(true) {
            let folder = format!("{prefix}{name}/");
            listing.folders.push(folder.clone());
            if deep {
                collect(entry.get("contents"), &folder, true, listing);
            }
        } else {
            listing.objects.push(object(format!("{prefix}{name}"), entry));
        }
    }
}

fn folder_prefix(raw: &str) -> String {
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_server::{requests, serve, temp_file, Reply};
    use super::*;

    fn provider(api: &str) -> PcloudProvider {
        let mut config: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "P", "name": "pCloud", "preset": "pcloud", "endpoint": api, "region": "", "bucket": "Aktar",
            "publicBaseURL": "https://ignored.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false,
        }))
        .unwrap();
        config.sanitize();
        assert!(config.public_base_url.is_empty());
        PcloudProvider::new(config, StorageCredentials { secret_access_key: "tok".into(), ..Default::default() }).unwrap()
    }

    #[test]
    fn reads_the_sign_in_redirect() {
        let sign_in = parse_redirect("aktar://pcloud#access_token=AbC&token_type=bearer&uid=1&locationid=2&hostname=eapi.pcloud.com&state=s1").unwrap();
        assert_eq!((sign_in.access_token.as_str(), sign_in.hostname.as_str(), sign_in.state.as_deref()), ("AbC", "eapi.pcloud.com", Some("s1")));
        assert_eq!(parse_redirect("aktar://pcloud#access_token=AbC&locationid=2").unwrap().hostname, "eapi.pcloud.com");
        assert_eq!(parse_redirect("aktar://pcloud#access_token=AbC").unwrap().hostname, "api.pcloud.com");
        // Another host would get the token: refused.
        assert_eq!(parse_redirect("aktar://pcloud#access_token=AbC&hostname=evil.example.com"), None);
        assert_eq!(parse_redirect("aktar://pcloud#error=access_denied"), None);
        // Not registered yet: no sign-in page.
        assert_eq!(authorize_url("s").is_some(), is_configured());
    }

    #[test]
    fn words_error_codes() {
        assert_eq!(pcloud_error(2094, "Invalid token").to_string(), "pCloud signed you out. Sign in again.");
        assert!(matches!(pcloud_error(2008, ""), StorageError::OutOfSpace));
        assert!(pcloud_error(5000, "Internal").is_transient());
        assert!(!pcloud_error(2003, "").is_transient());
        let capabilities = provider("https://api.pcloud.com").config().capabilities();
        assert!(capabilities.keys && !capabilities.key_links && !capabilities.share_pages && capabilities.list);
    }

    #[tokio::test]
    async fn uploads_links_lists_and_deletes() {
        let (api, log) = serve(|request| {
            assert_eq!(request.query("access_token").as_deref(), Some("tok"));
            match request.path() {
                "/createfolderifnotexists" => Reply::json(200, r#"{"result":0,"metadata":{"folderid":42}}"#),
                "/stat" if request.query("path").as_deref() == Some("/Aktar/a/old.png") => Reply::json(200, r#"{"result":0,"metadata":{"fileid":7,"size":3,"modified":"Thu, 21 Mar 2013 18:31:47 +0000"}}"#),
                "/stat" => Reply::json(200, r#"{"result":2055,"error":"File or folder not found."}"#),
                "/uploadfile" => Reply::json(200, r#"{"result":0,"fileids":[99],"metadata":[{"fileid":99}]}"#),
                "/getfilepublink" => Reply::json(200, r#"{"result":0,"link":"https://u.pcloud.link/publink/show?code=XZ","linkid":5}"#),
                "/deletefile" => Reply::json(200, r#"{"result":2009,"error":"File not found."}"#),
                "/listfolder" => Reply::json(200, r#"{"result":0,"metadata":{"contents":[{"name":"sub","isfolder":true,"contents":[{"name":"x.png","isfolder":false,"size":1}]},{"name":"a.png","isfolder":false,"size":4}]}}"#),
                _ => Reply::json(200, r#"{"result":5000,"error":"?"}"#),
            }
        })
        .await;
        let storage = provider(&api);
        let file = temp_file("n.png", b"png!");
        let result = storage.upload(&file, "a/new.png", "image/png", Arc::new(Progress::default()), true).await.unwrap();
        assert_eq!(result.public_url, "https://u.pcloud.link/publink/show?code=XZ");
        let remote = result.remote.unwrap();
        assert_eq!((remote.id.as_deref(), remote.link_id.as_deref()), (Some("99"), Some("5")));
        let seen = requests(&log);
        let upload = seen.iter().find(|request| request.path() == "/uploadfile").unwrap();
        assert_eq!((upload.query("folderid").as_deref(), upload.query("filename").as_deref(), upload.query("nopartial").as_deref()), (Some("42"), Some("new.png"), Some("1")));
        assert!(upload.text().contains("name=\"file\"; filename=\"new.png\""));
        assert_eq!(seen.iter().filter(|request| request.path() == "/createfolderifnotexists").map(|request| request.query("path").unwrap()).collect::<Vec<_>>(), ["/Aktar", "/Aktar/a"]);
        // Only if new: a taken name is refused.
        assert!(matches!(storage.upload(&file, "a/old.png", "image/png", Arc::new(Progress::default()), true).await, Err(StorageError::AlreadyExists)));
        let info = storage.object_info("a/old.png").await.unwrap().unwrap();
        assert_eq!((info.size, info.last_modified), (3, Some(1_363_890_707_000)));
        assert!(storage.object_info("a/none.png").await.unwrap().is_none());
        // Gone counts as deleted.
        storage.delete("a/none.png").await.unwrap();
        let listing = storage.list("", None).await.unwrap();
        assert_eq!((listing.folders.clone(), listing.objects.len()), (vec!["sub/".to_string()], 1));
        let all = storage.list_recursively("", None).await.unwrap();
        assert_eq!(all.objects.iter().map(|object| object.key.as_str()).collect::<Vec<_>>(), ["sub/x.png", "a.png"]);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
