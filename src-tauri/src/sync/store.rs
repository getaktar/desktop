//! History sync's tables in history.sqlite (docs/history-sync.md, "Local
//! storage per platform") and the bridge between them and the history:
//!
//! - `sync_state`: one row, `SyncState` as JSON (the key is in the
//!   credential store, never here);
//! - `sync_seen`: per device and epoch, the highest seq merged here;
//! - `sync_parts`: every part's stamp and raw value (tombstones, unknown
//!   parts and types included), and whether it still has to be written;
//! - `sync_devices`: the group's devices, from `device.aks` and listings.
//!
//! Local changes are found by comparing the history and Library tables
//! with the parts (`collect`), not stamped where each write happens: a
//! part whose local value differs from what its raw value means here is
//! stamped with the hybrid clock (from the row's own `*_updated_at` where
//! it has one) and marked dirty. Merged parts are written back to the
//! tables (`materialize`), so the two agree again.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::merge::{normalized_id, Entity, Part, State, DELETED};

/// Remote stamps further ahead than this don't move the hybrid clock.
pub const CLOCK_AHEAD_LIMIT: i64 = 3_600_000;

/// Why sync waits for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Pause {
    /// `sync.json`'s epoch or check changed: the new passphrase is needed.
    PassphraseChanged { by: Option<String> },
    /// `sync.json` is gone or has another id.
    Reset,
    /// Another device removed this one.
    Removed { by: Option<String> },
    /// `sync.json` was written by a newer version.
    Newer,
    /// `sync.json` can't be read.
    Damaged,
    /// The sync destination was deleted here.
    DestinationGone,
    /// The key isn't in the credential store any more.
    KeyMissing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncState {
    pub enabled: bool,
    pub destination_id: Option<String>,
    pub sync_id: Option<String>,
    pub epoch: u32,
    pub device_id: Option<String>,
    /// The seq the next segment gets (advanced only after a write).
    pub next_seq: u64,
    pub snapshot_seq: Option<u64>,
    pub snapshot_at: Option<i64>,
    pub segments_since_snapshot: u64,
    pub wrote_since_snapshot: bool,
    /// A full snapshot is due (first sync, epoch change, clone, gone).
    pub needs_snapshot: bool,
    /// The hybrid clock: the highest `u` written or merged.
    pub last_u: i64,
    pub last_sync_at: Option<i64>,
    pub last_error: Option<String>,
    /// What `sync.json` looked like last time (its ETag or a digest).
    pub header_tag: Option<String>,
    pub pause: Option<Pause>,
    pub device_written_at: Option<i64>,
    /// `name|app|left` as last written to `device.aks`.
    pub device_written: Option<String>,
    pub first_sync_done: bool,
    /// Devices whose files couldn't be read, with the seq, until they
    /// write a snapshot that covers it.
    pub damaged: BTreeMap<String, u64>,
    /// The segment being written (until it's there), so a retry after
    /// being cut off isn't taken for another installation's file.
    pub pending: Option<String>,
    /// When each device's `device.aks` was last read (its Last-Modified).
    pub device_files_read: BTreeMap<String, i64>,
}

impl SyncState {
    pub fn pending_name(&self) -> Option<String> {
        self.pending.clone()
    }
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            enabled: false,
            destination_id: None,
            sync_id: None,
            epoch: 1,
            device_id: None,
            next_seq: 1,
            snapshot_seq: None,
            snapshot_at: None,
            segments_since_snapshot: 0,
            wrote_since_snapshot: false,
            needs_snapshot: false,
            last_u: 0,
            last_sync_at: None,
            last_error: None,
            header_tag: None,
            pause: None,
            device_written_at: None,
            device_written: None,
            first_sync_done: false,
            damaged: BTreeMap::new(),
            pending: None,
            device_files_read: BTreeMap::new(),
        }
    }
}

/// A device of the group, as this one knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app: String,
    /// The newest Last-Modified in its folder.
    pub last_seen: Option<i64>,
    pub left: bool,
    pub removed: bool,
}

/// Where a destination id points on this device (docs/history-sync.md,
/// "Destination references"): a local destination with that id; else one
/// whose fingerprint is the directory's for that id (the one with the
/// same name, else the default, else the first by id); else the id as it
/// is, which isn't on this device.
#[derive(Debug, Clone, Default)]
pub struct Resolver {
    pub locals: Vec<LocalDestination>,
    /// From the `destination` entities: id -> (fingerprint, name).
    pub directory: HashMap<String, (String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalDestination {
    pub id: String,
    pub fingerprint: String,
    pub name: String,
    pub kind: String,
    pub is_default: bool,
}

impl LocalDestination {
    pub fn of(destination: &crate::destinations::DestinationConfig) -> Self {
        let fingerprint = super::fingerprint::fingerprint(destination);
        let kind = fingerprint.split('|').next().unwrap_or_default().to_string();
        Self { id: destination.id.clone(), fingerprint, name: destination.name.clone(), kind, is_default: destination.is_default }
    }
}

impl Resolver {
    pub fn resolve(&self, id: &str) -> String {
        if let Some(local) = self.locals.iter().find(|local| local.id.eq_ignore_ascii_case(id)) {
            return local.id.clone();
        }
        let Some((fingerprint, name)) = self.directory.get(&normalized_id("destination", id)) else {
            return id.to_string();
        };
        let mut candidates: Vec<&LocalDestination> = self.locals.iter().filter(|local| &local.fingerprint == fingerprint).collect();
        candidates.sort_by(|a, b| a.id.cmp(&b.id));
        candidates
            .iter()
            .find(|local| &local.name == name)
            .or_else(|| candidates.iter().find(|local| local.is_default))
            .or_else(|| candidates.first())
            .map_or_else(|| id.to_string(), |local| local.id.clone())
    }
}

pub fn prepare(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS sync_state (one INTEGER PRIMARY KEY NOT NULL CHECK (one = 1), state TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS sync_seen (device_id TEXT NOT NULL, epoch INTEGER NOT NULL, seq INTEGER NOT NULL,
             snapshot_seq INTEGER, PRIMARY KEY (device_id, epoch));
         CREATE TABLE IF NOT EXISTS sync_parts (type TEXT NOT NULL, id TEXT NOT NULL, part TEXT NOT NULL,
             u INTEGER NOT NULL, d TEXT NOT NULL, v TEXT, dirty INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (type, id, part));
         CREATE INDEX IF NOT EXISTS sync_parts_dirty ON sync_parts (dirty) WHERE dirty = 1;
         CREATE TABLE IF NOT EXISTS sync_devices (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL DEFAULT '',
             platform TEXT NOT NULL DEFAULT '', app TEXT NOT NULL DEFAULT '', last_seen INTEGER,
             left_group INTEGER NOT NULL DEFAULT 0, removed INTEGER NOT NULL DEFAULT 0);",
    )
}

/// What merging one file did here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MergeOutcome {
    /// Records removed from the history (their thumbnails go too).
    pub removed: Vec<String>,
    /// Records merged into another one: (old id, survivor).
    pub redirected: Vec<(String, String)>,
    /// A device whose stamps are over an hour ahead: its id and how far.
    pub clock_ahead: Option<(String, i64)>,
    /// Devices this file removed from the group.
    pub removed_devices: Vec<String>,
    pub changed: bool,
}

#[derive(Clone)]
pub struct SyncStore {
    connection: Arc<Mutex<Connection>>,
    /// When the local changes were last in the parts (`collect`, `merge`).
    /// Always locked after `connection`.
    collected: Arc<Mutex<Option<Collected>>>,
}

/// The database and the destinations as they were when the local changes
/// were last collected.
#[derive(Debug, Clone)]
struct Collected {
    /// The last comparison found nothing at all to change, and nothing was
    /// merged since: another one would find nothing either. (A merged
    /// upload can be the first one of a destination here, which then has to
    /// be written.)
    settled: bool,
    /// Rows changed through this connection, the only one the app has:
    /// history, Library, short links, text index and ledger share it.
    changes: u64,
    /// SQLite's count of commits by other connections, should there be one.
    version: i64,
    locals: Vec<LocalDestination>,
}

impl Collected {
    fn now(connection: &Connection, resolver: &Resolver, settled: bool) -> rusqlite::Result<Self> {
        Ok(Self {
            settled,
            changes: connection.total_changes(),
            version: connection.query_row("PRAGMA data_version", [], |row| row.get(0))?,
            locals: resolver.locals.clone(),
        })
    }

    /// Whether nothing was written since, here or by another connection.
    fn holds(&self, connection: &Connection, resolver: &Resolver) -> bool {
        self.changes == connection.total_changes()
            && self.locals == resolver.locals
            && connection.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0)).is_ok_and(|version| version == self.version)
    }
}

type PartKey = (String, String, String);

/// The parts as stored: (type, id, part) -> (part, dirty).
type Parts = HashMap<PartKey, Part>;

impl SyncStore {
    pub fn new(connection: Arc<Mutex<Connection>>) -> Self {
        Self { connection, collected: Default::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection.lock().unwrap()
    }

    /// Runs `work`, whose writes `collect` never looks at (which files were
    /// read and written, the devices' names), without making the next one
    /// compare the whole history again. Every other write does.
    fn bookkeeping<T>(&self, work: impl FnOnce(&mut Connection) -> T) -> T {
        let mut connection = self.lock();
        let before = connection.total_changes();
        let result = work(&mut connection);
        if let Some(collected) = self.collected.lock().unwrap().as_mut().filter(|collected| collected.changes == before) {
            collected.changes = connection.total_changes();
        }
        result
    }

    // MARK: - State

    pub fn state(&self) -> SyncState {
        read_state(&self.lock())
    }

    pub fn update_state(&self, change: impl FnOnce(&mut SyncState)) -> SyncState {
        self.bookkeeping(|connection| {
            let mut state = read_state(connection);
            change(&mut state);
            if let Err(error) = write_state(connection, &state) {
                log::error!("Could not save the sync state: {error}");
            }
            state
        })
    }

    /// Turning sync off: the group, device id, seen table and stamps are
    /// forgotten here; the history stays.
    pub fn forget(&self) {
        if let Err(error) = self.lock().execute_batch("DELETE FROM sync_state; DELETE FROM sync_seen; DELETE FROM sync_parts; DELETE FROM sync_devices;") {
            log::error!("Could not clear the sync data: {error}");
        }
        *self.collected.lock().unwrap() = None;
    }

    /// A new device id with nothing seen: the parts keep their stamps, and
    /// everything is written again as a full snapshot under the new id.
    pub fn become_new_device(&self, device_id: &str) {
        let connection = self.lock();
        let mut state = read_state(&connection);
        state.device_id = Some(device_id.to_string());
        state.next_seq = 1;
        state.snapshot_seq = None;
        state.snapshot_at = None;
        state.segments_since_snapshot = 0;
        state.needs_snapshot = true;
        state.device_written = None;
        state.device_written_at = None;
        let _ = write_state(&connection, &state);
        let _ = connection.execute_batch("DELETE FROM sync_seen;");
    }

    // MARK: - Seen

    /// Per device: the highest seq merged and the snapshot seq read, in
    /// `epoch`.
    pub fn seen(&self, epoch: u32) -> HashMap<String, (u64, Option<u64>)> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare("SELECT device_id, seq, snapshot_seq FROM sync_seen WHERE epoch = ?1") else {
            return HashMap::new();
        };
        statement
            .query_map([epoch], |row| Ok((row.get::<_, String>(0)?, (row.get::<_, i64>(1)? as u64, row.get::<_, Option<i64>>(2)?.map(|seq| seq as u64)))))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Sets how far a device was read without merging anything (a gap
    /// skipped, a first sync's `covers`).
    pub fn set_seen(&self, device: &str, epoch: u32, seq: u64, snapshot_seq: Option<u64>) {
        let _ = self.bookkeeping(|connection| set_seen(connection, device, epoch, seq, snapshot_seq));
    }

    // MARK: - Devices

    pub fn devices(&self) -> Vec<Device> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare("SELECT id, name, platform, app, last_seen, left_group, removed FROM sync_devices ORDER BY name, id") else {
            return Vec::new();
        };
        statement
            .query_map([], |row| {
                Ok(Device {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    platform: row.get(2)?,
                    app: row.get(3)?,
                    last_seen: row.get(4)?,
                    left: row.get::<_, i64>(5)? != 0,
                    removed: row.get::<_, i64>(6)? != 0,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn save_device(&self, device: &Device) {
        let saved = self.bookkeeping(|connection| {
            connection.execute(
                "INSERT INTO sync_devices (id, name, platform, app, last_seen, left_group, removed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (id) DO UPDATE SET name = ?2, platform = ?3, app = ?4, last_seen = ?5, left_group = ?6, removed = MAX(removed, ?7)",
                params![device.id, device.name, device.platform, device.app, device.last_seen, device.left, device.removed],
            )
        });
        if let Err(error) = saved {
            log::error!("Could not save a sync device: {error}");
        }
    }

    /// Devices removed from the group (a `device` entity with `deleted`).
    pub fn removed_devices(&self) -> HashMap<String, String> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare("SELECT id, d FROM sync_parts WHERE type = 'device' AND part = 'deleted'") else {
            return HashMap::new();
        };
        statement
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    // MARK: - Parts

    /// Every entity this device knows, every part with its stamp (a
    /// snapshot).
    pub fn all_entities(&self) -> Vec<Entity> {
        let connection = self.lock();
        let parts = read_parts(&connection, false);
        to_entities(parts.into_iter())
    }

    /// The parts that still have to be written, as entities.
    pub fn dirty(&self) -> Vec<Entity> {
        let connection = self.lock();
        let parts = read_parts(&connection, true);
        to_entities(parts.into_iter())
    }

    /// Clears the dirty flag of parts that were written, unless they
    /// changed again in the meantime.
    pub fn written(&self, entities: &[Entity]) {
        self.bookkeeping(|connection| {
            let Ok(transaction) = connection.transaction() else { return };
            for entity in entities {
                for (name, part) in &entity.parts {
                    let _ = transaction.execute(
                        "UPDATE sync_parts SET dirty = 0 WHERE type = ?1 AND id = ?2 AND part = ?3 AND u = ?4 AND d = ?5",
                        params![entity.entity_type, entity.id, name, part.u, part.d],
                    );
                }
            }
            let _ = transaction.commit();
        })
    }

    /// The directory of destinations (id -> fingerprint, name).
    pub fn directory(&self) -> HashMap<String, (String, String)> {
        directory(&self.lock())
    }

    /// Which device made each record that another device made: record id
    /// -> device id. Records with no `origin` (or this device's) aren't
    /// listed.
    #[cfg(test)]
    pub fn origins(&self) -> HashMap<String, String> {
        let connection = self.lock();
        origins(&connection)
    }

    /// Stamps local changes (see the module's notes). Returns how many
    /// parts changed. It compares the whole history, so it's skipped while
    /// nothing was written since a time it found nothing.
    pub fn collect(&self, resolver: &Resolver, now: i64) -> rusqlite::Result<usize> {
        let mut connection = self.lock();
        let mut collected = self.collected.lock().unwrap();
        if collected.as_ref().is_some_and(|collected| collected.settled && collected.holds(&connection, resolver)) {
            return Ok(0);
        }
        *collected = None;
        let transaction = connection.transaction()?;
        let mut state = read_state(&transaction);
        let before = transaction.total_changes();
        let count = collect(&transaction, &mut state, resolver, now)?;
        let settled = transaction.total_changes() == before;
        write_state(&transaction, &state)?;
        transaction.commit()?;
        *collected = Collected::now(&connection, resolver, settled).ok();
        Ok(count)
    }

    /// Merges a file's entities into the parts and the history, in one
    /// transaction with the local changes collected right before (so an
    /// edit made a moment ago isn't overwritten by an older one) and the
    /// seen table advanced (`seen`: device, epoch, seq, snapshot seq).
    pub fn merge(
        &self,
        entities: &[Entity],
        resolver: &Resolver,
        now: i64,
        seen: Option<(&str, u32, u64, Option<u64>)>,
    ) -> rusqlite::Result<MergeOutcome> {
        let mut connection = self.lock();
        let mut collected = self.collected.lock().unwrap();
        let is_collected = collected.as_ref().is_some_and(|collected| collected.holds(&connection, resolver));
        *collected = None;
        let transaction = connection.transaction()?;
        let mut state = read_state(&transaction);
        // Collecting compares the whole history. A device that was away
        // merges file after file, and nothing is written in between unless
        // something was changed here (every writer uses this connection).
        if !is_collected {
            collect(&transaction, &mut state, resolver, now)?;
        }
        let outcome = merge_into(&transaction, &mut state, entities, resolver, now)?;
        if let Some((device, epoch, seq, snapshot_seq)) = seen {
            set_seen(&transaction, device, epoch, seq, snapshot_seq)?;
        }
        write_state(&transaction, &state)?;
        transaction.commit()?;
        *collected = Collected::now(&connection, resolver, false).ok();
        Ok(outcome)
    }

    /// The first sync's dedupe (`State::dedupe`) over the merged records,
    /// written back with this device's stamp. Returns the merged pairs.
    pub fn dedupe(&self, resolver: &Resolver, now: i64) -> rusqlite::Result<MergeOutcome> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut state = read_state(&transaction);
        let me = state.device_id.clone().unwrap_or_default();
        collect(&transaction, &mut state, resolver, now)?;
        let parts = read_parts(&transaction, false);
        let mut memory = State::default();
        let before: Parts = parts.into_iter().filter(|((entity_type, _, _), _)| matches!(entity_type.as_str(), "record" | "destination")).collect();
        memory.apply(&to_entities(before.clone().into_iter()));
        let u = stamp(&mut state, None, now);
        let merged = memory.dedupe(u, &me);
        let mut outcome = MergeOutcome::default();
        if !merged.is_empty() {
            let mut touched = HashSet::new();
            for ((entity_type, id), parts) in &memory.entities {
                for (name, part) in parts {
                    let key = (entity_type.clone(), id.clone(), name.clone());
                    if before.get(&key) != Some(part) {
                        put_part(&transaction, &key, part, true)?;
                        touched.insert((entity_type.clone(), id.clone()));
                    }
                }
                if parts.contains_key(DELETED) {
                    drop_other_parts(&transaction, entity_type, id)?;
                }
            }
            for (old, survivor) in &merged {
                remake_memberships(&transaction, &mut state, old, survivor, now)?;
            }
            for (entity_type, id) in touched {
                materialize(&transaction, &entity_type, &id, &fresh(&transaction, resolver), &mut outcome)?;
            }
            outcome.redirected = merged;
            outcome.changed = true;
        }
        write_state(&transaction, &state)?;
        transaction.commit()?;
        Ok(outcome)
    }

    /// Writes a part as this device's change (removing a device).
    pub fn local_part(&self, entity_type: &str, id: &str, name: &str, v: Option<Value>, now: i64) -> rusqlite::Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut state = read_state(&transaction);
        let me = state.device_id.clone().unwrap_or_default();
        let u = stamp(&mut state, None, now);
        put_part(&transaction, &(entity_type.to_string(), id.to_string(), name.to_string()), &Part::new(u, &me, v), true)?;
        write_state(&transaction, &state)?;
        transaction.commit()
    }

    /// The local destination ids of records whose file part is shown, and
    /// whether they resolve somewhere else now (destinations were added or
    /// removed): fixed in the history.
    pub fn reresolve(&self, resolver: &Resolver) -> rusqlite::Result<usize> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let count = reresolve(&transaction, &fresh(&transaction, resolver))?;
        transaction.commit()?;
        Ok(count)
    }

    /// How many records the parts hold (for "Merging N uploads").
    pub fn record_count(&self) -> usize {
        self.lock()
            .query_row("SELECT COUNT(*) FROM sync_parts WHERE type = 'record' AND part = 'file'", [], |row| row.get::<_, i64>(0))
            .map(|count| count as usize)
            .unwrap_or(0)
    }
}

// MARK: - Rows

fn read_state(connection: &Connection) -> SyncState {
    connection
        .query_row("SELECT state FROM sync_state WHERE one = 1", [], |row| row.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_state(connection: &Connection, state: &SyncState) -> rusqlite::Result<()> {
    let text = serde_json::to_string(state).unwrap_or_default();
    connection.execute("INSERT INTO sync_state (one, state) VALUES (1, ?1) ON CONFLICT (one) DO UPDATE SET state = ?1", [text])?;
    Ok(())
}

fn set_seen(connection: &Connection, device: &str, epoch: u32, seq: u64, snapshot_seq: Option<u64>) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO sync_seen (device_id, epoch, seq, snapshot_seq) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (device_id, epoch) DO UPDATE SET seq = MAX(seq, ?3), snapshot_seq = COALESCE(?4, snapshot_seq)",
        params![device, epoch, seq as i64, snapshot_seq.map(|seq| seq as i64)],
    )?;
    Ok(())
}

fn read_parts(connection: &Connection, dirty_only: bool) -> Parts {
    let sql = if dirty_only {
        "SELECT type, id, part, u, d, v FROM sync_parts WHERE dirty = 1"
    } else {
        "SELECT type, id, part, u, d, v FROM sync_parts"
    };
    let Ok(mut statement) = connection.prepare(sql) else { return HashMap::new() };
    statement
        .query_map([], |row| {
            let v: Option<String> = row.get(5)?;
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?),
                Part { u: row.get(3)?, d: row.get(4)?, v: v.and_then(|text| serde_json::from_str(&text).ok()) },
            ))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

fn read_entity(connection: &Connection, entity_type: &str, id: &str) -> rusqlite::Result<BTreeMap<String, Part>> {
    let mut statement = connection.prepare_cached("SELECT part, u, d, v FROM sync_parts WHERE type = ?1 AND id = ?2")?;
    let rows = statement.query_map([entity_type, id], |row| {
        let v: Option<String> = row.get(3)?;
        Ok((row.get::<_, String>(0)?, Part { u: row.get(1)?, d: row.get(2)?, v: v.and_then(|text| serde_json::from_str(&text).ok()) }))
    })?;
    rows.collect()
}

fn to_entities(parts: impl Iterator<Item = (PartKey, Part)>) -> Vec<Entity> {
    let mut entities: BTreeMap<(String, String), BTreeMap<String, Part>> = BTreeMap::new();
    for ((entity_type, id, name), part) in parts {
        entities.entry((entity_type, id)).or_default().insert(name, part);
    }
    entities.into_iter().map(|((entity_type, id), parts)| Entity { entity_type, id, parts }).collect()
}

fn put_part(connection: &Connection, key: &PartKey, part: &Part, dirty: bool) -> rusqlite::Result<()> {
    let v = part.v.as_ref().map(|v| serde_json::to_string(v).unwrap_or_default());
    connection.execute(
        "INSERT INTO sync_parts (type, id, part, u, d, v, dirty) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (type, id, part) DO UPDATE SET u = ?4, d = ?5, v = ?6, dirty = ?7",
        params![key.0, key.1, key.2, part.u, part.d, v, dirty],
    )?;
    Ok(())
}

fn drop_other_parts(connection: &Connection, entity_type: &str, id: &str) -> rusqlite::Result<()> {
    connection.execute("DELETE FROM sync_parts WHERE type = ?1 AND id = ?2 AND part != 'deleted'", [entity_type, id])?;
    Ok(())
}

/// A local change's stamp: `max(when it happened, lastU + 1)`.
fn stamp(state: &mut SyncState, hint: Option<i64>, now: i64) -> i64 {
    let u = hint.unwrap_or(now).max(state.last_u + 1);
    state.last_u = u;
    u
}

fn directory(connection: &Connection) -> HashMap<String, (String, String)> {
    let Ok(mut statement) = connection.prepare("SELECT id, v FROM sync_parts WHERE type = 'destination' AND part = 'info'") else {
        return HashMap::new();
    };
    statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))
        .map(|rows| {
            rows.filter_map(Result::ok)
                .filter_map(|(id, v)| {
                    let v: Value = serde_json::from_str(&v?).ok()?;
                    let fp = v.get("fp")?.as_str()?.to_string();
                    let name = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                    Some((id, (fp, name)))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn origins(connection: &Connection) -> HashMap<String, String> {
    let me = read_state(connection).device_id.unwrap_or_default();
    let Ok(mut statement) = connection.prepare("SELECT id, json_extract(v, '$.origin') FROM sync_parts WHERE type = 'record' AND part = 'file'") else {
        return HashMap::new();
    };
    statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))
        .map(|rows| rows.filter_map(Result::ok).filter_map(|(id, origin)| Some((id, origin.filter(|origin| !origin.is_empty() && *origin != me)?))).collect())
        .unwrap_or_default()
}

/// Origins and device names, for the history: record id -> (device id,
/// device name), of `only` these records when given. Records this device
/// made aren't listed.
pub fn origin_names(connection: &Connection, only: Option<&[String]>) -> HashMap<String, (String, String)> {
    let origins = match only {
        None => origins(connection),
        Some(ids) => {
            let me = read_state(connection).device_id.unwrap_or_default();
            let mut found = HashMap::new();
            if let Ok(mut statement) = connection.prepare_cached("SELECT json_extract(v, '$.origin') FROM sync_parts WHERE type = 'record' AND id = ?1 AND part = 'file'") {
                for id in ids {
                    if let Ok(Some(origin)) = statement.query_row([id], |row| row.get::<_, Option<String>>(0)) {
                        if !origin.is_empty() && origin != me {
                            found.insert(id.clone(), origin);
                        }
                    }
                }
            }
            found
        }
    };
    if origins.is_empty() {
        return HashMap::new();
    }
    let names: HashMap<String, String> = connection
        .prepare("SELECT id, name FROM sync_devices")
        .and_then(|mut statement| statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?.collect())
        .unwrap_or_default();
    origins
        .into_iter()
        .map(|(record, device)| {
            let name = names.get(&device).cloned().filter(|name| !name.is_empty()).unwrap_or_else(|| crate::t!("Another device"));
            (record, (device, name))
        })
        .collect()
}

// MARK: - Records

/// The fields of `file.v` the history has columns for (destinationID
/// aside, which is resolved), as this device stores them.
#[derive(Debug, Clone, PartialEq, Default)]
struct LocalFile {
    local_filename: String,
    object_key: String,
    public_url: String,
    destination_name: String,
    mime_type: String,
    byte_size: i64,
    created_at: i64,
    expires_at: Option<i64>,
    replaced_at: Option<i64>,
    content_hash: Option<String>,
    share_page_key: Option<String>,
    share_page_closed: bool,
    trashed_at: Option<i64>,
    trash_key: Option<String>,
    encryption_key: Option<String>,
    encryption_salt: Option<String>,
    source: Option<String>,
    source_name: Option<String>,
    request_note: Option<String>,
    deletion_url: Option<String>,
    thumbnail_url: Option<String>,
    /// docs/mirror-destinations.md: optional and informational. The JSON
    /// array as the history column keeps it.
    mirror_copies: Option<String>,
    fallback_from: Option<String>,
    /// docs/capture-editor.md: the capture's folder on the device that
    /// made it; optional.
    capture_id: Option<String>,
    /// docs/local-transcripts.md: the captions' key and language; optional.
    transcript_key: Option<String>,
    transcript_lang: Option<String>,
}

fn text(v: &Value, name: &str) -> Option<String> {
    v.get(name).and_then(Value::as_str).map(str::to_string)
}

fn millis(v: &Value, name: &str) -> Option<i64> {
    let value = v.get(name)?;
    value.as_i64().or_else(|| value.as_f64().filter(|number| number.is_finite()).map(|number| number as i64))
}

const WATCHED: &str = "watchedFolder:";
const REQUEST: &str = "request:";

fn import_name(source: &str) -> String {
    match source {
        "sharex" => "ShareX".into(),
        other => crate::edge::service_import::source_name(other).map_or_else(|| other.to_string(), str::to_string),
    }
}

/// What a raw `file.v` means here, with its destination id; None when it
/// lacks a required field (kept raw, not shown) or the file was deleted
/// from storage on a device that keeps such records (this one doesn't).
fn file_of(v: &Value) -> Option<(LocalFile, String)> {
    let object_key = text(v, "objectKey")?;
    let public_url = text(v, "publicURL")?;
    let destination_id = text(v, "destinationID")?;
    let created_at = millis(v, "createdAt")?;
    if v.get("remoteDeletedAt").is_some_and(|value| !value.is_null()) {
        return None;
    }
    let (source, source_name) = if let Some(id) = text(v, "watchedFolderID") {
        (Some(format!("{WATCHED}{id}")), text(v, "watchedFolderName"))
    } else if let Some(id) = text(v, "requestID") {
        (Some(format!("{REQUEST}{id}")), text(v, "requestTitle"))
    } else if let Some(source) = text(v, "importSource") {
        let name = import_name(&source);
        (Some(source), Some(name))
    } else {
        (None, None)
    };
    let file = LocalFile {
        local_filename: text(v, "localFilename").unwrap_or_else(|| object_key.rsplit('/').next().unwrap_or_default().to_string()),
        public_url,
        destination_name: text(v, "destinationName").unwrap_or_default(),
        mime_type: text(v, "mimeType").unwrap_or_else(|| "application/octet-stream".into()),
        byte_size: millis(v, "byteSize").unwrap_or(0),
        created_at,
        expires_at: millis(v, "expiresAt"),
        replaced_at: millis(v, "replacedAt"),
        content_hash: text(v, "contentHash"),
        share_page_key: text(v, "sharePageKey"),
        share_page_closed: v.get("sharePageClosed").and_then(Value::as_bool).unwrap_or(false),
        trashed_at: millis(v, "trashedAt"),
        trash_key: text(v, "trashKey"),
        encryption_key: text(v, "encryptionKey"),
        encryption_salt: text(v, "encryptionSalt"),
        source,
        source_name,
        request_note: text(v, "requestNote"),
        deletion_url: text(v, "deletionURL"),
        thumbnail_url: text(v, "thumbnailURL"),
        mirror_copies: v
            .get("mirrorCopies")
            .and_then(Value::as_array)
            .and_then(|values| crate::history::MirrorCopy::stored(&crate::history::MirrorCopy::from_values(values))),
        fallback_from: text(v, "fallbackFrom"),
        capture_id: text(v, "captureId"),
        transcript_key: text(v, "transcriptKey"),
        transcript_lang: text(v, "transcriptLang"),
        object_key,
    };
    Some((file, normalized_id("destination", &destination_id)))
}

fn set_field(object: &mut Map<String, Value>, name: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            object.insert(name.to_string(), value);
        }
        None => {
            object.remove(name);
        }
    }
}

/// `raw` with the known fields set from `file`; unknown fields stay.
fn file_json(raw: Option<&Value>, file: &LocalFile, destination_id: &str) -> Value {
    let mut object = raw.and_then(Value::as_object).cloned().unwrap_or_default();
    set_field(&mut object, "localFilename", Some(file.local_filename.clone().into()));
    set_field(&mut object, "objectKey", Some(file.object_key.clone().into()));
    set_field(&mut object, "publicURL", Some(file.public_url.clone().into()));
    if !object.contains_key("destinationID") {
        object.insert("destinationID".into(), destination_id.into());
    }
    set_field(&mut object, "destinationName", Some(file.destination_name.clone().into()));
    set_field(&mut object, "mimeType", Some(file.mime_type.clone().into()));
    set_field(&mut object, "byteSize", Some(file.byte_size.into()));
    set_field(&mut object, "createdAt", Some(file.created_at.into()));
    set_field(&mut object, "expiresAt", file.expires_at.map(Value::from));
    set_field(&mut object, "replacedAt", file.replaced_at.map(Value::from));
    set_field(&mut object, "contentHash", file.content_hash.clone().map(Value::from));
    set_field(&mut object, "sharePageKey", file.share_page_key.clone().map(Value::from));
    set_field(&mut object, "sharePageClosed", file.share_page_closed.then_some(Value::Bool(true)));
    set_field(&mut object, "trashedAt", file.trashed_at.map(Value::from));
    set_field(&mut object, "trashKey", file.trash_key.clone().map(Value::from));
    set_field(&mut object, "encryptionKey", file.encryption_key.clone().map(Value::from));
    set_field(&mut object, "encryptionSalt", file.encryption_salt.clone().map(Value::from));
    set_field(&mut object, "requestNote", file.request_note.clone().map(Value::from));
    set_field(&mut object, "deletionURL", file.deletion_url.clone().map(Value::from));
    set_field(&mut object, "thumbnailURL", file.thumbnail_url.clone().map(Value::from));
    set_field(&mut object, "mirrorCopies", file.mirror_copies.as_deref().and_then(|text| serde_json::from_str::<Value>(text).ok()));
    set_field(&mut object, "fallbackFrom", file.fallback_from.clone().map(Value::from));
    set_field(&mut object, "captureId", file.capture_id.clone().map(Value::from));
    set_field(&mut object, "transcriptKey", file.transcript_key.clone().map(Value::from));
    set_field(&mut object, "transcriptLang", file.transcript_lang.clone().map(Value::from));
    for name in ["watchedFolderID", "watchedFolderName", "requestID", "requestTitle", "importSource"] {
        object.remove(name);
    }
    match file.source.as_deref() {
        Some(source) if source.starts_with(WATCHED) => {
            object.insert("watchedFolderID".into(), source[WATCHED.len()..].into());
            set_field(&mut object, "watchedFolderName", file.source_name.clone().map(Value::from));
        }
        Some(source) if source.starts_with(REQUEST) => {
            object.insert("requestID".into(), source[REQUEST.len()..].into());
            set_field(&mut object, "requestTitle", file.source_name.clone().map(Value::from));
        }
        Some(source) => {
            object.insert("importSource".into(), source.into());
        }
        None => {}
    }
    Value::Object(object)
}

/// A record as the history has it.
struct LocalRecord {
    id: String,
    destination_id: String,
    file: LocalFile,
    starred: bool,
    star_updated_at: Option<i64>,
    note: String,
    note_updated_at: Option<i64>,
}

fn local_records(connection: &Connection) -> rusqlite::Result<Vec<LocalRecord>> {
    let mut statement = connection.prepare(
        "SELECT id, local_filename, object_key, public_url, destination_id, destination_name, mime_type, byte_size, created_at,
             expires_at, replaced_at, content_hash, share_page_key, share_page_closed, trashed_at, trash_key, encryption_key,
             encryption_salt, source, source_name, request_note, deletion_url, thumbnail_url, starred_at, star_updated_at,
             note, note_updated_at, mirror_copies, fallback_from, capture_id, transcript_key, transcript_lang FROM uploads",
    )?;
    let rows = statement.query_map([], |row| {
        // A source that's set without a name.
        let source: Option<String> = row.get(18)?;
        let mut source_name: Option<String> = row.get(19)?;
        if let Some(source) = source.as_deref().filter(|source| !source.starts_with(WATCHED) && !source.starts_with(REQUEST)) {
            source_name = Some(import_name(source));
        }
        Ok(LocalRecord {
            id: row.get(0)?,
            destination_id: row.get(4)?,
            file: LocalFile {
                local_filename: row.get(1)?,
                object_key: row.get(2)?,
                public_url: row.get(3)?,
                destination_name: row.get(5)?,
                mime_type: row.get(6)?,
                byte_size: row.get(7)?,
                created_at: row.get(8)?,
                expires_at: row.get(9)?,
                replaced_at: row.get(10)?,
                content_hash: row.get(11)?,
                share_page_key: row.get(12)?,
                share_page_closed: row.get::<_, Option<bool>>(13)?.unwrap_or(false),
                trashed_at: row.get(14)?,
                trash_key: row.get(15)?,
                encryption_key: row.get(16)?,
                encryption_salt: row.get(17)?,
                source,
                source_name,
                request_note: row.get(20)?,
                deletion_url: row.get(21)?,
                thumbnail_url: row.get(22)?,
                mirror_copies: row.get(27)?,
                fallback_from: row.get(28)?,
                capture_id: row.get(29)?,
                transcript_key: row.get(30)?,
                transcript_lang: row.get(31)?,
            },
            starred: row.get::<_, Option<i64>>(23)?.is_some(),
            star_updated_at: row.get(24)?,
            note: row.get::<_, Option<String>>(25)?.unwrap_or_default(),
            note_updated_at: row.get(26)?,
        })
    })?;
    rows.collect()
}

/// A short link as it travels (without click counts).
#[derive(Debug, Clone, PartialEq)]
struct LocalLink {
    id: String,
    provider: String,
    provider_name: String,
    provider_id: Option<String>,
    domain: Option<String>,
    short_url: String,
    target_url: String,
    created_at: i64,
    expires_at: Option<i64>,
    status: String,
}

fn known_status(status: Option<String>) -> String {
    match status.as_deref() {
        Some(status @ ("active" | "expired" | "deleted" | "orphaned" | "unknown")) => status.to_string(),
        _ => "unknown".into(),
    }
}

fn local_links(connection: &Connection) -> rusqlite::Result<HashMap<String, Vec<LocalLink>>> {
    let mut statement = connection.prepare(
        "SELECT upload_id, id, provider, provider_name, provider_id, domain, short_url, target_url, created_at, expires_at, status
         FROM short_links ORDER BY id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            LocalLink {
                id: row.get(1)?,
                provider: row.get(2)?,
                provider_name: row.get(3)?,
                provider_id: row.get(4)?,
                domain: row.get(5)?,
                short_url: row.get(6)?,
                target_url: row.get(7)?,
                created_at: row.get(8)?,
                expires_at: row.get(9)?,
                status: known_status(row.get(10)?),
            },
        ))
    })?;
    let mut links: HashMap<String, Vec<LocalLink>> = HashMap::new();
    for row in rows {
        let (upload_id, link) = row?;
        links.entry(upload_id).or_default().push(link);
    }
    Ok(links)
}

fn links_of(v: &Value) -> Vec<LocalLink> {
    let mut links: Vec<LocalLink> = v
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    Some(LocalLink {
                        id: text(entry, "id")?,
                        provider: text(entry, "provider")?,
                        provider_name: text(entry, "providerName").unwrap_or_default(),
                        provider_id: text(entry, "providerId"),
                        domain: text(entry, "domain"),
                        short_url: text(entry, "shortUrl")?,
                        target_url: text(entry, "targetUrl")?,
                        created_at: millis(entry, "createdAt")?,
                        expires_at: millis(entry, "expiresAt"),
                        status: known_status(text(entry, "status")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    links.sort_by(|a, b| a.id.cmp(&b.id));
    links
}

fn links_json(raw: Option<&Value>, links: &[LocalLink]) -> Value {
    let raw_entries: HashMap<String, &Value> =
        raw.and_then(Value::as_array).map(|entries| entries.iter().filter_map(|entry| Some((text(entry, "id")?, entry))).collect()).unwrap_or_default();
    let entries: Vec<Value> = links
        .iter()
        .map(|link| {
            let mut object = raw_entries.get(&link.id).and_then(|entry| entry.as_object()).cloned().unwrap_or_default();
            set_field(&mut object, "id", Some(link.id.clone().into()));
            set_field(&mut object, "provider", Some(link.provider.clone().into()));
            set_field(&mut object, "providerName", Some(link.provider_name.clone().into()));
            set_field(&mut object, "providerId", link.provider_id.clone().map(Value::from));
            set_field(&mut object, "domain", link.domain.clone().map(Value::from));
            set_field(&mut object, "shortUrl", Some(link.short_url.clone().into()));
            set_field(&mut object, "targetUrl", Some(link.target_url.clone().into()));
            set_field(&mut object, "createdAt", Some(link.created_at.into()));
            set_field(&mut object, "expiresAt", link.expires_at.map(Value::from));
            set_field(&mut object, "status", Some(link.status.clone().into()));
            Value::Object(object)
        })
        .collect();
    Value::Array(entries)
}

// MARK: - Collecting local changes

struct Collector<'a> {
    connection: &'a Connection,
    state: &'a mut SyncState,
    parts: Parts,
    me: String,
    now: i64,
    count: usize,
    /// Local changes that lost to a part already here (stamped by a
    /// device whose clock is far ahead): the part goes back into the
    /// history.
    lost: Vec<(String, String)>,
}

impl Collector<'_> {
    fn has_deleted(&self, entity_type: &str, id: &str) -> bool {
        self.parts.contains_key(&(entity_type.to_string(), id.to_string(), DELETED.to_string()))
    }

    fn part(&self, entity_type: &str, id: &str, name: &str) -> Option<&Part> {
        self.parts.get(&(entity_type.to_string(), id.to_string(), name.to_string()))
    }

    /// Stamps and stores a local change.
    fn change(&mut self, entity_type: &str, id: &str, name: &str, v: Option<Value>, hint: Option<i64>) -> rusqlite::Result<()> {
        let key = (entity_type.to_string(), id.to_string(), name.to_string());
        let last_u = self.state.last_u;
        let u = stamp(self.state, hint, self.now);
        let part = Part::new(u, &self.me, v);
        if self.parts.get(&key).is_some_and(|current| !part.beats(current)) {
            self.state.last_u = last_u;
            self.lost.push((entity_type.to_string(), id.to_string()));
            return Ok(());
        }
        put_part(self.connection, &key, &part, true)?;
        if name == DELETED {
            drop_other_parts(self.connection, entity_type, id)?;
            self.parts.retain(|(t, i, _), _| !(t == entity_type && i == id));
        }
        self.parts.insert(key, part);
        self.count += 1;
        Ok(())
    }
}

/// The resolver with the destination directory as the parts have it now.
fn fresh(connection: &Connection, resolver: &Resolver) -> Resolver {
    Resolver { locals: resolver.locals.clone(), directory: directory(connection) }
}

fn collect(connection: &Connection, state: &mut SyncState, resolver: &Resolver, now: i64) -> rusqlite::Result<usize> {
    let me = state.device_id.clone().unwrap_or_default();
    let resolver = &fresh(connection, resolver);
    reresolve(connection, resolver)?;
    let parts = read_parts(connection, false);
    let mut collector = Collector { connection, state, parts, me, now, count: 0, lost: Vec::new() };
    collect_records(&mut collector)?;
    collect_groups(&mut collector, "tag")?;
    collect_groups(&mut collector, "collection")?;
    collect_memberships(&mut collector)?;
    collect_destinations(&mut collector, resolver)?;
    let mut lost = std::mem::take(&mut collector.lost);
    lost.sort();
    lost.dedup();
    let mut outcome = MergeOutcome::default();
    for (entity_type, id) in lost {
        materialize(connection, &entity_type, &id, resolver, &mut outcome)?;
    }
    Ok(collector.count)
}

fn collect_records(collector: &mut Collector) -> rusqlite::Result<()> {
    let records = local_records(collector.connection)?;
    let mut links = local_links(collector.connection)?;
    let mut present = HashSet::new();
    for record in records {
        present.insert(record.id.clone());
        if collector.has_deleted("record", &record.id) {
            continue;
        }
        let raw_file = collector.part("record", &record.id, "file").and_then(|part| part.v.clone());
        let known = raw_file.as_ref().and_then(file_of);
        if known.as_ref().map(|(file, _)| file) != Some(&record.file) {
            let mut v = file_json(raw_file.as_ref(), &record.file, &record.destination_id);
            if raw_file.is_none() {
                // Records from before sync (and new ones) are this
                // device's.
                v["origin"] = collector.me.clone().into();
            }
            collector.change("record", &record.id, "file", Some(v), None)?;
        }
        // Star and note: only once they were ever set.
        let star = collector.part("record", &record.id, "star").map(|part| part.v.as_ref().and_then(Value::as_bool).unwrap_or(false));
        if star.map_or(record.star_updated_at.is_some() || record.starred, |star| star != record.starred) {
            collector.change("record", &record.id, "star", Some(record.starred.into()), record.star_updated_at)?;
        }
        let note = collector.part("record", &record.id, "note").map(|part| part.v.as_ref().and_then(Value::as_str).unwrap_or_default().to_string());
        if note.as_ref().map_or(record.note_updated_at.is_some() || !record.note.is_empty(), |note| *note != record.note) {
            collector.change("record", &record.id, "note", Some(record.note.clone().into()), record.note_updated_at)?;
        }
        let local = links.remove(&record.id).unwrap_or_default();
        let raw_links = collector.part("record", &record.id, "links").and_then(|part| part.v.clone());
        let travelled = raw_links.as_ref().map(links_of);
        if travelled.as_ref().map_or(!local.is_empty(), |travelled| *travelled != local) {
            collector.change("record", &record.id, "links", Some(links_json(raw_links.as_ref(), &local)), None)?;
        }
    }
    // Records shown here before that aren't any more: removed here.
    let gone: Vec<String> = collector
        .parts
        .iter()
        .filter(|((entity_type, id, name), part)| {
            entity_type == "record" && name == "file" && !present.contains(id) && part.v.as_ref().and_then(file_of).is_some()
        })
        .map(|((_, id, _), _)| id.clone())
        .collect();
    for id in gone {
        if !collector.has_deleted("record", &id) {
            collector.change("record", &id, DELETED, None, None)?;
        }
    }
    Ok(())
}

fn group_info(name: &str, created_at: i64, color: Option<&str>) -> (String, i64, Option<String>) {
    (name.to_string(), created_at, color.map(str::to_string))
}

/// A tag or collection row: id, name, folded name, color, created, updated,
/// deleted.
type GroupRow = (String, String, String, Option<String>, i64, i64, Option<i64>);

fn collect_groups(collector: &mut Collector, kind: &str) -> rusqlite::Result<()> {
    let table = if kind == "tag" { "tags" } else { "collections" };
    let color = if kind == "tag" { "color" } else { "NULL" };
    let rows: Vec<GroupRow> = {
        let mut statement = collector.connection.prepare(&format!("SELECT id, name, folded_name, {color}, created_at, updated_at, deleted_at FROM {table}"))?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (id, name, folded, color, created_at, updated_at, deleted_at) in rows {
        if collector.has_deleted(kind, &id) {
            continue;
        }
        if let Some(deleted_at) = deleted_at {
            // Only a group that ever travelled needs a tombstone; one made
            // and deleted between two syncs gets one too, harmlessly.
            collector.change(kind, &id, DELETED, None, Some(deleted_at))?;
            continue;
        }
        let raw = collector.part(kind, &id, "info").and_then(|part| part.v.clone());
        let travelled = raw.as_ref().and_then(|v| Some(group_info(v.get("name")?.as_str()?, millis(v, "createdAt")?, v.get("color").and_then(Value::as_str))));
        let local = group_info(&name, created_at, color.as_deref());
        if travelled.as_ref() != Some(&local) {
            let mut object = raw.and_then(|v| v.as_object().cloned()).unwrap_or_default();
            object.insert("name".into(), name.into());
            object.insert("foldedName".into(), folded.into());
            object.insert("createdAt".into(), created_at.into());
            if kind == "tag" {
                set_field(&mut object, "color", color.map(Value::from));
            }
            collector.change(kind, &id, "info", Some(Value::Object(object)), Some(updated_at))?;
        }
    }
    Ok(())
}

fn collect_memberships(collector: &mut Collector) -> rusqlite::Result<()> {
    let rows: Vec<(String, String, String, i64, Option<i64>)> = {
        let mut statement = collector.connection.prepare("SELECT kind, group_id, upload_id, updated_at, removed_at FROM memberships")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (kind, group, upload, updated_at, removed_at) in rows {
        let id = format!("{kind}:{group}:{upload}");
        // A membership whose group or upload is deleted is ignored.
        if collector.has_deleted("membership", &id) || collector.has_deleted(&kind, &group) || collector.has_deleted("record", &upload) {
            continue;
        }
        let removed = removed_at.is_some();
        let travelled = collector.part("membership", &id, "state").map(|part| part.v.as_ref().and_then(|v| v.get("removed")).and_then(Value::as_bool).unwrap_or(false));
        // A membership added and removed before it ever travelled has
        // nothing to say.
        if travelled.map_or(!removed, |travelled| travelled != removed) {
            let mut object = collector.part("membership", &id, "state").and_then(|part| part.v.as_ref()).and_then(Value::as_object).cloned().unwrap_or_default();
            object.insert("removed".into(), removed.into());
            collector.change("membership", &id, "state", Some(Value::Object(object)), Some(removed_at.unwrap_or(updated_at)))?;
        }
    }
    Ok(())
}

fn collect_destinations(collector: &mut Collector, resolver: &Resolver) -> rusqlite::Result<()> {
    let used: HashSet<String> = {
        let mut statement = collector.connection.prepare("SELECT DISTINCT destination_id FROM uploads")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for local in &resolver.locals {
        if !used.contains(&local.id) {
            continue;
        }
        let raw = collector.part("destination", &local.id, "info").and_then(|part| part.v.clone());
        let travelled = raw.as_ref().map(|v| (text(v, "fp"), text(v, "name"), text(v, "kind")));
        let wanted = (Some(local.fingerprint.clone()), Some(local.name.clone()), Some(local.kind.clone()));
        if travelled.as_ref() != Some(&wanted) {
            let mut object = raw.and_then(|v| v.as_object().cloned()).unwrap_or_default();
            object.insert("fp".into(), local.fingerprint.clone().into());
            object.insert("name".into(), local.name.clone().into());
            object.insert("kind".into(), local.kind.clone().into());
            collector.change("destination", &local.id, "info", Some(Value::Object(object)), None)?;
        }
    }
    Ok(())
}

fn reresolve(connection: &Connection, resolver: &Resolver) -> rusqlite::Result<usize> {
    let rows: Vec<(String, Option<String>, String)> = {
        let mut statement = connection.prepare(
            "SELECT p.id, p.v, u.destination_id FROM sync_parts p JOIN uploads u ON u.id = p.id WHERE p.type = 'record' AND p.part = 'file'",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut count = 0;
    for (id, v, current) in rows {
        let Some(original) = v.and_then(|v| serde_json::from_str::<Value>(&v).ok()).and_then(|v| text(&v, "destinationID")) else { continue };
        let wanted = resolver.resolve(&original);
        if wanted != current {
            connection.execute("UPDATE uploads SET destination_id = ?2 WHERE id = ?1", params![id, wanted])?;
            count += 1;
        }
    }
    Ok(count)
}

// MARK: - Merging

fn merge_into(connection: &Connection, state: &mut SyncState, entities: &[Entity], resolver: &Resolver, now: i64) -> rusqlite::Result<MergeOutcome> {
    let mut outcome = MergeOutcome::default();
    let mut touched: Vec<(String, String)> = Vec::new();
    let mut groups_touched = false;
    for entity in entities {
        let mut have = read_entity(connection, &entity.entity_type, &entity.id)?;
        let was_deleted = have.contains_key(DELETED);
        let mut changed = false;
        for (name, part) in &entity.parts {
            // Remove wins: nothing else is kept next to a tombstone.
            if (was_deleted || entity.parts.contains_key(DELETED)) && name != DELETED {
                continue;
            }
            if have.get(name).is_none_or(|current| part.beats(current)) {
                put_part(connection, &(entity.entity_type.clone(), entity.id.clone(), name.clone()), part, false)?;
                have.insert(name.clone(), part.clone());
                changed = true;
            }
            if part.u > state.last_u {
                if part.u <= now + CLOCK_AHEAD_LIMIT {
                    state.last_u = part.u;
                } else if outcome.clock_ahead.as_ref().is_none_or(|(_, ahead)| part.u - now > *ahead) {
                    outcome.clock_ahead = Some((part.d.clone(), part.u - now));
                }
            }
        }
        if have.contains_key(DELETED) && !was_deleted {
            drop_other_parts(connection, &entity.entity_type, &entity.id)?;
            changed = true;
            if entity.entity_type == "device" {
                outcome.removed_devices.push(entity.id.clone());
            }
        }
        if changed {
            outcome.changed = true;
            if matches!(entity.entity_type.as_str(), "tag" | "collection") {
                groups_touched = true;
            }
            touched.push((entity.entity_type.clone(), entity.id.clone()));
        }
    }
    if groups_touched {
        for kind in ["tag", "collection"] {
            touched.extend(merge_same_names(connection, state, kind, now)?);
        }
    }
    // Groups first, so memberships and records find them.
    touched.sort_by_key(|(entity_type, _)| match entity_type.as_str() {
        "tag" | "collection" => 0,
        "record" => 1,
        _ => 2,
    });
    touched.dedup();
    let resolver = &fresh(connection, resolver);
    // Groups twice: a merged one's deletion frees its name for the
    // survivor, whichever comes first.
    let groups: Vec<(String, String)> = touched.iter().filter(|(entity_type, _)| matches!(entity_type.as_str(), "tag" | "collection")).cloned().collect();
    for (entity_type, id) in groups.iter().chain(touched.iter()) {
        materialize(connection, entity_type, id, resolver, &mut outcome)?;
    }
    Ok(outcome)
}

/// Same folded name, two ids (made separately on two devices): the older
/// one (`createdAt`, then the smaller id) survives; the other is deleted
/// with `mergedInto` and its memberships are made again on the survivor.
/// Every device does the same, so they agree. Returns what changed.
fn merge_same_names(connection: &Connection, state: &mut SyncState, kind: &str, now: i64) -> rusqlite::Result<Vec<(String, String)>> {
    let me = state.device_id.clone().unwrap_or_default();
    let alive: Vec<(String, String, i64)> = {
        let mut statement = connection.prepare(
            "SELECT p.id, p.v FROM sync_parts p WHERE p.type = ?1 AND p.part = 'info'
             AND NOT EXISTS (SELECT 1 FROM sync_parts x WHERE x.type = p.type AND x.id = p.id AND x.part = 'deleted')",
        )?;
        let rows = statement.query_map([kind], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))?;
        rows.filter_map(Result::ok)
            .filter_map(|(id, v)| {
                let v: Value = serde_json::from_str(&v?).ok()?;
                let name = v.get("name")?.as_str()?;
                Some((id, crate::library::fold(name), millis(&v, "createdAt").unwrap_or(0)))
            })
            .collect()
    };
    let mut by_name: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
    for (id, folded, created_at) in alive {
        by_name.entry(folded).or_default().push((created_at, id));
    }
    let mut touched = Vec::new();
    for mut group in by_name.into_values().filter(|group| group.len() > 1) {
        group.sort();
        let survivor = group[0].1.clone();
        for (_, other) in &group[1..] {
            let u = stamp(state, None, now);
            put_part(connection, &(kind.to_string(), other.clone(), DELETED.to_string()), &Part::new(u, &me, Some(json!({ "mergedInto": survivor }))), true)?;
            drop_other_parts(connection, kind, other)?;
            touched.push((kind.to_string(), other.clone()));
            // Its memberships, made again on the survivor.
            let prefix = format!("{kind}:{other}:");
            let members: Vec<String> = {
                let mut statement = connection.prepare(
                    "SELECT id, v FROM sync_parts WHERE type = 'membership' AND part = 'state' AND substr(id, 1, length(?1)) = ?1",
                )?;
                let rows = statement.query_map([&prefix], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))?;
                rows.filter_map(Result::ok)
                    .filter(|(_, v)| {
                        v.as_deref().and_then(|v| serde_json::from_str::<Value>(v).ok()).and_then(|v| v.get("removed").and_then(Value::as_bool)) != Some(true)
                    })
                    .map(|(id, _)| id[prefix.len()..].to_string())
                    .collect()
            };
            for upload in members {
                let id = format!("{kind}:{survivor}:{upload}");
                let current = read_entity(connection, "membership", &id)?;
                let present = current.get("state").and_then(|part| part.v.as_ref()).and_then(|v| v.get("removed")).and_then(Value::as_bool) == Some(false);
                if !present && !current.contains_key(DELETED) {
                    let u = stamp(state, None, now);
                    put_part(connection, &("membership".into(), id.clone(), "state".into()), &Part::new(u, &me, Some(json!({ "removed": false }))), true)?;
                    touched.push(("membership".into(), id));
                }
            }
        }
    }
    Ok(touched)
}

/// The first sync's dedupe merged `old` into `survivor`: `old`'s
/// memberships are made again on the survivor.
fn remake_memberships(connection: &Connection, state: &mut SyncState, old: &str, survivor: &str, now: i64) -> rusqlite::Result<()> {
    let me = state.device_id.clone().unwrap_or_default();
    let rows: Vec<(String, Option<String>)> = {
        let mut statement = connection.prepare("SELECT id, v FROM sync_parts WHERE type = 'membership' AND part = 'state'")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let suffix = format!(":{old}");
    for (id, v) in rows {
        let Some(group) = id.strip_suffix(&suffix) else { continue };
        let removed = v.as_deref().and_then(|v| serde_json::from_str::<Value>(v).ok()).and_then(|v| v.get("removed").and_then(Value::as_bool)).unwrap_or(false);
        if removed {
            continue;
        }
        let new_id = format!("{group}:{survivor}");
        let current = read_entity(connection, "membership", &new_id)?;
        if current.contains_key(DELETED) || current.get("state").and_then(|part| part.v.as_ref()).and_then(|v| v.get("removed")).and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let u = stamp(state, None, now);
        put_part(connection, &("membership".into(), new_id.clone(), "state".into()), &Part::new(u, &me, Some(json!({ "removed": false }))), true)?;
        let mut outcome = MergeOutcome::default();
        materialize(connection, "membership", &new_id, &Resolver::default(), &mut outcome)?;
    }
    Ok(())
}

// MARK: - Writing merged parts to the history

fn materialize(connection: &Connection, entity_type: &str, id: &str, resolver: &Resolver, outcome: &mut MergeOutcome) -> rusqlite::Result<()> {
    let parts = read_entity(connection, entity_type, id)?;
    match entity_type {
        "record" => materialize_record(connection, id, &parts, resolver, outcome),
        "tag" | "collection" => materialize_group(connection, entity_type, id, &parts),
        "membership" => materialize_membership(connection, id, &parts),
        _ => Ok(()),
    }
}

fn materialize_record(connection: &Connection, id: &str, parts: &BTreeMap<String, Part>, resolver: &Resolver, outcome: &mut MergeOutcome) -> rusqlite::Result<()> {
    let file = parts.get("file").and_then(|part| part.v.as_ref()).and_then(file_of).filter(|_| !parts.contains_key(DELETED));
    let Some((file, destination_id)) = file else {
        // Deleted (or not shown here): only the record goes, never the
        // file in storage.
        let removed = connection.execute("DELETE FROM uploads WHERE id = ?1", [id])?;
        if removed > 0 {
            connection.execute("DELETE FROM upload_text WHERE upload_id = ?1", [id])?;
            outcome.removed.push(id.to_string());
            if let Some(survivor) = parts.get(DELETED).and_then(|part| part.v.as_ref()).and_then(|v| v.get("mergedInto")).and_then(Value::as_str) {
                outcome.redirected.push((id.to_string(), survivor.to_string()));
            }
        }
        return Ok(());
    };
    let destination_id = resolver.resolve(&destination_id);
    connection.execute(
        "INSERT INTO uploads (id, local_filename, object_key, public_url, destination_id, destination_name, mime_type, byte_size, created_at,
             expires_at, replaced_at, content_hash, share_page_key, share_page_closed, trashed_at, trash_key, encryption_key,
             encryption_salt, source, source_name, request_note, deletion_url, thumbnail_url, mirror_copies, fallback_from, capture_id,
             transcript_key, transcript_lang)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)
         ON CONFLICT (id) DO UPDATE SET local_filename = ?2, object_key = ?3, public_url = ?4, destination_id = ?5,
             destination_name = ?6, mime_type = ?7, byte_size = ?8, created_at = ?9, expires_at = ?10, replaced_at = ?11,
             content_hash = ?12, share_page_key = ?13, share_page_closed = ?14, trashed_at = ?15, trash_key = ?16,
             encryption_key = ?17, encryption_salt = ?18, source = ?19, source_name = ?20, request_note = ?21,
             deletion_url = ?22, thumbnail_url = ?23, mirror_copies = ?24, fallback_from = ?25, capture_id = ?26,
             transcript_key = ?27, transcript_lang = ?28",
        params![
            id,
            file.local_filename,
            file.object_key,
            file.public_url,
            destination_id,
            file.destination_name,
            file.mime_type,
            file.byte_size,
            file.created_at,
            file.expires_at,
            file.replaced_at,
            file.content_hash,
            file.share_page_key,
            file.share_page_closed.then_some(true),
            file.trashed_at,
            file.trash_key,
            file.encryption_key,
            file.encryption_salt,
            file.source,
            file.source_name,
            file.request_note,
            file.deletion_url,
            file.thumbnail_url,
            file.mirror_copies,
            file.fallback_from,
            file.capture_id,
            file.transcript_key,
            file.transcript_lang
        ],
    )?;
    if let Some(star) = parts.get("star") {
        let starred = star.v.as_ref().and_then(Value::as_bool).unwrap_or(false);
        connection.execute(
            "UPDATE uploads SET starred_at = CASE WHEN ?2 THEN COALESCE(starred_at, ?3) ELSE NULL END, star_updated_at = ?3 WHERE id = ?1",
            params![id, starred, star.u],
        )?;
    }
    if let Some(note) = parts.get("note") {
        let text = note.v.as_ref().and_then(Value::as_str).filter(|text| !text.is_empty());
        connection.execute("UPDATE uploads SET note = ?2, note_updated_at = ?3 WHERE id = ?1", params![id, text, note.u])?;
    }
    if let Some(links) = parts.get("links") {
        let links = links.v.as_ref().map(links_of).unwrap_or_default();
        let keep: Vec<String> = links.iter().map(|link| link.id.clone()).collect();
        let existing: Vec<String> = {
            let mut statement = connection.prepare("SELECT id FROM short_links WHERE upload_id = ?1")?;
            let rows = statement.query_map([id], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for old in existing.iter().filter(|old| !keep.contains(old)) {
            connection.execute("DELETE FROM short_links WHERE id = ?1", [old])?;
        }
        for link in links {
            connection.execute(
                "INSERT INTO short_links (id, upload_id, provider, provider_name, provider_id, domain, short_url, target_url, created_at, expires_at, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (id) DO UPDATE SET upload_id = ?2, provider = ?3, provider_name = ?4, provider_id = ?5, domain = ?6,
                     short_url = ?7, target_url = ?8, created_at = ?9, expires_at = ?10, status = ?11",
                params![link.id, id, link.provider, link.provider_name, link.provider_id, link.domain, link.short_url, link.target_url, link.created_at, link.expires_at, link.status],
            )?;
        }
    }
    Ok(())
}

fn materialize_group(connection: &Connection, kind: &str, id: &str, parts: &BTreeMap<String, Part>) -> rusqlite::Result<()> {
    let table = if kind == "tag" { "tags" } else { "collections" };
    if let Some(deleted) = parts.get(DELETED) {
        connection.execute(&format!("UPDATE {table} SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL"), params![id, deleted.u])?;
        // Its memberships go with it, as a local delete does.
        connection.execute(
            "UPDATE memberships SET removed_at = ?3, updated_at = ?3 WHERE kind = ?1 AND group_id = ?2 AND removed_at IS NULL",
            params![kind, id, deleted.u],
        )?;
        return Ok(());
    }
    let Some(info) = parts.get("info") else { return Ok(()) };
    let Some(v) = info.v.as_ref() else { return Ok(()) };
    let Some(name) = v.get("name").and_then(Value::as_str) else { return Ok(()) };
    let folded = crate::library::fold(name);
    let created_at = millis(v, "createdAt").unwrap_or(info.u);
    let color = v.get("color").and_then(Value::as_str).filter(|color| crate::library::store::COLORS.contains(color));
    let result = if kind == "tag" {
        connection.execute(
            "INSERT INTO tags (id, name, folded_name, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET name = ?2, folded_name = ?3, color = ?4, created_at = ?5, updated_at = ?6",
            params![id, name, folded, color, created_at, info.u],
        )
    } else {
        connection.execute(
            "INSERT INTO collections (id, name, folded_name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (id) DO UPDATE SET name = ?2, folded_name = ?3, created_at = ?4, updated_at = ?5",
            params![id, name, folded, created_at, info.u],
        )
    };
    // Another one has the name here and hasn't been merged yet (it will
    // be, once both have travelled): kept for the next pass.
    if let Err(error) = result {
        log::warn!("Could not apply a synced {kind}: {error}");
    }
    Ok(())
}

fn materialize_membership(connection: &Connection, id: &str, parts: &BTreeMap<String, Part>) -> rusqlite::Result<()> {
    let mut pieces = id.splitn(3, ':');
    let (Some(kind), Some(group), Some(upload)) = (pieces.next(), pieces.next(), pieces.next()) else { return Ok(()) };
    if !matches!(kind, "tag" | "collection") {
        return Ok(());
    }
    let (removed, u) = match (parts.get(DELETED), parts.get("state")) {
        (Some(deleted), _) => (true, deleted.u),
        (None, Some(state)) => (state.v.as_ref().and_then(|v| v.get("removed")).and_then(Value::as_bool).unwrap_or(false), state.u),
        (None, None) => return Ok(()),
    };
    connection.execute(
        "INSERT INTO memberships (kind, group_id, upload_id, added_at, updated_at, removed_at) VALUES (?1, ?2, ?3, ?4, ?4, ?5)
         ON CONFLICT (kind, group_id, upload_id) DO UPDATE SET updated_at = ?4, removed_at = ?5,
             added_at = CASE WHEN removed_at IS NOT NULL AND ?5 IS NULL THEN ?4 ELSE added_at END",
        params![kind, group, upload, u, removed.then_some(u)],
    )?;
    Ok(())
}

/// Entities as a JSON object, for tests.
#[cfg(test)]
pub(crate) fn entities_value(entities: &[Entity]) -> Value {
    super::merge::entities_json(entities)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::store::GroupKind;

    pub(crate) fn database() -> Arc<Mutex<Connection>> {
        let connection = Connection::open_in_memory().unwrap();
        crate::history::prepare_for_tests(&connection);
        Arc::new(Mutex::new(connection))
    }

    fn store(connection: &Arc<Mutex<Connection>>, device: &str) -> SyncStore {
        let store = SyncStore::new(connection.clone());
        store.update_state(|state| {
            state.enabled = true;
            state.device_id = Some(device.into());
            state.sync_id = Some("G".into());
        });
        store
    }

    fn insert(connection: &Arc<Mutex<Connection>>, id: &str, destination: &str, key: &str) {
        connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO uploads (id, local_filename, object_key, public_url, destination_id, destination_name, mime_type, byte_size, created_at)
                 VALUES (?1, 'a.png', ?3, 'https://x/' || ?3, ?2, 'R2', 'image/png', 5, 1000)",
                params![id, destination, key],
            )
            .unwrap();
    }

    fn resolver() -> Resolver {
        Resolver {
            locals: vec![LocalDestination { id: "D1".into(), fingerprint: "s3|h|b".into(), name: "R2".into(), kind: "s3".into(), is_default: true }],
            directory: HashMap::new(),
        }
    }

    fn is_settled(store: &SyncStore, resolver: &Resolver) -> bool {
        let connection = store.lock();
        let collected = store.collected.lock().unwrap();
        collected.as_ref().is_some_and(|collected| collected.settled && collected.holds(&connection, resolver))
    }

    /// The whole history is compared again after any write but sync's own
    /// notes to itself.
    #[test]
    fn collecting_is_skipped_only_while_nothing_changed() {
        let connection = database();
        let store = store(&connection, "A");
        let library = crate::library::store::LibraryStore::new(connection.clone());
        let history = crate::history::History::for_tests(connection.clone());
        insert(&connection, "R1", "D1", "a.png");
        let resolver = resolver();
        let skips = |resolver: &Resolver| is_settled(&store, resolver);
        assert!(!skips(&resolver));
        assert!(store.collect(&resolver, 100).unwrap() > 0);
        // Only a comparison that found nothing lets the next one be skipped.
        assert!(!skips(&resolver));
        assert_eq!(store.collect(&resolver, 101).unwrap(), 0);
        assert!(skips(&resolver));

        // What an idle sync writes.
        store.update_state(|state| state.last_sync_at = Some(5));
        store.set_seen("B", 1, 3, None);
        store.save_device(&Device { id: "B".into(), name: "Laptop".into(), ..Default::default() });
        store.written(&store.dirty());
        assert!(skips(&resolver));
        assert_eq!(store.collect(&resolver, 200).unwrap(), 0);

        // Every edit counts, also one with bookkeeping after it.
        let tag = library.create(GroupKind::Tag, "Bug", None, 300).unwrap();
        store.update_state(|state| state.last_sync_at = Some(6));
        type Edit<'a> = (&'a str, Box<dyn Fn() + 'a>);
        let edits: Vec<Edit> = vec![
            ("tag", Box::new(|| {})),
            ("membership", Box::new(|| drop(library.add_members(GroupKind::Tag, &tag.id, &["R1".into()], 310).unwrap()))),
            ("star", Box::new(|| drop(library.set_starred(&["R1".into()], true, 320).unwrap()))),
            ("restored star", Box::new(|| library.restore_stars(&[("R1".into(), None)], 330).unwrap())),
            ("note", Box::new(|| library.set_note("R1", "hello", 340).unwrap())),
            ("upload", Box::new(|| insert(&connection, "R2", "D1", "b.png"))),
            ("trash", Box::new(|| history.set_trashed("R2", 350, ".aktar-trash/2026-12-31/b.png"))),
            ("delete", Box::new(|| history.delete("R2"))),
        ];
        for (index, (name, edit)) in edits.iter().enumerate() {
            edit();
            store.update_state(|state| state.last_sync_at = Some(7));
            store.set_seen("B", 1, 4, None);
            assert!(!skips(&resolver), "{name}");
            assert!(store.collect(&resolver, 1_000 + index as i64).unwrap() > 0, "{name}");
            assert_eq!(store.collect(&resolver, 2_000 + index as i64).unwrap(), 0, "{name}");
            assert!(skips(&resolver), "{name}");
        }

        // So does a destination that changed, and turning sync off.
        let mut renamed = resolver.clone();
        renamed.locals[0].name = "Images".into();
        assert!(!skips(&renamed));
        assert!(store.collect(&renamed, 3_000).unwrap() > 0);
        store.collect(&renamed, 3_001).unwrap();
        assert!(skips(&renamed));
        // Merging anything asks for a comparison.
        store.merge(&[], &renamed, 3_002, None).unwrap();
        assert!(!skips(&renamed));
        store.collect(&renamed, 3_003).unwrap();
        assert!(skips(&renamed));
        store.forget();
        assert!(!skips(&renamed));
    }

    /// Two copies of the store share what they know, as every
    /// `History::sync_store` does.
    #[test]
    fn copies_of_the_store_share_the_marker_and_other_connections_break_it() {
        let folder = std::env::temp_dir().join(format!("aktar-sync-store-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("history.sqlite");
        let open = Connection::open(&path).unwrap();
        crate::history::prepare_for_tests(&open);
        let connection = Arc::new(Mutex::new(open));
        let store = store(&connection, "A");
        insert(&connection, "R1", "D1", "a.png");
        store.clone().collect(&resolver(), 100).unwrap();
        store.clone().collect(&resolver(), 101).unwrap();
        assert!(is_settled(&store, &resolver()));
        // Nothing in the app opens the file twice; if something did, its
        // edits would still be seen.
        let other = Arc::new(Mutex::new(Connection::open(&path).unwrap()));
        insert(&other, "R2", "D1", "b.png");
        assert!(store.collect(&resolver(), 200).unwrap() > 0);
        drop((other, store, connection));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn collects_records_and_library_changes_once() {
        let connection = database();
        let store = store(&connection, "A");
        insert(&connection, "R1", "D1", "a.png");
        let library = crate::library::store::LibraryStore::new(connection.clone());
        let tag = library.create(GroupKind::Tag, "Bug", Some("red"), 2_000).unwrap();
        library.add_members(GroupKind::Tag, &tag.id, &["R1".into()], 2_100).unwrap();
        library.set_starred(&["R1".into()], true, 2_200).unwrap();
        library.set_note("R1", "hello", 2_300).unwrap();
        let first = store.collect(&resolver(), 10_000).unwrap();
        // file, star, note, tag info, membership, destination.
        assert_eq!(first, 6);
        assert_eq!(store.collect(&resolver(), 11_000).unwrap(), 0);
        let dirty = store.dirty();
        let record = dirty.iter().find(|entity| entity.entity_type == "record").unwrap();
        assert_eq!(record.parts["file"].v.as_ref().unwrap()["origin"], "A");
        assert_eq!(record.parts["file"].v.as_ref().unwrap()["destinationID"], "D1");
        assert_eq!(record.parts["star"].v, Some(Value::Bool(true)));
        // Stamps follow the edits, then the clock.
        assert!(record.parts["star"].u >= 2_200);
        assert!(record.parts["file"].u >= 10_000);
        store.written(&dirty);
        assert!(store.dirty().is_empty());
        // A local edit is one more part.
        library.set_note("R1", "changed", 12_000).unwrap();
        assert_eq!(store.collect(&resolver(), 12_500).unwrap(), 1);
        // A local delete is a tombstone.
        connection.lock().unwrap().execute("DELETE FROM uploads WHERE id = 'R1'", []).unwrap();
        assert_eq!(store.collect(&resolver(), 13_000).unwrap(), 1);
        let entities = store.all_entities();
        let record = entities.iter().find(|entity| entity.entity_type == "record").unwrap();
        assert_eq!(record.parts.keys().collect::<Vec<_>>(), vec!["deleted"]);
    }

    #[test]
    fn keeps_unknown_fields_through_a_local_edit() {
        let connection = database();
        let store = store(&connection, "A");
        let remote = super::super::merge::parse_entities(Some(&json!({
            "record": [{ "id": "R1", "parts": {
                "file": { "u": 5, "d": "B", "v": { "objectKey": "a.png", "publicURL": "https://x/a.png", "destinationID": "D1", "createdAt": 1000, "future": { "x": 1 }, "origin": "B" } },
                "future": { "u": 5, "d": "B", "v": 9 }
            } }],
            "gadget": [{ "id": "G1", "parts": { "info": { "u": 1, "d": "B", "v": 7 } } }]
        })));
        store.merge(&remote, &resolver(), 10_000, None).unwrap();
        store.collect(&resolver(), 10_001).unwrap();
        assert!(store.dirty().iter().all(|entity| entity.entity_type == "destination"), "applying remote parts isn't a local change");
        // A local rename keeps the unknown field.
        connection.lock().unwrap().execute("UPDATE uploads SET local_filename = 'b.png' WHERE id = 'R1'", []).unwrap();
        assert_eq!(store.collect(&resolver(), 20_000).unwrap(), 1);
        let entities = store.all_entities();
        let record = entities.iter().find(|entity| entity.id == "R1").unwrap();
        let file = record.parts["file"].v.as_ref().unwrap();
        assert_eq!(file["future"], json!({ "x": 1 }));
        assert_eq!(file["localFilename"], "b.png");
        assert_eq!(file["origin"], "B");
        assert_eq!(record.parts["future"].v, Some(json!(9)));
        assert!(entities.iter().any(|entity| entity.entity_type == "gadget"));
        assert_eq!(store.origins().get("R1").map(String::as_str), Some("B"));
    }

    /// A device that was away reads one file after another: an edit made
    /// here between two of them is still taken before the second.
    #[test]
    fn an_edit_between_two_files_is_kept() {
        let star = |u: i64, starred: bool| {
            super::super::merge::parse_entities(Some(&json!({ "record": [{ "id": "R1", "parts": { "star": { "u": u, "d": "B", "v": starred } } }] })))
        };
        let connection = database();
        let store = store(&connection, "A");
        insert(&connection, "R1", "D1", "a.png");
        let library = crate::library::store::LibraryStore::new(connection.clone());
        let starred = || connection.lock().unwrap().query_row("SELECT starred_at IS NOT NULL FROM uploads WHERE id = 'R1'", [], |row| row.get::<_, bool>(0)).unwrap();
        store.merge(&star(5_000, true), &resolver(), 10_000, None).unwrap();
        assert!(starred());
        // Nothing changed here: the next file's newer star is taken.
        store.merge(&star(6_000, false), &resolver(), 10_100, None).unwrap();
        assert!(!starred());
        library.set_starred(&["R1".into()], true, 9_000).unwrap();
        store.merge(&star(8_000, false), &resolver(), 10_200, None).unwrap();
        assert!(starred(), "the edit made here is newer");
        store.merge(&star(20_000, false), &resolver(), 20_100, None).unwrap();
        assert!(!starred(), "and the file after it newer still");
    }

    #[test]
    fn merges_the_vector_cases_through_the_tables() {
        let vectors: Value = serde_json::from_str(super::super::VECTORS_JSON).unwrap();
        for case in vectors["merge"].as_array().unwrap() {
            let inputs: Vec<Vec<Entity>> = case["inputs"].as_array().unwrap().iter().map(|input| super::super::merge::parse_entities(Some(input))).collect();
            for order in [inputs.clone(), inputs.iter().rev().cloned().collect(), inputs.iter().chain(inputs.iter()).cloned().collect()] {
                let connection = database();
                let store = store(&connection, "Z");
                for entities in &order {
                    store.merge(entities, &Resolver::default(), 0, None).unwrap();
                }
                let mut entities = store.all_entities();
                // Entities without readable parts are kept in memory only.
                entities.retain(|entity| !entity.parts.is_empty());
                assert_eq!(entities_value(&entities), case["expected"], "{}", case["name"]);
            }
        }
    }

    #[test]
    fn carries_mirror_copies_and_fallback() {
        // docs/mirror-destinations.md: optional fields of `file.v`.
        let connection = database();
        let store = store(&connection, "A");
        let copies = json!([{ "destinationId": "D9", "destinationName": "Backup", "objectKey": "b/a.png", "url": "https://b/a.png", "status": "done" }]);
        let remote = super::super::merge::parse_entities(Some(&json!({
            "record": [{ "id": "R1", "parts": {
                "file": { "u": 5, "d": "B", "v": { "objectKey": "a.png", "publicURL": "https://x/a.png", "destinationID": "D-REMOTE", "createdAt": 1000, "mirrorCopies": copies, "fallbackFrom": "Main", "captureId": "C-1", "transcriptKey": "a.png.vtt", "transcriptLang": "tr" } }
            } }]
        })));
        store.merge(&remote, &resolver(), 10_000, None).unwrap();
        let history = crate::history::History::for_tests(connection.clone());
        let record = history.get("R1").unwrap();
        assert_eq!(record.fallback_from.as_deref(), Some("Main"));
        assert_eq!(record.capture_id.as_deref(), Some("C-1"));
        assert_eq!((record.transcript_key.as_deref(), record.transcript_lang.as_deref()), (Some("a.png.vtt"), Some("tr")));
        assert_eq!(record.mirror_copies.len(), 1);
        assert_eq!(record.mirror_copies[0].status, crate::history::CopyStatus::Done);
        assert_eq!(record.mirror_copies[0].destination_name, "Backup");
        // Written back as they came.
        let entities = store.all_entities();
        let file = entities.iter().find(|entity| entity.id == "R1").unwrap().parts["file"].v.clone().unwrap();
        assert_eq!(file["mirrorCopies"], copies);
        assert_eq!(file["fallbackFrom"], "Main");
        assert_eq!(file["captureId"], "C-1");
        assert_eq!((file["transcriptKey"].as_str(), file["transcriptLang"].as_str()), (Some("a.png.vtt"), Some("tr")));
        // A local change (a copy failed) travels; none is left out.
        history.set_mirror_copies("R1", &[]);
        history.set_fallback_from("R1", None);
        store.collect(&resolver(), 10_001).unwrap();
        let entities = store.all_entities();
        let file = entities.iter().find(|entity| entity.id == "R1").unwrap().parts["file"].v.clone().unwrap();
        assert!(file.get("mirrorCopies").is_none() && file.get("fallbackFrom").is_none());
        // Records from before them have neither.
        assert_eq!(file["objectKey"], "a.png");
    }

    #[test]
    fn applies_remote_records_stars_notes_tags_and_links() {
        let connection = database();
        let store = store(&connection, "A");
        let remote = super::super::merge::parse_entities(Some(&json!({
            "record": [{ "id": "R1", "parts": {
                "file": { "u": 5, "d": "B", "v": { "objectKey": "a.png", "publicURL": "https://x/a.png", "destinationID": "D-REMOTE", "createdAt": 1000, "watchedFolderID": "W1", "watchedFolderName": "Shots" } },
                "star": { "u": 6, "d": "B", "v": true },
                "note": { "u": 7, "d": "B", "v": "hi" },
                "links": { "u": 8, "d": "B", "v": [{ "id": "L1", "provider": "dub", "providerName": "Dub", "shortUrl": "https://s/x", "targetUrl": "https://x/a.png", "createdAt": 9, "status": "active", "clicks": 5 }] }
            } }],
            "tag": [{ "id": "T1", "parts": { "info": { "u": 4, "d": "B", "v": { "name": "Bug", "foldedName": "bug", "createdAt": 3 } } } }],
            "membership": [{ "id": "tag:T1:R1", "parts": { "state": { "u": 4, "d": "B", "v": { "removed": false } } } }],
            "destination": [{ "id": "D-REMOTE", "parts": { "info": { "u": 4, "d": "B", "v": { "fp": "s3|h|b", "name": "Images", "kind": "s3" } } } }]
        })));
        let mut resolver = resolver();
        resolver.directory = HashMap::from([("D-REMOTE".to_string(), ("s3|h|b".to_string(), "Images".to_string()))]);
        store.merge(&remote, &resolver, 10_000, None).unwrap();
        let history = crate::history::History::for_tests(connection.clone());
        let record = history.get("R1").unwrap();
        // Resolved by fingerprint to the destination here.
        assert_eq!(record.destination_id, "D1");
        assert_eq!(record.source.as_deref(), Some("watchedFolder:W1"));
        assert!(record.starred_at.is_some());
        assert_eq!(record.note.as_deref(), Some("hi"));
        assert_eq!(record.tag_ids, vec!["T1".to_string()]);
        assert_eq!(record.short_url.as_deref(), Some("https://s/x"));
        assert_eq!(store.collect(&resolver, 10_001).unwrap(), 1, "only the destination directory entry of D1");
        // The record keeps its original destination id in sync data.
        let entities = store.all_entities();
        let file = &entities.iter().find(|entity| entity.id == "R1").unwrap().parts["file"];
        assert_eq!(file.v.as_ref().unwrap()["destinationID"], "D-REMOTE");
        // Without the destination here, it's not on this device.
        store.reresolve(&Resolver::default()).unwrap();
        assert_eq!(history.get("R1").unwrap().destination_id, "D-REMOTE");
        // The click count never travels and isn't applied.
        let links = &entities.iter().find(|entity| entity.id == "R1").unwrap().parts["links"];
        assert_eq!(links.v.as_ref().unwrap()[0]["clicks"], 5);
        // A remote delete removes the record only.
        let delete = super::super::merge::parse_entities(Some(&json!({ "record": [{ "id": "R1", "parts": { "deleted": { "u": 50, "d": "B" } } }] })));
        let outcome = store.merge(&delete, &resolver, 20_000, None).unwrap();
        assert_eq!(outcome.removed, vec!["R1".to_string()]);
        assert!(history.get("R1").is_none());
        assert_eq!(store.collect(&resolver, 20_001).unwrap(), 0);
    }

    #[test]
    fn same_name_tags_merge_keeping_the_older() {
        let connection = database();
        let store = store(&connection, "A");
        insert(&connection, "R1", "D1", "a.png");
        let library = crate::library::store::LibraryStore::new(connection.clone());
        let local = library.create(GroupKind::Tag, "Bug", None, 5_000).unwrap();
        library.add_members(GroupKind::Tag, &local.id, &["R1".into()], 5_000).unwrap();
        store.collect(&resolver(), 6_000).unwrap();
        let remote = super::super::merge::parse_entities(Some(&json!({
            "tag": [{ "id": "T-OLD", "parts": { "info": { "u": 4, "d": "B", "v": { "name": "bug", "foldedName": "bug", "createdAt": 3 } } } }]
        })));
        store.merge(&remote, &resolver(), 7_000, None).unwrap();
        let tags = library.groups(GroupKind::Tag);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].id, "T-OLD");
        assert_eq!(tags[0].count, 1, "the membership moved to the survivor");
        let entities = store.all_entities();
        let merged = entities.iter().find(|entity| entity.id == local.id).unwrap();
        assert_eq!(merged.parts["deleted"].v.as_ref().unwrap()["mergedInto"], "T-OLD");
        assert_eq!(store.collect(&resolver(), 8_000).unwrap(), 0);
    }

    #[test]
    fn the_hybrid_clock_orders_and_ignores_far_future_stamps() {
        let connection = database();
        let store = store(&connection, "A");
        let ahead = super::super::merge::parse_entities(Some(&json!({ "gadget": [{ "id": "G", "parts": { "x": { "u": 1_000 + 2 * 86_400_000, "d": "B", "v": 1 } } }] })));
        let outcome = store.merge(&ahead, &resolver(), 1_000, None).unwrap();
        assert_eq!(outcome.clock_ahead.as_ref().map(|(device, _)| device.as_str()), Some("B"));
        assert!(store.state().last_u < 1_000 + 3_600_000);
        // Slightly ahead (another device a minute ahead): it moves the clock,
        // so an edit after seeing it comes after it.
        let near = super::super::merge::parse_entities(Some(&json!({ "gadget": [{ "id": "H", "parts": { "x": { "u": 61_000, "d": "B", "v": 1 } } }] })));
        store.merge(&near, &resolver(), 1_000, None).unwrap();
        assert_eq!(store.state().last_u, 61_000);
        insert(&connection, "R1", "D1", "a.png");
        store.collect(&resolver(), 2_000).unwrap();
        let entities = store.dirty();
        let file = &entities.iter().find(|entity| entity.id == "R1").unwrap().parts["file"];
        assert!(file.u > 61_000);
    }

    #[test]
    fn dedupes_on_the_first_sync() {
        let connection = database();
        let store = store(&connection, "A");
        insert(&connection, "E2", "D1", "2026/12/a.png");
        store.collect(&resolver(), 1_000).unwrap();
        let remote = super::super::merge::parse_entities(Some(&json!({
            "record": [{ "id": "E1", "parts": {
                "file": { "u": 5, "d": "B", "v": { "objectKey": "2026/12/a.png", "publicURL": "https://x/a.png", "destinationID": "D-REMOTE", "createdAt": 1000 } },
                "note": { "u": 6, "d": "B", "v": "theirs" }
            } }],
            "destination": [{ "id": "D-REMOTE", "parts": { "info": { "u": 4, "d": "B", "v": { "fp": "s3|h|b", "name": "Images", "kind": "s3" } } } }]
        })));
        store.merge(&remote, &resolver(), 2_000, None).unwrap();
        let outcome = store.dedupe(&resolver(), 3_000).unwrap();
        assert_eq!(outcome.redirected, vec![("E2".to_string(), "E1".to_string())]);
        let history = crate::history::History::for_tests(connection.clone());
        assert!(history.get("E2").is_none());
        assert_eq!(history.get("E1").unwrap().note.as_deref(), Some("theirs"));
        assert_eq!(store.collect(&resolver(), 4_000).unwrap(), 0);
    }
}
