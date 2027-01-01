//! Bucket cleanup (the Mac repo's docs/bucket-cleanup.md): Clean Up… in the
//! bucket browser lists every object of a destination's bucket and finds
//! duplicate files, files no history record knows about (orphans), history
//! records whose files are gone, and the largest files. What the user picks
//! is deleted through the app's normal delete path (to the trash where it's
//! on, docs/trash.md).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use serde::Serialize;

use crate::core::{events, SharedCore};
use crate::destinations::{DestinationConfig, ProviderPreset, StorageKind};
use crate::history::UploadRecord;
use crate::storage::BucketObject;
use crate::t;

/// How many of the largest files are listed.
pub const LARGEST: usize = 100;
/// Check downloads a file only up to this size.
pub const MAX_CHECK_BYTES: u64 = 200 * 1024 * 1024;
/// How many files Check downloads at once.
const CHECKED_AT_ONCE: usize = 4;

/// Whether a destination gets Clean Up…: only a backend that can list, and
/// not the ones whose files are someone else's to name (custom uploaders,
/// Imgur, Immich, Nextcloud shares, pCloud).
pub fn available(destination: &DestinationConfig) -> bool {
    let capabilities = destination.capabilities();
    capabilities.list
        && capabilities.keys
        && !matches!(destination.kind(), StorageKind::Http | StorageKind::Immich | StorageKind::Pcloud)
        && destination.preset != ProviderPreset::Nextcloud
}

/// An object as the sections show it, with the history record that uses
/// its key (when one does).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupObject {
    pub key: String,
    pub size: i64,
    pub last_modified: Option<i64>,
    #[serde(skip)]
    pub etag: Option<String>,
    pub record_id: Option<String>,
    pub record_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    /// Same content for sure (same size and plain MD5 ETag, or checked);
    /// false is "same size, not checked".
    pub identical: bool,
    pub objects: Vec<CleanupObject>,
    /// What Select All but Newest picks (`all_but_newest`).
    pub all_but_newest: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingRecord {
    pub id: String,
    pub name: String,
    pub key: String,
    pub size: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub count: usize,
    pub bytes: u64,
    pub duplicates: Vec<DuplicateGroup>,
    pub orphans: Vec<CleanupObject>,
    pub missing: Vec<MissingRecord>,
    pub largest: Vec<CleanupObject>,
    /// Every file the sections look at, for the Filters tab.
    pub files: Vec<CleanupObject>,
    /// Share pages and captions no record knows whose file is still there,
    /// by that file's key: deleted with it, so none is left behind unseen.
    pub sidecars: HashMap<String, Vec<String>>,
}

/// What the history on this device knows about a destination's keys.
#[derive(Debug, Default)]
pub struct Known {
    /// A record's file: its id and name.
    objects: HashMap<String, (String, String)>,
    /// Share and gallery pages of records, and their captions.
    pages: HashSet<String>,
    /// Trash keys and copies other records keep here.
    others: HashSet<String>,
    /// SHA-256 of what a record uploaded, by key, saving Check a download.
    pub hashes: HashMap<String, String>,
}

impl Known {
    /// `records` is every record on this device, trashed and synced ones
    /// included.
    pub fn new(destination_id: &str, records: &[UploadRecord]) -> Self {
        let mut known = Known::default();
        for record in records {
            for copy in record.mirror_copies.iter().filter(|copy| copy.destination_id == destination_id && !copy.object_key.is_empty()) {
                known.others.insert(copy.object_key.clone());
            }
            if record.destination_id != destination_id {
                continue;
            }
            known.objects.insert(record.object_key.clone(), (record.id.clone(), record.local_filename.clone()));
            if let Some(hash) = &record.content_hash {
                known.hashes.insert(record.object_key.clone(), hash.clone());
            }
            if let Some(page) = &record.share_page_key {
                known.pages.insert(page.clone());
                known.pages.insert(crate::share_page::closed_key(page));
            }
            if let Some(trash_key) = &record.trash_key {
                known.others.insert(trash_key.clone());
            }
            if let Some(captions) = &record.transcript_key {
                known.pages.insert(captions.clone());
            }
        }
        known
    }

    fn knows(&self, key: &str) -> bool {
        self.objects.contains_key(key) || self.pages.contains(key) || self.others.contains(key)
    }

    fn object(&self, object: &BucketObject) -> CleanupObject {
        let record = self.objects.get(&object.key);
        CleanupObject {
            key: object.key.clone(),
            size: object.size,
            last_modified: object.last_modified,
            etag: object.etag.clone(),
            record_id: record.map(|(id, _)| id.clone()),
            record_name: record.map(|(_, name)| name.clone()),
        }
    }
}

/// The file a share page belongs to: `<key>.html`, `<key>.gallery.html`,
/// and a closed link's `.closed` page next to them.
pub fn page_file(key: &str) -> Option<&str> {
    let key = key.strip_suffix(".closed").unwrap_or(key);
    key.strip_suffix(".gallery.html").or_else(|| key.strip_suffix(".html")).filter(|file| !file.is_empty() && !file.ends_with('/'))
}

/// The file captions belong to: `<key>.vtt` where `<key>`'s name has an
/// extension of its own (a `talk.vtt` someone uploaded belongs to nothing).
pub fn captions_file(key: &str) -> Option<&str> {
    let file = key.strip_suffix(".vtt")?;
    file.rsplit('/').next().is_some_and(|name| name.contains('.')).then_some(file)
}

/// A share page's or captions' file.
fn sidecar_file(key: &str) -> Option<&str> {
    page_file(key).or_else(|| captions_file(key))
}

/// Aktar's own folders, never scanned: `.aktar/` (request pages, gallery
/// data, history sync), `.aktar-trash/`, and bucket thumbnails.
fn skipped_folder(key: &str, thumbnail_prefixes: &[String]) -> bool {
    key.starts_with(".aktar/") || crate::trash::is_trash_key(key) || crate::sync::format::is_sync_key(key) || crate::thumbnails::is_thumbnail(key, thumbnail_prefixes)
}

/// An MD5 ETag that says what the content is: 32 hex digits, no `-N`
/// multipart suffix.
pub fn plain_md5(etag: Option<&str>) -> Option<String> {
    let etag = etag?.trim().trim_matches('"').to_ascii_lowercase();
    (etag.len() == 32 && etag.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(etag)
}

/// Works the sections out from the whole listing.
pub fn analyze(listing: &[BucketObject], known: &Known, thumbnail_prefixes: &[String], records: &[UploadRecord], destination_id: &str) -> ScanResult {
    let listed: HashSet<&str> = listing.iter().map(|object| object.key.as_str()).collect();
    let scanned: Vec<&BucketObject> = listing
        .iter()
        .filter(|object| !skipped_folder(&object.key, thumbnail_prefixes))
        .filter(|object| {
            // A share page or captions file is left out while its file is
            // there or a record knows it; only one whose file is gone shows,
            // as an orphan.
            let page_of_present = sidecar_file(&object.key).is_some_and(|file| listed.contains(file)) && !known.objects.contains_key(&object.key);
            !(page_of_present || known.pages.contains(&object.key))
        })
        .collect();
    let mut sidecars: HashMap<String, Vec<String>> = HashMap::new();
    for object in listing.iter().filter(|object| !skipped_folder(&object.key, thumbnail_prefixes)) {
        if let Some(file) = sidecar_file(&object.key).filter(|file| listed.contains(file)) {
            if !known.objects.contains_key(&object.key) && !known.pages.contains(&object.key) {
                sidecars.entry(file.to_string()).or_default().push(object.key.clone());
            }
        }
    }
    let orphans_only: Vec<&BucketObject> = scanned.iter().copied().filter(|object| sidecar_file(&object.key).is_some() && !known.objects.contains_key(&object.key)).collect();
    let files: Vec<&BucketObject> = scanned.iter().copied().filter(|object| !orphans_only.iter().any(|page| page.key == object.key)).collect();

    let mut largest: Vec<CleanupObject> = files.iter().map(|object| known.object(object)).collect();
    largest.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.key.cmp(&b.key)));
    largest.truncate(LARGEST);

    let orphans: Vec<CleanupObject> = scanned.iter().filter(|object| !known.knows(&object.key)).map(|object| known.object(object)).collect();

    let missing = records
        .iter()
        .filter(|record| record.destination_id == destination_id && record.trashed_at.is_none() && !listed.contains(record.object_key.as_str()))
        .map(|record| MissingRecord {
            id: record.id.clone(),
            name: record.local_filename.clone(),
            key: record.object_key.clone(),
            size: record.byte_size,
            created_at: record.created_at,
        })
        .collect();

    ScanResult {
        count: files.len(),
        bytes: files.iter().map(|object| object.size.max(0) as u64).sum(),
        duplicates: duplicates(&files.iter().map(|object| known.object(object)).collect::<Vec<_>>()),
        orphans,
        missing,
        largest,
        files: files.iter().map(|object| known.object(object)).collect(),
        sidecars,
    }
}

/// Objects with the same content: same size and the same plain MD5 ETag
/// are identical; same size without one to compare is "same size, not
/// checked". Empty files are never grouped. Biggest first.
pub fn duplicates(objects: &[CleanupObject]) -> Vec<DuplicateGroup> {
    let mut by_size: HashMap<i64, Vec<&CleanupObject>> = HashMap::new();
    for object in objects.iter().filter(|object| object.size > 0) {
        by_size.entry(object.size).or_default().push(object);
    }
    let mut groups = Vec::new();
    for same_size in by_size.into_values().filter(|objects| objects.len() > 1) {
        let mut by_etag: HashMap<String, Vec<CleanupObject>> = HashMap::new();
        let mut unchecked = Vec::new();
        for object in same_size {
            match plain_md5(object.etag.as_deref()) {
                Some(md5) => by_etag.entry(md5).or_default().push(object.clone()),
                None => unchecked.push(object.clone()),
            }
        }
        groups.extend(by_etag.into_values().filter(|objects| objects.len() > 1).map(|objects| group(true, objects)));
        if unchecked.len() > 1 {
            groups.push(group(false, unchecked));
        }
    }
    // By the space they waste: size times the extra copies.
    let wasted = |group: &DuplicateGroup| group.objects[0].size.max(0) * (group.objects.len() as i64 - 1);
    groups.sort_by(|a, b| wasted(b).cmp(&wasted(a)).then_with(|| a.objects[0].key.cmp(&b.objects[0].key)));
    groups
}

fn group(identical: bool, objects: Vec<CleanupObject>) -> DuplicateGroup {
    let mut group = DuplicateGroup { identical, objects: sorted(objects), all_but_newest: Vec::new() };
    group.all_but_newest = all_but_newest(&group);
    group
}

/// Newest first.
fn sorted(mut objects: Vec<CleanupObject>) -> Vec<CleanupObject> {
    objects.sort_by(|a, b| b.last_modified.cmp(&a.last_modified).then_with(|| a.key.cmp(&b.key)));
    objects
}

/// Select All but Newest: every key of the group but the newest, never one
/// a history record uses (so when every key is used, nothing).
pub fn all_but_newest(group: &DuplicateGroup) -> Vec<String> {
    let newest = group.objects.iter().max_by(|a, b| a.last_modified.cmp(&b.last_modified).then_with(|| b.key.cmp(&a.key)));
    let Some(newest) = newest else { return Vec::new() };
    group.objects.iter().filter(|object| object.key != newest.key && object.record_id.is_none()).map(|object| object.key.clone()).collect()
}

/// What Check found in a "same size, not checked" group.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    /// Keys with the same SHA-256, in groups of two or more: identical.
    pub identical: Vec<Vec<String>>,
    /// Keys that couldn't be hashed (over 200 MB, or the download failed),
    /// still "same size, not checked" when two or more are left.
    pub unchecked: Vec<String>,
}

/// After Check: groups that differ leave, equal ones become identical, and
/// files that match nothing else leave the results.
pub fn regrouped(hashes: &[(String, Option<String>)]) -> Checked {
    let mut by_hash: Vec<(String, Vec<String>)> = Vec::new();
    let mut unchecked = Vec::new();
    for (key, hash) in hashes {
        let Some(hash) = hash else {
            unchecked.push(key.clone());
            continue;
        };
        match by_hash.iter_mut().find(|(known, _)| known == hash) {
            Some((_, keys)) => keys.push(key.clone()),
            None => by_hash.push((hash.clone(), vec![key.clone()])),
        }
    }
    if unchecked.len() < 2 {
        unchecked.clear();
    }
    Checked { identical: by_hash.into_iter().map(|(_, keys)| keys).filter(|keys| keys.len() > 1).collect(), unchecked }
}

fn storage_for(core: &SharedCore, destination_id: &str) -> Result<(DestinationConfig, crate::storage::Backend), String> {
    let gone = || t!("This upload’s destination was removed.");
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == destination_id).ok_or_else(gone)?;
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    Ok((destination, storage))
}

/// Every record here, trashed ones too.
fn all_records(core: &SharedCore) -> Vec<UploadRecord> {
    let mut records = core.history.all();
    for destination in core.destinations.all() {
        records.extend(core.history.trashed(&destination.id));
    }
    records
}

/// Scan: lists the whole bucket, with the count so far as bulk progress
/// (`operation_id`), and works the sections out. None when cancelled.
pub async fn scan(core: &SharedCore, operation_id: &str, destination_id: &str) -> Result<Option<ScanResult>, String> {
    let (destination, storage) = storage_for(core, destination_id)?;
    if !available(&destination) {
        return Err(crate::storage::StorageError::Unsupported.to_string());
    }
    let cancel = core.bulk_operations.begin(operation_id);
    let mut listing = Vec::new();
    let mut token = None;
    let result = loop {
        if cancel.load(Ordering::SeqCst) {
            break Ok(false);
        }
        match storage.list_recursively("", token.take()).await {
            Ok(page) => {
                listing.extend(page.objects);
                let bytes = listing.iter().map(|object| object.size.max(0) as u64).sum();
                core.emit(
                    crate::library::events::BULK_PROGRESS,
                    crate::library::bulk::Progress { operation_id: operation_id.to_string(), done: listing.len(), total: 0, bytes, total_bytes: 0 },
                );
                match page.next_continuation_token {
                    Some(next) => token = Some(next),
                    None => break Ok(true),
                }
            }
            Err(error) => break Err(error.to_string()),
        }
    };
    core.bulk_operations.end(operation_id);
    if !result? {
        return Ok(None);
    }
    let records = all_records(core);
    let known = Known::new(&destination.id, &records);
    let prefixes = crate::thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    Ok(Some(analyze(&listing, &known, &prefixes, &records, &destination.id)))
}

/// Check for a "same size, not checked" group: each file's SHA-256 (a
/// record's `contentHash` where one uses the key, else downloaded when it's
/// at most 200 MB) and the keys that turned out equal.
pub async fn check(core: &SharedCore, destination_id: &str, keys: Vec<String>) -> Result<Checked, String> {
    let (destination, storage) = storage_for(core, destination_id)?;
    let known = Known::new(&destination.id, &all_records(core));
    let folder = std::env::temp_dir().join(format!("aktar-cleanup-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let storage = std::sync::Arc::new(storage);
    let hashes = crate::util::run_ordered(CHECKED_AT_ONCE, keys, |key| {
        let (known, storage, target) = (known.hashes.get(&key).cloned(), storage.clone(), folder.join(crate::util::new_id()));
        async move {
            if known.is_some() {
                return (key, known);
            }
            let hash = match storage.download(&key, &target, MAX_CHECK_BYTES).await {
                Ok(true) => {
                    let hashed = target.clone();
                    tauri::async_runtime::spawn_blocking(move || crate::util::sha256_file(&hashed).ok()).await.ok().flatten()
                }
                _ => None,
            };
            let _ = std::fs::remove_file(&target);
            (key, hash)
        }
    })
    .await;
    let _ = std::fs::remove_dir_all(&folder);
    Ok(regrouped(&hashes))
}

/// A key that couldn't be deleted, and why.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteFailure {
    pub key: String,
    pub error: String,
}

/// Delete Selected: each key through the bucket browser's delete (to the
/// trash where it's on; records at the key marked deleted), four at a time;
/// errors are kept per key and the rest go on.
pub async fn delete(core: &SharedCore, destination_id: &str, keys: Vec<String>) -> Vec<DeleteFailure> {
    let results = core
        .galleries
        .together(
            core,
            crate::util::run_ordered(4, keys, |key| {
                let (core, destination_id) = (core.clone(), destination_id.to_string());
                async move {
                    let result = crate::commands::delete_bucket_object(&core, &destination_id, &key).await;
                    result.err().map(|error| DeleteFailure { key, error })
                }
            }),
        )
        .await;
    let failures = results.into_iter().flatten().collect();
    core.notify(events::HISTORY_CHANGED);
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(key: &str, size: i64, modified: i64, etag: Option<&str>) -> BucketObject {
        BucketObject { key: key.into(), size, last_modified: Some(modified), etag: etag.map(str::to_string) }
    }

    fn record(id: &str, key: &str) -> UploadRecord {
        let mut record = crate::history::test_record(key, "image/png");
        record.id = id.into();
        record.object_key = key.into();
        record
    }

    const MD5_A: &str = "0cc175b9c0f1b6a831c399e269772661";
    const MD5_B: &str = "92eb5ffee6ae2fec3ad71c777531578f";

    #[test]
    fn groups_duplicates_by_size_and_etag() {
        let listing = [
            object("a.png", 10, 1, Some(MD5_A)),
            object("copy/a.png", 10, 2, Some(&format!("\"{}\"", MD5_A.to_uppercase()))),
            object("b.png", 10, 3, Some(MD5_B)),
            // Multipart ETags say nothing about the content.
            object("big1.mov", 99, 1, Some("d41d8cd98f00b204e9800998ecf8427e-3")),
            object("big2.mov", 99, 2, Some("aaaa8cd98f00b204e9800998ecf8427e-3")),
            // WebDAV, SFTP, FTP: no hashes.
            object("lone.txt", 5, 1, None),
            object("empty1", 0, 1, Some(MD5_A)),
            object("empty2", 0, 2, Some(MD5_A)),
        ];
        let known = Known::default();
        let result = analyze(&listing, &known, &[], &[], "D1");
        assert_eq!(result.duplicates.len(), 2);
        let multipart = &result.duplicates[0];
        assert!(!multipart.identical, "same size, not checked");
        assert_eq!(multipart.objects.iter().map(|object| object.key.as_str()).collect::<Vec<_>>(), ["big2.mov", "big1.mov"]);
        let identical = &result.duplicates[1];
        assert!(identical.identical);
        assert_eq!(identical.objects.iter().map(|object| object.key.as_str()).collect::<Vec<_>>(), ["copy/a.png", "a.png"]);
        // Zero bytes are never grouped, b.png has no twin.
        assert!(result.duplicates.iter().all(|group| group.objects.iter().all(|object| object.size > 0 && object.key != "b.png")));
        assert_eq!(result.count, 8);
        assert_eq!(result.largest[0].key, "big1.mov");
    }

    #[test]
    fn regroups_after_a_hash_check() {
        let hashes = [
            ("a".to_string(), Some("h1".to_string())),
            ("b".to_string(), Some("h2".to_string())),
            ("c".to_string(), Some("h1".to_string())),
            ("d".to_string(), None),
        ];
        let checked = regrouped(&hashes);
        assert_eq!(checked.identical, vec![vec!["a".to_string(), "c".to_string()]]);
        assert!(checked.unchecked.is_empty(), "a lone file that couldn't be hashed leaves");
        assert_eq!(regrouped(&hashes[..2]), Checked { identical: Vec::new(), unchecked: Vec::new() }, "groups that differ are removed");
        let big = [("x".to_string(), None), ("y".to_string(), None), ("z".to_string(), Some("h".to_string()))];
        assert_eq!(regrouped(&big).unchecked, ["x", "y"]);
    }

    #[test]
    fn finds_orphans_with_pages_thumbnails_trash_and_copies() {
        let mut uploaded = record("R1", "2026/a.png");
        uploaded.share_page_key = Some("2026/a.png.html".into());
        let mut trashed = record("R2", "old.png");
        trashed.trashed_at = Some(5);
        trashed.trash_key = Some(".aktar-trash/2026-12-01/old.png".into());
        // Another destination's record whose copy lives in this bucket.
        let mut elsewhere = record("R3", "x.png");
        elsewhere.destination_id = "D2".into();
        elsewhere.mirror_copies = vec![crate::history::MirrorCopy {
            destination_id: "D1".into(),
            destination_name: "Here".into(),
            object_key: "backup/x.png".into(),
            url: String::new(),
            status: crate::history::CopyStatus::Done,
            error: None,
        }];
        let records = vec![uploaded, trashed, elsewhere];
        let listing = [
            object("2026/a.png", 4, 1, None),
            object("2026/a.png.html", 1, 1, None),
            object(".thumbs/2026/a.webp", 1, 1, None),
            object(".aktar-trash/2026-12-01/old.png", 4, 1, None),
            object(".aktar/requests/r.html", 1, 1, None),
            object("backup/x.png", 4, 1, None),
            object("stranger.zip", 4, 1, None),
            // A page whose file is gone, no record: found as an orphan.
            object("gone.png.gallery.html", 1, 1, None),
            // A page whose file is there: skipped.
            object("stranger.zip.html", 1, 1, None),
        ];
        let known = Known::new("D1", &records);
        let result = analyze(&listing, &known, &[".thumbs/".to_string()], &records, "D1");
        let orphans: Vec<&str> = result.orphans.iter().map(|object| object.key.as_str()).collect();
        assert_eq!(orphans, ["stranger.zip", "gone.png.gallery.html"]);
        // Nothing of Aktar's own is in the counts either.
        assert_eq!(result.count, 3);
        assert!(result.largest.iter().all(|object| !object.key.ends_with(".html")));
        assert_eq!(result.largest.iter().find(|object| object.key == "2026/a.png").unwrap().record_name.as_deref(), Some("2026/a.png"));
        assert_eq!(page_file("a.png.html.closed"), Some("a.png"));
        assert_eq!(page_file("a.gallery.html"), Some("a"));
        assert_eq!(page_file("notes.txt"), None);
    }

    #[test]
    fn captions_belong_to_their_file() {
        let mut one = record("R1", "v/one.mp4");
        one.transcript_key = Some("v/one.mp4.vtt".into());
        let mut gone = record("R2", "v/gone.mp4");
        gone.transcript_key = Some("v/gone.mp4.vtt".into());
        let records = vec![one, gone, record("R3", "subs/talk.vtt")];
        let listing = [
            object("v/one.mp4", 10, 1, None),
            object("v/one.mp4.vtt", 229, 1, Some(MD5_A)),
            object("v/two.mp4", 20, 1, None),
            object("v/two.mp4.vtt", 229, 1, Some(MD5_A)),
            object("v/gone.mp4.vtt", 229, 1, Some(MD5_A)),
            object("lost.mp4.vtt", 229, 1, Some(MD5_A)),
            object("subs/talk.vtt", 229, 1, Some(MD5_A)),
        ];
        let known = Known::new("D1", &records);
        let result = analyze(&listing, &known, &[], &records, "D1");
        // Captions beside their video or known to a record are part of it: no duplicates of each other.
        assert!(result.duplicates.is_empty(), "{:?}", result.duplicates);
        let orphans: Vec<&str> = result.orphans.iter().map(|object| object.key.as_str()).collect();
        assert_eq!(orphans, ["v/two.mp4", "lost.mp4.vtt"]);
        assert_eq!(result.count, 3);
        // Unknown captions of a file still there go with it when it's deleted; a record's never.
        assert_eq!(result.sidecars, HashMap::from([("v/two.mp4".to_string(), vec!["v/two.mp4.vtt".to_string()])]));
        assert_eq!(captions_file("a/b.mp4.vtt"), Some("a/b.mp4"));
        assert_eq!(captions_file("subs.vtt"), None);
        assert_eq!(captions_file("a/b.mp4"), None);
    }

    #[test]
    fn finds_missing_files() {
        let mut trashed = record("R2", "trashed.png");
        trashed.trashed_at = Some(5);
        let mut other = record("R3", "other.png");
        other.destination_id = "D2".into();
        let records = vec![record("R1", "here.png"), record("R4", "gone.png"), trashed, other];
        let listing = [object("here.png", 4, 1, None)];
        let result = analyze(&listing, &Known::new("D1", &records), &[], &records, "D1");
        assert_eq!(result.missing.iter().map(|missing| missing.id.as_str()).collect::<Vec<_>>(), ["R4"]);
    }

    #[test]
    fn select_all_but_newest_never_selects_a_used_key() {
        let item = |key: &str, modified: i64, record: Option<&str>| CleanupObject {
            key: key.into(),
            size: 10,
            last_modified: Some(modified),
            etag: None,
            record_id: record.map(str::to_string),
            record_name: record.map(str::to_string),
        };
        let mixed = group(true, vec![item("new", 3, None), item("mid", 2, Some("R1")), item("old", 1, None)]);
        assert_eq!(all_but_newest(&mixed), ["old"]);
        assert_eq!(mixed.all_but_newest, ["old"]);
        let used = group(true, vec![item("new", 3, Some("R1")), item("old", 1, Some("R2"))]);
        assert!(all_but_newest(&used).is_empty());
        // The newest is kept even when a record uses an older one only.
        let newest_free = group(true, vec![item("old", 1, Some("R1")), item("new", 3, None)]);
        assert!(all_but_newest(&newest_free).is_empty());
        assert_eq!(plain_md5(Some(MD5_A)).as_deref(), Some(MD5_A));
        assert_eq!(plain_md5(Some("abc-2")), None);
    }
}
