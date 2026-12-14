//! Same links, different bucket (the Mac repo's docs/aktar-edge.md, O4).
//!
//! The Worker reads from an ordered list of origins. Move and Keep Links
//! puts another S3-compatible destination in front of what it reads now,
//! copies every object there with the same key, and then hands that
//! destination the public base URL, the `edge` object and the edge key, so
//! links on the destination's own domain keep working during and after
//! the move. Stop Reading the Old Bucket leaves the new one alone in the
//! list.
//!
//! Also here: Edge on a non-R2 destination (route mode only, no R2
//! binding, the destination itself as the Worker's only origin).
//!
//! The move this PC started is kept in edge-move.json next to the app's
//! data (never synced), so Continue Move… works after a relaunch.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::{EdgeMode, PRESIGNED_MAX_SECONDS};
use crate::credentials::StorageCredentials;
use crate::destinations::{DestinationConfig, ProviderPreset, StorageKind};
use crate::t;

/// The Worker takes 1 to 4 origins.
pub const MAX_ORIGINS: usize = 4;

// MARK: - Origins

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OriginKind {
    R2,
    S3,
}

/// An origin as `PUT origins` takes it. The secret is write only: left
/// out, the Worker keeps the one it has for the id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginInput {
    pub id: String,
    pub kind: OriginKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_style: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_access_key: Option<String>,
}

impl OriginInput {
    /// The Worker's R2 binding.
    pub fn r2(id: &str) -> Self {
        Self { id: id.to_string(), kind: OriginKind::R2, endpoint: None, bucket: None, region: None, path_style: None, access_key_id: None, secret_access_key: None }
    }
}

/// An origin as the Worker lists it: never the secret.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    pub id: String,
    pub kind: OriginKind,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub path_style: bool,
    #[serde(default)]
    pub access_key_id: Option<String>,
    #[serde(default)]
    pub has_secret: bool,
}

/// `GET` / `PUT origins`' answer: the list, and whether the Worker has the
/// R2 binding. Entries this version can't read are left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Origins {
    #[serde(default, deserialize_with = "lenient_origins")]
    pub origins: Vec<Origin>,
    #[serde(default)]
    pub r2: bool,
}

fn lenient_origins<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Origin>, D::Error> {
    let values = Option::<Vec<serde_json::Value>>::deserialize(deserializer)?.unwrap_or_default();
    Ok(values.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect())
}

/// The endpoint as the Worker reads it: `https://<host>`, nothing after
/// the host. None for an http endpoint or one with a folder.
pub fn origin_endpoint(endpoint: &str) -> Option<String> {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") { trimmed.to_string() } else { format!("https://{trimmed}") };
    let url = url::Url::parse(&with_scheme).ok()?;
    if url.scheme() != "https" || url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() || !url.path().trim_matches('/').is_empty() {
        return None;
    }
    let host = url.host_str().filter(|host| !host.is_empty())?;
    Some(match url.port() {
        Some(port) => format!("https://{host}:{port}"),
        None => format!("https://{host}"),
    })
}

/// The origin's id: `s3-` and the destination's id lowercased, every run
/// of other characters than a-z and 0-9 one hyphen, cut to 40 characters
/// without a trailing hyphen.
pub fn origin_id(destination_id: &str) -> String {
    let mut id = String::from("s3-");
    let mut hyphen = false;
    for character in destination_id.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            id.push(character);
            hyphen = false;
        } else if !hyphen {
            id.push('-');
            hyphen = true;
        }
    }
    id.truncate(40);
    while id.ends_with('-') {
        id.pop();
    }
    id
}

/// A destination as an S3 origin of the Worker, with its keys (sealed by
/// the Worker with the edge key, never read back).
pub fn origin_for(destination: &DestinationConfig, credentials: &StorageCredentials) -> Result<OriginInput, String> {
    let endpoint = origin_endpoint(&destination.endpoint).ok_or_else(endpoint_message)?;
    let region = destination.region.trim();
    Ok(OriginInput {
        id: origin_id(&destination.id),
        kind: OriginKind::S3,
        endpoint: Some(endpoint),
        bucket: Some(destination.bucket.trim().to_string()),
        region: Some(if region.is_empty() { "auto".into() } else { region.to_string() }),
        path_style: Some(destination.force_path_style),
        access_key_id: Some(credentials.access_key_id.clone()),
        secret_access_key: Some(credentials.secret_access_key.clone()),
    })
}

/// Step 2: the target first, then what the Worker reads now as the
/// fallback: the origins it lists (sent back without their secrets, which
/// it keeps by id), or the R2 binding when it lists none. At most four.
/// Run again (Continue Move), the target stays first and isn't listed
/// twice.
pub fn move_origins(target: OriginInput, current: &[Origin], has_r2: bool) -> Vec<OriginInput> {
    let old: Vec<OriginInput> = if current.is_empty() {
        if has_r2 {
            vec![OriginInput::r2("r2")]
        } else {
            Vec::new()
        }
    } else {
        current
            .iter()
            .filter(|origin| origin.id != target.id)
            .map(|origin| match origin.kind {
                OriginKind::R2 => OriginInput::r2(&origin.id),
                OriginKind::S3 => OriginInput {
                    id: origin.id.clone(),
                    kind: OriginKind::S3,
                    endpoint: origin.endpoint.clone(),
                    bucket: origin.bucket.clone(),
                    region: origin.region.clone(),
                    path_style: Some(origin.path_style),
                    access_key_id: origin.access_key_id.clone(),
                    secret_access_key: None,
                },
            })
            .collect()
    };
    let mut origins = vec![target];
    origins.extend(old);
    origins.truncate(MAX_ORIGINS);
    origins
}

// MARK: - Targets

fn endpoint_message() -> String {
    t!("Edge reads only from an https endpoint without a folder after the domain.")
}

/// Why a destination can't take the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetProblem {
    /// Not S3-compatible, the source itself, or without a bucket.
    NotS3,
    HasEdge,
    /// http, or a folder after the host.
    Endpoint,
}

impl TargetProblem {
    pub fn message(self) -> String {
        match self {
            TargetProblem::NotS3 => t!("Pick an S3-compatible destination."),
            TargetProblem::HasEdge => t!("This destination has its own Aktar Edge."),
            TargetProblem::Endpoint => endpoint_message(),
        }
    }
}

/// Another S3-compatible destination without its own Edge, with a bucket
/// and an endpoint the Worker can read.
pub fn target_problem(target: &DestinationConfig, source_id: &str) -> Option<TargetProblem> {
    if target.id == source_id || target.kind() != StorageKind::S3 {
        return Some(TargetProblem::NotS3);
    }
    if target.edge.is_some() {
        return Some(TargetProblem::HasEdge);
    }
    if target.bucket.trim().is_empty() {
        return Some(TargetProblem::NotS3);
    }
    if origin_endpoint(&target.endpoint).is_none() {
        return Some(TargetProblem::Endpoint);
    }
    None
}

/// Move and Keep Links is offered in route mode only: links on the
/// destination's own domain.
pub fn can_move(destination: &DestinationConfig) -> bool {
    destination.edge.as_ref().is_some_and(|edge| edge.mode == EdgeMode::Route)
}

// MARK: - Edge on a non-R2 destination

/// Whether the Aktar Edge section offers Set Up Aktar Edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "reason")]
pub enum SetupOption {
    /// R2: the bucket binding.
    R2,
    /// Another S3-compatible destination on a domain of its own: route
    /// mode, the destination as the Worker's only origin (the zone is
    /// checked with the token, in Options).
    S3,
    /// Shown with why, without the button.
    Unavailable(String),
    /// Another destination's Edge uses the Worker this setup would make:
    /// the button is shown disabled, with why.
    Blocked(String),
}

/// None for kinds without the section (not S3-compatible).
pub fn setup_option(destination: &DestinationConfig) -> Option<SetupOption> {
    if destination.preset == ProviderPreset::CloudflareR2 {
        return Some(if destination.account_id.as_deref().is_some_and(|id| !id.trim().is_empty()) {
            SetupOption::R2
        } else {
            SetupOption::Unavailable(t!("Aktar Edge needs a Cloudflare R2 destination."))
        });
    }
    if destination.kind() != StorageKind::S3 {
        return None;
    }
    if destination.bucket.trim().is_empty() || origin_endpoint(&destination.endpoint).is_none() {
        return Some(SetupOption::Unavailable(endpoint_message()));
    }
    if !has_own_public_domain(&destination.public_base_url, &destination.endpoint) {
        return Some(SetupOption::Unavailable(no_zone_message()));
    }
    Some(SetupOption::S3)
}

/// One destination per Worker (docs/aktar-edge.md, "Where it runs"): the
/// Worker this destination's setup would make already serves another
/// destination on this PC (the old bucket after a move, or a bucket of the
/// same name at another service). Why, or None. Its own Edge (a
/// reinstall) doesn't count.
pub fn worker_conflict(destination: &DestinationConfig, destinations: &[DestinationConfig]) -> Option<String> {
    let worker = super::worker_name(&destination.bucket);
    destinations
        .iter()
        .filter(|other| other.id != destination.id)
        .find(|other| other.edge.as_ref().is_some_and(|edge| edge.worker == worker))
        .map(|other| t!("This bucket’s Worker already serves {0}. Remove Edge there first.", other.name))
}

/// `setup_option`, with the setup refused while another destination's
/// Edge uses the same Worker.
pub fn setup_option_among(destination: &DestinationConfig, destinations: &[DestinationConfig]) -> Option<SetupOption> {
    match setup_option(destination) {
        Some(SetupOption::R2 | SetupOption::S3) => match worker_conflict(destination, destinations) {
            Some(reason) => Some(SetupOption::Blocked(reason)),
            None => setup_option(destination),
        },
        other => other,
    }
}

pub fn no_zone_message() -> String {
    t!("Aktar Edge needs this destination’s public domain on Cloudflare.")
}

/// Storage services' own domains, where a public link is never a domain of
/// the user's.
const PROVIDER_DOMAINS: [&str; 8] = ["amazonaws.com", "backblazeb2.com", "digitaloceanspaces.com", "wasabisys.com", "cloudflarestorage.com", "linodeobjects.com", "googleapis.com", "scw.cloud"];

/// A public link on a domain of the user's own, with nothing after the
/// host: not r2.dev, not the endpoint's host (or under it) and not a
/// storage service's own domain.
pub fn has_own_public_domain(public_base_url: &str, endpoint: &str) -> bool {
    let trimmed = public_base_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let with_scheme = if trimmed.contains("://") { trimmed.to_string() } else { format!("https://{trimmed}") };
    let Ok(url) = url::Url::parse(&with_scheme) else { return false };
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else { return false };
    if host.ends_with(".r2.dev") || !host.contains('.') || !url.path().trim_matches('/').is_empty() {
        return false;
    }
    let under = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    let endpoint = endpoint.trim();
    let endpoint_url = if endpoint.contains("://") { endpoint.to_string() } else { format!("https://{endpoint}") };
    let endpoint_host = url::Url::parse(&endpoint_url).ok().and_then(|url| url.host_str().map(str::to_ascii_lowercase)).filter(|host| !host.is_empty());
    if endpoint_host.as_deref().is_some_and(under) {
        return false;
    }
    !PROVIDER_DOMAINS.iter().any(|domain| under(domain))
}

// MARK: - Copying

/// Share pages, galleries and pages put aside by Close Link: written again
/// as pages (text/html, opened in the browser) instead of as files. `keys`
/// is every key of the bucket: a share page sits next to its file.
pub fn is_aktar_page_key(key: &str, keys: &HashSet<String>) -> bool {
    if key.ends_with(".gallery.html") || key.ends_with(".gallery.html.closed") {
        return true;
    }
    let page = key.strip_suffix(".closed").filter(|page| page.ends_with(".html")).unwrap_or(key);
    page.strip_suffix(".html").is_some_and(|file| !file.is_empty() && keys.contains(file))
}

/// Whether a key goes along: everything but History Sync's own files
/// (which belong to each bucket) and folder markers.
pub fn copies_in_move(key: &str) -> bool {
    !crate::sync::format::is_sync_key(key) && !key.ends_with('/')
}

/// An object of the source bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveObject {
    pub key: String,
    pub size: u64,
}

/// What a copy needs of the two buckets.
pub(crate) trait MoveStore: Sync {
    /// The source bucket, every key however deep, a page at a time.
    async fn list(&self, token: Option<String>) -> Result<(Vec<MoveObject>, Option<String>), String>;
    /// What the target has at the key, or None.
    async fn target_size(&self, key: &str) -> Result<Option<u64>, String>;
    async fn copy(&self, object: &MoveObject, is_page: bool) -> Result<(), String>;
}

/// How far a copy is: "Listing files… 1,200 so far", then "Copied 1,204
/// of 3,310 files".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyProgress {
    /// Listed so far, then all of them.
    pub total: usize,
    /// Copied, or already on the target with the same size.
    pub copied: usize,
    pub failed: usize,
    pub listing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyFailure {
    pub key: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyResult {
    #[serde(flatten)]
    pub progress: CopyProgress,
    pub cancelled: bool,
    /// The first few keys that couldn't be copied, with why.
    pub failures: Vec<CopyFailure>,
}

const FAILURES_KEPT: usize = 20;
/// Copies at once.
const CONCURRENCY: usize = 4;

pub type CopyReport<'a> = &'a (dyn Fn(CopyProgress) + Send + Sync);

struct Shared<'a, S> {
    store: &'a S,
    objects: &'a [MoveObject],
    keys: &'a HashSet<String>,
    next: AtomicUsize,
    state: Mutex<(CopyProgress, Vec<CopyFailure>)>,
    cancel: &'a AtomicBool,
    stopped: AtomicBool,
    report: CopyReport<'a>,
}

async fn work<S: MoveStore>(shared: &Shared<'_, S>) {
    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            shared.stopped.store(true, Ordering::SeqCst);
            return;
        }
        let index = shared.next.fetch_add(1, Ordering::SeqCst);
        let Some(object) = shared.objects.get(index) else { return };
        let result = async {
            if shared.store.target_size(&object.key).await? != Some(object.size) {
                shared.store.copy(object, is_aktar_page_key(&object.key, shared.keys)).await?;
            }
            Ok::<(), String>(())
        }
        .await;
        let mut state = shared.state.lock().unwrap();
        match result {
            Ok(()) => state.0.copied += 1,
            Err(message) => {
                state.0.failed += 1;
                if state.1.len() < FAILURES_KEPT {
                    state.1.push(CopyFailure { key: object.key.clone(), message });
                }
            }
        }
        (shared.report)(state.0);
    }
}

/// Step 3: lists the source, then copies each object the target doesn't
/// have with the same size. Resumable by nature: a second run skips
/// what's there. A failure is counted and the copy goes on; the move
/// finishes only when nothing failed. A listing that fails stops it.
pub(crate) async fn copy_objects<S: MoveStore>(store: &S, report: CopyReport<'_>, cancel: &AtomicBool) -> Result<CopyResult, String> {
    let mut objects: Vec<MoveObject> = Vec::new();
    let mut token = None;
    let mut progress = CopyProgress { listing: true, ..CopyProgress::default() };
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Ok(CopyResult { progress, cancelled: true, failures: Vec::new() });
        }
        let (page, next) = store.list(token).await?;
        objects.extend(page.into_iter().filter(|object| copies_in_move(&object.key)));
        progress.total = objects.len();
        report(progress);
        match next {
            Some(next) => token = Some(next),
            None => break,
        }
    }
    progress.listing = false;
    report(progress);
    let keys: HashSet<String> = objects.iter().map(|object| object.key.clone()).collect();
    let shared = Shared { store, objects: &objects, keys: &keys, next: AtomicUsize::new(0), state: Mutex::new((progress, Vec::new())), cancel, stopped: AtomicBool::new(false), report };
    debug_assert_eq!(CONCURRENCY, 4);
    tokio::join!(work(&shared), work(&shared), work(&shared), work(&shared));
    let (progress, failures) = shared.state.into_inner().unwrap();
    let cancelled = shared.stopped.load(Ordering::SeqCst) && progress.copied + progress.failed < progress.total;
    Ok(CopyResult { progress, cancelled, failures })
}

/// Pages are small; anything bigger isn't one of Aktar's pages and goes
/// as a file.
pub const PAGE_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// The largest object copied.
const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// The two buckets of a move, through their S3 APIs. Each object goes
/// through a file in the temp folder.
pub struct S3MoveStore {
    pub source: crate::storage::S3Provider,
    pub target: crate::storage::S3Provider,
    pub temp: PathBuf,
}

impl MoveStore for S3MoveStore {
    async fn list(&self, token: Option<String>) -> Result<(Vec<MoveObject>, Option<String>), String> {
        let listing = self.source.list_recursively("", token).await.map_err(|error| error.to_string())?;
        let objects = listing.objects.into_iter().map(|object| MoveObject { key: object.key, size: u64::try_from(object.size).unwrap_or(0) }).collect();
        Ok((objects, listing.next_continuation_token))
    }

    async fn target_size(&self, key: &str) -> Result<Option<u64>, String> {
        let info = self.target.object_info(key).await.map_err(|error| error.to_string())?;
        Ok(info.map(|object| u64::try_from(object.size).unwrap_or(0)))
    }

    async fn copy(&self, object: &MoveObject, is_page: bool) -> Result<(), String> {
        if is_page && object.size <= PAGE_MAX_BYTES {
            match self.source.get_small(&object.key, PAGE_MAX_BYTES).await.map_err(|error| error.to_string())? {
                // Gone from the source since the listing: nothing to copy.
                None => return Ok(()),
                Some((bytes, _)) => {
                    if let Ok(html) = String::from_utf8(bytes) {
                        return self.target.put_page(&object.key, html).await.map_err(|error| error.to_string());
                    }
                }
            }
        }
        std::fs::create_dir_all(&self.temp).map_err(|error| error.to_string())?;
        let path = self.temp.join(crate::util::new_id());
        let result = async {
            let Some(content_type) = self.source.download_with_type(&object.key, &path, MAX_BYTES).await.map_err(|error| error.to_string())? else {
                return Ok(());
            };
            let content_type = content_type.filter(|value| !value.trim().is_empty()).unwrap_or_else(|| "application/octet-stream".into());
            self.target.upload(&path, &object.key, &content_type, std::sync::Arc::new(crate::storage::Progress::default()), false).await.map(drop).map_err(|error| error.to_string())
        }
        .await;
        let _ = std::fs::remove_file(&path);
        result
    }
}

// MARK: - State

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MovePhase {
    /// From the first origins change until the target took over.
    Copying,
    /// The target took over, until Stop Reading the Old Bucket.
    Finished,
}

/// edge-move.json: `{sourceId, targetId, phase, startedAt}` (Unix
/// seconds, like every time in docs/aktar-edge.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveState {
    pub source_id: String,
    pub target_id: String,
    pub phase: MovePhase,
    pub started_at: i64,
}

/// Leniently: unknown keys are dropped, anything unusable is no move.
pub fn decode_state(bytes: &[u8]) -> Option<MoveState> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let text = |name: &str| value.get(name).and_then(serde_json::Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
    let phase = serde_json::from_value(value.get("phase")?.clone()).ok()?;
    Some(MoveState {
        source_id: text("sourceId")?,
        target_id: text("targetId")?,
        phase,
        started_at: value.get("startedAt").and_then(serde_json::Value::as_f64).filter(|at| at.is_finite()).map_or(0, |at| at as i64),
    })
}

/// edge-move.json in the app's data folder on this PC.
pub struct StateFile {
    path: PathBuf,
}

impl StateFile {
    pub fn new(directory: &Path) -> Self {
        Self { path: directory.join("edge-move.json") }
    }

    pub fn load(&self) -> Option<MoveState> {
        decode_state(&std::fs::read(&self.path).ok()?)
    }

    pub fn save(&self, state: &MoveState) {
        crate::util::write_json_atomically(&self.path, state);
    }

    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The saved move against the destinations now: dropped when either one
/// is gone, or when its Edge went away (Forget Edge, Remove Edge) since the
/// Worker can't be told any more.
pub fn live_state(state: Option<MoveState>, destinations: &[DestinationConfig]) -> Option<MoveState> {
    let state = state?;
    let source = destinations.iter().find(|destination| destination.id == state.source_id)?;
    let target = destinations.iter().find(|destination| destination.id == state.target_id)?;
    let holder = match state.phase {
        MovePhase::Copying => source,
        MovePhase::Finished => target,
    };
    holder.edge.is_some().then_some(state)
}

/// The R2 bucket Update Edge binds: the destination's own on R2. A move's
/// target that came from R2 keeps the source's bucket bound while the old
/// bucket is still read (until Stop Reading the Old Bucket clears the
/// move); anything else has no binding.
pub fn r2_binding_bucket(destination: &DestinationConfig, state: Option<&MoveState>, destinations: &[DestinationConfig]) -> Option<String> {
    if let Some(state) = state.filter(|state| state.target_id == destination.id) {
        let source = destinations.iter().find(|candidate| candidate.id == state.source_id);
        if let Some(source) = source.filter(|source| source.preset == ProviderPreset::CloudflareR2 && !source.bucket.trim().is_empty()) {
            return Some(source.bucket.clone());
        }
    }
    (destination.preset == ProviderPreset::CloudflareR2).then(|| destination.bucket.clone())
}

// MARK: - Finishing

/// Step 4 on the destinations: the target gets the old public base URL
/// (same host) and the `edge` object as it is (same Worker); with Edge's
/// 30 days or a year as its link, `temporaryLink` is 7 days as E3 keeps
/// it. The old destination is kept without Edge and without a public base
/// URL: the host serves the target now, so a new upload to the old one gets
/// its own kind of link, like any destination without a public URL.
pub fn finished_move(source: &DestinationConfig, target: &DestinationConfig) -> Result<(DestinationConfig, DestinationConfig), String> {
    let edge = source.edge.clone().ok_or_else(|| t!("This destination has no Aktar Edge."))?;
    let mut new_target = target.clone();
    new_target.public_base_url = source.public_base_url.clone();
    if edge.link_days.is_some() {
        new_target.temporary_link = Some(PRESIGNED_MAX_SECONDS);
    }
    new_target.edge = Some(edge);
    let mut new_source = source.clone();
    new_source.edge = None;
    new_source.public_base_url = String::new();
    Ok((new_source, new_target))
}

/// What finishing changes on this PC.
pub(crate) trait FinishDeps {
    fn save_destination(&self, destination: DestinationConfig);
    /// The edge key from the source's id to the target's in the secure
    /// store.
    fn move_edge_key(&self, from: &str, to: &str) -> Result<(), String>;
    /// Library records of the source now belong to the target.
    fn repoint_records(&self, from: &str, target: &DestinationConfig);
    fn save_state(&self, state: &MoveState);
    /// The destination new uploads go to.
    fn default_id(&self) -> Option<String>;
    fn set_default(&self, id: &str);
}

/// Step 4 in the spec's order: the target saved with the source's public
/// base URL and `edge`, the edge key moved, the source saved without
/// `edge`, the records re-pointed, the state `finished`. When the source
/// was the default destination the target becomes it, so new uploads go
/// where the links are now.
pub(crate) fn finish(source: &DestinationConfig, target: &DestinationConfig, state: &MoveState, deps: &impl FinishDeps) -> Result<MoveState, String> {
    let (new_source, new_target) = finished_move(source, target)?;
    deps.save_destination(new_target.clone());
    deps.move_edge_key(&source.id, &target.id)?;
    deps.save_destination(new_source);
    deps.repoint_records(&source.id, &new_target);
    let finished = MoveState { phase: MovePhase::Finished, ..state.clone() };
    deps.save_state(&finished);
    if deps.default_id().as_deref() == Some(source.id.as_str()) {
        deps.set_default(&target.id);
    }
    Ok(finished)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::tests::sample;
    use crate::edge::EdgeSettings;

    fn s3(id: &str, endpoint: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": format!("Dest {id}"), "preset": "backblazeB2", "endpoint": endpoint, "region": "eu-central-003",
            "bucket": "files", "publicBaseURL": "https://f003.backblazeb2.com/file/files", "objectPathTemplate": "{filename}", "forcePathStyle": false, "isDefault": false
        }))
        .unwrap()
    }

    fn r2_source() -> DestinationConfig {
        let mut source = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://files.example.com", true);
        source.id = "SRC".into();
        source.edge = Some(sample());
        source
    }

    fn credentials() -> StorageCredentials {
        serde_json::from_value(serde_json::json!({ "accessKeyId": "AKID", "secretAccessKey": "SECRET" })).unwrap()
    }

    #[test]
    fn origin_ids_and_endpoints() {
        assert_eq!(origin_id("9F1C2B3A-0000-4D5E-8F90-ABCDEF012345"), "s3-9f1c2b3a-0000-4d5e-8f90-abcdef012345");
        assert_eq!(origin_id("My Dest__2"), "s3-my-dest-2");
        // Cut to 40 without a trailing hyphen.
        assert_eq!(origin_id(&"a".repeat(36).chars().chain("-bbbb".chars()).collect::<String>()), format!("s3-{}", "a".repeat(36)));
        assert!(origin_id(&"x".repeat(80)).len() == 40);
        assert_eq!(origin_endpoint("https://s3.eu-central-003.backblazeb2.com/").as_deref(), Some("https://s3.eu-central-003.backblazeb2.com"));
        assert_eq!(origin_endpoint("s3.wasabisys.com").as_deref(), Some("https://s3.wasabisys.com"));
        assert_eq!(origin_endpoint("https://minio.example.com:9000").as_deref(), Some("https://minio.example.com:9000"));
        assert_eq!(origin_endpoint("http://minio.example.com"), None);
        assert_eq!(origin_endpoint("https://example.com/s3"), None);
        assert_eq!(origin_endpoint(""), None);
    }

    #[test]
    fn targets_are_other_s3_destinations_the_worker_can_read() {
        let source = r2_source();
        assert_eq!(target_problem(&source, &source.id), Some(TargetProblem::NotS3));
        assert_eq!(target_problem(&s3("B2", "https://s3.eu-central-003.backblazeb2.com"), &source.id), None);
        assert_eq!(target_problem(&s3("MINIO", "http://minio.local:9000"), &source.id), Some(TargetProblem::Endpoint));
        assert_eq!(target_problem(&s3("PATH", "https://example.com/s3"), &source.id), Some(TargetProblem::Endpoint));
        let mut edged = s3("EDGED", "https://s3.example.com");
        edged.edge = Some(sample());
        assert_eq!(target_problem(&edged, &source.id), Some(TargetProblem::HasEdge));
        let mut no_bucket = s3("NOBUCKET", "https://s3.example.com");
        no_bucket.bucket = " ".into();
        assert_eq!(target_problem(&no_bucket, &source.id), Some(TargetProblem::NotS3));
        let webdav: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "DAV", "name": "DAV", "preset": "webdav", "endpoint": "https://dav.example.com", "region": "", "bucket": "",
            "publicBaseURL": "https://dav.example.com", "objectPathTemplate": "{filename}", "forcePathStyle": false, "isDefault": false
        }))
        .unwrap();
        assert_eq!(target_problem(&webdav, &source.id), Some(TargetProblem::NotS3));
        assert_eq!(TargetProblem::HasEdge.message(), t!("This destination has its own Aktar Edge."));
        // Route mode only.
        assert!(can_move(&source));
        let mut workers_dev = source.clone();
        workers_dev.edge = Some(EdgeSettings { mode: EdgeMode::WorkersDev, ..sample() });
        assert!(!can_move(&workers_dev));
        assert!(!can_move(&s3("B2", "https://s3.example.com")));
    }

    #[test]
    fn origins_put_the_target_first() {
        let target = origin_for(&s3("B2", "https://s3.eu-central-003.backblazeb2.com"), &credentials()).unwrap();
        assert_eq!(
            serde_json::to_value(&target).unwrap(),
            serde_json::json!({ "id": "s3-b2", "kind": "s3", "endpoint": "https://s3.eu-central-003.backblazeb2.com", "bucket": "files", "region": "eu-central-003", "pathStyle": false, "accessKeyId": "AKID", "secretAccessKey": "SECRET" })
        );
        // Nothing listed and the R2 binding: [target, r2].
        let ids = |origins: &[OriginInput]| origins.iter().map(|origin| origin.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&move_origins(target.clone(), &[], true)), ["s3-b2", "r2"]);
        assert_eq!(ids(&move_origins(target.clone(), &[], false)), ["s3-b2"]);
        // What's listed, without secrets, the target not twice, at most four.
        let answer: Origins = serde_json::from_str(
            r#"{"origins":[{"id":"s3-b2","kind":"s3","endpoint":"https://old","bucket":"files","region":"auto","pathStyle":false,"accessKeyId":"AKID","hasSecret":true},
                {"id":"s3-old","kind":"s3","endpoint":"https://s3.old.example","bucket":"b","region":"auto","pathStyle":true,"accessKeyId":"OLD","hasSecret":true},
                {"id":"r2","kind":"r2"},{"id":"x","kind":"gcs"},{"id":"a","kind":"r2"},{"id":"b","kind":"r2"}],"r2":true}"#,
        )
        .unwrap();
        // The unknown kind is left out.
        assert_eq!(answer.origins.len(), 5);
        let origins = move_origins(target.clone(), &answer.origins, answer.r2);
        assert_eq!(ids(&origins), ["s3-b2", "s3-old", "r2", "a"]);
        assert_eq!(origins[0].secret_access_key.as_deref(), Some("SECRET"));
        let old = serde_json::to_value(&origins[1]).unwrap();
        assert_eq!(old, serde_json::json!({ "id": "s3-old", "kind": "s3", "endpoint": "https://s3.old.example", "bucket": "b", "region": "auto", "pathStyle": true, "accessKeyId": "OLD" }));
        assert_eq!(serde_json::to_value(&origins[2]).unwrap(), serde_json::json!({ "id": "r2", "kind": "r2" }));
        // A destination the Worker can't read gives no origin.
        assert!(origin_for(&s3("H", "http://x.example"), &credentials()).is_err());
    }

    #[test]
    fn non_r2_destinations_need_a_domain_of_their_own() {
        assert_eq!(setup_option(&r2_source()), Some(SetupOption::R2));
        let mut b2 = s3("B2", "https://s3.eu-central-003.backblazeb2.com");
        // The provider's own host.
        assert_eq!(setup_option(&b2), Some(SetupOption::Unavailable(no_zone_message())));
        b2.public_base_url = "https://files.example.com".into();
        assert_eq!(setup_option(&b2), Some(SetupOption::S3));
        b2.public_base_url = "https://files.example.com/folder".into();
        assert_eq!(setup_option(&b2), Some(SetupOption::Unavailable(no_zone_message())));
        b2.public_base_url = "https://pub-1.r2.dev".into();
        assert_eq!(setup_option(&b2), Some(SetupOption::Unavailable(no_zone_message())));
        let mut minio = s3("M", "https://minio.example.com");
        minio.public_base_url = "https://files.minio.example.com".into();
        assert_eq!(setup_option(&minio), Some(SetupOption::Unavailable(no_zone_message())));
        minio.endpoint = "http://minio.example.com".into();
        assert!(matches!(setup_option(&minio), Some(SetupOption::Unavailable(reason)) if reason == endpoint_message()));
        assert!(!has_own_public_domain("", "https://s3.example.com"));
        assert!(!has_own_public_domain("https://bucket.s3.amazonaws.com", "https://s3.amazonaws.com"));
        assert!(has_own_public_domain("files.example.org", "https://s3.wasabisys.com"));
        assert_eq!(serde_json::to_value(SetupOption::Unavailable("why".into())).unwrap(), serde_json::json!({ "kind": "unavailable", "reason": "why" }));
        assert_eq!(serde_json::to_value(SetupOption::S3).unwrap(), serde_json::json!({ "kind": "s3" }));
    }

    #[test]
    fn one_destination_per_worker() {
        // After a move: the target has the old bucket's Worker.
        let source = r2_source();
        let mut target = s3("B2", "https://s3.eu-central-003.backblazeb2.com");
        target.edge = Some(EdgeSettings { worker: crate::edge::worker_name(&source.bucket), ..sample() });
        let all = vec![source.clone(), target.clone()];
        let reason = t!("This bucket’s Worker already serves {0}. Remove Edge there first.", "Dest B2");
        assert_eq!(worker_conflict(&source, &all), Some(reason.clone()));
        assert_eq!(setup_option_among(&source, &all), Some(SetupOption::Blocked(reason.clone())));
        assert_eq!(serde_json::to_value(SetupOption::Blocked(reason.clone())).unwrap(), serde_json::json!({ "kind": "blocked", "reason": reason }));
        // Setting up again where it is stays allowed.
        let mut reinstall = source.clone();
        reinstall.edge = Some(EdgeSettings { worker: crate::edge::worker_name(&source.bucket), ..sample() });
        let all = vec![reinstall.clone()];
        assert_eq!(setup_option_among(&reinstall, &all), Some(SetupOption::R2));
        // Another Worker name, or no Edge elsewhere: nothing in the way.
        target.edge = Some(EdgeSettings { worker: "aktar-edge-other".into(), ..sample() });
        assert_eq!(setup_option_among(&source, &[source.clone(), target.clone()]), Some(SetupOption::R2));
        target.edge = None;
        assert_eq!(worker_conflict(&source, &[source.clone(), target]), None);
    }

    #[test]
    fn pages_and_keys_that_go_along() {
        let keys: HashSet<String> = ["a.png", "a.png.html", "b.png.html.closed", "b.png", "notes.html", "c.png.gallery.html"].into_iter().map(String::from).collect();
        assert!(is_aktar_page_key("a.png.html", &keys));
        assert!(is_aktar_page_key("b.png.html.closed", &keys));
        assert!(is_aktar_page_key("c.png.gallery.html", &keys));
        assert!(is_aktar_page_key("x.gallery.html.closed", &keys));
        // An HTML file someone uploaded has no file next to it.
        assert!(!is_aktar_page_key("notes.html", &keys));
        assert!(!is_aktar_page_key("a.png", &keys));
        assert!(!is_aktar_page_key(".html", &keys));
        assert!(copies_in_move("2026/12/a.png"));
        assert!(!copies_in_move(".aktar/sync/sync.json"));
        assert!(!copies_in_move("folder/"));
    }

    /// A source bucket listed two keys a page, and a target in memory.
    struct FakeStore {
        source: Vec<MoveObject>,
        target: Mutex<std::collections::HashMap<String, (u64, bool)>>,
        failing: HashSet<String>,
        copies: AtomicUsize,
        cancel_after: Option<(usize, std::sync::Arc<AtomicBool>)>,
        list_fails: bool,
    }

    impl FakeStore {
        fn new(source: &[(&str, u64)], target: &[(&str, u64)]) -> Self {
            Self {
                source: source.iter().map(|(key, size)| MoveObject { key: key.to_string(), size: *size }).collect(),
                target: Mutex::new(target.iter().map(|(key, size)| (key.to_string(), (*size, false))).collect()),
                failing: HashSet::new(),
                copies: AtomicUsize::new(0),
                cancel_after: None,
                list_fails: false,
            }
        }
    }

    impl MoveStore for FakeStore {
        async fn list(&self, token: Option<String>) -> Result<(Vec<MoveObject>, Option<String>), String> {
            if self.list_fails {
                return Err("Could not connect.".into());
            }
            let start: usize = token.map_or(0, |token| token.parse().unwrap());
            let end = (start + 2).min(self.source.len());
            Ok((self.source[start..end].to_vec(), (end < self.source.len()).then(|| end.to_string())))
        }

        async fn target_size(&self, key: &str) -> Result<Option<u64>, String> {
            Ok(self.target.lock().unwrap().get(key).map(|(size, _)| *size))
        }

        async fn copy(&self, object: &MoveObject, is_page: bool) -> Result<(), String> {
            let done = self.copies.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some((after, cancel)) = &self.cancel_after {
                if done >= *after {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            if self.failing.contains(&object.key) {
                return Err(format!("{} failed", object.key));
            }
            self.target.lock().unwrap().insert(object.key.clone(), (object.size, is_page));
            Ok(())
        }
    }

    #[tokio::test]
    async fn copies_what_the_target_lacks_skipping_sync_files_and_folders() {
        let mut store = FakeStore::new(
            &[("a.png", 10), ("a.png.html", 3), ("same.png", 5), ("changed.png", 7), (".aktar/sync/sync.json", 1), ("empty/", 0), ("bad.png", 4)],
            &[("same.png", 5), ("changed.png", 6)],
        );
        store.failing.insert("bad.png".into());
        let seen = Mutex::new(Vec::new());
        let cancel = AtomicBool::new(false);
        let result = copy_objects(&store, &|progress| seen.lock().unwrap().push(progress), &cancel).await.unwrap();
        assert_eq!(result.progress, CopyProgress { total: 5, copied: 4, failed: 1, listing: false });
        assert!(!result.cancelled);
        assert_eq!(result.failures, [CopyFailure { key: "bad.png".into(), message: "bad.png failed".into() }]);
        // Same size skipped, a different size copied again, the page as a page.
        assert_eq!(store.copies.load(Ordering::SeqCst), 4);
        {
            let target = store.target.lock().unwrap();
            assert_eq!(target["a.png.html"], (3, true));
            assert_eq!(target["a.png"], (10, false));
            assert_eq!(target["changed.png"], (7, false));
            assert_eq!(target["same.png"], (5, false));
            assert!(!target.contains_key(".aktar/sync/sync.json"));
        }
        // Listing reported as it went, then the copies.
        {
            let seen = seen.lock().unwrap();
            assert!(seen.first().unwrap().listing);
            assert_eq!(seen.iter().filter(|progress| !progress.listing).count(), 6);
        }
        // Try Again skips what's there: only the failed one is copied.
        store.failing.clear();
        store.copies.store(0, Ordering::SeqCst);
        let again = copy_objects(&store, &|_| {}, &cancel).await.unwrap();
        assert_eq!((again.progress.copied, again.progress.failed, store.copies.load(Ordering::SeqCst)), (5, 0, 1));
    }

    #[tokio::test]
    async fn cancel_stops_copying_and_a_failed_listing_stops_the_move() {
        let names: Vec<(String, u64)> = (0..40).map(|index| (format!("f{index}.png"), 1)).collect();
        let pairs: Vec<(&str, u64)> = names.iter().map(|(key, size)| (key.as_str(), *size)).collect();
        let mut store = FakeStore::new(&pairs, &[]);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        store.cancel_after = Some((3, cancel.clone()));
        let result = copy_objects(&store, &|_| {}, &cancel).await.unwrap();
        assert!(result.cancelled);
        assert!(result.progress.copied < 40);
        // Cancelled before the first page: nothing listed.
        let result = copy_objects(&store, &|_| {}, &cancel).await.unwrap();
        assert!(result.cancelled && result.progress.listing);
        let mut failing = FakeStore::new(&[("a", 1)], &[]);
        failing.list_fails = true;
        assert!(copy_objects(&failing, &|_| {}, &AtomicBool::new(false)).await.is_err());
    }

    #[derive(Default)]
    struct FakeFinish {
        steps: Mutex<Vec<String>>,
        saved: Mutex<Vec<DestinationConfig>>,
        key_fails: bool,
        default: Mutex<Option<String>>,
    }

    impl FinishDeps for FakeFinish {
        fn save_destination(&self, destination: DestinationConfig) {
            self.steps.lock().unwrap().push(format!("save {} edge={}", destination.id, destination.edge.is_some()));
            self.saved.lock().unwrap().push(destination);
        }
        fn move_edge_key(&self, from: &str, to: &str) -> Result<(), String> {
            self.steps.lock().unwrap().push(format!("key {from}->{to}"));
            if self.key_fails {
                Err("locked".into())
            } else {
                Ok(())
            }
        }
        fn repoint_records(&self, from: &str, target: &DestinationConfig) {
            self.steps.lock().unwrap().push(format!("records {from}->{}", target.id));
        }
        fn save_state(&self, state: &MoveState) {
            self.steps.lock().unwrap().push(format!("state {:?}", state.phase));
        }
        fn default_id(&self) -> Option<String> {
            self.default.lock().unwrap().clone()
        }
        fn set_default(&self, id: &str) {
            self.steps.lock().unwrap().push(format!("default {id}"));
            *self.default.lock().unwrap() = Some(id.to_string());
        }
    }

    #[test]
    fn finishing_hands_the_target_the_links_edge_and_key_in_order() {
        let mut source = r2_source();
        source.edge = Some(EdgeSettings { link_days: Some(365), ..sample() });
        let target = s3("B2", "https://s3.eu-central-003.backblazeb2.com");
        let state = MoveState { source_id: source.id.clone(), target_id: target.id.clone(), phase: MovePhase::Copying, started_at: 1_700_000_000 };
        let deps = FakeFinish::default();
        let finished = finish(&source, &target, &state, &deps).unwrap();
        assert_eq!(finished.phase, MovePhase::Finished);
        assert_eq!(*deps.steps.lock().unwrap(), ["save B2 edge=true", "key SRC->B2", "save SRC edge=false", "records SRC->B2", "state Finished"]);
        let saved = deps.saved.lock().unwrap();
        assert_eq!(saved[0].public_base_url, "https://files.example.com");
        assert_eq!(saved[0].edge, source.edge);
        assert_eq!(saved[0].temporary_link, Some(PRESIGNED_MAX_SECONDS));
        assert_eq!((saved[0].bucket.as_str(), saved[0].endpoint.as_str()), ("files", "https://s3.eu-central-003.backblazeb2.com"));
        // The source keeps neither Edge nor the host.
        assert_eq!(saved[1].edge, None);
        assert_eq!(saved[1].public_base_url, "");
        assert_eq!((saved[1].bucket.as_str(), saved[1].id.as_str()), (source.bucket.as_str(), "SRC"));
        drop(saved);
        // Without linkDays the target's own link stays.
        source.edge = Some(sample());
        let (_, plain) = finished_move(&source, &target).unwrap();
        assert_eq!(plain.temporary_link, target.temporary_link);
        // The key can't move: nothing after it happens.
        let deps = FakeFinish { key_fails: true, ..FakeFinish::default() };
        assert!(finish(&source, &target, &state, &deps).is_err());
        assert_eq!(*deps.steps.lock().unwrap(), ["save B2 edge=true", "key SRC->B2"]);
        // A source without Edge can't finish.
        assert!(finished_move(&target, &source).is_err());
    }

    #[test]
    fn finishing_makes_the_target_the_default_when_the_source_was() {
        let mut source = r2_source();
        source.edge = Some(sample());
        let target = s3("B2", "https://s3.eu-central-003.backblazeb2.com");
        let state = MoveState { source_id: source.id.clone(), target_id: target.id.clone(), phase: MovePhase::Copying, started_at: 1_700_000_000 };
        let deps = FakeFinish { default: Mutex::new(Some("SRC".into())), ..FakeFinish::default() };
        finish(&source, &target, &state, &deps).unwrap();
        assert_eq!(deps.default.lock().unwrap().as_deref(), Some("B2"));
        assert_eq!(deps.steps.lock().unwrap().last().map(String::as_str), Some("default B2"));
        // Another default stays.
        let deps = FakeFinish { default: Mutex::new(Some("OTHER".into())), ..FakeFinish::default() };
        finish(&source, &target, &state, &deps).unwrap();
        assert_eq!(deps.default.lock().unwrap().as_deref(), Some("OTHER"));
        assert!(!deps.steps.lock().unwrap().iter().any(|step| step.starts_with("default")));
    }

    #[test]
    fn state_reads_leniently_and_follows_the_destinations() {
        let state = decode_state(br#"{"sourceId":"SRC","targetId":"B2","phase":"copying","startedAt":1700000000,"newer":true}"#).unwrap();
        assert_eq!(state, MoveState { source_id: "SRC".into(), target_id: "B2".into(), phase: MovePhase::Copying, started_at: 1_700_000_000 });
        assert_eq!(decode_state(br#"{"sourceId":"SRC","targetId":"B2","phase":"finished"}"#).unwrap().started_at, 0);
        assert_eq!(decode_state(br#"{"sourceId":"SRC","targetId":"B2","phase":"paused"}"#), None);
        assert_eq!(decode_state(br#"{"sourceId":"","targetId":"B2","phase":"copying"}"#), None);
        assert_eq!(decode_state(b"[]"), None);
        assert_eq!(decode_state(b"not json"), None);
        let written = serde_json::to_value(&state).unwrap();
        assert_eq!(written, serde_json::json!({ "sourceId": "SRC", "targetId": "B2", "phase": "copying", "startedAt": 1_700_000_000i64 }));

        let directory = std::env::temp_dir().join(format!("aktar-edge-move-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        let file = StateFile::new(&directory);
        assert_eq!(file.load(), None);
        file.save(&state);
        assert_eq!(file.load(), Some(state.clone()));
        file.clear();
        assert_eq!(file.load(), None);
        let _ = std::fs::remove_dir_all(&directory);

        let source = r2_source();
        let target = s3("B2", "https://s3.example.com");
        let destinations = vec![source.clone(), target.clone()];
        assert_eq!(live_state(Some(state.clone()), &destinations), Some(state.clone()));
        assert_eq!(live_state(Some(state.clone()), &destinations[..1]), None);
        // Finished: the target must have Edge now.
        let finished = MoveState { phase: MovePhase::Finished, ..state.clone() };
        assert_eq!(live_state(Some(finished.clone()), &destinations), None);
        let (moved_source, moved_target) = finished_move(&source, &target).unwrap();
        let after = vec![moved_source, moved_target.clone()];
        assert_eq!(live_state(Some(finished.clone()), &after), Some(finished.clone()));
        // Update Edge on the target keeps the old R2 bucket bound until the
        // old bucket isn't read any more.
        assert_eq!(r2_binding_bucket(&moved_target, Some(&finished), &after).as_deref(), Some("aktar"));
        assert_eq!(r2_binding_bucket(&moved_target, None, &after), None);
        assert_eq!(r2_binding_bucket(&source, None, &destinations).as_deref(), Some("aktar"));
    }

    #[tokio::test]
    async fn origins_go_to_the_worker() {
        use crate::storage::test_server::{requests, serve, Reply};
        let (base, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/_aktar/v1/admin/origins") => Reply::json(200, r#"{"origins":[],"r2":true}"#),
            ("PUT", "/_aktar/v1/admin/origins") => Reply::json(200, r#"{"origins":[{"id":"s3-b2","kind":"s3","endpoint":"https://s3.example.com","bucket":"files","region":"auto","pathStyle":false,"accessKeyId":"AKID","hasSecret":true},{"id":"r2","kind":"r2"}],"r2":true}"#),
            _ => Reply::json(404, "{}"),
        })
        .await;
        let admin = crate::edge::admin::Admin::new(&base, "edge_secret-key-for-tests").unwrap();
        let current = admin.origins().await.unwrap();
        assert!(current.r2 && current.origins.is_empty());
        let target = origin_for(&s3("B2", "https://s3.example.com"), &credentials()).unwrap();
        let answer = admin.put_origins(&move_origins(target, &current.origins, current.r2)).await.unwrap();
        assert!(answer.origins[0].has_secret);
        let put = requests(&log).into_iter().find(|request| request.method == "PUT").unwrap();
        assert_eq!(put.json()["origins"][1], serde_json::json!({ "id": "r2", "kind": "r2" }));
        assert_eq!(put.json()["origins"][0]["secretAccessKey"], "SECRET");
    }
}
