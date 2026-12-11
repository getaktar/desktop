//! File requests (docs/share-pages.md, part 4): a link where anyone who has
//! it can send files straight into the bucket until it expires. The page
//! PUTs each file and its metadata to presigned URLs under
//! `.aktar/requests/<id>/`; Aktar collects what arrives, runs it through
//! the destination's normal upload, and deletes the copy.
//!
//! Requests are kept on this PC only (`requests.json`, next to
//! destinations.json): not in the bucket, not transferred.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::core::{events, SharedCore};
use crate::destinations::{DestinationConfig, ProviderPreset};
use crate::storage::{Backend, S3Provider, StorageError};
use crate::t;
use crate::uploads::{JobState, RequestSource, UploadInput};

/// How long a request link can be valid: 1 hour, 1 day, 7 days (SigV4
/// presigned URLs can't live longer).
pub const DURATIONS: [u64; 3] = [3600, 86_400, 604_800];

/// The option nearest a request's own length (seconds), for Clone.
pub fn nearest_duration(length: i64) -> u64 {
    DURATIONS.into_iter().min_by_key(|duration| (*duration as i64 - length).unsigned_abs()).unwrap_or(86_400)
}
pub const SLOT_COUNTS: [u32; 4] = [1, 5, 10, 20];
pub const SIZE_LIMITS: [u64; 4] = [100_000_000, 1_000_000_000, 2_000_000_000, 5_000_000_000];
const MAX_TITLE_CHARS: usize = 100;
const MAX_NOTE_CHARS: usize = 1000;
const MAX_NAME_CHARS: usize = 200;
/// A sender's message, as the page cuts it.
pub const MAX_SENDER_NOTE_CHARS: usize = 500;
/// At most this many extensions in `accept`.
pub const MAX_ACCEPT_COUNT: usize = 30;
/// An extension is 1 to this many of `a-z0-9`.
const MAX_EXTENSION_CHARS: usize = 16;
const MAX_META_BYTES: u64 = 4096;
/// A file sent without its metadata is taken once it's this old.
const META_WAIT_MILLIS: i64 = 10 * 60_000;
/// How long after a request expires it's still checked (a send that
/// started just before).
const GRACE_MILLIS: i64 = 3_600_000;
const CHECK_INTERVAL: Duration = Duration::from_secs(120);
pub const CORS_RULE_ID: &str = "aktar-file-requests";

/// A request, as kept in requests.json.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRequest {
    pub id: String,
    #[serde(rename = "destinationID", alias = "destinationId")]
    pub destination_id: String,
    pub title: String,
    pub note: String,
    /// ISO 8601 UTC.
    pub created_at: String,
    pub expires_at: String,
    pub slot_count: u32,
    pub max_bytes: u64,
    pub link: String,
    #[serde(default)]
    pub received: u32,
    #[serde(default)]
    pub closed_at: Option<String>,
    /// The extensions it takes (lowercase, no dot); none takes any. Left
    /// out of the file when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept: Option<Vec<String>>,
    /// Where to post when files arrive (`request_webhook`); none for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook: Option<String>,
}

impl FileRequest {
    fn prefix(&self) -> String {
        prefix(&self.id)
    }

    fn expires_millis(&self) -> i64 {
        crate::util::parse_iso8601(&self.expires_at).unwrap_or(0)
    }

    /// Still checked: open, and not past its expiry plus the grace hour.
    fn is_checked_at(&self, now: i64) -> bool {
        self.closed_at.is_none() && now <= self.expires_millis() + GRACE_MILLIS
    }
}

/// Where a request's page and slots live in the bucket.
pub fn prefix(id: &str) -> String {
    format!(".aktar/requests/{id}/")
}

pub struct RequestStore {
    path: PathBuf,
    requests: Mutex<Vec<FileRequest>>,
    /// Slots being collected right now, "<request id>/<slot>".
    collecting: Mutex<HashSet<String>>,
    /// One check at a time.
    checking: tokio::sync::Mutex<()>,
}

impl RequestStore {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("requests.json");
        let requests = std::fs::read(&path).ok().and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default();
        Self { path, requests: Mutex::new(requests), collecting: Mutex::new(HashSet::new()), checking: tokio::sync::Mutex::new(()) }
    }

    /// Newest first.
    pub fn all(&self) -> Vec<FileRequest> {
        let mut requests = self.requests.lock().unwrap().clone();
        requests.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        requests
    }

    fn get(&self, id: &str) -> Option<FileRequest> {
        self.requests.lock().unwrap().iter().find(|request| request.id == id).cloned()
    }

    fn mutate(&self, change: impl FnOnce(&mut Vec<FileRequest>)) {
        let mut requests = self.requests.lock().unwrap();
        change(&mut requests);
        crate::util::write_json_atomically(&self.path, &*requests);
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut FileRequest)) {
        self.mutate(|requests| {
            if let Some(request) = requests.iter_mut().find(|request| request.id == id) {
                change(request);
            }
        });
    }

    /// Forgets a closed request.
    pub fn remove(&self, id: &str) {
        self.mutate(|requests| requests.retain(|request| request.id != id || request.closed_at.is_none()));
    }
}

// MARK: - Rules

/// A request's ID: 10 random characters from `[0-9A-Za-z]`.
pub fn new_id() -> String {
    crate::share_page::random_alphanumeric(10)
}

/// A request's page, the link that's sent.
pub fn page_key(id: &str) -> String {
    format!("{}index.html", prefix(id))
}

/// The keys of slot `index` (1-based): the file and its metadata.
pub fn slot_keys(id: &str, index: u32) -> (String, String) {
    let prefix = prefix(id);
    (format!("{prefix}{index}"), format!("{prefix}{index}.json"))
}

/// A sender's file name, made safe: its last path component, without
/// control characters or `/ \ :`, at most 200 characters, never empty.
pub fn sanitized_name(raw: &str, index: u32) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = last.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':')).take(MAX_NAME_CHARS).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        format!("upload-{index}")
    } else {
        cleaned.to_string()
    }
}

/// The name in a slot's metadata (`{ v, name, type, size, sent, note }`);
/// its `type` is ignored, the destination decides the Content-Type.
pub fn name_from_meta(data: &[u8], index: u32) -> String {
    let name = meta_string(data, "name").unwrap_or_default();
    sanitized_name(&name, index)
}

/// The sender's message in a slot's metadata, cleaned up, or none.
pub fn note_from_meta(data: &[u8]) -> Option<String> {
    sanitized_note(meta_string(data, "note").as_deref())
}

fn meta_string(data: &[u8], key: &str) -> Option<String> {
    if data.len() as u64 > MAX_META_BYTES {
        return None;
    }
    serde_json::from_slice::<serde_json::Value>(data).ok()?.get(key)?.as_str().map(str::to_string)
}

/// A sender's message as kept: no control characters but line breaks and
/// tabs, trimmed, at most 500 characters; none when nothing's left.
pub fn sanitized_note(raw: Option<&str>) -> Option<String> {
    let kept: String = raw?.chars().filter(|&c| c == '\n' || c == '\t' || !c.is_control()).collect();
    let note: String = kept.trim().chars().take(MAX_SENDER_NOTE_CHARS).collect();
    (!note.is_empty()).then_some(note)
}

// MARK: - File types

/// Why the file types typed couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptError {
    /// Something that isn't an extension (1-16 of a-z, 0-9).
    Invalid(String),
    TooMany,
}

/// "png, .JPG pdf" as ["png", "jpg", "pdf"]: split on commas, semicolons
/// and spaces, a leading dot dropped, lowercased, duplicates removed.
/// Empty text is any type ([]).
pub fn parse_accept(text: &str) -> Result<Vec<String>, AcceptError> {
    let mut result: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|part| !part.is_empty()) {
        let lowered = part.to_lowercase();
        let extension = lowered.strip_prefix('.').unwrap_or(&lowered);
        let count = extension.chars().count();
        if !(1..=MAX_EXTENSION_CHARS).contains(&count) || !extension.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(AcceptError::Invalid(part.to_string()));
        }
        if !result.iter().any(|known| known == extension) {
            result.push(extension.to_string());
        }
    }
    if result.len() > MAX_ACCEPT_COUNT {
        return Err(AcceptError::TooMany);
    }
    Ok(result)
}

/// Whether a file name's extension is one the request takes. Any name
/// passes an empty list; a name without an extension passes no other.
pub fn is_accepted(name: &str, accept: Option<&[String]>) -> bool {
    let Some(accept) = accept.filter(|accept| !accept.is_empty()) else { return true };
    let extension = crate::util::split_extension(name).1.to_lowercase();
    !extension.is_empty() && accept.contains(&extension)
}

/// What to do with a slot, from what's listed under the request's prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotState {
    Empty,
    /// The file is there but its metadata isn't yet: wait.
    Waiting,
    /// Take it: with its metadata, or without once it's 10 minutes old.
    Ready { has_meta: bool, size: i64 },
}

/// Pairs slot `index`'s file with its metadata in `objects` (key, size,
/// last modified).
pub fn slot_state(objects: &[(String, i64, Option<i64>)], id: &str, index: u32, now: i64) -> SlotState {
    let (file_key, meta_key) = slot_keys(id, index);
    let Some((_, size, modified)) = objects.iter().find(|(key, _, _)| *key == file_key) else { return SlotState::Empty };
    if objects.iter().any(|(key, _, _)| *key == meta_key) {
        return SlotState::Ready { has_meta: true, size: *size };
    }
    match modified {
        Some(modified) if now - modified >= META_WAIT_MILLIS => SlotState::Ready { has_meta: false, size: *size },
        _ => SlotState::Waiting,
    }
}

/// A CORS rule, as S3 has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct CorsRule {
    #[serde(rename = "ID", skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub allowed_origins: Vec<String>,
    pub allowed_methods: Vec<String>,
    pub allowed_headers: Vec<String>,
    pub expose_headers: Vec<String>,
    pub max_age_seconds: Option<i32>,
}

/// The rule that lets the page at `origin` send files, and a Share Once
/// page delete what it showed (docs/share-pages.md part 7). A rule with
/// PUT alone, from an older version, is rewritten with this one.
pub fn request_rule(origin: &str) -> CorsRule {
    CorsRule {
        id: Some(CORS_RULE_ID.into()),
        allowed_origins: vec![origin.to_string()],
        allowed_methods: vec!["PUT".into(), "DELETE".into()],
        allowed_headers: vec!["content-type".into(), "if-none-match".into()],
        expose_headers: vec!["etag".into()],
        max_age_seconds: Some(3600),
    }
}

/// The bucket's rules with Aktar's for `origin` added, or put in place of
/// the one it had (matched by ID, or, from a provider that drops IDs, by
/// the same origin with PUT). Every other rule stays. None when the rule
/// is there already as it should be.
pub fn merged_cors(existing: &[CorsRule], origin: &str) -> Option<Vec<CorsRule>> {
    let rule = request_rule(origin);
    let is_ours = |other: &CorsRule| {
        other.id.as_deref() == Some(CORS_RULE_ID)
            || (other.id.is_none() && other.allowed_origins == rule.allowed_origins && other.allowed_methods.iter().any(|method| method.eq_ignore_ascii_case("PUT")))
    };
    let mut rules = Vec::with_capacity(existing.len() + 1);
    let mut placed = false;
    let mut unchanged = false;
    for other in existing {
        if is_ours(other) {
            if !placed {
                unchanged = covers(other, &rule);
                rules.push(rule.clone());
                placed = true;
            }
        } else {
            rules.push(other.clone());
        }
    }
    if !placed {
        rules.push(rule);
    }
    (!(placed && unchanged && rules.len() == existing.len())).then_some(rules)
}

/// Whether `rule` already allows what `wanted` does (a provider may have
/// dropped the ID or changed the case).
fn covers(rule: &CorsRule, wanted: &CorsRule) -> bool {
    let has_all = |have: &[String], want: &[String]| want.iter().all(|item| have.iter().any(|other| other.eq_ignore_ascii_case(item) || other == "*"));
    has_all(&rule.allowed_origins, &wanted.allowed_origins)
        && has_all(&rule.allowed_methods, &wanted.allowed_methods)
        && has_all(&rule.allowed_headers, &wanted.allowed_headers)
        && has_all(&rule.expose_headers, &wanted.expose_headers)
}

/// What a page sends to the bucket from the browser: a request page's PUTs
/// or a Share Once page's DELETEs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserMethod {
    Put { conditional: bool },
    Delete,
}

impl BrowserMethod {
    pub fn name(self) -> &'static str {
        match self {
            BrowserMethod::Put { .. } => "PUT",
            BrowserMethod::Delete => "DELETE",
        }
    }

    /// The headers it sends besides the simple ones (none for a DELETE).
    pub fn request_headers(self) -> Vec<&'static str> {
        match self {
            BrowserMethod::Put { conditional } => preflight_request_headers(conditional),
            BrowserMethod::Delete => Vec::new(),
        }
    }
}

/// The headers the page sends with each PUT, lowercased: `if-none-match`
/// only when the slots are conditional.
pub fn preflight_request_headers(conditional: bool) -> Vec<&'static str> {
    if conditional {
        vec!["content-type", "if-none-match"]
    } else {
        vec!["content-type"]
    }
}

/// Whether a CORS preflight reply lets a page on `origin` PUT with
/// `request_headers`: a 2xx answer whose Allow-Origin is the origin (or
/// `*`), whose Allow-Methods has PUT (or `*`) and whose Allow-Headers has
/// every header (or `*`). Header names are matched case-insensitively.
pub fn preflight_allows(status: u16, headers: &[(String, String)], origin: &str, method: &str, request_headers: &[&str]) -> bool {
    if !(200..300).contains(&status) {
        return false;
    }
    fn values<'a>(headers: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
        headers.iter().filter(move |(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
    let list = |name: &str| -> HashSet<String> {
        values(headers, name)
            .flat_map(|value| value.split(','))
            .map(|item| item.trim().to_ascii_lowercase())
            .filter(|item| !item.is_empty())
            .collect()
    };
    let allowed_origin = values(headers, "Access-Control-Allow-Origin").next().map(str::trim);
    if !matches!(allowed_origin, Some(allowed) if allowed == "*" || allowed == origin) {
        return false;
    }
    let methods = list("Access-Control-Allow-Methods");
    if !methods.contains("*") && !methods.contains(&method.to_ascii_lowercase()) {
        return false;
    }
    let allowed_headers = list("Access-Control-Allow-Headers");
    allowed_headers.contains("*") || request_headers.iter().all(|header| allowed_headers.contains(&header.to_ascii_lowercase()))
}

/// What to add to the CORS message when the key may not change the
/// bucket's settings (an R2 "Object Read & Write" key): where to add the
/// rule by hand. None for any other failure (MinIO has no bucket CORS).
pub fn cors_hint(error: &StorageError, preset: ProviderPreset, bucket: &str) -> Option<String> {
    match error {
        StorageError::AccessDenied | StorageError::LifecycleNotAllowed => Some(match preset {
            ProviderPreset::CloudflareR2 => t!(
                "This key can’t change the bucket’s settings, so Aktar couldn’t add the rule itself. In the Cloudflare dashboard, open R2 > {0} > Settings > CORS Policy, add the rule below, then choose Create Link.",
                bucket
            ),
            _ => t!("This key can’t change the bucket’s settings, so Aktar couldn’t add the rule itself. Add the rule below in your provider’s dashboard, then choose Create Link."),
        }),
        _ => None,
    }
}

/// The origin a URL is served from.
pub fn origin_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    parsed.host_str()?;
    Some(parsed.origin().ascii_serialization())
}

/// Where the request page is served from: the public base URL, or, on a
/// temporary-link destination, the S3 endpoint itself.
pub fn page_origin(destination: &DestinationConfig) -> Option<String> {
    if destination.temporary_link_seconds().is_some() {
        return crate::storage::object_origin(destination);
    }
    origin_of(&crate::output::resolve_public_url(&destination.public_base_url, "x"))
}

// MARK: - Creating

/// What the "Request Files" dialog asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRequest {
    pub destination_id: Option<String>,
    pub title: String,
    pub note: String,
    pub seconds: u64,
    pub slot_count: u32,
    pub max_bytes: u64,
    /// Extensions as typed ("png, jpg"); empty takes any.
    #[serde(default)]
    pub accept: String,
    /// The notify URL as typed; empty for none.
    #[serde(default)]
    pub webhook: String,
}

/// Why a request couldn't be made.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CreateError {
    /// The bucket refused the CORS rule: what to allow by hand.
    Cors { message: String, rule: String },
    Failed { message: String },
}

impl From<String> for CreateError {
    fn from(message: String) -> Self {
        CreateError::Failed { message }
    }
}

impl From<StorageError> for CreateError {
    fn from(error: StorageError) -> Self {
        CreateError::Failed { message: error.to_string() }
    }
}

fn clipped(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

/// Makes a request: CORS when the page uploads to another origin, the
/// presigned slots, the page, and its link.
pub async fn create(core: &SharedCore, new: NewRequest) -> Result<FileRequest, CreateError> {
    let destination = core
        .destinations
        .find(new.destination_id.as_deref())
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    // The dialog offers the fixed options; the local API (POST
    // /v1/file-requests) any value in their ranges, like the Mac.
    let longest = DURATIONS[DURATIONS.len() - 1];
    let most = SLOT_COUNTS[SLOT_COUNTS.len() - 1];
    let largest = SIZE_LIMITS[SIZE_LIMITS.len() - 1];
    if !(DURATIONS[0]..=longest).contains(&new.seconds) || !(1..=most).contains(&new.slot_count) || !(1..=largest).contains(&new.max_bytes) {
        return Err(t!("The request could not be made.").into());
    }
    let accept = parse_accept(&new.accept).map_err(|_| t!("Write file types as extensions, such as png, jpg or pdf."))?;
    let webhook = crate::request_webhook::normalized(&new.webhook)?;
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials)?;
    // Presigned PUTs and CORS rules are S3's; another kind can't take
    // files from a browser.
    let provider = storage.s3_if(destination.capabilities().file_requests).ok_or(StorageError::Unsupported)?;
    let id = new_id();
    let conditional = destination.capabilities().conditional_writes;
    ensure_cors(core, provider, &destination, &slot_keys(&id, 1).0, BrowserMethod::Put { conditional }).await?;

    let now = crate::util::now_millis();
    let expires = now + new.seconds as i64 * 1000;
    let mut slots = Vec::new();
    for index in 1..=new.slot_count {
        let (file_key, meta_key) = slot_keys(&id, index);
        slots.push(crate::share_page::Slot {
            file: provider.presigned_put(&file_key, "application/octet-stream", conditional, new.seconds).await?,
            meta: provider.presigned_put(&meta_key, "application/json", conditional, new.seconds).await?,
        });
    }
    let title = clipped(&new.title, MAX_TITLE_CHARS);
    let note = clipped(&new.note, MAX_NOTE_CHARS);
    let mut page = crate::share_page::Page::new(crate::share_page::Kind::Request, &crate::i18n::current(), now).with_look(destination.page_theme.as_ref());
    page.expires = Some(crate::share_page::iso8601(expires));
    page.request = Some(crate::share_page::Request { title: title.clone(), note: note.clone(), max_bytes: new.max_bytes, conditional, slots, accept: accept.clone() });
    let page_key = page_key(&id);
    provider.put_page(&page_key, crate::share_page::build_page(&page)).await?;
    let link = match destination.temporary_link_seconds() {
        Some(_) => provider.temporary_url(&page_key, new.seconds).await?,
        None => crate::output::resolve_public_url(&destination.public_base_url, &page_key),
    };
    let request = FileRequest {
        id,
        destination_id: destination.id.clone(),
        title,
        note,
        created_at: crate::share_page::iso8601(now),
        expires_at: crate::share_page::iso8601(expires),
        slot_count: new.slot_count,
        max_bytes: new.max_bytes,
        link,
        received: 0,
        closed_at: None,
        accept: (!accept.is_empty()).then_some(accept),
        webhook,
    };
    core.requests.mutate(|requests| requests.push(request.clone()));
    core.notify(events::REQUESTS_CHANGED);
    Ok(request)
}

// MARK: - Extend and Clone

/// Clone: the "Request Files" dialog filled in with everything but the ID
/// and the link. The duration is the request's own length, rounded to the
/// nearest option.
pub fn clone_draft(request: &FileRequest) -> NewRequest {
    let length = crate::util::parse_iso8601(&request.expires_at).unwrap_or(0) - crate::util::parse_iso8601(&request.created_at).unwrap_or(0);
    NewRequest {
        destination_id: Some(request.destination_id.clone()),
        title: request.title.clone(),
        note: request.note.clone(),
        seconds: nearest_duration(length / 1000),
        slot_count: request.slot_count,
        max_bytes: request.max_bytes,
        accept: request.accept.as_deref().unwrap_or_default().join(", "),
        webhook: request.webhook.clone().unwrap_or_default(),
    }
}

/// `clone_draft` of a saved request.
pub fn clone_of(core: &SharedCore, id: &str) -> Option<NewRequest> {
    core.requests.get(id).map(|request| clone_draft(&request))
}

/// What Extend did: the request as saved, and whether its link changed (a
/// destination that signs its links).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Extension {
    pub request: FileRequest,
    pub link_changed: bool,
}

/// Extend (docs/share-pages.md, "Extend and Clone"): every slot is
/// presigned again for `seconds` from now (same keys, same conditional
/// rule) and the page is written again at the same key, keeping its
/// `created`. Slots already used stay used: their objects are there, and a
/// conditional PUT to them gets 412.
pub async fn extend(core: &SharedCore, id: &str, seconds: u64) -> Result<Extension, String> {
    let request = core.requests.get(id).filter(|request| request.closed_at.is_none()).ok_or_else(|| t!("This upload’s destination was removed."))?;
    let destination = core
        .destinations
        .find(Some(&request.destination_id))
        .filter(|destination| destination.id == request.destination_id)
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    if !DURATIONS.contains(&seconds) {
        return Err(t!("The request could not be made."));
    }
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    let provider = storage.s3_if(destination.capabilities().file_requests).ok_or_else(|| StorageError::Unsupported.to_string())?;
    let conditional = destination.capabilities().conditional_writes;
    let mut slots = Vec::new();
    for index in 1..=request.slot_count.max(1) {
        let (file_key, meta_key) = slot_keys(&request.id, index);
        slots.push(crate::share_page::Slot {
            file: provider.presigned_put(&file_key, "application/octet-stream", conditional, seconds).await.map_err(|error| error.to_string())?,
            meta: provider.presigned_put(&meta_key, "application/json", conditional, seconds).await.map_err(|error| error.to_string())?,
        });
    }
    let now = crate::util::now_millis();
    let expires = now + seconds as i64 * 1000;
    let created = crate::util::parse_iso8601(&request.created_at).unwrap_or(now);
    let mut page = crate::share_page::Page::new(crate::share_page::Kind::Request, &crate::i18n::current(), created).with_look(destination.page_theme.as_ref());
    page.expires = Some(crate::share_page::iso8601(expires));
    page.request = Some(crate::share_page::Request {
        title: request.title.clone(),
        note: request.note.clone(),
        max_bytes: request.max_bytes,
        conditional,
        slots,
        accept: request.accept.clone().unwrap_or_default(),
    });
    let page_key = page_key(&request.id);
    provider.put_page(&page_key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
    let link = match destination.temporary_link_seconds() {
        Some(_) => Some(provider.temporary_url(&page_key, seconds).await.map_err(|error| error.to_string())?),
        None => None,
    };
    let expires_at = crate::share_page::iso8601(expires);
    // The latest state: a check may have counted files meanwhile.
    core.requests.update(&request.id, |saved| {
        saved.expires_at = expires_at.clone();
        if let Some(link) = &link {
            saved.link = link.clone();
        }
    });
    core.notify(events::REQUESTS_CHANGED);
    let updated = core.requests.get(&request.id).unwrap_or(request.clone());
    Ok(Extension { link_changed: updated.link != request.link, request: updated })
}

/// Adds Aktar's CORS rule when the page will upload to another origin,
/// once per destination and origin. When the key may not read or write
/// the bucket's CORS rules, the rule may still be there (added in the
/// provider's dashboard): a browser's preflight to `file_key` decides.
/// For a DELETE (Share Once) the rule is checked each time: an origin
/// remembered by an older version had a rule without DELETE.
pub(crate) async fn ensure_cors(core: &SharedCore, provider: &S3Provider, destination: &DestinationConfig, file_key: &str, method: BrowserMethod) -> Result<(), CreateError> {
    let (Some(page), Some(target)) = (page_origin(destination), crate::storage::object_origin(destination)) else {
        return Err(t!("The endpoint URL is not valid.").into());
    };
    let remembered = destination.request_cors_origin.as_deref() == Some(page.as_str()) && method != BrowserMethod::Delete;
    if page == target || remembered {
        return Ok(());
    }
    let result = match provider.bucket_cors().await {
        Ok(existing) => match merged_cors(&existing, &page) {
            Some(rules) => provider.set_bucket_cors(&rules).await.inspect_err(|error| log::info!("Could not set the bucket's CORS rules: {error}")),
            None => Ok(()),
        },
        Err(error) => {
            log::info!("Could not read the bucket's CORS rules: {error}");
            Err(error)
        }
    };
    if let Err(error) = result {
        if !provider.allows_browser(&page, file_key, method).await {
            let mut message = match method {
                BrowserMethod::Put { .. } => t!("This bucket doesn’t let browsers upload to it. Allow PUT from {0} in its CORS settings, then try again.", page),
                BrowserMethod::Delete => t!("This bucket doesn’t let browsers delete from it. Allow DELETE from {0} in its CORS settings, then try again.", page),
            };
            if let Some(hint) = cors_hint(&error, destination.preset, &destination.bucket) {
                message.push_str("\n\n");
                message.push_str(&hint);
            }
            return Err(CreateError::Cors { message, rule: serde_json::to_string_pretty(&[request_rule(&page)]).unwrap_or_default() });
        }
        log::info!("The bucket's CORS rules couldn't be checked, but a browser's preflight from {page} passes");
    }
    core.destinations.modify(&destination.id, |saved| saved.request_cors_origin = Some(page.clone()));
    core.notify(events::DESTINATIONS_CHANGED);
    Ok(())
}

// MARK: - Collecting

/// Checks open requests at launch and every 2 minutes.
pub fn schedule(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            check_all(&core).await;
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });
}

/// "Check Now", and the timer's check: collects what arrived, and closes
/// what has expired.
pub async fn check_all(core: &SharedCore) {
    let _checking = core.requests.checking.lock().await;
    let now = crate::util::now_millis();
    for request in core.requests.all().into_iter().filter(|request| request.closed_at.is_none()) {
        let Some(destination) = core.destinations.find(Some(&request.destination_id)).filter(|destination| destination.id == request.destination_id) else {
            core.requests.update(&request.id, |request| request.closed_at = Some(crate::share_page::iso8601(now)));
            continue;
        };
        let Ok(credentials) = crate::credentials::load(&destination.id) else { continue };
        let Ok(provider) = crate::storage::backend(&destination, &credentials) else { continue };
        match collect(core, &provider, &destination, &request, now).await {
            Ok((found, refused)) if found.is_empty() && refused.is_empty() => {}
            Ok((found, refused)) => {
                let title = if request.title.is_empty() { t!("File Request") } else { request.title.clone() };
                let mut lines = Vec::new();
                if !found.is_empty() {
                    lines.push(if found.len() == 1 { t!("Received 1 file") } else { t!("Received {0} files", found.len()) });
                }
                // One file with a message: the message too.
                if let [Collected { note: Some(note), .. }] = found.as_slice() {
                    lines.push(crate::request_webhook::quoted(note));
                }
                lines.extend(crate::received_check::refused_line(&refused));
                crate::uploads::show_notification(core, &title, &lines.join("\n"));
                // The notify URL hears only of files that made it.
                if let Some(webhook) = request.webhook.clone().filter(|_| !found.is_empty()) {
                    let temporary_links = destination.temporary_link_seconds().is_some();
                    tauri::async_runtime::spawn(notify_webhook(webhook, request.clone(), found, temporary_links));
                }
            }
            Err(error) => log::info!("Could not check file request {}: {error}", request.id),
        }
        // That was its last check.
        if !request.is_checked_at(now) {
            let _ = close_with(core, &provider, &request.id).await;
        }
    }
    core.notify(events::REQUESTS_CHANGED);
}

/// A file a check started collecting.
struct Collected {
    name: String,
    size: i64,
    note: Option<String>,
    /// The upload's public URL once it's in history; none when it failed
    /// or was cancelled.
    done: tokio::sync::oneshot::Receiver<Option<String>>,
}

/// The notify URL hears of the files that made it into history, once
/// their uploads are done (`temporary_links`: their links are left out).
async fn notify_webhook(url: String, request: FileRequest, found: Vec<Collected>, temporary_links: bool) {
    let mut files = Vec::new();
    for collected in found {
        if let Ok(Some(public_url)) = collected.done.await {
            files.push(crate::request_webhook::File {
                name: collected.name,
                size: collected.size,
                url: (!temporary_links).then_some(public_url),
                note: collected.note,
            });
        }
    }
    crate::request_webhook::send(&url, &request, &files).await;
}

/// Starts collecting each slot that has a file; returns them, and why
/// the files the checks refused were (`received_check`).
async fn collect(core: &SharedCore, provider: &Backend, destination: &DestinationConfig, request: &FileRequest, now: i64) -> Result<(Vec<Collected>, Vec<crate::received_check::Refusal>), StorageError> {
    let mut objects = Vec::new();
    let mut token = None;
    loop {
        let listing = provider.list_recursively(&request.prefix(), token).await?;
        objects.extend(listing.objects.into_iter().map(|object| (object.key, object.size, object.last_modified)));
        token = listing.next_continuation_token;
        if token.is_none() {
            break;
        }
    }
    let mut found = Vec::new();
    let mut refused = Vec::new();
    // Checked only when it's on and there's a key.
    let virus_total_key = core.settings.get().check_received_with_virus_total.then(crate::credentials::load_virus_total_key).flatten();
    let typed = request.accept.as_deref().is_some_and(|accept| !accept.is_empty());
    for index in 1..=request.slot_count {
        let SlotState::Ready { has_meta, size } = slot_state(&objects, &request.id, index, now) else { continue };
        let busy = format!("{}/{index}", request.id);
        if !core.requests.collecting.lock().unwrap().insert(busy.clone()) {
            continue;
        }
        let (file_key, meta_key) = slot_keys(&request.id, index);
        let limit = request.max_bytes + 1_000_000;
        // Bigger than the page allows: deleted unread.
        if size < 0 || size as u64 > limit {
            let _ = provider.delete_many(&[file_key, meta_key]).await;
            core.requests.collecting.lock().unwrap().remove(&busy);
            continue;
        }
        let (name, sender_note) = match has_meta {
            true => match provider.get_small(&meta_key, MAX_META_BYTES).await {
                Ok(Some((data, _))) => (name_from_meta(&data, index), note_from_meta(&data)),
                _ => (sanitized_name("", index), None),
            },
            false => (sanitized_name("", index), None),
        };
        // The page checks the type too; one sent around it goes unread.
        if !is_accepted(&name, request.accept.as_deref()) {
            let _ = provider.delete_many(&[file_key, meta_key]).await;
            core.requests.collecting.lock().unwrap().remove(&busy);
            continue;
        }
        // Saved under a plain name (the sender's could be one Windows
        // can't use); the upload goes by the sender's.
        let folder = std::env::temp_dir().join(format!("aktar-request-{}", crate::util::new_id()));
        let extension = crate::util::split_extension(&name).1;
        let local_name = match extension.chars().all(|c| c.is_ascii_alphanumeric()) && !extension.is_empty() && extension.len() <= 16 {
            true => format!("file.{extension}"),
            false => "file".to_string(),
        };
        let path = folder.join(local_name);
        let downloaded = match std::fs::create_dir_all(&folder) {
            Ok(()) => provider.download(&file_key, &path, limit).await,
            Err(error) => Err(StorageError::Unknown(error.to_string())),
        };
        match downloaded {
            Ok(true) => {}
            Ok(false) => {
                let _ = std::fs::remove_dir_all(&folder);
                core.requests.collecting.lock().unwrap().remove(&busy);
                continue;
            }
            // Tried again on the next check.
            Err(error) => {
                log::info!("Could not download a file sent to request {}: {error}", request.id);
                let _ = std::fs::remove_dir_all(&folder);
                core.requests.collecting.lock().unwrap().remove(&busy);
                continue;
            }
        }
        // Its bytes aren't its type, or VirusTotal knows it as malicious:
        // deleted with its metadata, never uploaded.
        if let Some(refusal) = crate::received_check::check(&path, &name, typed, virus_total_key.as_deref()).await {
            log::info!("Refused a file sent to request {}: {}", request.id, refusal.reason());
            let _ = std::fs::remove_dir_all(&folder);
            let _ = provider.delete_many(&[file_key, meta_key]).await;
            core.requests.collecting.lock().unwrap().remove(&busy);
            refused.push(refusal);
            continue;
        }
        let input = UploadInput {
            original_filename: name.clone(),
            temporary_folder: Some(folder),
            request: Some(RequestSource { request_id: request.id.clone(), title: request.title.clone(), note: sender_note.clone() }),
            ..UploadInput::from_path(path)
        };
        let Some(queued) = crate::uploads::enqueue(core, vec![input], Some(destination.clone())).into_iter().next() else {
            core.requests.collecting.lock().unwrap().remove(&busy);
            continue;
        };
        let (done_sender, done) = tokio::sync::oneshot::channel();
        found.push(Collected { name, size, note: sender_note, done });
        // Once it's in history, the copy in the request's folder goes.
        let (core, destination, request_id) = (core.clone(), destination.clone(), request.id.clone());
        let mut receiver = queued.receiver;
        tauri::async_runtime::spawn(async move {
            // Told once: the notify URL doesn't wait for a retry.
            let mut done_sender = Some(done_sender);
            loop {
                let state = receiver.borrow_and_update().clone();
                match state {
                    JobState::Succeeded { public_url, .. } => {
                        if let Some(sender) = done_sender.take() {
                            let _ = sender.send(Some(public_url));
                        }
                        if let Ok(credentials) = crate::credentials::load(&destination.id) {
                            if let Ok(storage) = crate::storage::backend(&destination, &credentials) {
                                let _ = storage.delete_many(&[file_key, meta_key]).await;
                            }
                        }
                        core.requests.update(&request_id, |request| request.received += 1);
                        core.notify(events::REQUESTS_CHANGED);
                        break;
                    }
                    JobState::Cancelled => break,
                    JobState::Failed { .. } => {
                        if let Some(sender) = done_sender.take() {
                            let _ = sender.send(None);
                        }
                    }
                    _ => {}
                }
                if receiver.changed().await.is_err() {
                    break;
                }
            }
            core.requests.collecting.lock().unwrap().remove(&busy);
        });
    }
    Ok((found, refused))
}

/// "Close Now": everything under the request's folder is deleted (the link
/// stops working at once), and it's marked closed.
pub async fn close(core: &SharedCore, id: &str) -> Result<(), String> {
    let request = core.requests.get(id).ok_or_else(|| t!("The request could not be made."))?;
    let destination = core.destinations.find(Some(&request.destination_id)).filter(|destination| destination.id == request.destination_id);
    match destination.and_then(|destination| crate::credentials::load(&destination.id).ok().and_then(|credentials| crate::storage::backend(&destination, &credentials).ok())) {
        Some(provider) => close_with(core, &provider, id).await.map_err(|error| error.to_string())?,
        None => core.requests.update(id, |request| request.closed_at = Some(crate::share_page::iso8601(crate::util::now_millis()))),
    }
    core.notify(events::REQUESTS_CHANGED);
    Ok(())
}

async fn close_with(core: &SharedCore, provider: &Backend, id: &str) -> Result<(), StorageError> {
    let mut keys = Vec::new();
    let mut token = None;
    loop {
        let listing = provider.list_recursively(&prefix(id), token).await?;
        keys.extend(listing.objects.into_iter().map(|object| object.key));
        token = listing.next_continuation_token;
        if token.is_none() {
            break;
        }
    }
    if !keys.is_empty() {
        provider.delete_many(&keys).await?;
    }
    core.requests.update(id, |request| request.closed_at = Some(crate::share_page::iso8601(crate::util::now_millis())));
    Ok(())
}

/// A destination is being removed: its requests close (while its keys
/// can still delete their folders).
pub fn close_for_destination(core: &SharedCore, destination: &DestinationConfig) {
    let open: Vec<String> = core
        .requests
        .all()
        .into_iter()
        .filter(|request| request.destination_id == destination.id && request.closed_at.is_none())
        .map(|request| request.id)
        .collect();
    if open.is_empty() {
        return;
    }
    let now = crate::share_page::iso8601(crate::util::now_millis());
    for id in &open {
        core.requests.update(id, |request| request.closed_at = Some(now.clone()));
    }
    if let Some(provider) = crate::credentials::load(&destination.id).ok().and_then(|credentials| crate::storage::backend(destination, &credentials).ok()) {
        tauri::async_runtime::spawn(async move {
            for id in open {
                let mut token = None;
                let mut keys = Vec::new();
                while let Ok(listing) = provider.list_recursively(&prefix(&id), token).await {
                    keys.extend(listing.objects.into_iter().map(|object| object.key));
                    token = listing.next_continuation_token;
                    if token.is_none() {
                        break;
                    }
                }
                if !keys.is_empty() {
                    let _ = provider.delete_many(&keys).await;
                }
            }
        });
    }
    core.notify(events::REQUESTS_CHANGED);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_with_the_nearest_duration() {
        assert_eq!(nearest_duration(3600), 3600);
        assert_eq!(nearest_duration(5 * 3600), 3600);
        assert_eq!(nearest_duration(2 * 86_400), 86_400);
        assert_eq!(nearest_duration(6 * 86_400), 7 * 86_400);
        assert_eq!(page_key("abc"), ".aktar/requests/abc/index.html");
        let request = FileRequest {
            id: "abc".into(),
            destination_id: "D1".into(),
            title: "Logs".into(),
            note: "Please".into(),
            created_at: "2026-12-01T10:00:00Z".into(),
            // Extended once: 30 hours after it was made.
            expires_at: "2026-12-02T16:00:00Z".into(),
            slot_count: 5,
            max_bytes: 100_000_000,
            link: "https://x/.aktar/requests/abc/index.html".into(),
            received: 2,
            closed_at: Some("2026-12-02T17:00:00Z".into()),
            accept: Some(vec!["png".into(), "pdf".into()]),
            webhook: Some("https://ntfy.sh/x".into()),
        };
        assert_eq!(
            clone_draft(&request),
            NewRequest {
                destination_id: Some("D1".into()),
                title: "Logs".into(),
                note: "Please".into(),
                seconds: 86_400,
                slot_count: 5,
                max_bytes: 100_000_000,
                accept: "png, pdf".into(),
                webhook: "https://ntfy.sh/x".into(),
            }
        );
        let plain = clone_draft(&FileRequest { accept: None, webhook: None, ..request });
        assert_eq!((plain.accept.as_str(), plain.webhook.as_str()), ("", ""));
    }

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitized_name("report.pdf", 1), "report.pdf");
        assert_eq!(sanitized_name("../../etc/passwd", 2), "passwd");
        assert_eq!(sanitized_name("C:\\Users\\x\\a.txt", 3), "a.txt");
        assert_eq!(sanitized_name("a:b\u{0}c\nd.txt", 4), "abcd.txt");
        assert_eq!(sanitized_name("", 5), "upload-5");
        assert_eq!(sanitized_name("  ", 6), "upload-6");
        assert_eq!(sanitized_name("..", 7), "upload-7");
        assert_eq!(sanitized_name("dir/", 8), "upload-8");
        assert_eq!(sanitized_name(&"é".repeat(300), 9).chars().count(), 200);
        assert_eq!(name_from_meta(br#"{"v":1,"name":"shot.png","type":"text/html","size":3,"sent":"2026-11-09T12:00:00Z"}"#, 1), "shot.png");
        assert_eq!(name_from_meta(b"not json", 2), "upload-2");
        assert_eq!(name_from_meta(br#"{"name":42}"#, 3), "upload-3");
    }

    #[test]
    fn pairs_slots_with_their_metadata() {
        let now = 100 * 60_000;
        let objects = vec![
            (".aktar/requests/abc/index.html".to_string(), 10, Some(0)),
            (".aktar/requests/abc/1".to_string(), 5, Some(now - 1000)),
            (".aktar/requests/abc/1.json".to_string(), 80, Some(now - 1000)),
            (".aktar/requests/abc/2".to_string(), 7, Some(now - 1000)),
            (".aktar/requests/abc/3".to_string(), 9, Some(now - META_WAIT_MILLIS)),
            (".aktar/requests/abc/12".to_string(), 1, Some(now)),
        ];
        assert_eq!(slot_state(&objects, "abc", 1, now), SlotState::Ready { has_meta: true, size: 5 });
        assert_eq!(slot_state(&objects, "abc", 2, now), SlotState::Waiting);
        assert_eq!(slot_state(&objects, "abc", 3, now), SlotState::Ready { has_meta: false, size: 9 });
        assert_eq!(slot_state(&objects, "abc", 4, now), SlotState::Empty);
        // "1" is not "12".
        assert_eq!(slot_state(&objects, "abc", 12, now), SlotState::Waiting);
        assert_eq!(slot_keys("abc", 3), (".aktar/requests/abc/3".into(), ".aktar/requests/abc/3.json".into()));
        let id = new_id();
        assert!(id.len() == 10 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    }

    #[test]
    fn merges_the_cors_rule() {
        let origin = "https://cdn.example.com";
        let other = CorsRule {
            id: Some("site".into()),
            allowed_origins: vec!["https://example.com".into()],
            allowed_methods: vec!["GET".into()],
            allowed_headers: vec![],
            expose_headers: vec![],
            max_age_seconds: None,
        };
        // Added next to the rules there are.
        let merged = merged_cors(std::slice::from_ref(&other), origin).unwrap();
        assert_eq!(merged, vec![other.clone(), request_rule(origin)]);
        // Already there: nothing to write.
        assert_eq!(merged_cors(&merged, origin), None);
        // Another origin replaces it, by ID.
        let moved = merged_cors(&merged, "https://files.example.com").unwrap();
        assert_eq!(moved, vec![other.clone(), request_rule("https://files.example.com")]);
        // A provider that drops IDs: matched by origin and PUT.
        let without_id = CorsRule { id: None, ..request_rule(origin) };
        assert_eq!(merged_cors(&[without_id.clone(), other.clone()], origin), None);
        let narrower = CorsRule { allowed_headers: vec!["content-type".into()], ..without_id };
        assert_eq!(merged_cors(&[narrower, other.clone()], origin).unwrap(), vec![request_rule(origin), other.clone()]);
        // The rule an older version wrote (PUT only) gets DELETE.
        let put_only = CorsRule { allowed_methods: vec!["PUT".into()], ..request_rule(origin) };
        assert_eq!(merged_cors(&[put_only], origin).unwrap(), vec![request_rule(origin)]);
        // The JSON shown when the bucket refuses.
        let json = serde_json::to_string(&request_rule(origin)).unwrap();
        assert_eq!(
            json,
            r#"{"ID":"aktar-file-requests","AllowedOrigins":["https://cdn.example.com"],"AllowedMethods":["PUT","DELETE"],"AllowedHeaders":["content-type","if-none-match"],"ExposeHeaders":["etag"],"MaxAgeSeconds":3600}"#
        );
    }

    fn reply(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn reads_preflight_replies() {
        let origin = "https://cdn.example.com";
        let both = preflight_request_headers(true);
        let plain = preflight_request_headers(false);
        assert_eq!(both, ["content-type", "if-none-match"]);
        assert_eq!(plain, ["content-type"]);
        let full = reply(&[
            ("Access-Control-Allow-Origin", origin),
            ("Access-Control-Allow-Methods", "PUT"),
            ("Access-Control-Allow-Headers", "content-type,if-none-match"),
        ]);
        assert!(preflight_allows(200, &full, origin, "PUT", &both));
        // Names and values in any case, lists with spaces.
        let mixed = reply(&[
            ("access-control-allow-origin", origin),
            ("ACCESS-CONTROL-ALLOW-METHODS", "GET, put"),
            ("Access-Control-Allow-Headers", "Content-Type, If-None-Match"),
        ]);
        assert!(preflight_allows(204, &mixed, origin, "PUT", &both));
        // Wildcards.
        let wildcards = reply(&[("Access-Control-Allow-Origin", "*"), ("Access-Control-Allow-Methods", "*"), ("Access-Control-Allow-Headers", "*")]);
        assert!(preflight_allows(200, &wildcards, origin, "PUT", &both));
        // Content-Type alone is enough when the slots aren't conditional.
        let content_type = reply(&[("Access-Control-Allow-Origin", origin), ("Access-Control-Allow-Methods", "PUT"), ("Access-Control-Allow-Headers", "content-type")]);
        assert!(preflight_allows(200, &content_type, origin, "PUT", &plain));
        assert!(!preflight_allows(200, &content_type, origin, "PUT", &both));

        // Refusals.
        assert!(!preflight_allows(400, &[], origin, "PUT", &plain));
        assert!(!preflight_allows(403, &full, origin, "PUT", &both));
        let other_origin = reply(&[
            ("Access-Control-Allow-Origin", "https://example.com"),
            ("Access-Control-Allow-Methods", "PUT"),
            ("Access-Control-Allow-Headers", "content-type,if-none-match"),
        ]);
        assert!(!preflight_allows(200, &other_origin, origin, "PUT", &both));
        let get_only = reply(&[("Access-Control-Allow-Origin", origin), ("Access-Control-Allow-Methods", "GET, HEAD"), ("Access-Control-Allow-Headers", "*")]);
        assert!(!preflight_allows(200, &get_only, origin, "PUT", &both));
        let no_origin = reply(&[("Access-Control-Allow-Methods", "PUT"), ("Access-Control-Allow-Headers", "*")]);
        assert!(!preflight_allows(200, &no_origin, origin, "PUT", &both));
        let no_headers = reply(&[("Access-Control-Allow-Origin", origin), ("Access-Control-Allow-Methods", "PUT")]);
        assert!(!preflight_allows(200, &no_headers, origin, "PUT", &plain));

        // A Share Once page's DELETE sends no headers of its own.
        let delete = BrowserMethod::Delete;
        assert_eq!(delete.request_headers(), Vec::<&str>::new());
        let deletes = reply(&[("Access-Control-Allow-Origin", origin), ("Access-Control-Allow-Methods", "PUT, DELETE")]);
        assert!(preflight_allows(200, &deletes, origin, delete.name(), &delete.request_headers()));
        assert!(!preflight_allows(200, &full, origin, delete.name(), &delete.request_headers()));
        assert!(preflight_allows(200, &wildcards, origin, "DELETE", &[]));
    }

    #[test]
    fn hints_where_to_add_the_rule() {
        let r2 = cors_hint(&StorageError::AccessDenied, ProviderPreset::CloudflareR2, "files").unwrap();
        assert!(r2.contains("R2 > files > Settings > CORS Policy"), "{r2}");
        let other = cors_hint(&StorageError::LifecycleNotAllowed, ProviderPreset::AmazonS3, "files").unwrap();
        assert!(other.contains("your provider’s dashboard") && !other.contains("Cloudflare"), "{other}");
        assert_eq!(cors_hint(&StorageError::LifecycleUnsupported, ProviderPreset::CloudflareR2, "files"), None);
        assert_eq!(cors_hint(&StorageError::Unknown("NotImplemented".into()), ProviderPreset::AmazonS3, "files"), None);
        assert_eq!(cors_hint(&StorageError::Connection("refused".into()), ProviderPreset::CloudflareR2, "files"), None);
    }

    #[test]
    fn finds_origins() {
        assert_eq!(origin_of("https://cdn.example.com/a/b").as_deref(), Some("https://cdn.example.com"));
        assert_eq!(origin_of("http://127.0.0.1:9000/bucket/x").as_deref(), Some("http://127.0.0.1:9000"));
        assert_eq!(origin_of("not a url"), None);
    }

    #[test]
    fn reads_requests_json() {
        let json = r#"[{"id":"abc","destinationID":"D","title":"","note":"","createdAt":"2026-11-09T12:00:00Z","expiresAt":"2026-11-10T12:00:00Z","slotCount":10,"maxBytes":2000000000,"link":"https://x","received":2,"closedAt":null}]"#;
        let requests: Vec<FileRequest> = serde_json::from_str(json).unwrap();
        let request = &requests[0];
        assert_eq!(request.received, 2);
        let expires = crate::util::parse_iso8601("2026-11-10T12:00:00Z").unwrap();
        assert!(request.is_checked_at(expires + GRACE_MILLIS));
        assert!(!request.is_checked_at(expires + GRACE_MILLIS + 1));
        assert_eq!(serde_json::to_string(&requests).unwrap(), json);
        // Older files have no file types or notify URL: none.
        assert_eq!((request.accept.as_ref(), request.webhook.as_ref()), (None, None));
        let mut typed = request.clone();
        typed.accept = Some(vec!["png".into()]);
        typed.webhook = Some("https://ntfy.sh/x".into());
        let written = serde_json::to_string(&typed).unwrap();
        assert!(written.ends_with(r#""closedAt":null,"accept":["png"],"webhook":"https://ntfy.sh/x"}"#), "{written}");
        assert_eq!(serde_json::from_str::<FileRequest>(&written).unwrap(), typed);
    }

    #[test]
    fn older_requests_still_load() {
        let json = r#"[{"id":"r1","destinationId":"7F0C5C7A-8D7B-4C3C-9C55-2C5E2B1E9A11","title":"","note":"","createdAt":"2026-11-10T10:00:00Z","expiresAt":"2026-11-11T10:00:00Z","slotCount":5,"maxBytes":100,"link":"https://x/y","received":0}]"#;
        let requests: Vec<FileRequest> = serde_json::from_str(json).unwrap();
        assert_eq!(requests[0].accept, None);
        assert_eq!(requests[0].webhook, None);
    }

    #[test]
    fn parses_file_types() {
        assert_eq!(parse_accept(""), Ok(vec![]));
        assert_eq!(parse_accept(" png, .JPG  pdf;png "), Ok(vec!["png".to_string(), "jpg".into(), "pdf".into()]));
        assert_eq!(parse_accept("png, image/*"), Err(AcceptError::Invalid("image/*".into())));
        assert!(parse_accept("averyveryverylongext").is_err());
        assert!(parse_accept(&"a".repeat(16)).is_ok());
        assert!(parse_accept(".").is_err());
        let many: Vec<String> = (1..=31).map(|index| format!("e{index}")).collect();
        assert_eq!(parse_accept(&many.join(",")), Err(AcceptError::TooMany));
        assert_eq!(parse_accept(&many[..30].join(",")).unwrap().len(), 30);
    }

    #[test]
    fn checks_file_types() {
        let png = vec!["png".to_string()];
        assert!(is_accepted("a.exe", None));
        assert!(is_accepted("a", Some(&[])));
        assert!(is_accepted("Shot.PNG", Some(&png)));
        assert!(!is_accepted("shot.png.exe", Some(&png)));
        assert!(!is_accepted("upload-3", Some(&png)));
    }

    #[test]
    fn reads_and_cleans_the_senders_note() {
        let meta = br#"{"v":1,"name":"a.png","note":"  Hi\u0007 there\nsecond line  "}"#;
        assert_eq!(name_from_meta(meta, 1), "a.png");
        assert_eq!(note_from_meta(meta).as_deref(), Some("Hi there\nsecond line"));
        assert_eq!(note_from_meta(br#"{"v":1,"name":"a"}"#), None);
        assert_eq!(note_from_meta(br#"{"note":42}"#), None);
        assert_eq!(sanitized_note(Some("   ")), None);
        assert_eq!(sanitized_note(Some("a\tb\r\n")).as_deref(), Some("a\tb"));
        assert_eq!(sanitized_note(Some(&"x".repeat(600))).map(|note| note.chars().count()), Some(500));
    }
}
