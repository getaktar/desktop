//! Deleted files kept in the bucket for 30 days (docs/trash.md in the Mac
//! repo). With Trash on for a destination, a delete moves the file to
//! `.aktar-trash/<yyyy-MM-dd>/<original key>` instead, the day of the
//! delete in UTC; the bucket's lifecycle rule (or the app, when the key
//! can't set one) empties it after 30 days. The Trash view in the Library
//! restores files from there, with the same link.
//!
//! The keys, dates and names come first, without any storage around them,
//! so the tests can use them; then what the app does with them.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::Serialize;

use crate::core::{events, SharedCore};
use crate::destinations::DestinationConfig;
use crate::history::UploadRecord;
use crate::library::gallery_keeper::{LostFile, RestoredFile};
use crate::share_page::is_gallery_key;
use crate::storage::{Backend, BucketObject, StorageError};
use crate::t;

pub const PREFIX: &str = ".aktar-trash/";
pub const DAYS: u32 = 30;
pub const RULE_ID: &str = "aktar-trash-30d";
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// A file's share pages, which go to the trash with it.
const PAGE_SUFFIXES: [&str; 5] = [".html", ".gallery.html", ".html.closed", ".gallery.html.closed", ".vtt"];

/// One object in the trash, read back from its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub trash_key: String,
    /// Where it was before the delete.
    pub original_key: String,
    /// The day of the delete (UTC).
    pub deleted_on: NaiveDate,
}

impl Entry {
    pub fn name(&self) -> &str {
        self.original_key.rsplit('/').next().unwrap_or_default()
    }

    /// The original folder, "" at the bucket's root.
    pub fn folder(&self) -> &str {
        self.original_key.rfind('/').map_or("", |slash| &self.original_key[..slash])
    }
}

fn utc_day(millis: i64) -> NaiveDate {
    DateTime::<Utc>::from_timestamp_millis(millis).unwrap_or_default().date_naive()
}

/// "2026-12-04", the day in UTC.
pub fn day_name(millis: i64) -> String {
    let day = utc_day(millis);
    format!("{:04}-{:02}-{:02}", day.year(), day.month(), day.day())
}

/// The date of a "yyyy-MM-dd" folder name, or none for anything else.
pub fn day_named(name: &str) -> Option<NaiveDate> {
    let parts: Vec<&str> = name.split('-').collect();
    let [year, month, day] = parts.as_slice() else { return None };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 || !parts.iter().all(|part| part.bytes().all(|byte| byte.is_ascii_digit())) {
        return None;
    }
    NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

/// Whether a delete by key moves the object to the destination's trash: with
/// Trash on, except a limited key (docs/aktar-edge.md, E2), which is deleted
/// for good, since in the trash the Worker would serve it without its limit.
pub fn key_goes_to_trash(destination: &DestinationConfig, key: &str) -> bool {
    destination.uses_trash() && !crate::edge::links::is_limited_key(key)
}

pub fn is_trash_key(key: &str) -> bool {
    key.starts_with(PREFIX)
}

/// `.aktar-trash/2026-12-04/2026/12/x7Kp2.png` for `2026/12/x7Kp2.png`
/// deleted on 2026-12-04.
pub fn key_for(original_key: &str, deleted_at: i64) -> String {
    format!("{PREFIX}{}/{original_key}", day_name(deleted_at))
}

/// In the folder of a day.
pub fn key_on(original_key: &str, day: NaiveDate) -> String {
    format!("{PREFIX}{}/{original_key}", day.format("%Y-%m-%d"))
}

/// The same delete's folder for another key (a file's share page).
pub fn key_besides(original_key: &str, trash_key: &str) -> Option<String> {
    entry(trash_key).map(|entry| key_on(original_key, entry.deleted_on))
}

pub fn entry(trash_key: &str) -> Option<Entry> {
    let rest = trash_key.strip_prefix(PREFIX)?;
    let (day, original) = rest.split_once('/')?;
    let deleted_on = day_named(day)?;
    if original.is_empty() || original.ends_with('/') {
        return None;
    }
    Some(Entry { trash_key: trash_key.to_string(), original_key: original.to_string(), deleted_on })
}

/// "Deleted for good in N days": 30 minus the days since the delete, at
/// least 0.
pub fn days_left(deleted_on: NaiveDate, now: i64) -> i64 {
    let passed = (utc_day(now) - deleted_on).num_days();
    (i64::from(DAYS) - passed).max(0)
}

/// The `.aktar-trash/<date>/` folders the app empties itself (no lifecycle
/// rule): dated more than 30 days ago. Folders whose name isn't a date are
/// left alone.
pub fn expired_folders(folders: &[String], now: i64) -> Vec<String> {
    let today = utc_day(now);
    folders
        .iter()
        .filter(|folder| {
            let Some(name) = folder.strip_prefix(PREFIX) else { return false };
            day_named(name.trim_matches('/')).is_some_and(|day| (today - day).num_days() > i64::from(DAYS))
        })
        .cloned()
        .collect()
}

/// `name-2.ext`, `name-3.ext`... for a restore whose key is taken.
pub fn candidate(key: &str, number: u32) -> String {
    let (folder, name) = key.rfind('/').map_or(("", key), |slash| key.split_at(slash + 1));
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{folder}{}-{number}{}", &name[..dot], &name[dot..]),
        _ => format!("{folder}{name}-{number}"),
    }
}

/// Whether `key` leaves the trash for good with the file at `file_key`: its
/// share page (`<file>.html`), that one's `.closed` copy and its captions.
/// Not a gallery's page: that's its whole group's, whichever file it's named
/// after (`GalleryKeeper::pages_leaving`).
pub fn is_companion(key: &str, file_key: &str) -> bool {
    key.strip_prefix(file_key).is_some_and(|suffix| PAGE_SUFFIXES.contains(&suffix) && !suffix.starts_with(".gallery."))
}

/// What the Trash view lists: everything but the pages of files that are
/// listed too, newest delete first, with each one's size. `galleries`: the
/// page keys of the galleries that files in the trash open.
pub fn listed(objects: &[BucketObject], galleries: &HashSet<String>) -> Vec<(Entry, i64)> {
    let keys: HashSet<&str> = objects.iter().map(|object| object.key.as_str()).collect();
    let mut items: Vec<(Entry, i64)> = objects
        .iter()
        .filter(|object| {
            !PAGE_SUFFIXES
                .iter()
                .any(|suffix| object.key.strip_suffix(suffix).is_some_and(|file| keys.contains(file)))
        })
        .filter_map(|object| entry(&object.key).map(|entry| (entry, object.size)))
        .filter(|(entry, _)| !galleries.iter().any(|page| entry.original_key == *page || entry.original_key == crate::share_page::closed_key(page)))
        .collect();
    items.sort_by(|(a, _), (b, _)| b.deleted_on.cmp(&a.deleted_on).then_with(|| a.trash_key.cmp(&b.trash_key)));
    items
}

// MARK: - Moving to the trash

/// A move within the storage: a rename where it has one (SFTP), otherwise
/// a copy and a delete.
pub(crate) async fn move_key(storage: &Backend, from: &str, to: &str) -> Result<(), StorageError> {
    if storage.rename(from, to).await? {
        return Ok(());
    }
    storage.copy(from, to).await?;
    storage.delete(from).await
}

/// An upload deleted with Trash on: its file (and its page, unless an
/// upload of another file still opens it) move under `.aktar-trash/<date>/`,
/// and its history entries stay, hidden, until a restore. Thumbnails in the
/// bucket are deleted as usual; short links are left alone. Galleries that
/// list it let go of it.
pub async fn move_to_trash(core: &SharedCore, record: &UploadRecord, destination: &DestinationConfig, storage: &Backend, now: i64) -> Result<(), StorageError> {
    let key = record.object_key.as_str();
    let mut lost = LostFile::of(&core.history, record, destination);
    lost.trashed_at = Some(now);
    let prefixes = crate::thumbnails::bucket_prefixes(destination, &core.destinations.all());
    crate::thumbnails::bucket::delete(storage, key, &prefixes).await?;
    let trash_key = key_for(key, now);
    move_key(storage, key, &trash_key).await?;
    if let Some(page_key) = record.share_page_key.as_deref().filter(|page| !is_gallery_key(page) && !core.history.page_used_by_others(&destination.id, page, key)) {
        let mut pages = vec![page_key.to_string()];
        if record.share_page_closed {
            pages.push(crate::share_page::closed_key(page_key));
        }
        for page in pages {
            if let Err(error) = move_key(storage, &page, &key_for(&page, now)).await {
                log::debug!("Could not move the share page {page} to the trash: {error}");
            }
        }
    }
    // Its captions (docs/local-transcripts.md) go along, next to it.
    if let Some(transcript) = record.transcript_key.as_deref() {
        if let Err(error) = move_key(storage, transcript, &key_for(transcript, now)).await {
            log::debug!("Could not move the captions {transcript} to the trash: {error}");
        }
    }
    crate::thumbnails::remote::forget(core, &destination.id, key);
    let trashed = core.history.with_object(&destination.id, key);
    for entry in &trashed {
        core.history.set_trashed(&entry.id, now, &trash_key);
    }
    // Their limited copies close (docs/aktar-edge.md, E2).
    crate::edge::links::records_trashed(core, &trashed, destination);
    core.notify(events::HISTORY_CHANGED);
    core.galleries.lost(core, lost).await;
    Ok(())
}

/// A delete from the bucket browser, the local API or a watched folder on
/// a destination with Trash on. With history entries it's `move_to_trash`;
/// without, the object alone moves. One already in the trash is deleted
/// for good.
pub async fn trash_object(core: &SharedCore, key: &str, destination: &DestinationConfig, storage: &Backend) -> Result<(), StorageError> {
    // History sync's files never go through the trash.
    if let Err(message) = crate::bucket::check_not_sync(key) {
        return Err(StorageError::Unknown(message));
    }
    if is_trash_key(key) {
        return storage.delete(key).await;
    }
    let now = crate::util::now_millis();
    if let Some(newest) = core.history.with_object(&destination.id, key).into_iter().max_by_key(|record| record.created_at) {
        return move_to_trash(core, &newest, destination, storage, now).await;
    }
    let lost = LostFile::at(&core.history, key, destination);
    let prefixes = crate::thumbnails::bucket_prefixes(destination, &core.destinations.all());
    crate::thumbnails::bucket::delete(storage, key, &prefixes).await?;
    move_key(storage, key, &key_for(key, now)).await?;
    crate::thumbnails::remote::forget(core, &destination.id, key);
    core.galleries.lost(core, lost).await;
    Ok(())
}

// MARK: - The Trash view

/// One file in a destination's trash, as the Trash view shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashItem {
    pub trash_key: String,
    pub original_key: String,
    pub name: String,
    pub folder: String,
    /// "yyyy-MM-dd", the day of the delete (UTC).
    pub deleted_on: String,
    /// When it was deleted (Unix milliseconds), from its history record
    /// when this PC deleted it, so the list shows the local day.
    pub deleted_at: Option<i64>,
    pub size: i64,
    pub days_left: i64,
    /// Its share pages in the same trash folder, deleted for good with it.
    pub companions: Vec<String>,
}

/// A destination with Trash on and what's in its trash.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashGroup {
    pub destination_id: String,
    pub destination_name: String,
    pub items: Vec<TrashItem>,
    /// Every key under its trash, pages included (Empty Trash).
    pub all_keys: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreTarget {
    pub key: String,
    pub name: String,
    /// The original key was taken: `key` is a free name next to it.
    pub renamed: bool,
}

fn gone() -> String {
    t!("This upload’s destination was removed.")
}

fn storage_for(core: &SharedCore, destination_id: &str) -> Result<(DestinationConfig, Backend), String> {
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == destination_id).ok_or_else(gone)?;
    let credentials = crate::credentials::load(&destination.id).map_err(|_| gone())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    Ok((destination, storage))
}

/// Everything under the destination's `.aktar-trash/`. History entries
/// whose object is gone (emptied elsewhere, or the 30 days passed) are
/// removed on the way.
async fn list_trash(core: &SharedCore, destination: &DestinationConfig, storage: &Backend) -> Result<Vec<BucketObject>, StorageError> {
    let mut objects = Vec::new();
    let mut token = None;
    loop {
        let page = storage.list_recursively(PREFIX, token).await?;
        objects.extend(page.objects);
        token = page.next_continuation_token;
        if token.is_none() {
            break;
        }
    }
    let keys: HashSet<&str> = objects.iter().map(|object| object.key.as_str()).collect();
    let gone: Vec<UploadRecord> = core.history.trashed(&destination.id).into_iter().filter(|record| !record.trash_key.as_deref().is_some_and(|key| keys.contains(key))).collect();
    core.history.close_gallery_gaps(&gone);
    for record in &gone {
        crate::short_links::forget(core, &record.id);
        core.history.delete(&record.id);
    }
    forget_on_edge(core, destination, &gone);
    if !gone.is_empty() {
        core.notify(events::HISTORY_CHANGED);
    }
    Ok(objects)
}

/// When each trash key's file was deleted, from the history records that
/// went with it (the earliest, when several did).
fn deleted_times(records: &[UploadRecord]) -> HashMap<&str, i64> {
    let mut times: HashMap<&str, i64> = HashMap::new();
    for record in records {
        if let (Some(key), Some(at)) = (record.trash_key.as_deref(), record.trashed_at) {
            times.entry(key).and_modify(|time| *time = (*time).min(at)).or_insert(at);
        }
    }
    times
}

/// The Trash view's list: per destination with Trash on.
pub async fn groups(core: &SharedCore) -> Vec<TrashGroup> {
    let now = crate::util::now_millis();
    let mut groups = Vec::new();
    for destination in core.destinations.all().into_iter().filter(|destination| destination.uses_trash() && destination.capabilities().list) {
        let mut group = TrashGroup {
            destination_id: destination.id.clone(),
            destination_name: destination.name.clone(),
            items: Vec::new(),
            all_keys: Vec::new(),
            error: None,
        };
        let listing = match storage_for(core, &destination.id) {
            Ok((_, storage)) => list_trash(core, &destination, &storage).await.map_err(|error| error.to_string()),
            Err(message) => Err(message),
        };
        match listing {
            Ok(objects) => {
                let trashed = core.history.trashed(&destination.id);
                let deleted_at = deleted_times(&trashed);
                group.all_keys = objects.iter().map(|object| object.key.clone()).collect();
                let galleries = trashed.iter().filter_map(UploadRecord::own_gallery).map(|gallery| gallery.page_key).collect();
                group.items = listed(&objects, &galleries)
                    .into_iter()
                    .map(|(entry, size)| TrashItem {
                        companions: group.all_keys.iter().filter(|key| is_companion(key, &entry.trash_key)).cloned().collect(),
                        name: entry.name().to_string(),
                        folder: entry.folder().to_string(),
                        deleted_on: entry.deleted_on.format("%Y-%m-%d").to_string(),
                        days_left: days_left(entry.deleted_on, now),
                        deleted_at: deleted_at.get(entry.trash_key.as_str()).copied(),
                        original_key: entry.original_key,
                        trash_key: entry.trash_key,
                        size,
                    })
                    .collect();
            }
            Err(message) => group.error = Some(message),
        }
        groups.push(group);
    }
    groups
}

/// The key a restore would write to and whether it's free; the view asks
/// before restoring under another name.
pub async fn restore_target(core: &SharedCore, destination_id: &str, trash_key: &str) -> Result<RestoreTarget, String> {
    let entry = entry(trash_key).ok_or_else(|| t!("The file to copy isn’t there any more."))?;
    let (_, storage) = storage_for(core, destination_id)?;
    let mut key = entry.original_key.clone();
    let mut number = 2;
    while storage.object_exists(&key).await.map_err(|error| error.to_string())? {
        key = candidate(&entry.original_key, number);
        number += 1;
    }
    Ok(RestoreTarget { name: crate::bucket::split_key(&key).1.to_string(), renamed: key != entry.original_key, key })
}

/// Restore: the object goes back to `key` (its original one, or a free
/// name next to it), with its share page from the same trash folder and
/// its history entries, and back into its galleries.
pub async fn restore(core: &SharedCore, destination_id: &str, trash_key: &str, key: &str) -> Result<(), String> {
    let entry = entry(trash_key).ok_or_else(|| t!("The file to copy isn’t there any more."))?;
    crate::bucket::check_key(key)?;
    if is_trash_key(key) || key.ends_with('/') {
        return Err(t!("The file to copy isn’t there any more."));
    }
    let (destination, storage) = storage_for(core, destination_id)?;
    move_key(&storage, trash_key, key).await.map_err(|error| error.to_string())?;
    let records: Vec<UploadRecord> =
        core.history.trashed(&destination.id).into_iter().filter(|record| record.trash_key.as_deref() == Some(trash_key)).collect();
    // The page that went with it, at its own key (a renamed restore keeps
    // the page where the link points).
    let mut pages: Vec<String> = records.iter().filter_map(|record| record.share_page_key.clone()).filter(|page| !is_gallery_key(page)).collect();
    pages.push(crate::share_page::page_key(&entry.original_key));
    pages.sort();
    pages.dedup();
    for page in pages {
        for original in [crate::share_page::closed_key(&page), page] {
            let Some(trashed) = key_besides(&original, trash_key) else { continue };
            if storage.object_exists(&trashed).await.unwrap_or(false) {
                if let Err(error) = move_key(&storage, &trashed, &original).await {
                    log::debug!("Could not restore the share page {original}: {error}");
                }
            }
        }
    }
    // The captions back at their key (the page links them there).
    let mut transcripts: Vec<String> = records.iter().filter_map(|record| record.transcript_key.clone()).collect();
    transcripts.dedup();
    for original in transcripts {
        let Some(trashed) = key_besides(&original, trash_key) else { continue };
        if storage.object_exists(&trashed).await.unwrap_or(false) {
            if let Err(error) = move_key(&storage, &trashed, &original).await {
                log::debug!("Could not restore the captions {original}: {error}");
            }
        }
    }
    let url = crate::output::resolve_public_url(&destination.public_base_url, key);
    let moved_to = (key != entry.original_key).then_some((key, url.as_str()));
    for record in &records {
        core.history.restored(&record.id, moved_to);
    }
    core.notify(events::HISTORY_CHANGED);
    let files = records.into_iter().map(|record| RestoredFile { record_id: record.id, trash_key: trash_key.to_string() }).collect();
    core.galleries.restored(core, files).await;
    Ok(())
}

/// Delete for Good and Empty Trash: the objects (pages included, as the
/// view sends them) and their history entries. A gallery's page goes with
/// the last of its uploads. Only keys in the trash.
pub async fn delete_for_good(core: &SharedCore, destination_id: &str, keys: Vec<String>) -> Result<(), String> {
    let keys: Vec<String> = keys.into_iter().filter(|key| is_trash_key(key)).collect();
    if keys.is_empty() {
        return Ok(());
    }
    let (destination, storage) = storage_for(core, destination_id)?;
    let gone: HashSet<&str> = keys.iter().map(String::as_str).collect();
    let records: Vec<UploadRecord> = core.history.trashed(&destination.id).into_iter().filter(|record| record.trash_key.as_deref().is_some_and(|key| gone.contains(key))).collect();
    let mut pages = core.galleries.pages_leaving(core, &records, &storage).await.map_err(|error| error.to_string())?;
    pages.retain(|page| !gone.contains(page.as_str()));
    let all: Vec<String> = keys.iter().cloned().chain(pages).collect();
    storage.delete_many(&all).await.map_err(|error| error.to_string())?;
    core.history.close_gallery_gaps(&records);
    for record in &records {
        crate::short_links::clean_up_after_file_deleted(core, &record.id, Some(&destination), &record.local_filename);
        core.history.delete(&record.id);
    }
    forget_on_edge(core, &destination, &records);
    core.notify(events::HISTORY_CHANGED);
    Ok(())
}

/// Records gone from the Trash for good: on a destination with Aktar Edge,
/// their limits and limited copies go and the Worker forgets them, in the
/// background (docs/aktar-edge.md, E2). After their history entries are
/// deleted, so a gallery that went whole forgets its page.
fn forget_on_edge(core: &SharedCore, destination: &DestinationConfig, records: &[UploadRecord]) {
    for record in records {
        crate::edge::links::record_deleted(core, record, destination);
    }
}

// MARK: - Emptying

/// Whether the destination's bucket is known to have the trash rule.
pub fn rule_active(core: &SharedCore, destination_id: &str) -> bool {
    core.settings.get().trash_rules.contains(destination_id)
}

pub fn record_rule(core: &SharedCore, destination_id: &str, active: bool) {
    if rule_active(core, destination_id) == active {
        return;
    }
    core.settings.update(|settings| {
        if active {
            settings.trash_rules.insert(destination_id.to_string());
        } else {
            settings.trash_rules.remove(destination_id);
        }
    });
    core.notify(events::SETTINGS_CHANGED);
}

/// Sets the trash rule up in the bucket when the key can; otherwise the
/// app sweeps (`sweep`). Returns whether the rule is in place.
pub async fn set_up_rule(core: &SharedCore, destination: &DestinationConfig) -> bool {
    let active = if destination.uses_trash() && destination.capabilities().expiry_rules {
        match crate::credentials::load(&destination.id).ok().and_then(|credentials| crate::storage::backend(destination, &credentials).ok()) {
            Some(storage) => match storage.as_s3() {
                Some(s3) => match s3.ensure_trash_rule().await {
                    Ok(()) => true,
                    Err(error) => {
                        log::info!("No trash rule for {}: {error}", destination.name);
                        false
                    }
                },
                None => false,
            },
            None => false,
        }
    } else {
        false
    };
    record_rule(core, &destination.id, active);
    active
}

/// `set_up_rule` in the background, after a destination with Trash on is
/// saved or imported.
pub fn set_up_rule_in_background(core: &SharedCore, destination: &DestinationConfig) {
    if !destination.uses_trash() {
        record_rule(core, &destination.id, false);
        return;
    }
    let (core, destination) = (core.clone(), destination.clone());
    tauri::async_runtime::spawn(async move {
        set_up_rule(&core, &destination).await;
    });
}

/// For each destination with Trash on and no rule: the `.aktar-trash/<date>/`
/// folders more than 30 days old.
async fn sweep(core: &SharedCore, now: i64) {
    for destination in core.destinations.all() {
        if !destination.uses_trash() || !destination.capabilities().list || rule_active(core, &destination.id) {
            continue;
        }
        let Ok((_, storage)) = storage_for(core, &destination.id) else { continue };
        let Ok(listing) = storage.list(PREFIX, None).await else { continue };
        for folder in expired_folders(&listing.folders, now) {
            let mut token = None;
            loop {
                let Ok(page) = storage.list_recursively(&folder, token).await else { break };
                let keys: Vec<String> = page.objects.into_iter().map(|object| object.key).collect();
                if !keys.is_empty() {
                    if let Err(error) = storage.delete_many(&keys).await {
                        log::warn!("Could not empty {folder} of {}: {error}", destination.name);
                    }
                }
                token = page.next_continuation_token;
                if token.is_none() {
                    break;
                }
            }
        }
    }
}

/// At launch the rule is set up where it isn't known to be there, then the
/// app empties the trash itself for destinations without one, at launch
/// and once a day.
pub fn schedule(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        // Out of the way of everything else starting up.
        tokio::time::sleep(Duration::from_secs(10)).await;
        for destination in core.destinations.all() {
            if destination.uses_trash() && !rule_active(&core, &destination.id) {
                set_up_rule(&core, &destination).await;
            }
        }
        loop {
            sweep(&core, crate::util::now_millis()).await;
            tokio::time::sleep(SWEEP_INTERVAL).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(text: &str) -> i64 {
        crate::util::parse_iso8601(text).unwrap()
    }

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    /// The list shows when this PC deleted a file (its local day), not the
    /// trash folder's UTC day: 00:20 on Dec 15 in UTC+3 is Dec 14 in UTC.
    #[test]
    fn a_limited_key_never_goes_to_the_trash() {
        let mut destination: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "D", "name": "Files", "preset": "cloudflareR2", "endpoint": "https://x", "region": "auto", "bucket": "b",
            "publicBaseURL": "https://files.example.com", "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": false,
        }))
        .unwrap();
        assert!(key_goes_to_trash(&destination, "2026/a.png"));
        assert!(!key_goes_to_trash(&destination, "aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/a.png"));
        destination.trash = Some(false);
        assert!(!key_goes_to_trash(&destination, "2026/a.png"));
    }

    #[test]
    fn deleted_times_come_from_history() {
        let at = millis("2026-12-14T21:20:00Z");
        let key = key_for("a.png", at);
        assert_eq!(key, ".aktar-trash/2026-12-14/a.png");
        let mut first = crate::history::test_record("a.png", "image/png");
        first.trash_key = Some(key.clone());
        first.trashed_at = Some(at);
        let mut second = first.clone();
        second.trashed_at = Some(at + 1000);
        let kept = crate::history::test_record("b.png", "image/png");
        let records = [second, first, kept];
        let times = deleted_times(&records);
        assert_eq!(times.get(key.as_str()), Some(&at));
        assert_eq!(times.len(), 1);
    }

    #[test]
    fn keys() {
        let deleted = millis("2026-12-04T23:30:00Z");
        assert_eq!(key_for("2026/12/x7Kp2.png", deleted), ".aktar-trash/2026-12-04/2026/12/x7Kp2.png");
        let found = entry(".aktar-trash/2026-12-04/tmp/7d/a b.png").unwrap();
        assert_eq!(found.original_key, "tmp/7d/a b.png");
        assert_eq!(found.name(), "a b.png");
        assert_eq!(found.folder(), "tmp/7d");
        assert_eq!(found.deleted_on, day("2026-12-04"));
        assert_eq!(entry(".aktar-trash/2026-12-04/x.png").unwrap().folder(), "");
        assert!(entry(".aktar-trash/notes/x.png").is_none());
        assert!(entry(".aktar-trash/2026-02-30/x.png").is_none());
        assert!(entry("2026/12/x.png").is_none());
        assert_eq!(key_besides("a.png.html", ".aktar-trash/2026-12-04/a.png").as_deref(), Some(".aktar-trash/2026-12-04/a.png.html"));
    }

    #[test]
    fn days_left_and_sweep() {
        let now = millis("2026-12-04T10:00:00Z");
        assert_eq!(days_left(day("2026-12-04"), now), 30);
        assert_eq!(days_left(day("2026-11-24"), now), 20);
        assert_eq!(days_left(day("2026-10-01"), now), 0);
        let folders: Vec<String> = [".aktar-trash/2026-11-03/", ".aktar-trash/2026-11-04/", ".aktar-trash/2026-12-01/", ".aktar-trash/keep/"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(expired_folders(&folders, now), vec![".aktar-trash/2026-11-03/".to_string()]);
    }

    #[test]
    fn restore_names() {
        assert_eq!(candidate("2026/12/a.png", 2), "2026/12/a-2.png");
        assert_eq!(candidate("a.tar.gz", 3), "a.tar-3.gz");
        assert_eq!(candidate("notes/README", 2), "notes/README-2");
        assert_eq!(candidate(".env", 2), ".env-2");
    }

    #[test]
    fn listing_hides_pages_of_listed_files() {
        let object = |key: &str, size: i64| BucketObject { key: key.into(), size, last_modified: None, etag: None };
        let objects = [
            object(".aktar-trash/2026-12-01/a.png", 10),
            object(".aktar-trash/2026-12-01/a.png.html", 1),
            object(".aktar-trash/2026-12-01/a.png.html.closed", 1),
            object(".aktar-trash/2026-12-03/b.txt", 5),
            object(".aktar-trash/2026-12-03/page.html", 2),
            object(".aktar-trash/odd/c.txt", 2),
        ];
        let originals: Vec<String> = listed(&objects, &HashSet::new()).into_iter().map(|(entry, _)| entry.original_key).collect();
        assert_eq!(originals, ["b.txt", "page.html", "a.png"]);
        assert!(is_companion(".aktar-trash/x/a.png.html", ".aktar-trash/x/a.png"));
        assert!(!is_companion(".aktar-trash/x/a.png.gallery.html", ".aktar-trash/x/a.png"), "its whole group's");
        // The first file of a group is gone for good: the page the others
        // open isn't a file of its own.
        let group = ["b.png", "a.png.gallery.html", "a.png.gallery.html.closed", "c.png.gallery.html"].map(|name| object(&format!(".aktar-trash/2026-12-01/{name}"), 1));
        let originals: Vec<String> = listed(&group, &HashSet::from(["a.png.gallery.html".to_string()])).into_iter().map(|(entry, _)| entry.original_key).collect();
        assert_eq!(originals, ["b.png", "c.png.gallery.html"]);
        assert!(!is_companion(".aktar-trash/x/a.png.txt", ".aktar-trash/x/a.png"));
        // A video's captions (docs/local-transcripts.md) go with it.
        assert!(is_companion(".aktar-trash/x/a.mp4.vtt", ".aktar-trash/x/a.mp4"));
    }

    #[test]
    fn lifecycle_rule() {
        use crate::expiry::{merged_rules, merged_with_trash, parse_rules, trash_rule_in_place, without_aktar_rules, Removal};
        let other = parse_rules(
            "<LifecycleConfiguration><Rule><ID>keep</ID><Filter><Prefix>logs/</Prefix></Filter><Status>Enabled</Status><Expiration><Days>3</Days></Expiration></Rule></LifecycleConfiguration>",
        );
        let xml = merged_with_trash(&other).unwrap();
        assert!(xml.contains("<ID>keep</ID>"));
        let rules = parse_rules(&xml);
        assert!(trash_rule_in_place(&rules));
        assert!(merged_with_trash(&rules).is_none());
        // The expiry rules keep it, and removing them leaves it.
        let with_expiry = parse_rules(&merged_rules(&rules).unwrap());
        assert!(trash_rule_in_place(&with_expiry));
        let Removal::Put(removed) = without_aktar_rules(&with_expiry) else { panic!("expected the other rules to stay") };
        assert!(trash_rule_in_place(&parse_rules(&removed)));
    }
}
