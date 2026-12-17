//! Edge links (the Mac repo's docs/aktar-edge.md, E2): download limits and
//! one-time links, and the list of the links made on this PC for each
//! upload (edge-links.json, never synced).
//!
//! A file with a limit lives at `aktar-limited/<22 random base62>/<name>`.
//! The Worker serves such a key only while its limit allows and answers
//! 404 for one without a limit, so a registration that failed never leaves
//! an open link; the file is deleted then anyway.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use serde::{Deserialize, Serialize};

use super::admin::{Admin, Limit};
use super::EdgeSettings;
use crate::core::{events, SharedCore};
use crate::destinations::DestinationConfig;
use crate::history::UploadRecord;
use crate::storage::{Backend, Progress};
use crate::t;

/// Where limited files live; the Worker treats every key under it so.
pub const LIMITED_PREFIX: &str = "aktar-limited/";
/// The most downloads a limit allows.
pub const MAX_DOWNLOADS: u32 = 100;
/// Characters in a limited key's random part.
const RANDOM_LENGTH: usize = 22;
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

pub fn is_limited_key(key: &str) -> bool {
    key.starts_with(LIMITED_PREFIX)
}

/// `count` characters of base62 from the system's secure generator, with
/// no bias (bytes past the last whole multiple of 62 are drawn again).
fn random_base62(count: usize) -> String {
    let mut rng = UnwrapErr(SysRng);
    let mut out = String::with_capacity(count);
    let mut byte = [0u8; 1];
    while out.len() < count {
        rng.fill_bytes(&mut byte);
        if byte[0] < 248 {
            out.push(BASE62[(byte[0] % 62) as usize] as char);
        }
    }
    out
}

/// The file name in a limited key: as uploaded, with `/` (and `\`) as `-`.
fn limited_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|character| !character.is_control()).map(|character| if character == '/' || character == '\\' { '-' } else { character }).collect();
    match cleaned.trim() {
        "" | "." | ".." => "file".to_string(),
        _ => cleaned,
    }
}

pub fn limited_key_with(random: &str, name: &str) -> String {
    format!("{LIMITED_PREFIX}{random}/{}", limited_name(name))
}

/// A new limited key for a file named `name`.
pub fn limited_key(name: &str) -> String {
    limited_key_with(&random_base62(RANDOM_LENGTH), name)
}

/// The limited link: Edge's base and the percent-encoded key.
pub fn limited_url(edge: &EdgeSettings, key: &str) -> String {
    format!("{}/{}", edge.url, crate::output::encode_key_path(key))
}

/// Whether `downloads` is a limit the Worker takes.
pub fn valid_downloads(downloads: u32) -> bool {
    (1..=MAX_DOWNLOADS).contains(&downloads)
}

/// Registers the limit; when that fails, `undo` runs (the upload or copy
/// is deleted) before the error comes back, so no link without a limit is
/// ever handed out.
pub async fn register<U, F>(admin: &Admin, key: &str, max: u32, undo: U) -> Result<Limit, String>
where
    U: FnOnce() -> F,
    F: Future<Output = ()>,
{
    match admin.put_limit(key, max, true).await {
        Ok(limit) => Ok(limit),
        Err(error) => {
            undo().await;
            Err(error)
        }
    }
}

// MARK: - The list

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkKind {
    /// A limited copy of the file (Limited Link…).
    Limit,
    /// A long private link (E3).
    Signed,
}

/// One link in edge-links.json: `{recordId, kind, key, token?, url, max?,
/// expires?, createdAt}` (times in Unix seconds), and the destination it
/// was made on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeLink {
    pub record_id: String,
    pub kind: LinkKind,
    /// The limited copy's key, or the file's key a long link opens.
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_id: Option<String>,
}

impl EdgeLink {
    /// What Close names it by: the limited key, or the long link's token.
    pub fn id(&self) -> &str {
        match self.kind {
            LinkKind::Limit => &self.key,
            LinkKind::Signed => self.token.as_deref().unwrap_or(&self.key),
        }
    }
}

/// edge-links.json in the app's data folder on this PC.
pub struct LinkStore {
    path: PathBuf,
    links: Mutex<Vec<EdgeLink>>,
}

/// The most links kept; the oldest go first.
const KEPT: usize = 5000;

impl LinkStore {
    /// Entries this version can't read are left out.
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("edge-links.json");
        let values: Vec<serde_json::Value> = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let links = values.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect();
        Self { path, links: Mutex::new(links) }
    }

    fn save(&self, links: &[EdgeLink]) {
        crate::util::write_json_atomically(&self.path, &links);
    }

    pub fn add(&self, link: EdgeLink) {
        let mut links = self.links.lock().unwrap();
        links.push(link);
        let extra = links.len().saturating_sub(KEPT);
        links.drain(..extra);
        self.save(&links);
    }

    /// The record's links, oldest first.
    pub fn for_record(&self, record_id: &str) -> Vec<EdgeLink> {
        self.links.lock().unwrap().iter().filter(|link| link.record_id == record_id).cloned().collect()
    }

    pub fn find(&self, record_id: &str, id: &str) -> Option<EdgeLink> {
        self.links.lock().unwrap().iter().find(|link| link.record_id == record_id && link.id() == id).cloned()
    }

    pub fn remove(&self, record_id: &str, id: &str) {
        let mut links = self.links.lock().unwrap();
        let before = links.len();
        links.retain(|link| !(link.record_id == record_id && link.id() == id));
        if links.len() != before {
            self.save(&links);
        }
    }

    /// Move and Keep Links (O4): links made on `from` now belong to `to`.
    pub fn repoint_destination(&self, from: &str, to: &str) {
        let mut links = self.links.lock().unwrap();
        let mut changed = false;
        for link in links.iter_mut().filter(|link| link.destination_id.as_deref() == Some(from)) {
            link.destination_id = Some(to.to_string());
            changed = true;
        }
        if changed {
            self.save(&links);
        }
    }

    /// Takes every link of a record out of the list.
    pub fn remove_record(&self, record_id: &str) -> Vec<EdgeLink> {
        let mut links = self.links.lock().unwrap();
        let (removed, kept): (Vec<EdgeLink>, Vec<EdgeLink>) = links.drain(..).partition(|link| link.record_id == record_id);
        *links = kept;
        if !removed.is_empty() {
            self.save(&links);
        }
        removed
    }

    /// Takes a record's limited copies out of the list (moving it to the
    /// Trash); its long links stay.
    pub fn remove_limited(&self, record_id: &str) -> Vec<EdgeLink> {
        let mut links = self.links.lock().unwrap();
        let (removed, kept): (Vec<EdgeLink>, Vec<EdgeLink>) = links.drain(..).partition(|link| link.record_id == record_id && link.kind == LinkKind::Limit);
        *links = kept;
        if !removed.is_empty() {
            self.save(&links);
        }
        removed
    }

    /// The record a limited copy belongs to, for the Worker's events.
    pub fn record_for_key(&self, destination_id: &str, key: &str) -> Option<String> {
        self.links
            .lock()
            .unwrap()
            .iter()
            .find(|link| link.kind == LinkKind::Limit && link.key == key && link.destination_id.as_deref().is_none_or(|id| id == destination_id))
            .map(|link| link.record_id.clone())
    }
}

// MARK: - Doing it

/// A destination with Edge, its key and its storage.
pub struct EdgeContext {
    pub destination: DestinationConfig,
    pub edge: EdgeSettings,
    pub admin: Admin,
    pub storage: Backend,
}

impl EdgeContext {
    pub fn new(core: &SharedCore, destination_id: &str) -> Result<Self, String> {
        let destination = core
            .destinations
            .all()
            .into_iter()
            .find(|destination| destination.id == destination_id)
            .ok_or_else(|| t!("This upload’s destination was removed."))?;
        Self::for_destination(destination)
    }

    pub fn for_destination(destination: DestinationConfig) -> Result<Self, String> {
        let Some(edge) = destination.edge.clone() else { return Err(t!("This destination has no Aktar Edge.")) };
        let Some(edge_key) = crate::credentials::load_edge_key(&destination.id) else {
            return Err(t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."));
        };
        let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
        let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
        if storage.as_s3().is_none() {
            return Err(t!("This destination has no Aktar Edge."));
        }
        let admin = Admin::new(&edge.url, &edge_key)?;
        Ok(Self { destination, edge, admin, storage })
    }

    async fn delete(&self, key: &str) {
        if let Err(error) = self.storage.delete(key).await {
            log::info!("Could not delete the limited file {key}: {error}");
        }
    }
}

/// What Upload with a Download Limit made for one file.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitedUpload {
    pub record_id: String,
    pub url: String,
    pub filename: String,
}

/// Upload with a Download Limit: the file goes straight to a new limited
/// key (no path template, share page, image processing or short link),
/// then the limit is registered. If that fails the file is deleted again.
/// The history record's key is the limited key and its link the limited
/// link.
pub async fn upload_limited(core: &SharedCore, context: &EdgeContext, path: &Path, filename: &str, downloads: u32) -> Result<LimitedUpload, String> {
    if !valid_downloads(downloads) {
        return Err(t!("Downloads must be 1 to 100."));
    }
    let filename = crate::output::key_segment(filename);
    let key = limited_key(&filename);
    let content_type = crate::output::content_type(&filename);
    let s3 = context.storage.as_s3().ok_or_else(|| t!("This destination has no Aktar Edge."))?;
    let uploaded = s3.upload(path, &key, &content_type, Arc::new(Progress::default()), true).await.map_err(|error| error.to_string())?;
    register(&context.admin, &key, downloads, || context.delete(&key)).await?;
    let url = limited_url(&context.edge, &key);
    let record = core.history.insert(crate::history::NewRecord {
        local_filename: &filename,
        object_key: &key,
        public_url: &url,
        destination: &context.destination,
        mime_type: &content_type,
        byte_size: uploaded.byte_size,
        expire_after_days: None,
        content_hash: None,
        watched_folder: None,
        source: None,
        request_note: None,
        created_at: None,
        share_page_key: None,
        encryption: None,
    });
    core.history.set_edge_limit(&record.id, Some(downloads));
    core.notify(events::HISTORY_CHANGED);
    Ok(LimitedUpload { record_id: record.id, url, filename })
}

/// Limited Link…: a server-side copy of the upload at a new limited key,
/// registered, listed under the record. The file's own link keeps working.
pub async fn limited_link(core: &SharedCore, record: &UploadRecord, downloads: u32) -> Result<String, String> {
    if !valid_downloads(downloads) {
        return Err(t!("Downloads must be 1 to 100."));
    }
    if is_limited_key(&record.object_key) {
        return Err(t!("This file already has a download limit."));
    }
    let context = EdgeContext::new(core, &record.destination_id)?;
    let name = record.object_key.rsplit('/').next().unwrap_or(&record.object_key);
    let key = limited_key(name);
    let s3 = context.storage.as_s3().ok_or_else(|| t!("This destination has no Aktar Edge."))?;
    s3.copy(&record.object_key, &key).await.map_err(|error| error.to_string())?;
    register(&context.admin, &key, downloads, || context.delete(&key)).await?;
    let url = limited_url(&context.edge, &key);
    core.edge_links.add(EdgeLink {
        record_id: record.id.clone(),
        kind: LinkKind::Limit,
        key,
        token: None,
        url: url.clone(),
        max: Some(downloads),
        expires: None,
        created_at: crate::util::now_millis() / 1000,
        destination_id: Some(record.destination_id.clone()),
    });
    Ok(url)
}

/// Copy Temporary Link's Valid for 30 Days, 1 Year and Until a Date…
/// (docs/aktar-edge.md, E3): a long private link signed on this PC, ending
/// at `expires` (Unix seconds), listed under the record so it can be
/// closed.
pub async fn long_link(core: &SharedCore, record: &UploadRecord, expires: i64) -> Result<String, String> {
    if !super::valid_expiry(expires, crate::util::now_millis() / 1000) {
        return Err(t!("Pick a date from tomorrow to the end of 2100."));
    }
    // A limited file has only its limited link.
    if is_limited_key(&record.object_key) {
        return Err(t!("This file already has a download limit."));
    }
    let destination = core
        .destinations
        .all()
        .into_iter()
        .find(|destination| destination.id == record.destination_id)
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    if destination.edge.is_none() {
        return Err(t!("This destination has no Aktar Edge."));
    }
    let (edge, edge_key) = super::edge_with_key(&destination).ok_or_else(|| t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."))?;
    let token = super::link_token(&edge_key, &record.object_key, expires);
    let url = super::link_url(&edge, &edge_key, &record.object_key, expires);
    core.edge_links.add(EdgeLink {
        record_id: record.id.clone(),
        kind: LinkKind::Signed,
        key: record.object_key.clone(),
        token: Some(token),
        url: url.clone(),
        max: None,
        expires: Some(expires),
        created_at: crate::util::now_millis() / 1000,
        destination_id: Some(destination.id.clone()),
    });
    Ok(url)
}

/// Where a link stands, for the Library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkState {
    Open,
    /// The last allowed download is done (or the limit was taken away).
    UsedUp,
    Expired,
    /// Edge couldn't say.
    Unknown,
}

/// One row of Edge links in the Library's details.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkView {
    pub id: String,
    pub kind: LinkKind,
    pub url: String,
    pub max: Option<u32>,
    pub remaining: Option<u32>,
    /// Unix milliseconds.
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub state: LinkState,
}

/// A record's Edge links, and its own limit when it was uploaded with one.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordLinks {
    pub own: Option<LinkView>,
    pub links: Vec<LinkView>,
    /// Why the remaining downloads couldn't be read.
    pub error: Option<String>,
}

/// The most limits asked for at once when the details open.
const ASKED: usize = 50;

pub fn view(link: &EdgeLink, limit: Option<Result<Option<&Limit>, ()>>, now_seconds: i64) -> LinkView {
    let (remaining, state) = match (link.kind, limit) {
        (LinkKind::Signed, _) => (None, if link.expires.is_some_and(|expires| expires <= now_seconds) { LinkState::Expired } else { LinkState::Open }),
        (LinkKind::Limit, Some(Ok(Some(limit)))) => (Some(limit.remaining), if limit.remaining == 0 { LinkState::UsedUp } else { LinkState::Open }),
        (LinkKind::Limit, Some(Ok(None))) => (Some(0), LinkState::UsedUp),
        (LinkKind::Limit, _) => (None, LinkState::Unknown),
    };
    LinkView {
        id: link.id().to_string(),
        kind: link.kind,
        url: link.url.clone(),
        max: link.max,
        remaining,
        expires_at: link.expires.map(|seconds| seconds.saturating_mul(1000)),
        created_at: link.created_at.saturating_mul(1000),
        state,
    }
}

/// The record's links with the remaining downloads from `GET limits`.
pub async fn record_links(core: &SharedCore, record: &UploadRecord) -> RecordLinks {
    let links = core.edge_links.for_record(&record.id);
    let own = is_limited_key(&record.object_key).then(|| EdgeLink {
        record_id: record.id.clone(),
        kind: LinkKind::Limit,
        key: record.object_key.clone(),
        token: None,
        url: record.public_url.clone(),
        max: record.edge_limit,
        expires: None,
        created_at: record.created_at / 1000,
        destination_id: Some(record.destination_id.clone()),
    });
    if links.is_empty() && own.is_none() {
        return RecordLinks::default();
    }
    let now = crate::util::now_millis() / 1000;
    let context = EdgeContext::new(core, &record.destination_id);
    let mut error = context.as_ref().err().cloned();
    let mut limits: std::collections::HashMap<String, Result<Option<Limit>, ()>> = std::collections::HashMap::new();
    if let Ok(context) = &context {
        let keys = own.iter().chain(links.iter().rev()).filter(|link| link.kind == LinkKind::Limit).map(|link| link.key.clone()).take(ASKED);
        for key in keys {
            let answer = context.admin.limit(&key).await;
            if let Err(message) = &answer {
                error.get_or_insert_with(|| message.clone());
            }
            limits.insert(key, answer.map_err(|_| ()));
        }
    }
    let limit_of = |link: &EdgeLink| limits.get(&link.key).map(|answer| answer.as_ref().map(Option::as_ref).map_err(|_| ()));
    RecordLinks {
        own: own.as_ref().map(|link| view(link, limit_of(link), now)),
        links: links.iter().map(|link| view(link, limit_of(link), now)).collect(),
        error,
    }
}

/// Close on a limited copy: its limit is taken away (a failure stops it),
/// the copy is deleted, then the Worker forgets the key, best effort.
pub async fn close_limited<D, F>(admin: &Admin, key: &str, delete: D) -> Result<(), String>
where
    D: FnOnce() -> F,
    F: Future<Output = ()>,
{
    admin.delete_limit(key).await?;
    delete().await;
    forget_quietly(admin, &[key.to_string()]).await;
    Ok(())
}

/// Close: a limited copy's limit is taken away and the copy deleted; a
/// long link is revoked. Then it leaves the list. On a destination whose
/// Edge is gone the link doesn't work anyway: it only leaves the list.
pub async fn close(core: &SharedCore, record_id: &str, id: &str) -> Result<(), String> {
    let Some(link) = core.edge_links.find(record_id, id) else { return Ok(()) };
    let destination_id = link.destination_id.clone().or_else(|| core.history.get(record_id).map(|record| record.destination_id));
    let has_edge = destination_id.as_deref().and_then(|id| core.destinations.all().into_iter().find(|destination| destination.id == id)).is_some_and(|destination| destination.edge.is_some());
    if has_edge {
        let context = EdgeContext::new(core, destination_id.as_deref().unwrap_or_default())?;
        match link.kind {
            LinkKind::Limit => close_limited(&context.admin, &link.key, || context.delete(&link.key)).await?,
            LinkKind::Signed => {
                let Some(token) = link.token.as_deref() else { return Err(t!("The link could not be closed.")) };
                context.admin.revoke(token).await?;
            }
        }
    }
    core.edge_links.remove(record_id, id);
    Ok(())
}

/// `POST forget`, best effort: a failure, or the 404 of a Worker made
/// before `forget` existed, only goes to the log.
pub async fn forget_quietly(admin: &Admin, keys: &[String]) {
    if keys.is_empty() {
        return;
    }
    if let Err(error) = admin.forget(keys).await {
        log::info!("Edge could not forget {} deleted keys: {error}", keys.len());
    }
}

/// The keys the Worker forgets when a record is deleted: its own, its
/// share page's (`page`, when the page went with it) and its limited
/// copies'.
pub fn forgotten_keys(record_key: &str, page: Option<&str>, links: &[EdgeLink]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let copies = links.iter().filter(|link| link.kind == LinkKind::Limit).map(|link| link.key.as_str());
    for key in std::iter::once(record_key).chain(page).chain(copies) {
        if !key.is_empty() && !keys.iter().any(|kept| kept == key) {
            keys.push(key.to_string());
        }
    }
    keys
}

/// After a record's file is deleted: its own limit goes (when its key is a
/// limited one), and so do its limited copies, limit and file, which would
/// otherwise keep serving a deleted file. Failures only go to the log.
/// Answers the keys for `POST forget`.
pub async fn clean_up_deleted<D, F>(admin: &Admin, record_key: &str, page: Option<&str>, links: &[EdgeLink], delete: D) -> Vec<String>
where
    D: Fn(String) -> F,
    F: Future<Output = ()>,
{
    if is_limited_key(record_key) {
        if let Err(error) = admin.delete_limit(record_key).await {
            log::info!("Could not take away the download limit of {record_key}: {error}");
        }
    }
    for link in links.iter().filter(|link| link.kind == LinkKind::Limit) {
        if let Err(error) = admin.delete_limit(&link.key).await {
            log::info!("Could not take away the download limit of {}: {error}", link.key);
        }
        delete(link.key.clone()).await;
    }
    forgotten_keys(record_key, page, links)
}

/// A record's file was deleted (Library, Delete After, the local API):
/// `clean_up_deleted`, then the Worker forgets the record in the
/// background, so the delete never waits on it. The record's links leave
/// the list.
pub async fn record_deleted(core: &SharedCore, record: &UploadRecord, destination: &DestinationConfig) {
    let (links, page) = take_deleted(&core.edge_links, &core.history, record, &destination.id);
    let Ok(context) = EdgeContext::for_destination(destination.clone()) else { return };
    let keys = clean_up_deleted(&context.admin, &record.object_key, page.as_deref(), &links, |key| {
        let context = &context;
        async move { context.delete(&key).await }
    })
    .await;
    tauri::async_runtime::spawn(async move { forget_quietly(&context.admin, &keys).await });
}

/// A record in the Trash went for good (Delete for Good, Empty Trash, or
/// the Trash's own clean-up of one whose object is gone): the same as
/// `record_deleted`, all in the background. Moving to the Trash keeps the
/// counts, since the record can be restored. Call it once the history
/// entries that went with it are deleted, so a gallery whose files all
/// went together forgets its page.
pub fn trashed_record_deleted(core: &SharedCore, record: &UploadRecord, destination: &DestinationConfig) {
    if destination.edge.is_none() {
        return;
    }
    let (links, page) = take_deleted(&core.edge_links, &core.history, record, &destination.id);
    let (record_key, destination) = (record.object_key.clone(), destination.clone());
    tauri::async_runtime::spawn(async move {
        let Ok(context) = EdgeContext::for_destination(destination) else { return };
        let keys = clean_up_deleted(&context.admin, &record_key, page.as_deref(), &links, |key| {
            let context = &context;
            async move { context.delete(&key).await }
        })
        .await;
        forget_quietly(&context.admin, &keys).await;
    });
}

/// Closes limited copies like Close does, best effort: each one's limit is
/// taken away and the copy deleted (also when the limit couldn't be, so a
/// thrown away file can't be downloaded through it), then the Worker
/// forgets their keys. Failures only go to the log.
pub async fn close_copies<D, F>(admin: &Admin, copies: &[EdgeLink], delete: D)
where
    D: Fn(String) -> F,
    F: Future<Output = ()>,
{
    let copies: Vec<&EdgeLink> = copies.iter().filter(|link| link.kind == LinkKind::Limit).collect();
    for copy in &copies {
        if let Err(error) = admin.delete_limit(&copy.key).await {
            log::info!("Could not take away the download limit of {}: {error}", copy.key);
        }
        delete(copy.key.clone()).await;
    }
    let keys: Vec<String> = copies.iter().map(|copy| copy.key.clone()).collect();
    forget_quietly(admin, &keys).await;
}

/// Records moved to the Trash: their counts stay (they can be restored),
/// but their limited copies are closed in the background and leave the
/// list, so a file the user threw away can't still be downloaded through
/// one. A restored record has none.
pub fn records_trashed(core: &SharedCore, records: &[UploadRecord], destination: &DestinationConfig) {
    if destination.edge.is_none() {
        return;
    }
    let copies: Vec<EdgeLink> = records.iter().flat_map(|record| core.edge_links.remove_limited(&record.id)).collect();
    if copies.is_empty() {
        return;
    }
    let destination = destination.clone();
    tauri::async_runtime::spawn(async move {
        let context = match EdgeContext::for_destination(destination) {
            Ok(context) => context,
            Err(error) => return log::info!("Could not close the limited copies of a trashed file: {error}"),
        };
        close_copies(&context.admin, &copies, |key| {
            let context = &context;
            async move { context.delete(&key).await }
        })
        .await;
    });
}

/// The record's links, out of the list, and its share page when the
/// Worker may forget it: not while another record has it (a gallery),
/// one in the Trash included.
fn take_deleted(store: &LinkStore, history: &crate::history::History, record: &UploadRecord, destination_id: &str) -> (Vec<EdgeLink>, Option<String>) {
    let links = store.remove_record(&record.id);
    let page = record.share_page_key.clone().filter(|key| !key.is_empty() && !history.page_kept_by_others(destination_id, key, &record.id));
    (links, page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_server::{requests, serve, Reply};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn limited_keys_match_the_vectors() {
        for entry in crate::edge::tests::vectors()["limitedKeys"].as_array().unwrap() {
            let key = limited_key_with(entry["random"].as_str().unwrap(), entry["name"].as_str().unwrap());
            assert_eq!(key, entry["key"].as_str().unwrap());
        }
        let key = limited_key("a/b\\c.png");
        let parts: Vec<&str> = key.split('/').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "aktar-limited");
        assert_eq!(parts[1].len(), 22);
        assert!(parts[1].bytes().all(|byte| byte.is_ascii_alphanumeric()));
        assert_eq!(parts[2], "a-b-c.png");
        assert_ne!(limited_key("a.png"), limited_key("a.png"));
        assert_eq!(limited_key_with("x", ".."), "aktar-limited/x/file");
        assert!(is_limited_key(&key));
        assert!(!is_limited_key("2026/aktar-limited/a.png"));
    }

    #[test]
    fn limited_links_go_through_edge() {
        let edge = crate::edge::tests::sample();
        assert_eq!(limited_url(&edge, "aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/Ekran Görüntüsü 1.png"), "https://files.example.com/aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/Ekran%20G%C3%B6r%C3%BCnt%C3%BCs%C3%BC%201.png");
        assert!(valid_downloads(1) && valid_downloads(100));
        assert!(!valid_downloads(0) && !valid_downloads(101));
    }

    fn worker(fail_limits: bool) -> impl Fn(&crate::storage::test_server::Request) -> Reply + Send + Sync + 'static {
        move |request| match (request.method.as_str(), request.path()) {
            ("PUT", "/_aktar/v1/admin/limits") if fail_limits => Reply::json(500, r#"{"error":"D1 is down"}"#),
            ("PUT", "/_aktar/v1/admin/limits") => {
                let body = request.json();
                Reply::json(200, serde_json::json!({ "key": body["key"], "max": body["max"], "used": 0, "remaining": body["max"], "deleteFile": body["deleteFile"], "createdAt": 1, "doneAt": null }).to_string())
            }
            ("GET", "/_aktar/v1/admin/limits") if request.target.contains("used") => Reply::json(404, r#"{"error":"No limit for this key."}"#),
            ("GET", "/_aktar/v1/admin/limits") => Reply::json(200, r#"{"key":"aktar-limited/x/a.png","max":3,"used":1,"remaining":2,"deleteFile":true,"createdAt":1,"doneAt":null}"#),
            ("DELETE", "/_aktar/v1/admin/limits") => Reply::json(200, r#"{"ok":true}"#),
            ("POST", "/_aktar/v1/admin/links/revoke") => Reply::json(200, r#"{"ok":true}"#),
            _ => Reply::json(404, "{}"),
        }
    }

    #[tokio::test]
    async fn a_failed_registration_deletes_the_upload() {
        let (base, log) = serve(worker(true)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let deleted = AtomicBool::new(false);
        let result = register(&admin, "aktar-limited/x/a.png", 1, || async { deleted.store(true, Ordering::SeqCst) }).await;
        assert!(result.unwrap_err().contains("D1 is down"));
        assert!(deleted.load(Ordering::SeqCst));
        // A registered one keeps it.
        let (base, _) = serve(worker(false)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let deleted = AtomicBool::new(false);
        let limit = register(&admin, "aktar-limited/x/a.png", 3, || async { deleted.store(true, Ordering::SeqCst) }).await.unwrap();
        assert_eq!((limit.max, limit.remaining, limit.delete_file), (3, 3, true));
        assert!(!deleted.load(Ordering::SeqCst));
        let sent = requests(&log);
        assert_eq!(sent[0].json(), serde_json::json!({ "key": "aktar-limited/x/a.png", "max": 1, "deleteFile": true }));
    }

    #[tokio::test]
    async fn reads_limits_and_closes_links() {
        let (base, log) = serve(worker(false)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let limit = admin.limit("aktar-limited/x/a b.png").await.unwrap().unwrap();
        assert_eq!((limit.max, limit.used, limit.remaining), (3, 1, 2));
        // 404: no limit (used up and taken away, or never registered).
        assert_eq!(admin.limit("aktar-limited/used/a.png").await.unwrap(), None);
        admin.delete_limit("aktar-limited/x/a.png").await.unwrap();
        admin.revoke("payload.sig").await.unwrap();
        let sent = requests(&log);
        assert!(sent[0].target.ends_with("limits?key=aktar-limited%2Fx%2Fa%20b.png"), "{}", sent[0].target);
        assert_eq!(sent[2].method, "DELETE");
        assert_eq!(sent[3].json(), serde_json::json!({ "token": "payload.sig" }));
    }

    /// A Worker with `forget` answering `forget_status`.
    fn forgetting(forget_status: u16) -> impl Fn(&crate::storage::test_server::Request) -> Reply + Send + Sync + 'static {
        move |request| match (request.method.as_str(), request.path()) {
            ("POST", "/_aktar/v1/admin/forget") if forget_status == 200 => Reply::json(200, r#"{"ok":true}"#),
            ("POST", "/_aktar/v1/admin/forget") => Reply::json(forget_status, r#"{"error":"Not found."}"#),
            ("DELETE", "/_aktar/v1/admin/limits") => Reply::json(200, r#"{"ok":true}"#),
            _ => Reply::json(404, "{}"),
        }
    }

    #[test]
    fn a_record_gone_for_good_forgets_its_page_unless_another_record_has_it() {
        let connection = Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap()));
        crate::history::prepare_for_tests(&connection.lock().unwrap());
        let history = crate::history::History::for_tests(connection);
        let mut destination = crate::cloudflare_setup::destination("R2", "acc1", "aktar", "https://files.example.com", true);
        destination.id = "D".into();
        let new = |key: &'static str| crate::history::NewRecord {
            local_filename: key,
            object_key: key,
            public_url: "https://files.example.com/x",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 1,
            expire_after_days: None,
            content_hash: None,
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        };
        let a = history.insert(new("a.png"));
        let b = history.insert(new("b.png"));
        history.set_share_page(&[a.id.clone(), b.id.clone()], "a.png.gallery.html");
        let (a, b) = (history.get(&a.id).unwrap(), history.get(&b.id).unwrap());
        let directory = std::env::temp_dir().join(format!("aktar-edge-forget-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        let store = LinkStore::load(&directory);
        store.add(link(&a.id, LinkKind::Limit, "aktar-limited/a/a.png", None));
        store.add(link(&b.id, LinkKind::Limit, "aktar-limited/b/b.png", None));
        // Both in the Trash; A goes for good while B could still be restored.
        history.set_trashed(&a.id, 5, ".aktar-trash/x/a.png");
        history.set_trashed(&b.id, 5, ".aktar-trash/x/b.png");
        history.delete(&a.id);
        let (links, page) = take_deleted(&store, &history, &a, "D");
        assert_eq!(links.len(), 1);
        assert_eq!(page, None);
        assert!(store.for_record(&a.id).is_empty());
        assert_eq!(store.for_record(&b.id).len(), 1);
        // The last of the gallery forgets the page too.
        history.delete(&b.id);
        let (links, page) = take_deleted(&store, &history, &b, "D");
        assert_eq!(forgotten_keys(&b.object_key, page.as_deref(), &links), vec!["b.png", "a.png.gallery.html", "aktar-limited/b/b.png"]);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_deleted_record_forgets_its_key_page_and_limited_copies() {
        let links = vec![
            link("R", LinkKind::Limit, "aktar-limited/a/x.png", None),
            link("R", LinkKind::Signed, "2026/x.png", Some("p.s")),
            link("R", LinkKind::Limit, "aktar-limited/b/x.png", None),
        ];
        assert_eq!(forgotten_keys("2026/x.png", Some("p/abc.html"), &links), vec!["2026/x.png", "p/abc.html", "aktar-limited/a/x.png", "aktar-limited/b/x.png"]);
        assert_eq!(forgotten_keys("2026/x.png", None, &[]), vec!["2026/x.png"]);
        assert_eq!(forgotten_keys("2026/x.png", Some(""), &[]), vec!["2026/x.png"]);
    }

    #[tokio::test]
    async fn deleting_sends_forget_after_the_limits() {
        let (base, log) = serve(forgetting(200)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let links = vec![link("R", LinkKind::Limit, "aktar-limited/a/x.png", None), link("R", LinkKind::Signed, "aktar-limited/own/x.png", Some("p.s"))];
        let deleted = Mutex::new(Vec::new());
        let keys = clean_up_deleted(&admin, "aktar-limited/own/x.png", Some("p/abc.html"), &links, |key| {
            deleted.lock().unwrap().push(key);
            async {}
        })
        .await;
        forget_quietly(&admin, &keys).await;
        assert_eq!(*deleted.lock().unwrap(), vec!["aktar-limited/a/x.png".to_string()]);
        let sent = requests(&log);
        let routes: Vec<(String, String)> = sent.iter().map(|request| (request.method.clone(), request.target.clone())).collect();
        assert_eq!(routes.len(), 3, "{routes:?}");
        assert!(routes[0].0 == "DELETE" && routes[0].1.ends_with("limits?key=aktar-limited%2Fown%2Fx.png"), "{routes:?}");
        assert!(routes[1].0 == "DELETE" && routes[1].1.ends_with("limits?key=aktar-limited%2Fa%2Fx.png"), "{routes:?}");
        assert_eq!(sent[2].path(), "/_aktar/v1/admin/forget");
        assert_eq!(sent[2].json(), serde_json::json!({ "keys": ["aktar-limited/own/x.png", "p/abc.html", "aktar-limited/a/x.png"] }));
        // A record without a limit or copies only sends forget.
        let (base, log) = serve(forgetting(200)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let keys = clean_up_deleted(&admin, "2026/y.png", None, &[], |_| async {}).await;
        forget_quietly(&admin, &keys).await;
        let sent = requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].json(), serde_json::json!({ "keys": ["2026/y.png"] }));
    }

    #[tokio::test]
    async fn forget_goes_in_batches_of_100() {
        let (base, log) = serve(forgetting(200)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let keys: Vec<String> = (0..150).map(|index| format!("k{index}")).chain([String::new()]).collect();
        admin.forget(&keys).await.unwrap();
        let sent = requests(&log);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].json()["keys"].as_array().unwrap().len(), 100);
        assert_eq!(sent[1].json()["keys"].as_array().unwrap().len(), 50);
        // Nothing to forget sends nothing.
        forget_quietly(&admin, &[]).await;
        assert_eq!(requests(&log).len(), 2);
    }

    #[tokio::test]
    async fn an_old_worker_or_an_error_is_ignored() {
        for status in [404, 500] {
            let (base, log) = serve(forgetting(status)).await;
            let admin = Admin::new(&base, "edge_test-key").unwrap();
            assert!(admin.forget(&["2026/x.png".to_string()]).await.is_err());
            // Deleting and closing still go through.
            let deleted = AtomicBool::new(false);
            let keys = clean_up_deleted(&admin, "aktar-limited/own/x.png", None, &[], |_| async {}).await;
            forget_quietly(&admin, &keys).await;
            close_limited(&admin, "aktar-limited/a/x.png", || async { deleted.store(true, Ordering::SeqCst) }).await.unwrap();
            assert!(deleted.load(Ordering::SeqCst));
            assert_eq!(requests(&log).iter().filter(|request| request.path() == "/_aktar/v1/admin/forget").count(), 3);
        }
        // No answer at all.
        let admin = Admin::new("http://127.0.0.1:9", "edge_test-key").unwrap();
        forget_quietly(&admin, &["2026/x.png".to_string()]).await;
    }

    #[tokio::test]
    async fn close_takes_the_limit_away_deletes_the_copy_and_forgets_it() {
        let (base, log) = serve(forgetting(200)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let deleted = AtomicBool::new(false);
        close_limited(&admin, "aktar-limited/a/x y.png", || async { deleted.store(true, Ordering::SeqCst) }).await.unwrap();
        assert!(deleted.load(Ordering::SeqCst));
        let sent = requests(&log);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].method, "DELETE");
        assert!(sent[0].target.ends_with("limits?key=aktar-limited%2Fa%2Fx%20y.png"), "{}", sent[0].target);
        assert_eq!(sent[1].json(), serde_json::json!({ "keys": ["aktar-limited/a/x y.png"] }));
        // A limit that can't be taken away stops Close before the copy goes.
        let (base, log) = serve(|_: &crate::storage::test_server::Request| Reply::json(500, r#"{"error":"D1 is down"}"#)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let deleted = AtomicBool::new(false);
        assert!(close_limited(&admin, "aktar-limited/a/x.png", || async { deleted.store(true, Ordering::SeqCst) }).await.is_err());
        assert!(!deleted.load(Ordering::SeqCst));
        assert_eq!(requests(&log).len(), 1);
    }

    #[test]
    fn trashing_takes_only_the_limited_copies_out_of_the_list() {
        let directory = std::env::temp_dir().join(format!("aktar-edge-trash-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        let store = LinkStore::load(&directory);
        store.add(link("R", LinkKind::Limit, "aktar-limited/a/x.png", None));
        store.add(link("R", LinkKind::Signed, "2026/x.png", Some("p.s")));
        store.add(link("S", LinkKind::Limit, "aktar-limited/b/y.png", None));
        let removed = store.remove_limited("R");
        assert_eq!(removed.iter().map(|link| link.key.as_str()).collect::<Vec<_>>(), vec!["aktar-limited/a/x.png"]);
        assert_eq!(store.for_record("R").iter().map(|link| link.kind).collect::<Vec<_>>(), vec![LinkKind::Signed]);
        assert_eq!(store.for_record("S").len(), 1);
        // Saved: a fresh load agrees.
        assert_eq!(LinkStore::load(&directory).for_record("R").len(), 1);
        assert!(store.remove_limited("R").is_empty());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_trashed_record_closes_its_copies_and_forgets_only_them() {
        let (base, log) = serve(forgetting(200)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let copies = vec![
            link("R", LinkKind::Limit, "aktar-limited/a/x.png", None),
            link("R", LinkKind::Signed, "2026/x.png", Some("p.s")),
            link("R", LinkKind::Limit, "aktar-limited/b/x.png", None),
        ];
        let deleted = Mutex::new(Vec::new());
        close_copies(&admin, &copies, |key| {
            deleted.lock().unwrap().push(key);
            async {}
        })
        .await;
        assert_eq!(*deleted.lock().unwrap(), vec!["aktar-limited/a/x.png".to_string(), "aktar-limited/b/x.png".to_string()]);
        let sent = requests(&log);
        assert_eq!(sent.len(), 3);
        assert!(sent[0].method == "DELETE" && sent[0].target.ends_with("limits?key=aktar-limited%2Fa%2Fx.png"), "{}", sent[0].target);
        assert!(sent[1].method == "DELETE" && sent[1].target.ends_with("limits?key=aktar-limited%2Fb%2Fx.png"), "{}", sent[1].target);
        // The record's own key isn't forgotten: it can be restored.
        assert_eq!(sent[2].json(), serde_json::json!({ "keys": ["aktar-limited/a/x.png", "aktar-limited/b/x.png"] }));
        // A limit that can't be taken away still deletes the copy.
        let (base, log) = serve(|_: &crate::storage::test_server::Request| Reply::json(500, r#"{"error":"D1 is down"}"#)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let deleted = AtomicBool::new(false);
        close_copies(&admin, &copies[..1], |_| async { deleted.store(true, Ordering::SeqCst) }).await;
        assert!(deleted.load(Ordering::SeqCst));
        assert_eq!(requests(&log).len(), 2);
        // No copies send nothing.
        let (base, log) = serve(forgetting(200)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        close_copies(&admin, &copies[1..2], |_| async {}).await;
        assert!(requests(&log).is_empty());
    }

    fn link(record: &str, kind: LinkKind, key: &str, token: Option<&str>) -> EdgeLink {
        EdgeLink {
            record_id: record.into(),
            kind,
            key: key.into(),
            token: token.map(str::to_string),
            url: format!("https://files.example.com/{key}"),
            max: (kind == LinkKind::Limit).then_some(3),
            expires: (kind == LinkKind::Signed).then_some(2_000_000_000),
            created_at: 1_700_000_000,
            destination_id: Some("D".into()),
        }
    }

    #[test]
    fn the_list_is_kept_on_this_pc() {
        let directory = std::env::temp_dir().join(format!("aktar-edge-links-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        let store = LinkStore::load(&directory);
        store.add(link("R1", LinkKind::Limit, "aktar-limited/a/x.png", None));
        store.add(link("R1", LinkKind::Signed, "2026/x.png", Some("p.s")));
        store.add(link("R2", LinkKind::Limit, "aktar-limited/b/y.png", None));
        let written: serde_json::Value = serde_json::from_slice(&std::fs::read(directory.join("edge-links.json")).unwrap()).unwrap();
        assert_eq!(written[0]["kind"], "limit");
        assert_eq!(written[0]["recordId"], "R1");
        assert_eq!(written[1]["token"], "p.s");
        assert!(written[0].get("token").is_none());
        // Read again, with an entry this version can't read left out.
        let mut values = written.as_array().unwrap().clone();
        values.push(serde_json::json!({ "kind": "somethingNew" }));
        std::fs::write(directory.join("edge-links.json"), serde_json::to_vec(&values).unwrap()).unwrap();
        let store = LinkStore::load(&directory);
        assert_eq!(store.for_record("R1").len(), 2);
        assert_eq!(store.record_for_key("D", "aktar-limited/b/y.png").as_deref(), Some("R2"));
        assert_eq!(store.record_for_key("OTHER", "aktar-limited/b/y.png"), None);
        assert_eq!(store.find("R1", "p.s").unwrap().kind, LinkKind::Signed);
        store.remove("R1", "p.s");
        assert_eq!(store.for_record("R1").len(), 1);
        assert_eq!(store.remove_record("R1").len(), 1);
        assert!(store.for_record("R1").is_empty());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn views_say_what_is_left() {
        let limited = link("R", LinkKind::Limit, "aktar-limited/a/x.png", None);
        let open = Limit { key: limited.key.clone(), max: 3, used: 1, remaining: 2, delete_file: true, created_at: 1, done_at: None };
        let used_up = Limit { used: 3, remaining: 0, ..open.clone() };
        assert_eq!(view(&limited, Some(Ok(Some(&open))), 0).state, LinkState::Open);
        assert_eq!(view(&limited, Some(Ok(Some(&open))), 0).remaining, Some(2));
        assert_eq!(view(&limited, Some(Ok(Some(&used_up))), 0).state, LinkState::UsedUp);
        assert_eq!(view(&limited, Some(Ok(None)), 0).state, LinkState::UsedUp);
        assert_eq!(view(&limited, Some(Err(())), 0).state, LinkState::Unknown);
        assert_eq!(view(&limited, None, 0).state, LinkState::Unknown);
        let signed = link("R", LinkKind::Signed, "x.png", Some("p.s"));
        assert_eq!(view(&signed, None, 1_999_999_999).state, LinkState::Open);
        assert_eq!(view(&signed, None, 2_000_000_000).state, LinkState::Expired);
        assert_eq!(view(&signed, None, 0).expires_at, Some(2_000_000_000_000));
        assert_eq!(view(&signed, None, 0).id, "p.s");
    }
}
