//! Copies to other destinations (the Mac repo's
//! docs/mirror-destinations.md): once an upload is done, the bytes that
//! went up are copied to each of its destination's mirrors, in the
//! background and one at a time, and each copy is kept on the record as
//! `mirror_copies`. A copy never delays or fails the upload itself. Only
//! the key comes from the mirror's settings (its path template): no share
//! page, short link, hooks, image processing or bucket thumbnails there.
//!
//! The bytes wait in `mirror-staging/<record id>` (a hard link where the
//! file system has them) until every copy is done or failed, so copies left
//! pending when the app quits go on at the next start. When that file is
//! gone, the record's own file is downloaded instead.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use tauri::Manager;

use crate::core::{events, SharedCore};
use crate::destinations::DestinationConfig;
use crate::history::{CopyStatus, MirrorCopy, UploadRecord};
use crate::library::gallery_keeper::LostFile;
use crate::output::{self, ContentHashes};
use crate::t;

/// Where a copy's key comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// The mirror's own path template.
    Template,
    /// The same key as the upload (a folder's file keeping its structure,
    /// an exact key, an encrypted file's random key), without its
    /// `tmp/{N}d/` folder: the mirror's own rules decide how long it stays.
    Same(String),
}

/// The key an upload's file goes to on `mirror`. `hashes` is needed when
/// the template has `{md5}` or `{sha256}`.
pub fn copy_key(source: &KeySource, mirror: &DestinationConfig, filename: &str, hashes: Option<&ContentHashes>) -> String {
    match source {
        KeySource::Same(key) => without_expiry(key),
        KeySource::Template => output::generate_key(&mirror.object_path_template, filename, hashes),
    }
}

/// `key` without the `tmp/{N}d/` folder an expiring upload is put in.
pub fn without_expiry(key: &str) -> String {
    match crate::expiry::days_in_key(key) {
        Some(days) => key.strip_prefix(&crate::expiry::prefix(days)).unwrap_or(key).to_string(),
        None => key.to_string(),
    }
}

/// The copies an upload gets, all pending. A key that needs the file's
/// hashes is left empty, to be worked out when the copy is made.
pub fn planned(source: &KeySource, mirrors: &[DestinationConfig], filename: &str) -> Vec<MirrorCopy> {
    mirrors
        .iter()
        .map(|mirror| {
            let needs_hashes = *source == KeySource::Template && output::uses_hashes(&mirror.object_path_template);
            let object_key = if needs_hashes { String::new() } else { copy_key(source, mirror, filename, None) };
            MirrorCopy {
                destination_id: mirror.id.clone(),
                destination_name: mirror.name.clone(),
                url: if object_key.is_empty() { String::new() } else { output::resolve_public_url(&mirror.public_base_url, &object_key) },
                object_key,
                status: CopyStatus::Pending,
                error: None,
            }
        })
        .collect()
}

/// The copies a failed one's Retry Copies sends again: every failed copy
/// becomes pending. False when nothing failed.
pub fn retried(copies: &mut [MirrorCopy]) -> bool {
    let mut any = false;
    for copy in copies.iter_mut().filter(|copy| copy.status == CopyStatus::Failed) {
        copy.status = CopyStatus::Pending;
        copy.error = None;
        any = true;
    }
    any
}

/// Replace File writes the copies again at their keys: every copy that
/// was made becomes pending.
pub fn replaced(copies: &mut [MirrorCopy]) -> bool {
    let mut any = false;
    for copy in copies.iter_mut().filter(|copy| copy.status == CopyStatus::Done) {
        copy.status = CopyStatus::Pending;
        any = true;
    }
    any
}

fn staging_dir(core: &SharedCore) -> Option<PathBuf> {
    core.app.path().app_local_data_dir().ok().map(|folder| folder.join("mirror-staging"))
}

fn staged_path(core: &SharedCore, record_id: &str) -> Option<PathBuf> {
    staging_dir(core).map(|folder| folder.join(record_id))
}

/// Keeps the bytes for the copies: a hard link to `source` where the file
/// system makes one (no extra room), else a copy.
pub fn stage(source: &Path, target: &Path) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(target);
    std::fs::hard_link(source, target).or_else(|_| std::fs::copy(source, target).map(|_| ()))
}

/// The records whose copies are being made right now, so one record never
/// has two runs at once.
fn running() -> &'static Mutex<HashSet<String>> {
    static RUNNING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// Starts the copies of a finished upload: `sent` is the file whose bytes
/// went up (converted, watermarked, encrypted: exactly those).
pub fn start(core: &SharedCore, record: &UploadRecord, mirrors: &[DestinationConfig], source: &KeySource, sent: &Path) {
    if mirrors.is_empty() || record.id.is_empty() {
        return;
    }
    let copies = planned(source, mirrors, &record.local_filename);
    if let Some(target) = staged_path(core, &record.id) {
        if let Err(error) = stage(sent, &target) {
            log::warn!("Could not keep the file for its copies: {error}");
        }
    }
    core.history.set_mirror_copies(&record.id, &copies);
    core.notify(events::HISTORY_CHANGED);
    spawn(core, &record.id, Some(source.clone()));
}

/// Replace File: the copies that were made are written again with the new
/// bytes, at their keys.
pub fn replace(core: &SharedCore, record_id: &str, sent: &Path) {
    let Some(record) = core.history.get(record_id) else { return };
    let mut copies = record.mirror_copies.clone();
    if !replaced(&mut copies) {
        return;
    }
    if let Some(target) = staged_path(core, record_id) {
        if let Err(error) = stage(sent, &target) {
            log::warn!("Could not keep the file for its copies: {error}");
        }
    }
    core.history.set_mirror_copies(record_id, &copies);
    core.notify(events::HISTORY_CHANGED);
    spawn(core, record_id, None);
}

/// Retry Copies: the failed copies are tried again.
pub fn retry(core: &SharedCore, record_id: &str) -> Result<(), String> {
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let mut copies = record.mirror_copies.clone();
    if retried(&mut copies) {
        core.history.set_mirror_copies(record_id, &copies);
        core.notify(events::HISTORY_CHANGED);
        spawn(core, record_id, None);
    }
    Ok(())
}

/// At launch: copies left pending when the app quit go on, and staged
/// files nothing waits for any more are removed.
pub fn resume(core: &SharedCore) {
    let pending = core.history.with_pending_copies();
    if let Some(folder) = staging_dir(core) {
        if let Ok(entries) = std::fs::read_dir(&folder) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !pending.contains(&name) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
    for record_id in pending {
        spawn(core, &record_id, None);
    }
}

fn spawn(core: &SharedCore, record_id: &str, source: Option<KeySource>) {
    if !running().lock().unwrap().insert(record_id.to_string()) {
        return;
    }
    let (core, record_id) = (core.clone(), record_id.to_string());
    tauri::async_runtime::spawn(async move {
        run(&core, &record_id, source).await;
        running().lock().unwrap().remove(&record_id);
        // A retry asked for while this run was on its last copy.
        if core.history.get(&record_id).is_some_and(|record| record.mirror_copies.iter().any(|copy| copy.status == CopyStatus::Pending)) {
            spawn(&core, &record_id, None);
        }
    });
}

/// Makes the record's pending copies, one at a time, saving each result.
async fn run(core: &SharedCore, record_id: &str, source: Option<KeySource>) {
    let mut source_file: Option<Result<PathBuf, String>> = None;
    let mut hashes: Option<Option<ContentHashes>> = None;
    while let Some(record) = core.history.get(record_id) {
        let Some(index) = record.mirror_copies.iter().position(|copy| copy.status == CopyStatus::Pending) else { break };
        let mut copy = record.mirror_copies[index].clone();
        let file = match &source_file {
            Some(file) => file.clone(),
            None => {
                let file = local_file(core, &record).await;
                source_file = Some(file.clone());
                file
            }
        };
        let result = match file {
            Err(message) => Err(message),
            Ok(path) => {
                let mirror = core.destinations.all().into_iter().find(|destination| destination.id == copy.destination_id);
                match mirror {
                    None => Err(t!("This upload’s destination was removed.")),
                    Some(mirror) => {
                        if copy.object_key.is_empty() {
                            // Only a template with one of them left the
                            // key for now (`planned`); which one, another
                            // copy's may differ in.
                            if hashes.is_none() {
                                let hashed = path.clone();
                                hashes = Some(tauri::async_runtime::spawn_blocking(move || crate::util::content_hashes(&hashed, true).ok()).await.ok().flatten());
                            }
                            let key_source = source.clone().unwrap_or(KeySource::Template);
                            copy.object_key = copy_key(&key_source, &mirror, &record.local_filename, hashes.clone().flatten().as_ref());
                            copy.url = output::resolve_public_url(&mirror.public_base_url, &copy.object_key);
                        }
                        let content_type = if record.encrypted { "application/octet-stream".to_string() } else { output::content_type(&record.local_filename) };
                        put(core, &mirror, &path, &copy.object_key, &content_type).await
                    }
                }
            }
        };
        match result {
            Ok((key, url)) => {
                copy.object_key = key;
                copy.url = url;
                copy.status = CopyStatus::Done;
                copy.error = None;
            }
            Err(message) => {
                log::warn!("Could not copy {} to {}: {message}", record.local_filename, copy.destination_name);
                copy.status = CopyStatus::Failed;
                copy.error = Some(message);
            }
        }
        // Read again: Delete or Retry Copies may have changed the record
        // meanwhile.
        let Some(mut latest) = core.history.get(record_id) else { break };
        let Some(slot) = latest.mirror_copies.iter_mut().find(|other| other.destination_id == copy.destination_id && other.status == CopyStatus::Pending) else {
            break;
        };
        *slot = copy;
        core.history.set_mirror_copies(record_id, &latest.mirror_copies);
        core.notify(events::HISTORY_CHANGED);
    }
    if let Some(staged) = staged_path(core, record_id) {
        let _ = std::fs::remove_file(staged);
    }
}

/// The bytes to copy: the staged file, else the record's own file
/// downloaded from its destination.
async fn local_file(core: &SharedCore, record: &UploadRecord) -> Result<PathBuf, String> {
    let gone = || t!("The original file is gone.");
    let target = staged_path(core, &record.id).ok_or_else(gone)?;
    if target.is_file() {
        return Ok(target);
    }
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id).ok_or_else(gone)?;
    if !destination.capabilities().keys {
        return Err(gone());
    }
    let credentials = crate::credentials::load(&destination.id).map_err(|_| gone())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|_| gone())?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|_| gone())?;
    }
    match storage.download(&record.object_key, &target, u64::MAX).await {
        Ok(true) => Ok(target),
        _ => {
            let _ = std::fs::remove_file(&target);
            Err(gone())
        }
    }
}

/// Writes `path` to `key` on `mirror`, in parts when it's big and the
/// storage takes them. The key and link it got: a custom uploader's server
/// names the file itself.
async fn put(core: &SharedCore, mirror: &DestinationConfig, path: &Path, key: &str, content_type: &str) -> Result<(String, String), String> {
    let credentials = crate::credentials::load(&mirror.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(mirror, &credentials).map_err(|error| error.to_string())?;
    if mirror.capabilities().keys {
        crate::bucket::check_not_sync(key)?;
    }
    let size = std::fs::metadata(path).map_err(|error| error.to_string())?.len();
    let progress = Arc::new(crate::storage::Progress::default());
    if let Some(parts) = storage.s3_if(mirror.capabilities().multipart).filter(|_| size > crate::storage::SINGLE_UPLOAD_LIMIT) {
        let session = crate::multipart::start(parts, &core.upload_sessions, &mirror.id, &mirror.bucket, key, content_type, size, None, None, None)
            .await
            .map_err(|error| error.to_string())?;
        crate::multipart::upload(parts, &core.upload_sessions, session, path, content_type, false, progress, false)
            .await
            .map_err(|error| error.to_string())?;
        return Ok((key.to_string(), output::resolve_public_url(&mirror.public_base_url, key)));
    }
    let result = storage.upload(path, key, content_type, progress, false).await.map_err(|error| error.to_string())?;
    let url = if mirror.capabilities().keys && mirror.capabilities().key_links {
        output::resolve_public_url(&mirror.public_base_url, &result.object_key)
    } else {
        result.public_url.clone()
    };
    Ok((result.object_key, url))
}

/// Deletes an upload's copies that were made (Delete Copies Too): to the
/// mirror's trash when it has Trash on, else for good. A copy that can't be
/// deleted is logged and left; the upload's own delete went through.
pub async fn delete_copies(core: &SharedCore, copies: &[MirrorCopy]) {
    let all = core.destinations.all();
    for copy in copies.iter().filter(|copy| copy.status == CopyStatus::Done) {
        let Some(mirror) = all.iter().find(|destination| destination.id == copy.destination_id) else { continue };
        if !mirror.capabilities().keys || !mirror.capabilities().delete {
            continue;
        }
        let result = async {
            let credentials = crate::credentials::load(&mirror.id).map_err(|error| error.to_string())?;
            let storage = crate::storage::backend(mirror, &credentials).map_err(|error| error.to_string())?;
            if crate::trash::key_goes_to_trash(mirror, &copy.object_key) && mirror.capabilities().list {
                crate::trash::trash_object(core, &copy.object_key, mirror, &storage).await.map_err(|error| error.to_string())?;
                Ok(false)
            } else {
                let lost = LostFile::at(&core.history, &copy.object_key, mirror);
                let prefixes = crate::thumbnails::bucket_prefixes(mirror, &all);
                crate::bucket::delete_object(&storage, &copy.object_key, &prefixes).await.map_err(|error| error.to_string())?;
                core.galleries.lost(core, lost).await;
                Ok::<bool, String>(true)
            }
        }
        .await;
        match result {
            // Deleted for good: an Edge mirror's Worker forgets the copy (and closes its limit), like any other delete.
            Ok(true) => crate::edge::links::object_deleted(core, mirror, &copy.object_key, &[]),
            Ok(false) => {}
            Err(error) => log::warn!("Could not delete the copy on {}: {error}", copy.destination_name),
        }
    }
}

/// Whether a failed upload goes to the destination's fallback: not when it
/// was refused by a rule (size, type, the Before Upload script), not for a
/// Replace File (it must stay on its key) or an exact key, not for a file
/// request's file, and not while offline (the upload waits for the
/// network instead). Cancelled uploads never get here.
pub fn takes_fallback(input: &crate::uploads::UploadInput, refused: bool, offline: bool) -> bool {
    !refused && !offline && input.replacing.is_none() && input.object_key.is_none() && input.request.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirror(id: &str, template: &str) -> DestinationConfig {
        let mut destination: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": id, "name": format!("Mirror {id}"), "preset": "amazonS3", "endpoint": "", "region": "us-east-1", "bucket": "b",
            "publicBaseURL": format!("https://{id}.example.com"), "objectPathTemplate": template, "forcePathStyle": false, "isDefault": false
        }))
        .unwrap();
        destination.sanitize();
        destination
    }

    #[test]
    fn copy_keys_come_from_the_mirror_template() {
        let backup = mirror("B", "backup/{filename}.{ext}");
        let copies = planned(&KeySource::Template, std::slice::from_ref(&backup), "shot.png");
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].object_key, "backup/shot.png");
        assert_eq!(copies[0].url, "https://B.example.com/backup/shot.png");
        assert_eq!(copies[0].status, CopyStatus::Pending);
        assert_eq!(copies[0].destination_name, "Mirror B");
        // A template with hashes waits for the bytes.
        let hashed = mirror("C", "{sha256}.{ext}");
        let copies = planned(&KeySource::Template, std::slice::from_ref(&hashed), "shot.png");
        assert_eq!(copies[0].object_key, "");
        let hashes = ContentHashes { md5: "m".into(), sha256: "abc".into() };
        assert_eq!(copy_key(&KeySource::Template, &hashed, "shot.png", Some(&hashes)), "abc.png");
        // A folder's file keeps its path, without the expiry folder.
        let same = KeySource::Same("tmp/7d/album/a.png".into());
        assert_eq!(copy_key(&same, &backup, "a.png", None), "album/a.png");
        assert_eq!(without_expiry("2026/12/x.png"), "2026/12/x.png");
    }

    #[test]
    fn copies_the_bytes_that_went_up() {
        let folder = std::env::temp_dir().join(format!("aktar-mirror-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let sent = folder.join("converted.webp");
        std::fs::write(&sent, b"processed bytes").unwrap();
        let staged = folder.join("staging").join("RECORD");
        stage(&sent, &staged).unwrap();
        // The scratch file goes when the upload's done; the staged bytes stay.
        std::fs::remove_file(&sent).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"processed bytes");
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn retries_failed_copies_and_replaces_done_ones() {
        let copy = |status: CopyStatus| MirrorCopy {
            destination_id: "B".into(),
            destination_name: "B".into(),
            object_key: "k".into(),
            url: "u".into(),
            status,
            error: (status == CopyStatus::Failed).then(|| "boom".into()),
        };
        let mut copies = vec![copy(CopyStatus::Done), copy(CopyStatus::Failed)];
        assert!(retried(&mut copies));
        assert_eq!(copies[0].status, CopyStatus::Done);
        assert_eq!(copies[1].status, CopyStatus::Pending);
        assert_eq!(copies[1].error, None);
        assert!(!retried(&mut copies));
        assert!(replaced(&mut copies));
        assert!(copies.iter().all(|copy| copy.status == CopyStatus::Pending));
    }

    #[test]
    fn falls_back_only_when_the_spec_says() {
        let input = crate::uploads::UploadInput::from_path(PathBuf::from("/tmp/a.png"));
        assert!(takes_fallback(&input, false, false), "a server error");
        assert!(!takes_fallback(&input, true, false), "refused by a rule");
        assert!(!takes_fallback(&input, false, true), "offline: waits for the network");
        let replacing = crate::uploads::UploadInput { replacing: Some(crate::uploads::Replacing { record_id: None }), object_key: Some("a.png".into()), ..input.clone() };
        assert!(!takes_fallback(&replacing, false, false), "Replace File");
        let request = crate::uploads::UploadInput {
            request: Some(crate::uploads::RequestSource { request_id: "R".into(), title: String::new(), note: None }),
            ..input.clone()
        };
        assert!(!takes_fallback(&request, false, false), "a file request's file");
    }

    #[test]
    fn records_copies_as_the_spec_writes_them() {
        let copies = vec![MirrorCopy {
            destination_id: "B".into(),
            destination_name: "Backup".into(),
            object_key: "a.png".into(),
            url: "https://b/a.png".into(),
            status: CopyStatus::Failed,
            error: Some("Access denied".into()),
        }];
        let stored = MirrorCopy::stored(&copies).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&stored).unwrap(),
            serde_json::json!([{ "destinationId": "B", "destinationName": "Backup", "objectKey": "a.png", "url": "https://b/a.png", "status": "failed", "error": "Access denied" }])
        );
        assert_eq!(MirrorCopy::read(Some(&stored)), copies);
        // An entry a newer version wrote that this one can't read is left out.
        assert_eq!(MirrorCopy::read(Some(r#"[{"status":"queued"}]"#)), Vec::new());
        assert_eq!(MirrorCopy::stored(&[]), None);
    }
}
