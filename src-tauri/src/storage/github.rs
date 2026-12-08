//! GitHub repository destinations (the Mac repo's
//! docs/more-destinations.md, "GitHub repository"): files are committed to
//! a branch through the REST API's contents endpoints and linked through
//! jsDelivr, raw.githubusercontent.com, GitHub Pages or any URL in front
//! of the repository. Moves and copies are one commit through the Git Data
//! API. Writes to one repository go one at a time: GitHub answers 409 when
//! contents writes run at once.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use reqwest::Method;
use serde_json::{json, Value};

use super::rest::{self, RequestExt, Answer};
use super::{probe, BucketListing, BucketObject, ConnectionResult, PublicLinkCheck, Progress, StorageError, UploadResult};
use crate::credentials::StorageCredentials;
use crate::destinations::DestinationConfig;
use crate::history::RemoteIds;
use crate::output::{encode_copy_source, resolve_public_url};
use crate::t;

pub const DEFAULT_API: &str = "https://api.github.com";
/// GitHub repositories aren't meant for bigger files (a choice: the
/// contents API's own limit isn't documented).
const MAX_BYTES: u64 = 50 * 1024 * 1024;

/// "owner/repo" from what was typed: that, or a pasted github.com URL.
pub fn parse_repository(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim().trim_end_matches('/');
    let path = match url::Url::parse(trimmed) {
        Ok(url) if url.has_host() => url.path().trim_matches('/').to_string(),
        _ => trimmed.trim_start_matches("github.com/").to_string(),
    };
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let owner = parts.next()?.to_string();
    let repo = parts.next()?.trim_end_matches(".git").to_string();
    let valid = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) && part != "." && part != "..";
    (valid(&owner) && valid(&repo)).then_some((owner, repo))
}

/// Whether a Public Base URL is one of the repository's own link styles
/// (jsDelivr, raw.githubusercontent.com), which serve HTML as text, or a
/// custom one (GitHub Pages, a CDN), which can serve share pages.
pub fn is_custom_link(public_base_url: &str) -> bool {
    let trimmed = public_base_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let with_scheme = if trimmed.contains("://") { trimmed.to_string() } else { format!("https://{trimmed}") };
    let host = url::Url::parse(&with_scheme).ok().and_then(|url| url.host_str().map(str::to_ascii_lowercase)).unwrap_or_default();
    !matches!(host.as_str(), "cdn.jsdelivr.net" | "raw.githubusercontent.com")
}

/// One lock per repository, so its writes go one at a time.
fn write_lock(repository: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(Default::default).lock().unwrap().entry(repository.to_ascii_lowercase()).or_default().clone()
}

pub struct GithubProvider {
    config: DestinationConfig,
    api: url::Url,
    owner: String,
    repo: String,
    token: String,
}

impl GithubProvider {
    pub fn new(config: DestinationConfig, credentials: StorageCredentials) -> Result<Self, StorageError> {
        let (owner, repo) = parse_repository(&config.bucket).ok_or_else(|| StorageError::Unknown(t!("Enter the repository as owner/repo.")))?;
        let endpoint = if config.endpoint.trim().is_empty() { DEFAULT_API } else { config.endpoint.trim() };
        let api = rest::server_url(endpoint)?;
        Ok(Self { config, api, owner, repo, token: credentials.secret_access_key })
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    fn branch(&self) -> Result<&str, StorageError> {
        self.config.github_branch.as_deref().filter(|branch| !branch.is_empty()).ok_or_else(|| StorageError::Unknown(t!("Enter the branch, or run Test Connection to use the repository’s default one.")))
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        rest::client()
            .request(method, rest::join(&self.api, &format!("/repos/{}/{}{path}", self.owner, self.repo)))
            .bearer_auth(&self.token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", concat!("Aktar/", env!("CARGO_PKG_VERSION")))
            .timeout(rest::REQUEST_TIMEOUT)
    }

    fn contents_path(key: &str) -> Result<String, StorageError> {
        let key = key.trim_matches('/');
        if crate::bucket::has_dot_segment(key) {
            return Err(StorageError::Unknown(t!("A name or path can’t have “.” or “..” as a folder or file name.")));
        }
        Ok(if key.is_empty() { "/contents".to_string() } else { format!("/contents/{}", encode_copy_source(key)) })
    }

    /// What a failed answer means, in GitHub's terms.
    fn error(&self, answer: &Answer) -> StorageError {
        github_error(answer, &self.repository())
    }

    /// The file's blob sha and size at `key`, or None.
    async fn entry(&self, key: &str) -> Result<Option<(String, i64)>, StorageError> {
        let path = Self::contents_path(key)?;
        let branch = self.branch()?.to_string();
        let answer = rest::send(|| self.request(Method::GET, &path).query(&[("ref", branch.as_str())]), true).await?;
        if answer.status.as_u16() == 404 {
            return Ok(None);
        }
        if !answer.ok() {
            return Err(self.error(&answer));
        }
        // A folder answers with a list.
        if answer.json.get("type").and_then(Value::as_str) != Some("file") {
            return Ok(None);
        }
        let sha = answer.json.get("sha").and_then(Value::as_str).unwrap_or_default().to_string();
        Ok(Some((sha, answer.json.get("size").and_then(Value::as_i64).unwrap_or_default())))
    }

    /// One contents `PUT`. With `only_if_new`, no sha is sent, so a path
    /// that exists is refused (422): exactly "only if new". Otherwise the
    /// file there (if any) is replaced. Returns the new blob's sha.
    async fn put(&self, key: &str, data: &[u8], only_if_new: bool) -> Result<String, StorageError> {
        if data.len() as u64 > MAX_BYTES {
            return Err(StorageError::Unknown(t!("GitHub repositories aren’t meant for files over 50 MB.")));
        }
        let lock = write_lock(&self.repository());
        let _guard = lock.lock().await;
        let path = Self::contents_path(key)?;
        let branch = self.branch()?.to_string();
        let content = base64::engine::general_purpose::STANDARD.encode(data);
        let mut tries = 0;
        loop {
            let existing = if only_if_new { None } else { self.entry(key).await?.map(|(sha, _)| sha) };
            let mut body = json!({ "message": format!("Upload {key}"), "content": content, "branch": branch });
            if let Some(sha) = &existing {
                body["sha"] = sha.clone().into();
            }
            let answer = rest::send(|| self.request(Method::PUT, &path).json(&body), true).await?;
            match answer.status.as_u16() {
                200 | 201 => {
                    if existing.is_some() {
                        self.purge(key);
                    }
                    return Ok(answer.json.pointer("/content/sha").and_then(Value::as_str).unwrap_or_default().to_string());
                }
                422 if only_if_new => return Err(StorageError::AlreadyExists),
                // The branch moved (or a write raced): read again, once.
                409 if tries == 0 => tries += 1,
                _ => return Err(self.error(&answer)),
            }
        }
    }

    /// jsDelivr keeps a branch's file for hours: a replaced or deleted
    /// one is purged, best effort, not awaited.
    fn purge(&self, key: &str) {
        if !self.config.public_base_url.contains("cdn.jsdelivr.net") {
            return;
        }
        let Ok(branch) = self.branch() else { return };
        let url = format!("https://purge.jsdelivr.net/gh/{}/{}@{branch}/{}", self.owner, self.repo, encode_copy_source(key));
        tauri::async_runtime::spawn(async move {
            let _ = rest::client().get(url).timeout(Duration::from_secs(30)).send().await;
        });
    }

    /// The repository (can the token push, is it private), the branch,
    /// then a test upload under the path template's folder, its link
    /// (jsDelivr can take a few seconds the first time) and its delete.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        let repo = rest::send(|| self.request(Method::GET, ""), true).await?;
        if !repo.ok() {
            return Err(self.error(&repo));
        }
        let default_branch = repo.json.get("default_branch").and_then(Value::as_str).unwrap_or("main").to_string();
        if repo.json.pointer("/permissions/push").and_then(Value::as_bool) == Some(false) {
            return Err(cannot_write(&self.repository()));
        }
        let mut notes = Vec::new();
        if repo.json.get("private").and_then(Value::as_bool) == Some(true) && !is_custom_link(&self.config.public_base_url) {
            notes.push(t!("This repository is private, so these links won’t open for others."));
        }
        let branch = self.config.github_branch.clone().filter(|branch| !branch.is_empty()).unwrap_or_else(|| default_branch.clone());
        let mut config = self.config.clone();
        config.github_branch = Some(branch.clone());
        let tester = GithubProvider { config, api: self.api.clone(), owner: self.owner.clone(), repo: self.repo.clone(), token: self.token.clone() };
        let found = rest::send(|| tester.request(Method::GET, &format!("/branches/{}", encode_copy_source(&branch))), true).await?;
        if found.status.as_u16() == 404 {
            return Err(StorageError::Unknown(t!("Branch not found: {0}", branch)));
        }
        if !found.ok() {
            return Err(tester.error(&found));
        }

        let key = format!("{}aktar-test.png", template_folder(&self.config.object_path_template));
        tester.put(&key, super::http::TEST_PNG, false).await?;
        let mut public_link = None;
        if !self.config.public_base_url.trim().is_empty() {
            let url = resolve_public_url(&self.config.public_base_url, &key);
            // jsDelivr fetches a new file from GitHub on its first request.
            for attempt in 0..5 {
                let check = probe(&url).await;
                public_link = Some(check);
                if check == PublicLinkCheck::Reachable || attempt == 4 {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
        tester.delete(&key).await?;
        notes.push(t!("The test made two commits (the test file and its delete)."));
        Ok(ConnectionResult { bucket_reachable: true, writable: true, public_link, notes, default_branch: Some(default_branch), ..Default::default() })
    }

    /// Reads the file (base64 is encoded in memory: GitHub takes no file
    /// over 50 MB anyway) and commits it.
    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        _content_type: &str,
        progress: Arc<Progress>,
        only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        let size = tokio::fs::metadata(path).await.map_err(|error| StorageError::Unknown(error.to_string()))?.len();
        if size > MAX_BYTES {
            return Err(StorageError::Unknown(t!("GitHub repositories aren’t meant for files over 50 MB.")));
        }
        progress.start(size, 0);
        let data = tokio::fs::read(path).await.map_err(|error| StorageError::Unknown(error.to_string()))?;
        let sha = self.put(object_key, &data, only_if_new).await.map_err(rest::as_upload_error)?;
        progress.sent.store(size, Ordering::Relaxed);
        Ok(UploadResult {
            object_key: object_key.to_string(),
            public_url: resolve_public_url(&self.config.public_base_url, object_key),
            byte_size: size as i64,
            deletion_url: None,
            thumbnail_url: None,
            remote: (!sha.is_empty()).then(|| RemoteIds { id: Some(sha), ..Default::default() }),
        })
    }

    pub async fn put_bytes(&self, object_key: &str, data: Vec<u8>, _content_type: &str) -> Result<(), StorageError> {
        self.put(object_key, &data, false).await.map(|_| ())
    }

    pub async fn put_page(&self, object_key: &str, html: String) -> Result<(), StorageError> {
        self.put(object_key, html.as_bytes(), false).await.map(|_| ())
    }

    /// The raw file, or None when it's not there.
    async fn raw(&self, key: &str) -> Result<Option<reqwest::Response>, StorageError> {
        let path = Self::contents_path(key)?;
        let branch = self.branch()?.to_string();
        let response = self
            .request(Method::GET, &path)
            .query(&[("ref", branch.as_str())])
            .header("Accept", "application/vnd.github.raw+json")
            .send()
            .await
            .map_err(rest::connection_error)?;
        if response.status().as_u16() == 404 {
            return Ok(None);
        }
        if !response.status().is_success() {
            let answer = rest::read(response).await?;
            return Err(self.error(&answer));
        }
        Ok(Some(response))
    }

    pub async fn get_small(&self, key: &str, max_bytes: u64) -> Result<Option<(Vec<u8>, Option<i64>)>, StorageError> {
        let Some(mut response) = self.raw(key).await? else { return Ok(None) };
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

    /// A commit that removes the file; one that isn't there counts as
    /// done, and so does a folder (git has none of its own).
    pub async fn delete(&self, object_key: &str) -> Result<(), StorageError> {
        if object_key.ends_with('/') {
            return Ok(());
        }
        let lock = write_lock(&self.repository());
        let _guard = lock.lock().await;
        let Some((sha, _)) = self.entry(object_key).await? else { return Ok(()) };
        let path = Self::contents_path(object_key)?;
        let body = json!({ "message": format!("Delete {object_key}"), "sha": sha, "branch": self.branch()? });
        let answer = rest::send(|| self.request(Method::DELETE, &path).json(&body), true).await?;
        match answer.status.as_u16() {
            200..=299 | 404 => {
                self.purge(object_key);
                Ok(())
            }
            _ => Err(self.error(&answer)),
        }
    }

    pub async fn delete_many(&self, keys: &[String]) -> Result<(), StorageError> {
        for key in keys {
            self.delete(key).await?;
        }
        Ok(())
    }

    pub async fn object_exists(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.entry(key).await?.is_some())
    }

    /// Size only: the contents API gives no modification date.
    pub async fn object_info(&self, key: &str) -> Result<Option<BucketObject>, StorageError> {
        Ok(self.entry(key).await?.map(|(_, size)| BucketObject { key: key.to_string(), size, last_modified: None, etag: None }))
    }

    /// The folder's files and folders, one page (GitHub lists up to 1000).
    pub async fn list(&self, prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        let prefix = folder_prefix(prefix);
        let path = Self::contents_path(&prefix)?;
        let branch = self.branch()?.to_string();
        let answer = rest::send(|| self.request(Method::GET, &path).query(&[("ref", branch.as_str())]), true).await?;
        let mut listing = BucketListing { prefix: prefix.clone(), folders: Vec::new(), objects: Vec::new(), next_continuation_token: None };
        if answer.status.as_u16() == 404 {
            return Ok(listing);
        }
        if !answer.ok() {
            return Err(self.error(&answer));
        }
        for entry in answer.json.as_array().into_iter().flatten() {
            let Some(name) = entry.get("name").and_then(Value::as_str) else { continue };
            match entry.get("type").and_then(Value::as_str) {
                Some("dir") => listing.folders.push(format!("{prefix}{name}/")),
                Some("file") => listing.objects.push(BucketObject {
                    key: format!("{prefix}{name}"),
                    size: entry.get("size").and_then(Value::as_i64).unwrap_or_default(),
                    last_modified: None,
                    etag: None,
                }),
                _ => {}
            }
        }
        Ok(listing)
    }

    /// The branch's whole tree in one request; a tree too big for one
    /// answer (`truncated`) is listed a folder at a time.
    pub async fn list_recursively(&self, prefix: &str, _continuation_token: Option<String>) -> Result<BucketListing, StorageError> {
        let prefix = folder_prefix(prefix);
        let branch = self.branch()?.to_string();
        let path = format!("/git/trees/{}", encode_copy_source(&branch));
        let answer = rest::send(|| self.request(Method::GET, &path).query(&[("recursive", "1")]), true).await?;
        if !answer.ok() {
            return Err(self.error(&answer));
        }
        let mut listing = BucketListing { prefix: prefix.clone(), folders: Vec::new(), objects: Vec::new(), next_continuation_token: None };
        if answer.json.get("truncated").and_then(Value::as_bool) != Some(true) {
            for entry in answer.json.get("tree").and_then(Value::as_array).into_iter().flatten() {
                let Some(path) = entry.get("path").and_then(Value::as_str).filter(|path| path.starts_with(&prefix)) else { continue };
                match entry.get("type").and_then(Value::as_str) {
                    Some("tree") => listing.folders.push(format!("{path}/")),
                    Some("blob") => listing.objects.push(BucketObject { key: path.to_string(), size: entry.get("size").and_then(Value::as_i64).unwrap_or_default(), last_modified: None, etag: None }),
                    _ => {}
                }
            }
            return Ok(listing);
        }
        let mut pending = VecDeque::from([prefix]);
        while let Some(folder) = pending.pop_front() {
            let level = self.list(&folder, None).await?;
            listing.objects.extend(level.objects);
            for child in level.folders {
                pending.push_back(child.clone());
                listing.folders.push(child);
            }
        }
        Ok(listing)
    }

    pub async fn copy(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        self.tree_edit(source_key, destination_key, false).await
    }

    pub async fn rename(&self, source_key: &str, destination_key: &str) -> Result<(), StorageError> {
        self.tree_edit(source_key, destination_key, true).await
    }

    /// Nothing: git has no empty folders. The bucket browser shows a new
    /// folder until it's left.
    pub async fn create_folder(&self, _prefix: &str) -> Result<(), StorageError> {
        Ok(())
    }

    /// A copy (or a move, which also drops the old path) in one commit:
    /// the branch's commit and tree, a new tree on top of it, a commit, and
    /// the branch moved to it. A branch that moved meanwhile (409, 422) is
    /// read again once.
    async fn tree_edit(&self, from: &str, to: &str, moving: bool) -> Result<(), StorageError> {
        let lock = write_lock(&self.repository());
        let _guard = lock.lock().await;
        let branch = self.branch()?.to_string();
        let (blob, _) = self.entry(from).await?.ok_or_else(|| StorageError::Unknown(t!("The file isn’t on the server.")))?;
        let reference = format!("/git/ref/heads/{}", encode_copy_source(&branch));
        let mut tries = 0;
        loop {
            let head = rest::send(|| self.request(Method::GET, &reference), true).await?;
            if !head.ok() {
                return Err(self.error(&head));
            }
            let commit = head.json.pointer("/object/sha").and_then(Value::as_str).unwrap_or_default().to_string();
            let commit_answer = rest::send(|| self.request(Method::GET, &format!("/git/commits/{commit}")), true).await?;
            if !commit_answer.ok() {
                return Err(self.error(&commit_answer));
            }
            let base_tree = commit_answer.json.pointer("/tree/sha").and_then(Value::as_str).unwrap_or_default().to_string();
            let tree = json!({ "base_tree": base_tree, "tree": tree_entries(from, to, &blob, moving) });
            let new_tree = rest::send(|| self.request(Method::POST, "/git/trees").json(&tree), false).await?;
            if !new_tree.ok() {
                return Err(self.error(&new_tree));
            }
            let tree_sha = new_tree.json.get("sha").and_then(Value::as_str).unwrap_or_default();
            let message = if moving { format!("Move {from} to {to}") } else { format!("Copy {from} to {to}") };
            let body = json!({ "message": message, "tree": tree_sha, "parents": [commit] });
            let new_commit = rest::send(|| self.request(Method::POST, "/git/commits").json(&body), false).await?;
            if !new_commit.ok() {
                return Err(self.error(&new_commit));
            }
            let new_sha = new_commit.json.get("sha").and_then(Value::as_str).unwrap_or_default();
            let refs = format!("/git/refs/heads/{}", encode_copy_source(&branch));
            let body = json!({ "sha": new_sha });
            let moved = rest::send(|| self.request(Method::PATCH, &refs).json(&body), false).await?;
            match moved.status.as_u16() {
                200..=299 => {
                    if moving {
                        self.purge(from);
                    }
                    return Ok(());
                }
                409 | 422 if tries == 0 => tries += 1,
                _ => return Err(self.error(&moved)),
            }
        }
    }
}

/// The tree entries of a copy or a move: the blob at `to`, and for a move
/// `from` removed (`sha: null`).
fn tree_entries(from: &str, to: &str, blob: &str, moving: bool) -> Value {
    let mut entries = vec![json!({ "path": to, "mode": "100644", "type": "blob", "sha": blob })];
    if moving {
        entries.push(json!({ "path": from, "mode": "100644", "type": "blob", "sha": Value::Null }));
    }
    Value::Array(entries)
}

/// The folder part of a path template before its first token, for the
/// test file: `images/{year}/...` is `images/`.
fn template_folder(template: &str) -> String {
    let fixed = template.split('{').next().unwrap_or_default();
    match fixed.rfind('/') {
        Some(index) => fixed[..=index].trim_start_matches('/').to_string(),
        None => String::new(),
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

fn cannot_write(repository: &str) -> StorageError {
    StorageError::Unknown(t!("The token can’t write to {0}. Give it Contents: Read and write for this repository.", repository))
}

/// GitHub's statuses in the spec's words.
fn github_error(answer: &Answer, repository: &str) -> StorageError {
    let status = answer.status.as_u16();
    let rate_limited = answer.header("x-ratelimit-remaining") == Some("0")
        || answer.json.get("message").and_then(Value::as_str).is_some_and(|message| message.to_ascii_lowercase().contains("rate limit"));
    if matches!(status, 403 | 429) && rate_limited {
        let reset = answer
            .header("retry-after")
            .and_then(|seconds| seconds.trim().parse::<i64>().ok())
            .map(|seconds| chrono::Utc::now().timestamp() + seconds)
            .or_else(|| answer.header("x-ratelimit-reset").and_then(|reset| reset.trim().parse::<i64>().ok()));
        let at = reset
            .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
            .map(|time| time.with_timezone(&chrono::Local).format("%H:%M").to_string())
            .unwrap_or_else(|| "?".into());
        return StorageError::Server(t!("GitHub’s rate limit was reached. Aktar will try again at {0}.", at));
    }
    match status {
        401 => StorageError::Unknown(t!("The token is wrong or expired.")),
        403 | 404 => cannot_write(repository),
        409 => StorageError::Server(t!("The branch changed while uploading.")),
        422 => StorageError::Unknown(t!("A file with this name is already in the repository.")),
        _ => rest::status_error(answer.status),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_server::{requests, serve, temp_file, Reply};
    use super::*;

    fn provider(api: &str, branch: Option<&str>, public_base_url: &str) -> GithubProvider {
        let mut config: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "G", "name": "Repo", "preset": "github", "endpoint": api, "region": "", "bucket": "https://github.com/me/pics.git",
            "publicBaseURL": public_base_url, "objectPathTemplate": "images/{year}/{filename}.{ext}", "forcePathStyle": false,
            "githubBranch": branch,
        }))
        .unwrap();
        config.sanitize();
        GithubProvider::new(config, StorageCredentials { secret_access_key: "ghp_token".into(), ..Default::default() }).unwrap()
    }

    #[test]
    fn reads_repositories_and_links() {
        assert_eq!(parse_repository("me/pics"), Some(("me".into(), "pics".into())));
        assert_eq!(parse_repository("https://github.com/me/pics.git"), Some(("me".into(), "pics".into())));
        assert_eq!(parse_repository("https://github.com/me/pics/tree/main/images"), Some(("me".into(), "pics".into())));
        assert_eq!(parse_repository("me"), None);
        assert_eq!(parse_repository("me/../x"), None);
        assert!(!is_custom_link("https://cdn.jsdelivr.net/gh/me/pics@main") && !is_custom_link("raw.githubusercontent.com/me/pics/main"));
        assert!(is_custom_link("https://me.github.io/pics") && !is_custom_link(""));
        assert_eq!(template_folder("images/{year}/{month}/{filename}.{ext}"), "images/");
        assert_eq!(template_folder("{filename}.{ext}"), "");
        let entries = tree_entries("a.png", "b/a.png", "abc", true);
        assert_eq!(entries[0]["path"], "b/a.png");
        assert_eq!(entries[1]["sha"], Value::Null);
        assert_eq!(tree_entries("a", "b", "abc", false).as_array().unwrap().len(), 1);
    }

    #[test]
    fn capabilities_follow_the_link_style() {
        let jsdelivr = provider("https://api.github.com", Some("main"), "https://cdn.jsdelivr.net/gh/me/pics@main");
        let capabilities = jsdelivr.config().capabilities();
        assert!(capabilities.key_links && capabilities.conditional_writes && capabilities.list && !capabilities.share_pages);
        assert!(provider("https://api.github.com", Some("main"), "https://me.github.io/pics").config().capabilities().share_pages);
    }

    #[test]
    fn words_errors() {
        let answer = |status: u16, headers: &[(&'static str, &str)], body: &str| Answer {
            status: reqwest::StatusCode::from_u16(status).unwrap(),
            json: serde_json::from_str(body).unwrap_or(Value::Null),
            text: body.into(),
            headers: headers.iter().map(|(name, value)| (reqwest::header::HeaderName::from_static(name), value.parse().unwrap())).collect(),
        };
        assert_eq!(github_error(&answer(401, &[], "{}"), "me/pics").to_string(), "The token is wrong or expired.");
        assert!(github_error(&answer(404, &[], "{}"), "me/pics").to_string().contains("can’t write to me/pics"));
        let limited = github_error(&answer(403, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1900000000")], "{}"), "me/pics");
        assert!(matches!(&limited, StorageError::Server(message) if message.contains("rate limit")), "{limited:?}");
        assert!(github_error(&answer(503, &[], ""), "me/pics").is_transient());
    }

    #[tokio::test]
    async fn commits_files_and_deletes_them() {
        let (api, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/repos/me/pics/contents/images/a.png") if request.query("ref").as_deref() == Some("main") => {
                Reply::json(200, r#"{"type":"file","sha":"old","size":3}"#)
            }
            ("GET", _) => Reply::json(404, r#"{"message":"Not Found"}"#),
            ("PUT", "/repos/me/pics/contents/images/new.png") if request.json().get("sha").is_none() => Reply::json(201, r#"{"content":{"sha":"blob1"}}"#),
            ("PUT", "/repos/me/pics/contents/images/a.png") => Reply::json(422, r#"{"message":"sha wasn't supplied"}"#),
            ("DELETE", _) => Reply::json(200, "{}"),
            _ => Reply::json(500, "{}"),
        })
        .await;
        let storage = provider(&api, Some("main"), "https://cdn.example.com");
        let file = temp_file("new.png", b"png!");
        let result = storage.upload(&file, "images/new.png", "image/png", Arc::new(Progress::default()), true).await.unwrap();
        assert_eq!(result.remote.unwrap().id.as_deref(), Some("blob1"));
        assert_eq!(result.public_url, "https://cdn.example.com/images/new.png");
        // Only if new: a path that's there is refused.
        let taken = storage.upload(&file, "images/a.png", "image/png", Arc::new(Progress::default()), true).await;
        assert!(matches!(taken, Err(StorageError::AlreadyExists)), "{taken:?}");
        assert_eq!(storage.object_info("images/a.png").await.unwrap().unwrap().size, 3);
        storage.delete("images/a.png").await.unwrap();
        // Not there: done.
        storage.delete("images/gone.png").await.unwrap();
        let seen = requests(&log);
        let put = seen.iter().find(|request| request.method == "PUT").unwrap();
        let body = put.json();
        assert_eq!(body["message"], "Upload images/new.png");
        assert_eq!(body["branch"], "main");
        assert_eq!(body["content"], base64::engine::general_purpose::STANDARD.encode(b"png!"));
        assert_eq!(put.header("authorization"), Some("Bearer ghp_token"));
        assert_eq!(put.header("x-github-api-version"), Some("2022-11-28"));
        assert!(put.header("user-agent").unwrap().starts_with("Aktar/"));
        let delete = seen.iter().find(|request| request.method == "DELETE").unwrap();
        assert_eq!(delete.json()["sha"], "old");
        assert_eq!(seen.iter().filter(|request| request.method == "DELETE").count(), 1);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[tokio::test]
    async fn moves_in_one_commit() {
        let (api, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/repos/me/pics/contents/a.png") => Reply::json(200, r#"{"type":"file","sha":"blob","size":1}"#),
            ("GET", "/repos/me/pics/git/ref/heads/main") => Reply::json(200, r#"{"object":{"sha":"c1"}}"#),
            ("GET", "/repos/me/pics/git/commits/c1") => Reply::json(200, r#"{"tree":{"sha":"t1"}}"#),
            ("POST", "/repos/me/pics/git/trees") => Reply::json(201, r#"{"sha":"t2"}"#),
            ("POST", "/repos/me/pics/git/commits") => Reply::json(201, r#"{"sha":"c2"}"#),
            ("PATCH", "/repos/me/pics/git/refs/heads/main") => Reply::json(200, "{}"),
            _ => Reply::json(500, "{}"),
        })
        .await;
        provider(&api, Some("main"), "https://me.github.io/pics").rename("a.png", "b/a.png").await.unwrap();
        let seen = requests(&log);
        let tree = seen.iter().find(|request| request.path().ends_with("/git/trees")).unwrap().json();
        assert_eq!(tree["base_tree"], "t1");
        assert_eq!(tree["tree"][1]["path"], "a.png");
        let commit = seen.iter().find(|request| request.path().ends_with("/git/commits")).unwrap().json();
        assert_eq!((commit["tree"].as_str(), commit["parents"][0].as_str()), (Some("t2"), Some("c1")));
        assert_eq!(seen.last().unwrap().json()["sha"], "c2");
    }

    #[tokio::test]
    async fn test_connection_finds_the_default_branch() {
        let (api, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/repos/me/pics") => Reply::json(200, r#"{"default_branch":"trunk","private":true,"permissions":{"push":true}}"#),
            ("GET", "/repos/me/pics/branches/trunk") => Reply::json(200, "{}"),
            ("GET", "/repos/me/pics/contents/images/aktar-test.png") if request.query("ref").is_some() => {
                Reply::json(200, r#"{"type":"file","sha":"t","size":70}"#)
            }
            ("PUT", _) => Reply::json(201, r#"{"content":{"sha":"t"}}"#),
            ("DELETE", _) => Reply::json(200, "{}"),
            _ => Reply::json(404, "{}"),
        })
        .await;
        let result = provider(&api, None, "").test_connection().await.unwrap();
        assert_eq!(result.default_branch.as_deref(), Some("trunk"));
        assert!(result.notes.iter().any(|note| note.contains("private")));
        assert!(requests(&log).iter().any(|request| request.method == "DELETE" && request.json()["branch"] == "trunk"));
        let (api, _) = serve(|_| Reply::json(200, r#"{"default_branch":"main","permissions":{"push":false}}"#)).await;
        assert!(provider(&api, None, "").test_connection().await.unwrap_err().to_string().contains("can’t write"));
    }
}
