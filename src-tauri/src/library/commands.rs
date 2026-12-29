//! What the Library window can ask of the Library (docs/library.md in the
//! Mac repo): tags, collections, star, note, search, bulk actions,
//! galleries, Statistics and the text index.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::State;

use super::bulk::{self, Action, Report, Split, Undo, ZipItem};
use super::events;
use super::stats::{self, BucketCount, PriceOverride, Range, Statistics};
use super::store::{AddReport, Gallery, Group, GroupKind, LibraryError};
use super::text_index::{self, IndexStatus, OlderUploads};
use crate::core::SharedCore;
use crate::t;

type Core<'a> = State<'a, SharedCore>;

/// An error the window can act on: a name that's taken comes with the tag
/// or collection that has it, for "Merge ... into ...?".
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    message: String,
    existing_id: Option<String>,
    existing_name: Option<String>,
}

impl From<LibraryError> for CommandError {
    fn from(error: LibraryError) -> Self {
        let (existing_id, existing_name) = match &error {
            LibraryError::Exists { id, name, .. } => (Some(id.clone()), Some(name.clone())),
            _ => (None, None),
        };
        CommandError { message: error.to_string(), existing_id, existing_name }
    }
}

impl From<String> for CommandError {
    fn from(message: String) -> Self {
        CommandError { message, existing_id: None, existing_name: None }
    }
}

fn changed(core: &SharedCore) {
    core.notify(events::LIBRARY_CHANGED);
    core.notify(crate::core::events::HISTORY_CHANGED);
}

fn now() -> i64 {
    crate::util::now_millis()
}

// MARK: - Overview

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GalleryView {
    #[serde(flatten)]
    gallery: Gallery,
    destination_name: Option<String>,
    url: Option<String>,
}

/// The Library sidebar: tags, collections, galleries and the starred count.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    tags: Vec<Group>,
    collections: Vec<Group>,
    galleries: Vec<GalleryView>,
    starred: usize,
}

#[tauri::command]
pub async fn library_overview(core: Core<'_>) -> Result<Overview, ()> {
    crate::commands::in_background(&core, overview).await
}

fn overview(core: &SharedCore) -> Overview {
    let library = core.history.library();
    let destinations = core.destinations.all();
    let galleries = library
        .galleries()
        .into_iter()
        .map(|gallery| {
            let destination = destinations.iter().find(|destination| destination.id == gallery.destination_id);
            GalleryView {
                destination_name: destination.map(|destination| destination.name.clone()),
                url: destination.map(|destination| crate::output::resolve_public_url(&destination.public_base_url, &gallery.page_key)),
                gallery,
            }
        })
        .collect();
    Overview {
        tags: library.groups(GroupKind::Tag),
        collections: library.groups(GroupKind::Collection),
        galleries,
        starred: core.history.starred_count(),
    }
}

// MARK: - Tags and collections

#[tauri::command]
pub fn library_create_group(core: Core, kind: GroupKind, name: String, color: Option<String>, upload_ids: Option<Vec<String>>) -> Result<Group, CommandError> {
    let library = core.history.library();
    let group = library.create(kind, &name, color.as_deref(), now())?;
    if let Some(ids) = upload_ids.filter(|ids| !ids.is_empty()) {
        library.add_members(kind, &group.id, &ids, now())?;
    }
    changed(&core);
    Ok(library.group(kind, &group.id).unwrap_or(group))
}

#[tauri::command]
pub fn library_rename_group(core: Core, kind: GroupKind, id: String, name: String, merge: bool) -> Result<Group, CommandError> {
    let group = core.history.library().rename(kind, &id, &name, merge, now())?;
    changed(&core);
    Ok(group)
}

#[tauri::command]
pub fn library_set_tag_color(core: Core, id: String, color: Option<String>) -> Result<(), CommandError> {
    core.history.library().set_color(&id, color.as_deref(), now())?;
    changed(&core);
    Ok(())
}

#[tauri::command]
pub fn library_delete_group(core: Core, kind: GroupKind, id: String) -> Result<(), CommandError> {
    core.history.library().delete(kind, &id, now())?;
    changed(&core);
    Ok(())
}

#[tauri::command]
pub fn library_add_members(core: Core, kind: GroupKind, group_id: String, upload_ids: Vec<String>) -> Result<AddReport, CommandError> {
    let report = core.history.library().add_members(kind, &group_id, &upload_ids, now())?;
    changed(&core);
    Ok(report)
}

/// What adding tags by name did, per tag (made when new).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagsAdded {
    /// Per tag id, the uploads newly tagged (for Undo).
    added: Vec<(String, Vec<String>)>,
    /// Uploads that had 20 tags already.
    skipped: Vec<String>,
}

/// The token field's tags, added to every upload: existing names, or new
/// tags made for the others.
#[tauri::command]
pub fn library_add_tags(core: Core, names: Vec<String>, upload_ids: Vec<String>) -> Result<TagsAdded, CommandError> {
    let library = core.history.library();
    let mut result = TagsAdded { added: Vec::new(), skipped: Vec::new() };
    let mut skipped: HashSet<String> = HashSet::new();
    for name in names {
        let tag = library.tag_named(&name, now())?;
        let report = library.add_members(GroupKind::Tag, &tag.id, &upload_ids, now())?;
        skipped.extend(report.skipped);
        result.added.push((tag.id, report.added));
    }
    result.skipped = skipped.into_iter().collect();
    changed(&core);
    Ok(result)
}

#[tauri::command]
pub fn library_remove_members(core: Core, kind: GroupKind, group_id: String, upload_ids: Vec<String>) -> Result<Vec<String>, CommandError> {
    let removed = core.history.library().remove_members(kind, &group_id, &upload_ids, now())?;
    changed(&core);
    Ok(removed)
}

// MARK: - Star and note

#[tauri::command]
pub fn library_set_starred(core: Core, ids: Vec<String>, starred: bool) -> Result<Vec<(String, Option<i64>)>, CommandError> {
    let before = core.history.library().set_starred(&ids, starred, now())?;
    changed(&core);
    Ok(before)
}

#[tauri::command]
pub fn library_restore_stars(core: Core, previous: Vec<(String, Option<i64>)>) -> Result<(), CommandError> {
    core.history.library().restore_stars(&previous, now())?;
    changed(&core);
    Ok(())
}

#[tauri::command]
pub fn library_set_note(core: Core, id: String, note: String) -> Result<(), CommandError> {
    core.history.library().set_note(&id, &note, now())?;
    core.notify(crate::core::events::HISTORY_CHANGED);
    Ok(())
}

// MARK: - Search

/// The search field: what was typed, over the whole history; the window
/// narrows it to its filter.
#[tauri::command]
pub async fn library_search(core: Core<'_>, query: String) -> Result<super::search::SearchResult, ()> {
    crate::commands::in_background(&core, move |core| super::search::search(core, &query, &core.history.all())).await
}

// MARK: - Bulk actions

fn check_count(ids: &[String]) -> Result<(), String> {
    if ids.len() > bulk::MAX_REMOTE {
        return Err(t!("Select at most {0} uploads for this.", bulk::MAX_REMOTE));
    }
    Ok(())
}

#[tauri::command]
pub async fn bulk_split(core: Core<'_>, action: Action, ids: Vec<String>, days: Option<u32>) -> Result<Split, ()> {
    crate::commands::in_background(&core, move |core| bulk::split(core, action, &ids, days.unwrap_or(0))).await
}

#[tauri::command]
pub async fn bulk_temporary_links(core: Core<'_>, operation_id: String, ids: Vec<String>, seconds: u64) -> Result<Report, String> {
    check_count(&ids)?;
    let ids = bulk::split(&core, Action::TemporaryLinks, &ids, 0).eligible;
    let report = bulk::temporary_links(&core, &operation_id, ids, seconds).await;
    if let Some(links) = report.output.as_deref().filter(|links| !links.is_empty()) {
        crate::clipboard::copy(links);
    }
    Ok(report)
}

#[tauri::command]
pub async fn bulk_move(core: Core<'_>, operation_id: String, ids: Vec<String>, folder: String) -> Result<Report, String> {
    check_count(&ids)?;
    let ids = bulk::split(&core, Action::Move, &ids, 0).eligible;
    bulk::move_to_folder(&core, &operation_id, ids, &folder).await
}

#[tauri::command]
pub async fn bulk_delete_after(core: Core<'_>, operation_id: String, ids: Vec<String>, days: u32) -> Result<Report, String> {
    check_count(&ids)?;
    let ids = bulk::split(&core, Action::DeleteAfter, &ids, days).eligible;
    bulk::delete_after(&core, &operation_id, ids, days).await
}

#[tauri::command]
pub async fn bulk_delete(core: Core<'_>, operation_id: String, ids: Vec<String>, delete_copies: Option<bool>) -> Result<Report, String> {
    check_count(&ids)?;
    let ids = bulk::split(&core, Action::Delete, &ids, 0).eligible;
    Ok(bulk::delete_remote(&core, &operation_id, ids, delete_copies.unwrap_or(true)).await)
}

#[tauri::command]
pub async fn bulk_undo(core: Core<'_>, operation_id: String, undo: Undo) -> Result<Report, String> {
    Ok(bulk::undo(&core, &operation_id, undo).await)
}

#[tauri::command]
pub fn bulk_cancel(core: Core, operation_id: String) {
    core.bulk_operations.cancel(&operation_id);
}

/// Download as ZIP...: a save panel (`Aktar <yyyy-MM-dd>.zip`), then the
/// files streamed into it. None when the panel was cancelled.
#[tauri::command]
pub async fn bulk_zip(window: tauri::WebviewWindow, core: Core<'_>, operation_id: String, items: Vec<ZipItem>) -> Result<Option<Report>, String> {
    use tauri_plugin_dialog::DialogExt;
    if items.len() > bulk::MAX_REMOTE {
        return Err(t!("Select at most {0} uploads for this.", bulk::MAX_REMOTE));
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_file_name(bulk::zip_file_name(now()))
        .add_filter("ZIP", &["zip"])
        .save_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(path) = receiver.await.map_err(|error| error.to_string())? else { return Ok(None) };
    let path = path.into_path().map_err(|error| error.to_string())?;
    bulk::download_zip(&core, &operation_id, items, path).await.map(Some)
}

#[tauri::command]
pub async fn bulk_gallery_hosts(core: Core<'_>, ids: Vec<String>) -> Result<Vec<(String, String, usize)>, ()> {
    crate::commands::in_background(&core, move |core| bulk::gallery_hosts(core, &ids)).await
}

#[tauri::command]
pub async fn bulk_share_gallery(core: Core<'_>, ids: Vec<String>, host_id: String, days: Option<u32>) -> Result<bulk::GalleryMade, String> {
    check_count(&ids)?;
    bulk::share_as_gallery(&core, ids, &host_id, days.filter(|days| *days > 0)).await
}

// MARK: - Galleries

#[tauri::command]
pub async fn gallery_set_closed(core: Core<'_>, id: String, closed: bool) -> Result<(), String> {
    bulk::set_gallery_closed(&core, &id, closed).await
}

#[tauri::command]
pub async fn gallery_delete(core: Core<'_>, id: String) -> Result<(), String> {
    bulk::delete_gallery(&core, &id).await
}

/// Edit Gallery...: its files in order and the uploads that can be added.
#[tauri::command]
pub async fn gallery_edit_load(core: Core<'_>, target: super::gallery_edit::GalleryTarget) -> Result<super::gallery_edit::GalleryEdit, String> {
    super::gallery_edit::load(&core, &target).await
}

/// Edit Gallery...'s Save: the page written again with these files.
#[tauri::command]
pub async fn gallery_edit_save(core: Core<'_>, target: super::gallery_edit::GalleryTarget, ids: Vec<String>) -> Result<(), String> {
    super::gallery_edit::save(&core, &target, ids).await
}

/// The gallery's link, signed again where the host copies temporary links.
#[tauri::command]
pub async fn gallery_link(core: Core<'_>, id: String) -> Result<String, String> {
    let gallery = core.history.library().gallery(&id).ok_or_else(|| t!("It doesn’t exist any more."))?;
    let destination = core.destinations.find(Some(&gallery.destination_id)).filter(|destination| destination.id == gallery.destination_id);
    let destination = destination.ok_or_else(|| t!("This upload’s destination was removed."))?;
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    Ok(bulk::gallery_link(&core, &destination, &storage, &gallery.page_key).await)
}

// MARK: - The bucket browser's selection (3.8)

/// A file selected in the bucket browser.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedObject {
    pub key: String,
    pub size: u64,
}

/// What Move to Folder can take of the bucket browser's selection: objects
/// that are a history record's key follow the share page and short link
/// checks.
#[tauri::command]
pub fn bucket_move_split(core: Core, destination_id: String, keys: Vec<String>) -> Split {
    let mut eligible = Vec::new();
    let mut ineligible = Vec::new();
    let mut counts: HashMap<bulk::Reason, usize> = HashMap::new();
    let destination = core.destinations.find(Some(&destination_id)).filter(|destination| destination.id == destination_id);
    for key in keys {
        let records = core.history.with_object(&destination_id, &key);
        let reason = match &destination {
            None => Some(bulk::Reason::DestinationGone),
            Some(destination) => records.iter().find_map(|record| {
                bulk::eligibility(Action::Move, record, Some(destination), &bulk::Facts { has_short_link: record.short_url.is_some(), ..Default::default() }).err()
            }),
        };
        match reason {
            Some(reason) => {
                *counts.entry(reason).or_default() += 1;
                let name = key.rsplit('/').next().unwrap_or(&key).to_string();
                ineligible.push(bulk::Ineligible { id: key, name, reason });
            }
            None => eligible.push(key),
        }
    }
    let mut reasons: Vec<bulk::ReasonCount> = counts.into_iter().map(|(reason, count)| bulk::ReasonCount { reason, message: reason.message(), count }).collect();
    reasons.sort_by_key(|r| std::cmp::Reverse(r.count));
    Split { links_change: eligible.len(), eligible, ineligible, reasons, app_mode: 0, bytes: 0 }
}

/// Move to Folder... for many objects in the bucket browser: each into
/// `folder` under its own name (the first free `<base>-<n>.<ext>`).
#[tauri::command]
pub async fn bucket_move_many(core: Core<'_>, operation_id: String, destination_id: String, keys: Vec<String>, folder: String) -> Result<Report, String> {
    if keys.len() > bulk::MAX_REMOTE {
        return Err(t!("Select at most {0} uploads for this.", bulk::MAX_REMOTE));
    }
    let folder = crate::bucket::checked_folder(&folder)?;
    let destination = core.destinations.find(Some(&destination_id)).filter(|destination| destination.id == destination_id);
    let destination = destination.ok_or_else(|| t!("This upload’s destination was removed."))?;
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    let prefixes = crate::thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    let mut report = Report { operation_id: operation_id.clone(), ..Default::default() };
    let eligible = bucket_move_split(core.clone(), destination_id.clone(), keys).eligible;
    let total = eligible.len();
    let shared = Arc::new((core.inner().clone(), destination, storage, prefixes));
    // The names given out, and how many are done.
    let progress = Arc::new(Mutex::new((HashSet::<String>::new(), 0)));
    let moved = crate::util::run_ordered(bulk::PER_DESTINATION, eligible, |key| {
        let (shared, progress, operation_id) = (shared.clone(), progress.clone(), operation_id.clone());
        let name = key.rsplit('/').next().unwrap_or(&key).to_string();
        let wanted = format!("{folder}{name}");
        async move {
            let (core, destination, storage, prefixes) = &*shared;
            let result: Result<String, String> = async {
                if wanted == key {
                    return Ok(wanted);
                }
                let mut target = wanted.clone();
                let mut number = 2;
                while !progress.lock().unwrap().0.insert(target.clone()) || storage.object_exists(&target).await.map_err(|error| error.to_string())? {
                    target = crate::trash::candidate(&wanted, number);
                    number += 1;
                }
                match crate::short_links::move_object(core, destination, storage, &key, &target, prefixes).await {
                    Ok(_) => {}
                    Err(crate::bucket::MoveError::Exists) => return Err(t!("An object named “{0}” already exists.", target)),
                    Err(crate::bucket::MoveError::Storage(error)) => return Err(error.to_string()),
                }
                crate::thumbnails::remote::forget(core, &destination.id, &key);
                core.history.object_moved(&key, &target, destination, crate::expiry::is_active(core, &destination.id));
                Ok(target)
            }
            .await;
            let done = {
                let mut progress = progress.lock().unwrap();
                progress.1 += 1;
                progress.1
            };
            core.emit(events::BULK_PROGRESS, bulk::Progress { operation_id, done, total, bytes: 0, total_bytes: 0 });
            (key, name, result)
        }
    })
    .await;
    let mut moves = Vec::new();
    for (key, name, result) in moved {
        match result {
            Ok(target) => {
                report.done.push(key.clone());
                if target != key {
                    moves.push((key, target));
                }
            }
            Err(message) => report.failed.push(bulk::Failure { id: key, name, reason: message }),
        }
    }
    report.output = Some(serde_json::to_string(&moves).unwrap_or_default());
    core.notify(crate::core::events::HISTORY_CHANGED);
    Ok(report)
}

/// Copy Temporary Links for objects in the bucket browser (S3).
#[tauri::command]
pub async fn bucket_temporary_links(core: Core<'_>, destination_id: String, keys: Vec<String>, seconds: u64) -> Result<String, String> {
    let destination = core.destinations.find(Some(&destination_id)).filter(|destination| destination.id == destination_id);
    let destination = destination.ok_or_else(|| t!("This upload’s destination was removed."))?;
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    let s3 = storage.s3_if(destination.capabilities().temporary_links).ok_or_else(|| crate::storage::StorageError::Unsupported.to_string())?;
    let mut links = Vec::new();
    for key in bulk::temporary_link_keys(&keys) {
        links.push(s3.temporary_url(key, seconds.clamp(60, 604_800)).await.map_err(|error| error.to_string())?);
    }
    let text = links.join("\n");
    if !text.is_empty() {
        crate::clipboard::copy(&text);
    }
    Ok(text)
}

/// Share as Gallery from the bucket browser: the host is this destination;
/// objects that are history records are those uploads.
#[tauri::command]
pub async fn bucket_share_gallery(core: Core<'_>, destination_id: String, objects: Vec<SelectedObject>, days: Option<u32>) -> Result<bulk::GalleryMade, String> {
    let mut ids = Vec::new();
    let mut loose = Vec::new();
    for object in objects.into_iter().take(bulk::MAX_GALLERY_FILES) {
        match core.history.with_object(&destination_id, &object.key).into_iter().next() {
            Some(record) => ids.push(record.id),
            None => loose.push(object),
        }
    }
    if loose.is_empty() {
        return bulk::share_as_gallery(&core, ids, &destination_id, days.filter(|days| *days > 0)).await;
    }
    // Objects without a record: a record is made for none of them; the
    // page links them by key like a gallery made at upload.
    bulk::share_objects_as_gallery(&core, &destination_id, ids, loose.into_iter().map(|object| (object.key, object.size)).collect(), days.filter(|days| *days > 0)).await
}

// MARK: - Statistics

#[tauri::command]
pub async fn library_statistics(core: Core<'_>, range: Range) -> Result<Statistics, ()> {
    crate::commands::in_background(&core, move |core| statistics(core, range)).await
}

fn statistics(core: &SharedCore, range: Range) -> Statistics {
    let records = core.history.all();
    let destinations = core.destinations.all();
    let inputs: Vec<stats::DestinationInput> = destinations
        .iter()
        .map(|destination| {
            // The access key id groups destinations into accounts; it's in
            // the credential store, read once here.
            let access_key = crate::credentials::load(&destination.id).ok().map(|credentials| credentials.access_key_id);
            stats::DestinationInput { config: destination, account: stats::account_key(destination, access_key.as_deref()) }
        })
        .collect();
    let settings = core.settings.get();
    let prices = stats::PriceData::load();
    stats::compute(&stats::Inputs {
        records: &records,
        destinations: &inputs,
        now: now(),
        range,
        prices: &prices,
        overrides: &settings.stats_price_overrides,
        counts: &settings.stats_bucket_counts,
        month_of: &stats::local_month,
    })
}

/// Count Everything in the Bucket: every object listed (paged, Cancel, at
/// most 1,000,000), with how much of it is Aktar's own. Kept with its date.
#[tauri::command]
pub async fn stats_count_bucket(core: Core<'_>, operation_id: String, destination_id: String) -> Result<Option<BucketCount>, String> {
    let destination = core.destinations.find(Some(&destination_id)).filter(|destination| destination.id == destination_id);
    let destination = destination.ok_or_else(|| t!("This upload’s destination was removed."))?;
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    let prefixes = crate::thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    let cancel = core.bulk_operations.begin(&operation_id);
    let mut count = BucketCount { counted_at: now(), ..Default::default() };
    let mut token = None;
    loop {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            core.bulk_operations.end(&operation_id);
            return Ok(None);
        }
        let page = match storage.list_recursively("", token.take()).await {
            Ok(page) => page,
            Err(error) => {
                core.bulk_operations.end(&operation_id);
                return Err(error.to_string());
            }
        };
        for object in &page.objects {
            count.objects += 1;
            count.bytes += object.size.max(0) as u64;
            if stats::is_aktar_key(&object.key, &prefixes) {
                count.aktar_objects += 1;
                count.aktar_bytes += object.size.max(0) as u64;
            }
        }
        core.emit(events::BULK_PROGRESS, bulk::Progress { operation_id: operation_id.clone(), done: count.objects as usize, total: 0, bytes: count.bytes, total_bytes: 0 });
        if count.objects >= stats::MAX_COUNTED_OBJECTS {
            count.truncated = true;
            break;
        }
        match page.next_continuation_token {
            Some(next) => token = Some(next),
            None => break,
        }
    }
    core.bulk_operations.end(&operation_id);
    core.settings.update(|settings| {
        settings.stats_bucket_counts.insert(destination.id.clone(), count.clone());
    });
    Ok(Some(count))
}

/// Set Price...: the user's own price for a destination (none clears it).
#[tauri::command]
pub fn stats_set_price(core: Core, destination_id: String, price: Option<PriceOverride>) -> Result<(), String> {
    if let Some(price) = &price {
        if !price.per_gb_month.is_finite() || price.per_gb_month < 0.0 || !["USD", "EUR"].contains(&price.currency.as_str()) {
            return Err(t!("Enter a price per GB-month."));
        }
    }
    core.settings.update(|settings| match price {
        Some(price) => {
            settings.stats_price_overrides.insert(destination_id, price);
        }
        None => {
            settings.stats_price_overrides.remove(&destination_id);
        }
    });
    Ok(())
}

// MARK: - Text index

#[tauri::command]
pub fn text_index_status(core: Core) -> IndexStatus {
    let status = text_index::status(&core);
    if status.enabled && status.pending > 0 {
        core.text_indexer.wake();
    }
    status
}

#[tauri::command]
pub fn text_index_older_uploads(core: Core) -> OlderUploads {
    text_index::older_uploads_plan(&core)
}

#[tauri::command]
pub fn text_index_index_older(core: Core) -> usize {
    text_index::index_older_uploads(&core)
}

#[tauri::command]
pub fn text_index_rebuild(core: Core) -> usize {
    text_index::rebuild(&core)
}

#[tauri::command]
pub fn text_index_clear(core: Core) {
    text_index::clear(&core);
}

// MARK: - Copy and move to another destination

/// The Board's drag to another column (`moving` false) and the Storage
/// map's Move to (`moving` true).
#[tauri::command]
pub async fn library_copy_to(core: Core<'_>, ids: Vec<String>, destination_id: String, moving: bool) -> Result<super::copy_to::CopyReport, String> {
    check_count(&ids)?;
    super::copy_to::copy_to(&core, ids, &destination_id, moving).await
}
