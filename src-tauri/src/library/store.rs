//! Stars, notes, tags, collections, memberships and galleries in
//! history.sqlite (the Mac repo's docs/library.md, "Data model per
//! platform", Desktop).
//!
//! Sync-ready (docs/history-sync.md): every entity has a random UUID id,
//! `created_at` and `updated_at`; a deleted tag, collection or gallery
//! keeps its row with `deleted_at`, a removed membership with
//! `removed_at`; star and note carry their own `*_updated_at` for a last
//! writer wins merge per field. Memberships are keyed by `(kind, group_id,
//! upload_id)`, never by an id of their own, so the same tag added on two
//! devices is one membership. Tags and collections compare by their folded
//! name (`fold`); two devices creating "Bug" get two ids, merged by
//! `adopt_remote_group` keeping the older one.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::fold;
use crate::t;

pub const MAX_TAGS_PER_UPLOAD: usize = 20;
pub const MAX_TAGS: usize = 500;
pub const MAX_COLLECTIONS: usize = 200;
pub const MAX_COLLECTION_ITEMS: usize = 10_000;
pub const MAX_NOTE_CHARACTERS: usize = 2_000;
/// Tombstones older than this are purged at launch, unless history sync
/// is on (`super::keeps_tombstones`).
pub const TOMBSTONE_MILLIS: i64 = 180 * 86_400_000;
/// The fixed tag colors; none by default.
pub const COLORS: [&str; 8] = ["red", "orange", "yellow", "green", "teal", "blue", "purple", "gray"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupKind {
    Tag,
    Collection,
}

impl GroupKind {
    fn table(self) -> &'static str {
        match self {
            GroupKind::Tag => "tags",
            GroupKind::Collection => "collections",
        }
    }

    /// The `kind` column of memberships.
    pub fn raw(self) -> &'static str {
        match self {
            GroupKind::Tag => "tag",
            GroupKind::Collection => "collection",
        }
    }

    pub fn max_name_characters(self) -> usize {
        match self {
            GroupKind::Tag => 40,
            GroupKind::Collection => 60,
        }
    }

    fn max_groups(self) -> usize {
        match self {
            GroupKind::Tag => MAX_TAGS,
            GroupKind::Collection => MAX_COLLECTIONS,
        }
    }
}

/// A tag or a collection, with how many uploads (not in the trash) it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
    pub kind: GroupKind,
    pub name: String,
    pub folded_name: String,
    /// Tags only: one of `COLORS`.
    pub color: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub count: i64,
}

/// A gallery page made from uploads that already exist (part 3.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gallery {
    pub id: String,
    pub destination_id: String,
    pub page_key: String,
    /// The uploads' ids, in page order.
    pub member_ids: Vec<String>,
    /// "<first> +N" at the time.
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub expires_at: Option<i64>,
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryError {
    EmptyName,
    NameTooLong(usize),
    InvalidName,
    /// Another tag or collection has the same folded name: its id and name.
    Exists { kind: GroupKind, id: String, name: String },
    TooManyGroups(GroupKind),
    NotFound,
    TooManyTagsOnUpload,
    CollectionFull,
    InvalidColor,
    NoteTooLong,
    Database(String),
}

impl fmt::Display for LibraryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            LibraryError::EmptyName => t!("Enter a name."),
            LibraryError::NameTooLong(max) => t!("The name can be at most {0} characters.", max),
            LibraryError::InvalidName => t!("The name can’t contain double quotes or control characters."),
            LibraryError::Exists { kind: GroupKind::Tag, name, .. } => t!("A tag named “{0}” already exists.", name),
            LibraryError::Exists { kind: GroupKind::Collection, name, .. } => t!("A collection named “{0}” already exists.", name),
            LibraryError::TooManyGroups(GroupKind::Tag) => t!("You can have at most {0} tags.", MAX_TAGS),
            LibraryError::TooManyGroups(GroupKind::Collection) => t!("You can have at most {0} collections.", MAX_COLLECTIONS),
            LibraryError::NotFound => t!("It doesn’t exist any more."),
            // The local API's wording (docs/library.md, "Local API").
            LibraryError::TooManyTagsOnUpload => "Too many tags on this upload (20 at most).".to_string(),
            LibraryError::CollectionFull => t!("A collection can hold at most {0} uploads.", MAX_COLLECTION_ITEMS),
            LibraryError::InvalidColor => "Unknown color.".to_string(),
            LibraryError::NoteTooLong => t!("A note can be at most {0} characters.", MAX_NOTE_CHARACTERS),
            LibraryError::Database(message) => message.clone(),
        };
        formatter.write_str(&message)
    }
}

impl From<rusqlite::Error> for LibraryError {
    fn from(error: rusqlite::Error) -> Self {
        LibraryError::Database(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, LibraryError>;

/// A name as typed, trimmed and checked: 1 to 40 (tags) or 60
/// (collections) characters, no control characters, no double quote (it
/// ends a quoted search term).
pub fn checked_name(kind: GroupKind, name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(LibraryError::EmptyName);
    }
    let max = kind.max_name_characters();
    if name.chars().count() > max {
        return Err(LibraryError::NameTooLong(max));
    }
    if name.chars().any(|character| character.is_control() || character == '"') {
        return Err(LibraryError::InvalidName);
    }
    Ok(name.to_string())
}

/// What adding uploads to a tag or collection did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddReport {
    /// Newly added (not already in it), for Undo.
    pub added: Vec<String>,
    /// Left out: the upload has 20 tags already, or the collection is full.
    pub skipped: Vec<String>,
}

/// A value and when it was last set, for a last writer wins merge. History
/// sync (the next stage, docs/history-sync.md) merges with it; until then
/// only the tests do.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamped<T> {
    pub value: Option<T>,
    pub updated_at: Option<i64>,
}

/// Last writer wins per field: the later stamp, the local one on a tie
/// (history sync breaks ties by device id; one device has nothing to
/// break). A value never stamped loses to one that was.
#[cfg_attr(not(test), allow(dead_code))]
pub fn last_writer_wins<T: Clone>(local: &Stamped<T>, remote: &Stamped<T>) -> Stamped<T> {
    match (local.updated_at, remote.updated_at) {
        (_, None) => local.clone(),
        (None, Some(_)) => remote.clone(),
        (Some(local_at), Some(remote_at)) if remote_at > local_at => remote.clone(),
        _ => local.clone(),
    }
}

/// The library's tables, in the history's database.
#[derive(Clone)]
pub struct LibraryStore {
    connection: Arc<Mutex<Connection>>,
}

/// Creates the tables and columns, or brings an older database up to date.
pub fn prepare(connection: &Connection) -> rusqlite::Result<()> {
    for column in ["starred_at INTEGER", "star_updated_at INTEGER", "note TEXT", "note_updated_at INTEGER", "expiry_by_app INTEGER"] {
        let name = column.split(' ').next().unwrap_or_default();
        if !crate::history::has_column(connection, "uploads", name)? {
            connection.execute_batch(&format!("ALTER TABLE uploads ADD COLUMN {column};"))?;
        }
    }
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS tags (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL,
             folded_name TEXT NOT NULL, color TEXT, created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL, deleted_at INTEGER);
         CREATE UNIQUE INDEX IF NOT EXISTS tags_name ON tags (folded_name) WHERE deleted_at IS NULL;
         CREATE TABLE IF NOT EXISTS collections (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL,
             folded_name TEXT NOT NULL, created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL, deleted_at INTEGER);
         CREATE UNIQUE INDEX IF NOT EXISTS collections_name ON collections (folded_name) WHERE deleted_at IS NULL;
         CREATE TABLE IF NOT EXISTS memberships (kind TEXT NOT NULL, group_id TEXT NOT NULL,
             upload_id TEXT NOT NULL, added_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
             removed_at INTEGER, PRIMARY KEY (kind, group_id, upload_id));
         CREATE INDEX IF NOT EXISTS memberships_upload ON memberships (upload_id);
         CREATE TABLE IF NOT EXISTS galleries (id TEXT PRIMARY KEY NOT NULL, destination_id TEXT NOT NULL,
             page_key TEXT NOT NULL, member_ids TEXT NOT NULL, title TEXT NOT NULL,
             created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, expires_at INTEGER,
             closed INTEGER, deleted_at INTEGER);",
    )?;
    super::text_index::prepare(connection)
}

impl LibraryStore {
    pub fn new(connection: Arc<Mutex<Connection>>) -> Self {
        Self { connection }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection.lock().unwrap()
    }

    // MARK: - Tags and collections

    fn group_select(kind: GroupKind) -> String {
        let color = if kind == GroupKind::Tag { "g.color" } else { "NULL" };
        format!(
            "SELECT g.id, g.name, g.folded_name, {color}, g.created_at, g.updated_at,
                 (SELECT COUNT(*) FROM memberships m JOIN uploads u ON u.id = m.upload_id
                  WHERE m.kind = '{raw}' AND m.group_id = g.id AND m.removed_at IS NULL AND u.trashed_at IS NULL)
             FROM {table} g WHERE g.deleted_at IS NULL",
            raw = kind.raw(),
            table = kind.table()
        )
    }

    fn group_from_row(kind: GroupKind, row: &rusqlite::Row) -> rusqlite::Result<Group> {
        Ok(Group {
            id: row.get(0)?,
            kind,
            name: row.get(1)?,
            folded_name: row.get(2)?,
            color: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
            count: row.get(6)?,
        })
    }

    /// The tags or collections, sorted by folded name.
    pub fn groups(&self, kind: GroupKind) -> Vec<Group> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare(&format!("{} ORDER BY g.folded_name, g.id", Self::group_select(kind))) else {
            return Vec::new();
        };
        statement
            .query_map([], |row| Self::group_from_row(kind, row))
            .map(|rows| rows.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn group(&self, kind: GroupKind, id: &str) -> Option<Group> {
        let connection = self.lock();
        connection
            .query_row(&format!("{} AND g.id = ?1 COLLATE NOCASE", Self::group_select(kind)), [id], |row| Self::group_from_row(kind, row))
            .optional()
            .ok()
            .flatten()
    }

    /// The tag or collection named `name` (folded, exact).
    pub fn find_by_name(&self, kind: GroupKind, name: &str) -> Option<Group> {
        let folded = fold(name);
        let connection = self.lock();
        connection
            .query_row(&format!("{} AND g.folded_name = ?1", Self::group_select(kind)), [folded], |row| Self::group_from_row(kind, row))
            .optional()
            .ok()
            .flatten()
    }

    fn count_groups(connection: &Connection, kind: GroupKind) -> rusqlite::Result<usize> {
        connection
            .query_row(&format!("SELECT COUNT(*) FROM {} WHERE deleted_at IS NULL", kind.table()), [], |row| row.get::<_, i64>(0))
            .map(|count| count as usize)
    }

    fn existing(connection: &Connection, kind: GroupKind, folded: &str, except: Option<&str>) -> rusqlite::Result<Option<(String, String)>> {
        connection
            .query_row(
                &format!("SELECT id, name FROM {} WHERE folded_name = ?1 AND deleted_at IS NULL AND id != ?2", kind.table()),
                params![folded, except.unwrap_or_default()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
    }

    /// A new tag or collection; `color` only for tags.
    pub fn create(&self, kind: GroupKind, name: &str, color: Option<&str>, now: i64) -> Result<Group> {
        let name = checked_name(kind, name)?;
        let color = checked_color(kind, color)?;
        let folded = fold(&name);
        let id = crate::util::new_id();
        {
            let connection = self.lock();
            if let Some((id, name)) = Self::existing(&connection, kind, &folded, None)? {
                return Err(LibraryError::Exists { kind, id, name });
            }
            if Self::count_groups(&connection, kind)? >= kind.max_groups() {
                return Err(LibraryError::TooManyGroups(kind));
            }
            match kind {
                GroupKind::Tag => connection.execute(
                    "INSERT INTO tags (id, name, folded_name, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params![id, name, folded, color, now],
                )?,
                GroupKind::Collection => connection.execute(
                    "INSERT INTO collections (id, name, folded_name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![id, name, folded, now],
                )?,
            };
        }
        self.group(kind, &id).ok_or(LibraryError::NotFound)
    }

    /// The tag named `name`, made when there's none (the local API's
    /// `addTags`, the token field's Return on a new name).
    pub fn tag_named(&self, name: &str, now: i64) -> Result<Group> {
        match self.find_by_name(GroupKind::Tag, name) {
            Some(tag) => Ok(tag),
            None => self.create(GroupKind::Tag, name, None, now),
        }
    }

    /// Renames a tag or collection. To a name another one has: with
    /// `merge`, every membership moves there and this one is deleted (the
    /// other is returned); without, `LibraryError::Exists` (the window asks
    /// "Merge ... into ...?").
    pub fn rename(&self, kind: GroupKind, id: &str, name: &str, merge: bool, now: i64) -> Result<Group> {
        let name = checked_name(kind, name)?;
        let folded = fold(&name);
        let current = self.group(kind, id).ok_or(LibraryError::NotFound)?;
        let existing = Self::existing(&self.lock(), kind, &folded, Some(&current.id))?;
        if let Some((other_id, other_name)) = existing {
            if !merge {
                return Err(LibraryError::Exists { kind, id: other_id, name: other_name });
            }
            self.merge_into(kind, &current.id, &other_id, now)?;
            return self.group(kind, &other_id).ok_or(LibraryError::NotFound);
        }
        self.lock().execute(
            &format!("UPDATE {} SET name = ?2, folded_name = ?3, updated_at = ?4 WHERE id = ?1", kind.table()),
            params![current.id, name, folded, now],
        )?;
        self.group(kind, &current.id).ok_or(LibraryError::NotFound)
    }

    pub fn set_color(&self, id: &str, color: Option<&str>, now: i64) -> Result<()> {
        let color = checked_color(GroupKind::Tag, color)?;
        let changed = self.lock().execute("UPDATE tags SET color = ?2, updated_at = ?3 WHERE id = ?1 AND deleted_at IS NULL", params![id, color, now])?;
        if changed == 0 {
            return Err(LibraryError::NotFound);
        }
        Ok(())
    }

    /// Deletes a tag or collection: it keeps its row with `deleted_at`, and
    /// its memberships are removed (tombstoned). The uploads stay.
    pub fn delete(&self, kind: GroupKind, id: &str, now: i64) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            &format!("UPDATE {} SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", kind.table()),
            params![id, now],
        )?;
        transaction.execute(
            "UPDATE memberships SET removed_at = ?3, updated_at = ?3 WHERE kind = ?1 AND group_id = ?2 AND removed_at IS NULL",
            params![kind.raw(), id, now],
        )?;
        transaction.commit()?;
        if changed == 0 {
            return Err(LibraryError::NotFound);
        }
        Ok(())
    }

    /// Moves every membership of `from` to `into`, then deletes `from`.
    fn merge_into(&self, kind: GroupKind, from: &str, into: &str, now: i64) -> Result<()> {
        let members = self.members(kind, from);
        // Merging never runs into the 20-tag limit: an upload with both
        // tags loses one.
        self.add_members_unchecked(kind, into, &members, now)?;
        self.delete(kind, from, now)
    }

    /// The uploads in a tag or collection, newest added first (whether in
    /// the trash or not).
    pub fn members(&self, kind: GroupKind, group_id: &str) -> Vec<String> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare(
            "SELECT upload_id FROM memberships WHERE kind = ?1 AND group_id = ?2 AND removed_at IS NULL ORDER BY added_at DESC, upload_id",
        ) else {
            return Vec::new();
        };
        statement
            .query_map(params![kind.raw(), group_id], |row| row.get(0))
            .map(|rows| rows.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default()
    }

    fn add_members_unchecked(&self, kind: GroupKind, group_id: &str, upload_ids: &[String], now: i64) -> Result<Vec<String>> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut added = Vec::new();
        for upload_id in upload_ids {
            if Self::insert_membership(&transaction, kind, group_id, upload_id, now)? {
                added.push(upload_id.clone());
            }
        }
        transaction.commit()?;
        Ok(added)
    }

    /// True when it wasn't a member already.
    fn insert_membership(connection: &Connection, kind: GroupKind, group_id: &str, upload_id: &str, now: i64) -> rusqlite::Result<bool> {
        let changed = connection.execute(
            "INSERT INTO memberships (kind, group_id, upload_id, added_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT (kind, group_id, upload_id) DO UPDATE SET removed_at = NULL, added_at = ?4, updated_at = ?4
             WHERE removed_at IS NOT NULL",
            params![kind.raw(), group_id, upload_id, now],
        )?;
        Ok(changed > 0)
    }

    /// Adds uploads to a tag or collection. An upload with 20 tags already,
    /// or a full collection, is skipped and reported.
    pub fn add_members(&self, kind: GroupKind, group_id: &str, upload_ids: &[String], now: i64) -> Result<AddReport> {
        let group = self.group(kind, group_id).ok_or(LibraryError::NotFound)?;
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut report = AddReport::default();
        let mut items: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM memberships WHERE kind = 'collection' AND group_id = ?1 AND removed_at IS NULL",
            [&group.id],
            |row| row.get(0),
        )?;
        for upload_id in upload_ids {
            let member: bool = transaction.query_row(
                "SELECT COUNT(*) FROM memberships WHERE kind = ?1 AND group_id = ?2 AND upload_id = ?3 AND removed_at IS NULL",
                params![kind.raw(), group.id, upload_id],
                |row| row.get::<_, i64>(0).map(|count| count > 0),
            )?;
            if member {
                continue;
            }
            let full = match kind {
                GroupKind::Tag => Self::active_tag_count(&transaction, upload_id)? >= MAX_TAGS_PER_UPLOAD,
                GroupKind::Collection => items as usize >= MAX_COLLECTION_ITEMS,
            };
            if full {
                report.skipped.push(upload_id.clone());
                continue;
            }
            if Self::insert_membership(&transaction, kind, &group.id, upload_id, now)? {
                report.added.push(upload_id.clone());
                items += 1;
            }
        }
        transaction.commit()?;
        Ok(report)
    }

    fn active_tag_count(connection: &Connection, upload_id: &str) -> rusqlite::Result<usize> {
        connection
            .query_row(
                "SELECT COUNT(*) FROM memberships m JOIN tags t ON t.id = m.group_id
                 WHERE m.kind = 'tag' AND m.upload_id = ?1 AND m.removed_at IS NULL AND t.deleted_at IS NULL",
                [upload_id],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count as usize)
    }

    /// Removes uploads from a tag or collection (tombstoned); returns the
    /// ones that were in it, for Undo.
    pub fn remove_members(&self, kind: GroupKind, group_id: &str, upload_ids: &[String], now: i64) -> Result<Vec<String>> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut removed = Vec::new();
        for upload_id in upload_ids {
            let changed = transaction.execute(
                "UPDATE memberships SET removed_at = ?4, updated_at = ?4 WHERE kind = ?1 AND group_id = ?2 AND upload_id = ?3 AND removed_at IS NULL",
                params![kind.raw(), group_id, upload_id, now],
            )?;
            if changed > 0 {
                removed.push(upload_id.clone());
            }
        }
        transaction.commit()?;
        Ok(removed)
    }

    /// Every upload's tags and collections (ids, of ones not deleted).
    pub fn memberships(&self) -> HashMap<String, (Vec<String>, Vec<String>)> {
        let mut result = HashMap::new();
        read_memberships(&self.lock(), None, &mut result);
        result
    }

    /// The same for a few uploads: the index finds theirs, where reading
    /// everyone's takes longer the more of the history is tagged.
    pub fn memberships_of(&self, upload_ids: &[String]) -> HashMap<String, (Vec<String>, Vec<String>)> {
        let connection = self.lock();
        let mut result = HashMap::new();
        for upload_id in upload_ids {
            read_memberships(&connection, Some(upload_id), &mut result);
        }
        result
    }

    /// An upload left the history (Remove from History, Delete for Good,
    /// the expiry sweep, a delete without trash): its memberships are
    /// removed (tombstoned). Its star and note go with its row.
    pub fn record_removed(&self, upload_id: &str, now: i64) {
        if let Err(error) = self.lock().execute(
            "UPDATE memberships SET removed_at = ?2, updated_at = ?2 WHERE upload_id = ?1 AND removed_at IS NULL",
            params![upload_id, now],
        ) {
            log::error!("Could not update the library: {error}");
        }
    }

    // MARK: - Star and note

    /// Stars or unstars uploads; returns each one's `starred_at` before, for
    /// Undo (`restore_stars`).
    pub fn set_starred(&self, upload_ids: &[String], starred: bool, now: i64) -> Result<Vec<(String, Option<i64>)>> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut before = Vec::new();
        for upload_id in upload_ids {
            let previous: Option<Option<i64>> =
                transaction.query_row("SELECT starred_at FROM uploads WHERE id = ?1", [upload_id], |row| row.get(0)).optional()?;
            let Some(previous) = previous else { continue };
            if previous.is_some() == starred {
                continue;
            }
            transaction.execute(
                "UPDATE uploads SET starred_at = ?2, star_updated_at = ?3 WHERE id = ?1",
                params![upload_id, starred.then_some(now), now],
            )?;
            before.push((upload_id.clone(), previous));
        }
        transaction.commit()?;
        Ok(before)
    }

    /// Undo of `set_starred`.
    pub fn restore_stars(&self, previous: &[(String, Option<i64>)], now: i64) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        for (upload_id, starred_at) in previous {
            transaction.execute("UPDATE uploads SET starred_at = ?2, star_updated_at = ?3 WHERE id = ?1", params![upload_id, starred_at, now])?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Sets an upload's note; an empty one (after trimming) clears it.
    pub fn set_note(&self, upload_id: &str, note: &str, now: i64) -> Result<()> {
        if note.chars().count() > MAX_NOTE_CHARACTERS {
            return Err(LibraryError::NoteTooLong);
        }
        let note = Some(note).filter(|note| !note.trim().is_empty());
        let changed = self.lock().execute(
            "UPDATE uploads SET note = ?2, note_updated_at = ?3 WHERE id = ?1",
            params![upload_id, note, now],
        )?;
        if changed == 0 {
            return Err(LibraryError::NotFound);
        }
        Ok(())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// The star of an upload as stamped, for a merge.
    pub fn star(&self, upload_id: &str) -> Option<Stamped<i64>> {
        self.lock()
            .query_row("SELECT starred_at, star_updated_at FROM uploads WHERE id = ?1", [upload_id], |row| {
                Ok(Stamped { value: row.get(0)?, updated_at: row.get(1)? })
            })
            .optional()
            .ok()
            .flatten()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn note(&self, upload_id: &str) -> Option<Stamped<String>> {
        self.lock()
            .query_row("SELECT note, note_updated_at FROM uploads WHERE id = ?1", [upload_id], |row| {
                Ok(Stamped { value: row.get(0)?, updated_at: row.get(1)? })
            })
            .optional()
            .ok()
            .flatten()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// Applies another device's star (history sync): last writer wins.
    pub fn merge_star(&self, upload_id: &str, remote: &Stamped<i64>) -> Result<()> {
        let local = self.star(upload_id).ok_or(LibraryError::NotFound)?;
        let winner = last_writer_wins(&local, remote);
        if winner != local {
            self.lock().execute(
                "UPDATE uploads SET starred_at = ?2, star_updated_at = ?3 WHERE id = ?1",
                params![upload_id, winner.value, winner.updated_at],
            )?;
        }
        Ok(())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// Applies another device's note (history sync): last writer wins.
    pub fn merge_note(&self, upload_id: &str, remote: &Stamped<String>) -> Result<()> {
        let local = self.note(upload_id).ok_or(LibraryError::NotFound)?;
        let winner = last_writer_wins(&local, remote);
        if winner != local {
            self.lock().execute(
                "UPDATE uploads SET note = ?2, note_updated_at = ?3 WHERE id = ?1",
                params![upload_id, winner.value, winner.updated_at],
            )?;
        }
        Ok(())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// Another device's tag or collection arrives (history sync). When one
    /// here has the same folded name, the two are one: the older id
    /// survives (then the smaller id), the other's memberships move to it
    /// and it's deleted. Returns the surviving id, which the incoming
    /// memberships are to use.
    pub fn adopt_remote_group(&self, kind: GroupKind, id: &str, name: &str, created_at: i64, now: i64) -> Result<String> {
        if let Some(existing) = self.group(kind, id) {
            return Ok(existing.id);
        }
        let name = checked_name(kind, name)?;
        let folded = fold(&name);
        let local = Self::existing(&self.lock(), kind, &folded, None)?;
        let Some((local_id, _)) = local else {
            let connection = self.lock();
            match kind {
                GroupKind::Tag => connection.execute(
                    "INSERT INTO tags (id, name, folded_name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, name, folded, created_at, now],
                )?,
                GroupKind::Collection => connection.execute(
                    "INSERT INTO collections (id, name, folded_name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, name, folded, created_at, now],
                )?,
            };
            return Ok(id.to_string());
        };
        let local_group = self.group(kind, &local_id).ok_or(LibraryError::NotFound)?;
        let remote_survives = (created_at, id) < (local_group.created_at, local_group.id.as_str());
        if !remote_survives {
            return Ok(local_group.id);
        }
        // The remote one is older: it takes the name; the local one's
        // memberships move to it.
        let members = self.members(kind, &local_group.id);
        self.delete(kind, &local_group.id, now)?;
        {
            let connection = self.lock();
            match kind {
                GroupKind::Tag => connection.execute(
                    "INSERT INTO tags (id, name, folded_name, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![id, name, folded, local_group.color, created_at, now],
                )?,
                GroupKind::Collection => connection.execute(
                    "INSERT INTO collections (id, name, folded_name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, name, folded, created_at, now],
                )?,
            };
        }
        self.add_members_unchecked(kind, id, &members, now)?;
        Ok(id.to_string())
    }

    // MARK: - Galleries

    pub fn add_gallery(&self, gallery: &Gallery) -> Result<()> {
        self.lock().execute(
            "INSERT INTO galleries (id, destination_id, page_key, member_ids, title, created_at, updated_at, expires_at, closed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                gallery.id,
                gallery.destination_id,
                gallery.page_key,
                serde_json::to_string(&gallery.member_ids).unwrap_or_else(|_| "[]".into()),
                gallery.title,
                gallery.created_at,
                gallery.updated_at,
                gallery.expires_at,
                gallery.closed.then_some(true)
            ],
        )?;
        Ok(())
    }

    /// Galleries not deleted, newest first.
    pub fn galleries(&self) -> Vec<Gallery> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare(
            "SELECT id, destination_id, page_key, member_ids, title, created_at, updated_at, expires_at, closed
             FROM galleries WHERE deleted_at IS NULL ORDER BY created_at DESC",
        ) else {
            return Vec::new();
        };
        statement
            .query_map([], |row| {
                Ok(Gallery {
                    id: row.get(0)?,
                    destination_id: row.get(1)?,
                    page_key: row.get(2)?,
                    member_ids: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default(),
                    title: row.get(4)?,
                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                    expires_at: row.get(7)?,
                    closed: row.get::<_, Option<bool>>(8)?.unwrap_or(false),
                })
            })
            .map(|rows| rows.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn gallery(&self, id: &str) -> Option<Gallery> {
        self.galleries().into_iter().find(|gallery| gallery.id.eq_ignore_ascii_case(id))
    }

    pub fn set_gallery_closed(&self, id: &str, closed: bool, now: i64) -> Result<()> {
        self.lock().execute("UPDATE galleries SET closed = ?2, updated_at = ?3 WHERE id = ?1", params![id, closed.then_some(true), now])?;
        Ok(())
    }

    /// Edit Gallery...: its files, in page order, and its title.
    pub fn set_gallery_members(&self, id: &str, member_ids: &[String], title: &str, now: i64) -> Result<()> {
        self.lock().execute(
            "UPDATE galleries SET member_ids = ?2, title = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, serde_json::to_string(member_ids).unwrap_or_else(|_| "[]".into()), title, now],
        )?;
        Ok(())
    }

    /// Delete Page, and a gallery past its expiry: tombstoned.
    pub fn delete_gallery(&self, id: &str, now: i64) -> Result<()> {
        self.lock().execute("UPDATE galleries SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", params![id, now])?;
        Ok(())
    }

    /// Aktar Edge's Move and Keep Links: the pages went to the other
    /// destination with the files.
    pub fn repoint_galleries(&self, from_id: &str, to_id: &str, now: i64) {
        if let Err(error) = self.lock().execute(
            "UPDATE galleries SET destination_id = ?2, updated_at = ?3 WHERE destination_id = ?1 AND deleted_at IS NULL",
            params![from_id, to_id, now],
        ) {
            log::error!("Could not update the library: {error}");
        }
    }

    /// The gallery's destination was removed: its galleries are forgotten.
    pub fn forget_galleries_of(&self, destination_id: &str, now: i64) {
        if let Err(error) = self.lock().execute(
            "UPDATE galleries SET deleted_at = ?2, updated_at = ?2 WHERE destination_id = ?1 AND deleted_at IS NULL",
            params![destination_id, now],
        ) {
            log::error!("Could not update the library: {error}");
        }
    }

    // MARK: - Tombstones

    /// Purges tombstones older than 180 days, unless `keep` (history sync
    /// is on and keeps them for good). Memberships of uploads that are no
    /// longer in the history go with them.
    pub fn purge_tombstones(&self, now: i64, keep: bool) {
        if keep {
            return;
        }
        let before = now - TOMBSTONE_MILLIS;
        let result = self.lock().execute_batch(&format!(
            "DELETE FROM tags WHERE deleted_at IS NOT NULL AND deleted_at < {before};
             DELETE FROM collections WHERE deleted_at IS NOT NULL AND deleted_at < {before};
             DELETE FROM galleries WHERE deleted_at IS NOT NULL AND deleted_at < {before};
             DELETE FROM memberships WHERE removed_at IS NOT NULL AND removed_at < {before};"
        ));
        if let Err(error) = result {
            log::error!("Could not purge the library's tombstones: {error}");
        }
    }
}

fn checked_color(kind: GroupKind, color: Option<&str>) -> Result<Option<String>> {
    match color.filter(|color| !color.is_empty()) {
        None => Ok(None),
        Some(_) if kind == GroupKind::Collection => Ok(None),
        Some(color) if COLORS.contains(&color) => Ok(Some(color.to_string())),
        Some(_) => Err(LibraryError::InvalidColor),
    }
}

/// Adds the tags and collections of one upload, or of all of them, to
/// `result`.
fn read_memberships(connection: &Connection, upload_id: Option<&str>, result: &mut HashMap<String, (Vec<String>, Vec<String>)>) {
    let only = if upload_id.is_some() { "m.upload_id = ?1 AND" } else { "" };
    let Ok(mut statement) = connection.prepare_cached(&format!(
        "SELECT m.upload_id, m.kind, m.group_id FROM memberships m
         LEFT JOIN tags t ON m.kind = 'tag' AND t.id = m.group_id
         LEFT JOIN collections c ON m.kind = 'collection' AND c.id = m.group_id
         WHERE {only} m.removed_at IS NULL AND ((m.kind = 'tag' AND t.deleted_at IS NULL AND t.id IS NOT NULL)
            OR (m.kind = 'collection' AND c.deleted_at IS NULL AND c.id IS NOT NULL))
         ORDER BY m.added_at"
    )) else {
        return;
    };
    let rows = statement.query_map(rusqlite::params_from_iter(upload_id), |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
    });
    for (upload_id, kind, group_id) in rows.into_iter().flatten().flatten() {
        let entry = result.entry(upload_id).or_default();
        if kind == "tag" {
            entry.0.push(group_id);
        } else {
            entry.1.push(group_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn database() -> (Arc<Mutex<Connection>>, LibraryStore) {
        let connection = Connection::open_in_memory().unwrap();
        crate::history::prepare_for_tests(&connection);
        let connection = Arc::new(Mutex::new(connection));
        (connection.clone(), LibraryStore::new(connection))
    }

    pub(crate) fn upload(connection: &Arc<Mutex<Connection>>, id: &str) {
        connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO uploads (id, local_filename, object_key, public_url, destination_id, destination_name, mime_type, byte_size, created_at)
                 VALUES (?1, ?1, ?1, 'https://x/' || ?1, 'D1', 'Test', 'image/png', 5, 1000)",
                [id],
            )
            .unwrap();
    }

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn checks_names() {
        assert_eq!(checked_name(GroupKind::Tag, "  Bug Report "), Ok("Bug Report".into()));
        assert_eq!(checked_name(GroupKind::Tag, "   "), Err(LibraryError::EmptyName));
        assert_eq!(checked_name(GroupKind::Tag, &"x".repeat(41)), Err(LibraryError::NameTooLong(40)));
        assert!(checked_name(GroupKind::Collection, &"ç".repeat(60)).is_ok());
        assert_eq!(checked_name(GroupKind::Collection, &"x".repeat(61)), Err(LibraryError::NameTooLong(60)));
        assert_eq!(checked_name(GroupKind::Tag, "say \"hi\""), Err(LibraryError::InvalidName));
        assert_eq!(checked_name(GroupKind::Tag, "a\u{7}b"), Err(LibraryError::InvalidName));
    }

    #[test]
    fn tags_are_unique_by_folded_name() {
        let (_, store) = database();
        let bug = store.create(GroupKind::Tag, "Bug Report", Some("red"), 1).unwrap();
        assert_eq!((bug.name.as_str(), bug.folded_name.as_str(), bug.color.as_deref()), ("Bug Report", "bug report", Some("red")));
        assert!(matches!(store.create(GroupKind::Tag, "BUG  report", None, 2), Err(LibraryError::Exists { .. })));
        // A collection of the same name is fine.
        store.create(GroupKind::Collection, "Bug Report", None, 2).unwrap();
        assert_eq!(store.create(GroupKind::Tag, "x", Some("pink"), 2), Err(LibraryError::InvalidColor));
        assert_eq!(store.find_by_name(GroupKind::Tag, "bug report").unwrap().id, bug.id);
        // Deleted, the name is free again; the old row stays (tombstone).
        store.delete(GroupKind::Tag, &bug.id, 3).unwrap();
        assert!(store.find_by_name(GroupKind::Tag, "Bug Report").is_none());
        let again = store.create(GroupKind::Tag, "Bug report", None, 4).unwrap();
        assert_ne!(again.id, bug.id);
        assert_eq!(store.groups(GroupKind::Tag).len(), 1);
    }

    #[test]
    fn limits_tags_per_upload() {
        let (connection, store) = database();
        upload(&connection, "U1");
        upload(&connection, "U2");
        for index in 0..MAX_TAGS_PER_UPLOAD {
            let tag = store.create(GroupKind::Tag, &format!("t{index}"), None, 1).unwrap();
            store.add_members(GroupKind::Tag, &tag.id, &ids(&["U1"]), 1).unwrap();
        }
        let extra = store.create(GroupKind::Tag, "extra", None, 1).unwrap();
        let report = store.add_members(GroupKind::Tag, &extra.id, &ids(&["U1", "U2"]), 2).unwrap();
        assert_eq!(report, AddReport { added: ids(&["U2"]), skipped: ids(&["U1"]) });
        // Adding again changes nothing.
        let report = store.add_members(GroupKind::Tag, &extra.id, &ids(&["U2"]), 3).unwrap();
        assert!(report.added.is_empty() && report.skipped.is_empty());
        assert_eq!(store.memberships()["U1"].0.len(), MAX_TAGS_PER_UPLOAD);
        assert_eq!(store.add_members(GroupKind::Tag, "nope", &ids(&["U2"]), 3), Err(LibraryError::NotFound));
    }

    #[test]
    fn memberships_are_unique_and_tombstoned() {
        let (connection, store) = database();
        upload(&connection, "U1");
        let tag = store.create(GroupKind::Tag, "Bug", None, 1).unwrap();
        store.add_members(GroupKind::Tag, &tag.id, &ids(&["U1"]), 1).unwrap();
        store.add_members(GroupKind::Tag, &tag.id, &ids(&["U1"]), 2).unwrap();
        let rows = |connection: &Arc<Mutex<Connection>>| -> (i64, i64) {
            connection
                .lock()
                .unwrap()
                .query_row("SELECT COUNT(*), COUNT(removed_at) FROM memberships", [], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
        };
        assert_eq!(rows(&connection), (1, 0));
        assert_eq!(store.remove_members(GroupKind::Tag, &tag.id, &ids(&["U1"]), 3).unwrap(), ids(&["U1"]));
        // Removed, the row stays with removed_at.
        assert_eq!(rows(&connection), (1, 1));
        assert!(!store.memberships().contains_key("U1"));
        // Added back: the same row.
        store.add_members(GroupKind::Tag, &tag.id, &ids(&["U1"]), 4).unwrap();
        assert_eq!(rows(&connection), (1, 0));
        assert_eq!(store.group(GroupKind::Tag, &tag.id).unwrap().count, 1);
        // Deleting the tag tombstones its memberships.
        store.delete(GroupKind::Tag, &tag.id, 5).unwrap();
        assert_eq!(rows(&connection), (1, 1));
        // Purged after 180 days, unless sync keeps tombstones.
        store.purge_tombstones(5 + TOMBSTONE_MILLIS + 1, true);
        assert_eq!(rows(&connection), (1, 1));
        store.purge_tombstones(5 + TOMBSTONE_MILLIS - 1, false);
        assert_eq!(rows(&connection), (1, 1));
        store.purge_tombstones(5 + TOMBSTONE_MILLIS + 1, false);
        assert_eq!(rows(&connection), (0, 0));
        let tags: i64 = connection.lock().unwrap().query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0)).unwrap();
        assert_eq!(tags, 0);
    }

    #[test]
    fn renaming_onto_another_name_merges() {
        let (connection, store) = database();
        upload(&connection, "U1");
        upload(&connection, "U2");
        let bug = store.create(GroupKind::Tag, "Bug", None, 1).unwrap();
        let defect = store.create(GroupKind::Tag, "Defect", None, 1).unwrap();
        store.add_members(GroupKind::Tag, &bug.id, &ids(&["U1"]), 1).unwrap();
        store.add_members(GroupKind::Tag, &defect.id, &ids(&["U1", "U2"]), 1).unwrap();
        assert_eq!(store.rename(GroupKind::Tag, &defect.id, "Issue", false, 2).unwrap().name, "Issue");
        let conflict = store.rename(GroupKind::Tag, &defect.id, "BUG", false, 2);
        assert!(matches!(conflict, Err(LibraryError::Exists { ref id, .. }) if *id == bug.id));
        // Case only: the same tag.
        assert_eq!(store.rename(GroupKind::Tag, &bug.id, "BUG", false, 2).unwrap().name, "BUG");
        let merged = store.rename(GroupKind::Tag, &defect.id, "bug", true, 3).unwrap();
        assert_eq!(merged.id, bug.id);
        assert_eq!(merged.count, 2);
        assert!(store.group(GroupKind::Tag, &defect.id).is_none());
    }

    #[test]
    fn trash_keeps_memberships_and_counts_leave_it_out() {
        let (connection, store) = database();
        upload(&connection, "U1");
        let collection = store.create(GroupKind::Collection, "Design", None, 1).unwrap();
        store.add_members(GroupKind::Collection, &collection.id, &ids(&["U1"]), 1).unwrap();
        connection.lock().unwrap().execute("UPDATE uploads SET trashed_at = 5 WHERE id = 'U1'", []).unwrap();
        assert_eq!(store.group(GroupKind::Collection, &collection.id).unwrap().count, 0);
        assert_eq!(store.memberships()["U1"].1, vec![collection.id.clone()]);
        // Restored, it's back with its collection.
        connection.lock().unwrap().execute("UPDATE uploads SET trashed_at = NULL WHERE id = 'U1'", []).unwrap();
        assert_eq!(store.group(GroupKind::Collection, &collection.id).unwrap().count, 1);
        // Removed from history: the membership is tombstoned.
        store.record_removed("U1", 9);
        assert!(store.memberships().is_empty());
    }

    #[test]
    fn stars_and_notes_carry_their_own_stamps() {
        let (connection, store) = database();
        upload(&connection, "U1");
        upload(&connection, "U2");
        let before = store.set_starred(&ids(&["U1", "U2"]), true, 10).unwrap();
        assert_eq!(before, vec![("U1".to_string(), None), ("U2".to_string(), None)]);
        assert_eq!(store.star("U1"), Some(Stamped { value: Some(10), updated_at: Some(10) }));
        // Starring again changes nothing (no stamp either).
        assert!(store.set_starred(&ids(&["U1"]), true, 11).unwrap().is_empty());
        store.restore_stars(&before, 12).unwrap();
        assert_eq!(store.star("U1"), Some(Stamped { value: None, updated_at: Some(12) }));
        store.set_note("U1", "Build failed on CI", 20).unwrap();
        assert_eq!(store.note("U1"), Some(Stamped { value: Some("Build failed on CI".into()), updated_at: Some(20) }));
        store.set_note("U1", "  ", 21).unwrap();
        assert_eq!(store.note("U1").unwrap().value, None);
        assert_eq!(store.set_note("U1", &"x".repeat(2_001), 22), Err(LibraryError::NoteTooLong));
        assert_eq!(store.set_note("nope", "x", 22), Err(LibraryError::NotFound));
    }

    #[test]
    fn merges_last_writer_wins_per_field() {
        let older = Stamped { value: Some(1), updated_at: Some(100) };
        let newer = Stamped { value: None, updated_at: Some(200) };
        let never = Stamped { value: None::<i64>, updated_at: None };
        assert_eq!(last_writer_wins(&older, &newer), newer);
        assert_eq!(last_writer_wins(&newer, &older), newer);
        assert_eq!(last_writer_wins(&never, &older), older);
        assert_eq!(last_writer_wins(&older, &never), older);
        // A tie keeps what's here.
        assert_eq!(last_writer_wins(&older, &Stamped { value: Some(2), updated_at: Some(100) }), older);

        let (connection, store) = database();
        upload(&connection, "U1");
        store.set_starred(&ids(&["U1"]), true, 100).unwrap();
        store.set_note("U1", "mine", 300).unwrap();
        // Star unstarred later elsewhere, note changed earlier elsewhere:
        // the star follows, the note stays.
        store.merge_star("U1", &Stamped { value: None, updated_at: Some(200) }).unwrap();
        store.merge_note("U1", &Stamped { value: Some("theirs".into()), updated_at: Some(250) }).unwrap();
        assert_eq!(store.star("U1").unwrap().value, None);
        assert_eq!(store.note("U1").unwrap().value.as_deref(), Some("mine"));
    }

    #[test]
    fn same_name_groups_merge_keeping_the_older_id() {
        let (connection, store) = database();
        upload(&connection, "U1");
        upload(&connection, "U2");
        let local = store.create(GroupKind::Tag, "Bug", Some("red"), 500).unwrap();
        store.add_members(GroupKind::Tag, &local.id, &ids(&["U1"]), 500).unwrap();
        // A newer remote "bug": the local id survives.
        assert_eq!(store.adopt_remote_group(GroupKind::Tag, "REMOTE-NEW", "bug", 900, 1_000).unwrap(), local.id);
        // An older remote "BUG": it survives, the local memberships move.
        let survivor = store.adopt_remote_group(GroupKind::Tag, "REMOTE-OLD", "BUG", 100, 1_000).unwrap();
        assert_eq!(survivor, "REMOTE-OLD");
        let tag = store.group(GroupKind::Tag, "REMOTE-OLD").unwrap();
        assert_eq!((tag.count, tag.color.as_deref()), (1, Some("red")));
        assert!(store.group(GroupKind::Tag, &local.id).is_none());
        // A new name is just added.
        assert_eq!(store.adopt_remote_group(GroupKind::Collection, "C1", "Q4", 1, 1).unwrap(), "C1");
    }

    #[test]
    fn keeps_galleries() {
        let (_, store) = database();
        let gallery = Gallery {
            id: "G1".into(),
            destination_id: "D1".into(),
            page_key: "galleries/abc.gallery.html".into(),
            member_ids: ids(&["U1", "U2"]),
            title: "a.png +1".into(),
            created_at: 1,
            updated_at: 1,
            expires_at: None,
            closed: false,
        };
        store.add_gallery(&gallery).unwrap();
        assert_eq!(store.galleries(), vec![gallery.clone()]);
        store.set_gallery_closed("G1", true, 2).unwrap();
        assert!(store.gallery("g1").unwrap().closed);
        store.forget_galleries_of("D1", 3);
        assert!(store.galleries().is_empty());
    }
}
