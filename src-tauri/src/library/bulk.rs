//! Bulk actions (the Mac repo's docs/library.md, part 3) on a selection in
//! History or the bucket browser.
//!
//! Every action first splits the selection into what it can do and what it
//! can't, by reason (`eligibility`); the window says so before anything
//! runs. Remote actions take up to 1,000 uploads, run 4 at a time per
//! destination, report progress (`Progress`), never stop at the first
//! failure, and come back as a `Report` with what failed and why, what
//! wasn't started (Cancel), and what Undo needs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::events;
use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::history::{GalleryId, UploadRecord};
use crate::storage::Backend;
use crate::t;

/// At most this many uploads per remote action.
pub const MAX_REMOTE: usize = 1_000;
/// At most this many files in a gallery page.
pub const MAX_GALLERY_FILES: usize = 200;
/// Requests at once per destination.
pub const PER_DESTINATION: usize = 4;
/// How many files of a ZIP download at once.
const ZIP_DOWNLOADS: usize = 4;
/// A ZIP is at most this large on this PC.
pub const MAX_ZIP_BYTES: u64 = 20 * 1_000_000_000;
/// Free space kept besides the ZIP.
const ZIP_RESERVE_BYTES: u64 = 500 * 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    TemporaryLinks,
    Zip,
    Gallery,
    Move,
    /// Delete After with a number of days (0 is Never).
    DeleteAfter,
    Delete,
}

/// Why an upload can't take part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    Trashed,
    DestinationGone,
    /// Temporary links are for S3 destinations.
    NotS3,
    Encrypted,
    /// It has a share page or is in a gallery made at upload.
    SharePage,
    /// It has an active short link, which would lead to a 404.
    ShortLink,
    /// On a custom uploader (or Immich): no keys to move or list.
    NoKeys,
    /// The storage can't copy or rename files (SCP).
    CantMove,
    /// A custom uploader's file without a deletion link.
    NoDeletionLink,
    /// The storage doesn't let Aktar delete files.
    CantDelete,
    /// Nothing to download it from.
    NoFile,
    /// An Edge limited key: a signed link would go around the limit.
    DownloadLimit,
}

impl Reason {
    /// A short label, shown with how many: "Has a share page (2)".
    pub fn message(self) -> String {
        match self {
            Reason::Trashed => t!("In the trash"),
            Reason::DestinationGone => t!("Destination removed"),
            Reason::NotS3 => t!("Not on S3"),
            Reason::Encrypted => t!("Encrypted"),
            Reason::SharePage => t!("Has a share page"),
            Reason::ShortLink => t!("Has a short link"),
            Reason::NoKeys => t!("On a custom uploader"),
            Reason::CantMove => t!("The server can’t move files"),
            Reason::NoDeletionLink => t!("No deletion link"),
            Reason::CantDelete => t!("The server doesn’t let Aktar delete files"),
            Reason::NoFile => t!("Nothing to download"),
            Reason::DownloadLimit => t!("Download limit"),
        }
    }
}

/// How Delete After changes an upload (3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExpiryMode {
    /// Moved into (or out of) `tmp/{N}d/`, where the bucket's rule deletes it.
    Rule,
    /// The key stays; Aktar deletes the file itself when it's due.
    App,
    /// Already as asked.
    Unchanged,
}

/// What `eligibility` needs to know about an upload besides its record.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub has_short_link: bool,
    /// For Delete After: the durations whose rule the bucket has.
    pub rule_durations: Vec<u32>,
    /// For Delete After: the days asked for (0 is Never).
    pub days: u32,
}

fn movable(record: &UploadRecord, destination: &DestinationConfig, facts: &Facts) -> Result<(), Reason> {
    let capabilities = destination.capabilities();
    if !capabilities.keys {
        return Err(Reason::NoKeys);
    }
    if !capabilities.copy {
        return Err(Reason::CantMove);
    }
    if record.encrypted {
        return Err(Reason::Encrypted);
    }
    if record.share_page_key.is_some() {
        return Err(Reason::SharePage);
    }
    if facts.has_short_link {
        return Err(Reason::ShortLink);
    }
    Ok(())
}

/// How Delete After would change `record`, or why it can't.
pub fn expiry_mode(record: &UploadRecord, destination: &DestinationConfig, facts: &Facts) -> Result<ExpiryMode, Reason> {
    let capabilities = destination.capabilities();
    let in_tmp = crate::expiry::days_in_key(&record.object_key);
    let can_move = movable(record, destination, facts);
    let deletes = if capabilities.keys { capabilities.delete } else { record.deletion_url.is_some() };
    if facts.days == 0 {
        if record.expiry_by_app {
            return Ok(ExpiryMode::App);
        }
        return match in_tmp {
            Some(_) if !facts.rule_durations.is_empty() => can_move.map(|()| ExpiryMode::Rule),
            _ => Ok(ExpiryMode::Unchanged),
        };
    }
    if in_tmp == Some(facts.days) && !record.expiry_by_app && facts.rule_durations.contains(&facts.days) {
        return Ok(ExpiryMode::Unchanged);
    }
    if facts.rule_durations.contains(&facts.days) && can_move.is_ok() {
        return Ok(ExpiryMode::Rule);
    }
    if deletes {
        return Ok(ExpiryMode::App);
    }
    Err(if capabilities.keys { Reason::CantDelete } else { Reason::NoDeletionLink })
}

/// Whether `action` can take `record` (on `destination`, None when it was
/// removed).
pub fn eligibility(action: Action, record: &UploadRecord, destination: Option<&DestinationConfig>, facts: &Facts) -> Result<(), Reason> {
    if record.trashed_at.is_some() {
        return Err(Reason::Trashed);
    }
    let Some(destination) = destination else { return Err(Reason::DestinationGone) };
    let capabilities = destination.capabilities();
    match action {
        Action::TemporaryLinks => {
            if !capabilities.temporary_links {
                return Err(Reason::NotS3);
            }
            if record.encrypted {
                return Err(Reason::Encrypted);
            }
            if record.object_key.starts_with(crate::edge::links::LIMITED_PREFIX) {
                return Err(Reason::DownloadLimit);
            }
            Ok(())
        }
        Action::Zip | Action::Gallery => {
            if record.encrypted {
                return Err(Reason::Encrypted);
            }
            // A gallery page would show a limited file to every visitor.
            if action == Action::Gallery && crate::edge::links::is_limited_key(&record.object_key) {
                return Err(Reason::DownloadLimit);
            }
            if !capabilities.keys && record.public_url.is_empty() {
                return Err(Reason::NoFile);
            }
            Ok(())
        }
        Action::Move => movable(record, destination, facts),
        Action::DeleteAfter => expiry_mode(record, destination, facts).map(|_| ()),
        Action::Delete => {
            if destination.can_delete(record.deletion_url.is_some(), record.remote.as_ref()) {
                Ok(())
            } else if capabilities.keys {
                Err(Reason::CantDelete)
            } else {
                Err(Reason::NoDeletionLink)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ineligible {
    pub id: String,
    pub name: String,
    pub reason: Reason,
}

/// The selection split for an action.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Split {
    pub eligible: Vec<String>,
    pub ineligible: Vec<Ineligible>,
    /// Per reason, how many; the most common first.
    pub reasons: Vec<ReasonCount>,
    /// Delete After: how many would be deleted by Aktar itself.
    pub app_mode: usize,
    /// Delete After or Move: how many links change.
    pub links_change: usize,
    /// ZIP: the sum of the eligible files' sizes.
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasonCount {
    pub reason: Reason,
    pub message: String,
    pub count: usize,
}

pub fn split(core: &SharedCore, action: Action, ids: &[String], days: u32) -> Split {
    let destinations = core.destinations.all();
    let mut result = Split { eligible: Vec::new(), ineligible: Vec::new(), reasons: Vec::new(), app_mode: 0, links_change: 0, bytes: 0 };
    let mut counts: HashMap<Reason, usize> = HashMap::new();
    for id in ids {
        let Some(record) = core.history.get(id) else { continue };
        let destination = destinations.iter().find(|destination| destination.id == record.destination_id);
        let facts = Facts {
            has_short_link: record.short_url.is_some(),
            rule_durations: destination.map(|destination| crate::expiry::durations(core, &destination.id)).unwrap_or_default(),
            days,
        };
        match eligibility(action, &record, destination, &facts) {
            Ok(()) => {
                if action == Action::DeleteAfter {
                    match destination.map(|destination| expiry_mode(&record, destination, &facts)) {
                        Some(Ok(ExpiryMode::App)) if days > 0 => result.app_mode += 1,
                        Some(Ok(ExpiryMode::Rule)) => result.links_change += 1,
                        _ => {}
                    }
                }
                if action == Action::Move {
                    result.links_change += 1;
                }
                result.bytes += record.byte_size.max(0) as u64;
                result.eligible.push(record.id.clone());
            }
            Err(reason) => {
                *counts.entry(reason).or_default() += 1;
                result.ineligible.push(Ineligible { id: record.id.clone(), name: record.local_filename.clone(), reason });
            }
        }
    }
    let mut reasons: Vec<ReasonCount> = counts.into_iter().map(|(reason, count)| ReasonCount { reason, message: reason.message(), count }).collect();
    reasons.sort_by_key(|r| std::cmp::Reverse(r.count));
    result.reasons = reasons;
    result
}

// MARK: - Running

/// Bulk actions running now, by operation id, for Cancel.
#[derive(Default)]
pub struct Operations {
    running: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Operations {
    pub(crate) fn begin(&self, id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(id.to_string(), flag.clone());
        flag
    }

    pub(crate) fn end(&self, id: &str) {
        self.running.lock().unwrap().remove(id);
    }

    pub fn cancel(&self, id: &str) {
        if let Some(flag) = self.running.lock().unwrap().get(id) {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

/// Progress of a running action: n of m, and for a ZIP bytes of total.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub operation_id: String,
    pub done: usize,
    pub total: usize,
    pub bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub id: String,
    pub name: String,
    /// The backend's message, shortened; empty for "Not started".
    pub reason: String,
}

/// What Undo puts back (only what succeeded).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Undo {
    /// Files moved from `from` to `to`.
    Moves { moves: Vec<Moved> },
    /// Delete After: the old key and expiry of each.
    Expiry { changes: Vec<ExpiryChange> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Moved {
    pub record_id: String,
    pub destination_id: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpiryChange {
    pub record_id: String,
    pub destination_id: String,
    /// Moved (rule mode): from and to.
    pub moved: Option<(String, String)>,
    pub old_expires_at: Option<i64>,
    pub old_by_app: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub operation_id: String,
    pub done: Vec<String>,
    pub failed: Vec<Failure>,
    pub not_started: Vec<Failure>,
    pub undo: Option<Undo>,
    /// What the action made: the links copied, the gallery's link, the
    /// ZIP's path.
    pub output: Option<String>,
}

/// Shortens a backend's message for the result sheet.
fn shortened(message: &str) -> String {
    let line = message.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= 160 {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(159).collect::<String>())
    }
}

type Job<T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send>>;

/// Runs `work` for each id, 4 at a time per destination, with progress
/// and Cancel. Returns what each one gave, in the order they were given.
async fn run_each<T: Send + 'static>(
    core: &SharedCore,
    operation_id: &str,
    items: Vec<(String, String)>,
    work: impl Fn(String) -> Job<T>,
) -> (Vec<(String, Result<T, String>)>, Vec<String>) {
    let cancel = core.bulk_operations.begin(operation_id);
    let total = items.len();
    let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut limits: HashMap<String, Arc<tokio::sync::Semaphore>> = HashMap::new();
    let mut tasks = tokio::task::JoinSet::new();
    for (position, (id, destination_id)) in items.into_iter().enumerate() {
        let limit = limits.entry(destination_id).or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(PER_DESTINATION))).clone();
        let job = work(id.clone());
        let (cancel, done, core, operation_id) = (cancel.clone(), done.clone(), core.clone(), operation_id.to_string());
        tasks.spawn(async move {
            let _permit = limit.acquire_owned().await;
            if cancel.load(Ordering::SeqCst) {
                return (position, id, None);
            }
            let result = job.await;
            let finished = done.fetch_add(1, Ordering::SeqCst) + 1;
            core.emit(events::BULK_PROGRESS, Progress { operation_id, done: finished, total, bytes: 0, total_bytes: 0 });
            (position, id, Some(result))
        });
    }
    let mut results = Vec::new();
    let mut not_started = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((position, id, Some(result))) => results.push((position, id, result)),
            Ok((position, id, None)) => not_started.push((position, id)),
            Err(error) => log::warn!("A bulk action's task failed: {error}"),
        }
    }
    core.bulk_operations.end(operation_id);
    results.sort_by_key(|(position, _, _)| *position);
    not_started.sort_by_key(|(position, _)| *position);
    (results.into_iter().map(|(_, id, result)| (id, result)).collect(), not_started.into_iter().map(|(_, id)| id).collect())
}

fn name_of(core: &SharedCore, id: &str) -> String {
    core.history.get(id).map(|record| record.local_filename).unwrap_or_else(|| id.to_string())
}

fn report_from<T>(core: &SharedCore, operation_id: &str, results: Vec<(String, Result<T, String>)>, not_started: Vec<String>) -> (Report, Vec<(String, T)>) {
    let mut report = Report { operation_id: operation_id.to_string(), ..Default::default() };
    let mut values = Vec::new();
    for (id, result) in results {
        match result {
            Ok(value) => {
                report.done.push(id.clone());
                values.push((id, value));
            }
            Err(message) => report.failed.push(Failure { name: name_of(core, &id), id, reason: shortened(&message) }),
        }
    }
    report.not_started = not_started.into_iter().map(|id| Failure { name: name_of(core, &id), id, reason: String::new() }).collect();
    (report, values)
}

pub(crate) fn storage_for(core: &SharedCore, destination_id: &str) -> Result<(DestinationConfig, Backend), String> {
    let destination = core.destinations.find(Some(destination_id)).filter(|destination| destination.id == destination_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    Ok((destination, storage))
}

fn record_items(core: &SharedCore, ids: &[String]) -> Vec<(String, String)> {
    ids.iter().filter_map(|id| core.history.get(id)).map(|record| (record.id, record.destination_id)).collect()
}

// MARK: - Temporary links

/// The bucket browser's Copy Temporary Links: up to `MAX_REMOTE` keys,
/// without limited ones (Edge), whose signed link would go around the
/// download limit.
pub fn temporary_link_keys(keys: &[String]) -> Vec<&String> {
    keys.iter().filter(|key| !crate::edge::links::is_limited_key(key)).take(MAX_REMOTE).collect()
}

/// Copy Temporary Links: a signed GET per file, one per line, in the
/// order given.
pub async fn temporary_links(core: &SharedCore, operation_id: &str, ids: Vec<String>, seconds: u64) -> Report {
    let seconds = seconds.clamp(60, 604_800);
    let items = record_items(core, &ids);
    let (results, not_started) = run_each(core, operation_id, items, |id| {
        let core = core.clone();
        Box::pin(async move {
            let record = core.history.get(&id).ok_or_else(|| t!("This upload’s destination was removed."))?;
            crate::uploads::temporary_url(&core, &record, seconds).await
        })
    })
    .await;
    let (mut report, links) = report_from(core, operation_id, results, not_started);
    report.output = Some(links.into_iter().map(|(_, link)| link).collect::<Vec<_>>().join("\n"));
    report
}

// MARK: - Move

/// The key a file moves to in `folder` ("a/b/" or "" for the root),
/// keeping a `tmp/{N}d/` start so its expiry stays.
pub fn moved_key(key: &str, folder: &str) -> String {
    let name = key.rsplit('/').next().unwrap_or(key);
    let tmp = crate::expiry::days_in_key(key).map(crate::expiry::prefix).unwrap_or_default();
    format!("{tmp}{folder}{name}")
}

/// The key without its `tmp/{N}d/` start, with `days`' (0: none).
pub fn expiring_key(key: &str, days: u32) -> String {
    let plain = crate::expiry::days_in_key(key).and_then(|old| key.strip_prefix(&crate::expiry::prefix(old))).unwrap_or(key);
    if days == 0 {
        plain.to_string()
    } else {
        crate::expiry::expiring_key(plain, days)
    }
}

/// Keys taken while a batch runs, so two files of it never get one name.
type Claimed = Arc<Mutex<HashSet<(String, String)>>>;

/// Moves the file of `record` to `wanted`, or the first free
/// `<base>-<n>.<ext>` next to it; the record follows (`object_moved`).
async fn move_record(core: &SharedCore, record: &UploadRecord, wanted: &str, claimed: &Claimed) -> Result<String, String> {
    if wanted == record.object_key {
        return Ok(wanted.to_string());
    }
    crate::bucket::check_key(wanted)?;
    let (destination, storage) = storage_for(core, &record.destination_id)?;
    let prefixes = crate::thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    let mut number = 2;
    let mut key = wanted.to_string();
    loop {
        let free = !claimed.lock().unwrap().contains(&(destination.id.clone(), key.clone()))
            && !storage.object_exists(&key).await.map_err(|error| error.to_string())?;
        if free {
            claimed.lock().unwrap().insert((destination.id.clone(), key.clone()));
            break;
        }
        key = crate::trash::candidate(wanted, number);
        number += 1;
        if number > 1_000 {
            return Err(t!("An object named “{0}” already exists.", wanted));
        }
    }
    match crate::short_links::move_object(core, &destination, &storage, &record.object_key, &key, &prefixes).await {
        Ok(_) => {}
        Err(crate::bucket::MoveError::Exists) => return Err(t!("An object named “{0}” already exists.", key)),
        Err(crate::bucket::MoveError::Storage(error)) => return Err(error.to_string()),
    }
    crate::thumbnails::remote::forget(core, &destination.id, &record.object_key);
    core.history.object_moved(&record.object_key, &key, &destination, crate::expiry::is_active(core, &destination.id));
    // Its captions (docs/local-transcripts.md) move with it.
    if let Some(old) = record.transcript_key.as_deref() {
        let moved = crate::transcripts::transcript_key(&key);
        match crate::trash::move_key(&storage, old, &moved).await {
            Ok(()) => core.history.set_transcript(&record.id, Some(&moved), record.transcript_lang.as_deref()),
            Err(error) => log::warn!("Could not move the captions {old}: {error}"),
        }
    }
    Ok(key)
}

/// Move to Folder: each eligible upload into `folder` on its destination.
pub async fn move_to_folder(core: &SharedCore, operation_id: &str, ids: Vec<String>, folder: &str) -> Result<Report, String> {
    let folder = crate::bucket::checked_folder(folder)?;
    let claimed: Claimed = Arc::default();
    let items = record_items(core, &ids);
    let (results, not_started) = run_each(core, operation_id, items, |id| {
        let (core, folder, claimed) = (core.clone(), folder.clone(), claimed.clone());
        Box::pin(async move {
            let record = core.history.get(&id).ok_or_else(|| t!("This upload’s destination was removed."))?;
            let to = move_record(&core, &record, &moved_key(&record.object_key, &folder), &claimed).await?;
            Ok(Moved { record_id: record.id.clone(), destination_id: record.destination_id.clone(), from: record.object_key.clone(), to })
        })
    })
    .await;
    let (mut report, moves) = report_from(core, operation_id, results, not_started);
    let moves: Vec<Moved> = moves.into_iter().map(|(_, moved)| moved).filter(|moved| moved.from != moved.to).collect();
    report.undo = (!moves.is_empty()).then_some(Undo::Moves { moves });
    core.notify(crate::core::events::HISTORY_CHANGED);
    Ok(report)
}

// MARK: - Delete After

/// Delete After: rule mode moves into (or out of) `tmp/{N}d/`, app mode
/// sets `expires_at` with `expiry_by_app` (3.6).
pub async fn delete_after(core: &SharedCore, operation_id: &str, ids: Vec<String>, days: u32) -> Result<Report, String> {
    if days != 0 && !crate::expiry::is_valid(days) {
        return Err(t!("Choose how long to keep the files."));
    }
    let claimed: Claimed = Arc::default();
    let items = record_items(core, &ids);
    let (results, not_started) = run_each(core, operation_id, items, |id| {
        let (core, claimed) = (core.clone(), claimed.clone());
        Box::pin(async move {
            let record = core.history.get(&id).ok_or_else(|| t!("This upload’s destination was removed."))?;
            let destination = core.destinations.find(Some(&record.destination_id)).filter(|destination| destination.id == record.destination_id);
            let destination = destination.ok_or_else(|| t!("This upload’s destination was removed."))?;
            let durations = crate::expiry::durations(&core, &destination.id);
            let facts = Facts { has_short_link: record.short_url.is_some(), rule_durations: durations.clone(), days };
            let mode = expiry_mode(&record, &destination, &facts).map_err(Reason::message)?;
            let mut change = ExpiryChange {
                record_id: record.id.clone(),
                destination_id: destination.id.clone(),
                moved: None,
                old_expires_at: record.expires_at,
                old_by_app: record.expiry_by_app,
            };
            match mode {
                ExpiryMode::Unchanged => {}
                ExpiryMode::Rule => {
                    let to = move_record(&core, &record, &expiring_key(&record.object_key, days), &claimed).await?;
                    change.moved = Some((record.object_key.clone(), to));
                }
                ExpiryMode::App => {
                    // Out of a tmp/ folder first where a rule would delete
                    // it sooner (or at all) and it can move.
                    let key = &record.object_key;
                    if days > 0 && crate::expiry::days_in_key(key).is_some() && !durations.is_empty() && movable(&record, &destination, &facts).is_ok() {
                        let to = move_record(&core, &record, &expiring_key(key, 0), &claimed).await?;
                        change.moved = Some((key.clone(), to));
                    }
                    let expires_at = (days > 0).then(|| crate::expiry::expires_at(crate::util::now_millis(), days));
                    core.history.set_app_expiry(&record.id, expires_at, days > 0);
                }
            }
            Ok(change)
        })
    })
    .await;
    let (mut report, changes) = report_from(core, operation_id, results, not_started);
    let changes: Vec<ExpiryChange> = changes.into_iter().map(|(_, change)| change).collect();
    report.undo = (!changes.is_empty()).then_some(Undo::Expiry { changes });
    core.notify(crate::core::events::HISTORY_CHANGED);
    Ok(report)
}

/// Undo of a remote action, itself a remote action with the same
/// reporting. A file goes back only to a key that's still free.
pub async fn undo(core: &SharedCore, operation_id: &str, undo: Undo) -> Report {
    let claimed: Claimed = Arc::default();
    let report = match undo {
        Undo::Moves { moves } => {
            let items: Vec<(String, String)> = moves.iter().map(|moved| (moved.record_id.clone(), moved.destination_id.clone())).collect();
            let moves: HashMap<String, Moved> = moves.into_iter().map(|moved| (moved.record_id.clone(), moved)).collect();
            let (results, not_started) = run_each(core, operation_id, items, |id| {
                let (core, claimed, moved) = (core.clone(), claimed.clone(), moves.get(&id).cloned());
                Box::pin(async move {
                    let moved = moved.ok_or_else(String::new)?;
                    move_back(&core, &moved.record_id, &moved.to, &moved.from, &claimed).await
                })
            })
            .await;
            report_from(core, operation_id, results, not_started).0
        }
        Undo::Expiry { changes } => {
            let items: Vec<(String, String)> = changes.iter().map(|change| (change.record_id.clone(), change.destination_id.clone())).collect();
            let changes: HashMap<String, ExpiryChange> = changes.into_iter().map(|change| (change.record_id.clone(), change)).collect();
            let (results, not_started) = run_each(core, operation_id, items, |id| {
                let (core, claimed, change) = (core.clone(), claimed.clone(), changes.get(&id).cloned());
                Box::pin(async move {
                    let change = change.ok_or_else(String::new)?;
                    if let Some((from, to)) = &change.moved {
                        move_back(&core, &change.record_id, to, from, &claimed).await?;
                    }
                    if change.moved.is_none() || change.old_by_app {
                        core.history.set_app_expiry(&change.record_id, change.old_expires_at, change.old_by_app);
                    }
                    Ok(())
                })
            })
            .await;
            report_from(core, operation_id, results, not_started).0
        }
    };
    core.notify(crate::core::events::HISTORY_CHANGED);
    report
}

async fn move_back(core: &SharedCore, record_id: &str, now_at: &str, back_to: &str, claimed: &Claimed) -> Result<(), String> {
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    if record.object_key != now_at {
        return Err(t!("It was moved again since."));
    }
    let (_, storage) = storage_for(core, &record.destination_id)?;
    if storage.object_exists(back_to).await.map_err(|error| error.to_string())? {
        return Err(t!("An object named “{0}” already exists.", back_to));
    }
    move_record(core, &record, back_to, claimed).await.map(|_| ())
}

// MARK: - Delete

/// Delete Remote Files, as today (`uploads::delete_remote`, through the
/// trash where it's on), reported with the result sheet.
pub async fn delete_remote(core: &SharedCore, operation_id: &str, ids: Vec<String>, delete_copies: bool) -> Report {
    let items = record_items(core, &ids);
    let names: HashMap<String, String> = ids.iter().filter_map(|id| core.history.get(id)).map(|record| (record.id, record.local_filename)).collect();
    let deletes = run_each(core, operation_id, items, |id| {
        let core = core.clone();
        Box::pin(async move { crate::uploads::delete_remote_with_copies(&core, &id, delete_copies).await })
    });
    let (results, not_started) = core.galleries.together(core, deletes).await;
    let mut report = report_from(core, operation_id, results, not_started).0;
    // The deleted ones' records are gone: their names from before.
    for failure in report.failed.iter_mut().chain(report.not_started.iter_mut()) {
        if let Some(name) = names.get(&failure.id) {
            failure.name = name.clone();
        }
    }
    core.notify(crate::core::events::HISTORY_CHANGED);
    report
}

// MARK: - Fetching files

/// Downloads an upload's file to `target`: keyed kinds through the
/// destination's backend (private buckets too), the others by a GET of the
/// public link.
pub async fn fetch_record(core: &SharedCore, record: &UploadRecord, target: &Path, max_bytes: u64) -> Result<(), String> {
    let (destination, storage) = storage_for(core, &record.destination_id)?;
    if destination.capabilities().keys {
        return match storage.download(&record.object_key, target, max_bytes).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(missing_file_reason(&record.object_key)),
            Err(error) => Err(error.to_string()),
        };
    }
    fetch_url(&record.public_url, target, max_bytes).await
}

/// Why an upload's file couldn't be downloaded when it's gone from the
/// bucket: a limited key's file is deleted by its last download
/// (docs/aktar-edge.md, E2), so it says Used up.
pub fn missing_file_reason(key: &str) -> String {
    if crate::edge::links::is_limited_key(key) {
        t!("Used up")
    } else {
        t!("The file isn’t there any more.")
    }
}

pub async fn fetch_url(url: &str, target: &Path, max_bytes: u64) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let parsed = url::Url::parse(url).map_err(|error| error.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(t!("The file isn’t there any more."));
    }
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| crate::http::client_builder().build().unwrap_or_default());
    let mut response = client.get(parsed).send().await.map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(t!("The link couldn’t be downloaded (HTTP {0}).", status));
    }
    let mut file = tokio::fs::File::create(target).await.map_err(|error| error.to_string())?;
    let mut written = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        written += chunk.len() as u64;
        if written > max_bytes {
            drop(file);
            let _ = tokio::fs::remove_file(target).await;
            return Err("The object is too large.".into());
        }
        file.write_all(&chunk).await.map_err(|error| error.to_string())?;
    }
    file.flush().await.map_err(|error| error.to_string())
}

// MARK: - ZIP

/// A file to put in the ZIP: an upload, or a bucket object.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ZipItem {
    Record { id: String },
    #[serde(rename_all = "camelCase")]
    Object { destination_id: String, key: String, size: u64, name: String },
}

/// One file for the ZIP, downloaded to `target`.
async fn fetch_zip_item(core: &SharedCore, item: &ZipItem, target: &Path) -> Result<(), String> {
    match item {
        ZipItem::Record { id } => match core.history.get(id) {
            Some(record) if !record.encrypted => fetch_record(core, &record, target, MAX_ZIP_BYTES).await,
            Some(_) => Err(t!("Encrypted, download it from its page")),
            None => Err(t!("The file isn’t there any more.")),
        },
        ZipItem::Object { destination_id, key, .. } => {
            let (_, storage) = storage_for(core, destination_id)?;
            match storage.download(key, target, MAX_ZIP_BYTES).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(t!("The file isn’t there any more.")),
                Err(error) => Err(error.to_string()),
            }
        }
    }
}

/// Download as ZIP: one file after another into `<target>.part`, renamed
/// when done. A file that fails is left out and listed; the ZIP is kept
/// when at least one file made it. Cancel deletes the `.part`.
pub async fn download_zip(core: &SharedCore, operation_id: &str, items: Vec<ZipItem>, target: PathBuf) -> Result<Report, String> {
    struct Entry {
        id: String,
        name: String,
        size: u64,
        item: ZipItem,
    }
    let mut entries = Vec::new();
    for item in items {
        match &item {
            ZipItem::Record { id } => {
                let Some(record) = core.history.get(id) else { continue };
                entries.push(Entry { id: record.id.clone(), name: record.local_filename.clone(), size: record.byte_size.max(0) as u64, item });
            }
            ZipItem::Object { key, size, name, .. } => entries.push(Entry { id: key.clone(), name: name.clone(), size: *size, item }),
        }
    }
    let total_bytes: u64 = entries.iter().map(|entry| entry.size).sum();
    if total_bytes > MAX_ZIP_BYTES {
        return Err(t!("That’s {0}, more than the {1} a ZIP can be here. Select fewer files.", format_size(total_bytes), format_size(MAX_ZIP_BYTES)));
    }
    let folder = target.parent().ok_or_else(|| t!("Choose another folder."))?.to_path_buf();
    if crate::win32::free_disk_space(&folder).is_some_and(|free| free < total_bytes + ZIP_RESERVE_BYTES) {
        return Err(t!("There isn’t enough free space for {0} on that disk.", format_size(total_bytes + ZIP_RESERVE_BYTES)));
    }
    let names = super::zip_writer::unique_names(entries.iter().map(|entry| entry.name.clone()));
    let part = PathBuf::from(format!("{}.part", target.display()));
    let mut stream = super::zip_writer::ZipStream::create(&part).map_err(|error| error.to_string())?;
    let cancel = core.bulk_operations.begin(operation_id);
    let mut report = Report { operation_id: operation_id.to_string(), ..Default::default() };
    let total = entries.len();
    let mut bytes = 0u64;
    let mut cancelled = false;
    // The next few files are downloaded while one is written: with many
    // small ones, nearly all the time goes to waiting for the server.
    let mut waiting = entries.iter().enumerate();
    let mut downloads = std::collections::VecDeque::new();
    for (position, (entry, name)) in entries.iter().zip(&names).enumerate() {
        for (number, entry) in waiting.by_ref().take(ZIP_DOWNLOADS - downloads.len()) {
            let scratch = PathBuf::from(format!("{}.part.file{number}", target.display()));
            let (core, item, file) = (core.clone(), entry.item.clone(), scratch.clone());
            downloads.push_back((tokio::spawn(async move { fetch_zip_item(&core, &item, &file).await }), scratch));
        }
        let Some((download, scratch)) = downloads.pop_front() else { break };
        if cancel.load(Ordering::SeqCst) {
            downloads.push_front((download, scratch));
            cancelled = true;
            break;
        }
        let fetched = download.await.unwrap_or_else(|error| Err(error.to_string()));
        let added = fetched.and_then(|()| stream.add_file(name, &scratch).map_err(|error| error.to_string()));
        let _ = std::fs::remove_file(&scratch);
        match added {
            Ok(size) => {
                bytes += size;
                report.done.push(entry.id.clone());
            }
            Err(message) => report.failed.push(Failure { id: entry.id.clone(), name: entry.name.clone(), reason: shortened(&message) }),
        }
        core.emit(events::BULK_PROGRESS, Progress { operation_id: operation_id.to_string(), done: position + 1, total, bytes, total_bytes });
    }
    for (download, scratch) in downloads {
        download.abort();
        let _ = download.await;
        let _ = std::fs::remove_file(&scratch);
    }
    core.bulk_operations.end(operation_id);
    if cancelled {
        drop(stream);
        let _ = std::fs::remove_file(&part);
        let started: HashSet<&String> = report.done.iter().chain(report.failed.iter().map(|failure| &failure.id)).collect();
        report.not_started = entries
            .iter()
            .filter(|entry| !started.contains(&entry.id))
            .map(|entry| Failure { id: entry.id.clone(), name: entry.name.clone(), reason: String::new() })
            .collect();
        report.done.clear();
        return Ok(report);
    }
    if report.done.is_empty() {
        drop(stream);
        let _ = std::fs::remove_file(&part);
        return Ok(report);
    }
    stream.finish().map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&target);
    std::fs::rename(&part, &target).map_err(|error| error.to_string())?;
    report.output = Some(target.to_string_lossy().into_owned());
    Ok(report)
}

/// "Aktar 2026-12-06.zip"
pub fn zip_file_name(now: i64) -> String {
    let local = chrono::DateTime::from_timestamp_millis(now).unwrap_or_default().with_timezone(&chrono::Local);
    format!("Aktar {}.zip", local.format("%Y-%m-%d"))
}

fn format_size(bytes: u64) -> String {
    crate::share_page::format_size(bytes)
}

// MARK: - Share as Gallery

/// A file of a gallery page made from existing uploads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GalleryFile {
    pub record_id: String,
    pub name: String,
    pub url: String,
    pub size: u64,
    pub mime_type: String,
    pub thumb: Option<String>,
    /// When the link stops working: the file's expiry, or a signature's.
    pub expires_at: Option<i64>,
    /// Its captions (docs/local-transcripts.md), carried into the page.
    pub captions: Vec<crate::share_page::Caption>,
}

/// The destinations of a selection that can hold a gallery page (kinds
/// with share pages), the one with the most files first.
pub fn gallery_hosts(core: &SharedCore, ids: &[String]) -> Vec<(String, String, usize)> {
    let destinations = core.destinations.all();
    let mut counts: Vec<(String, String, usize)> = Vec::new();
    for record in ids.iter().filter_map(|id| core.history.get(id)) {
        let Some(destination) = destinations.iter().find(|destination| destination.id == record.destination_id) else { continue };
        if !destination.capabilities().share_pages {
            continue;
        }
        match counts.iter_mut().find(|(id, _, _)| *id == destination.id) {
            Some(entry) => entry.2 += 1,
            None => counts.push((destination.id.clone(), destination.name.clone(), 1)),
        }
    }
    counts.sort_by_key(|c| std::cmp::Reverse(c.2));
    counts
}

/// `gallery_file` for each of `records`, in their order. One may ask its
/// bucket for the thumbnail, so a few go at a time.
pub(crate) async fn gallery_files(core: &SharedCore, records: Vec<UploadRecord>, now: i64) -> Vec<Result<GalleryFile, String>> {
    crate::util::run_ordered(PER_DESTINATION, records, |record| {
        let core = core.clone();
        async move { gallery_file(&core, &record, now).await }
    })
    .await
}

/// The page's `files[]` entry for an upload, as `finish_gallery` builds
/// them at upload: on a keyed destination its link (public, or presigned
/// when that destination copies temporary links) and its bucket thumbnail;
/// on a custom uploader its public link and its own thumbnail.
pub(crate) async fn gallery_file(core: &SharedCore, record: &UploadRecord, now: i64) -> Result<GalleryFile, String> {
    let (destination, storage) = storage_for(core, &record.destination_id)?;
    let seconds = destination.temporary_link_seconds();
    let signed = |key: String, public: String| {
        let storage = &storage;
        async move {
            match (seconds, storage.as_s3()) {
                (Some(seconds), Some(s3)) => s3.temporary_url(&key, seconds).await.unwrap_or(public),
                _ => public,
            }
        }
    };
    let expires_at = record.expires_at.into_iter().chain(seconds.map(|seconds| now + seconds as i64 * 1000)).min();
    if !destination.capabilities().keys {
        return Ok(GalleryFile {
            record_id: record.id.clone(),
            name: record.local_filename.clone(),
            url: record.public_url.clone(),
            size: record.byte_size.max(0) as u64,
            mime_type: record.mime_type.clone(),
            thumb: record.remote_thumbnail_url.clone(),
            expires_at: record.expires_at,
            captions: Vec::new(),
        });
    }
    let url = signed(record.object_key.clone(), record.public_url.clone()).await;
    let thumb_key = destination.bucket_thumbnail_prefix().and_then(|prefix| crate::thumbnails::key_for(&record.object_key, &prefix));
    let thumb = match thumb_key {
        Some(key) if storage.object_exists(&key).await.unwrap_or(false) => {
            let public = crate::output::resolve_public_url(&destination.public_base_url, &key);
            Some(signed(key, public).await)
        }
        _ => None,
    };
    let mut captions = Vec::new();
    if let Some(key) = record.transcript_key.clone() {
        let public = crate::output::resolve_public_url(&destination.public_base_url, &key);
        let lang = record.transcript_lang.clone();
        captions.push(crate::share_page::Caption { url: signed(key, public).await, label: lang.as_deref().map(crate::transcripts::languages::label), lang });
    }
    Ok(GalleryFile {
        record_id: record.id.clone(),
        name: record.local_filename.clone(),
        url,
        size: record.byte_size.max(0) as u64,
        mime_type: record.mime_type.clone(),
        thumb,
        expires_at,
        captions,
    })
}

/// The page for `files`, expiring at the earliest of the files' dates and
/// signatures and the page's own.
pub fn gallery_page(files: &[GalleryFile], now: i64, page_expires_at: Option<i64>) -> crate::share_page::Page {
    use crate::share_page::{Kind, Page, PageFile};
    let mut page = Page::new(Kind::Gallery, &crate::i18n::current(), now);
    page.files = Some(
        files
            .iter()
            .map(|file| PageFile {
                name: file.name.clone(),
                og_image: crate::share_page::og_image_for(&file.mime_type, file.size, &file.url, file.thumb.as_deref()),
                url: file.url.clone(),
                size: file.size,
                mime_type: file.mime_type.clone(),
                thumb: file.thumb.clone(),
                captions: file.captions.clone(),
                ..PageFile::default()
            })
            .collect(),
    );
    page.expires = files.iter().filter_map(|file| file.expires_at).chain(page_expires_at).min().map(crate::share_page::iso8601);
    page
}

/// The gallery page's key at the host's root: `galleries/<22 characters>
/// .gallery.html`, under `tmp/{N}d/` with Delete after.
pub fn gallery_page_key(days: Option<u32>) -> String {
    let key = format!("galleries/{}.gallery.html", crate::share_page::random_alphanumeric(22));
    match days {
        Some(days) => crate::expiry::expiring_key(&key, days),
        None => key,
    }
}

/// What Share as Gallery made.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GalleryMade {
    pub gallery: super::store::Gallery,
    /// The page's link (shortened when the host shortens links), and what
    /// was copied.
    pub link: String,
    pub copied: String,
    pub left_out: Vec<Failure>,
}

/// Share as Gallery: one page from uploads that already exist, written to
/// `host_id`. The records aren't changed: the gallery is kept on its own.
pub async fn share_as_gallery(core: &SharedCore, ids: Vec<String>, host_id: &str, days: Option<u32>) -> Result<GalleryMade, String> {
    share_objects_as_gallery(core, host_id, ids, Vec::new(), days).await
}

/// Share as Gallery with, besides uploads, objects of the host that aren't
/// in the history (the bucket browser): linked by key.
pub async fn share_objects_as_gallery(core: &SharedCore, host_id: &str, ids: Vec<String>, objects: Vec<(String, u64)>, days: Option<u32>) -> Result<GalleryMade, String> {
    let (host, storage) = storage_for(core, host_id)?;
    if !host.capabilities().share_pages {
        return Err(t!("A gallery page needs a destination that can store it."));
    }
    if let Some(days) = days {
        if !crate::expiry::durations(core, &host.id).contains(&days) {
            return Err(t!("Choose how long to keep the files."));
        }
    }
    let now = crate::util::now_millis();
    let destinations = core.destinations.all();
    let key = gallery_page_key(days);
    // One deleted from here on comes off the page once it's written.
    let making = core.galleries.making(GalleryId { destination_id: host.id.clone(), page_key: key.clone() }, ids.iter().cloned()).await;
    let mut files = Vec::new();
    let mut left_out = Vec::new();
    let mut leave_out = |id: String, name: String, reason: String| left_out.push(Failure { id, name, reason });
    let records: Vec<UploadRecord> = ids.iter().filter_map(|id| core.history.get(id)).collect();
    let eligible = |record: &UploadRecord| {
        let destination = destinations.iter().find(|destination| destination.id == record.destination_id);
        eligibility(Action::Gallery, record, destination, &Facts::default())
    };
    let first: Vec<UploadRecord> = records.iter().filter(|record| eligible(record).is_ok()).take(MAX_GALLERY_FILES).cloned().collect();
    let first_ids: Vec<String> = first.iter().map(|record| record.id.clone()).collect();
    let mut made: HashMap<String, Result<GalleryFile, String>> = first_ids.into_iter().zip(gallery_files(core, first, now).await).collect();
    for record in records {
        if let Err(reason) = eligible(&record) {
            leave_out(record.id.clone(), record.local_filename.clone(), reason.message());
            continue;
        }
        if files.len() >= MAX_GALLERY_FILES {
            leave_out(record.id.clone(), record.local_filename.clone(), t!("A gallery holds at most {0} files.", MAX_GALLERY_FILES));
            continue;
        }
        let file = match made.remove(&record.id) {
            Some(file) => file,
            None => gallery_file(core, &record, now).await,
        };
        match file {
            Ok(file) => files.push(file),
            Err(message) => leave_out(record.id.clone(), record.local_filename.clone(), shortened(&message)),
        }
    }
    for (key, size) in objects {
        let name = key.rsplit('/').next().unwrap_or(&key).to_string();
        if crate::edge::links::is_limited_key(&key) {
            leave_out(key.clone(), name, Reason::DownloadLimit.message());
            continue;
        }
        if files.len() >= MAX_GALLERY_FILES {
            leave_out(key.clone(), name, t!("A gallery holds at most {0} files.", MAX_GALLERY_FILES));
            continue;
        }
        let mut record = UploadRecord::from_object(&host, &key, size);
        record.local_filename = name;
        match gallery_file(core, &record, now).await {
            Ok(mut file) => {
                // No history entry has it: it only counts as a member.
                file.record_id = crate::util::new_id();
                files.push(file);
            }
            Err(message) => leave_out(key.clone(), record.local_filename.clone(), shortened(&message)),
        }
    }
    if files.is_empty() {
        return Err(t!("None of these can be in a gallery."));
    }
    let page_expires_at = days.map(|days| crate::expiry::expires_at(now, days));
    let page = gallery_page(&files, now, page_expires_at).with_look(host.page_theme.as_ref());
    storage.put_page(&key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
    crate::edge::feedback::page_written(&host, &key, false);
    let names: Vec<String> = files.iter().map(|file| file.name.clone()).collect();
    let gallery = super::store::Gallery {
        id: crate::util::new_id(),
        destination_id: host.id.clone(),
        page_key: key.clone(),
        member_ids: files.iter().map(|file| file.record_id.clone()).collect(),
        title: crate::share_page::gallery_title(&names),
        created_at: now,
        updated_at: now,
        expires_at: page.expires.as_deref().and_then(crate::util::parse_iso8601),
        closed: false,
    };
    core.history.library().add_gallery(&gallery).map_err(|error| error.to_string())?;
    drop(making);
    let link = match crate::edge::feedback::new_page_link(&host, &key, false) {
        Some(link) => link,
        None => gallery_link(core, &host, &storage, &key).await,
    };
    // Shortened when the host shortens links, like a page made at upload.
    let shortening = crate::short_links::rules::Shortening { temporary_expires_at: None, upload_expires_at: page_expires_at, is_folder_file: false, explicit: false };
    let link = match crate::short_links::shorten(&host, &link, shortening).await {
        crate::short_links::Attempt::Created(pending) => pending.created.short_url,
        _ => link,
    };
    let mode = host.output_mode.unwrap_or(core.settings.get().output_mode);
    let copied = match mode {
        crate::output::OutputMode::Markdown => format!("[{}]({link})", gallery.title),
        _ => link.clone(),
    };
    crate::clipboard::copy(&copied);
    core.notify(events::LIBRARY_CHANGED);
    Ok(GalleryMade { gallery, link, copied, left_out })
}

/// A gallery page's link: public, or presigned when the host copies
/// temporary links.
pub async fn gallery_link(core: &SharedCore, host: &DestinationConfig, storage: &Backend, key: &str) -> String {
    let _ = core;
    let public = crate::output::resolve_public_url(&host.public_base_url, key);
    match (host.temporary_link_seconds(), storage.as_s3()) {
        (Some(seconds), Some(s3)) => s3.temporary_url(key, seconds).await.unwrap_or(public),
        _ => public,
    }
}

/// A gallery whose page is this caller's alone (`GalleryKeeper::alone`),
/// as it is once it has the page.
async fn gallery_alone(core: &SharedCore, gallery_id: &str) -> Result<(tokio::sync::OwnedMutexGuard<()>, super::store::Gallery), String> {
    let gallery = || core.history.library().gallery(gallery_id).ok_or_else(|| t!("It doesn’t exist any more."));
    let page = gallery()?;
    let alone = core.galleries.alone(&page.destination_id, &page.page_key).await;
    Ok((alone, gallery()?))
}

/// Close Link / Reopen Link of a gallery (share-pages.md, "Closing a
/// page's link"): the page moves aside to `.closed` and a closed page takes
/// its place, and back.
pub async fn set_gallery_closed(core: &SharedCore, gallery_id: &str, closed: bool) -> Result<(), String> {
    let library = core.history.library();
    let (_alone, gallery) = gallery_alone(core, gallery_id).await?;
    if gallery.closed == closed {
        return Ok(());
    }
    let (host, storage) = storage_for(core, &gallery.destination_id)?;
    let aside = crate::share_page::closed_key(&gallery.page_key);
    if closed {
        storage.copy(&gallery.page_key, &aside).await.map_err(|error| error.to_string())?;
        let page = crate::share_page::Page::new(crate::share_page::Kind::Closed, &crate::i18n::current(), crate::util::now_millis()).with_look(host.page_theme.as_ref());
        storage.put_page(&gallery.page_key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
    } else {
        // Not there when it was closed for having no files left.
        if !storage.object_exists(&aside).await.map_err(|error| error.to_string())? {
            return Err(t!("The original page is gone, so this link can't be reopened."));
        }
        storage.copy(&aside, &gallery.page_key).await.map_err(|error| error.to_string())?;
        if let Err(error) = storage.delete(&aside).await {
            log::debug!("Could not delete {aside}: {error}");
        }
    }
    library.set_gallery_closed(&gallery.id, closed, crate::util::now_millis()).map_err(|error| error.to_string())?;
    core.notify(events::LIBRARY_CHANGED);
    Ok(())
}

/// Delete Page...: the page (and a closed link's real page) is deleted;
/// the files stay.
pub async fn delete_gallery(core: &SharedCore, gallery_id: &str) -> Result<(), String> {
    let library = core.history.library();
    let (_alone, gallery) = gallery_alone(core, gallery_id).await?;
    if let Ok((_, storage)) = storage_for(core, &gallery.destination_id) {
        storage.delete(&gallery.page_key).await.map_err(|error| error.to_string())?;
        if gallery.closed {
            let _ = storage.delete(&crate::share_page::closed_key(&gallery.page_key)).await;
        }
    }
    library.delete_gallery(&gallery.id, crate::util::now_millis()).map_err(|error| error.to_string())?;
    core.notify(events::LIBRARY_CHANGED);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(preset: &str) -> DestinationConfig {
        let value = serde_json::json!({
            "id": "D1", "name": "Test", "preset": preset, "endpoint": "https://x", "region": "auto", "bucket": "b",
            "publicBaseURL": "https://img.example.com", "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": false, "isDefault": false
        });
        serde_json::from_value(value).unwrap()
    }

    fn record(key: &str) -> UploadRecord {
        let mut record = crate::history::test_record("a.png", "image/png");
        record.object_key = key.into();
        record
    }

    #[test]
    fn a_gone_limited_file_is_used_up() {
        crate::i18n::apply(Some("en"));
        assert_eq!(missing_file_reason("aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/a.png"), "Used up");
        assert_eq!(missing_file_reason("2026/a.png"), "The file isn’t there any more.");
    }

    #[test]
    fn splits_by_action_and_kind() {
        let s3 = destination("cloudflareR2");
        let webdav = destination("webdav");
        let http = destination("customHTTP");
        let plain = record("2026/a.png");
        let none = Facts::default();
        for action in [Action::TemporaryLinks, Action::Zip, Action::Gallery, Action::Move, Action::Delete] {
            assert_eq!(eligibility(action, &plain, Some(&s3), &none), Ok(()), "{action:?}");
            assert_eq!(eligibility(action, &plain, None, &none), Err(Reason::DestinationGone), "{action:?}");
        }
        // Temporary links: S3 only, never an encrypted file.
        assert_eq!(eligibility(Action::TemporaryLinks, &plain, Some(&webdav), &none), Err(Reason::NotS3));
        let encrypted = UploadRecord { encrypted: true, share_page_key: Some("e/x.html".into()), ..record("e/x") };
        assert_eq!(eligibility(Action::TemporaryLinks, &encrypted, Some(&s3), &none), Err(Reason::Encrypted));
        // An Edge limited key gets no signed link: it would go around the limit.
        let limited = record("aktar-limited/Q2xd8LmP0aZk3VbN7rT1yW/a.png");
        assert_eq!(eligibility(Action::TemporaryLinks, &limited, Some(&s3), &none), Err(Reason::DownloadLimit));
        assert_eq!(eligibility(Action::Zip, &limited, Some(&s3), &none), Ok(()));
        // Nor a gallery: its page would show the file to every visitor.
        assert_eq!(eligibility(Action::Gallery, &limited, Some(&s3), &none), Err(Reason::DownloadLimit));
        assert_eq!(eligibility(Action::Gallery, &record("2026/aktar-limited/a.png"), Some(&s3), &none), Ok(()));
        let keys = vec!["a.png".to_string(), "aktar-limited/Q2xd8LmP0aZk3VbN7rT1yW/a.png".to_string(), "b.png".to_string()];
        assert_eq!(temporary_link_keys(&keys), vec!["a.png", "b.png"]);
        assert_eq!(eligibility(Action::Zip, &encrypted, Some(&s3), &none), Err(Reason::Encrypted));
        assert_eq!(eligibility(Action::Gallery, &encrypted, Some(&s3), &none), Err(Reason::Encrypted));
        // Move: keys and copy, no page, no short link, not encrypted.
        assert_eq!(eligibility(Action::Move, &plain, Some(&webdav), &none), Ok(()));
        assert_eq!(eligibility(Action::Move, &plain, Some(&http), &none), Err(Reason::NoKeys));
        assert_eq!(eligibility(Action::Move, &plain, Some(&destination("scp")), &none), Err(Reason::CantMove));
        let paged = UploadRecord { share_page_key: Some("a.png.html".into()), ..record("a.png") };
        assert_eq!(eligibility(Action::Move, &paged, Some(&s3), &none), Err(Reason::SharePage));
        assert_eq!(eligibility(Action::Move, &plain, Some(&s3), &Facts { has_short_link: true, ..Default::default() }), Err(Reason::ShortLink));
        // A custom uploader: zipped and shown by its link, deleted only
        // with a deletion link.
        assert_eq!(eligibility(Action::Zip, &plain, Some(&http), &none), Ok(()));
        assert_eq!(eligibility(Action::Delete, &plain, Some(&http), &none), Err(Reason::NoDeletionLink));
        let deletable = UploadRecord { deletion_url: Some("https://x/delete".into()), ..record("a.png") };
        assert_eq!(eligibility(Action::Delete, &deletable, Some(&http), &none), Ok(()));
        // The trash: never for remote actions.
        let trashed = UploadRecord { trashed_at: Some(1), ..record("a.png") };
        assert_eq!(eligibility(Action::Zip, &trashed, Some(&s3), &none), Err(Reason::Trashed));
    }

    #[test]
    fn chooses_rule_or_app_mode() {
        let s3 = destination("cloudflareR2");
        let http = destination("customHTTP");
        let facts = |days: u32, rules: &[u32]| Facts { has_short_link: false, rule_durations: rules.to_vec(), days };
        let plain = record("2026/a.png");
        // The bucket has the 7-day rule: moved there.
        assert_eq!(expiry_mode(&plain, &s3, &facts(7, &[1, 7])), Ok(ExpiryMode::Rule));
        // No rule for 30 days, or no rules: Aktar deletes it.
        assert_eq!(expiry_mode(&plain, &s3, &facts(30, &[1, 7])), Ok(ExpiryMode::App));
        assert_eq!(expiry_mode(&plain, &s3, &facts(7, &[])), Ok(ExpiryMode::App));
        // Can't move (a share page): app mode even with the rule.
        let paged = UploadRecord { share_page_key: Some("a.html".into()), ..plain.clone() };
        assert_eq!(expiry_mode(&paged, &s3, &facts(7, &[7])), Ok(ExpiryMode::App));
        // Custom uploader: with a deletion link only.
        assert_eq!(expiry_mode(&plain, &http, &facts(7, &[])), Err(Reason::NoDeletionLink));
        let deletable = UploadRecord { deletion_url: Some("https://x/d".into()), ..plain.clone() };
        assert_eq!(expiry_mode(&deletable, &http, &facts(7, &[])), Ok(ExpiryMode::App));
        // Already there.
        assert_eq!(expiry_mode(&record("tmp/7d/a.png"), &s3, &facts(7, &[7])), Ok(ExpiryMode::Unchanged));
        // Never: out of tmp/ (rule), app mode cleared, or nothing to do.
        assert_eq!(expiry_mode(&record("tmp/7d/a.png"), &s3, &facts(0, &[7])), Ok(ExpiryMode::Rule));
        let by_app = UploadRecord { expiry_by_app: true, expires_at: Some(5), ..plain.clone() };
        assert_eq!(expiry_mode(&by_app, &s3, &facts(0, &[])), Ok(ExpiryMode::App));
        assert_eq!(expiry_mode(&plain, &s3, &facts(0, &[])), Ok(ExpiryMode::Unchanged));
    }

    #[test]
    fn makes_keys_for_moves_and_expiry() {
        assert_eq!(moved_key("2026/12/a.png", "shots/"), "shots/a.png");
        assert_eq!(moved_key("tmp/7d/2026/a.png", "shots/"), "tmp/7d/shots/a.png");
        assert_eq!(moved_key("a.png", ""), "a.png");
        assert_eq!(expiring_key("2026/a.png", 7), "tmp/7d/2026/a.png");
        assert_eq!(expiring_key("tmp/7d/2026/a.png", 30), "tmp/30d/2026/a.png");
        assert_eq!(expiring_key("tmp/7d/2026/a.png", 0), "2026/a.png");
    }

    #[test]
    fn builds_gallery_data_from_existing_uploads() {
        let files = vec![
            // A keyed destination that copies temporary links.
            GalleryFile {
                record_id: "A".into(),
                name: "a.png".into(),
                url: "https://bucket.example.com/a.png?X-Amz-Signature=1".into(),
                size: 10,
                mime_type: "image/png".into(),
                thumb: Some("https://bucket.example.com/.thumbnails/a.png.webp?X-Amz-Signature=2".into()),
                expires_at: Some(9_000_000),
                captions: Vec::new(),
            },
            // A custom uploader's file with its own thumbnail.
            GalleryFile {
                record_id: "B".into(),
                name: "b.jpg".into(),
                url: "https://i.example.net/b.jpg".into(),
                size: 20,
                mime_type: "image/jpeg".into(),
                thumb: Some("https://i.example.net/b_thumb.jpg".into()),
                expires_at: None,
                captions: Vec::new(),
            },
        ];
        let page = gallery_page(&files, 1_000, Some(5_000_000));
        let data: serde_json::Value = serde_json::from_str(&crate::share_page::data_json(&page)).unwrap();
        assert_eq!(data["kind"], "gallery");
        assert_eq!(data["files"].as_array().unwrap().len(), 2);
        assert_eq!(data["files"][1]["url"], "https://i.example.net/b.jpg");
        assert_eq!(data["files"][1]["thumb"], "https://i.example.net/b_thumb.jpg");
        // The earliest of the files' expiry and the page's own.
        assert_eq!(data["expires"], crate::share_page::iso8601(5_000_000));
        let key = gallery_page_key(None);
        assert!(key.starts_with("galleries/") && key.ends_with(".gallery.html") && key.len() == "galleries/".len() + 22 + ".gallery.html".len());
        assert!(gallery_page_key(Some(7)).starts_with("tmp/7d/galleries/"));
        assert!(zip_file_name(0).starts_with("Aktar 19"));
    }
}
