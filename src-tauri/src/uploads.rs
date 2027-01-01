//! Coordinates the upload pipeline: expand folders -> zip a folder / process
//! a photo or clean its metadata -> hash it -> reuse an earlier upload of
//! the same bytes, or generate the object key and upload (in one request,
//! or in parts) -> resolve the link -> store history -> format output ->
//! copy to clipboard -> notify. `may_start` says how many jobs run at once.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Serialize;
use tauri::async_runtime::JoinHandle;
use tauri_plugin_notification::NotificationExt;
use tokio::sync::watch;

use crate::copied_link::CopiedLink;
use crate::core::{events, SharedCore, UploadSucceeded};
use crate::credentials;
use crate::destinations::{DestinationConfig, FolderUploadMode, ImageFormat, ImageProcessing};
use crate::folder_upload;
use crate::history::{GalleryId, NewRecord, Replacement, UploadRecord};
use crate::library::gallery_keeper::{self, LostFile, Making};
use crate::multipart::{self, Candidate, Session, SourceFile};
use crate::outbox::EarlyLink;
use crate::output::{self, ContentHashes};
use crate::quick_share::{self, Origin, PasteTarget, Stopped};
use crate::remote_download::{self, Downloaded, RemoteSource};
use crate::share_page::crypto::FileKey;
use crate::short_keys::{self, ShortKeyTarget};
use crate::storage::{Backend, BucketObject, Progress, S3Provider, StorageError, UploadResult, SINGLE_UPLOAD_LIMIT};
use crate::{image_metadata, image_processing};
use crate::t;
use crate::thumbnails::ThumbnailMode;
use crate::windows::AppWindow;

/// Uploads at once.
const MAX_CONCURRENT: usize = 3;
/// Uploads at once while every one is a small file going to S3, where most
/// of the time is spent waiting for answers.
const MAX_SMALL_CONCURRENT: usize = 6;
/// Files up to this size are hashed before they go: it takes no time worth
/// saving. Bigger ones only when something depends on it (`HashAhead`).
const HASH_FIRST_LIMIT: u64 = 8 * 1024 * 1024;
/// How many times an upload to a name picked as free looks for another
/// one when the provider says it was taken in the meantime.
const MAX_NAME_RETRIES: usize = 5;
/// An upload that has sent nothing, and heard nothing back, for this long
/// has stalled (Wi-Fi dropped mid-request, a proxy swallowed it) and is
/// failed so it can be retried, instead of spinning forever.
const STALL_TIMEOUT_MS: i64 = 120_000;

#[derive(Debug, Clone)]
pub struct UploadInput {
    pub path: PathBuf,
    pub original_filename: String,
    /// Uploads to exactly this key instead of one generated from the
    /// destination's object path template (bucket browser, local API).
    pub object_key: Option<String>,
    /// A copy Aktar made (a clipboard image), deleted once its job is done
    /// with it: uploaded, cancelled, or dismissed.
    pub temporary: bool,
    pub expiry: Expiry,
    /// A file from a folder uploaded with its structure: its key, under the
    /// folder's own prefix. Unlike `object_key`, "Delete after" still
    /// applies.
    pub folder_key: Option<String>,
    /// The folder upload this file belongs to, so the links are copied
    /// together once the last one is done.
    pub group: Option<UploadGroup>,
    /// A file from a watched folder, which copies and notifies as the
    /// folder says instead.
    pub watched: Option<WatchedSource>,
    /// `object_key` is a free name picked for it (the bucket browser, the
    /// local API's prefix=): where the provider can, it's only written
    /// while nothing is there, and a name taken in the meantime makes way
    /// for the next free one.
    pub keep_existing: bool,
    /// "Replace File": `object_key` is an existing file's, written over so
    /// its link keeps working.
    pub replacing: Option<Replacing>,
    /// Overrides the destination's Short Links for this upload (the local
    /// API's `short=1` / `short=0`): true makes one whatever the length,
    /// false makes none. None follows the destination.
    pub short_link: Option<bool>,
    /// Which link is copied for this upload instead of the destination's
    /// (Shift held); none follows the destination.
    pub copied_link: Option<crate::copied_link::CopiedLink>,
    /// A copied link: its file is downloaded into `path`'s folder when the
    /// upload starts, and then it's like any file.
    pub remote: Option<RemoteSource>,
    /// A folder Aktar made for this file (a copied text or link), deleted
    /// with it.
    pub temporary_folder: Option<PathBuf>,
    /// Someone waits for the result (the local API): no early link, and a
    /// failure is reported rather than waited out.
    pub waited: bool,
    /// A file someone sent through a file request, collected into this
    /// destination: no link is copied, no paste, no notification, no share
    /// page, and history says where it came from.
    pub request: Option<RequestSource>,
    /// Written in New Note (`note`): gets a share page whatever the
    /// destination's Share Page says, when it can hold one.
    pub note: bool,
    /// The password typed for an upload to an "Ask for a Password"
    /// destination; none uses a key in the link.
    pub password: Option<Password>,
    /// The capture in the captures folder it was made from (Aktar's own
    /// capture or editor), kept on its history record for Edit Again.
    pub capture_id: Option<String>,
    /// A screen recording's multipart upload (`multipart::Session` ID),
    /// whose parts were sent while it was recorded (the Mac repo's
    /// docs/screen-recording.md, part 2): the job continues it, whatever
    /// the file's size, and changes nothing in the file first.
    pub live_session: Option<String>,
    /// A GIF is made from this video and goes up instead (Record as GIF,
    /// Convert to GIF; the Mac repo's docs/recording-tools.md part 1).
    pub make_gif: Option<crate::gif_maker::GifSettings>,
    /// Move to another destination (`library::copy_to`): the history entry
    /// this file came from, deleted once this upload is done.
    pub moving_from: Option<String>,
    /// A file imported from another service (the Mac repo's
    /// docs/aktar-edge.md, N4): like a request's file it only goes into
    /// the history (no link copied, nothing pasted or notified, no share
    /// page or Undo), with the service's date and name on the record.
    pub imported: Option<ImportedSource>,
}

/// An S3-compatible destination without a Public Base URL has no link to
/// give a new upload: the old one after Move and Keep Links handed its
/// host to the target (docs/aktar-edge.md, O4), or one saved before the
/// address was checked. The upload stops with why rather than copying a
/// link that doesn't open.
fn missing_public_address(destination: &DestinationConfig) -> Option<String> {
    (destination.kind() == crate::destinations::StorageKind::S3 && destination.public_base_url.trim().is_empty())
        .then(|| t!("This destination’s Public Base URL isn’t a valid web address. Fix it in Settings > Destinations."))
}

/// Reuse Links for Duplicate Files applies to this input: never to a file
/// imported from another service, which is always uploaded and gets its
/// own record, name, date and redirects (docs/aktar-edge.md, N4).
fn reuses_links(setting: bool, input: &UploadInput) -> bool {
    setting && input.imported.is_none()
}

/// The service an imported file came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedSource {
    /// The record's date, Unix milliseconds; None keeps the upload's.
    pub created_at: Option<i64>,
    /// `zipline`, `chibisafe` or `xbackbone`, the record's `source`.
    pub source: String,
    /// The service's name, the record's `source_name`.
    pub name: String,
}

/// A typed password, never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(pub String);

impl std::fmt::Debug for Password {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Password(..)")
    }
}

/// The file request a collected file came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSource {
    pub request_id: String,
    /// Its title, empty when it has none.
    pub title: String,
    /// The message its sender wrote on the request page.
    pub note: Option<String>,
}

/// A file written over an existing upload or bucket object, keeping its key
/// and link. It gets the destination's metadata removal and resize, but
/// never a format change, since the key's extension stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacing {
    /// The history entry being replaced; none for a file in the bucket view,
    /// whose newest entry at that key (if there is one) is updated.
    pub record_id: Option<String>,
}

/// Where a watched folder's file came from, and how its key is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedSource {
    pub folder_id: String,
    pub folder_name: String,
    pub relative_path: String,
    pub batch_id: String,
    pub key_place: output::KeyPlace,
    /// The file's SHA-256, when the watched folder already worked it out.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadGroup {
    pub id: String,
    pub name: String,
    pub index: usize,
    pub count: usize,
    /// Step capture's Finish (docs/capture-editor.md, "Step capture"): the
    /// guide's title and captions. Its group is a numbered gallery even
    /// with one file, or its links (or Markdown) without share pages.
    pub steps: Option<std::sync::Arc<crate::captures::steps::StepsGuide>>,
}

/// How long an upload is kept. Settled when it's queued, so a retry
/// later doesn't pick up a "Delete after" changed in the meantime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Expiry {
    /// The "Delete after" setting.
    #[default]
    FromSettings,
    Never,
    Days(u32),
}

impl UploadInput {
    pub fn from_path(path: PathBuf) -> Self {
        let original_filename = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        Self {
            path,
            original_filename,
            object_key: None,
            temporary: false,
            expiry: Expiry::FromSettings,
            folder_key: None,
            group: None,
            watched: None,
            keep_existing: false,
            replacing: None,
            short_link: None,
            copied_link: None,
            remote: None,
            temporary_folder: None,
            waited: false,
            request: None,
            note: false,
            password: None,
            capture_id: None,
            live_session: None,
            make_gif: None,
            moving_from: None,
            imported: None,
        }
    }

    /// Days until the upload is deleted, once `enqueue` has settled it.
    pub(crate) fn expire_after_days(&self) -> Option<u32> {
        match self.expiry {
            Expiry::Days(days) => Some(days),
            _ => None,
        }
    }

    pub(crate) fn remove_if_temporary(&self) {
        if self.temporary {
            let _ = std::fs::remove_file(&self.path);
        }
        if let Some(folder) = &self.temporary_folder {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum JobState {
    Waiting,
    /// `resuming` while it continues an upload left unfinished before.
    Uploading { progress: f64, resuming: bool },
    /// A video or sound being converted for its destination (the Mac
    /// repo's docs/screen-recording.md, part 3), or a GIF being made from
    /// a video (`gif`), 0...1.
    Converting { progress: f64, gif: bool },
    /// `reused` when an earlier upload of the same file was found, and its
    /// link copied instead. `short_link_error`: its short link couldn't be
    /// made, so the original link was copied.
    Succeeded { public_url: String, record_id: String, reused: bool, short_link_error: Option<String> },
    Failed { message: String },
    /// Failed for want of a connection: tried again when the network is
    /// back, and while it looks up after a growing wait.
    Offline { message: String },
    Cancelled,
}

impl JobState {
    fn is_finished_for_good(&self) -> bool {
        matches!(self, JobState::Succeeded { .. } | JobState::Cancelled)
    }
}

pub(crate) struct Job {
    pub(crate) id: String,
    pub(crate) input: UploadInput,
    pub(crate) destination: DestinationConfig,
    pub(crate) state: JobState,
    pub(crate) sender: watch::Sender<JobState>,
    pub(crate) task: Option<JoinHandle<()>>,
    /// The upload the user started that this file is part of (see
    /// `quick_share::UploadAction`); none for a watched folder's file.
    pub(crate) action_id: Option<String>,
    /// The link copied before the bytes went; from then on the key.
    pub(crate) early_link: Option<EarlyLink>,
    /// Kept in the outbox, so it goes on after a restart.
    pub(crate) in_outbox: bool,
    /// A copied link's file, once it's downloaded.
    pub(crate) downloaded: Option<Downloaded>,
    pub(crate) downloading: bool,
    /// When the first try started: an object at the key written after this
    /// is the job's own, from a try whose answer was lost.
    pub(crate) first_attempt_at: Option<i64>,
    /// Tries that failed for want of a connection, and when the next is.
    pub(crate) offline_retries: u32,
    pub(crate) next_retry_at: Option<i64>,
    /// The key and size being written, to take it back after a cancel.
    pub(crate) sending: Option<(String, u64)>,
    /// Retry dropped the copied link because the destination changed: the
    /// new link is copied with a word about it.
    pub(crate) link_changed: bool,
    /// The upload failed on its destination and its fallback is taking it
    /// (docs/mirror-destinations.md in the Mac repo).
    pub(crate) fallback: Option<FallbackState>,
    /// The sensitive info check (`crate::sensitive`) is done: `input` is
    /// what was decided (a blurred or masked copy, perhaps), and isn't
    /// looked at again on a retry or by the fallback.
    pub(crate) sensitive_checked: bool,
    /// One file, there already, that goes up in one request.
    small: bool,
}

/// An upload going to (or gone to) its destination's fallback.
#[derive(Clone)]
pub(crate) struct FallbackState {
    /// The destination it was meant for.
    pub(crate) primary: DestinationConfig,
    /// Why it failed there.
    pub(crate) error: String,
    /// The primary's link, copied before the bytes went.
    pub(crate) primary_early: Option<EarlyLink>,
}

impl Job {
    fn new(id: String, input: UploadInput, destination: DestinationConfig, state: JobState, sender: watch::Sender<JobState>) -> Self {
        Self {
            id,
            small: is_small(&input),
            input,
            destination,
            state,
            sender,
            task: None,
            action_id: None,
            early_link: None,
            in_outbox: false,
            downloaded: None,
            downloading: false,
            first_attempt_at: None,
            offline_retries: 0,
            next_retry_at: None,
            sending: None,
            link_changed: false,
            fallback: None,
            sensitive_checked: false,
        }
    }

    /// The name the file goes by: a downloaded link's own name, unless the
    /// upload was renamed (then with the download's extension when the new
    /// name has none).
    pub(crate) fn display_name(&self) -> String {
        let (Some(remote), Some(downloaded)) = (&self.input.remote, &self.downloaded) else { return self.input.original_filename.clone() };
        display_name(&self.input.original_filename, remote, downloaded)
    }
}

fn display_name(original_filename: &str, remote: &RemoteSource, downloaded: &Downloaded) -> String {
    if original_filename == remote.suggested_name {
        return downloaded.filename.clone();
    }
    let extension = crate::util::split_extension(&downloaded.filename).1;
    if crate::util::split_extension(original_filename).1.is_empty() && !extension.is_empty() {
        format!("{original_filename}.{extension}")
    } else {
        original_filename.to_string()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub id: String,
    pub filename: String,
    pub destination_id: String,
    pub destination_name: String,
    pub state: JobState,
    /// The watched folder it came from, by name.
    pub source: Option<String>,
    /// Its link is copied already, before the upload finished.
    pub link_copied: bool,
    /// A copied link's file is being downloaded.
    pub downloading: bool,
}

/// What the finished files of a folder (or of a drop spread over several
/// destinations, or of a drop to a destination with share pages) left to
/// copy, formatted as their destinations copy them, by position.
type GroupLinks = BTreeMap<usize, GroupEntry>;

/// A finished file of a group: its formatted link, and what its gallery
/// tile needs when its destination makes share pages.
struct GroupEntry {
    text: String,
    /// The file's own link, for a guide's Markdown.
    url: String,
    gallery: Option<GalleryFile>,
}

#[derive(Clone)]
struct GalleryFile {
    destination: DestinationConfig,
    record_id: String,
    object_key: String,
    public_url: String,
    filename: String,
    size: u64,
    mime_type: String,
    /// The bucket thumbnail's key, when one was made.
    thumb_key: Option<String>,
}

#[derive(Default)]
pub struct UploadManager {
    pub(crate) jobs: Mutex<Vec<Job>>,
    /// Folders uploaded with their structure, and drops spread over several
    /// destinations, that still have files going.
    open_groups: Mutex<HashMap<String, GroupLinks>>,
    /// The multipart upload (`multipart::Session` ID) each job is sending,
    /// or left unfinished, by job ID.
    job_sessions: Mutex<HashMap<String, String>>,
    key_claims: crate::key_claims::KeyClaims,
    /// Files waiting for their name ("Rename and upload").
    pending_names: Mutex<Vec<PendingName>>,
    /// Uploads to an "Ask for a Password" destination waiting for it.
    pending_passwords: Mutex<Vec<PendingPassword>>,
    /// The uploads the user started, by ID, for Undo and pasting.
    pub(crate) actions: Mutex<HashMap<String, quick_share::UploadAction>>,
    /// The ones Undo took back, or is taking back now: `actions` forgets them.
    pub(crate) undone: Mutex<HashSet<String>>,
    /// The action Undo would take back now; none once its time is up.
    pub(crate) undoable: Mutex<Option<String>>,
    pub(crate) undo_timer: Mutex<Option<JoinHandle<()>>>,
    /// Wakes up for the next upload waiting for the network.
    pub(crate) offline_timer: Mutex<Option<JoinHandle<()>>>,
}

/// A file to upload once it has a name.
struct PendingName {
    id: String,
    input: UploadInput,
    destination: Option<DestinationConfig>,
}

/// Files of one upload waiting for a password.
struct PendingPassword {
    id: String,
    inputs: Vec<UploadInput>,
    destination: DestinationConfig,
}

/// What the password dialog shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordRequest {
    pub id: String,
    pub destination_name: String,
    /// The first file's name, and how many there are.
    pub filename: String,
    pub count: usize,
}

/// What the name dialog shows for a file waiting for its name.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NameRequest {
    pub id: String,
    /// The name without its extension, to start from.
    pub name: String,
    /// The extension, which stays; empty when there's none.
    pub extension: String,
}

impl UploadManager {
    /// Jobs still worth showing: waiting, uploading, or failed (with Retry).
    /// Finished and cancelled jobs are dropped from the list right away.
    pub fn snapshot(&self) -> Vec<JobSnapshot> {
        self.jobs
            .lock()
            .unwrap()
            .iter()
            .map(|job| JobSnapshot {
                id: job.id.clone(),
                filename: job.display_name(),
                destination_id: job.destination.id.clone(),
                destination_name: job.destination.name.clone(),
                state: job.state.clone(),
                source: job.input.watched.as_ref().map(|source| source.folder_name.clone()),
                link_copied: job.early_link.is_some(),
                downloading: job.downloading,
            })
            .collect()
    }
}

pub struct Queued {
    pub job_id: String,
    pub receiver: watch::Receiver<JobState>,
}

/// Queues `inputs` for `destination`. Without one, each file goes where its
/// kind or extension says ("Use for", see `routing`), else to the default
/// destination. Each job keeps the destination it was started for, so a
/// retry or a change of default later doesn't redirect it.
pub fn enqueue(core: &SharedCore, inputs: Vec<UploadInput>, destination: Option<DestinationConfig>) -> Vec<Queued> {
    enqueue_with(core, inputs, destination, Origin::default())
}

/// `enqueue`, for an upload with somewhere to paste its link or a clipboard
/// kept from before (a capture). Everything but a watched folder's files is
/// one `quick_share::UploadAction`, which Undo takes back as a whole.
pub fn enqueue_with(core: &SharedCore, inputs: Vec<UploadInput>, destination: Option<DestinationConfig>, origin: Origin) -> Vec<Queued> {
    let action = inputs.iter().any(|input| input.watched.is_none() && input.request.is_none() && input.imported.is_none()).then(|| quick_share::new_action(core, origin));
    let queued = route_and_enqueue(core, inputs, destination, action.as_deref());
    if let Some(action) = &action {
        quick_share::drop_if_empty(core, action);
    }
    queued
}

fn route_and_enqueue(core: &SharedCore, inputs: Vec<UploadInput>, destination: Option<DestinationConfig>, action: Option<&str>) -> Vec<Queued> {
    if destination.is_some() || inputs.is_empty() {
        return enqueue_to(core, inputs, destination, action);
    }
    let destinations = core.destinations.all();
    let default = core.destinations.default_destination();
    let Some(default) = default.filter(|_| crate::routing::is_active(&destinations)) else {
        return enqueue_to(core, inputs, None, action);
    };
    let routed: Vec<(DestinationConfig, UploadInput)> = inputs
        .into_iter()
        .map(|input| {
            let name = routing_name(&input, &default);
            let target = crate::routing::route(&destinations, Some(&default.id), &name).unwrap_or(&default).clone();
            (target, input)
        })
        .collect();
    // Files of one drop that land in different destinations have their
    // links copied together, in drop order, once the last is done.
    let spread = routed.iter().map(|(target, _)| target.id.as_str()).collect::<HashSet<_>>().len() > 1;
    let singles: Vec<usize> = (0..routed.len()).filter(|&index| !routed[index].1.path.is_dir() && routed[index].1.group.is_none()).collect();
    let group = (spread && singles.len() > 1).then(|| {
        let id = crate::util::new_id();
        core.uploads.open_groups.lock().unwrap().insert(id.clone(), GroupLinks::new());
        id
    });
    let mut batches: Vec<(DestinationConfig, Vec<UploadInput>)> = Vec::new();
    for (index, (target, mut input)) in routed.into_iter().enumerate() {
        if let (Some(id), Some(position)) = (&group, singles.iter().position(|&single| single == index)) {
            input.group = Some(UploadGroup { id: id.clone(), name: String::new(), index: position, count: singles.len(), steps: None });
        }
        match batches.iter_mut().find(|(destination, _)| destination.id == target.id) {
            Some((_, batch)) => batch.push(input),
            None => batches.push((target, vec![input])),
        }
    }
    batches.into_iter().flat_map(|(destination, inputs)| enqueue_to(core, inputs, Some(destination), action)).collect()
}

/// Step capture's Finish: the steps' files as one group to `destination`
/// (where "Use for" sends a PNG), in order, with the guide on the group.
pub fn upload_steps(core: &SharedCore, mut inputs: Vec<UploadInput>, destination: DestinationConfig, guide: std::sync::Arc<crate::captures::steps::StepsGuide>) -> Vec<Queued> {
    let id = crate::util::new_id();
    core.uploads.open_groups.lock().unwrap().insert(id.clone(), GroupLinks::new());
    let count = inputs.len();
    for (index, input) in inputs.iter_mut().enumerate() {
        input.group = Some(UploadGroup { id: id.clone(), name: guide.title.clone(), index, count, steps: Some(guide.clone()) });
    }
    enqueue_with(core, inputs, Some(destination), Origin::default())
}

/// Where `enqueue` would send `inputs` without a destination: the names of
/// the destinations they route to, in order, or none without any.
pub fn routed_destination_names(core: &SharedCore, inputs: &[UploadInput]) -> Vec<String> {
    let Some(default) = core.destinations.default_destination() else { return Vec::new() };
    let destinations = core.destinations.all();
    if !crate::routing::is_active(&destinations) {
        return vec![default.name];
    }
    let mut names: Vec<String> = Vec::new();
    for input in inputs {
        let name = crate::routing::route(&destinations, Some(&default.id), &routing_name(input, &default)).unwrap_or(&default).name.clone();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Where `enqueue` would send `input` without a destination: where "Use
/// for" routes it, else the default destination.
pub fn routed_destination(core: &SharedCore, input: &UploadInput) -> Option<DestinationConfig> {
    let default = core.destinations.default_destination()?;
    let destinations = core.destinations.all();
    if !crate::routing::is_active(&destinations) {
        return Some(default);
    }
    Some(crate::routing::route(&destinations, Some(&default.id), &routing_name(input, &default)).unwrap_or(&default).clone())
}

/// The key an upload of `input` to `destination` would get from its path
/// template now (no {md5} or {sha256}), in its "Delete after" folder; with
/// what the key is made from (`multipart::key_basis`) and the days. A
/// screen recording's key is made when it starts (the Mac repo's
/// docs/screen-recording.md, part 2), as the job would make it.
pub(crate) fn planned_key(core: &SharedCore, destination: &DestinationConfig, input: &UploadInput) -> (String, String, Option<u32>) {
    let delete_after_days = destination.expiry_days.unwrap_or(core.settings.get().delete_after_days);
    let durations = crate::expiry::durations(core, &destination.id);
    let mut input = input.clone();
    input.expiry = settled_expiry(input.expiry, input.object_key.as_deref(), &durations, delete_after_days);
    let key = object_key_for(&input, destination, &input.original_filename, None, None);
    (key, key_basis_for(&input, destination, &input.original_filename), input.expire_after_days())
}

/// The name a file routes by: its own; a folder going up as a ZIP routes as
/// one, and a folder keeping its structure isn't split (no extension, so
/// the default destination).
fn routing_name(input: &UploadInput, default: &DestinationConfig) -> String {
    if !input.path.is_dir() {
        return input.original_filename.clone();
    }
    match default.folder_upload() {
        FolderUploadMode::Zip => format!("{}.zip", folder_upload::name(&input.path)),
        FolderUploadMode::KeepStructure => String::new(),
    }
}

/// `enqueue` without routing: everything to `destination`, or the default.
fn enqueue_to(core: &SharedCore, inputs: Vec<UploadInput>, destination: Option<DestinationConfig>, action: Option<&str>) -> Vec<Queued> {
    if inputs.is_empty() {
        return Vec::new();
    }
    // Nowhere to upload to yet (the shortcut or a drop before setup): say
    // so, and open Welcome, where the first destination gets added.
    let Some(destination) = destination.or_else(|| core.destinations.default_destination()) else {
        inputs.iter().for_each(UploadInput::remove_if_temporary);
        show_notification(core, &t!("Upload failed"), &t!("No destination to upload to. Add one in Settings."));
        crate::windows::open(&core.app, AppWindow::Onboarding);
        return Vec::new();
    };
    // "Ask for a Password": uploads made by hand wait for one first.
    let (inputs, waiting): (Vec<UploadInput>, Vec<UploadInput>) = inputs.into_iter().partition(|input| {
        destination.encryption != Some(crate::destinations::EncryptionMode::Password) || input.password.is_some() || !asks_for_password(input)
    });
    if !waiting.is_empty() {
        ask_for_password(core, waiting, destination.clone());
    }
    if inputs.is_empty() {
        return Vec::new();
    }
    let delete_after_days = destination.expiry_days.unwrap_or(core.settings.get().delete_after_days);
    let durations = crate::expiry::durations(core, &destination.id);
    let mut inputs = expanding_folders(core, inputs, &destination);
    // Several files dropped together on a destination with share pages
    // share one gallery and one link (docs/share-pages.md, part 2).
    // Encrypted ones are each on their own.
    let loose: Vec<usize> = (0..inputs.len()).filter(|&index| gets_own_page(&inputs[index]) && !inputs[index].path.is_dir()).collect();
    if destination.share_page() && destination.encryption.is_none() && loose.len() > 1 {
        let id = crate::util::new_id();
        core.uploads.open_groups.lock().unwrap().insert(id.clone(), GroupLinks::new());
        for (position, &index) in loose.iter().enumerate() {
            inputs[index].group = Some(UploadGroup { id: id.clone(), name: String::new(), index: position, count: loose.len(), steps: None });
        }
    }
    let mut queued = Vec::new();
    let mut action_jobs = Vec::new();
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        for (offset, mut input) in inputs.into_iter().enumerate() {
            input.expiry = settled_expiry(input.expiry, input.object_key.as_deref(), &durations, delete_after_days);
            // A page or file link is copied as it is, so no short link is
            // made for it, unless the upload asks for one (short=1).
            if input.short_link.is_none() && !copied_link_for(&input, &destination).shortens() {
                input.short_link = Some(false);
            }
            let (sender, receiver) = watch::channel(JobState::Waiting);
            let id = crate::util::new_id();
            queued.push(Queued { job_id: id.clone(), receiver });
            let mut job = Job::new(id, input, destination.clone(), JobState::Waiting, sender);
            if let Some(action) = action.filter(|_| job.input.watched.is_none()) {
                job.action_id = Some(action.to_string());
                action_jobs.push(job.id.clone());
            }
            // A watched folder's files line up behind everything else, in
            // order; the user's own uploads go to the front.
            if job.input.watched.is_some() {
                jobs.push(job);
            } else {
                jobs.insert(offset, job);
            }
        }
    }
    if let (Some(action), false) = (action, action_jobs.is_empty()) {
        quick_share::attach_jobs(core, action, action_jobs);
    }
    drain(core);
    queued
}

/// At launch: the uploads whose link was copied before Aktar quit go on, to
/// the keys their links point at. One whose destination was removed has
/// nowhere to go and is dropped; one that had failed waits for Retry or
/// Cancel.
pub fn restore_outbox(core: &SharedCore) {
    let entries = core.outbox.load(crate::util::now_millis());
    if entries.is_empty() {
        return;
    }
    let destinations = core.destinations.all();
    let mut restored = Vec::new();
    for (entry, path) in entries {
        let Some(destination) = destinations.iter().find(|destination| destination.id == entry.destination_id).cloned() else {
            core.outbox.remove(&entry.id);
            continue;
        };
        let input = UploadInput {
            original_filename: entry.original_filename.clone(),
            short_link: entry.short_link_override,
            capture_id: entry.capture_id.clone(),
            live_session: entry.live_session.clone(),
            make_gif: entry.make_gif,
            expiry: entry.expiry_days.map_or(Expiry::Never, Expiry::Days),
            ..UploadInput::from_path(path)
        };
        let state = match &entry.failure {
            Some(message) => JobState::Failed { message: message.clone() },
            None => JobState::Waiting,
        };
        let (sender, _) = watch::channel(state.clone());
        let mut job = Job::new(entry.id.clone(), input, destination, state, sender);
        let action_id = quick_share::new_action(core, Origin::default());
        job.action_id = Some(action_id.clone());
        job.early_link = Some(entry.early_link);
        job.first_attempt_at = Some(entry.first_attempt_at);
        job.in_outbox = true;
        restored.push((job, action_id));
    }
    let mut attached = Vec::new();
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        for (offset, (job, action_id)) in restored.into_iter().enumerate() {
            attached.push((action_id, job.id.clone()));
            jobs.insert(offset, job);
        }
    }
    for (action_id, job_id) in attached {
        quick_share::attach_jobs(core, &action_id, vec![job_id]);
    }
    drain(core);
}

/// Folders become one ZIP input (zipped when its turn comes, so a big
/// folder doesn't hold anything up) or one input per file, as the
/// destination says. Exact keys (the bucket browser) are left alone.
fn expanding_folders(core: &SharedCore, inputs: Vec<UploadInput>, destination: &DestinationConfig) -> Vec<UploadInput> {
    let mut expanded = Vec::new();
    for input in inputs {
        if input.object_key.is_some() || input.folder_key.is_some() || !input.path.is_dir() {
            expanded.push(input);
            continue;
        }
        let name = folder_upload::name(&input.path);
        match destination.folder_upload() {
            FolderUploadMode::Zip => expanded.push(UploadInput { original_filename: format!("{name}.zip"), ..input }),
            FolderUploadMode::KeepStructure => match folder_upload::files(&input.path, Some(folder_upload::MAX_FILES)) {
                Ok(entries) => {
                    let prefix = folder_upload::key_prefix(&destination.object_path_template, &name);
                    let id = crate::util::new_id();
                    core.uploads.open_groups.lock().unwrap().insert(id.clone(), GroupLinks::new());
                    let count = entries.len();
                    expanded.extend(entries.into_iter().enumerate().map(|(index, entry)| UploadInput {
                        folder_key: Some(format!("{prefix}{}", entry.relative_path)),
                        group: Some(UploadGroup { id: id.clone(), name: name.clone(), index, count, steps: None }),
                        expiry: input.expiry,
                        password: input.password.clone(),
                        ..UploadInput::from_path(entry.path)
                    }));
                }
                Err(error) => show_notification(core, &t!("Upload failed"), &format!("{name}: {error}")),
            },
        }
    }
    expanded
}

/// How long a queued upload is kept. Nothing expires on a destination
/// whose bucket isn't known to have the lifecycle rules, whatever "Delete
/// after" is set to: the effective setting is `delete_after_days` once the
/// rules are active, and 0 (keep) until then. An upload to an exact key
/// (the bucket browser, the local API's prefix=) is exactly where the user
/// put it: it stays, unless that's inside a `tmp/{N}d/` folder the bucket's
/// rules empty, where it goes after N days like any other file there.
///
/// `durations` are the ones whose rule the bucket has: a duration without
/// its rule would never be deleted, so it keeps the file instead.
fn settled_expiry(expiry: Expiry, exact_key: Option<&str>, durations: &[u32], delete_after_days: u32) -> Expiry {
    if durations.is_empty() {
        return Expiry::Never;
    }
    if let Some(key) = exact_key {
        return crate::expiry::days_in_key(key).map_or(Expiry::Never, Expiry::Days);
    }
    match expiry {
        Expiry::FromSettings if durations.contains(&delete_after_days) => Expiry::Days(delete_after_days),
        Expiry::Days(days) if durations.contains(&days) => Expiry::Days(days),
        _ => Expiry::Never,
    }
}

/// Uploads whatever is on the clipboard, after asking for its name when
/// `rename` is set. Returns false when there's nothing uploadable on it.
/// Reading and PNG-encoding a large screenshot takes a moment, so it's done
/// off the async runtime's workers.
pub async fn upload_clipboard(core: &SharedCore, rename: bool, paste: Option<PasteTarget>) -> bool {
    upload_clipboard_copying(core, rename, paste, None).await
}

/// `upload_clipboard`, with `copied` overriding which link is copied
/// (Shift held on the panel's Paste).
pub async fn upload_clipboard_copying(core: &SharedCore, rename: bool, paste: Option<PasteTarget>, copied: Option<CopiedLink>) -> bool {
    let mut inputs = tauri::async_runtime::spawn_blocking(crate::clipboard::read_inputs).await.unwrap_or_default();
    if inputs.is_empty() {
        return false;
    }
    for input in &mut inputs {
        input.copied_link = copied;
    }
    if rename {
        ask_for_names(core, inputs, None);
    } else {
        enqueue_with(core, inputs, None, Origin { paste, snapshot: None });
    }
    true
}

/// A destination's own shortcut: the clipboard goes to that destination,
/// never rerouted by "Use for".
pub fn upload_clipboard_to_in_background(core: &SharedCore, destination: DestinationConfig) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        let inputs = tauri::async_runtime::spawn_blocking(crate::clipboard::read_inputs).await.unwrap_or_default();
        if inputs.is_empty() {
            show_notification(&core, "Aktar", &t!("The clipboard has nothing to upload: no file, image, link or text."));
        } else {
            enqueue(&core, inputs, Some(destination));
        }
    });
}

/// "Replace File" on a history entry: `path` goes up to its key, so its
/// link keeps working. `filename` (the local API's) names the file when
/// `path` is a staged copy; its extension sets the content type.
pub fn replace_upload(core: &SharedCore, record_id: &str, path: PathBuf, filename: Option<String>) -> Result<Queued, String> {
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let destination = core
        .destinations
        .all()
        .into_iter()
        .find(|destination| destination.id == record.destination_id)
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    replace(core, destination, record.object_key, Some(record.id), path, filename)
}

/// "Save and Replace" from the editor (Edit Again): `path` is a copy of the
/// edited capture in the temp folder, deleted once it's done, that goes up
/// over the record's file under the record's own name.
pub fn replace_upload_temporary(core: &SharedCore, record_id: &str, path: PathBuf) -> Result<Queued, String> {
    replace_upload_temporary_with(core, record_id, path, None)
}

/// The same, with a GIF made from `path` first (the trim editor's Save
/// and Replace on a GIF upload).
pub fn replace_upload_temporary_with(core: &SharedCore, record_id: &str, path: PathBuf, make_gif: Option<crate::gif_maker::GifSettings>) -> Result<Queued, String> {
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let destination = core
        .destinations
        .all()
        .into_iter()
        .find(|destination| destination.id == record.destination_id)
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    let input = UploadInput {
        object_key: Some(record.object_key),
        replacing: Some(Replacing { record_id: Some(record.id) }),
        original_filename: record.local_filename,
        temporary: true,
        make_gif,
        ..UploadInput::from_path(path)
    };
    enqueue_to(core, vec![input], Some(destination), None).into_iter().next().ok_or_else(|| t!("The upload could not be queued."))
}

/// "Replace File" on a file in the bucket view.
pub fn replace_object(
    core: &SharedCore,
    destination: DestinationConfig,
    key: String,
    path: PathBuf,
    filename: Option<String>,
) -> Result<Queued, String> {
    replace(core, destination, key, None, path, filename)
}

fn replace(
    core: &SharedCore,
    destination: DestinationConfig,
    key: String,
    record_id: Option<String>,
    path: PathBuf,
    filename: Option<String>,
) -> Result<Queued, String> {
    if !path.is_file() {
        return Err(t!("Choose a file to replace it with."));
    }
    let mut input = UploadInput { object_key: Some(key), replacing: Some(Replacing { record_id }), ..UploadInput::from_path(path) };
    if let Some(filename) = filename {
        input.original_filename = filename;
        // Only the local API names its staged copy, and it waits for the
        // result: a failure is answered rather than waited out.
        input.waited = true;
    }
    enqueue_to(core, vec![input], Some(destination), None).into_iter().next().ok_or_else(|| t!("The upload could not be queued."))
}

/// For the shortcuts, the tray menu, and aktar:// links, whose handlers run
/// on the UI thread: uploads the clipboard in the background, and says so
/// when there's nothing on it to upload.
pub fn upload_clipboard_in_background(core: &SharedCore, rename: bool) {
    upload_clipboard_and_paste(core, rename, None);
}

/// `upload_clipboard_in_background`, pasting the link into `paste`'s
/// window once it's copied ("Upload clipboard and paste the link").
pub fn upload_clipboard_and_paste(core: &SharedCore, rename: bool, paste: Option<PasteTarget>) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        if !upload_clipboard(&core, rename, paste).await {
            if paste.is_some() {
                crate::win32::beep();
            }
            show_notification(&core, "Aktar", &t!("The clipboard has nothing to upload: no file, image, link or text."));
        }
    });
}

/// "Rename before upload": each file waits in the panel's name dialog,
/// one at a time, and goes up once it has a name. Folders go up right away.
pub fn ask_for_names(core: &SharedCore, inputs: Vec<UploadInput>, destination: Option<DestinationConfig>) {
    let (folders, files): (Vec<UploadInput>, Vec<UploadInput>) = inputs.into_iter().partition(|input| input.path.is_dir());
    if !folders.is_empty() {
        enqueue(core, folders, destination.clone());
    }
    if files.is_empty() {
        return;
    }
    core.uploads.pending_names.lock().unwrap().extend(files.into_iter().map(|input| PendingName {
        id: crate::util::new_id(),
        input,
        destination: destination.clone(),
    }));
    core.notify(events::NAMES_CHANGED);
    crate::panel::show(&core.app);
}

/// Holds uploads to an "Ask for a Password" destination until the panel's
/// password dialog has one (or they're cancelled).
fn ask_for_password(core: &SharedCore, inputs: Vec<UploadInput>, destination: DestinationConfig) {
    core.uploads.pending_passwords.lock().unwrap().push(PendingPassword { id: crate::util::new_id(), inputs, destination });
    core.notify(events::PASSWORDS_CHANGED);
    crate::panel::show(&core.app);
}

/// The uploads waiting for a password, first in line first.
pub fn pending_passwords(core: &SharedCore) -> Vec<PasswordRequest> {
    core.uploads
        .pending_passwords
        .lock()
        .unwrap()
        .iter()
        .map(|pending| PasswordRequest {
            id: pending.id.clone(),
            destination_name: pending.destination.name.clone(),
            filename: pending.inputs.first().map(|input| input.original_filename.clone()).unwrap_or_default(),
            count: pending.inputs.len(),
        })
        .collect()
}

/// Uploads what waited for a password with `password`, or drops it
/// (Cancel, or an empty password: then nothing is uploaded).
pub fn resolve_password(core: &SharedCore, id: &str, password: Option<String>) {
    let pending = {
        let mut waiting = core.uploads.pending_passwords.lock().unwrap();
        waiting.iter().position(|pending| pending.id == id).map(|index| waiting.remove(index))
    };
    core.notify(events::PASSWORDS_CHANGED);
    let Some(PendingPassword { inputs, destination, .. }) = pending else { return };
    match password.filter(|password| !password.is_empty()) {
        Some(password) => {
            let inputs = inputs.into_iter().map(|input| UploadInput { password: Some(Password(password.clone())), ..input }).collect();
            enqueue(core, inputs, Some(destination));
        }
        None => inputs.iter().for_each(UploadInput::remove_if_temporary),
    }
}

/// The files waiting for a name, first in line first.
pub fn pending_names(core: &SharedCore) -> Vec<NameRequest> {
    core.uploads
        .pending_names
        .lock()
        .unwrap()
        .iter()
        .map(|pending| {
            let (name, extension) = crate::util::split_extension(&pending.input.original_filename);
            NameRequest { id: pending.id.clone(), name: name.to_string(), extension: extension.to_string() }
        })
        .collect()
}

/// Uploads a file waiting for its name under `name`, or drops it (Cancel)
/// when there's none.
pub fn resolve_name(core: &SharedCore, id: &str, name: Option<String>) {
    let pending = {
        let mut names = core.uploads.pending_names.lock().unwrap();
        names.iter().position(|pending| pending.id == id).map(|index| names.remove(index))
    };
    core.notify(events::NAMES_CHANGED);
    let Some(PendingName { mut input, destination, .. }) = pending else { return };
    match name {
        Some(name) => {
            input.original_filename = named(&input.original_filename, &name);
            enqueue(core, vec![input], destination);
        }
        None => input.remove_if_temporary(),
    }
}

/// The file name for an upload named `typed`: it replaces the name and
/// keeps the extension. Slashes, backslashes and control characters are
/// taken out, and a name that's left empty, "." or ".." keeps the original.
fn named(original: &str, typed: &str) -> String {
    let typed: String = typed.chars().filter(|c| *c != '/' && *c != '\\' && !c.is_control()).collect();
    let typed = typed.trim();
    if matches!(typed, "" | "." | "..") {
        return original.to_string();
    }
    match crate::util::split_extension(original).1 {
        "" => typed.to_string(),
        extension => format!("{typed}.{extension}"),
    }
}

/// Whether the job is still in the list (not dismissed, not finished).
pub fn has_job(core: &SharedCore, job_id: &str) -> bool {
    core.uploads.jobs.lock().unwrap().iter().any(|job| job.id == job_id)
}

/// Tries a failed upload, or one waiting for the network, again, with the
/// destination as it is now (fixed since, perhaps). A copied link the
/// destination no longer gives the file is dropped, as Cancel drops it,
/// and the upload gets a new one.
pub fn retry(core: &SharedCore, job_id: &str) {
    let destinations = core.destinations.all();
    let mut was_failed = false;
    let mut dropped = None;
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        if let Some(job) = jobs.iter_mut().find(|job| job.id == job_id) {
            if matches!(job.state, JobState::Failed { .. } | JobState::Offline { .. }) {
                was_failed = matches!(job.state, JobState::Failed { .. });
                let current = current_destination(&job.destination, &destinations);
                if job.early_link.as_ref().is_some_and(|early| !early_link_still_points(early, &job.destination, &current)) {
                    dropped = Some((job.early_link.take(), job.in_outbox, job.destination.clone()));
                    job.in_outbox = false;
                    job.link_changed = true;
                }
                job.destination = current;
                job.state = JobState::Waiting;
                job.sender.send_replace(JobState::Waiting);
            }
        }
    }
    if let Some((Some(early), in_outbox, copied_from)) = dropped {
        quick_share::delete_unstored_short_link(&early, &copied_from);
        quick_share::remove_notification(core, job_id);
        if in_outbox {
            core.outbox.remove(job_id);
        }
    }
    // A kept upload that had failed for good goes on after a restart again.
    if was_failed {
        quick_share::note_outbox_failure(core, job_id, None);
    }
    drain(core);
}

/// The destination a job starts again with: the one with its id as it is
/// now, or the job's own copy when it was removed.
fn current_destination(snapshot: &DestinationConfig, destinations: &[DestinationConfig]) -> DestinationConfig {
    destinations.iter().find(|destination| destination.id == snapshot.id).cloned().unwrap_or_else(|| snapshot.clone())
}

/// Whether a link copied before the bytes went still points at the file
/// when the upload goes to `current`: the file's public URL at its key is
/// the same (the URL under a share page, short or temporary link), and the
/// destination still writes it there as it is (not encrypted, a key of
/// Aktar's). A temporary link is also signed for one bucket on one server,
/// so it goes when the storage (kind, endpoint, bucket, region) changed.
/// `copied_from` stands in for the URL an older outbox entry didn't keep.
fn early_link_still_points(early: &EarlyLink, copied_from: &DestinationConfig, current: &DestinationConfig) -> bool {
    let copied = early.file_url.clone().unwrap_or_else(|| output::resolve_public_url(&copied_from.public_base_url, &early.object_key));
    let encrypts = current.encryption.is_some() && current.capabilities().share_pages;
    let same_storage = copied_from.preset == current.preset
        && copied_from.endpoint == current.endpoint
        && copied_from.bucket == current.bucket
        && copied_from.region == current.region;
    let signed_elsewhere = early.temporary_expires_at.is_some() && !same_storage;
    current.capabilities().key_links && !encrypts && !signed_elsewhere && copied == output::resolve_public_url(&current.public_base_url, &early.object_key)
}

/// Stops the job: in-flight parts stop and its multipart upload is aborted.
/// A job whose link was already copied takes it back: its short link is
/// deleted, it leaves the outbox, and the clipboard gets back what was there
/// before, if it still holds that link. Bytes it may have finished sending
/// are deleted again.
pub fn cancel(core: &SharedCore, job_id: &str) {
    let mut cancelled = None;
    let mut watched_cancelled = None;
    let mut stopped = None;
    let mut sent = None;
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        if let Some(index) = jobs.iter().position(|job| job.id == job_id) {
            let job = jobs.remove(index);
            let running = job.task.is_some();
            if let Some(task) = job.task {
                task.abort();
            }
            job.input.remove_if_temporary();
            job.sender.send_replace(JobState::Cancelled);
            cancelled = job.input.group.clone();
            if let Some(source) = &job.input.watched {
                watched_cancelled = Some(source.clone());
            }
            // A replace keeps what it wrote: there's nothing to go back to.
            if let (true, Some((key, size)), None) = (running, job.sending.clone(), &job.input.replacing) {
                sent = Some((job.destination.clone(), key, size, job.first_attempt_at.unwrap_or_default()));
            }
            stopped = Some(Stopped { job_id: job.id.clone(), action_id: job.action_id.clone(), early_link: job.early_link, in_outbox: job.in_outbox, destination: job.destination });
        }
    }
    if let Some(stopped) = &stopped {
        quick_share::withdraw_early_link(core, stopped);
    }
    if let Some((destination, key, size, first_attempt_at)) = sent {
        quick_share::take_back(destination, key, size, first_attempt_at);
    }
    if let Some(source) = watched_cancelled {
        crate::watched::upload_cancelled(core, &source);
    }
    // Its parts are thrown away; quitting, unlike this, keeps them.
    let session = core.uploads.job_sessions.lock().unwrap().remove(job_id);
    if let Some(session) = session.and_then(|id| core.upload_sessions.get(&id)) {
        multipart::abort_in_background(core, session);
    }
    if let Some(group) = cancelled {
        finish_group_if_done(core, &group, stopped.as_ref().and_then(|stopped| stopped.action_id.as_deref()));
    }
    drain(core);
}

/// Drops a job from the list, e.g. one started through the local API whose
/// staged file is already gone, so it can't be retried.
pub fn dismiss(core: &SharedCore, job_id: &str) {
    let mut stopped = None;
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        if let Some(index) = jobs.iter().position(|job| job.id == job_id) {
            let job = jobs.remove(index);
            if let Some(task) = job.task {
                task.abort();
            }
            job.input.remove_if_temporary();
            stopped = Some(Stopped { job_id: job.id.clone(), action_id: job.action_id.clone(), early_link: job.early_link, in_outbox: job.in_outbox, destination: job.destination });
        }
    }
    // A failed upload whose link was copied is given up: its link goes too.
    if let Some(stopped) = &stopped {
        quick_share::withdraw_early_link(core, stopped);
    }
    // An unfinished multipart upload stays, so the same file uploaded again
    // continues it.
    core.uploads.job_sessions.lock().unwrap().remove(job_id);
    core.notify(events::JOBS_CHANGED);
}

/// Whether an input is a file that's there already and small enough to go
/// up in one request.
fn is_small(input: &UploadInput) -> bool {
    input.remote.is_none()
        && input.make_gif.is_none()
        && input.live_session.is_none()
        && std::fs::metadata(&input.path).is_ok_and(|metadata| metadata.is_file() && metadata.len() <= SINGLE_UPLOAD_LIMIT)
}

/// What `may_start` goes by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    small: bool,
    /// Not a watched folder's file.
    by_hand: bool,
    /// Goes to S3 as it is: a file that's converted first, or goes through
    /// a script, takes memory and a processor core rather than time on the
    /// network.
    light: bool,
}

impl Slot {
    fn of(job: &Job) -> Self {
        let destination = &job.destination;
        let converts = destination.image_processing().is_some()
            || destination.video_processing.is_some()
            || destination.audio_processing.is_some()
            || destination.before_upload_script.is_some();
        Self { small: job.small, by_hand: job.input.watched.is_none(), light: destination.kind() == crate::destinations::StorageKind::S3 && !converts }
    }
}

/// Whether `next` starts now, next to `running`. Three uploads at once; up
/// to six while all of them are small and go to S3; and one more for a
/// small file uploaded by hand while three big ones are going, so a
/// screenshot never waits for a video. `passed`: an upload ahead of `next`
/// is waiting for a slot, which small files must not keep taking from it.
/// The same rules as the Mac app's (`UploadSlots`).
fn may_start(running: &[Slot], next: Slot, passed: bool) -> bool {
    let count = running.len();
    if count < MAX_CONCURRENT {
        return true;
    }
    if running.iter().all(|slot| slot.small && slot.light) {
        return !passed && count < MAX_SMALL_CONCURRENT && next.small && next.light;
    }
    count == MAX_CONCURRENT && running.iter().all(|slot| !slot.small) && next.small && next.by_hand
}

/// Whether two uploads could go to the same key, or one could reuse the
/// other's link: then they don't run side by side in the slots beyond
/// `MAX_CONCURRENT`, and the later one finds what the first one left.
fn may_share_key(one: &Job, other: &Job) -> bool {
    if one.input.path == other.input.path {
        return true;
    }
    if one.destination.bucket != other.destination.bucket {
        return false;
    }
    // A converted photo's extension changes, so only the names count.
    let stem = |name: &str| crate::util::split_extension(name).0.to_lowercase();
    let exact = |job: &Job| job.input.object_key.as_deref().or(job.input.folder_key.as_deref()).map(stem);
    let own_key = |job: &Job| {
        let template = &job.destination.object_path_template;
        ["{uuid}", "{random}", "{short}"].iter().any(|token| template.contains(token)) || output::uses_hashes(template)
    };
    match (exact(one), exact(other)) {
        (Some(one), Some(other)) => one == other,
        (None, None) => {
            let named = |job: &Job| job.destination.object_path_template.contains("{filename}").then(|| stem(&job.display_name()));
            !own_key(one) && !own_key(other) && (named(one).is_none() || named(one) == named(other))
        }
        (Some(_), None) => !own_key(other),
        (None, Some(_)) => !own_key(one),
    }
}

fn drain(core: &SharedCore) {
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        let mut running: Vec<usize> = (0..jobs.len()).filter(|&index| matches!(jobs[index].state, JobState::Uploading { .. } | JobState::Converting { .. })).collect();
        let mut slots: Vec<Slot> = running.iter().map(|&index| Slot::of(&jobs[index])).collect();
        let mut passed = false;
        // The user's own uploads first, then watched folders' files: a drop
        // of thousands into a watched folder never holds up a pasted
        // screenshot.
        let mut order: Vec<usize> = (0..jobs.len()).filter(|&index| jobs[index].input.watched.is_none()).collect();
        order.extend((0..jobs.len()).filter(|&index| jobs[index].input.watched.is_some()));
        for index in order {
            if running.len() >= MAX_SMALL_CONCURRENT || (passed && running.len() > MAX_CONCURRENT) {
                break;
            }
            if jobs[index].state != JobState::Waiting {
                continue;
            }
            let slot = Slot::of(&jobs[index]);
            let is_extra = running.len() >= MAX_CONCURRENT;
            if !may_start(&slots, slot, passed) || (is_extra && running.iter().any(|&other| may_share_key(&jobs[other], &jobs[index]))) {
                passed = true;
                continue;
            }
            running.push(index);
            slots.push(slot);
            let job = &mut jobs[index];
            job.state = JobState::Uploading { progress: 0.0, resuming: false };
            job.sender.send_replace(job.state.clone());
            job.first_attempt_at.get_or_insert_with(crate::util::now_millis);
            job.sending = None;
            let task_core = core.clone();
            let job_id = job.id.clone();
            let input = job.input.clone();
            let destination = job.destination.clone();
            job.task = Some(tauri::async_runtime::spawn(async move {
                match run(&task_core, &job_id, &input, &destination).await {
                    Ok(outcome) => finish(&task_core, &job_id, &destination, outcome).await,
                    Err(failure) => match fallback_for(&task_core, &input, &destination, &failure) {
                        Some(fallback) => run_fallback(&task_core, &job_id, &input, &destination, fallback, failure).await,
                        None => fail(&task_core, &job_id, &input, failure),
                    },
                }
            }));
        }
    }
    core.notify(events::JOBS_CHANGED);
}

/// The destination an upload that failed on `destination` goes to instead
/// (docs/mirror-destinations.md in the Mac repo), if it has one and the
/// failure is one a fallback is for.
fn fallback_for(core: &SharedCore, input: &UploadInput, destination: &DestinationConfig, failure: &Failure) -> Option<DestinationConfig> {
    let offline = failure.offline || !crate::win32::is_online();
    if !crate::mirrors::takes_fallback(input, failure.refused, offline) {
        return None;
    }
    destination.fallback_destination(&core.destinations.all())
}

/// Uploads the same input to the fallback, with the fallback's own
/// settings. The record is the fallback's; when that fails too, the upload
/// fails with the primary's error and a line about the fallback's.
async fn run_fallback(core: &SharedCore, job_id: &str, input: &UploadInput, primary: &DestinationConfig, fallback: DestinationConfig, failure: Failure) {
    log::info!("Upload of {} to {} failed ({}); trying {}", input.original_filename, primary.name, failure.message, fallback.name);
    update_job(core, job_id, |job| {
        // The primary's copied link no longer leads anywhere this upload goes.
        job.fallback = Some(FallbackState { primary: primary.clone(), error: failure.message.clone(), primary_early: job.early_link.take() });
        job.destination = fallback.clone();
        job.sending = None;
    });
    match run(core, job_id, input, &fallback).await {
        Ok(outcome) => finish(core, job_id, &fallback, outcome).await,
        Err(second) => {
            update_job(core, job_id, |job| {
                if let Some(state) = job.fallback.take() {
                    job.early_link = state.primary_early;
                }
                job.destination = primary.clone();
                job.sending = None;
            });
            let message = format!("{}\n{}", failure.message, t!("The fallback {0} failed too: {1}", fallback.name, second.message));
            fail(core, job_id, input, Failure { message, ..failure });
        }
    }
}

/// Files made for one upload (a folder's ZIP, a converted photo, a photo
/// without its location), deleted once it's over, however it ends.
#[derive(Default)]
struct Scratch {
    /// The Before Upload script's folder, with its copy.
    hooked: Option<PathBuf>,
    zip: Option<PathBuf>,
    cleaned: Option<PathBuf>,
    /// An encrypted copy (docs/share-pages.md, part 5).
    encrypted: Option<PathBuf>,
    /// A video or sound converted for the destination; removed with it.
    converted: Option<crate::media_processing::Converted>,
    /// A GIF made from the video; removed with it.
    gif: Option<crate::gif_maker::MadeGif>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(hooked) = &self.hooked {
            let _ = std::fs::remove_dir_all(hooked);
        }
        if let Some(encrypted) = &self.encrypted {
            let _ = std::fs::remove_file(encrypted);
        }
        if let Some(zip) = &self.zip {
            folder_upload::remove_zip(zip);
        }
        if let Some(cleaned) = &self.cleaned {
            image_metadata::remove_copy(cleaned);
        }
    }
}

/// A finished upload.
struct Outcome {
    /// The input as it went up: a copied link's downloaded file, under the
    /// name it goes by.
    input: UploadInput,
    result: UploadResult,
    /// What's copied: the public URL, or a temporary link.
    link: String,
    /// The name it goes by: the original's, with a converted photo's new
    /// extension.
    filename: String,
    /// SHA-256 of what was uploaded, when it was worked out.
    content_hash: Option<String>,
    /// SHA-256 of the file itself, when it went up unchanged and was hashed.
    original_hash: Option<String>,
    /// The earlier upload of the same file whose link was used instead.
    reused: Option<UploadRecord>,
    /// The thumbnail made from the file that went up, if any.
    thumbnail: Option<Vec<u8>>,
    /// The link copied before the bytes went, and (when the file did go to
    /// its key) what became of its short link.
    early: Option<EarlyLink>,
    early_attempt: Option<crate::short_links::Attempt>,
    /// The share page written for it, if any; `link` is then the page's.
    page: Option<SharedPage>,
    /// The file whose bytes went up (after conversion, watermark and
    /// metadata removal; before encryption), staged for the text index.
    uploaded_path: PathBuf,
    /// The file whose bytes went up, encrypted or not: what the mirrors get.
    sent_path: PathBuf,
    _scratch: Scratch,
}

/// An upload's share page (docs/share-pages.md) and the links around it.
#[derive(Debug, Clone)]
pub(crate) struct SharedPage {
    pub key: String,
    /// The page's public URL, what a shortener shortens.
    pub public_url: String,
    /// What's copied: the page's public URL or a temporary link to it,
    /// without the encryption key.
    pub link: String,
    /// The file's own link (public or temporary).
    pub file_link: String,
    /// `#k=...` for an encrypted upload with the key in the link.
    pub fragment: Option<String>,
    /// The key an encrypted upload was made with.
    pub encryption: Option<FileKey>,
}


/// Why an upload failed, and whether it may work later on its own (the
/// network dropped, the server had a problem).
pub struct Failure {
    pub message: String,
    pub transient: bool,
    /// A rule refused the file (the Before Upload script, a key it can't
    /// have): its fallback wouldn't take it either.
    pub refused: bool,
    /// Windows has no connection.
    pub offline: bool,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, transient: false, refused: false, offline: false }
    }
}

impl From<StorageError> for Failure {
    fn from(error: StorageError) -> Self {
        Self { transient: error.is_transient(), message: error.to_string(), refused: false, offline: false }
    }
}

impl From<remote_download::DownloadError> for Failure {
    fn from(error: remote_download::DownloadError) -> Self {
        Self { transient: error.is_transient(), message: error.to_string(), refused: false, offline: false }
    }
}

impl Failure {
    /// Windows has no connection: the upload waits for one rather than
    /// trying (and failing) first.
    fn offline() -> Self {
        Self { message: t!("Waiting for a connection"), transient: true, refused: false, offline: true }
    }

    /// A rule refused the file.
    fn refused(message: String) -> Self {
        Self { message, transient: false, refused: true, offline: false }
    }
}

/// What a job brings to its try: kept from earlier ones (a downloaded
/// link, the copied link's key) and the action it's part of.
struct JobContext {
    /// Going to the fallback: no link is copied before the bytes go (the
    /// primary's was, perhaps).
    fallback: bool,
    action_id: Option<String>,
    early_link: Option<EarlyLink>,
    downloaded: Option<Downloaded>,
    first_attempt_at: i64,
}

fn job_context(core: &SharedCore, job_id: &str) -> JobContext {
    let jobs = core.uploads.jobs.lock().unwrap();
    let job = jobs.iter().find(|job| job.id == job_id);
    JobContext {
        fallback: job.is_some_and(|job| job.fallback.is_some()),
        action_id: job.and_then(|job| job.action_id.clone()),
        early_link: job.and_then(|job| job.early_link.clone()),
        downloaded: job.and_then(|job| job.downloaded.clone()),
        first_attempt_at: job.and_then(|job| job.first_attempt_at).unwrap_or_else(crate::util::now_millis),
    }
}

fn update_job(core: &SharedCore, job_id: &str, change: impl FnOnce(&mut Job)) {
    if let Some(job) = core.uploads.jobs.lock().unwrap().iter_mut().find(|job| job.id == job_id) {
        change(job);
    }
}

/// Downloads a copied link's file into the folder its placeholder is in.
async fn download_link(core: &SharedCore, job_id: &str, input: &UploadInput, remote: &RemoteSource) -> Result<Downloaded, Failure> {
    if !crate::win32::is_online() {
        return Err(Failure::offline());
    }
    let folder = input.path.parent().map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
    update_job(core, job_id, |job| job.downloading = true);
    core.notify(events::JOBS_CHANGED);
    let result = remote_download::download(remote, &folder, |fraction| report_progress(core, job_id, fraction)).await;
    update_job(core, job_id, |job| {
        job.downloading = false;
        if let JobState::Uploading { resuming, .. } = job.state {
            job.state = JobState::Uploading { progress: 0.0, resuming };
            job.sender.send_replace(job.state.clone());
        }
        if let Ok(downloaded) = &result {
            job.downloaded = Some(downloaded.clone());
        }
    });
    core.notify(events::JOBS_CHANGED);
    Ok(result?)
}

/// Uploads the file, or finds it already uploaded.
async fn run(core: &SharedCore, job_id: &str, input: &UploadInput, destination: &DestinationConfig) -> Result<Outcome, Failure> {
    let credentials = credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let provider = crate::storage::backend(destination, &credentials).map_err(|error| error.to_string())?;
    // Multipart sessions are S3's: another kind sends a big file in one
    // request and never has one to continue or abort.
    let parts = provider.s3_if(destination.capabilities().multipart);
    // A custom uploader's server names the file (docs/custom-uploaders.md):
    // nothing here can go to, or be found at, a key of Aktar's.
    let has_keys = destination.capabilities().keys;
    if !has_keys && input.replacing.is_some() {
        return Err(Failure::refused(t!("This destination’s server names its files, so they can’t be replaced.")));
    }
    if let Some(message) = missing_public_address(destination) {
        return Err(message.into());
    }
    let context = job_context(core, job_id);

    // Once the sensitive info check is done, the job's input is what it
    // decided (for a retry and the fallback too).
    let checked = core.uploads.jobs.lock().unwrap().iter().find(|job| job.id == job_id).filter(|job| job.sensitive_checked).map(|job| job.input.clone());
    let mut input = checked.clone().unwrap_or_else(|| input.clone());
    // A copied link: its file is downloaded first (once, kept for retries),
    // and then it's like any file.
    if let Some(remote) = input.remote.clone() {
        let downloaded = match context.downloaded.clone() {
            Some(downloaded) => downloaded,
            None => download_link(core, job_id, &input, &remote).await?,
        };
        input.original_filename = display_name(&input.original_filename, &remote, &downloaded);
        input.path = downloaded.path;
    }
    // "Check for sensitive info before uploading" (crate::sensitive), once
    // per job, before anything else changes the file. Not for a replace
    // (its file is already up), a collected file request or a file
    // imported from another service (public there already).
    // A folder is checked as the ZIP it becomes (docs/checks-and-extras.md,
    // part 1), read from the folder itself.
    if checked.is_none() && input.replacing.is_none() && input.request.is_none() && input.imported.is_none() {
        let automatic = input.watched.is_some() || input.waited;
        let (path, name) = (input.path.clone(), input.original_filename.clone());
        match crate::sensitive::check(core, &input, &path, &name, automatic).await {
            crate::sensitive::Verdict::Go => update_job(core, job_id, |job| job.sensitive_checked = true),
            crate::sensitive::Verdict::Replaced { path, filename, capture_id } => {
                input.path = path;
                input.original_filename = filename;
                input.capture_id = capture_id;
                input.remote = None;
                input.temporary = true;
                let decided = input.clone();
                update_job(core, job_id, |job| {
                    if job.input.temporary && job.input.path != decided.path {
                        let _ = std::fs::remove_file(&job.input.path);
                    }
                    job.input = decided;
                    job.sensitive_checked = true;
                });
            }
            crate::sensitive::Verdict::LeaveOut(left_out) => {
                // The folder's ZIP without them, made here: from now on the
                // job uploads that ZIP (and a retry too).
                let (folder, policy) = (input.path.clone(), destination.image_metadata());
                let zipped = tauri::async_runtime::spawn_blocking(move || folder_upload::zip_without(&folder, policy, &left_out))
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                input.temporary_folder = zipped.parent().map(Path::to_path_buf);
                input.path = zipped;
                input.temporary = true;
                let decided = input.clone();
                update_job(core, job_id, |job| {
                    job.input = decided;
                    job.sensitive_checked = true;
                });
            }
            crate::sensitive::Verdict::Stop => {
                // Cancel takes the job away and ends this task.
                cancel(core, job_id);
                return std::future::pending().await;
            }
        }
    }
    let input = &input;
    // A screen recording sent while it ran (the Mac repo's
    // docs/screen-recording.md, part 2): its session is continued as long
    // as nothing has to change the file first and it's this destination's.
    // Otherwise it's thrown away and the file goes up the usual way.
    let live = match input.live_session.as_deref().and_then(|id| core.upload_sessions.get(id)) {
        Some(session) if crate::recording::live_upload::continues(&session, destination, context.early_link.as_ref().map(|early| early.object_key.as_str())) && parts.is_some() && input.make_gif.is_none() => Some(session),
        Some(session) => {
            multipart::abort_in_background(core, session);
            None
        }
        None => None,
    };
    // A share page or encryption (docs/share-pages.md): a replace keeps
    // what the upload had, and the encryption key with it.
    let replaced_record = input.replacing.as_ref().and_then(|replacing| replaced_target(core, replacing, destination, input.object_key.as_deref()));
    let encryption = match &input.replacing {
        Some(_) => replaced_record
            .as_ref()
            .and_then(|record| FileKey::from_stored(record.encryption_key.as_deref()?, record.encryption_salt.as_deref())),
        None if destination.encryption.is_some() && destination.capabilities().share_pages && input.object_key.is_none() => Some(new_file_key(destination, input).await?),
        None => None,
    };
    let page_key = match &input.replacing {
        // A gallery isn't written again for one of its files.
        Some(_) => replaced_record
            .as_ref()
            .and_then(|record| record.share_page_key.clone())
            .filter(|key| encryption.is_some() || !key.ends_with(".gallery.html")),
        None => None,
    };
    let wants_page = destination.capabilities().share_pages
        && (page_key.is_some() || encryption.is_some() || (input.replacing.is_none() && (destination.share_page() || input.note) && gets_own_page(input)));
    // A link already handed out names its key: that's where this upload
    // goes, whatever else is in the bucket. An encrypted file's key is
    // random, never from the template (names and extensions would leak).
    let encrypted_key = encryption.as_ref().filter(|_| input.replacing.is_none()).map(|_| crate::share_page::encrypted_key(input.expire_after_days()));
    let pinned_key = context.early_link.as_ref().map(|early| early.object_key.clone()).or(encrypted_key);

    // A folder goes up as a ZIP made on the spot, and a photo converted,
    // or without the metadata the destination removes; all made off the
    // async runtime's workers.
    let policy = destination.image_metadata();
    let mut scratch = Scratch::default();
    let mut path = input.path.clone();
    let mut filename = input.original_filename.clone();
    let mut new_extension = None;
    let zipped = path.is_dir();
    if zipped {
        let folder = path.clone();
        let zipped = tauri::async_runtime::spawn_blocking(move || folder_upload::zip(&folder, policy))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        scratch.zip = Some(zipped.clone());
        path = zipped;
    }
    // A GIF made from the video (the Mac repo's docs/recording-tools.md,
    // part 1) goes up instead of it, named after it with .gif.
    if let Some(settings) = input.make_gif.filter(|_| !zipped) {
        let flag = aktar_gif_core::CancelFlag::new();
        let _stop_with_the_job = crate::gif_maker::CancelOnDrop(flag.clone());
        let (source, name, progress_core, progress_job) = (path.clone(), filename.clone(), core.clone(), job_id.to_string());
        set_converting(core, job_id, Some(0.0), true);
        let made = tauri::async_runtime::spawn_blocking(move || {
            crate::gif_maker::make_temporary(&source, &name, &settings, &|fraction| set_converting(&progress_core, &progress_job, Some(fraction.clamp(0.0, 1.0)), true), &flag)
        })
        .await
        .map_err(|error| error.to_string())?;
        set_converting(core, job_id, None, true);
        let made = made.map_err(Failure::refused)?;
        filename = made.filename.clone();
        new_extension = Some("gif");
        path = made.path.clone();
        scratch.gif = Some(made);
    }
    // The destination's Before Upload script works on a copy, first: it may
    // change the file, rename it or stop here. Not for a watched folder's
    // files, a replace or a collected file request.
    if let Some(script) = destination.before_upload_script.as_deref().filter(|_| input.watched.is_none() && input.replacing.is_none() && input.request.is_none()) {
        let hooked = crate::before_upload::run(script, &path, &filename, destination).await.map_err(Failure::refused)?;
        scratch.hooked = Some(hooked.folder);
        path = hooked.path;
        filename = hooked.filename;
    }
    // Videos to MP4, AIFF / CAF to WAV (the Mac repo's
    // docs/screen-recording.md, part 3), after image processing and before
    // the metadata is removed; not for a replace (it keeps its key, so its
    // format), an exact key, or a recording partly sent already. When it
    // can't be converted the original goes up, with a word about it.
    if !zipped && live.is_none() {
        let mut processed = None;
        // A replacement keeps its key's extension, so its format stays too.
        let mut processing = match &input.replacing {
            Some(_) => destination
                .image_processing()
                .map(|settings| ImageProcessing { format: ImageFormat::Original, ..settings })
                .filter(ImageProcessing::is_active),
            None => destination.image_processing(),
        };
        // A file request brings someone else's files: no watermark on them
        // (docs/watermark.md).
        if input.request.is_some() {
            processing = processing.map(|settings| ImageProcessing { watermark: None, ..settings }).filter(ImageProcessing::is_active);
        }
        if let Some(settings) = processing {
            let original = path.clone();
            let logo_path = settings
                .watermark
                .as_ref()
                .filter(|watermark| watermark.logo == Some(true))
                .and_then(|_| crate::watermark::data_dir(&core.app))
                .and_then(|folder| crate::watermark::logo_path(&folder, &destination.id));
            match tauri::async_runtime::spawn_blocking(move || {
                let logo = logo_path.and_then(|path| crate::watermark::load_logo(&path));
                image_processing::process(&original, &settings, policy, logo.as_ref())
            })
                .await
                .map_err(|error| error.to_string())?
            {
                Ok(result) => processed = result,
                // Uploaded as it is, as if processing were off.
                Err(error) => log::warn!("Could not process {}: {error}", input.original_filename),
            }
        }
        let converts = (destination.video_processing.is_some() || destination.audio_processing.is_some())
            && input.replacing.is_none()
            && input.object_key.is_none();
        if processed.is_none() && converts {
            let (source, name, video, audio) = (path.clone(), filename.clone(), destination.video_processing, destination.audio_processing);
            let (progress_core, progress_job) = (core.clone(), job_id.to_string());
            let converted = tauri::async_runtime::spawn_blocking(move || {
                let reported = std::sync::Mutex::new(-1.0f64);
                crate::media_processing::convert(&source, &name, video, audio, &|fraction| {
                    let mut last = reported.lock().unwrap();
                    if fraction - *last >= 0.01 {
                        *last = fraction;
                        set_converting(&progress_core, &progress_job, Some(fraction.clamp(0.0, 1.0)), false);
                    }
                })
            })
            .await
            .map_err(|error| error.to_string())?;
            set_converting(core, job_id, None, false);
            match converted {
                Ok(Some(converted)) => {
                    filename = converted.filename.clone();
                    new_extension = Some(converted.extension());
                    path = converted.path.clone();
                    scratch.converted = Some(converted);
                }
                Ok(None) => {}
                Err(message) => show_notification(core, &message, &input.original_filename),
            }
        }
        if let Some(processed) = processed {
            if let Some(extension) = processed.new_extension {
                filename = image_processing::renamed(&filename, extension);
                new_extension = Some(extension);
            }
            scratch.cleaned = Some(processed.path.clone());
            path = processed.path;
        } else {
            let original = path.clone();
            let cleaned = tauri::async_runtime::spawn_blocking(move || image_metadata::stripped_copy(&original, policy))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            if let Some(cleaned) = cleaned {
                scratch.cleaned = Some(cleaned.clone());
                path = cleaned;
            }
        }
    }
    // The plaintext, for the thumbnail and a text page.
    let plain_path = path.clone();
    let plain_size = std::fs::metadata(&path).map_err(|error| error.to_string())?.len();
    if let Some(key) = &encryption {
        let mime_type = output::content_type(&filename);
        let syntax = (!zipped && crate::share_page::text_contents(&path, &mime_type).is_some())
            .then(|| crate::share_page::syntax_for(&filename))
            .filter(|syntax| *syntax != "text")
            .map(str::to_string);
        let metadata = crate::share_page::crypto::Metadata { name: filename.clone(), mime_type: crate::share_page::bare_mime(&mime_type), size: plain_size, syntax };
        let target = std::env::temp_dir().join(format!("aktar-encrypted-{}", crate::util::new_id()));
        scratch.encrypted = Some(target.clone());
        let (source, sealed, key) = (path.clone(), target.clone(), key.clone());
        tauri::async_runtime::spawn_blocking(move || {
            crate::share_page::crypto::encrypt_file(&source, &sealed, &metadata, &key, crate::share_page::crypto::new_nonce_prefix())
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        path = target;
    }
    let file_size = std::fs::metadata(&path).map_err(|error| error.to_string())?.len();

    // The bytes that go up are hashed (as they're read, never loaded whole)
    // for the {md5} and {sha256} tokens and for finding an earlier upload
    // of the same file. A ZIP made on the spot is never quite the same.
    let generated_key = input.object_key.is_none() && input.folder_key.is_none() && encryption.is_none();
    // A recording sent while it ran is never hashed (that would read the
    // whole file before its link goes out) or reused.
    let reuse_links = reuses_links(core.settings.get().reuse_duplicate_links, input) && !zipped && pinned_key.is_none() && encryption.is_none() && live.is_none();
    // A watched folder's file may be hashed already; it's used as long as
    // the bytes going up are the file's own (and {md5} isn't wanted).
    let original_bytes = !zipped && scratch.cleaned.is_none();
    let known = input
        .watched
        .as_ref()
        .and_then(|source| source.sha256.clone())
        .filter(|_| original_bytes && !destination.object_path_template.contains("{md5}"));
    let source = (!zipped && encryption.is_none()).then(|| SourceFile::of(&input.path)).flatten();
    let hashed_key = generated_key && pinned_key.is_none() && output::uses_hashes(&destination.object_path_template);
    let mut hash_ahead = None;
    let hashes = if let Some(sha256) = known {
        Some(ContentHashes { md5: String::new(), sha256 })
    } else if reuse_links
        && !hash_goes_first(
            file_size,
            // Without keys (a custom uploader) nothing can be asked about
            // an earlier file, so the history alone decides.
            hashed_key || input.watched.is_some() || input.replacing.is_some() || !has_keys,
            || generated_key && input.group.is_none() && core.history.may_have_content(&destination.id, file_size),
            || {
                let candidate = Candidate { destination_id: &destination.id, bucket: &destination.bucket, file_size, source: source.as_ref(), sha256: None };
                parts.is_some() && core.upload_sessions.needs_hash(&candidate)
            },
        )
    {
        // Nothing here waits for it: it's worked out while the file goes
        // up, for the next time the same file is uploaded.
        hash_ahead = Some(HashAhead::start(core, job_id, &path));
        None
    } else if reuse_links || hashed_key {
        let hashed = path.clone();
        let md5 = destination.object_path_template.contains("{md5}");
        let hashes = tauri::async_runtime::spawn_blocking(move || crate::util::content_hashes(&hashed, md5))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        Some(hashes)
    } else {
        None
    };
    let content_hash = hashes.as_ref().filter(|_| reuse_links).map(|hashes| hashes.sha256.clone());
    let original_hash = hashes.as_ref().filter(|_| original_bytes).map(|hashes| hashes.sha256.clone());

    // Never for a file going to an exact key, or one of a folder keeping
    // its structure: its key is where it has to be.
    if let Some(sha256) = content_hash.as_deref().filter(|_| generated_key && input.group.is_none()) {
        if let Some(record) = earlier_upload(core, &provider, destination, input, sha256).await {
            let link = link_for(&provider, destination, &record.object_key, &record.public_url).await;
            // A record with a page shares its page.
            let page = record.share_page_key.as_ref().zip(record.share_url.as_ref()).map(|(key, url)| SharedPage {
                key: key.clone(),
                public_url: url.clone(),
                link: url.clone(),
                file_link: link.clone(),
                fragment: None,
                encryption: None,
            });
            return Ok(Outcome {
                input: input.clone(),
                result: UploadResult {
                    object_key: record.object_key.clone(),
                    public_url: record.public_url.clone(),
                    byte_size: record.byte_size,
                    deletion_url: None,
                    thumbnail_url: None,
                    remote: record.remote.clone(),
                },
                link: page.as_ref().map_or(link, |page| page.link.clone()),
                filename,
                content_hash,
                original_hash,
                reused: Some(record),
                thumbnail: None,
                early: None,
                early_attempt: None,
                page,
                uploaded_path: plain_path.clone(),
                sent_path: path.clone(),
                _scratch: scratch,
            });
        }
    }

    // The thumbnail is made while the file goes up, from exactly what's
    // sent (converted, metadata removed), and waited for before the job
    // finishes: a watched folder or the local API may move or delete the
    // file as soon as it has, and the copies here go when the job ends.
    let mut thumbnail = (destination.thumbnail_mode() != ThumbnailMode::Off && !zipped)
        .then(|| tauri::async_runtime::spawn(crate::thumbnails::generate(plain_path.clone())));

    // A big file continues an upload of it left unfinished, under its key.
    // Never an encrypted one: its bytes are new every time.
    let key_basis = generated_key.then(|| key_basis_for(input, destination, &filename));
    let mut resumed = None;
    // A recording's session: it was made for this key basis and "Delete
    // after" folder when the recording started.
    if let (Some(session), Some(parts)) = (live.clone(), parts) {
        let fits = pinned_key.as_ref().map_or_else(
            || session.key_basis.is_some() && session.key_basis == key_basis && crate::expiry::days_in_key(&session.object_key) == input.expire_after_days(),
            |key| *key == session.object_key,
        );
        if fits && encryption.is_none() {
            resumed = Some(session);
        } else {
            multipart::abort(parts, &core.upload_sessions, &session).await;
        }
    }
    if let (true, None, Some(parts), None) = (file_size > SINGLE_UPLOAD_LIMIT, &encryption, parts, &resumed) {
        if let Some(source) = &source {
            for outdated in core.upload_sessions.outdated_for(&destination.id, source) {
                multipart::abort(parts, &core.upload_sessions, &outdated).await;
            }
        }
        let busy: Vec<String> = core.uploads.job_sessions.lock().unwrap().iter().filter(|(job, _)| *job != job_id).map(|(_, id)| id.clone()).collect();
        let candidate = Candidate {
            destination_id: &destination.id,
            bucket: &destination.bucket,
            file_size,
            source: source.as_ref(),
            sha256: hashes.as_ref().map(|hashes| hashes.sha256.as_str()),
        };
        // An exact key, or the one a copied link points at.
        let exact_key = pinned_key.clone().or_else(|| (!generated_key).then(|| object_key_for(input, destination, &filename, hashes.as_ref(), new_extension)));
        for session in core.upload_sessions.matching(&candidate, &busy) {
            match &exact_key {
                Some(key) => {
                    if resumed.is_none() && session.object_key == *key {
                        resumed = Some(session);
                    }
                }
                // A key from the template is only kept while the template,
                // the name, and the watched folder's subfolder it was made
                // from are the same (and the "Delete after" folder). One
                // made from something else would put the file where it no
                // longer belongs, so it's thrown away.
                None => {
                    let same = session.key_basis.is_some()
                        && session.key_basis == key_basis
                        && crate::expiry::days_in_key(&session.object_key) == input.expire_after_days();
                    if same && resumed.is_none() {
                        resumed = Some(session);
                    } else if !same {
                        multipart::abort(parts, &core.upload_sessions, &session).await;
                    }
                }
            }
        }
    }
    // An unfinished upload of this job that isn't the one continued now
    // (a folder's ZIP, made again) is thrown away.
    let previous = core.uploads.job_sessions.lock().unwrap().get(job_id).cloned();
    if let Some(previous) = previous.filter(|id| resumed.as_ref().is_none_or(|session| session.id != *id)) {
        core.uploads.job_sessions.lock().unwrap().remove(job_id);
        if let (Some(session), Some(parts)) = (core.upload_sessions.get(&previous), parts) {
            multipart::abort(parts, &core.upload_sessions, &session).await;
        }
    }

    let mut object_key = match (&pinned_key, &resumed) {
        (Some(key), _) => key.clone(),
        (None, Some(session)) => session.object_key.clone(),
        (None, None) => object_key_for(input, destination, &filename, hashes.as_ref(), new_extension),
    };
    // History sync's folder is never written by an upload (a path
    // template, a watched folder, the local API, the bucket browser).
    if has_keys {
        crate::bucket::check_not_sync(&object_key).map_err(Failure::refused)?;
    }
    // Until this upload ends, no other one picks its key as a free name.
    let claims = core.uploads.key_claims.of(job_id, destination);
    let is_own = has_keys && claims.claim(&object_key);
    // A converted photo going to a name picked in the bucket browser must
    // not land on another file that has its new name.
    if let (Some(original), true, None, true) = (&input.object_key, new_extension.is_some(), &resumed, has_keys) {
        if *original != object_key && (!is_own || provider.object_exists(&object_key).await.unwrap_or(false)) {
            let (folder, name) = object_key.rsplit_once('/').map_or(("", object_key.as_str()), |(folder, name)| (folder, name));
            let folder = if folder.is_empty() { String::new() } else { format!("{folder}/") };
            object_key = crate::bucket::available_key_where(&provider, name, &folder, |key| claims.claim(key)).await.map_err(|error| error.to_string())?;
        }
    }
    let content_type = match encryption {
        Some(_) => "application/octet-stream".to_string(),
        None => upload_content_type(&path, &filename),
    };
    let progress = Arc::new(Progress::default());
    // Only S3 and R2 are known to honor If-None-Match on uploads.
    let only_if_new = input.keep_existing && input.object_key.is_some() && destination.capabilities().conditional_writes;
    let sending = Sending {
        core,
        job_id,
        provider: &provider,
        destination,
        path: &path,
        content_type: &content_type,
        file_size,
        source: source.clone(),
        sha256: hashes.as_ref().map(|hashes| hashes.sha256.clone()),
        hash_ahead: hash_ahead.as_ref().map(|hash| hash.found.clone()),
        key_basis: key_basis.clone(),
        progress: progress.clone(),
        live: resumed.as_ref().is_some_and(|session| Some(&session.id) == live.as_ref().map(|live| &live.id)),
    };
    // Instant link: the link is copied now, before the bytes go, and the
    // upload is kept until they're there (docs/capture-and-instant-links.md).
    let mut early = context.early_link.clone();
    if early.is_none() && !context.fallback && has_keys && destination.capabilities().key_links && encryption.is_none() && core.settings.get().copy_link_right_away && quick_share::can_copy_early(input, context.action_id.is_some()) {
        early = Some(quick_share::copy_early_link(core, job_id, input, destination, &provider, &object_key, &filename, wants_page).await);
    }
    // Offline, the upload waits for the network right away rather than
    // after the SDK's retries.
    if !crate::win32::is_online() {
        return Err(Failure::offline());
    }
    update_job(core, job_id, |job| job.sending = Some((object_key.clone(), file_size)));

    // A key with {short} never replaces a file that has it already: a
    // taken one is made again with a new code (see `short_keys`).
    let short_key = generated_key && has_keys && output::uses_short_code(&destination.object_path_template);
    let key_filename = filename.clone();
    let short_pinned = early.as_ref().map(|early| early.object_key.clone());
    let upload = async {
        if short_key {
            let mut target = ShortUpload { sending: &sending, resumed, pinned: short_pinned, first_attempt_at: context.first_attempt_at };
            let new_key = || object_key_for(input, destination, &key_filename, hashes.as_ref(), new_extension);
            return short_keys::write_short_key(&mut target, object_key.clone(), destination.capabilities().conditional_writes, new_key).await.map(|key| (key, None));
        }
        if !sending.in_parts() {
            let mut key = object_key.clone();
            let mut taken = Vec::new();
            loop {
                match provider.upload(&path, &key, &content_type, progress.clone(), only_if_new).await {
                    Err(StorageError::AlreadyExists) if taken.len() < MAX_NAME_RETRIES => {
                        taken.push(key.clone());
                        let (folder, _) = crate::bucket::split_key(&key);
                        let name = crate::bucket::split_key(&object_key).1;
                        key = crate::bucket::available_key_where(&provider, name, folder, |key| !taken.iter().any(|taken| taken == key) && claims.claim(key)).await?;
                    }
                    // A custom uploader's link comes from its answer, as do
                    // links that aren't made from the key (Nextcloud's
                    // shares, pCloud's links) and the storage's own names
                    // for the file (`remote`).
                    result => return result.map(|result| (key, Some(result))),
                }
            }
        }
        sending.multipart(&object_key, resumed, false).await?;
        Ok((object_key.clone(), None))
    };
    tokio::pin!(upload);
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reported = 0.0;
    loop {
        tokio::select! {
            result = &mut upload => {
                let (object_key, mut answered): (String, Option<UploadResult>) = result?;
                let object_key = answered.as_ref().map_or(object_key, |answered| answered.object_key.clone());
                // A link that isn't the key's, for an upload that didn't
                // say it (a {short} key's): the storage makes one.
                if answered.is_none() && has_keys && !destination.capabilities().key_links {
                    let link = provider.link(&object_key).await?;
                    answered = Some(UploadResult { object_key: object_key.clone(), public_url: link.url, byte_size: file_size as i64, deletion_url: None, thumbnail_url: None, remote: link.remote });
                }
                let public_url = match &answered {
                    Some(answered) => answered.public_url.clone(),
                    None => output::resolve_public_url(&destination.public_base_url, &object_key),
                };
                let (link, early_attempt) = match &early {
                    // Made when the link was copied.
                    Some(early) if early.object_key == object_key => (early.link.clone(), Some(quick_share::early_attempt(early))),
                    // The key was taken after all (a {short} clash), so the
                    // copied link points elsewhere: its short link goes, and
                    // the new link is copied in its place.
                    Some(early) => {
                        quick_share::delete_unstored_short_link(early, destination);
                        (link_for(&provider, destination, &object_key, &public_url).await, None)
                    }
                    None => (link_for(&provider, destination, &object_key, &public_url).await, None),
                };
                let thumbnail = match thumbnail.take() {
                    Some(task) => task.await.ok().flatten(),
                    None => None,
                };
                let mut page = None;
                if wants_page {
                    // `link` is the page's when it was copied early.
                    // Presigned as before, never a long link: a page can't
                    // be signed again later (docs/aktar-edge.md, E3).
                    let file_link = presigned_link_for(&provider, destination, &object_key, &public_url).await;
                    let written = PageSource {
                        provider: &provider,
                        destination,
                        input,
                        object_key: &object_key,
                        file_link: &file_link,
                        size: file_size,
                        content_type: &content_type,
                        filename: &filename,
                        plain_path: &plain_path,
                        zipped,
                        thumbnail: thumbnail.as_deref(),
                        encryption: encryption.as_ref(),
                    }
                    .write(page_key.clone().unwrap_or_else(|| crate::share_page::page_key(&object_key)), &core.history)
                    .await;
                    match written {
                        Ok(written) => page = Some(written),
                        // Without its page an encrypted file can't be opened.
                        Err(error) if encryption.is_some() => {
                            if input.replacing.is_none() {
                                let _ = provider.delete(&object_key).await;
                            }
                            return Err(error.into());
                        }
                        // The file is up: its own link is copied instead.
                        Err(error) => log::warn!("Could not write the share page of {filename}: {error}"),
                    }
                }
                // Instant link: the copied link was the page's already.
                let link = match (&page, &early) {
                    (Some(_), Some(early)) if early.object_key == object_key => link,
                    (Some(page), _) => page.link.clone(),
                    (None, _) => link,
                };
                let content_hash = match hash_ahead.take() {
                    Some(hash) => hash.finish().await,
                    None => content_hash,
                };
                return Ok(Outcome {
                    input: input.clone(),
                    result: UploadResult {
                        object_key: object_key.clone(),
                        public_url,
                        byte_size: file_size as i64,
                        deletion_url: answered.as_ref().and_then(|answered| answered.deletion_url.clone()),
                        thumbnail_url: answered.as_ref().and_then(|answered| answered.thumbnail_url.clone()),
                        remote: answered.and_then(|answered| answered.remote),
                    },
                    link,
                    filename,
                    content_hash,
                    original_hash,
                    reused: None,
                    thumbnail,
                    early,
                    early_attempt,
                    page,
                    uploaded_path: plain_path.clone(),
                    sent_path: path.clone(),
                    _scratch: scratch,
                });
            }
            _ = ticker.tick() => {
                if let Some(fraction) = progress.fraction() {
                    // Whole percents are plenty, and spare the windows a
                    // refresh every tick.
                    if fraction - reported >= 0.01 {
                        reported = fraction;
                        report_progress(core, job_id, fraction);
                    }
                }
                if progress.idle_millis() > STALL_TIMEOUT_MS {
                    return Err(StorageError::Network(t!("The connection stopped responding.")).into());
                }
            }
        }
    }
}

/// Whether an upload gets a page of its own when its destination makes
/// them: not a watched folder's file, a folder's file (its folder gets a
/// gallery), a file of a drop (the drop gets one), an exact key (the
/// bucket view, the local API's prefix=), the local API's own uploads, or
/// a file collected from a request.
fn gets_own_page(input: &UploadInput) -> bool {
    input.watched.is_none()
        && input.folder_key.is_none()
        && input.group.is_none()
        && input.object_key.is_none()
        && !input.waited
        && input.request.is_none()
        && input.imported.is_none()
}

/// Whether an upload to an "Ask for a Password" destination asks: only
/// one made by hand. The rest use a key in the link.
fn asks_for_password(input: &UploadInput) -> bool {
    input.watched.is_none() && !input.waited && input.request.is_none() && input.object_key.is_none() && input.replacing.is_none()
}

/// The key for a new encrypted upload: from its password (a few seconds
/// of PBKDF2, off the async runtime's workers), else a random one.
async fn new_file_key(destination: &DestinationConfig, input: &UploadInput) -> Result<FileKey, Failure> {
    match (&destination.encryption, &input.password) {
        (Some(crate::destinations::EncryptionMode::Password), Some(Password(password))) => {
            let password = password.clone();
            Ok(tauri::async_runtime::spawn_blocking(move || FileKey::from_password(&password)).await.map_err(|error| error.to_string())?)
        }
        _ => Ok(FileKey::random()),
    }
}

/// The history entry a replace is for: the one it was started from, or the
/// newest upload to its key (the bucket view).
fn replaced_target(core: &SharedCore, replacing: &Replacing, destination: &DestinationConfig, key: Option<&str>) -> Option<UploadRecord> {
    replacing
        .record_id
        .as_deref()
        .and_then(|id| core.history.get(id))
        .or_else(|| core.history.with_object(&destination.id, key?).into_iter().next())
}

/// What a share page is written from.
struct PageSource<'a> {
    provider: &'a Backend,
    destination: &'a DestinationConfig,
    input: &'a UploadInput,
    object_key: &'a str,
    file_link: &'a str,
    /// What went up: for an encrypted file, its encrypted length.
    size: u64,
    content_type: &'a str,
    filename: &'a str,
    plain_path: &'a Path,
    zipped: bool,
    thumbnail: Option<&'a [u8]>,
    encryption: Option<&'a FileKey>,
}

impl PageSource<'_> {
    /// Writes the page at `page_key` (a plain PUT: the file's key was
    /// free, so this one is too, or it's the upload's own page).
    /// While the page's link is closed, it's rebuilt aside at
    /// `<page_key>.closed` instead (docs/share-pages.md, "Closing a page's
    /// link"); the link and the record keep `page_key`.
    async fn write(self, page_key: String, history: &crate::history::History) -> Result<SharedPage, StorageError> {
        use crate::share_page::{Encrypted, Kind, Page, PageFile};
        let destination = self.destination;
        let now = crate::util::now_millis();
        let seconds = destination.temporary_link_seconds();
        let signed = |key: String| {
            let provider = self.provider;
            async move {
                let public = output::resolve_public_url(&destination.public_base_url, &key);
                match seconds {
                    Some(seconds) => signed_or(provider, &key, seconds, public).await,
                    None => public,
                }
            }
        };
        let page_url = output::resolve_public_url(&destination.public_base_url, &page_key);
        // With comments on for new pages, in workers.dev mode, the link
        // that goes through Aktar Edge (docs/aktar-edge.md, E4).
        let page_link = match crate::edge::feedback::new_page_link(destination, &page_key, self.encryption.is_some()) {
            Some(link) => link,
            None => signed(page_key.clone()).await,
        };
        let expires = [
            self.input.expire_after_days().map(|days| crate::expiry::expires_at(now, days)),
            seconds.map(|seconds| now + seconds as i64 * 1000),
        ]
        .into_iter()
        .flatten()
        .min();
        let lang = crate::i18n::current();
        let mut page;
        match self.encryption {
            Some(key) => {
                page = Page::new(Kind::Encrypted, &lang, now);
                page.encrypted = Some(Encrypted { url: self.file_link.to_string(), size: self.size, password: key.is_password() });
            }
            None => {
                let thumb = match (destination.bucket_thumbnail_prefix(), self.thumbnail.filter(|data| crate::thumbnails::is_webp(data))) {
                    (Some(prefix), Some(_)) => match crate::thumbnails::key_for(self.object_key, &prefix) {
                        Some(key) => Some(signed(key).await),
                        None => None,
                    },
                    _ => None,
                };
                let text = (!self.zipped).then(|| crate::share_page::text_contents(self.plain_path, self.content_type)).flatten();
                page = Page::new(if text.is_some() { Kind::Text } else { Kind::File }, &lang, now);
                page.files = Some(vec![PageFile {
                    name: self.filename.to_string(),
                    url: self.file_link.to_string(),
                    size: self.size,
                    mime_type: self.content_type.to_string(),
                    og_image: crate::share_page::og_image_for(self.content_type, self.size, self.file_link, thumb.as_deref()),
                    thumb,
                    ..PageFile::default()
                }]);
                if let Some(text) = text {
                    page.text = Some(text);
                    page.syntax = Some(crate::share_page::syntax_for(self.filename).to_string());
                }
            }
        }
        page.expires = expires.map(crate::share_page::iso8601);
        let page = page.with_look(destination.page_theme.as_ref());
        let write_key = history.page_write_key(&destination.id, &page_key);
        self.provider.put_page(&write_key, crate::share_page::build_page(&page)).await?;
        crate::edge::feedback::page_written(destination, &page_key, self.encryption.is_some());
        let fragment = self.encryption.filter(|key| !key.is_password()).map(|key| format!("#k={}", key.encoded_key()));
        Ok(SharedPage {
            key: page_key,
            public_url: page_url,
            link: page_link,
            file_link: self.file_link.to_string(),
            fragment,
            encryption: self.encryption.cloned(),
        })
    }
}

/// What a job sends and where from, for its single or multipart upload.
struct Sending<'a> {
    core: &'a SharedCore,
    job_id: &'a str,
    provider: &'a Backend,
    destination: &'a DestinationConfig,
    path: &'a Path,
    content_type: &'a str,
    file_size: u64,
    source: Option<SourceFile>,
    sha256: Option<String>,
    /// Where the hash will be, when it's worked out meanwhile.
    hash_ahead: Option<Arc<OnceLock<String>>>,
    key_basis: Option<String>,
    progress: Arc<Progress>,
    /// It continues a screen recording's parts, whatever its size.
    live: bool,
}

impl Sending<'_> {
    /// Whether the file goes in parts: it's over `SINGLE_UPLOAD_LIMIT` (or
    /// a recording's parts are up already) and the storage takes
    /// multipart uploads. Otherwise it's one request.
    fn in_parts(&self) -> bool {
        (self.file_size > SINGLE_UPLOAD_LIMIT || self.live) && self.destination.capabilities().multipart
    }

    /// The provider multipart sessions go to (see `in_parts`).
    fn parts(&self) -> Result<&S3Provider, StorageError> {
        self.provider.s3_if(self.destination.capabilities().multipart).ok_or(StorageError::Unsupported)
    }

    /// Sends the file in parts to `key`: continuing `resumed` (whose key it
    /// is), or a new multipart upload. `only_if_new` as for
    /// `multipart::upload`.
    async fn multipart(&self, key: &str, resumed: Option<Session>, only_if_new: bool) -> Result<(), StorageError> {
        let parts = self.parts()?;
        let resuming = resumed.is_some();
        let session: Session = match resumed {
            Some(session) => session,
            None => {
                multipart::start(
                    parts,
                    &self.core.upload_sessions,
                    &self.destination.id,
                    &self.destination.bucket,
                    key,
                    self.content_type,
                    self.file_size,
                    self.source.clone(),
                    self.sha256.clone(),
                    self.key_basis.clone(),
                )
                .await?
            }
        };
        self.core.uploads.job_sessions.lock().unwrap().insert(self.job_id.to_string(), session.id.clone());
        // Whichever comes second, this or the hash, puts it in the session.
        if let Some(sha256) = self.hash_ahead.as_ref().and_then(|found| found.get()) {
            self.core.upload_sessions.set_sha256(&session.id, sha256);
        }
        if resuming {
            set_resuming(self.core, self.job_id);
        }
        let result = multipart::upload(
            parts,
            &self.core.upload_sessions,
            session,
            self.path,
            self.content_type,
            resuming,
            self.progress.clone(),
            only_if_new,
        )
        .await;
        // Done, or aborted because the key was taken: either way there's
        // nothing left to continue.
        if matches!(result, Ok(()) | Err(StorageError::AlreadyExists)) {
            self.core.uploads.job_sessions.lock().unwrap().remove(self.job_id);
        }
        result
    }
}

/// An upload to a key with {short}, for `short_keys::write_short_key`.
struct ShortUpload<'a> {
    sending: &'a Sending<'a>,
    /// The unfinished upload being continued, until a key is tried.
    resumed: Option<Session>,
    /// The key a copied link points at, if one was copied.
    pinned: Option<String>,
    first_attempt_at: i64,
}

impl ShortUpload<'_> {
    /// A try whose answer was lost may have written the key already: an
    /// object there, as big as this file and written since the first try
    /// (two minutes of slack for clocks), is this upload's own.
    async fn is_own_earlier_write(&self, key: &str) -> bool {
        if self.pinned.as_deref() != Some(key) {
            return false;
        }
        match self.sending.provider.object_info(key).await {
            Ok(Some(object)) => {
                object.size == self.sending.file_size as i64
                    && object.last_modified.is_some_and(|modified| modified >= self.first_attempt_at - OWN_WRITE_LEEWAY_MILLIS)
            }
            _ => false,
        }
    }
}

/// How much earlier than the first try an object may be dated and still be
/// the upload's own write.
const OWN_WRITE_LEEWAY_MILLIS: i64 = 120_000;

impl ShortKeyTarget for ShortUpload<'_> {
    async fn exists(&mut self, key: &str) -> Result<bool, StorageError> {
        if !self.sending.provider.object_exists(key).await? {
            return Ok(false);
        }
        Ok(!self.is_own_earlier_write(key).await)
    }

    async fn write(&mut self, key: &str, only_if_new: bool) -> Result<(), StorageError> {
        let sending = self.sending;
        update_job(sending.core, sending.job_id, |job| job.sending = Some((key.to_string(), sending.file_size)));
        let result = if !sending.in_parts() {
            sending.provider.upload(sending.path, key, sending.content_type, sending.progress.clone(), only_if_new).await.map(drop)
        } else {
            // A continued upload keeps its key unless that one is taken;
            // then its parts can't move, so it's thrown away and the file
            // starts over under the new key.
            let mut resumed = self.resumed.take();
            if let Some(session) = resumed.take_if(|session| session.object_key != key) {
                sending.core.uploads.job_sessions.lock().unwrap().remove(sending.job_id);
                multipart::abort(sending.parts()?, &sending.core.upload_sessions, &session).await;
            }
            sending.multipart(key, resumed, only_if_new).await
        };
        match result {
            Err(StorageError::AlreadyExists) if self.is_own_earlier_write(key).await => Ok(()),
            other => other,
        }
    }
}

/// Whether a file's hash is waited for before it's sent. `needed`: its key,
/// a watched folder or a replace goes by it. `may_be_uploaded`: an earlier
/// upload could have the same contents. `may_continue`: so could an open
/// multipart upload.
fn hash_goes_first(file_size: u64, needed: bool, may_be_uploaded: impl FnOnce() -> bool, may_continue: impl FnOnce() -> bool) -> bool {
    file_size <= HASH_FIRST_LIMIT || needed || may_be_uploaded() || (file_size > SINGLE_UPLOAD_LIMIT && may_continue())
}

/// A file as it is on disk, to tell whether it changed while it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    size: u64,
    modified: std::time::SystemTime,
    /// Another file put in its place has another one.
    created: Option<std::time::SystemTime>,
    /// Device, inode and change time.
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        size: metadata.len(),
        modified: metadata.modified().ok()?,
        created: metadata.created().ok(),
        #[cfg(unix)]
        identity: (metadata.dev(), metadata.ino(), metadata.ctime(), metadata.ctime_nsec()),
    })
}

/// The hash of a file worked out while it goes up. Dropped (the upload
/// failed or was cancelled), it stops reading.
struct HashAhead {
    path: PathBuf,
    /// The file before anything of it was read.
    stamp: Option<FileStamp>,
    /// The SHA-256, once it's known.
    found: Arc<OnceLock<String>>,
    stop: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl HashAhead {
    /// Starts hashing for `job_id`, whose multipart upload (if it has one)
    /// gets the hash too, to be recognized by after a restart.
    fn start(core: &SharedCore, job_id: &str, path: &Path) -> Self {
        let (core, job_id) = (core.clone(), job_id.to_string());
        Self::start_then(path, move |sha256| {
            let session = core.uploads.job_sessions.lock().unwrap().get(&job_id).cloned();
            if let Some(session) = session {
                core.upload_sessions.set_sha256(&session, sha256);
            }
        })
    }

    fn start_then(path: &Path, then: impl FnOnce(&str) + Send + 'static) -> Self {
        let mut hash = Self { path: path.to_path_buf(), stamp: file_stamp(path), found: Arc::default(), stop: Arc::default(), task: None };
        let (path, stamp, found, stop) = (hash.path.clone(), hash.stamp, hash.found.clone(), hash.stop.clone());
        hash.task = Some(tauri::async_runtime::spawn_blocking(move || match crate::util::content_hashes_until(&path, false, &stop) {
            Ok(hashes) if stamp.is_some() && file_stamp(&path) == stamp => {
                let _ = found.set(hashes.sha256.clone());
                then(&hashes.sha256);
            }
            Ok(_) => {}
            Err(error) if stop.load(Ordering::Relaxed) => drop(error),
            Err(error) => log::info!("Could not hash {}: {error}", path.display()),
        }));
        hash
    }

    /// The hash once the file is up, or None when it couldn't be read or
    /// isn't the file that was there at the start: a wrong hash would hand
    /// out this link for another file.
    async fn finish(mut self) -> Option<String> {
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        let sha256 = self.found.get().cloned()?;
        (file_stamp(&self.path) == self.stamp).then_some(sha256)
    }
}

impl Drop for HashAhead {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The Content-Type a file is sent with: its type, plus `; charset=utf-8`
/// for plain text, Markdown and CSV whose bytes are UTF-8 (all text Aktar
/// saves from the clipboard is), so a browser doesn't guess another charset
/// and garble "ğ" or "é". History keeps the bare type.
fn upload_content_type(path: &Path, filename: &str) -> String {
    const CHARSET_TYPES: [&str; 4] = ["text/plain", "text/markdown", "text/x-markdown", "text/csv"];
    const MAX_CHARSET_CHECK_BYTES: u64 = 16 * 1024 * 1024;
    let content_type = output::content_type(filename);
    if !CHARSET_TYPES.contains(&content_type.as_str()) {
        return content_type;
    }
    let size = std::fs::metadata(path).map(|metadata| metadata.len()).unwrap_or(0);
    if size == 0 || size > MAX_CHARSET_CHECK_BYTES {
        return content_type;
    }
    match std::fs::read(path) {
        Ok(data) if std::str::from_utf8(&data).is_ok() => format!("{content_type}; charset=utf-8"),
        _ => content_type,
    }
}

/// Where the file goes: the exact key it was given (a folder's file, the
/// bucket browser), or one from the destination's path template, in its
/// `tmp/{N}d/` folder when it expires. A converted photo's key gets the
/// new extension.
fn object_key_for(
    input: &UploadInput,
    destination: &DestinationConfig,
    filename: &str,
    hashes: Option<&ContentHashes>,
    new_extension: Option<&str>,
) -> String {
    if let Some(key) = &input.object_key {
        return with_extension(key, new_extension);
    }
    let key = match &input.folder_key {
        Some(key) => with_extension(key, new_extension),
        None => match &input.watched {
            Some(source) => output::generate_key_in(&destination.object_path_template, filename, hashes, &source.key_place),
            None => output::generate_key(&destination.object_path_template, filename, hashes),
        },
    };
    match input.expire_after_days() {
        Some(days) => crate::expiry::expiring_key(&key, days),
        None => key,
    }
}

/// What a key from the destination's path template is made from, for
/// telling whether an unfinished upload's key still fits: the template,
/// the name the file goes by (after any format change), and a watched
/// folder's subfolder.
fn key_basis_for(input: &UploadInput, destination: &DestinationConfig, filename: &str) -> String {
    let subpath = input.watched.as_ref().map_or("", |source| source.key_place.subpath.as_str());
    multipart::key_basis(&destination.object_path_template, filename, subpath)
}

/// `key` with its last component's extension swapped for `extension`.
fn with_extension(key: &str, extension: Option<&str>) -> String {
    let Some(extension) = extension else { return key.to_string() };
    let (folder, name) = match key.rfind('/') {
        Some(slash) => key.split_at(slash + 1),
        None => ("", key),
    };
    format!("{folder}{}", image_processing::renamed(name, extension))
}

/// The link to copy: the public URL, or a fresh temporary link when the
/// destination is set to one. Signing happens locally, so it only fails on
/// a broken endpoint, where the public URL is the better fallback.
async fn link_for(provider: &Backend, destination: &DestinationConfig, object_key: &str, public_url: &str) -> String {
    // A long link through Aktar Edge (docs/aktar-edge.md, E3), made on
    // this PC, when the destination is set to 30 days or 1 year.
    if let Some((link, _)) = crate::edge::long_link_for(destination, object_key) {
        return link;
    }
    presigned_link_for(provider, destination, object_key, public_url).await
}

/// `link_for` without Aktar Edge's long links: what a share page puts in.
async fn presigned_link_for(provider: &Backend, destination: &DestinationConfig, object_key: &str, public_url: &str) -> String {
    match destination.temporary_link_seconds() {
        Some(seconds) => signed_or(provider, object_key, seconds, public_url.to_string()).await,
        None => public_url.to_string(),
    }
}

/// A temporary link valid `seconds` to `key`, or `public` when it can't be
/// made. Callers only ask when the destination is set to temporary links
/// (`DestinationConfig::temporary_link_seconds`), which only S3 makes.
pub(crate) async fn signed_or(provider: &Backend, key: &str, seconds: u64, public: String) -> String {
    match provider.as_s3() {
        Some(s3) => s3.temporary_url(key, seconds).await.unwrap_or(public),
        None => public,
    }
}

/// How much later than its history record an uploaded object may be dated
/// and still be that upload: clocks differ, and a multipart upload's object
/// is dated when it's put together at the end.
const REUSE_DATE_LEEWAY_MILLIS: i64 = 5 * 60_000;

/// An earlier upload of the same bytes to this destination that's still
/// in the bucket, unchanged, and expires like this one would: neither ever
/// does, or both are in the same `tmp/{N}d/` folder and it hasn't yet.
/// None when the bucket can't be asked: then the file is just uploaded.
async fn earlier_upload(
    core: &SharedCore,
    provider: &Backend,
    destination: &DestinationConfig,
    input: &UploadInput,
    sha256: &str,
) -> Option<UploadRecord> {
    let now = crate::util::now_millis();
    for record in core.history.with_content(&destination.id, sha256) {
        // A closed link isn't handed out again.
        if record.share_page_closed || !expires_alike(&record, input.expire_after_days(), now) {
            continue;
        }
        // A custom uploader's server can't be asked: history is trusted
        // (a file deleted from Aktar has no record any more).
        if !destination.capabilities().keys {
            return Some(record);
        }
        // Something else went to its key since ({filename} paths): the
        // link serves that now.
        if overwritten_later(&record, &core.history.with_object(&destination.id, &record.object_key)) {
            continue;
        }
        match provider.object_info(&record.object_key).await {
            Ok(Some(object)) if object_is_the_upload(&record, &object) => return Some(record),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Whether a later upload to the record's key (`at_key`, all uploads to
/// it) had other contents, or ones that weren't recorded.
fn overwritten_later(record: &UploadRecord, at_key: &[UploadRecord]) -> bool {
    at_key.iter().any(|other| {
        other.id != record.id
            && other.last_write() > record.last_write()
            && (other.content_hash.is_none() || other.content_hash != record.content_hash)
    })
}

/// Whether the object in the bucket is still the one the record uploaded:
/// the same size, and not written after it (anything written by other
/// means since would be).
fn object_is_the_upload(record: &UploadRecord, object: &BucketObject) -> bool {
    // A file replaced in place was written again then.
    let written = record.last_write();
    object.size == record.byte_size && object.last_modified.is_some_and(|modified| modified <= written + REUSE_DATE_LEEWAY_MILLIS)
}

fn expires_alike(record: &UploadRecord, days: Option<u32>, now: i64) -> bool {
    let record_days = crate::expiry::days_in_key(&record.object_key);
    match days {
        None => record.expires_at.is_none() && record_days.is_none(),
        Some(days) => record_days == Some(days) && record.expires_at.is_some_and(|at| at > now),
    }
}

fn set_resuming(core: &SharedCore, job_id: &str) {
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        let Some(job) = jobs.iter_mut().find(|job| job.id == job_id) else { return };
        let JobState::Uploading { progress, .. } = job.state else { return };
        job.state = JobState::Uploading { progress, resuming: true };
        job.sender.send_replace(job.state.clone());
    }
    core.notify(events::JOBS_CHANGED);
}

fn report_progress(core: &SharedCore, job_id: &str, fraction: f64) {
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        let Some(job) = jobs.iter_mut().find(|job| job.id == job_id) else { return };
        let JobState::Uploading { resuming, .. } = job.state else { return };
        job.state = JobState::Uploading { progress: fraction, resuming };
        job.sender.send_replace(job.state.clone());
    }
    core.tell_progress();
}

/// "Converting..." with a percentage while a video is re-encoded, and back
/// to uploading (`None`) when it's done. The job keeps running.
fn set_converting(core: &SharedCore, job_id: &str, progress: Option<f64>, gif: bool) {
    {
        let mut jobs = core.uploads.jobs.lock().unwrap();
        let Some(job) = jobs.iter_mut().find(|job| job.id == job_id) else { return };
        if let (Some(progress), JobState::Converting { progress: shown, gif: same }) = (progress, &job.state) {
            // Told at most every whole percent.
            if *same == gif && progress < 1.0 && progress - shown < 0.01 && progress >= *shown {
                return;
            }
        }
        job.state = match (progress, &job.state) {
            (Some(progress), JobState::Uploading { .. } | JobState::Converting { .. }) => JobState::Converting { progress, gif },
            (None, JobState::Converting { .. }) => JobState::Uploading { progress: 0.0, resuming: false },
            _ => return,
        };
        job.sender.send_replace(job.state.clone());
    }
    core.tell_progress();
}

fn set_state(core: &SharedCore, job_id: &str, state: JobState) {
    let mut jobs = core.uploads.jobs.lock().unwrap();
    if let Some(index) = jobs.iter().position(|job| job.id == job_id) {
        jobs[index].sender.send_replace(state.clone());
        if state.is_finished_for_good() {
            jobs.remove(index);
        } else {
            jobs[index].state = state;
            jobs[index].task = None;
        }
    }
}

/// History keeps the public URL; `outcome.link` is what's copied. An
/// earlier upload whose link is reused stays the one history entry.
async fn finish(core: &SharedCore, job_id: &str, destination: &DestinationConfig, outcome: Outcome) {
    let Outcome { input, result, link, filename, content_hash, original_hash, reused, thumbnail, early, early_attempt, page, uploaded_path, sent_path, _scratch } = outcome;
    let fallback = core.uploads.jobs.lock().unwrap().iter().find(|job| job.id == job_id).and_then(|job| job.fallback.clone());
    let input = &input;
    let was_reused = reused.is_some();
    let replaced = input.replacing.is_some();
    let encrypted = page.as_ref().is_some_and(|page| page.encryption.is_some());
    let has_bucket_thumbnail = thumbnail.as_deref().is_some_and(crate::thumbnails::is_webp);
    // With a page, its link is what's shortened (never the key with it).
    let public_link = page.as_ref().map_or(result.public_url.as_str(), |page| page.public_url.as_str()).to_string();
    let shortening = match early_attempt {
        Some(attempt) => attempt,
        None => shorten(core, input, destination, &link, &public_link, reused.as_ref()).await,
    };
    let encryption_stored = page.as_ref().and_then(|page| page.encryption.as_ref()).map(|key| (key.encoded_key(), key.encoded_salt()));
    let encryption_ref = encryption_stored.as_ref().map(|(key, salt)| (key.as_str(), salt.as_deref()));
    let request_source = input
        .request
        .as_ref()
        .map(|request| (format!("request:{}", request.request_id), request.title.clone()))
        .or_else(|| input.imported.as_ref().map(|imported| (imported.source.clone(), imported.name.clone())));
    let record = match reused {
        Some(record) => Some(record),
        None if replaced => {
            let record = replaced_record(core, input, destination, &result, &filename, content_hash.as_deref());
            if let Some(record) = &record {
                core.history.thumbnails.remove(&record.id);
                match &thumbnail {
                    Some(data) => core.history.thumbnails.store(&record.id, data),
                    None if destination.thumbnail_mode() != ThumbnailMode::Off => core.history.thumbnails.mark_unavailable(&record.id),
                    None => {}
                }
            }
            // The bucket view's thumbnail of the old file, and the bucket's.
            crate::thumbnails::remote::forget(core, &destination.id, &result.object_key);
            if !encrypted {
                tauri::async_runtime::spawn(update_bucket_thumbnails(core.clone(), destination.clone(), result.object_key.clone(), thumbnail));
            }
            crate::cloudflare::purge_in_background(core, destination, &result.public_url);
            // The page was written again too.
            if let Some(page) = &page {
                crate::cloudflare::purge_in_background(core, destination, &page.public_url);
            }
            // Then the copies, at their keys.
            if let Some(record) = &record {
                crate::mirrors::replace(core, &record.id, &sent_path);
            }
            record
        }
        None => {
            let mime_type = output::content_type(&filename);
            let record = core.history.insert(NewRecord {
                local_filename: &filename,
                object_key: &result.object_key,
                public_url: &result.public_url,
                destination,
                mime_type: &mime_type,
                byte_size: result.byte_size,
                expire_after_days: input.expire_after_days(),
                content_hash: content_hash.as_deref(),
                watched_folder: input.watched.as_ref().map(|source| (source.folder_id.as_str(), source.folder_name.as_str())),
                source: request_source.as_ref().map(|(source, name)| (source.as_str(), name.as_str())),
                request_note: input.request.as_ref().and_then(|request| request.note.as_deref()),
                created_at: input.imported.as_ref().and_then(|imported| imported.created_at),
                share_page_key: page.as_ref().map(|page| page.key.as_str()),
                encryption: encryption_ref,
            });
            let mut record = record;
            core.history.set_http_links(&mut record, result.deletion_url.as_deref(), result.thumbnail_url.as_deref());
            core.history.set_remote(&mut record, result.remote.as_ref());
            match &thumbnail {
                Some(data) => core.history.thumbnails.store(&record.id, data),
                // Nothing could be made from the file itself; downloading
                // it again later wouldn't do better.
                None if destination.thumbnail_mode() != ThumbnailMode::Off => core.history.thumbnails.mark_unavailable(&record.id),
                None => {}
            }
            // An encrypted file's thumbnail never goes to the bucket.
            if !encrypted {
                tauri::async_runtime::spawn(update_bucket_thumbnails(core.clone(), destination.clone(), result.object_key.clone(), thumbnail));
            }
            if let Some(capture_id) = &input.capture_id {
                core.history.set_capture_id(&record.id, Some(capture_id));
                record.capture_id = Some(capture_id.clone());
                // The capture is uploaded now: the quick access card's
                // Upload becomes Copy Link, Recent Captures get their mark.
                crate::captures::changed(core);
            }
            if let Some(state) = &fallback {
                core.history.set_fallback_from(&record.id, Some(&state.primary.name));
                record.fallback_from = Some(state.primary.name.clone());
            }
            // The copies (docs/mirror-destinations.md): the primary's
            // mirrors, less the fallback that took it. They run in the
            // background and never hold the upload up.
            let all = core.destinations.all();
            let mirrors = match &fallback {
                Some(state) => state.primary.mirror_destinations(&all, Some(&destination.id)),
                None => destination.mirror_destinations(&all, None),
            };
            if !mirrors.is_empty() {
                let source = if input.object_key.is_some() || input.folder_key.is_some() || encrypted {
                    crate::mirrors::KeySource::Same(result.object_key.clone())
                } else {
                    crate::mirrors::KeySource::Template
                };
                crate::mirrors::start(core, &record, &mirrors, &source, &sent_path);
                record = core.history.get(&record.id).unwrap_or(record);
            }
            Some(record)
        }
    };
    // A custom uploader's upload can only be taken back through its
    // deletion link (docs/custom-uploaders.md).
    let can_take_back = record.as_ref().is_some_and(|record| destination.can_delete(record.deletion_url.is_some(), record.remote.as_ref()));
    // The text index reads a new upload's (or a replaced file's) bytes
    // (docs/library.md, part 5); a reused link uploaded nothing.
    if let Some(record) = record.as_ref().filter(|_| !was_reused) {
        crate::library::text_index::stage_upload(core, record, &uploaded_path);
        // Captions made on this PC for a video or audio file
        // (docs/local-transcripts.md); a replaced one is transcribed again.
        if !encrypted && input.request.is_none() {
            crate::transcripts::after_upload(core, record, &uploaded_path, input.replacing.is_some());
        }
    }
    let record_id = record.map(|record| record.id).unwrap_or_default();
    // Moved here from another destination: the original goes now that its
    // file is in its new place.
    if let Some(original) = input.moving_from.clone().filter(|original| !record_id.is_empty() && *original != record_id) {
        let core = core.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(error) = delete_remote_with_copies(&core, &original, false).await {
                log::warn!("Could not delete the moved file's original: {error}");
            }
            core.notify(events::HISTORY_CHANGED);
        });
    }
    // For Undo: the history entry this upload made (not a reused or
    // replaced one). It's done, so it leaves the outbox.
    let (action_id, in_outbox, link_changed) = core
        .uploads
        .jobs
        .lock()
        .unwrap()
        .iter()
        .find(|job| job.id == job_id)
        .map(|job| (job.action_id.clone(), job.in_outbox, job.link_changed))
        .unwrap_or_default();
    if let Some(action_id) = &action_id {
        if was_reused {
            quick_share::note_reused(core, action_id, &filename);
        } else if !replaced && !record_id.is_empty() && can_take_back && input.moving_from.is_none() {
            quick_share::note_record(core, action_id, &record_id);
        }
    }
    if in_outbox || early.is_some() || fallback.as_ref().is_some_and(|state| state.primary_early.is_some()) {
        core.outbox.remove(job_id);
    }
    // The primary's copied link is no more: its short link goes.
    if let Some((primary_early, state)) = fallback.as_ref().and_then(|state| state.primary_early.as_ref().map(|early| (early, state))) {
        quick_share::delete_unstored_short_link(primary_early, &state.primary);
    }
    let (short_url, short_failure) = short_link_for(core, shortening, &record_id, &link, &public_link);
    if let Some(reason) = &short_failure {
        crate::short_links::notify_failed(core, &filename, reason, &record_id);
    }
    // A watched folder's own hooks run for its files; a reused link isn't
    // an upload at all.
    if input.watched.is_none() && !was_reused {
        let event = if replaced { crate::destination_hooks::Event::Replaced } else { crate::destination_hooks::Event::Uploaded };
        let active = crate::short_links::active(core, &record_id).map(|link| link.short_url);
        let payload = crate::destination_hooks::payload(
            event,
            destination,
            &input.path,
            &filename,
            result.byte_size,
            &result.object_key,
            &result.public_url,
            active.as_deref(),
        );
        crate::destination_hooks::run(core, destination, payload);
    }
    // A file from a folder waits for the rest of it: the links are copied
    // together, with one notification, once the last is done.
    // Noted before the job counts as done: another file finishing at the same
    // moment would else close the group without this one.
    let is_quiet = input.watched.is_some() || input.request.is_some() || input.imported.is_some();
    let grouped = input.group.as_ref().filter(|_| !is_quiet).is_some_and(|group| {
        let text = copy_text(core, destination, &link, page.as_ref(), short_url.as_deref(), &filename, copied_link_for(input, destination));
        let gallery = (destination.share_page() && destination.encryption.is_none() && !was_reused && !record_id.is_empty()).then(|| GalleryFile {
            destination: destination.clone(),
            record_id: record_id.clone(),
            object_key: result.object_key.clone(),
            public_url: result.public_url.clone(),
            filename: filename.clone(),
            size: result.byte_size.max(0) as u64,
            mime_type: upload_content_type(&input.path, &filename),
            thumb_key: destination
                .bucket_thumbnail_prefix()
                .filter(|_| has_bucket_thumbnail)
                .and_then(|prefix| crate::thumbnails::key_for(&result.object_key, &prefix)),
        });
        let mut groups = core.uploads.open_groups.lock().unwrap();
        let links = groups.get_mut(&group.id);
        let open = links.is_some();
        if let Some(links) = links {
            links.insert(group.index, GroupEntry { text, url: link.clone(), gallery });
        }
        open
    });

    drop(_scratch);
    input.remove_if_temporary();

    set_state(
        core,
        job_id,
        JobState::Succeeded {
            public_url: result.public_url.clone(),
            record_id: record_id.clone(),
            reused: was_reused,
            short_link_error: short_failure.clone(),
        },
    );
    core.notify(events::HISTORY_CHANGED);

    if !was_reused {
        core.emit(
            events::UPLOAD_SUCCEEDED,
            UploadSucceeded {
                destination_id: destination.id.clone(),
                object_key: result.object_key.clone(),
                byte_size: result.byte_size,
            },
        );
    }

    // A watched folder copies and notifies as it's set to, once the
    // original is taken care of, and never closes the panel. One that
    // replaced its upload so the link stays clears the link from the cache.
    if let Some(source) = &input.watched {
        if input.object_key.is_some() && !was_reused {
            crate::cloudflare::purge_in_background(core, destination, &result.public_url);
        }
        let uploaded = crate::watched::engine::Uploaded {
            object_key: result.object_key.clone(),
            url: result.public_url.clone(),
            link: copy_text(core, destination, &link, page.as_ref(), short_url.as_deref(), &filename, CopiedLink::Best),
            filename: filename.clone(),
            destination_id: destination.id.clone(),
            reused: was_reused,
            byte_size: result.byte_size,
            content_hash: original_hash,
            short_url: short_url.clone(),
        };
        crate::watched::upload_succeeded(core, source, destination, uploaded).await;
        drain(core);
        return;
    }

    // A file someone sent through a request (or imported from another
    // service) is collected quietly: no link is copied, nothing is pasted
    // or announced.
    if input.request.is_some() || input.imported.is_some() {
        drain(core);
        return;
    }

    if let (true, Some(group)) = (grouped, &input.group) {
        finish_group_if_done(core, group, action_id.as_deref());
    } else {
        let settings = core.settings.get();
        let text = copy_text(core, destination, &link, page.as_ref(), short_url.as_deref(), &filename, copied_link_for(input, destination));
        match &early {
            // The key changed after the link was copied: the new one takes
            // its place, if the clipboard still holds it.
            Some(early) if early.object_key != result.object_key => {
                if quick_share::clipboard_still_holds(core, action_id.as_deref(), &early.copied_text) {
                    quick_share::copy_link(core, action_id.as_deref(), &text);
                }
                show_notification(core, &filename, &t!("The link changed while uploading. The new link is copied; the one copied before doesn’t work."));
            }
            // Copied before the bytes went.
            Some(_) => {}
            None => match fallback.as_ref().and_then(|state| state.primary_early.as_ref()) {
                // The primary's link was copied already: the fallback's
                // takes its place only while the clipboard still holds it.
                Some(primary_early) => {
                    if quick_share::clipboard_still_holds(core, action_id.as_deref(), &primary_early.copied_text) {
                        quick_share::copy_link(core, action_id.as_deref(), &text);
                    }
                }
                None => quick_share::copy_link(core, action_id.as_deref(), &text),
            },
        }
        // Retry dropped the link copied before: the new one is copied now
        // (or was, right away).
        if link_changed && early.as_ref().is_none_or(|early| early.object_key == result.object_key) {
            show_notification(core, &filename, &t!("The destination changed, so the link changed too. The new link is copied."));
        }
        if let Some(state) = &fallback {
            // Always said: the link is another destination's.
            quick_share::notify(core, job_id, action_id.as_deref(), Some(&record_id), &t!("Uploaded"), &[&t!("Uploaded to {0} because {1} failed: {2}", destination.name, state.primary.name, state.error)]);
        } else if settings.show_notification && short_failure.is_none() {
            if replaced {
                show_notification(core, &t!("Replaced"), &t!("{0} keeps its link.", filename));
            } else if was_reused {
                quick_share::notify(core, job_id, action_id.as_deref(), None, &filename, &[&t!("Already uploaded - copied the existing link")]);
            } else {
                let expiry = input.expire_after_days().map(deletes_in).unwrap_or_default();
                quick_share::notify(core, job_id, action_id.as_deref(), Some(&record_id), &t!("Uploaded"), &[&filename, &expiry]);
            }
        } else {
            // A "still uploading" notice would be out of date now.
            quick_share::remove_notification(core, job_id);
        }
        if early.is_none() {
            close_panel_if_wanted(core);
        }
        if let Some(action_id) = &action_id {
            quick_share::extend_undo(core, action_id);
        }
    }
    drain(core);
}

/// The history entry a replaced file updates: the one it was started from,
/// or (from the bucket view) the newest upload to that key. A file never
/// uploaded with Aktar gets a new entry, marked as replaced.
fn replaced_record(
    core: &SharedCore,
    input: &UploadInput,
    destination: &DestinationConfig,
    result: &UploadResult,
    filename: &str,
    content_hash: Option<&str>,
) -> Option<UploadRecord> {
    let target = input
        .replacing
        .as_ref()
        .and_then(|replacing| replacing.record_id.as_deref())
        .and_then(|id| core.history.get(id))
        .or_else(|| core.history.with_object(&destination.id, &result.object_key).into_iter().next());
    let mime_type = output::content_type(filename);
    let target = match target {
        Some(target) => target,
        None => core.history.insert(NewRecord {
            local_filename: filename,
            object_key: &result.object_key,
            public_url: &result.public_url,
            destination,
            mime_type: &mime_type,
            byte_size: result.byte_size,
            expire_after_days: input.expire_after_days(),
            content_hash,
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        }),
    };
    let mut replaced = core.history.replaced(
        &target.id,
        Replacement { byte_size: result.byte_size, content_hash, mime_type: &mime_type, expire_after_days: input.expire_after_days() },
    )?;
    // GitHub's new blob, pCloud's new file: what the storage calls it now.
    if result.remote.is_some() {
        core.history.set_remote(&mut replaced, result.remote.as_ref());
    }
    if !destination.capabilities().key_links && !result.public_url.is_empty() && result.public_url != replaced.public_url {
        core.history.set_public_url(&mut replaced, &result.public_url);
    }
    Some(replaced)
}

/// After an upload: its thumbnail goes to the bucket when the destination
/// keeps them there. Any other thumbnail at that key (in another profile's
/// folder on this bucket, or one that couldn't be replaced) belongs to a
/// file that was there before, so it goes.
async fn update_bucket_thumbnails(core: SharedCore, destination: DestinationConfig, object_key: String, thumbnail: Option<Vec<u8>>) {
    if !destination.capabilities().bucket_thumbnails {
        return;
    }
    let mut stale = crate::thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    if stale.is_empty() {
        return;
    }
    let Ok(credentials) = credentials::load(&destination.id) else { return };
    let Ok(storage) = crate::storage::backend(&destination, &credentials) else { return };
    if let (Some(prefix), Some(data)) = (destination.bucket_thumbnail_prefix(), thumbnail.filter(|data| crate::thumbnails::is_webp(data))) {
        if crate::thumbnails::bucket::save(&storage, data, &object_key, &prefix).await.is_ok() {
            stale.retain(|other| *other != prefix);
        }
    }
    if let Err(error) = crate::thumbnails::bucket::delete(&storage, &object_key, &stale).await {
        log::debug!("Could not delete old thumbnails of {object_key}: {error}");
    }
}

/// What's copied for a finished upload: `format_link`, or with a share page
/// (docs/share-pages.md): URL is the page link; Markdown and HTML embed
/// images, videos and audio from the file's own link and link everything
/// else to the page; a custom template's {url} is the page and {file} the
/// file. An encrypted upload's link is never formatted, and its key goes
/// after the short link (the shortener never sees it).
///
/// `copied` picks which of the links that is (`copied_link`); an encrypted
/// file only opens through its page, so that's always the one.
pub(crate) fn copy_text(
    core: &SharedCore,
    destination: &DestinationConfig,
    link: &str,
    page: Option<&SharedPage>,
    short_url: Option<&str>,
    filename: &str,
    copied: CopiedLink,
) -> String {
    let Some(page) = page else {
        let (link, short_url, _) = copied.choose(link, short_url, None);
        return format_link(core, destination, link, short_url, filename);
    };
    if page.encryption.is_some() {
        let link = if copied.shortens() { short_url.unwrap_or(link) } else { link };
        return format!("{link}{}", page.fragment.as_deref().unwrap_or_default());
    }
    let settings = core.settings.get();
    let mode = destination.output_mode.unwrap_or(settings.output_mode);
    let (link, short_url, file_link) = copied.choose(link, short_url, Some(&page.file_link));
    shared_text(mode, link, short_url, file_link.unwrap_or(link), filename, &settings.custom_template)
}

/// The link an upload copies: its own choice (Shift), else its
/// destination's.
pub(crate) fn copied_link_for(input: &UploadInput, destination: &DestinationConfig) -> CopiedLink {
    input.copied_link.or(destination.copied_link).unwrap_or_default()
}

fn shared_text(mode: output::OutputMode, page_link: &str, short_url: Option<&str>, file_link: &str, filename: &str, custom_template: &str) -> String {
    use output::OutputMode;
    let media = crate::share_page::is_media(&output::content_type(filename));
    match mode {
        OutputMode::Markdown | OutputMode::Html if media => output::format(file_link, None, mode, filename, custom_template),
        _ => output::format_with_file(page_link, short_url, mode, filename, custom_template, file_link),
    }
}

/// What's copied for `link` (with its short link, when there's one): as the
/// destination says, or Settings > Output.
pub(crate) fn format_link(core: &SharedCore, destination: &DestinationConfig, link: &str, short_url: Option<&str>, filename: &str) -> String {
    let settings = core.settings.get();
    let mode = destination.output_mode.unwrap_or(settings.output_mode);
    output::format(link, short_url, mode, filename, &settings.custom_template)
}

/// The short link for a finished upload, made before anything is copied
/// (docs/short-links.md, rules 2, 6, 8, 9 and 11). A replace keeps the key,
/// so its short link stays as it is; a reused upload's active short link is
/// reused (one for a fresh temporary link is new); a file of a folder
/// uploaded with its structure isn't shortened on its own; `short=0` from
/// the local API makes none.
async fn shorten(
    core: &SharedCore,
    input: &UploadInput,
    destination: &DestinationConfig,
    link: &str,
    public_link: &str,
    reused: Option<&UploadRecord>,
) -> crate::short_links::Attempt {
    use crate::short_links::{rules::Shortening, Attempt};
    let now = crate::util::now_millis();
    // `link` differs from its public URL (the file's, or its page's) only
    // when it's a temporary link.
    let link_seconds = match crate::edge::link_days(destination) {
        Some(days) if crate::edge::is_long_link(destination, link) => Some(u64::from(days) * 86_400),
        _ => destination.temporary_link_seconds(),
    };
    let temporary_expires_at = link_seconds.filter(|_| link != public_link).map(|seconds| now + seconds as i64 * 1000);
    if input.replacing.is_some() || input.short_link == Some(false) {
        return Attempt::Skipped;
    }
    let upload_expires_at = match reused {
        Some(record) => {
            if temporary_expires_at.is_none() && crate::short_links::active(core, &record.id).is_some() {
                return Attempt::Skipped;
            }
            record.expires_at
        }
        None => input.expire_after_days().map(|days| now + days as i64 * 86_400_000),
    };
    let shortening = Shortening {
        temporary_expires_at,
        upload_expires_at,
        is_folder_file: input.folder_key.is_some(),
        explicit: input.short_link == Some(true),
    };
    crate::short_links::shorten(destination, link, shortening).await
}

/// The short link to copy for an upload, from what `shorten` did: the one
/// it made (now stored), or, when it skipped and `link` is the public URL,
/// the upload's active one (a replace, a reused link). The failure message
/// when it couldn't be made.
fn short_link_for(
    core: &SharedCore,
    shortening: crate::short_links::Attempt,
    record_id: &str,
    link: &str,
    public_url: &str,
) -> (Option<String>, Option<String>) {
    use crate::short_links::Attempt;
    match shortening {
        Attempt::Created(pending) if !record_id.is_empty() => (Some(crate::short_links::store(core, pending, record_id).short_url), None),
        Attempt::Created(pending) => (Some(pending.created.short_url), None),
        Attempt::Failed(message) => (None, Some(message)),
        Attempt::Skipped if link == public_url => (crate::short_links::active(core, record_id).map(|link| link.short_url), None),
        Attempt::Skipped => (None, None),
    }
}

pub(crate) fn close_panel_if_wanted(core: &SharedCore) {
    if core.settings.get().close_panel_after_upload {
        crate::panel::hide(&core.app);
    }
}

/// Once none of a folder's files is waiting or uploading, copies the links
/// of the ones that made it, one per line and in folder order. Failed
/// files have their own notifications and can still be retried; a retry
/// then copies just its own link.
fn finish_group_if_done(core: &SharedCore, group: &UploadGroup, action_id: Option<&str>) {
    let still_going = core.uploads.jobs.lock().unwrap().iter().any(|job| {
        job.input.group.as_ref().is_some_and(|other| other.id == group.id)
            && matches!(job.state, JobState::Waiting | JobState::Uploading { .. } | JobState::Converting { .. })
    });
    if still_going {
        return;
    }
    let Some(links) = core.uploads.open_groups.lock().unwrap().remove(&group.id) else { return };
    // Undo is taking the files back: nothing to copy or announce.
    if links.is_empty() || quick_share::is_undone(core, action_id) {
        return;
    }
    // A guide (step capture): a numbered gallery, else its links.
    if let Some(guide) = group.steps.clone() {
        finish_steps(core, group, action_id, links, guide);
        return;
    }
    // Several files to one destination with share pages: one gallery page,
    // and its link (docs/share-pages.md, part 2). Written off this thread.
    if gallery_files(&links).is_some() {
        let (core, group, action_id) = (core.clone(), group.clone(), action_id.map(str::to_string));
        tauri::async_runtime::spawn(async move {
            let (links, making) = begin_page(&core, links, gallery_files).await;
            if links.is_empty() {
                return;
            }
            let files = gallery_files(&links);
            let texts: Vec<String> = links.into_values().map(|entry| entry.text).collect();
            let text = match files.zip(making) {
                Some((files, making)) => write_gallery(&core, &files, making).await.unwrap_or_else(|error| {
                    log::warn!("Could not write the gallery page: {error}");
                    texts.join("\n")
                }),
                None => texts.join("\n"),
            };
            // Undo came meanwhile, and takes the page along.
            if !quick_share::is_undone(&core, action_id.as_deref()) {
                copy_group_links(&core, &group, action_id.as_deref(), text, texts.len());
            }
        });
        return;
    }
    let copied: Vec<String> = links.into_values().map(|entry| entry.text).collect();
    let count = copied.len();
    copy_group_links(core, group, action_id, copied.join("\n"), count);
}

/// The gallery's files, when the group makes one: two or more files, all
/// to one destination with share pages.
fn gallery_files(links: &GroupLinks) -> Option<Vec<GalleryFile>> {
    let files = page_files(links)?;
    let first = files.first()?;
    (files.len() > 1 && files.iter().all(|file| file.destination.id == first.destination.id)).then_some(files)
}

/// The files for a page, when all of them can be on one.
fn page_files(links: &GroupLinks) -> Option<Vec<GalleryFile>> {
    links.values().map(|entry| entry.gallery.clone()).collect()
}

/// What a group left, without the files deleted since, and the page for
/// the ones `files_of` picks, begun next to the first of them. One deleted
/// from then on comes off the page once it's written.
async fn begin_page(core: &SharedCore, links: GroupLinks, files_of: fn(&GroupLinks) -> Option<Vec<GalleryFile>>) -> (GroupLinks, Option<Making>) {
    let links = without_deleted(core, links).await;
    let files = files_of(&links).unwrap_or_default();
    let Some(first) = files.first() else { return (links, None) };
    let page = GalleryId { destination_id: first.destination.id.clone(), page_key: crate::share_page::gallery_key(&first.object_key) };
    let making = core.galleries.making(page, files.iter().map(|file| file.record_id.clone())).await;
    // Again, for a delete that was over before the page was begun.
    (without_deleted(core, links).await, Some(making))
}

/// Without the files deleted while the rest of the group was still going,
/// as if they hadn't made it.
async fn without_deleted(core: &SharedCore, links: GroupLinks) -> GroupLinks {
    let mut left = GroupLinks::new();
    for (index, entry) in links {
        let is_deleted = match &entry.gallery {
            Some(file) => gallery_keeper::is_deleted(core, &file.destination, &file.record_id, &file.object_key).await,
            None => false,
        };
        if !is_deleted {
            left.insert(index, entry);
        }
    }
    left
}

/// Step capture's Finish (docs/capture-editor.md, "Step capture"): the
/// steps that made it as one numbered gallery with the guide's title and
/// captions (also for one step), its link or the guide's Markdown copied.
/// On a destination without share pages, the links (or the Markdown
/// without a page link) are copied together, and the notification says so.
fn finish_steps(core: &SharedCore, group: &UploadGroup, action_id: Option<&str>, links: GroupLinks, guide: std::sync::Arc<crate::captures::steps::StepsGuide>) {
    let (core, group, action_id) = (core.clone(), group.clone(), action_id.map(str::to_string));
    tauri::async_runtime::spawn(async move {
        let (links, making) = begin_page(&core, links, page_files).await;
        if links.is_empty() {
            return;
        }
        let positions: Vec<usize> = links.keys().copied().collect();
        let urls: Vec<(usize, String)> = links.iter().map(|(index, entry)| (*index, entry.url.clone())).collect();
        let texts: Vec<String> = links.values().map(|entry| entry.text.clone()).collect();
        let (text, note) = match page_files(&links).zip(making) {
            Some((files, making)) => match write_steps_gallery(&core, &files, making, &positions, &guide).await {
                Ok((page_link, file_links)) => {
                    let text = if guide.copy_markdown {
                        guide.markdown(Some(&page_link), &positions.iter().copied().zip(file_links).collect::<Vec<_>>())
                    } else {
                        let first = files.first().map(|file| &file.destination);
                        let mode = first.and_then(|destination| destination.output_mode).unwrap_or(core.settings.get().output_mode);
                        gallery_text(mode, &page_link, &guide.title)
                    };
                    (text, None)
                }
                Err(error) => {
                    log::warn!("Could not write the steps' page: {error}");
                    (texts.join("\n"), Some(t!("The page couldn’t be written, so the steps’ links are copied instead: {0}", error)))
                }
            },
            None => {
                let text = if guide.copy_markdown { guide.markdown(None, &urls) } else { texts.join("\n") };
                (text, Some(t!("This destination doesn’t make share pages, so the steps’ links are copied together instead of one page.")))
            }
        };
        // Undo came meanwhile, and takes the page along.
        if quick_share::is_undone(&core, action_id.as_deref()) {
            return;
        }
        quick_share::copy_link(&core, action_id.as_deref(), &text);
        if core.settings.get().show_notification || note.is_some() {
            let summary = if positions.len() == group.count { guide.title.clone() } else { t!("{0} ({1} of {2} files)", guide.title, positions.len(), group.count) };
            let lines: Vec<&str> = match &note {
                Some(note) => vec![&summary, note],
                None => vec![&summary],
            };
            quick_share::notify(&core, &group.id, action_id.as_deref(), None, &t!("Uploaded"), &lines);
        }
        if let Some(action_id) = &action_id {
            quick_share::extend_undo(&core, action_id);
        }
        close_panel_if_wanted(&core);
    });
}

/// A guide's gallery page: `write_gallery` with the title, the numbers
/// and each step's caption as its note. Returns the page's link and the
/// files' links (as the page has them), in order.
async fn write_steps_gallery(
    core: &SharedCore,
    files: &[GalleryFile],
    making: Making,
    positions: &[usize],
    guide: &crate::captures::steps::StepsGuide,
) -> Result<(String, Vec<String>), String> {
    let (page, link) = write_gallery_page(core, files, making, |page| {
        page.title = Some(guide.title.clone());
        page.steps = true;
        for (file, position) in page.files.iter_mut().flatten().zip(positions) {
            file.note = guide.note(*position).map(str::to_string);
        }
    })
    .await?;
    Ok((link, page.files.unwrap_or_default().into_iter().map(|file| file.url).collect()))
}

/// Writes a gallery page next to the first file, points every file's
/// history entry at it, and returns what to copy: its link, as a plain
/// link in Markdown and HTML.
async fn write_gallery(core: &SharedCore, files: &[GalleryFile], making: Making) -> Result<String, String> {
    let first = files.first().ok_or_else(|| "no files".to_string())?;
    let (_, link) = write_gallery_page(core, files, making, |_| {}).await?;
    let title = format!("{} +{}", first.filename, files.len() - 1);
    let mode = first.destination.output_mode.unwrap_or(core.settings.get().output_mode);
    Ok(gallery_text(mode, &link, &title))
}

/// The gallery page itself (`shape` adds to it before it's written), and
/// every file's history entry pointed at it. Returns the page and its link.
async fn write_gallery_page(
    core: &SharedCore,
    files: &[GalleryFile],
    making: Making,
    shape: impl FnOnce(&mut crate::share_page::Page),
) -> Result<(crate::share_page::Page, String), String> {
    use crate::share_page::{Kind, Page, PageFile};
    let first = files.first().ok_or_else(|| "no files".to_string())?;
    let destination = &first.destination;
    let credentials = credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let provider = crate::storage::backend(destination, &credentials).map_err(|error| error.to_string())?;
    let now = crate::util::now_millis();
    let seconds = destination.temporary_link_seconds();
    let link_to = |key: &str, public: String| {
        let provider = &provider;
        let key = key.to_string();
        async move {
            match seconds {
                Some(seconds) => signed_or(provider, &key, seconds, public).await,
                None => public,
            }
        }
    };
    let mut page_files = Vec::new();
    for file in files {
        let url = link_to(&file.object_key, file.public_url.clone()).await;
        let thumb = match &file.thumb_key {
            Some(key) => Some(link_to(key, output::resolve_public_url(&destination.public_base_url, key)).await),
            None => None,
        };
        page_files.push(PageFile {
            name: file.filename.clone(),
            og_image: crate::share_page::og_image_for(&file.mime_type, file.size, &url, thumb.as_deref()),
            url,
            size: file.size,
            mime_type: file.mime_type.clone(),
            thumb,
            ..PageFile::default()
        });
    }
    let expires = files
        .iter()
        .filter_map(|file| core.history.get(&file.record_id).and_then(|record| record.expires_at))
        .chain(seconds.map(|seconds| now + seconds as i64 * 1000))
        .min();
    let mut page = Page::new(Kind::Gallery, &crate::i18n::current(), now).with_look(destination.page_theme.as_ref());
    page.files = Some(page_files);
    page.expires = expires.map(crate::share_page::iso8601);
    shape(&mut page);
    let key = making.page_key();
    provider.put_page(key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
    crate::edge::feedback::page_written(destination, key, false);
    let ids: Vec<String> = files.iter().map(|file| file.record_id.clone()).collect();
    core.history.set_share_page(&ids, key);
    core.notify(events::HISTORY_CHANGED);
    let link = match crate::edge::feedback::new_page_link(destination, key, false) {
        Some(link) => link,
        None => link_to(key, output::resolve_public_url(&destination.public_base_url, key)).await,
    };
    Ok((page, link))
}

/// A gallery's link as "Copy as" says, always as a plain link.
fn gallery_text(mode: output::OutputMode, link: &str, title: &str) -> String {
    match mode {
        output::OutputMode::Markdown => output::format(link, None, output::OutputMode::Markdown, title, ""),
        output::OutputMode::Html => output::format(link, None, output::OutputMode::Html, title, ""),
        _ => link.to_string(),
    }
}

/// Copies a group's links (or its gallery's) and says so once.
fn copy_group_links(core: &SharedCore, group: &UploadGroup, action_id: Option<&str>, text: String, count: usize) {
    quick_share::copy_link(core, action_id, &text);
    if core.settings.get().show_notification {
        // A drop spread over several destinations has no folder name.
        let summary = if group.name.is_empty() {
            t!("{0} files", count)
        } else if count == group.count {
            t!("{0} ({1} files)", group.name, group.count)
        } else {
            t!("{0} ({1} of {2} files)", group.name, count, group.count)
        };
        quick_share::notify(core, &group.id, action_id, None, &t!("Uploaded"), &[&summary]);
    }
    if let Some(action_id) = action_id {
        quick_share::extend_undo(core, action_id);
    }
    close_panel_if_wanted(core);
}

/// A failure for want of a connection (or while Windows says it's offline)
/// waits for the network, also for a job whose link wasn't copied yet; a
/// watched folder's files have their own retries, and an upload someone
/// waits for reports the failure. Anything else fails and waits for Retry.
fn fail(core: &SharedCore, job_id: &str, input: &UploadInput, failure: Failure) {
    let Failure { message, transient, .. } = failure;
    let (name, action_id, link_copied) = core
        .uploads
        .jobs
        .lock()
        .unwrap()
        .iter()
        .find(|job| job.id == job_id)
        .map(|job| (job.display_name(), job.action_id.clone(), job.early_link.is_some()))
        .unwrap_or_else(|| (input.original_filename.clone(), None, false));
    if input.watched.is_none() && !input.waited && (transient || !crate::win32::is_online()) {
        quick_share::wait_for_network(core, job_id, message);
        if let Some(group) = &input.group {
            finish_group_if_done(core, group, action_id.as_deref());
        }
        drain(core);
        return;
    }
    set_state(core, job_id, JobState::Failed { message: message.clone() });
    quick_share::note_outbox_failure(core, job_id, Some(message.clone()));
    // A watched folder says so itself, a batch at a time, and tries again
    // when it may work.
    match &input.watched {
        Some(source) => crate::watched::upload_failed(core, source, message, transient),
        // The import shows its own failures.
        None if input.imported.is_some() => {}
        None => {
            let detail = format!("{name}: {message}");
            let copied = t!("The copied link won’t work until the file is uploaded.");
            let lines: Vec<&str> = if link_copied { vec![&detail, &copied] } else { vec![&detail] };
            // In place of its "Link copied" notice, if it had one.
            quick_share::notify(core, job_id, None, None, &t!("Upload failed"), &lines);
        }
    }
    if let Some(group) = &input.group {
        finish_group_if_done(core, group, action_id.as_deref());
    }
    drain(core);
}

/// "Deletes in 7 days", as the history badge words it on the upload's day.
fn deletes_in(days: u32) -> String {
    if days == 1 {
        t!("Deletes in 1 day")
    } else {
        t!("Deletes in {0} days", days)
    }
}

pub fn show_notification(core: &SharedCore, title: &str, body: &str) {
    let result = if crate::package::is_packaged() {
        crate::package::show_notification(title, body)
    } else {
        core.app.notification().builder().title(title).body(body).show().map_err(|error| error.to_string())
    };
    if let Err(error) = result {
        log::warn!("Could not show a notification: {error}");
    }
}

/// A new temporary link to an uploaded file, for sharing it again from
/// history, e.g. when the bucket is private.
pub async fn temporary_url(core: &SharedCore, record: &UploadRecord, seconds: u64) -> Result<String, String> {
    // A file with a download limit gets no temporary link: a presigned one
    // would go straight to the bucket, around the limit. The app's own
    // reads use `signed_read_url`.
    if crate::edge::links::is_limited_key(&record.object_key) {
        return Err(t!("Download limit"));
    }
    signed_read_url(core, record, seconds).await
}

/// A presigned link straight to the bucket, for the app's own reads of a
/// file (Library previews and players on a destination with Aktar Edge):
/// it doesn't pass the Worker, so it counts no view or download and never
/// uses up a download limit. Never copied or shown, so a limited file gets
/// one too.
pub async fn signed_read_url(core: &SharedCore, record: &UploadRecord, seconds: u64) -> Result<String, String> {
    let destination = core
        .destinations
        .all()
        .into_iter()
        .find(|destination| destination.id == record.destination_id)
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    let credentials = credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    let s3 = storage.s3_if(destination.capabilities().temporary_links).ok_or_else(|| StorageError::Unsupported.to_string())?;
    s3.temporary_url(&record.object_key, seconds).await.map_err(|error| error.to_string())
}

/// Deletes the remote object and, on success, the history entry. If the
/// destination or its credentials are gone there's nothing left to delete
/// remotely, so the entry is cleaned up silently. A real failure from the
/// provider is returned so the caller can keep the record and offer a retry.
/// With Trash on for its destination, the file goes to the bucket's trash
/// instead and the entry stays, hidden (`trash`).
pub async fn delete_remote(core: &SharedCore, record_id: &str) -> Result<(), String> {
    delete_upload(core, record_id).await.map_err(|failure| failure.message)
}

/// `delete_remote`, choosing whether the upload's copies on its mirrors
/// go too ("Also delete the copies on ...?"; they do by default).
pub async fn delete_remote_with_copies(core: &SharedCore, record_id: &str, delete_copies: bool) -> Result<(), String> {
    delete_record(core, record_id, true, true, delete_copies).await.map_err(|failure| failure.message)
}

/// `delete_remote`, saying whether a failure may go away on its own: a
/// watched folder deleting the upload of a deleted file tries again then.
pub async fn delete_upload(core: &SharedCore, record_id: &str) -> Result<(), Failure> {
    delete_record(core, record_id, true, true, true).await
}

/// Undo: the upload is withdrawn, as if it never happened, never through
/// the trash.
pub async fn withdraw_upload(core: &SharedCore, record_id: &str) -> Result<(), String> {
    delete_record(core, record_id, true, false, true).await.map_err(|failure| failure.message)
}

/// The expiry sweep's delete: the upload's short links are marked expired
/// afterwards (rule 10) rather than deleted at the provider. Its copies
/// follow their own destinations' rules.
pub async fn delete_expired(core: &SharedCore, record_id: &str) -> Result<(), String> {
    delete_record(core, record_id, false, false, false).await.map_err(|failure| failure.message)
}

/// `clean_up_short_links`: once the file is gone, its short links follow
/// in the background (rule 5). `to_trash`: when the destination has Trash
/// on, the file goes there (`trash::move_to_trash`). `delete_copies`: the
/// copies on its mirrors go too, each to its own destination's trash where
/// that's on; a restore brings back only the upload itself.
async fn delete_record(core: &SharedCore, record_id: &str, clean_up_short_links: bool, to_trash: bool, delete_copies: bool) -> Result<(), Failure> {
    let copies = core.history.get(record_id).map(|record| record.mirror_copies).unwrap_or_default();
    let result = delete_record_only(core, record_id, clean_up_short_links, to_trash).await;
    if result.is_ok() && delete_copies && !copies.is_empty() {
        crate::mirrors::delete_copies(core, &copies).await;
        // A record kept in the trash no longer has them.
        if core.history.get(record_id).is_some() {
            core.history.set_mirror_copies(record_id, &[]);
        }
    }
    result
}

/// Whether deleting `record` moves its file to the destination's trash. A
/// limited upload (docs/aktar-edge.md, E2) doesn't: in the trash its file
/// would sit at a key the Worker serves without the limit, so it's deleted
/// for good and its limit closed, as on the Mac.
pub(crate) fn goes_to_trash(record: &UploadRecord, destination: &DestinationConfig) -> bool {
    destination.uses_trash() && !crate::trash::is_trash_key(&record.object_key) && !crate::edge::links::is_limited_key(&record.object_key) && record.edge_limit.is_none()
}

async fn delete_record_only(core: &SharedCore, record_id: &str, clean_up_short_links: bool, to_trash: bool) -> Result<(), Failure> {
    let Some(record) = core.history.get(record_id) else { return Ok(()) };
    let mut lost = None;
    let destination = core
        .destinations
        .all()
        .into_iter()
        .find(|destination| destination.id == record.destination_id);
    if let Some(destination) = destination {
        // Only keys that are gone mean there's nothing to delete with; a
        // Credential Manager that can't be read right now keeps the record,
        // so the delete can be tried again.
        match credentials::load(&destination.id) {
            Ok(credentials) => {
                let prefixes = crate::thumbnails::bucket_prefixes(&destination, &core.destinations.all());
                let storage = crate::storage::backend(&destination, &credentials)?;
                // The galleries that list it, while its history entry says so.
                let file = LostFile::of(&core.history, &record, &destination);
                // A custom uploader's file goes through its deletion link
                // (docs/custom-uploaders.md, "Deleting"), an Immich asset
                // through its record; without them it can't be deleted
                // from here.
                if !destination.capabilities().keys {
                    storage.delete_record(&record).await?;
                    if clean_up_short_links {
                        crate::short_links::clean_up_after_file_deleted(core, &record.id, Some(&destination), &record.local_filename);
                    }
                    core.history.thumbnails.remove(&record.id);
                    core.history.delete(&record.id);
                    core.notify(events::HISTORY_CHANGED);
                    core.galleries.lost(core, file).await;
                    return Ok(());
                }
                if to_trash && goes_to_trash(&record, &destination) {
                    crate::trash::move_to_trash(core, &record, &destination, &storage, crate::util::now_millis()).await?;
                    return Ok(());
                }
                // SCP without shell commands can't delete (more-destinations.md).
                if !destination.capabilities().delete {
                    return Err(t!("This server doesn’t let Aktar delete files. The file is still on the server.").into());
                }
                // A Nextcloud share or pCloud link made for the upload goes
                // first; one that can't be removed doesn't keep the file.
                if let Err(error) = storage.forget_links(record.remote.as_ref()).await {
                    log::debug!("Could not remove the link of {}: {error}", record.object_key);
                }
                crate::bucket::delete_object(&storage, &record.object_key, &prefixes).await?;
                lost = Some(file);
                // A download limit on its key, and its limited copies
                // (docs/aktar-edge.md, E2).
                if destination.edge.is_some() {
                    crate::edge::links::record_deleted(core, &record, &destination);
                }
                // Its captions (docs/local-transcripts.md) go with it.
                if let Some(key) = record.transcript_key.as_deref() {
                    if let Err(error) = storage.delete(key).await {
                        log::debug!("Could not delete the captions {key}: {error}");
                    }
                }
                // Its page goes with it, unless another entry has it too. One
                // that's gone already is fine. A gallery isn't its alone: see
                // `gallery_keeper`.
                let own_page = |key: &&str| !crate::share_page::is_gallery_key(key) && !core.history.others_with_page(&destination.id, key, &record.id);
                if let Some(page_key) = record.share_page_key.as_deref().filter(own_page) {
                    if let Err(error) = storage.delete(page_key).await {
                        log::debug!("Could not delete the share page {page_key}: {error}");
                    }
                    // A closed link's real page waits next to it.
                    if record.share_page_closed {
                        let closed = crate::share_page::closed_key(page_key);
                        if let Err(error) = storage.delete(&closed).await {
                            log::debug!("Could not delete the share page {closed}: {error}");
                        }
                    }
                }
                crate::thumbnails::remote::forget(core, &destination.id, &record.object_key);
                if clean_up_short_links {
                    crate::short_links::clean_up_after_file_deleted(core, &record.id, Some(&destination), &record.local_filename);
                }
            }
            Err(credentials::CredentialError::NotFound) => {}
            Err(error) => return Err(error.to_string().into()),
        }
    }
    core.history.delete(&record.id);
    core.notify(events::HISTORY_CHANGED);
    if let Some(file) = lost {
        core.galleries.lost(core, file).await;
    }
    Ok(())
}

// MARK: - Closing a page's link

/// Close Link (docs/share-pages.md, "Closing a page's link"): the page
/// moves aside to `<page_key>.closed` and a closed page takes its place,
/// for every record that shares the page (a gallery).
pub async fn close_page_link(core: &SharedCore, record_id: &str) -> Result<(), String> {
    let (record, destination, storage) = page_context(core, record_id)?;
    let Some(page_key) = record.share_page_key.as_deref() else { return Ok(()) };
    let _alone = core.galleries.alone(&destination.id, page_key).await;
    // Closed twice, the closed page would be the one kept aside.
    if core.history.page_closed(&destination.id, page_key) {
        return Ok(());
    }
    storage.copy(page_key, &crate::share_page::closed_key(page_key)).await.map_err(|error| error.to_string())?;
    let page = crate::share_page::Page::new(crate::share_page::Kind::Closed, &crate::i18n::current(), crate::util::now_millis()).with_look(destination.page_theme.as_ref());
    storage.put_page(page_key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
    core.history.set_page_closed(&destination.id, page_key, true);
    core.notify(events::HISTORY_CHANGED);
    crate::cloudflare::purge_in_background(core, &destination, &output::resolve_public_url(&destination.public_base_url, page_key));
    Ok(())
}

/// Reopen Link: the page kept aside goes back over the closed one. When
/// it's gone, the closed page stays.
pub async fn reopen_page_link(core: &SharedCore, record_id: &str) -> Result<(), String> {
    let (record, destination, storage) = page_context(core, record_id)?;
    let Some(page_key) = record.share_page_key.as_deref() else { return Ok(()) };
    let _alone = core.galleries.alone(&destination.id, page_key).await;
    if !core.history.page_closed(&destination.id, page_key) {
        return Ok(());
    }
    let closed = crate::share_page::closed_key(page_key);
    if !storage.object_exists(&closed).await.map_err(|error| error.to_string())? {
        return Err(t!("The original page is gone, so this link can't be reopened."));
    }
    storage.copy(&closed, page_key).await.map_err(|error| error.to_string())?;
    if let Err(error) = storage.delete(&closed).await {
        log::debug!("Could not delete the share page {closed}: {error}");
    }
    core.history.set_page_closed(&destination.id, page_key, false);
    core.notify(events::HISTORY_CHANGED);
    crate::cloudflare::purge_in_background(core, &destination, &output::resolve_public_url(&destination.public_base_url, page_key));
    Ok(())
}

fn page_context(core: &SharedCore, record_id: &str) -> Result<(UploadRecord, DestinationConfig, crate::storage::Backend), String> {
    let gone = || t!("This upload’s destination was removed.");
    let record = core.history.get(record_id).ok_or_else(gone)?;
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id).ok_or_else(gone)?;
    let credentials = credentials::load(&destination.id).map_err(|_| gone())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    Ok((record, destination, storage))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(id: &str, public_base_url: &str, endpoint: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "Files", "preset": "customS3", "endpoint": endpoint, "region": "auto", "bucket": "b",
            "publicBaseURL": public_base_url, "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": true,
        }))
        .unwrap()
    }

    fn early(file_url: Option<&str>) -> EarlyLink {
        EarlyLink {
            object_key: "2026/a b.png".into(),
            link: "https://s.example.com/x".into(),
            temporary_expires_at: None,
            short_link: None,
            short_link_error: None,
            copied_text: "https://s.example.com/x".into(),
            file_url: file_url.map(str::to_string),
        }
    }

    #[test]
    fn a_limited_upload_skips_the_trash() {
        let destination = destination("D", "https://files.example.com", "https://s3.example.com");
        assert!(destination.uses_trash());
        let mut record = crate::history::test_record("a.png", "image/png");
        record.object_key = "2026/a.png".into();
        assert!(goes_to_trash(&record, &destination));
        record.object_key = ".aktar-trash/2026-12-18/2026/a.png".into();
        assert!(!goes_to_trash(&record, &destination));
        record.object_key = "aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/a.png".into();
        assert!(!goes_to_trash(&record, &destination));
        record.object_key = "2026/a.png".into();
        record.edge_limit = Some(1);
        assert!(!goes_to_trash(&record, &destination));
    }

    #[test]
    fn s3_destinations_without_a_public_address_refuse_new_uploads() {
        let mut moved_from = destination("D", "https://files.example.com", "https://s3.example.com");
        assert_eq!(missing_public_address(&moved_from), None);
        moved_from.public_base_url = String::new();
        assert!(missing_public_address(&moved_from).is_some());
        // Other kinds have their own links without one.
        let folder: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "L", "name": "Folder", "preset": "localFolder", "endpoint": "", "region": "", "bucket": "/tmp/aktar",
            "publicBaseURL": "", "objectPathTemplate": "{filename}", "forcePathStyle": false,
        }))
        .unwrap();
        assert_eq!(missing_public_address(&folder), None);
    }

    #[test]
    fn small_files_get_more_slots() {
        let photo = Slot { small: true, by_hand: true, light: true };
        let watched = Slot { by_hand: false, ..photo };
        let video = Slot { small: false, ..photo };
        // On WebDAV, or converted first.
        let elsewhere = Slot { light: false, ..photo };
        // Three of anything.
        for running in [vec![], vec![video], vec![video, video]] {
            assert!(may_start(&running, video, false));
            assert!(may_start(&running, watched, false));
        }
        assert!(!may_start(&[video; 3], video, false));
        // One small file by hand goes past three big ones, on any storage.
        assert!(may_start(&[video; 3], photo, true));
        assert!(may_start(&[video; 3], elsewhere, true));
        assert!(!may_start(&[video; 3], watched, false));
        assert!(!may_start(&[video, video, video, photo], photo, false));
        // One of the three is small: it's done soon.
        assert!(!may_start(&[video, video, photo], photo, false));
        assert!(!may_start(&[video, video, photo], video, false));
        // Up to six while all are small and go to S3 as they are.
        for count in 3..6 {
            let running = vec![photo; count];
            assert!(may_start(&running, photo, false));
            assert!(may_start(&running, watched, false));
            assert!(!may_start(&running, elsewhere, false));
            assert!(!may_start(&running, video, false));
            // Never past one that's waiting for a slot.
            assert!(!may_start(&running, photo, true));
        }
        assert!(!may_start(&[photo; 6], photo, false));
        assert!(!may_start(&[photo, photo, elsewhere], photo, false));
    }

    #[test]
    fn converted_files_take_no_extra_slot() {
        let small = |change: fn(&mut DestinationConfig)| {
            let mut to = destination("D", "https://f.example.com", "https://s3.example.com");
            change(&mut to);
            Slot::of(&Job::new("1".into(), UploadInput::from_path(PathBuf::from("/a/x.png")), to, JobState::Waiting, watch::channel(JobState::Waiting).0)).light
        };
        assert!(small(|_| {}));
        assert!(!small(|to| to.before_upload_script = Some("s".into())));
        assert!(!small(|to| to.video_processing = Some(Default::default())));
        assert!(!small(|to| to.audio_processing = Some(Default::default())));
    }

    #[test]
    fn uploads_that_could_meet_at_a_key_do_not_share_the_extra_slots() {
        let job = |template: &str, path: &str| {
            let destination = DestinationConfig { object_path_template: template.into(), ..destination("D", "https://f.example.com", "https://s3.example.com") };
            Job::new(path.into(), UploadInput::from_path(PathBuf::from(path)), destination, JobState::Waiting, watch::channel(JobState::Waiting).0)
        };
        let named = "{year}/{filename}.{ext}";
        assert!(may_share_key(&job(named, "/a/x.png"), &job(named, "/b/X.jpg")));
        assert!(!may_share_key(&job(named, "/a/x.png"), &job(named, "/a/y.png")));
        // A fixed name, or one a second long.
        assert!(may_share_key(&job("latest.{ext}", "/a/x.png"), &job("latest.{ext}", "/a/y.png")));
        assert!(may_share_key(&job("{date}/{time}.{ext}", "/a/x.png"), &job("{date}/{time}.{ext}", "/a/y.png")));
        // A code of its own each, but the same file reuses its link.
        assert!(!may_share_key(&job("{short}.{ext}", "/a/x.png"), &job("{short}.{ext}", "/b/x.png")));
        assert!(may_share_key(&job("{short}.{ext}", "/a/x.png"), &job("{short}.{ext}", "/a/x.png")));
        // Exact keys.
        let exact = |key: &str, path: &str| {
            let mut job = job("{short}.{ext}", path);
            job.input.object_key = Some(key.into());
            job
        };
        assert!(may_share_key(&exact("k/a.png", "/a/1"), &exact("k/a.png", "/a/2")));
        assert!(!may_share_key(&exact("k/a.png", "/a/1"), &exact("k/b.png", "/a/2")));
        assert!(may_share_key(&exact("k/a.png", "/a/1"), &job(named, "/a/2.png")));
        assert!(!may_share_key(&exact("k/a.png", "/a/1"), &job("{uuid}", "/a/2.png")));
        // Another bucket.
        let mut elsewhere = job(named, "/b/x.png");
        elsewhere.destination.bucket = "other".into();
        assert!(!may_share_key(&job(named, "/a/x.png"), &elsewhere));
    }

    #[test]
    fn hashes_first_only_when_something_waits_for_it() {
        const BIG: u64 = SINGLE_UPLOAD_LIMIT + 1;
        let first = |size, needed, uploaded, continued| hash_goes_first(size, needed, || uploaded, || continued);
        assert!(!first(BIG, false, false, false));
        assert!(first(BIG, true, false, false));
        assert!(first(BIG, false, true, false));
        assert!(first(BIG, false, false, true));
        // Never in parts, so there's nothing to continue.
        assert!(!first(HASH_FIRST_LIMIT + 1, false, false, true));
        assert!(first(HASH_FIRST_LIMIT, false, false, false));
    }

    #[tokio::test]
    async fn a_hash_worked_out_meanwhile_is_of_the_file_that_went_up() {
        let folder = std::env::temp_dir().join(format!("aktar-hash-ahead-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.bin");
        std::fs::write(&path, b"hello").unwrap();
        let told = Arc::new(Mutex::new(None));
        let heard = told.clone();
        let hash = HashAhead::start_then(&path, move |sha256| *heard.lock().unwrap() = Some(sha256.to_string()));
        let expected = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert_eq!(hash.finish().await.as_deref(), Some(expected));
        assert_eq!(told.lock().unwrap().as_deref(), Some(expected));

        // Changed while it went up, after it was hashed.
        let mut hash = HashAhead::start_then(&path, |_| {});
        hash.task.take().unwrap().await.unwrap();
        assert!(hash.found.get().is_some());
        std::fs::write(&path, b"other bytes").unwrap();
        assert_eq!(hash.finish().await, None);

        // Changed before it was read to the end: a hash of neither file.
        let mut hash = HashAhead::start_then(&path, |_| {});
        hash.stamp = hash.stamp.map(|stamp| FileStamp { modified: std::time::SystemTime::UNIX_EPOCH, ..stamp });
        assert_eq!(hash.finish().await, None);

        // Gone, or given up.
        let hash = HashAhead::start_then(&folder.join("missing"), |_| {});
        assert_eq!(hash.finish().await, None);
        let stopped = AtomicBool::new(true);
        assert!(crate::util::content_hashes_until(&path, false, &stopped).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn imported_files_never_reuse_an_earlier_upload() {
        let input = UploadInput::from_path(PathBuf::from("a.png"));
        assert!(reuses_links(true, &input));
        assert!(!reuses_links(false, &input));
        let imported = UploadInput { imported: Some(ImportedSource { created_at: Some(1_700_000_000_000), source: "zipline".into(), name: "Zipline".into() }), ..input };
        assert!(!reuses_links(true, &imported));
    }

    #[test]
    fn retry_goes_to_the_destination_as_it_is_now() {
        let snapshot = destination("D", "https://old.example.com", "https://broken.example.com");
        let fixed = destination("D", "https://old.example.com", "https://s3.example.com");
        let other = destination("E", "https://e.example.com", "https://e.example.com");
        let current = current_destination(&snapshot, &[other.clone(), fixed.clone()]);
        assert_eq!(current.endpoint, "https://s3.example.com");
        // Removed since: the job keeps its own copy.
        assert_eq!(current_destination(&snapshot, &[other]).endpoint, "https://broken.example.com");
    }

    #[test]
    fn keeps_a_copied_link_only_while_it_still_points_at_the_file() {
        let copied_from = destination("D", "https://cdn.example.com", "https://s3.example.com");
        let url = output::resolve_public_url("https://cdn.example.com", "2026/a b.png");
        // A new endpoint or credentials leave the link as it is.
        let fixed = destination("D", "https://cdn.example.com", "https://other-s3.example.com");
        assert!(early_link_still_points(&early(Some(&url)), &copied_from, &fixed));
        // A new public base URL makes another link.
        let moved = destination("D", "https://files.example.com", "https://s3.example.com");
        assert!(!early_link_still_points(&early(Some(&url)), &copied_from, &moved));
        // An entry kept without the URL goes by the destination it was copied for.
        assert!(early_link_still_points(&early(None), &copied_from, &fixed));
        assert!(!early_link_still_points(&early(None), &copied_from, &moved));
        // The URL copied counts, not the job's copy of the destination.
        assert!(!early_link_still_points(&early(Some("https://cdn.example.com/elsewhere.png")), &copied_from, &fixed));
        // Encrypted now: the file would go up encrypted under a plain link.
        let mut encrypted = fixed.clone();
        encrypted.encryption = Some(crate::destinations::EncryptionMode::Link);
        assert!(!early_link_still_points(&early(Some(&url)), &copied_from, &encrypted));
        // A temporary link is signed for one bucket on one server: it goes
        // when the storage changed, and stays while it didn't.
        let mut temporary = early(Some(&url));
        temporary.temporary_expires_at = Some(1_800_000_000_000);
        assert!(early_link_still_points(&temporary, &copied_from, &copied_from.clone()));
        assert!(!early_link_still_points(&temporary, &copied_from, &fixed));
        let mut other_bucket = copied_from.clone();
        other_bucket.bucket = "c".into();
        assert!(!early_link_still_points(&temporary, &copied_from, &other_bucket));
        assert!(early_link_still_points(&early(Some(&url)), &copied_from, &other_bucket));
        let mut other_region = copied_from.clone();
        other_region.region = "eu-west-1".into();
        assert!(!early_link_still_points(&temporary, &copied_from, &other_region));
        let mut other_preset = copied_from.clone();
        other_preset.preset = crate::destinations::ProviderPreset::AmazonS3;
        assert!(!early_link_still_points(&temporary, &copied_from, &other_preset));
    }

    #[test]
    fn copies_share_page_links_as_the_output_says() {
        use output::OutputMode;
        let page = "https://cdn.example.com/a.pdf.html";
        let file = "https://cdn.example.com/a.pdf";
        assert_eq!(shared_text(OutputMode::Url, page, None, file, "a.pdf", ""), page);
        assert_eq!(shared_text(OutputMode::Url, page, Some("https://s.io/x"), file, "a.pdf", ""), "https://s.io/x");
        assert_eq!(shared_text(OutputMode::Markdown, page, None, file, "a.pdf", ""), format!("[a.pdf]({page})"));
        assert_eq!(shared_text(OutputMode::Html, page, None, file, "a.pdf", ""), format!("<a href=\"{page}\">a.pdf</a>"));
        // Media are embedded from the file itself.
        let image = "https://cdn.example.com/a.png";
        assert_eq!(shared_text(OutputMode::Markdown, "https://cdn.example.com/a.png.html", Some("https://s.io/x"), image, "a.png", ""), format!("![]({image})"));
        assert_eq!(shared_text(OutputMode::Html, "https://cdn.example.com/a.png.html", None, image, "a.png", ""), format!("<img src=\"{image}\" alt=\"\">"));
        let video = "https://cdn.example.com/a.mp4";
        assert_eq!(shared_text(OutputMode::Markdown, "https://cdn.example.com/a.mp4.html", None, video, "a.mp4", ""), format!("[a.mp4]({video})"));
        // {url} is the page, {file} the file.
        assert_eq!(shared_text(OutputMode::Custom, page, None, file, "a.pdf", "{url} {file} {filename}"), format!("{page} {file} a.pdf"));
        assert_eq!(output::format(file, None, OutputMode::Custom, "a.pdf", "{file}|{url}"), format!("{file}|{file}"));
        // A gallery is a plain link.
        assert_eq!(gallery_text(OutputMode::Markdown, "https://x/a.png.gallery.html", "a.png +2"), "[a.png +2](https://x/a.png.gallery.html)");
        assert_eq!(gallery_text(OutputMode::Html, "https://x/g.html", "a.png +2"), "<a href=\"https://x/g.html\">a.png +2</a>");
        assert_eq!(gallery_text(OutputMode::Custom, "https://x/g.html", "a.png +2"), "https://x/g.html");
    }

    #[test]
    fn decides_which_uploads_get_pages() {
        let input = UploadInput::from_path(PathBuf::from("a.png"));
        assert!(gets_own_page(&input));
        assert!(asks_for_password(&input));
        let watched = UploadInput {
            watched: Some(WatchedSource {
                folder_id: "F".into(),
                folder_name: "F".into(),
                relative_path: "a.png".into(),
                batch_id: "B".into(),
                key_place: output::KeyPlace::default(),
                sha256: None,
            }),
            ..input.clone()
        };
        assert!(!gets_own_page(&watched) && !asks_for_password(&watched));
        let api = UploadInput { waited: true, ..input.clone() };
        assert!(!gets_own_page(&api) && !asks_for_password(&api));
        let request = UploadInput { request: Some(RequestSource { request_id: "R".into(), title: String::new(), note: None }), ..input.clone() };
        assert!(!gets_own_page(&request) && !asks_for_password(&request));
        let imported = UploadInput { imported: Some(ImportedSource { created_at: Some(1_000), source: "zipline".into(), name: "Zipline".into() }), waited: true, ..input.clone() };
        assert!(!gets_own_page(&imported) && !asks_for_password(&imported));
        let folder_file = UploadInput { folder_key: Some("f/a.png".into()), ..input.clone() };
        assert!(!gets_own_page(&folder_file));
        let exact = UploadInput { object_key: Some("a.png".into()), ..input.clone() };
        assert!(!gets_own_page(&exact) && !asks_for_password(&exact));
        assert_eq!(format!("{:?}", Password("secret".into())), "Password(..)");
    }

    #[test]
    fn names_uploads() {
        assert_eq!(named("clipboard-1.png", "release notes"), "release notes.png");
        assert_eq!(named("photo.jpg", "  a/b\\c  "), "abc.jpg");
        assert_eq!(named("photo.jpg", " / "), "photo.jpg");
        assert_eq!(named("README", "notes"), "notes");
        assert_eq!(named("README", ".."), "README");
        assert_eq!(named("a.png", "x\u{0}y\tz"), "xyz.png");
    }

    #[test]
    fn swaps_extensions_in_keys() {
        assert_eq!(with_extension("shots/v1.2/photo.png", Some("webp")), "shots/v1.2/photo.webp");
        assert_eq!(with_extension("photo", Some("avif")), "photo.avif");
        assert_eq!(with_extension("a/photo.png", None), "a/photo.png");
    }

    fn record(key: &str, expires_at: Option<i64>) -> UploadRecord {
        UploadRecord {
            id: "R".into(),
            local_filename: "a.png".into(),
            object_key: key.into(),
            public_url: String::new(),
            destination_id: "D".into(),
            destination_name: "Test".into(),
            mime_type: "image/png".into(),
            byte_size: 1,
            created_at: 0,
            expires_at,
            content_hash: Some("h".into()),
            source: None,
            source_name: None,
            request_note: None,
            replaced_at: None,
            has_thumbnail: false,
            thumbnail_path: None,
            short_url: None,
            short_link_id: None,
            short_provider: None,
            share_page_key: None,
            share_page_closed: false,
            encryption_key: None,
            encryption_salt: None,
            share_url: None,
            encrypted: false,
            trashed_at: None,
            trash_key: None,
            deletion_url: None,
            has_deletion_url: false,
            remote_thumbnail_url: None,
            remote: None,
            starred_at: None,
            note: None,
            tag_ids: Vec::new(),
            collection_ids: Vec::new(),
            expiry_by_app: false,
            origin: None,
            origin_name: None,
            mirror_copies: Vec::new(),
            fallback_from: None,
            capture_id: None,
            transcript_key: None,
            transcript_lang: None,
            edge_limit: None,
        }
    }

    #[test]
    fn reuses_uploads_that_expire_alike() {
        let now = 1_000_000;
        assert!(expires_alike(&record("2026/a.png", None), None, now));
        assert!(!expires_alike(&record("tmp/7d/a.png", None), None, now));
        assert!(!expires_alike(&record("tmp/7d/a.png", Some(now + 1)), None, now));
        assert!(expires_alike(&record("tmp/7d/a.png", Some(now + 1)), Some(7), now));
        assert!(!expires_alike(&record("tmp/7d/a.png", Some(now)), Some(7), now));
        assert!(!expires_alike(&record("tmp/1d/a.png", Some(now + 1)), Some(7), now));
        assert!(!expires_alike(&record("2026/a.png", None), Some(7), now));
    }

    #[test]
    fn reuses_only_what_is_still_at_its_key() {
        let a = UploadRecord { created_at: 1_000, ..record("a.png", None) };
        let later = |id: &str, created_at: i64, hash: Option<&str>| UploadRecord {
            id: id.into(),
            created_at,
            content_hash: hash.map(str::to_string),
            ..record("a.png", None)
        };
        assert!(!overwritten_later(&a, std::slice::from_ref(&a)));
        // The same file uploaded to its key again changes nothing.
        assert!(!overwritten_later(&a, &[later("S", 2_000, Some("h")), a.clone()]));
        // Older uploads to the key don't matter.
        assert!(!overwritten_later(&a, &[a.clone(), later("O", 500, Some("x"))]));
        // A later one with other or unknown contents replaced it.
        assert!(overwritten_later(&a, &[later("B", 2_000, Some("x")), a.clone()]));
        assert!(overwritten_later(&a, &[later("B", 2_000, None), a.clone()]));

        let object = |size: i64, last_modified: Option<i64>| BucketObject { key: "a.png".into(), size, last_modified, etag: None };
        assert!(object_is_the_upload(&a, &object(1, Some(1_000))));
        assert!(object_is_the_upload(&a, &object(1, Some(1_000 + REUSE_DATE_LEEWAY_MILLIS))));
        assert!(!object_is_the_upload(&a, &object(1, Some(1_001 + REUSE_DATE_LEEWAY_MILLIS))));
        assert!(!object_is_the_upload(&a, &object(2, Some(1_000))));
        assert!(!object_is_the_upload(&a, &object(1, None)));

        // A file replaced in place was written again then, and counts as
        // later than an upload made between.
        let replaced = UploadRecord { replaced_at: Some(9_000), ..a.clone() };
        assert!(object_is_the_upload(&replaced, &object(1, Some(9_000))));
        assert!(!overwritten_later(&replaced, &[later("B", 2_000, Some("x")), replaced.clone()]));
    }

    #[test]
    fn expires_only_on_destinations_with_rules() {
        const ALL: &[u32] = &crate::expiry::DURATIONS;
        const NONE: &[u32] = &[];
        // The sticky setting applies once the bucket has the rules.
        assert_eq!(settled_expiry(Expiry::FromSettings, None, ALL, 7), Expiry::Days(7));
        assert_eq!(settled_expiry(Expiry::FromSettings, None, ALL, 0), Expiry::Never);
        // Until then, nothing expires, whatever it says.
        assert_eq!(settled_expiry(Expiry::FromSettings, None, NONE, 7), Expiry::Never);
        assert_eq!(settled_expiry(Expiry::Days(30), None, NONE, 0), Expiry::Never);
        // An explicit duration (the local API) wins over the setting.
        assert_eq!(settled_expiry(Expiry::Days(1), None, ALL, 7), Expiry::Days(1));
        assert_eq!(settled_expiry(Expiry::Never, None, ALL, 7), Expiry::Never);
        assert_eq!(settled_expiry(Expiry::Days(2), None, ALL, 7), Expiry::Never);
        // A duration whose rule the bucket lacks (one set up by 0.18.0).
        assert_eq!(settled_expiry(Expiry::Days(90), None, &crate::expiry::FIRST_DURATIONS, 7), Expiry::Never);
        assert_eq!(settled_expiry(Expiry::FromSettings, None, &crate::expiry::FIRST_DURATIONS, 365), Expiry::Never);
        assert_eq!(settled_expiry(Expiry::Days(90), None, ALL, 7), Expiry::Days(90));
        // Exact keys never expire.
        assert_eq!(settled_expiry(Expiry::FromSettings, Some("docs/a.pdf"), ALL, 7), Expiry::Never);
        assert_eq!(settled_expiry(Expiry::Days(7), Some("docs/a.pdf"), ALL, 0), Expiry::Never);
        // ...unless they're inside a folder the rules empty.
        assert_eq!(settled_expiry(Expiry::FromSettings, Some("tmp/14d/a.pdf"), ALL, 7), Expiry::Days(14));
        assert_eq!(settled_expiry(Expiry::Never, Some("tmp/1d/a.pdf"), ALL, 0), Expiry::Days(1));
        assert_eq!(settled_expiry(Expiry::FromSettings, Some("tmp/14d/a.pdf"), NONE, 7), Expiry::Never);
    }
}
