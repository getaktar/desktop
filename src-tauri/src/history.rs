//! Upload history in SQLite. History is metadata-first: the uploaded file
//! itself is never kept, only a small thumbnail (see `thumbnails`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::destinations::DestinationConfig;
use crate::output::resolve_public_url;
use crate::thumbnails::LocalStore;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadRecord {
    pub id: String,
    pub local_filename: String,
    pub object_key: String,
    pub public_url: String,
    pub destination_id: String,
    pub destination_name: String,
    pub mime_type: String,
    pub byte_size: i64,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Unix milliseconds when an expiring upload gets deleted, or none.
    pub expires_at: Option<i64>,
    /// SHA-256 (lowercase hex) of the bytes uploaded, for reusing the link
    /// when the same file comes up again. None for uploads made before it
    /// was recorded, and for ones it isn't worked out for.
    pub content_hash: Option<String>,
    /// Where the upload came from when it wasn't the user directly:
    /// "watchedFolder:<ID>" for a watched folder's.
    pub source: Option<String>,
    /// The watched folder's name at the time, for "Watched: Screenshots"
    /// even after it's removed.
    pub source_name: Option<String>,
    /// The message the sender of a file request's file wrote on the
    /// request page, shown as "Message".
    pub request_note: Option<String>,
    /// Unix milliseconds when the file was last replaced in place (same
    /// key and link), or none.
    pub replaced_at: Option<i64>,
    pub has_thumbnail: bool,
    /// The thumbnail file on this PC, for the windows to show.
    pub thumbnail_path: Option<String>,
    /// The upload's active short link (see `short_links`): what's copied
    /// and shown for it, and its record's ID and provider.
    pub short_url: Option<String>,
    pub short_link_id: Option<String>,
    pub short_provider: Option<String>,
    /// The key of the upload's share page or gallery page
    /// (docs/share-pages.md); none for an upload without one.
    pub share_page_key: Option<String>,
    /// True while the owner closed the page's link (Close Link): the page
    /// key holds a "closed" page and the real one waits at
    /// `<share_page_key>.closed`. Stored as NULL (never closed) or 1.
    pub share_page_closed: bool,
    /// An encrypted upload's key (base64url of the 32 bytes) and, for a
    /// password, its salt (hex), so Replace File keeps the link. Never
    /// sent to the windows: they get `share_url`.
    #[serde(skip_serializing)]
    pub encryption_key: Option<String>,
    #[serde(skip_serializing)]
    pub encryption_salt: Option<String>,
    /// The link to the share page (with the key in its fragment for an
    /// encrypted upload with the key in the link), worked out when read.
    pub share_url: Option<String>,
    /// Encrypted (docs/share-pages.md, part 5): its link is never formatted.
    pub encrypted: bool,
    /// While the upload is in the bucket's trash (`trash`): when it went
    /// there (Unix milliseconds) and its key there. Such records are left
    /// out of history, the local API and every lookup by key or content
    /// until a restore clears both.
    pub trashed_at: Option<i64>,
    pub trash_key: Option<String>,
    /// A custom uploader's deletion link (the Mac repo's
    /// docs/custom-uploaders.md, "Deleting"): a secret, never logged or
    /// sent to the windows, which get `has_deletion_url`.
    #[serde(skip_serializing)]
    pub deletion_url: Option<String>,
    pub has_deletion_url: bool,
    /// A custom uploader's own thumbnail of the file.
    #[serde(rename = "remoteThumbnailURL")]
    pub remote_thumbnail_url: Option<String>,
    /// What the storage named the upload by (the Mac repo's
    /// docs/more-destinations.md, "Shared changes"): GitHub's blob sha,
    /// Immich's asset and shared link, pCloud's file and link, Nextcloud's
    /// share. Kept in the `remote` column as JSON.
    pub remote: Option<RemoteIds>,
    /// The Library (docs/library.md in the Mac repo): when it was starred
    /// (none: not starred), its note, and its tags' and collections' ids.
    pub starred_at: Option<i64>,
    pub note: Option<String>,
    pub tag_ids: Vec<String>,
    pub collection_ids: Vec<String>,
    /// Delete After in app mode (library.md, 3.6): `expires_at` is kept by
    /// Aktar, which deletes the file itself when it's due, whatever the
    /// bucket's rules are.
    pub expiry_by_app: bool,
    /// History sync (docs/history-sync.md): the device that made the
    /// upload and its name, when it's another device.
    pub origin: Option<String>,
    pub origin_name: Option<String>,
    /// The copies sent to the destination's mirrors (the Mac repo's
    /// docs/mirror-destinations.md), kept as JSON in `mirror_copies`.
    pub mirror_copies: Vec<MirrorCopy>,
    /// The name of the destination the upload was meant for, when it
    /// failed there and this record's destination (its fallback) took it.
    pub fallback_from: Option<String>,
    /// The capture it was made from (the Mac repo's docs/capture-editor.md,
    /// "Captures folder"): `Captures/<id>/` on this device, for Edit Again.
    /// Synced, but another device without the folder doesn't offer it.
    pub capture_id: Option<String>,
    /// Local transcripts (the Mac repo's docs/local-transcripts.md): the
    /// key of the upload's WebVTT captions next to the file, and their
    /// language (BCP 47). Synced.
    pub transcript_key: Option<String>,
    pub transcript_lang: Option<String>,
    /// Aktar Edge (the Mac repo's docs/aktar-edge.md, E2): the download
    /// limit an upload with one was registered with; its key is then an
    /// `aktar-limited/` key and its link the limited link. Kept on this PC
    /// only.
    pub edge_limit: Option<u32>,
}

/// One copy of an upload on a mirror destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorCopy {
    pub destination_id: String,
    pub destination_name: String,
    pub object_key: String,
    pub url: String,
    pub status: CopyStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CopyStatus {
    Done,
    Failed,
    Pending,
}

impl MirrorCopy {
    /// Stored (and synced) as a JSON array; none when there are none.
    pub fn stored(copies: &[MirrorCopy]) -> Option<String> {
        (!copies.is_empty()).then(|| serde_json::to_string(copies).ok()).flatten()
    }

    /// Entries this version can't read are left out.
    pub fn read(text: Option<&str>) -> Vec<MirrorCopy> {
        let Some(values) = text.and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(text).ok()) else { return Vec::new() };
        Self::from_values(&values)
    }

    pub fn from_values(values: &[serde_json::Value]) -> Vec<MirrorCopy> {
        values.iter().filter_map(|value| serde_json::from_value(value.clone()).ok()).collect()
    }
}

/// See `UploadRecord::remote`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteIds {
    /// GitHub blob sha, Immich asset id, pCloud file id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Nextcloud share id, Immich shared link id, pCloud link id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_id: Option<String>,
    /// Immich: false when the server had the asset already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<bool>,
}

impl RemoteIds {
    pub fn is_empty(&self) -> bool {
        self.id.is_none() && self.link_id.is_none() && self.created.is_none()
    }

    /// Stored as JSON; None when there's nothing.
    fn stored(remote: Option<&RemoteIds>) -> Option<String> {
        remote.filter(|remote| !remote.is_empty()).and_then(|remote| serde_json::to_string(remote).ok())
    }

    /// One a newer version wrote that this one can't read is none.
    fn read(text: Option<String>) -> Option<RemoteIds> {
        text.and_then(|text| serde_json::from_str::<RemoteIds>(&text).ok()).filter(|remote| !remote.is_empty())
    }
}

/// A gallery by its page: two destinations can have the same key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GalleryId {
    /// The destination the page is on.
    pub destination_id: String,
    pub page_key: String,
}

/// What an upload keeps of a gallery (the Mac repo's docs/share-pages.md,
/// "When a file of a gallery is deleted"): one that lists it without being
/// where its link goes, and while it's in the trash, its place in each
/// gallery it left. A JSON array in the `gallery_places` column, which is
/// read on its own (`History::gallery_places`): on this PC only, never
/// synced or sent to the windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GalleryPlace {
    pub gallery: GalleryId,
    /// Its place among the gallery's files, the ones in the trash included;
    /// none while the page shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    /// Its `files[]` entry, as JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// It was the gallery's last file, and the link was closed for that.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
}

impl GalleryPlace {
    fn stored(places: &[GalleryPlace]) -> Option<String> {
        (!places.is_empty()).then(|| serde_json::to_string(places).ok()).flatten()
    }

    fn read(text: Option<&str>) -> Vec<GalleryPlace> {
        text.and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default()
    }
}

impl UploadRecord {
    /// The gallery its link opens.
    pub fn own_gallery(&self) -> Option<GalleryId> {
        let page_key = self.share_page_key.clone().filter(|key| crate::share_page::is_gallery_key(key))?;
        Some(GalleryId { destination_id: self.destination_id.clone(), page_key })
    }

    /// A bucket object that isn't in the history, as a record that's only
    /// in memory (never stored): what a gallery made from the bucket
    /// browser needs of it.
    pub fn from_object(destination: &DestinationConfig, key: &str, size: u64) -> UploadRecord {
        let filename = key.rsplit('/').next().unwrap_or(key).to_string();
        UploadRecord {
            id: String::new(),
            mime_type: crate::output::content_type(&filename),
            local_filename: filename,
            object_key: key.to_string(),
            public_url: resolve_public_url(&destination.public_base_url, key),
            destination_id: destination.id.clone(),
            destination_name: destination.name.clone(),
            byte_size: size.min(i64::MAX as u64) as i64,
            created_at: 0,
            expires_at: None,
            content_hash: None,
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

    /// Unix milliseconds of the last write to its key: the replace, or the
    /// upload. What a bucket object's date is compared with.
    pub fn last_write(&self) -> i64 {
        self.replaced_at.unwrap_or(self.created_at)
    }
}

pub struct NewRecord<'a> {
    pub local_filename: &'a str,
    pub object_key: &'a str,
    pub public_url: &'a str,
    pub destination: &'a DestinationConfig,
    pub mime_type: &'a str,
    pub byte_size: i64,
    /// Days until it's deleted, for an expiring upload.
    pub expire_after_days: Option<u32>,
    pub content_hash: Option<&'a str>,
    /// A watched folder's ID and name.
    pub watched_folder: Option<(&'a str, &'a str)>,
    /// Any other source and its name, when it's not a watched folder:
    /// `request:<ID>` with the request's title, `sharex` with "ShareX".
    pub source: Option<(&'a str, &'a str)>,
    /// See `UploadRecord::request_note`.
    pub request_note: Option<&'a str>,
    /// When it was uploaded, for one imported from elsewhere; none is now.
    pub created_at: Option<i64>,
    /// See `UploadRecord::share_page_key`.
    pub share_page_key: Option<&'a str>,
    /// See `UploadRecord::encryption_key`: the key and the salt.
    pub encryption: Option<(&'a str, Option<&'a str>)>,
}

/// What a replaced file changes in its history entry.
pub struct Replacement<'a> {
    pub byte_size: i64,
    pub content_hash: Option<&'a str>,
    pub mime_type: &'a str,
    /// Days until it's deleted, for a file under `tmp/{N}d/`.
    pub expire_after_days: Option<u32>,
}

pub struct History {
    /// Shared with the watched folders' ledger, which keeps its table in
    /// the same database.
    connection: Arc<Mutex<Connection>>,
    pub thumbnails: LocalStore,
    /// One for as long as the app runs: it remembers when the local changes
    /// were last collected.
    sync: crate::sync::store::SyncStore,
}

macro_rules! columns {
    () => {
        "id, local_filename, object_key, public_url, destination_id, destination_name, mime_type, byte_size, created_at, expires_at, content_hash, source, source_name, replaced_at, share_page_key, encryption_key, encryption_salt, request_note, share_page_closed, trashed_at, trash_key, deletion_url, thumbnail_url, remote"
    };
}
const COLUMNS: &str = columns!();
/// `COLUMNS`, the upload's active short link, and the Library's columns
/// (`library::store`), for reading.
const SELECT_COLUMNS: &str = concat!(columns!(), ", ", crate::short_links::store::active_column!(), ", starred_at, note, expiry_by_app, mirror_copies, fallback_from, capture_id, transcript_key, transcript_lang, edge_limit");

/// The share page's link for an upload whose page is at `page_key`: its
/// public URL sits where the file's does, with the key in the fragment
/// for an encrypted upload whose key is in the link.
pub fn share_url(public_url: &str, object_key: &str, page_key: &str, encryption_key: Option<&str>) -> String {
    let encoded_key = crate::output::encode_key_path(object_key);
    let base = public_url.strip_suffix(&encoded_key).unwrap_or(public_url);
    let page_url = format!("{base}{}", crate::output::encode_key_path(page_key));
    match encryption_key {
        Some(key) => format!("{page_url}#k={key}"),
        None => page_url,
    }
}

/// The `source` of a watched folder's uploads.
pub fn watched_source(folder_id: &str) -> String {
    format!("watchedFolder:{folder_id}")
}

impl History {
    pub fn open(data_directory: &Path, thumbnails: LocalStore) -> rusqlite::Result<Self> {
        let connection = Connection::open(data_directory.join("history.sqlite"))?;
        // NORMAL is the usual pairing with WAL: a crash of the app never
        // loses or damages anything; only a power cut can lose the last
        // moments, never corrupt the database. FULL fsyncs every write.
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        // The ledger writes from other threads; wait for it rather than fail.
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        prepare(&connection)?;
        Ok(Self::on(Arc::new(Mutex::new(connection)), thumbnails))
    }

    /// A history on a database that's set up (`prepare`).
    fn on(connection: Arc<Mutex<Connection>>, thumbnails: LocalStore) -> Self {
        Self { sync: crate::sync::store::SyncStore::new(connection.clone()), connection, thumbnails }
    }

    /// The short links of uploads, in this database.
    pub fn short_links(&self) -> crate::short_links::store::ShortLinkStore {
        crate::short_links::store::ShortLinkStore::new(self.connection.clone())
    }

    /// The watched folders' ledger, in this database.
    pub fn ledger(&self) -> rusqlite::Result<crate::watched::ledger::Ledger> {
        crate::watched::ledger::Ledger::new(self.connection.clone())
    }

    fn record_from_row(&self, row: &Row) -> rusqlite::Result<UploadRecord> {
        self.record(row, |id| self.thumbnails.path(id))
    }

    /// `thumbnail` finds an upload's thumbnail file.
    fn record(&self, row: &Row, thumbnail: impl Fn(&str) -> Option<std::path::PathBuf>) -> rusqlite::Result<UploadRecord> {
        let id: String = row.get(0)?;
        let thumbnail_path = thumbnail(&id).map(|path| path.to_string_lossy().into_owned());
        let short = crate::short_links::store::split_active(row.get(24)?);
        let deletion_url: Option<String> = row.get(21)?;
        let share_page_key: Option<String> = row.get(14)?;
        let encryption_key: Option<String> = row.get(15)?;
        let encryption_salt: Option<String> = row.get(16)?;
        let public_url: String = row.get(3)?;
        let object_key: String = row.get(2)?;
        let link_key = encryption_key.as_deref().filter(|_| encryption_salt.is_none());
        Ok(UploadRecord {
            id,
            local_filename: row.get(1)?,
            share_url: share_page_key.as_deref().map(|key| share_url(&public_url, &object_key, key, link_key)),
            object_key,
            public_url,
            destination_id: row.get(4)?,
            destination_name: row.get(5)?,
            mime_type: row.get(6)?,
            byte_size: row.get(7)?,
            created_at: row.get(8)?,
            expires_at: row.get(9)?,
            content_hash: row.get(10)?,
            source: row.get(11)?,
            source_name: row.get(12)?,
            request_note: row.get(17)?,
            replaced_at: row.get(13)?,
            has_thumbnail: thumbnail_path.is_some(),
            thumbnail_path,
            short_link_id: short.as_ref().map(|(id, _, _)| id.clone()),
            short_provider: short.as_ref().map(|(_, provider, _)| provider.clone()),
            short_url: short.map(|(_, _, url)| url),
            share_page_key,
            share_page_closed: row.get::<_, Option<bool>>(18)?.unwrap_or(false),
            encrypted: encryption_key.is_some(),
            encryption_key,
            encryption_salt,
            trashed_at: row.get(19)?,
            trash_key: row.get(20)?,
            has_deletion_url: deletion_url.is_some(),
            deletion_url,
            remote_thumbnail_url: row.get(22)?,
            remote: RemoteIds::read(row.get(23)?),
            starred_at: row.get(25)?,
            note: row.get(26)?,
            tag_ids: Vec::new(),
            collection_ids: Vec::new(),
            expiry_by_app: row.get::<_, Option<bool>>(27)?.unwrap_or(false),
            origin: None,
            origin_name: None,
            mirror_copies: MirrorCopy::read(row.get::<_, Option<String>>(28)?.as_deref()),
            fallback_from: row.get(29)?,
            capture_id: row.get(30)?,
            transcript_key: row.get(31)?,
            transcript_lang: row.get(32)?,
            edge_limit: row.get(33)?,
        })
    }

    /// The Library's tables, in this database.
    pub fn library(&self) -> crate::library::store::LibraryStore {
        crate::library::store::LibraryStore::new(self.connection.clone())
    }

    /// History sync's tables, in this database.
    pub fn sync_store(&self) -> crate::sync::store::SyncStore {
        self.sync.clone()
    }

    /// How many records there are, the trash included.
    pub fn count(&self) -> usize {
        self.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM uploads", [], |row| row.get::<_, i64>(0)).map(|count| count as usize).unwrap_or(0)
    }

    /// A history on a database the tests set up.
    #[cfg(test)]
    pub(crate) fn for_tests(connection: Arc<Mutex<Connection>>) -> History {
        History::on(connection, LocalStore::open(std::env::temp_dir().join(format!("aktar-history-test-{}", crate::util::new_id())), None))
    }

    /// The text found in images, in this database.
    pub fn text_index(&self) -> crate::library::text_index::TextIndex {
        crate::library::text_index::TextIndex::new(self.connection.clone())
    }

    /// Fills in the records' tags and collections.
    fn with_memberships(&self, mut records: Vec<UploadRecord>) -> Vec<UploadRecord> {
        let ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();
        let only = (ids.len() <= 50).then_some(ids.as_slice());
        let origins = crate::sync::store::origin_names(&self.connection.lock().unwrap(), only);
        for record in &mut records {
            if let Some((id, name)) = origins.get(&record.id) {
                record.origin = Some(id.clone());
                record.origin_name = Some(name.clone());
            }
        }
        let library = self.library();
        let mut memberships = only.map(|ids| library.memberships_of(ids)).unwrap_or_else(|| library.memberships());
        for record in &mut records {
            if let Some((tags, collections)) = memberships.remove(&record.id) {
                record.tag_ids = tags;
                record.collection_ids = collections;
            }
        }
        records
    }

    pub fn insert(&self, record: NewRecord) -> UploadRecord {
        let created_at = record.created_at.unwrap_or_else(crate::util::now_millis);
        let share_page_key = record.share_page_key.map(str::to_string);
        let encryption_key = record.encryption.map(|(key, _)| key.to_string());
        let stored = UploadRecord {
            id: crate::util::new_id(),
            local_filename: record.local_filename.to_string(),
            object_key: record.object_key.to_string(),
            public_url: record.public_url.to_string(),
            destination_id: record.destination.id.clone(),
            destination_name: record.destination.name.clone(),
            mime_type: record.mime_type.to_string(),
            byte_size: record.byte_size,
            created_at,
            expires_at: record.expire_after_days.map(|days| crate::expiry::expires_at(created_at, days)),
            content_hash: record.content_hash.map(str::to_string),
            source: record.watched_folder.map(|(id, _)| watched_source(id)).or_else(|| record.source.map(|(source, _)| source.to_string())),
            source_name: record.watched_folder.or(record.source).map(|(_, name)| name.to_string()),
            request_note: record.request_note.map(str::to_string),
            replaced_at: None,
            has_thumbnail: false,
            thumbnail_path: None,
            short_url: None,
            short_link_id: None,
            short_provider: None,
            share_url: share_page_key.as_deref().map(|key| {
                let link_key = encryption_key.as_deref().filter(|_| record.encryption.is_some_and(|(_, salt)| salt.is_none()));
                share_url(record.public_url, record.object_key, key, link_key)
            }),
            share_page_key,
            share_page_closed: false,
            encrypted: encryption_key.is_some(),
            encryption_key,
            encryption_salt: record.encryption.and_then(|(_, salt)| salt.map(str::to_string)),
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
        };
        let connection = self.connection.lock().unwrap();
        let result = connection.execute(
            &format!("INSERT INTO uploads ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)"),
            params![
                stored.id,
                stored.local_filename,
                stored.object_key,
                stored.public_url,
                stored.destination_id,
                stored.destination_name,
                stored.mime_type,
                stored.byte_size,
                stored.created_at,
                stored.expires_at,
                stored.content_hash,
                stored.source,
                stored.source_name,
                stored.replaced_at,
                stored.share_page_key,
                stored.encryption_key,
                stored.encryption_salt,
                stored.request_note,
                stored.share_page_closed.then_some(true),
                stored.trashed_at,
                stored.trash_key,
                stored.deletion_url,
                stored.remote_thumbnail_url,
                RemoteIds::stored(stored.remote.as_ref())
            ],
        );
        if let Err(error) = result {
            log::error!("Could not save upload history: {error}");
        }
        stored
    }

    /// Newest first, without the ones in the trash, with their tags and
    /// collections.
    pub fn all(&self) -> Vec<UploadRecord> {
        // Asking for each upload's file on its own costs more than all the
        // rest of this, on Windows most of all.
        let thumbnails = self.thumbnails.listing();
        let records: Vec<UploadRecord> = {
            let connection = self.connection.lock().unwrap();
            let Ok(mut statement) = connection.prepare(&format!("SELECT {SELECT_COLUMNS} FROM uploads WHERE trashed_at IS NULL ORDER BY created_at DESC")) else {
                return Vec::new();
            };
            statement
                .query_map([], |row| self.record(row, |id| thumbnails.path(id)))
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        };
        self.with_memberships(records)
    }

    /// The newest uploads, not counting the ones in the trash: `all` cut to
    /// `limit`, without reading the rest.
    pub fn recent(&self, limit: usize) -> Vec<UploadRecord> {
        let records: Vec<UploadRecord> = {
            let connection = self.connection.lock().unwrap();
            let Ok(mut statement) =
                connection.prepare(&format!("SELECT {SELECT_COLUMNS} FROM uploads WHERE trashed_at IS NULL ORDER BY created_at DESC LIMIT ?1"))
            else {
                return Vec::new();
            };
            statement
                .query_map([limit as i64], |row| self.record_from_row(row))
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        };
        self.with_memberships(records)
    }

    /// How many uploads are starred, not counting the ones in the trash.
    pub fn starred_count(&self) -> usize {
        self.connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM uploads WHERE starred_at IS NOT NULL AND trashed_at IS NULL", [], |row| row.get::<_, i64>(0))
            .map(|count| count as usize)
            .unwrap_or(0)
    }

    /// Expiring uploads whose time is up at `now`, oldest first. One in the
    /// trash isn't at its key any more.
    pub fn expired(&self, now: i64) -> Vec<UploadRecord> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare(&format!(
            "SELECT {SELECT_COLUMNS} FROM uploads WHERE expires_at IS NOT NULL AND expires_at <= ?1 AND trashed_at IS NULL ORDER BY expires_at"
        )) else {
            return Vec::new();
        };
        statement
            .query_map([now], |row| self.record_from_row(row))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Earlier uploads of the same bytes to `destination_id`, newest first,
    /// not counting the ones in the trash.
    pub fn with_content(&self, destination_id: &str, content_hash: &str) -> Vec<UploadRecord> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare(&format!(
            "SELECT {SELECT_COLUMNS} FROM uploads WHERE destination_id = ?1 AND content_hash = ?2 AND trashed_at IS NULL ORDER BY created_at DESC"
        )) else {
            return Vec::new();
        };
        statement
            .query_map(params![destination_id, content_hash], |row| self.record_from_row(row))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Whether `with_content` could find an upload of a file this big in
    /// `destination_id`, for telling before the file is hashed: the same
    /// bytes are the same size. One whose size isn't known could be any.
    pub fn may_have_content(&self, destination_id: &str, byte_size: u64) -> bool {
        self.connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM uploads WHERE destination_id = ?1 AND content_hash IS NOT NULL AND trashed_at IS NULL AND (byte_size = ?2 OR byte_size <= 0))",
                params![destination_id, byte_size as i64],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(true)
    }

    /// Whether a record of the object at `object_key` in `destination_id`
    /// is in history, one in the trash included (it can be restored). An
    /// import from another service skips a file it brought in before while
    /// this holds.
    pub fn has_object(&self, destination_id: &str, object_key: &str) -> bool {
        self.connection
            .lock()
            .unwrap()
            .query_row("SELECT EXISTS(SELECT 1 FROM uploads WHERE destination_id = ?1 AND object_key = ?2)", params![destination_id, object_key], |row| row.get::<_, bool>(0))
            .unwrap_or(false)
    }

    /// Uploads that went to `object_key` in `destination_id`, newest first.
    /// One in the trash isn't at its key any more.
    pub fn with_object(&self, destination_id: &str, object_key: &str) -> Vec<UploadRecord> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare(&format!(
            "SELECT {SELECT_COLUMNS} FROM uploads WHERE destination_id = ?1 AND object_key = ?2 AND trashed_at IS NULL ORDER BY created_at DESC"
        )) else {
            return Vec::new();
        };
        statement
            .query_map(params![destination_id, object_key], |row| self.record_from_row(row))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// The record with this ID, in the trash or not (see `get_listed`),
    /// with its tags and collections.
    pub fn get(&self, id: &str) -> Option<UploadRecord> {
        let record = {
            let connection = self.connection.lock().unwrap();
            let find = |condition: &str| {
                connection
                    .prepare_cached(&format!("SELECT {SELECT_COLUMNS} FROM uploads WHERE {condition}"))
                    .and_then(|mut statement| statement.query_row([id], |row| self.record_from_row(row)).optional())
                    .ok()
                    .flatten()
            };
            // Our own ids are in the table as they're asked for here, which
            // its index finds. One written another way (from a link, the
            // CLI) is found by reading every row.
            find("id = ?1").or_else(|| find("id = ?1 COLLATE NOCASE"))?
        };
        self.with_memberships(vec![record]).pop()
    }

    /// `get`, but not one in the trash: what the local API finds by ID.
    pub fn get_listed(&self, id: &str) -> Option<UploadRecord> {
        self.get(id).filter(|record| record.trashed_at.is_none())
    }

    /// The uploads of `destination_id` in its trash.
    pub fn trashed(&self, destination_id: &str) -> Vec<UploadRecord> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare(&format!(
            "SELECT {SELECT_COLUMNS} FROM uploads WHERE destination_id = ?1 AND trashed_at IS NOT NULL ORDER BY created_at DESC"
        )) else {
            return Vec::new();
        };
        statement
            .query_map([destination_id], |row| self.record_from_row(row))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Whether there's a record with this ID, in the trash or not.
    pub fn has(&self, id: &str) -> bool {
        self.connection.lock().unwrap().query_row("SELECT EXISTS(SELECT 1 FROM uploads WHERE id = ?1)", [id], |row| row.get::<_, bool>(0)).unwrap_or(false)
    }

    /// The uploads in the trash, of any destination, whose link opens the
    /// gallery or that kept a place in it.
    pub fn trashed_of_gallery(&self, gallery: &GalleryId) -> Vec<UploadRecord> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare(&format!(
            "SELECT {SELECT_COLUMNS}, gallery_places FROM uploads
             WHERE trashed_at IS NOT NULL AND (gallery_places IS NOT NULL OR (destination_id = ?1 AND share_page_key = ?2)) ORDER BY created_at DESC"
        )) else {
            return Vec::new();
        };
        statement
            .query_map(params![gallery.destination_id, gallery.page_key], |row| {
                let places: Option<String> = row.get("gallery_places")?;
                Ok((self.record_from_row(row)?, GalleryPlace::read(places.as_deref())))
            })
            .map(|rows| {
                rows.filter_map(Result::ok)
                    .filter(|(record, places)| record.own_gallery().as_ref() == Some(gallery) || places.iter().any(|place| place.gallery == *gallery))
                    .map(|(record, _)| record)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// What an upload keeps of galleries (`GalleryPlace`).
    pub fn gallery_places(&self, id: &str) -> Vec<GalleryPlace> {
        Self::read_gallery_places(&self.connection.lock().unwrap(), id)
    }

    fn read_gallery_places(connection: &Connection, id: &str) -> Vec<GalleryPlace> {
        let stored: Option<String> = connection.query_row("SELECT gallery_places FROM uploads WHERE id = ?1", [id], |row| row.get(0)).optional().ok().flatten().flatten();
        GalleryPlace::read(stored.as_deref())
    }

    pub fn gallery_place(&self, id: &str, gallery: &GalleryId) -> Option<GalleryPlace> {
        self.gallery_places(id).into_iter().find(|place| place.gallery == *gallery)
    }

    /// An upload's place in one gallery; none forgets it.
    pub fn set_gallery_place(&self, id: &str, gallery: &GalleryId, place: Option<GalleryPlace>) {
        let connection = self.connection.lock().unwrap();
        let old = Self::read_gallery_places(&connection, id);
        let mut places: Vec<GalleryPlace> = old.iter().filter(|place| place.gallery != *gallery).cloned().collect();
        places.extend(place);
        if places != old {
            Self::save_gallery_places(&connection, id, &places);
        }
    }

    /// Uploads out of the trash that keep their place in the gallery all the
    /// same: its page couldn't take them back yet.
    pub fn waiting_for_gallery(&self, gallery: &GalleryId) -> Vec<UploadRecord> {
        let keeping = Self::with_gallery_places(&self.connection.lock().unwrap());
        let waiting = keeping.into_iter().filter(|(_, places)| places.iter().any(|place| place.gallery == *gallery && place.index.is_some()));
        waiting.filter_map(|(id, _)| self.get_listed(&id)).collect()
    }

    /// The uploads that keep something of galleries, the ones in the trash
    /// too.
    fn with_gallery_places(connection: &Connection) -> Vec<(String, Vec<GalleryPlace>)> {
        let Ok(mut statement) = connection.prepare("SELECT id, gallery_places FROM uploads WHERE gallery_places IS NOT NULL") else { return Vec::new() };
        statement
            .query_map([], |row| Ok((row.get(0)?, GalleryPlace::read(row.get::<_, Option<String>>(1)?.as_deref()))))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    fn save_gallery_places(connection: &Connection, id: &str, places: &[GalleryPlace]) {
        if let Err(error) = connection.execute("UPDATE uploads SET gallery_places = ?2 WHERE id = ?1", params![id, GalleryPlace::stored(places)]) {
            log::warn!("Could not save an upload's place in a gallery: {error}");
        }
    }

    /// Uploads in the trash are about to leave history: in their galleries
    /// the ones after them move up, so those still come back where they
    /// were.
    pub fn close_gallery_gaps(&self, leaving: &[UploadRecord]) {
        if leaving.is_empty() {
            return;
        }
        let connection = self.connection.lock().unwrap();
        let leaving: HashSet<&str> = leaving.iter().map(|record| record.id.as_str()).collect();
        let (gone, left): (Vec<_>, Vec<_>) = Self::with_gallery_places(&connection).into_iter().partition(|(id, _)| leaving.contains(id.as_str()));
        let mut gaps: HashMap<GalleryId, Vec<usize>> = HashMap::new();
        for place in gone.into_iter().flat_map(|(_, places)| places) {
            if let Some(index) = place.index {
                gaps.entry(place.gallery).or_default().push(index);
            }
        }
        for (id, mut places) in left {
            let mut has_moved = false;
            for place in &mut places {
                let (Some(index), Some(gaps)) = (place.index, gaps.get(&place.gallery)) else { continue };
                let before = gaps.iter().filter(|gap| **gap < index).count();
                place.index = Some(index - before);
                has_moved |= before > 0;
            }
            if has_moved {
                Self::save_gallery_places(&connection, &id, &places);
            }
        }
    }

    /// The gallery's page shows the upload (again): there's nothing to
    /// keep, unless only this tells that the gallery lists it. `is_member`:
    /// the gallery's own list has it (Share as Gallery).
    pub fn mark_shown(&self, record: &UploadRecord, gallery: &GalleryId, is_member: bool) {
        let listed_elsewhere = is_member || record.own_gallery().as_ref() == Some(gallery);
        let note = (!listed_elsewhere).then(|| GalleryPlace { gallery: gallery.clone(), index: None, entry: None, closed: false });
        self.set_gallery_place(&record.id, gallery, note);
    }

    /// A custom uploader's links from the server's answer
    /// (`UploadRecord::deletion_url`, `remote_thumbnail_url`).
    /// The upload's copies on its mirrors, as they stand now.
    pub fn set_mirror_copies(&self, id: &str, copies: &[MirrorCopy]) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET mirror_copies = ?2 WHERE id = ?1", params![id, MirrorCopy::stored(copies)]) {
            log::warn!("Could not save an upload's copies: {error}");
        }
    }

    /// The primary destination's name, for an upload its fallback took.
    pub fn set_fallback_from(&self, id: &str, primary: Option<&str>) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET fallback_from = ?2 WHERE id = ?1", params![id, primary]) {
            log::warn!("Could not save where an upload was meant to go: {error}");
        }
    }

    /// The capture an upload was made from (`UploadRecord::capture_id`).
    pub fn set_capture_id(&self, id: &str, capture_id: Option<&str>) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET capture_id = ?2 WHERE id = ?1", params![id, capture_id]) {
            log::warn!("Could not save an upload's capture: {error}");
        }
    }

    /// An upload with a download limit (`UploadRecord::edge_limit`).
    pub fn set_edge_limit(&self, id: &str, limit: Option<u32>) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET edge_limit = ?2 WHERE id = ?1", params![id, limit]) {
            log::warn!("Could not save an upload's download limit: {error}");
        }
    }

    /// The upload's captions (`UploadRecord::transcript_key`), or none.
    pub fn set_transcript(&self, id: &str, key: Option<&str>, lang: Option<&str>) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET transcript_key = ?2, transcript_lang = ?3 WHERE id = ?1", params![id, key, lang]) {
            log::warn!("Could not save an upload's captions: {error}");
        }
    }

    /// The captures with a starred upload, which are kept whatever "Keep
    /// captures for" says.
    pub fn starred_capture_ids(&self) -> std::collections::HashSet<String> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare("SELECT capture_id FROM uploads WHERE capture_id IS NOT NULL AND starred_at IS NOT NULL") else {
            return Default::default();
        };
        statement.query_map([], |row| row.get(0)).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
    }

    /// The newest upload (not in the trash) made from a capture: what its
    /// quick access card and Recent Captures show as uploaded.
    pub fn latest_for_capture(&self, capture_id: &str) -> Option<UploadRecord> {
        let record = {
            let connection = self.connection.lock().unwrap();
            connection
                .query_row(
                    &format!("SELECT {SELECT_COLUMNS} FROM uploads WHERE capture_id = ?1 AND trashed_at IS NULL ORDER BY created_at DESC LIMIT 1"),
                    [capture_id],
                    |row| self.record_from_row(row),
                )
                .ok()
        };
        record
    }

    /// The ids of records with a copy still to make (the app quit while
    /// one was going), trashed ones aside.
    pub fn with_pending_copies(&self) -> Vec<String> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare("SELECT id FROM uploads WHERE mirror_copies LIKE '%\"pending\"%' AND trashed_at IS NULL") else {
            return Vec::new();
        };
        statement.query_map([], |row| row.get(0)).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
    }

    pub fn set_http_links(&self, record: &mut UploadRecord, deletion_url: Option<&str>, thumbnail_url: Option<&str>) {
        if deletion_url.is_none() && thumbnail_url.is_none() {
            return;
        }
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET deletion_url = ?2, thumbnail_url = ?3 WHERE id = ?1", params![record.id, deletion_url, thumbnail_url]) {
            log::error!("Could not save upload history: {error}");
            return;
        }
        record.deletion_url = deletion_url.map(str::to_string);
        record.has_deletion_url = deletion_url.is_some();
        record.remote_thumbnail_url = thumbnail_url.map(str::to_string);
    }

    /// What the storage named an upload by (`UploadRecord::remote`); a
    /// replace sets it again (GitHub's new blob, say).
    pub fn set_remote(&self, record: &mut UploadRecord, remote: Option<&RemoteIds>) {
        let stored = RemoteIds::stored(remote);
        if stored.is_none() && record.remote.is_none() {
            return;
        }
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET remote = ?2 WHERE id = ?1", params![record.id, stored]) {
            log::error!("Could not save upload history: {error}");
            return;
        }
        record.remote = remote.filter(|remote| !remote.is_empty()).cloned();
    }

    /// A replaced upload's new link, where links aren't made from the key
    /// (pCloud's link went with the old file).
    pub fn set_public_url(&self, record: &mut UploadRecord, public_url: &str) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET public_url = ?2 WHERE id = ?1", params![record.id, public_url]) {
            log::error!("Could not save upload history: {error}");
            return;
        }
        record.public_url = public_url.to_string();
    }

    /// The upload moved to the trash at `trash_key`.
    pub fn set_trashed(&self, id: &str, trashed_at: i64, trash_key: &str) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute("UPDATE uploads SET trashed_at = ?2, trash_key = ?3 WHERE id = ?1", params![id, trashed_at, trash_key]) {
            log::error!("Could not update upload history: {error}");
        }
    }

    /// Restored from the trash: back in history, at `moved_to` (a key and
    /// its link) when it came back under another name.
    pub fn restored(&self, id: &str, moved_to: Option<(&str, &str)>) {
        let connection = self.connection.lock().unwrap();
        let result = match moved_to {
            Some((key, url)) => connection.execute(
                "UPDATE uploads SET trashed_at = NULL, trash_key = NULL, object_key = ?2, public_url = ?3 WHERE id = ?1",
                params![id, key, url],
            ),
            None => connection.execute("UPDATE uploads SET trashed_at = NULL, trash_key = NULL WHERE id = ?1", [id]),
        };
        if let Err(error) = result {
            log::error!("Could not update upload history: {error}");
        }
    }

    /// A file replaced in place: the entry keeps its ID, key, link, name and
    /// upload date, and gets the new file's size, hash and content type,
    /// a new expiry when it's under `tmp/{N}d/` (counted from now), and
    /// `replaced_at`.
    pub fn replaced(&self, id: &str, replacement: Replacement) -> Option<UploadRecord> {
        let now = crate::util::now_millis();
        let expires_at = replacement.expire_after_days.map(|days| crate::expiry::expires_at(now, days));
        {
            let connection = self.connection.lock().unwrap();
            if let Err(error) = connection.execute(
                "UPDATE uploads SET byte_size = ?2, content_hash = ?3, mime_type = ?4, expires_at = ?5, replaced_at = ?6 WHERE id = ?1",
                params![id, replacement.byte_size, replacement.content_hash, replacement.mime_type, expires_at, now],
            ) {
                log::error!("Could not update upload history: {error}");
            }
        }
        self.get(id)
    }

    /// Removes the record (its star and note go with it): its tag and
    /// collection memberships are removed (tombstoned) and its text in the
    /// index is deleted.
    pub fn delete(&self, id: &str) {
        let connection = self.connection.lock().unwrap();
        let _ = connection.execute("DELETE FROM uploads WHERE id = ?1", [id]);
        drop(connection);
        self.library().record_removed(id, crate::util::now_millis());
        self.text_index().delete(id);
        self.thumbnails.remove(id);
    }

    /// Delete After in app mode (library.md, 3.6): `expires_at` kept by
    /// Aktar (`by_app`), or cleared with Never.
    pub fn set_app_expiry(&self, id: &str, expires_at: Option<i64>, by_app: bool) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute(
            "UPDATE uploads SET expires_at = ?2, expiry_by_app = ?3 WHERE id = ?1",
            params![id, expires_at, by_app.then_some(true)],
        ) {
            log::error!("Could not update upload history: {error}");
        }
    }

    /// Turning a destination's thumbnails off removes the ones made for it.
    pub fn remove_thumbnails(&self, destination_id: &str) {
        let ids: Vec<String> = {
            let connection = self.connection.lock().unwrap();
            let Ok(mut statement) = connection.prepare("SELECT id FROM uploads WHERE destination_id = ?1") else { return };
            statement
                .query_map([destination_id], |row| row.get(0))
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        };
        for id in ids {
            self.thumbnails.remove(&id);
        }
    }

    /// Keeps history in step with the bucket browser: an object deleted
    /// there drops out of history.
    pub fn object_deleted(&self, key: &str, destination_id: &str) {
        for id in self.ids_for(key, destination_id) {
            self.delete(&id);
        }
    }

    /// ...and one renamed or moved there gets its new key and link. Moved
    /// out of its `tmp/{N}d/` folder, lifecycle no longer deletes it, so it
    /// stops expiring; moved into another one, the copy expires N days from
    /// now, but only when `rules_active`: without Aktar's rules in the
    /// bucket, nothing deletes it, and a folder that happens to be called
    /// `tmp/7d/` is just a folder.
    pub fn object_moved(&self, old_key: &str, new_key: &str, destination: &DestinationConfig, rules_active: bool) {
        let url = resolve_public_url(&destination.public_base_url, new_key);
        let connection = self.connection.lock().unwrap();
        let old_days = crate::expiry::days_in_key(old_key);
        let new_days = crate::expiry::days_in_key(new_key);
        // A move ends app-mode expiry: the key's own folder decides again.
        let result = if new_days.is_some() && new_days == old_days {
            connection.execute(
                "UPDATE uploads SET object_key = ?1, public_url = ?2 WHERE object_key = ?3 AND destination_id = ?4 AND trashed_at IS NULL",
                params![new_key, url, old_key, destination.id],
            )
        } else {
            let expires_at = new_days
                .filter(|_| rules_active)
                .map(|days| crate::expiry::expires_at(crate::util::now_millis(), days));
            connection.execute(
                "UPDATE uploads SET object_key = ?1, public_url = ?2, expires_at = ?5, expiry_by_app = NULL WHERE object_key = ?3 AND destination_id = ?4 AND trashed_at IS NULL",
                params![new_key, url, old_key, destination.id, expires_at],
            )
        };
        if let Err(error) = result {
            log::error!("Could not update upload history: {error}");
        }
    }

    /// Aktar Edge's Move and Keep Links (docs/aktar-edge.md, O4): every
    /// upload of `from_id` now belongs to `to` with the same key and link
    /// (the files were copied there and the links' host moved with them),
    /// and so do its galleries.
    pub fn repoint_destination(&self, from_id: &str, to: &DestinationConfig) {
        {
            let connection = self.connection.lock().unwrap();
            if let Err(error) = connection.execute("UPDATE uploads SET destination_id = ?1, destination_name = ?2 WHERE destination_id = ?3", params![to.id, to.name, from_id]) {
                log::error!("Could not update upload history: {error}");
            }
            for (id, mut places) in Self::with_gallery_places(&connection) {
                if places.iter().any(|place| place.gallery.destination_id == from_id) {
                    for place in places.iter_mut().filter(|place| place.gallery.destination_id == from_id) {
                        place.gallery.destination_id = to.id.clone();
                    }
                    Self::save_gallery_places(&connection, &id, &places);
                }
            }
        }
        self.library().repoint_galleries(from_id, &to.id, crate::util::now_millis());
    }

    /// Uploads to `destination_id` stop expiring: its bucket no longer has
    /// Aktar's rules, so those files stay for good, and neither the history
    /// nor Aktar's own sweep may treat them as due. Ones Aktar deletes
    /// itself (`expiry_by_app`) don't depend on the rules and keep theirs.
    pub fn clear_expiry(&self, destination_id: &str) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute(
            "UPDATE uploads SET expires_at = NULL WHERE destination_id = ?1 AND expires_at IS NOT NULL AND expiry_by_app IS NULL",
            [destination_id],
        ) {
            log::error!("Could not update upload history: {error}");
        }
    }

    /// Whether another upload than `except_id` shares the page at
    /// `page_key` (the files of a gallery), not counting ones in the trash.
    pub fn others_with_page(&self, destination_id: &str, page_key: &str, except_id: &str) -> bool {
        let connection = self.connection.lock().unwrap();
        connection
            .query_row(
                "SELECT COUNT(*) FROM uploads WHERE destination_id = ?1 AND share_page_key = ?2 AND id != ?3 AND trashed_at IS NULL",
                params![destination_id, page_key, except_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(true)
    }

    /// Whether another upload than `except_id` has the page at `page_key`,
    /// counting ones in the trash (they can be restored): Aktar Edge keeps
    /// the page's comments and reactions then (docs/aktar-edge.md, E2).
    pub fn page_kept_by_others(&self, destination_id: &str, page_key: &str, except_id: &str) -> bool {
        let connection = self.connection.lock().unwrap();
        connection
            .query_row(
                "SELECT COUNT(*) FROM uploads WHERE destination_id = ?1 AND share_page_key = ?2 AND id != ?3",
                params![destination_id, page_key, except_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(true)
    }

    /// Whether an upload of another file than `object_key` (one not in the
    /// trash) opens the page at `page_key`: the page stays then when the
    /// file goes to the trash.
    pub fn page_used_by_others(&self, destination_id: &str, page_key: &str, object_key: &str) -> bool {
        let connection = self.connection.lock().unwrap();
        connection
            .query_row(
                "SELECT COUNT(*) FROM uploads WHERE destination_id = ?1 AND share_page_key = ?2 AND object_key != ?3 AND trashed_at IS NULL",
                params![destination_id, page_key, object_key],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(true)
    }

    /// Whether the link of the page at `page_key` is closed (any record
    /// that shares it says so): where a rebuilt page is written.
    pub fn page_closed(&self, destination_id: &str, page_key: &str) -> bool {
        let connection = self.connection.lock().unwrap();
        connection
            .query_row(
                "SELECT COUNT(*) FROM uploads WHERE destination_id = ?1 AND share_page_key = ?2 AND share_page_closed = 1",
                params![destination_id, page_key],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
    }

    /// Where the page at `page_key` is written now: aside at
    /// `<page_key>.closed` while its link is closed (Replace File keeps a
    /// closed link closed).
    pub fn page_write_key(&self, destination_id: &str, page_key: &str) -> String {
        if self.page_closed(destination_id, page_key) {
            crate::share_page::closed_key(page_key)
        } else {
            page_key.to_string()
        }
    }

    /// Close Link / Reopen Link: every record that shares the page.
    pub fn set_page_closed(&self, destination_id: &str, page_key: &str, closed: bool) {
        let connection = self.connection.lock().unwrap();
        if let Err(error) = connection.execute(
            "UPDATE uploads SET share_page_closed = ?3 WHERE destination_id = ?1 AND share_page_key = ?2",
            params![destination_id, page_key, closed.then_some(true)],
        ) {
            log::error!("Could not update upload history: {error}");
        }
    }

    /// The files of a gallery all point to its page.
    pub fn set_share_page(&self, ids: &[String], page_key: &str) {
        let connection = self.connection.lock().unwrap();
        for id in ids {
            if let Err(error) = connection.execute("UPDATE uploads SET share_page_key = ?2 WHERE id = ?1", params![id, page_key]) {
                log::error!("Could not update upload history: {error}");
            }
        }
    }

    /// Edit Gallery...: files taken off a gallery made at upload lose its
    /// page (the uploads stay).
    pub fn clear_share_page(&self, ids: &[String]) {
        let connection = self.connection.lock().unwrap();
        for id in ids {
            if let Err(error) = connection.execute("UPDATE uploads SET share_page_key = NULL, share_page_closed = NULL WHERE id = ?1", params![id]) {
                log::error!("Could not update upload history: {error}");
            }
        }
    }

    /// The uploads of a gallery made at upload: every record (not in the
    /// trash) whose page is `page_key`, oldest first.
    pub fn with_page(&self, destination_id: &str, page_key: &str) -> Vec<UploadRecord> {
        let records: Vec<UploadRecord> = {
            let connection = self.connection.lock().unwrap();
            let Ok(mut statement) = connection.prepare(&format!(
                "SELECT {SELECT_COLUMNS} FROM uploads WHERE destination_id = ?1 AND share_page_key = ?2 AND trashed_at IS NULL ORDER BY created_at"
            )) else {
                return Vec::new();
            };
            statement
                .query_map([destination_id, page_key], |row| self.record_from_row(row))
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        };
        self.with_memberships(records)
    }

    fn ids_for(&self, key: &str, destination_id: &str) -> Vec<String> {
        let connection = self.connection.lock().unwrap();
        let Ok(mut statement) = connection.prepare("SELECT id FROM uploads WHERE object_key = ?1 AND destination_id = ?2 AND trashed_at IS NULL") else {
            return Vec::new();
        };
        statement
            .query_map(params![key, destination_id], |row| row.get(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }
}

/// Creates the table, or brings one from an older version up to date.
/// Columns added later are nullable, so existing rows stay valid as they are.
fn prepare(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS uploads (
             id TEXT PRIMARY KEY NOT NULL,
             local_filename TEXT NOT NULL,
             object_key TEXT NOT NULL,
             public_url TEXT NOT NULL,
             destination_id TEXT NOT NULL,
             destination_name TEXT NOT NULL,
             mime_type TEXT NOT NULL,
             byte_size INTEGER NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS uploads_created_at ON uploads (created_at DESC);
         CREATE INDEX IF NOT EXISTS uploads_object ON uploads (destination_id, object_key);",
    )?;
    if !has_column(connection, "uploads", "expires_at")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN expires_at INTEGER;")?;
    }
    if !has_column(connection, "uploads", "content_hash")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN content_hash TEXT;")?;
    }
    connection.execute_batch("CREATE INDEX IF NOT EXISTS uploads_content ON uploads (destination_id, content_hash);")?;
    if !has_column(connection, "uploads", "source")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN source TEXT; ALTER TABLE uploads ADD COLUMN source_name TEXT;")?;
    }
    if !has_column(connection, "uploads", "replaced_at")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN replaced_at INTEGER;")?;
    }
    if !has_column(connection, "uploads", "share_page_key")? {
        connection.execute_batch(
            "ALTER TABLE uploads ADD COLUMN share_page_key TEXT; ALTER TABLE uploads ADD COLUMN encryption_key TEXT; ALTER TABLE uploads ADD COLUMN encryption_salt TEXT;",
        )?;
    }
    if !has_column(connection, "uploads", "request_note")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN request_note TEXT;")?;
    }
    if !has_column(connection, "uploads", "share_page_closed")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN share_page_closed INTEGER;")?;
    }
    if !has_column(connection, "uploads", "trashed_at")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN trashed_at INTEGER; ALTER TABLE uploads ADD COLUMN trash_key TEXT;")?;
    }
    if !has_column(connection, "uploads", "deletion_url")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN deletion_url TEXT; ALTER TABLE uploads ADD COLUMN thumbnail_url TEXT;")?;
    }
    if !has_column(connection, "uploads", "remote")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN remote TEXT;")?;
    }
    // docs/mirror-destinations.md in the Mac repo.
    if !has_column(connection, "uploads", "mirror_copies")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN mirror_copies TEXT; ALTER TABLE uploads ADD COLUMN fallback_from TEXT;")?;
    }
    // docs/capture-editor.md in the Mac repo.
    if !has_column(connection, "uploads", "capture_id")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN capture_id TEXT;")?;
    }
    // docs/local-transcripts.md in the Mac repo.
    if !has_column(connection, "uploads", "transcript_key")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN transcript_key TEXT; ALTER TABLE uploads ADD COLUMN transcript_lang TEXT;")?;
    }
    // docs/aktar-edge.md in the Mac repo, E2.
    if !has_column(connection, "uploads", "edge_limit")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN edge_limit INTEGER;")?;
    }
    // docs/share-pages.md in the Mac repo, "When a file of a gallery is
    // deleted".
    if !has_column(connection, "uploads", "gallery_places")? {
        connection.execute_batch("ALTER TABLE uploads ADD COLUMN gallery_places TEXT;")?;
    }
    crate::short_links::store::prepare(connection)?;
    crate::sync::store::prepare(connection)?;
    crate::library::store::prepare(connection)
}

/// `prepare`, for the Library's tests.
#[cfg(test)]
pub(crate) fn prepare_for_tests(connection: &Connection) {
    prepare(connection).unwrap();
}

/// A record that's only in memory, for tests elsewhere.
#[cfg(test)]
pub(crate) fn test_record(filename: &str, mime_type: &str) -> UploadRecord {
    UploadRecord {
        id: crate::util::new_id(),
        local_filename: filename.into(),
        object_key: filename.into(),
        public_url: format!("https://img.example.com/{filename}"),
        destination_id: "D1".into(),
        destination_name: "Test".into(),
        mime_type: mime_type.into(),
        byte_size: 5,
        created_at: 1_000,
        expires_at: None,
        content_hash: None,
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

pub(crate) fn has_column(connection: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = statement.query_map([], |row| row.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destinations::ProviderPreset;

    fn destination() -> DestinationConfig {
        DestinationConfig {
            id: "D1".into(),
            name: "Test".into(),
            preset: ProviderPreset::MinIO,
            account_id: None,
            endpoint: "http://127.0.0.1:9000".into(),
            region: "us-east-1".into(),
            bucket: "test".into(),
            public_base_url: "https://img.example.com".into(),
            object_path_template: "{uuid}.{ext}".into(),
            force_path_style: true,
            is_default: true,
            output_mode: None,
            expiry_days: None,
            temporary_link: None,
            image_metadata: None,
            folder_upload: None,
            image_processing: None,
            video_processing: None,
            audio_processing: None,
            thumbnails: None,
            thumbnail_prefix: None,
            use_for: None,
            short_cache: None,
            cloudflare_zone_id: None,
            hooks: None,
            short_links: None,
            share_page: None,
            encryption: None,
            copied_link: None,
            before_upload_script: None,
            s3_provider: None,
            request_cors_origin: None,
            ssh_host_key: None,
            trash: None,
            http_uploader: None,
            ftps_mode: None,
            tls_cert_fingerprint: None,
            scp_commands: None,
            nextcloud: None,
            github_branch: None,
            immich_links: None,
            upload_provider: None,
            page_theme: None,
            mirrors: None,
            fallback: None,
            edge: None,
        }
    }

    #[test]
    fn adds_expires_at_to_an_existing_database() {
        let connection = Connection::open_in_memory().unwrap();
        // The table as versions before expiring uploads created it.
        connection
            .execute_batch(
                "CREATE TABLE uploads (
                     id TEXT PRIMARY KEY NOT NULL, local_filename TEXT NOT NULL, object_key TEXT NOT NULL,
                     public_url TEXT NOT NULL, destination_id TEXT NOT NULL, destination_name TEXT NOT NULL,
                     mime_type TEXT NOT NULL, byte_size INTEGER NOT NULL, created_at INTEGER NOT NULL
                 );
                 INSERT INTO uploads VALUES ('A', 'a.png', '2026/a.png', 'https://x/a.png', 'D1', 'Test', 'image/png', 5, 1000);",
            )
            .unwrap();
        prepare(&connection).unwrap();
        // Running again (every launch) is a no-op.
        prepare(&connection).unwrap();
        assert!(has_column(&connection, "uploads", "expires_at").unwrap());
        assert!(has_column(&connection, "uploads", "content_hash").unwrap());
        assert!(has_column(&connection, "uploads", "source").unwrap());
        assert!(has_column(&connection, "uploads", "request_note").unwrap());
        assert!(has_column(&connection, "uploads", "share_page_closed").unwrap());
        assert!(has_column(&connection, "uploads", "trash_key").unwrap());
        assert!(has_column(&connection, "uploads", "remote").unwrap());
        assert!(has_column(&connection, "uploads", "gallery_places").unwrap());
        // The Library's columns and tables (docs/library.md).
        for column in ["starred_at", "star_updated_at", "note", "note_updated_at", "expiry_by_app"] {
            assert!(has_column(&connection, "uploads", column).unwrap(), "{column}");
        }
        for table in ["tags", "collections", "memberships", "galleries", "upload_text", "upload_text_fts"] {
            let count: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = ?1", [table], |row| row.get(0)).unwrap();
            assert_eq!(count, 1, "{table}");
        }

        let thumbnails = LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None);
        let history = History::on(Arc::new(Mutex::new(connection)), thumbnails);
        let old = history.get("A").unwrap();
        assert_eq!(old.local_filename, "a.png");
        assert_eq!(old.expires_at, None);
        assert_eq!(old.content_hash, None);
        assert_eq!(old.source, None);
        assert!(!old.share_page_closed);
        assert_eq!((old.starred_at, old.note.as_deref(), old.expiry_by_app), (None, None, false));
        assert!(old.tag_ids.is_empty() && old.collection_ids.is_empty());
        assert!(history.expired(i64::MAX).is_empty());
    }

    #[test]
    fn removing_a_record_removes_its_memberships_and_text() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let record = history.insert(NewRecord {
            local_filename: "a.png",
            object_key: "a.png",
            public_url: "https://img.example.com/a.png",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: None,
            content_hash: None,
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        });
        let library = history.library();
        let tag = library.create(crate::library::store::GroupKind::Tag, "Bug", None, 1).unwrap();
        library.add_members(crate::library::store::GroupKind::Tag, &tag.id, std::slice::from_ref(&record.id), 1).unwrap();
        library.set_starred(std::slice::from_ref(&record.id), true, 2).unwrap();
        history.text_index().store(&record.id, "Invoice 4471", "test", 3);
        let stored = history.get(&record.id).unwrap();
        assert_eq!((stored.tag_ids.clone(), stored.starred_at), (vec![tag.id.clone()], Some(2)));
        assert_eq!(history.all()[0].tag_ids, vec![tag.id.clone()]);
        // In the trash, it keeps them; the tag's count leaves it out.
        history.set_trashed(&record.id, 5, ".aktar-trash/x/a.png");
        assert_eq!(history.get(&record.id).unwrap().tag_ids, vec![tag.id.clone()]);
        assert_eq!(library.group(crate::library::store::GroupKind::Tag, &tag.id).unwrap().count, 0);
        history.restored(&record.id, None);
        assert_eq!(library.group(crate::library::store::GroupKind::Tag, &tag.id).unwrap().count, 1);
        history.delete(&record.id);
        assert!(library.memberships().is_empty());
        assert!(history.text_index().matching("4471").is_empty());
    }

    #[test]
    fn keeps_an_uploads_download_limit() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let record = history.insert(NewRecord {
            local_filename: "a.png",
            object_key: "aktar-limited/Q2xd8LmP0aZk3VbN7rT1yW/a.png",
            public_url: "https://files.example.com/aktar-limited/Q2xd8LmP0aZk3VbN7rT1yW/a.png",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: None,
            content_hash: None,
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        });
        assert_eq!(history.get(&record.id).unwrap().edge_limit, None);
        history.set_edge_limit(&record.id, Some(3));
        let read = history.get(&record.id).unwrap();
        assert_eq!(read.edge_limit, Some(3));
        assert_eq!(serde_json::to_value(&read).unwrap()["edgeLimit"], 3);
    }

    #[test]
    fn app_mode_expiry_survives_clear_expiry() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let new = |key: &'static str| NewRecord {
            local_filename: "a.png",
            object_key: key,
            public_url: "",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: None,
            content_hash: None,
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        };
        let by_app = history.insert(new("a.png"));
        let by_rule = history.insert(NewRecord { expire_after_days: Some(7), ..new("tmp/7d/b.png") });
        history.set_app_expiry(&by_app.id, Some(5_000), true);
        history.clear_expiry(&destination.id);
        assert_eq!(history.get(&by_app.id).unwrap().expires_at, Some(5_000));
        assert!(history.get(&by_app.id).unwrap().expiry_by_app);
        assert_eq!(history.get(&by_rule.id).unwrap().expires_at, None);
        // Never clears it.
        history.set_app_expiry(&by_app.id, None, false);
        let cleared = history.get(&by_app.id).unwrap();
        assert_eq!((cleared.expires_at, cleared.expiry_by_app), (None, false));
    }

    #[test]
    fn a_moved_destinations_uploads_keep_their_keys_and_links() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let source = destination();
        let record = history.insert(NewRecord {
            local_filename: "a.png",
            object_key: "2026/a.png",
            public_url: "https://img.example.com/2026/a.png",
            destination: &source,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: None,
            content_hash: None,
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: Some("2026/a.png.html"),
            encryption: None,
        });
        let mut target = destination();
        target.id = "B2".into();
        target.name = "Backblaze".into();
        history.repoint_destination(&source.id, &target);
        let moved = history.get(&record.id).unwrap();
        assert_eq!((moved.destination_id.as_str(), moved.destination_name.as_str()), ("B2", "Backblaze"));
        assert_eq!((moved.object_key.as_str(), moved.public_url.as_str()), ("2026/a.png", "https://img.example.com/2026/a.png"));
        assert_eq!(moved.share_page_key.as_deref(), Some("2026/a.png.html"));
    }

    #[test]
    fn keeps_share_pages_and_encryption_keys() {
        assert_eq!(share_url("https://cdn.example.com/2026/a%20b.png", "2026/a b.png", "2026/a b.png.html", None), "https://cdn.example.com/2026/a%20b.png.html");
        assert_eq!(share_url("https://cdn.example.com/e/X", "e/X", "e/X.html", Some("KEY")), "https://cdn.example.com/e/X.html#k=KEY");
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let new = |key: &'static str, page: Option<&'static str>, encryption: Option<(&'static str, Option<&'static str>)>| NewRecord {
            local_filename: "a.png",
            object_key: key,
            public_url: "",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: None,
            content_hash: None,
            watched_folder: None,
            source: Some(("request:R1", "Logs")),
            request_note: None,
            created_at: Some(1_000),
            share_page_key: page,
            encryption,
        };
        let plain = history.insert(NewRecord { public_url: "https://img.example.com/a.png", ..new("a.png", Some("a.png.html"), None) });
        let stored = history.get(&plain.id).unwrap();
        assert_eq!(stored.share_url.as_deref(), Some("https://img.example.com/a.png.html"));
        assert_eq!((stored.created_at, stored.source.as_deref(), stored.source_name.as_deref()), (1_000, Some("request:R1"), Some("Logs")));
        assert_eq!(stored.request_note, None);
        let noted = history.insert(NewRecord { request_note: Some("From the crash"), ..new("n.png", None, None) });
        assert_eq!(history.get(&noted.id).unwrap().request_note.as_deref(), Some("From the crash"));
        assert!(serde_json::to_string(&noted).unwrap().contains(r#""requestNote":"From the crash""#));
        let linked = history.insert(NewRecord { public_url: "https://img.example.com/e/X", ..new("e/X", Some("e/X.html"), Some(("KEY", None))) });
        assert_eq!(history.get(&linked.id).unwrap().share_url.as_deref(), Some("https://img.example.com/e/X.html#k=KEY"));
        assert_eq!(linked.share_url.as_deref(), Some("https://img.example.com/e/X.html#k=KEY"));
        // A password's key never goes in the link.
        let password = history.insert(NewRecord { public_url: "https://img.example.com/e/Y", ..new("e/Y", Some("e/Y.html"), Some(("KEY", Some("00ff")))) });
        let stored = history.get(&password.id).unwrap();
        assert_eq!(stored.share_url.as_deref(), Some("https://img.example.com/e/Y.html"));
        assert_eq!((stored.encryption_key.as_deref(), stored.encryption_salt.as_deref()), (Some("KEY"), Some("00ff")));
        assert!(!serde_json::to_string(&stored).unwrap().contains("KEY"), "the key isn't sent to the windows");
        // A gallery: the page goes with the last of its files.
        let b = history.insert(new("b.png", None, None));
        history.set_share_page(&[plain.id.clone(), b.id.clone()], "a.png.gallery.html");
        assert!(history.others_with_page(&destination.id, "a.png.gallery.html", &plain.id));
        // One in the trash keeps the page's Edge comments, not the page.
        history.set_trashed(&b.id, 5, ".aktar-trash/x/b.png");
        assert!(!history.others_with_page(&destination.id, "a.png.gallery.html", &plain.id));
        assert!(history.page_kept_by_others(&destination.id, "a.png.gallery.html", &plain.id));
        history.delete(&b.id);
        assert!(!history.page_kept_by_others(&destination.id, "a.png.gallery.html", &plain.id));
        assert!(!history.others_with_page(&destination.id, "a.png.gallery.html", &plain.id));
        assert_eq!(history.get(&plain.id).unwrap().share_page_key.as_deref(), Some("a.png.gallery.html"));
        // Closing a page's link marks every record that shares it.
        let c = history.insert(new("c.png", None, None));
        history.set_share_page(std::slice::from_ref(&c.id), "a.png.gallery.html");
        assert!(!history.page_closed(&destination.id, "a.png.gallery.html"));
        history.set_page_closed(&destination.id, "a.png.gallery.html", true);
        assert!(history.page_closed(&destination.id, "a.png.gallery.html"));
        assert_eq!(history.page_write_key(&destination.id, "a.png.gallery.html"), "a.png.gallery.html.closed");
        assert_eq!(history.page_write_key(&destination.id, "e/X.html"), "e/X.html");
        assert!(history.get(&plain.id).unwrap().share_page_closed && history.get(&c.id).unwrap().share_page_closed);
        assert!(!history.get(&linked.id).unwrap().share_page_closed);
        assert!(serde_json::to_string(&history.get(&c.id).unwrap()).unwrap().contains(r#""sharePageClosed":true"#));
        history.set_page_closed(&destination.id, "a.png.gallery.html", false);
        assert!(!history.page_closed(&destination.id, "a.png.gallery.html"));
        assert_eq!(history.page_write_key(&destination.id, "a.png.gallery.html"), "a.png.gallery.html");
        assert!(!history.get(&plain.id).unwrap().share_page_closed);
    }

    /// What asks for a few uploads finds them without reading the rest.
    #[test]
    fn finds_uploads_by_id_page_and_date() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::for_tests(Arc::new(Mutex::new(connection)));
        let destination = destination();
        let insert = |name: &str, created_at: i64, page: Option<&str>| {
            history.insert(NewRecord {
                local_filename: name,
                object_key: name,
                public_url: "https://img.example.com/a.png",
                destination: &destination,
                mime_type: "image/png",
                byte_size: 5,
                expire_after_days: None,
                content_hash: None,
                watched_folder: None,
                source: None,
                request_note: None,
                created_at: Some(created_at),
                share_page_key: page,
                encryption: None,
            })
        };
        let old = insert("old.png", 1_000, Some("p/index.html"));
        let new = insert("new.png", 3_000, Some("p/index.html"));
        let other = insert("other.png", 2_000, None);
        let library = history.library();
        let tag = library.create(crate::library::store::GroupKind::Tag, "Bug", None, 1).unwrap();
        library.add_members(crate::library::store::GroupKind::Tag, &tag.id, &[old.id.clone(), other.id.clone()], 2).unwrap();

        assert_eq!(history.get(&old.id).unwrap().tag_ids, vec![tag.id.clone()]);
        assert!(history.get(&new.id).unwrap().tag_ids.is_empty());
        // From a link or the CLI it may be written another way.
        assert_eq!(history.get(&old.id.to_lowercase()).unwrap().id, old.id);
        assert!(history.get("nothing").is_none());

        let ids = |records: Vec<UploadRecord>| records.into_iter().map(|record| record.id).collect::<Vec<_>>();
        assert_eq!(ids(history.with_page("D1", "p/index.html")), [old.id.clone(), new.id.clone()]);
        assert!(history.with_page("D2", "p/index.html").is_empty());
        assert_eq!(ids(history.recent(2)), [new.id.clone(), other.id.clone()]);
        assert_eq!(history.recent(2)[1].tag_ids, vec![tag.id]);
        assert_eq!(ids(history.recent(10)), ids(history.all()));
        assert_eq!(history.starred_count(), 0);
        library.set_starred(&[old.id.clone(), new.id.clone()], true, 5).unwrap();
        history.set_trashed(&new.id, 6, "trash/new.png");
        assert_eq!(history.starred_count(), 1);
        history.thumbnails.remove_all();
    }

    #[test]
    fn hides_uploads_in_the_trash() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let record = history.insert(NewRecord {
            local_filename: "a.png",
            object_key: "2026/a.png",
            public_url: "https://img.example.com/2026/a.png",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: None,
            content_hash: Some("h"),
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: Some("2026/a.png.html"),
            encryption: None,
        });
        assert!(history.page_used_by_others(&destination.id, "2026/a.png.html", "2026/b.png"));
        assert!(!history.page_used_by_others(&destination.id, "2026/a.png.html", "2026/a.png"));
        history.set_trashed(&record.id, 1_000, ".aktar-trash/2026-12-04/2026/a.png");
        // Left out of history, lookups by key, content and page, and the
        // local API's lookup by ID.
        assert!(history.all().is_empty());
        assert!(history.with_object(&destination.id, "2026/a.png").is_empty());
        assert!(history.with_content(&destination.id, "h").is_empty());
        assert!(!history.page_used_by_others(&destination.id, "2026/a.png.html", "2026/b.png"));
        assert!(history.get_listed(&record.id).is_none());
        // Still a record of the key for an import from another service (it
        // can be restored), on this destination only.
        assert!(history.has_object(&destination.id, "2026/a.png"));
        assert!(!history.has_object("D2", "2026/a.png"));
        let trashed = history.trashed(&destination.id);
        assert_eq!(trashed.len(), 1);
        assert_eq!((trashed[0].trashed_at, trashed[0].trash_key.as_deref()), (Some(1_000), Some(".aktar-trash/2026-12-04/2026/a.png")));
        // A restore under another name brings it back there.
        history.restored(&record.id, Some(("2026/a-2.png", "https://img.example.com/2026/a-2.png")));
        let restored = history.get_listed(&record.id).unwrap();
        assert_eq!((restored.trashed_at, restored.trash_key), (None, None));
        assert_eq!((restored.object_key.as_str(), restored.public_url.as_str()), ("2026/a-2.png", "https://img.example.com/2026/a-2.png"));
        assert_eq!(restored.share_url.as_deref(), Some("https://img.example.com/2026/a.png.html"));
        assert_eq!(history.all().len(), 1);
        // Deleted: no record of the key any more.
        assert!(history.has_object(&destination.id, "2026/a-2.png"));
        history.delete(&record.id);
        assert!(!history.has_object(&destination.id, "2026/a-2.png"));
    }

    #[test]
    fn replaces_in_place() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        assert!(has_column(&connection, "uploads", "replaced_at").unwrap());
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let record = history.insert(NewRecord {
            local_filename: "a.png",
            object_key: "tmp/7d/a.png",
            public_url: "https://img.example.com/tmp/7d/a.png",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: Some(7),
            content_hash: Some("old"),
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        });
        assert_eq!(record.replaced_at, None);
        let replaced = history
            .replaced(&record.id, Replacement { byte_size: 9, content_hash: Some("new"), mime_type: "image/jpeg", expire_after_days: Some(7) })
            .unwrap();
        // Same entry, key, link, name and upload date; the new file's facts.
        assert_eq!(replaced.id, record.id);
        assert_eq!(replaced.object_key, record.object_key);
        assert_eq!(replaced.public_url, record.public_url);
        assert_eq!(replaced.local_filename, "a.png");
        assert_eq!(replaced.created_at, record.created_at);
        assert_eq!((replaced.byte_size, replaced.content_hash.as_deref(), replaced.mime_type.as_str()), (9, Some("new"), "image/jpeg"));
        let replaced_at = replaced.replaced_at.unwrap();
        assert!(replaced_at >= record.created_at);
        // Its 7 days start again.
        assert_eq!(replaced.expires_at, Some(replaced_at + 7 * 86_400_000));
        assert_eq!(history.with_content(&destination.id, "new").len(), 1);
        assert!(history.with_content(&destination.id, "old").is_empty());
    }

    #[test]
    fn tracks_expiring_uploads() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let record = history.insert(NewRecord {
            local_filename: "a.png",
            object_key: "tmp/7d/a.png",
            public_url: "https://img.example.com/tmp/7d/a.png",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: Some(7),
            content_hash: None,
            watched_folder: Some(("F1", "Screenshots")),
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        });
        assert_eq!(history.get(&record.id).unwrap().source.as_deref(), Some("watchedFolder:F1"));
        assert_eq!(history.get(&record.id).unwrap().source_name.as_deref(), Some("Screenshots"));
        let expires_at = record.expires_at.unwrap();
        assert_eq!(expires_at, record.created_at + 7 * 86_400_000);
        assert_eq!(history.get(&record.id).unwrap().expires_at, Some(expires_at));
        assert!(history.expired(expires_at - 1).is_empty());
        assert_eq!(history.expired(expires_at).len(), 1);

        // Renamed inside its folder: still expires on the same day.
        history.object_moved("tmp/7d/a.png", "tmp/7d/b.png", &destination, true);
        assert_eq!(history.get(&record.id).unwrap().expires_at, Some(expires_at));
        // Moved out of it: kept for good.
        history.object_moved("tmp/7d/b.png", "keep/b.png", &destination, true);
        let moved = history.get(&record.id).unwrap();
        assert_eq!(moved.expires_at, None);
        assert_eq!(moved.public_url, "https://img.example.com/keep/b.png");
        // Moved into a tmp/ folder: expires only if the bucket has the rules.
        history.object_moved("keep/b.png", "tmp/1d/b.png", &destination, false);
        assert_eq!(history.get(&record.id).unwrap().expires_at, None);
        history.object_moved("tmp/1d/b.png", "tmp/14d/b.png", &destination, true);
        assert!(history.get(&record.id).unwrap().expires_at.is_some());
    }

    #[test]
    fn clears_expiry_when_the_rules_go() {
        let connection = Connection::open_in_memory().unwrap();
        prepare(&connection).unwrap();
        let history = History::on(Arc::new(Mutex::new(connection)), LocalStore::open(std::env::temp_dir().join("aktar-history-test"), None));
        let destination = destination();
        let record = history.insert(NewRecord {
            local_filename: "a.png",
            object_key: "tmp/1d/a.png",
            public_url: "https://img.example.com/tmp/1d/a.png",
            destination: &destination,
            mime_type: "image/png",
            byte_size: 5,
            expire_after_days: Some(1),
            content_hash: Some("abc"),
            watched_folder: None,
            source: None,
            request_note: None,
            created_at: None,
            share_page_key: None,
            encryption: None,
        });
        assert_eq!(history.with_content(&destination.id, "abc").len(), 1);
        assert!(history.with_content("other", "abc").is_empty());
        assert!(history.with_content(&destination.id, "abd").is_empty());
        // Before hashing: only a file of the same size (5 bytes) can be it.
        assert!(history.may_have_content(&destination.id, 5));
        assert!(!history.may_have_content(&destination.id, 6));
        assert!(!history.may_have_content("other", 5));
        // A record that doesn't know its size could be any file.
        history.connection.lock().unwrap().execute("UPDATE uploads SET byte_size = 0", []).unwrap();
        assert!(history.may_have_content(&destination.id, 6));
        history.connection.lock().unwrap().execute("UPDATE uploads SET content_hash = NULL", []).unwrap();
        assert!(!history.may_have_content(&destination.id, 6));
        history.clear_expiry("other");
        assert!(history.get(&record.id).unwrap().expires_at.is_some());
        history.clear_expiry(&destination.id);
        assert_eq!(history.get(&record.id).unwrap().expires_at, None);
        assert!(history.expired(i64::MAX).is_empty());
    }
}
