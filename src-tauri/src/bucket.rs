//! Bucket-browser helpers shared by the Library window and the local API.
//! S3 has no real folders: a "folder" is a key prefix ending in "/".

use crate::storage::{Backend, StorageError};
use crate::t;
use crate::util::split_extension;

/// "" for the bucket root, otherwise "a/b/" with exactly one trailing slash.
pub fn normalized_folder(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

/// Checks a key, prefix, or folder name the user typed (the bucket
/// browser, the local API): no "/" at the start, no "." or ".." folders,
/// no empty folder names ("a//b"), no "\" or ":" (which Windows reads as
/// path separators and drives, wherever a key's name becomes a file), and no
/// control characters. A trailing "/" (a folder) is fine.
pub fn check_key(key: &str) -> Result<(), String> {
    check_not_sync(key)?;
    let segments: Vec<&str> = key.split('/').collect();
    let last = segments.len() - 1;
    let valid = !key.starts_with('/')
        && !key.chars().any(|c| c.is_control() || c == '\\' || c == ':')
        && segments
            .iter()
            .enumerate()
            .all(|(index, segment)| !matches!(*segment, "." | "..") && (!segment.is_empty() || index == last));
    if valid {
        Ok(())
    } else {
        Err(t!("“{0}” can’t be used as a name in the bucket. Leave out a “/” at the start, “.” and “..” as folder names, empty folder names (“//”), “\\” and “:”, and control characters.", key))
    }
}

/// History sync's folder (`.aktar/sync/`) is Aktar's own: nothing is
/// uploaded, renamed, moved or deleted there by key (docs/history-sync.md,
/// "Hiding and protecting .aktar/sync/").
pub fn check_not_sync(key: &str) -> Result<(), String> {
    if crate::sync::format::is_sync_key(key) {
        Err(t!("That folder holds History Sync’s data. Pick another one."))
    } else {
        Ok(())
    }
}

/// Whether `key` has a "." or ".." segment, which a server or an HTTP
/// client could resolve to another object (or outside a WebDAV root).
pub fn has_dot_segment(key: &str) -> bool {
    key.split('/').any(|segment| matches!(segment, "." | ".."))
}

/// Checks the key of an object that's already there (the local API's
/// delete, move source, replace, thumbnail and link routes), as the Mac
/// app does: buckets can hold keys with empty segments, a leading "/",
/// "\" or ":", so only what could be resolved to another object is
/// refused: "." and ".." segments, and control characters (in the Mac
/// app's words).
pub fn check_existing_key(key: &str) -> Result<(), String> {
    check_not_sync(key)?;
    if key.chars().any(char::is_control) {
        Err(t!("A name or path can’t contain control characters."))
    } else if has_dot_segment(key) {
        Err(t!("A name or path can’t have “.” or “..” as a folder or file name."))
    } else {
        Ok(())
    }
}

/// A folder the user typed, checked with `check_key`: "" for the bucket
/// root ("", or a lone "/"), otherwise "a/b/" with exactly one trailing slash.
pub fn checked_folder(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    // A lone "/" is the bucket root too, as the Raycast extension sends it.
    if trimmed.is_empty() || trimmed == "/" {
        return Ok(String::new());
    }
    check_key(trimmed)?;
    Ok(normalized_folder(trimmed))
}

pub fn folder_display_name(folder: &str) -> &str {
    let without_slash = folder.strip_suffix('/').unwrap_or(folder);
    without_slash.rsplit('/').next().unwrap_or(without_slash)
}

/// How many numbered names (" 2" to " 999") are tried before a random one.
const MAX_NUMBERED: u32 = 999;

/// Keeps the file's own name, adding " 2", " 3"... when it's taken (or
/// already `claimed` by another file in the same batch) so nothing is
/// overwritten. Past " 999" the name gets a random suffix instead, and
/// when even that is taken it's an error, never a taken name.
pub async fn available_key(
    storage: &Backend,
    filename: &str,
    folder: &str,
    claimed: &[String],
) -> Result<String, StorageError> {
    available_key_where(storage, filename, folder, |key| !claimed.iter().any(|claimed| claimed == key)).await
}

/// `available_key` that tries only the names `may_try` lets it: asked right
/// before the storage is, so it can claim the name.
pub async fn available_key_where(
    storage: &Backend,
    filename: &str,
    folder: &str,
    may_try: impl Fn(&str) -> bool,
) -> Result<String, StorageError> {
    let mut counter = 1;
    loop {
        let candidate = numbered_key(folder, filename, counter);
        if may_try(&candidate) && !storage.object_exists(&candidate).await? {
            return Ok(candidate);
        }
        if counter >= MAX_NUMBERED {
            break;
        }
        counter += 1;
    }
    let suffix: String = uuid::Uuid::new_v4().simple().to_string().chars().take(8).collect();
    let candidate = suffixed_key(folder, filename, &suffix);
    if may_try(&candidate) && !storage.object_exists(&candidate).await? {
        return Ok(candidate);
    }
    Err(StorageError::Unknown(t!("An object named “{0}” already exists.", format!("{folder}{filename}"))))
}

/// `available_key` for many files, (name, folder) each: a key of its own
/// for every one, in their order. Most names are free, so each file's own
/// one is looked up first, a few at a time.
pub async fn available_keys(storage: &std::sync::Arc<Backend>, files: &[(String, String)]) -> Result<Vec<String>, StorageError> {
    let taken = crate::util::run_ordered(4, files.iter().map(|(name, folder)| numbered_key(folder, name, 1)), |key| {
        let storage = storage.clone();
        async move { storage.object_exists(&key).await }
    })
    .await;
    let mut keys = Vec::with_capacity(files.len());
    let mut claimed = std::collections::HashSet::new();
    for ((name, folder), taken) in files.iter().zip(taken) {
        let mut key = numbered_key(folder, name, 1);
        if taken? || claimed.contains(&key) {
            key = available_key(storage, name, folder, &keys).await?;
        }
        claimed.insert(key.clone());
        keys.push(key);
    }
    Ok(keys)
}

/// "a.png" in `folder` for 1, "a 2.png" for 2, and so on.
fn numbered_key(folder: &str, filename: &str, counter: u32) -> String {
    if counter <= 1 {
        format!("{folder}{filename}")
    } else {
        suffixed_key(folder, filename, &counter.to_string())
    }
}

fn suffixed_key(folder: &str, filename: &str, suffix: &str) -> String {
    match split_extension(filename) {
        (base, "") => format!("{folder}{base} {suffix}"),
        (base, ext) => format!("{folder}{base} {suffix}.{ext}"),
    }
}

/// A key's folder ("" or "a/b/") and name.
pub fn split_key(key: &str) -> (&str, &str) {
    match key.rfind('/') {
        Some(slash) => key.split_at(slash + 1),
        None => ("", key),
    }
}

pub enum MoveError {
    Exists,
    Storage(StorageError),
}

impl From<StorageError> for MoveError {
    fn from(error: StorageError) -> Self {
        MoveError::Storage(error)
    }
}

/// Renames or moves an object. S3 does this as a copy followed by a delete,
/// and refuses to overwrite something already at `new_key`. Its thumbnails
/// in the bucket's thumbnail folders (`prefixes`) go along, and a file
/// can't be put inside one of those folders.
/// The app moves with `short_links::move_object`, which points short links
/// to the file at the new key between the copy and the delete.
#[cfg(test)]
pub async fn move_object(storage: &Backend, from: &str, new_key: &str, prefixes: &[String]) -> Result<(), MoveError> {
    if rename_for_move(storage, from, new_key, prefixes).await? {
        return Ok(());
    }
    copy_for_move(storage, from, new_key, prefixes).await?;
    remove_moved(storage, from, prefixes).await?;
    Ok(())
}

/// A whole move where the storage moves files by itself (SFTP's rename,
/// a commit on GitHub, pCloud's renamefile, a local rename), without
/// copying the bytes: the object renamed, its thumbnails
/// copied and deleted. False where it can't, and nothing was done.
pub async fn rename_for_move(storage: &Backend, from: &str, new_key: &str, prefixes: &[String]) -> Result<bool, MoveError> {
    use crate::destinations::StorageKind;
    if !matches!(storage.config().kind(), StorageKind::Sftp | StorageKind::Ftp | StorageKind::Github | StorageKind::Pcloud | StorageKind::Local) {
        return Ok(false);
    }
    if crate::thumbnails::is_thumbnail(new_key, prefixes) {
        return Err(MoveError::Storage(StorageError::Unknown(t!("That folder holds this bucket’s thumbnails. Pick another one."))));
    }
    if storage.object_exists(new_key).await? {
        return Err(MoveError::Exists);
    }
    if !storage.rename(from, new_key).await? {
        return Ok(false);
    }
    crate::thumbnails::bucket::copy(storage, from, new_key, prefixes).await;
    crate::thumbnails::bucket::delete(storage, from, prefixes).await?;
    Ok(true)
}

/// The first half of a move: the object and its thumbnails copied to
/// `new_key`, which must be free.
pub async fn copy_for_move(storage: &Backend, from: &str, new_key: &str, prefixes: &[String]) -> Result<(), MoveError> {
    if crate::thumbnails::is_thumbnail(new_key, prefixes) {
        return Err(MoveError::Storage(StorageError::Unknown(t!("That folder holds this bucket’s thumbnails. Pick another one."))));
    }
    if storage.object_exists(new_key).await? {
        return Err(MoveError::Exists);
    }
    storage.copy(from, new_key).await?;
    crate::thumbnails::bucket::copy(storage, from, new_key, prefixes).await;
    Ok(())
}

/// The second half: the original and its thumbnails deleted.
pub async fn remove_moved(storage: &Backend, from: &str, prefixes: &[String]) -> Result<(), MoveError> {
    crate::thumbnails::bucket::delete(storage, from, prefixes).await?;
    storage.delete(from).await?;
    Ok(())
}

/// Deletes an object, its thumbnails first (see `thumbnails::bucket`), so
/// a thumbnail never outlives its file.
pub async fn delete_object(storage: &Backend, key: &str, prefixes: &[String]) -> Result<(), StorageError> {
    crate::thumbnails::bucket::delete(storage, key, prefixes).await?;
    storage.delete(key).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_folders() {
        assert_eq!(normalized_folder(" /a/b// "), "a/b/");
        assert_eq!(normalized_folder("/"), "");
        assert_eq!(folder_display_name("a/b/"), "b");
        assert_eq!(folder_display_name("top/"), "top");
    }

    #[test]
    fn refuses_unsafe_keys() {
        for good in ["a", "a/b.png", "a/b/", "a b/.env", "a/...", "ü/x"] {
            assert!(check_key(good).is_ok(), "{good}");
        }
        for bad in [
            "/a", "a//b", "../a", "a/./b", "a/..", "a\u{0}b", "a\nb", "./", "a\\b.png", "a/..\\..\\x.vbs", "C:\\x", "a/C:x", "a:b.png",
        ] {
            assert!(check_key(bad).is_err(), "{bad:?}");
        }
        assert_eq!(checked_folder(" ").unwrap(), "");
        assert_eq!(checked_folder("a/b").unwrap(), "a/b/");
        assert_eq!(checked_folder("a/b/").unwrap(), "a/b/");
        assert_eq!(checked_folder("/").unwrap(), "");
        assert_eq!(checked_folder(" / ").unwrap(), "");
        assert!(checked_folder("//").is_err());
        assert!(checked_folder("/a").is_err());
        assert!(checked_folder("a/../b").is_err());
    }

    #[test]
    fn existing_keys_only_refuse_what_resolves_elsewhere() {
        // Keys a bucket can hold, which new keys may not use.
        for good in ["a", "/a", "a//b", "a\\b.png", "a:b.png", "a/b/", "a/...", ".env", "a/.b"] {
            assert!(check_existing_key(good).is_ok(), "{good:?}");
        }
        for bad in ["..", ".", "../a", "a/..", "a/../../b", "/../x", "a/./b", "./", "a//../b", "a\u{0}b", "a\nb", "a\u{7f}"] {
            assert!(check_existing_key(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn numbers_names() {
        assert_eq!(numbered_key("f/", "a.png", 1), "f/a.png");
        assert_eq!(numbered_key("f/", "a.png", 2), "f/a 2.png");
        assert_eq!(numbered_key("", "README", 3), "README 3");
        assert_eq!(suffixed_key("", "a.tar.gz", "1a2b"), "a.tar 1a2b.gz");
        assert_eq!(split_key("a/b/c.png"), ("a/b/", "c.png"));
        assert_eq!(split_key("c.png"), ("", "c.png"));
    }

    #[tokio::test]
    async fn names_a_batch() {
        let folder = std::env::temp_dir().join(format!("aktar-names-{}", crate::util::new_id()));
        std::fs::create_dir_all(folder.join("shots")).unwrap();
        for taken in ["shots/a.png", "shots/a 2.png"] {
            std::fs::write(folder.join(taken), b"x").unwrap();
        }
        let config: crate::destinations::DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "L", "name": "Folder", "preset": "localFolder", "endpoint": folder.to_string_lossy(), "region": "", "bucket": "",
            "publicBaseURL": "https://files.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false,
        }))
        .unwrap();
        let storage = std::sync::Arc::new(crate::storage::backend(&config, &Default::default()).unwrap());
        let files = ["a.png", "b.png", "b.png", "a.png", "b 2.png"].map(|name| (name.to_string(), "shots/".to_string()));
        let keys = available_keys(&storage, &files).await.unwrap();
        assert_eq!(keys, ["shots/a 3.png", "shots/b.png", "shots/b 2.png", "shots/a 4.png", "shots/b 2 2.png"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn refuses_history_sync_keys() {
        assert!(check_key(".aktar/sync/x.png").is_err());
        assert!(check_key(".aktar/sync/").is_err());
        assert!(checked_folder(".aktar/sync").is_err());
        assert!(check_existing_key(".aktar/sync/sync.json").is_err());
        assert!(check_key(".aktar/thumbnails/x.webp").is_ok());
    }
}
