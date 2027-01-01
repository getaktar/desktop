//! One sync, and the group's setup and management (docs/history-sync.md,
//! "Running a sync", "Setting up", "Managing it"). Works on any `Remote`
//! with a key that's already derived (the KDF runs on a blocking thread in
//! `service`), so the tests drive it with storage in memory or a folder.

use std::collections::{BTreeMap, HashMap};

use futures_util::StreamExt;
use serde_json::json;

use super::crypto::{self, FileType, Key, OpenError};
use super::format::{self, Document, DocumentError, DeviceInfo, FileName, Header, HeaderError};
use super::merge::DELETED;
use super::remote::{Listed, Remote, RemoteError};
use super::store::{Device, MergeOutcome, Pause, Resolver, SyncState, SyncStore};

/// Compaction: a snapshot after this many own segments, or this long
/// after the last one when anything was written since.
pub const SEGMENTS_PER_SNAPSHOT: u64 = 200;
pub const SNAPSHOT_INTERVAL: i64 = 7 * 86_400_000;
/// Own segments a snapshot covers are deleted once this old.
pub const SEGMENT_KEEP: i64 = 14 * 86_400_000;
/// A damaged file is skipped once a later one opens and it's this old.
pub const DAMAGED_GRACE: i64 = 3_600_000;
/// How many of a device's segments are fetched at once.
const READ_AHEAD: usize = 4;
/// A device with nothing in the current epoch for this long is removed
/// at compaction.
pub const ABANDONED: i64 = 30 * 86_400_000;
/// `device.aks` is written again at least this often.
pub const DEVICE_INTERVAL: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq)]
pub enum SyncError {
    Remote(RemoteError),
    Database(String),
    /// Sync waits for the user (see `Pause`).
    Paused(Pause),
    WrongPassphrase,
    /// Start: another device made the group first (join it).
    Exists,
    /// Join: there's no group in this storage.
    Missing,
    /// The probe failed: the key can't write, read, list or delete.
    CantWrite(String),
    /// A newer version made `sync.json`.
    Newer,
    /// `sync.json` can't be read.
    Damaged,
}

impl From<RemoteError> for SyncError {
    fn from(error: RemoteError) -> Self {
        SyncError::Remote(error)
    }
}

impl From<rusqlite::Error> for SyncError {
    fn from(error: rusqlite::Error) -> Self {
        SyncError::Database(error.to_string())
    }
}

/// What a sync did and found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub files_read: usize,
    pub removed_records: Vec<String>,
    pub redirected: Vec<(String, String)>,
    /// Another device writes files of a newer version.
    pub newer: bool,
    pub clock_ahead: Option<(String, i64)>,
    pub cloned: bool,
    pub segments_written: usize,
    pub snapshot_written: bool,
    /// The history changed here.
    pub changed: bool,
}

/// This device as `device.aks` describes it.
#[derive(Debug, Clone)]
pub struct Me {
    pub name: String,
    pub app: String,
}

pub struct Engine<'a, R: Remote> {
    pub store: &'a SyncStore,
    pub remote: &'a R,
    pub key: Key,
    pub resolver: Resolver,
    pub me: Me,
    pub now: i64,
}

/// A device's files in the current listing.
#[derive(Debug, Default, Clone)]
struct Folder {
    files: Vec<(FileName, Listed)>,
    newest: Option<i64>,
}

impl Folder {
    fn segments(&self, epoch: u32) -> Vec<(u64, &Listed)> {
        let mut segments: Vec<(u64, &Listed)> = self
            .files
            .iter()
            .filter_map(|(name, listed)| match name {
                FileName::Segment { epoch: e, seq } if *e == epoch => Some((*seq, listed)),
                _ => None,
            })
            .collect();
        segments.sort_by_key(|(seq, _)| *seq);
        segments
    }

    fn newest_snapshot(&self, epoch: u32) -> Option<(u64, &Listed)> {
        self.files
            .iter()
            .filter_map(|(name, listed)| match name {
                FileName::Snapshot { epoch: e, seq } if *e == epoch => Some((*seq, listed)),
                _ => None,
            })
            .max_by_key(|(seq, _)| *seq)
    }

    fn device_file(&self) -> Option<&Listed> {
        self.files.iter().find(|(name, _)| *name == FileName::Device).map(|(_, listed)| listed)
    }
}

enum Read {
    Newer,
    Bad,
    Missing,
}

impl<R: Remote> Engine<'_, R> {
    fn state(&self) -> SyncState {
        self.store.state()
    }

    fn sync_id(&self) -> String {
        self.state().sync_id.unwrap_or_default()
    }

    fn device_id(&self) -> String {
        self.state().device_id.unwrap_or_default()
    }

    // MARK: - Header

    /// `sync.json`, or None when there's none.
    pub async fn read_header(&self) -> Result<Option<Header>, SyncError> {
        match self.remote.get(format::HEADER_KEY, format::MAX_HEADER).await? {
            None => Ok(None),
            Some((data, _)) => match Header::parse(&data) {
                Ok(header) => Ok(Some(header)),
                Err(HeaderError::Newer) => Err(SyncError::Newer),
                Err(HeaderError::Damaged) => Err(SyncError::Damaged),
            },
        }
    }

    /// Put, get, list and delete a probe file: a read-only key can't sync.
    pub async fn probe(&self) -> Result<(), SyncError> {
        let key = format::probe_key();
        let fail = |error: RemoteError| SyncError::CantWrite(error.message);
        self.remote.put(&key, b"aktar".to_vec()).await.map_err(fail)?;
        let read = self.remote.get(&key, 64).await.map_err(fail)?;
        let listed = self.remote.list(format::ROOT).await.map_err(fail)?;
        self.remote.delete(&key).await.map_err(fail)?;
        if read.map(|(data, _)| data) != Some(b"aktar".to_vec()) {
            return Err(SyncError::CantWrite(crate::t!("The file written couldn’t be read back.")));
        }
        if !listed.iter().any(|listed| listed.key == key) {
            return Err(SyncError::CantWrite(crate::t!("The file written isn’t listed.")));
        }
        Ok(())
    }

    /// Start: writes a new `sync.json` (only if there's none), then sets
    /// this device up as the group's first.
    pub async fn create(&mut self, destination_id: &str, sync_id: &str, salt: &[u8], iterations: u32, device_id: &str) -> Result<(), SyncError> {
        let header = Header {
            id: sync_id.to_string(),
            epoch: 1,
            iterations,
            salt: salt.to_vec(),
            check: crypto::check_value(&self.key, sync_id, 1),
            created_at: self.now,
            changed_at: self.now,
        };
        match self.remote.put_new(format::HEADER_KEY, header.to_json()).await? {
            Some(true) => {}
            Some(false) => return Err(SyncError::Exists),
            None => {
                if self.read_header().await?.is_some() {
                    return Err(SyncError::Exists);
                }
                self.remote.put(format::HEADER_KEY, header.to_json()).await?;
                tokio::time::sleep(self.remote.settle()).await;
                if self.read_header().await?.is_none_or(|written| written.id != header.id) {
                    return Err(SyncError::Exists);
                }
            }
        }
        self.start(destination_id, sync_id, 1, device_id);
        Ok(())
    }

    /// Join: the key was checked against `header` by the caller.
    pub fn join(&mut self, destination_id: &str, header: &Header, device_id: &str) -> Result<(), SyncError> {
        if !crypto::key_matches(&self.key, &header.id, header.epoch, &header.check) {
            return Err(SyncError::WrongPassphrase);
        }
        self.start(destination_id, &header.id, header.epoch, device_id);
        Ok(())
    }

    fn start(&self, destination_id: &str, sync_id: &str, epoch: u32, device_id: &str) {
        self.store.forget();
        self.store.update_state(|state| {
            *state = SyncState {
                enabled: true,
                destination_id: Some(destination_id.to_string()),
                sync_id: Some(sync_id.to_string()),
                epoch,
                device_id: Some(device_id.to_string()),
                needs_snapshot: true,
                last_u: state.last_u,
                ..SyncState::default()
            };
        });
    }

    /// After the passphrase was changed elsewhere: the new key (checked by
    /// the caller) and epoch, and a full snapshot in it.
    pub fn rejoin(&self, header: &Header) -> Result<(), SyncError> {
        if !crypto::key_matches(&self.key, &header.id, header.epoch, &header.check) {
            return Err(SyncError::WrongPassphrase);
        }
        self.store.update_state(|state| {
            state.epoch = header.epoch;
            state.needs_snapshot = true;
            state.pause = None;
            state.device_written = None;
            state.damaged.clear();
        });
        Ok(())
    }

    // MARK: - A sync

    pub async fn run(&mut self) -> Result<Report, SyncError> {
        let mut report = Report::default();
        let state = self.state();
        if !state.enabled {
            return Err(SyncError::Paused(Pause::Reset));
        }
        if let Some(pause) = state.pause.clone() {
            return Err(SyncError::Paused(pause));
        }
        let sync_id = self.sync_id();

        // 1. The header.
        let header = match self.read_header().await {
            Ok(Some(header)) => header,
            Ok(None) => return Err(self.reset_or_hidden(&sync_id).await),
            Err(SyncError::Newer) => return Err(self.pause(Pause::Newer)),
            Err(SyncError::Damaged) => return Err(self.pause(Pause::Damaged)),
            Err(error) => return Err(error),
        };
        if header.id != sync_id {
            return Err(self.reset_or_hidden(&sync_id).await);
        }

        // 2. The listing.
        let listing = self.remote.list(&format::group_prefix(&sync_id)).await?;
        let mut folders: BTreeMap<String, Folder> = BTreeMap::new();
        for listed in &listing {
            if let Some((device, name)) = format::parse_listed(&sync_id, &listed.key) {
                let folder = folders.entry(device).or_default();
                folder.newest = folder.newest.max(listed.last_modified);
                folder.files.push((name, listed.clone()));
            }
        }

        if header.epoch != state.epoch || !crypto::key_matches(&self.key, &header.id, header.epoch, &header.check) {
            // Who changed it: a device with a snapshot in the new epoch.
            let by = folders
                .iter()
                .find(|(_, folder)| folder.files.iter().any(|(name, _)| matches!(name, FileName::Snapshot { epoch, .. } if *epoch == header.epoch)))
                .map(|(device, _)| self.device_name(device));
            return Err(self.pause(Pause::PassphraseChanged { by }));
        }
        let epoch = header.epoch;

        // Devices seen in the listing.
        let known: HashMap<String, Device> = self.store.devices().into_iter().map(|device| (device.id.clone(), device)).collect();
        for (device, folder) in &folders {
            let mut entry = known.get(device).cloned().unwrap_or_else(|| Device { id: device.clone(), ..Device::default() });
            entry.last_seen = folder.newest.max(entry.last_seen);
            self.store.save_device(&entry);
        }

        // 3. Clone check: a segment above the last one written here that
        // isn't this device's own unfinished write.
        let me = self.device_id();
        if let Some(own) = folders.get(&me) {
            let pending = self.state().pending_name();
            let cloned = own.files.iter().any(|(name, _)| match name {
                FileName::Segment { seq, .. } => *seq >= state.next_seq && Some(name.name()) != pending,
                _ => false,
            });
            if cloned {
                let new_id = crate::util::new_id();
                log::warn!("History sync: another installation writes as this device; this one syncs as {new_id} now");
                self.store.become_new_device(&new_id);
                report.cloned = true;
            }
        }
        let me = self.device_id();
        let state = self.state();
        // Self-healing: the latest own snapshot isn't there any more.
        if let Some(seq) = state.snapshot_seq {
            let present = folders.get(&me).is_some_and(|folder| folder.files.iter().any(|(name, _)| *name == FileName::Snapshot { epoch, seq }));
            if !present {
                self.store.update_state(|state| state.needs_snapshot = true);
            }
        }
        if let Some(by) = self.store.removed_devices().get(&me) {
            return Err(self.pause(Pause::Removed { by: Some(self.device_name(by)) }));
        }

        // 4. Read the others.
        let removed = self.store.removed_devices();
        let mut seen = self.store.seen(epoch);
        if seen.is_empty() {
            // First sync in this epoch: the newest snapshot of the group.
            let newest = folders
                .iter()
                .filter(|(device, _)| **device != me && !removed.contains_key(*device))
                .filter_map(|(device, folder)| folder.newest_snapshot(epoch).map(|(seq, listed)| (listed.last_modified, device.clone(), seq, listed.clone())))
                .max_by_key(|(at, ..)| *at);
            if let Some((_, device, seq, listed)) = newest {
                if let Some(document) = self.open_document(&device, FileName::Snapshot { epoch, seq }, &listed, &mut report).await? {
                    let covers = document.covers.clone();
                    self.merge(&document, Some((&device, epoch, seq, Some(seq))), &mut report)?;
                    for (other, seq) in covers {
                        if other != me && other != device {
                            self.store.set_seen(&other, epoch, seq, None);
                        }
                    }
                }
            }
            seen = self.store.seen(epoch);
        }
        for (device, folder) in &folders {
            if *device == me || removed.contains_key(device) {
                continue;
            }
            self.read_device_info(device, folder, epoch).await?;
            self.read_device(device, folder, epoch, seen.get(device).map(|(seq, _)| *seq), &mut report).await?;
            if let Some(by) = self.store.removed_devices().get(&me) {
                return Err(self.pause(Pause::Removed { by: Some(self.device_name(by)) }));
            }
        }
        // A device that wrote a snapshot covering what couldn't be read is
        // fine again.
        let damaged = self.state().damaged;
        for (device, seq) in damaged {
            let covered = folders.get(&device).and_then(|folder| folder.newest_snapshot(epoch)).is_some_and(|(snapshot, _)| snapshot >= seq);
            if covered || !folders.contains_key(&device) {
                self.store.update_state(|state| {
                    state.damaged.remove(&device);
                });
            }
        }

        // 5. A first sync: the same uploads from several devices are one.
        if !self.state().first_sync_done {
            let outcome = self.store.dedupe(&self.resolver, self.now)?;
            self.note(outcome, &mut report);
            self.store.update_state(|state| {
                state.first_sync_done = true;
                state.needs_snapshot = true;
            });
        }

        // 6. Write this device's changes.
        let (store, resolver, now) = (self.store.clone(), self.resolver.clone(), self.now);
        tauri::async_runtime::spawn_blocking(move || store.collect(&resolver, now)).await.map_err(|error| SyncError::Database(error.to_string()))??;
        let state = self.state();
        let compaction_due = state.segments_since_snapshot >= SEGMENTS_PER_SNAPSHOT
            || (state.wrote_since_snapshot && state.snapshot_at.is_none_or(|at| self.now - at >= SNAPSHOT_INTERVAL));
        if state.needs_snapshot {
            self.write_snapshot(&folders, epoch, &mut report).await?;
        } else {
            self.write_segments(epoch, &mut report).await?;
            if compaction_due || self.state().segments_since_snapshot >= SEGMENTS_PER_SNAPSHOT {
                self.write_snapshot(&folders, epoch, &mut report).await?;
            }
        }
        self.write_device_info(epoch, false).await?;
        self.clean_up_temporary(&listing).await;

        self.store.update_state(|state| {
            state.last_sync_at = Some(self.now);
            state.last_error = None;
        });
        Ok(report)
    }

    /// `sync.json` is missing or another group's. A real reset deletes this
    /// device's folder too, so files still there mean the storage we reach
    /// isn't showing the header (a wrong endpoint or bucket, a proxy
    /// answering 404): a storage error with the usual retries, never a
    /// reset. A failed listing is a storage error as well.
    async fn reset_or_hidden(&self, sync_id: &str) -> SyncError {
        let own = format!("{}{}/", format::group_prefix(sync_id), self.device_id());
        match self.remote.list(&own).await {
            Err(error) => SyncError::Remote(error),
            Ok(listed) if !listed.is_empty() => {
                SyncError::Remote(RemoteError::new(crate::t!("sync.json is missing there, but this device’s sync files are still there. Check the destination’s settings")))
            }
            Ok(_) => self.pause(Pause::Reset),
        }
    }

    fn pause(&self, pause: Pause) -> SyncError {
        self.store.update_state(|state| state.pause = Some(pause.clone()));
        SyncError::Paused(pause)
    }

    fn device_name(&self, id: &str) -> String {
        self.store.devices().into_iter().find(|device| device.id == id).map(|device| device.name).filter(|name| !name.is_empty()).unwrap_or_else(|| crate::t!("Another device"))
    }

    fn note(&self, outcome: MergeOutcome, report: &mut Report) {
        report.changed |= outcome.changed;
        report.removed_records.extend(outcome.removed);
        report.redirected.extend(outcome.redirected);
        if let Some(ahead) = outcome.clock_ahead {
            if report.clock_ahead.as_ref().is_none_or(|(_, millis)| ahead.1 > *millis) {
                report.clock_ahead = Some(ahead);
            }
        }
    }

    fn merge(&self, document: &Document, seen: Option<(&str, u32, u64, Option<u64>)>, report: &mut Report) -> Result<(), SyncError> {
        let outcome = self.store.merge(&document.entities, &self.resolver, self.now, seen)?;
        report.files_read += 1;
        self.note(outcome, report);
        Ok(())
    }

    /// Opens a listed file: the document, None when it's newer, damaged
    /// or gone (told apart by `read_file`).
    async fn open_document(&self, device: &str, name: FileName, listed: &Listed, report: &mut Report) -> Result<Option<Document>, SyncError> {
        match self.fetch(device, name, listed).await? {
            Ok(document) => Ok(Some(document)),
            Err(Read::Newer) => {
                report.newer = true;
                Ok(None)
            }
            Err(_) => Ok(None),
        }
    }

    async fn fetch(&self, device: &str, name: FileName, listed: &Listed) -> Result<Result<Document, Read>, SyncError> {
        let file_type = name.file_type();
        if listed.size as u64 > file_type.max_file() as u64 {
            return Ok(Err(Read::Bad));
        }
        let Some((bytes, _)) = self.remote.get(&listed.key, file_type.max_file() as u64).await? else {
            return Ok(Err(Read::Missing));
        };
        let path = format::path(&self.sync_id(), device, &name.name());
        let opened = match crypto::open(&self.key, &path, &bytes, Some((file_type, name.epoch().unwrap_or_default()))) {
            Ok(opened) => opened,
            Err(OpenError::Newer) => return Ok(Err(Read::Newer)),
            Err(OpenError::Damaged | OpenError::NotAktar) => {
                log::warn!("History sync: {path} couldn't be opened");
                return Ok(Err(Read::Bad));
            }
        };
        match Document::parse(&opened.json, device, name) {
            Ok(document) => Ok(Ok(document)),
            Err(DocumentError::Newer) => Ok(Err(Read::Newer)),
            Err(DocumentError::Damaged) => Ok(Err(Read::Bad)),
        }
    }

    async fn read_device_info(&self, device: &str, folder: &Folder, epoch: u32) -> Result<(), SyncError> {
        let Some(listed) = folder.device_file() else { return Ok(()) };
        let known = self.store.devices().into_iter().find(|known| known.id == device);
        let already = self.state().device_files_read.get(device).copied();
        if known.as_ref().is_some_and(|known| !known.name.is_empty()) && already.is_some() && already >= listed.last_modified {
            return Ok(());
        }
        let Some((bytes, _)) = self.remote.get(&listed.key, crypto::MAX_DEVICE_FILE as u64).await? else { return Ok(()) };
        let path = format::path(&self.sync_id(), device, "device.aks");
        let Ok(opened) = crypto::open(&self.key, &path, &bytes, Some((FileType::Device, epoch))) else { return Ok(()) };
        let Ok(info) = DeviceInfo::parse(&opened.json) else { return Ok(()) };
        let mut entry = known.unwrap_or_else(|| Device { id: device.to_string(), ..Device::default() });
        entry.name = info.name;
        entry.platform = info.platform;
        entry.app = info.app;
        entry.left = info.left;
        self.store.save_device(&entry);
        self.store.update_state(|state| {
            state.device_files_read.insert(device.to_string(), listed.last_modified.unwrap_or_default());
        });
        Ok(())
    }

    /// Reads a device's files after `seen`: its segments, or its newest
    /// snapshot first when the next one isn't there (compacted away) or
    /// nothing was read from it yet.
    async fn read_device(&self, device: &str, folder: &Folder, epoch: u32, seen: Option<u64>, report: &mut Report) -> Result<(), SyncError> {
        let segments = folder.segments(epoch);
        let snapshot = folder.newest_snapshot(epoch).map(|(seq, listed)| (seq, listed.clone()));
        let mut position = seen;
        let first_needed = segments.iter().find(|(seq, _)| position.is_none_or(|position| *seq > position)).map(|(seq, _)| *seq);
        let gap = match (position, first_needed) {
            (None, _) => true,
            (Some(position), Some(first)) => first != position + 1,
            (Some(position), None) => snapshot.as_ref().is_some_and(|(seq, _)| *seq > position),
        };
        let mut snapshot_read = false;
        if gap {
            if let Some((seq, listed)) = snapshot.as_ref().filter(|(seq, _)| position.is_none_or(|position| *seq > position)) {
                match self.fetch(device, FileName::Snapshot { epoch, seq: *seq }, listed).await? {
                    Ok(document) => {
                        self.merge(&document, Some((device, epoch, *seq, Some(*seq))), report)?;
                        position = Some(*seq);
                        snapshot_read = true;
                    }
                    Err(Read::Newer) => {
                        report.newer = true;
                        return Ok(());
                    }
                    Err(_) => {}
                }
            }
        }
        // A few are fetched at once and merged in order: a device that was
        // away for a while has many small ones to read.
        let after = position;
        let unread = segments.iter().enumerate().filter(|(_, (seq, _))| after.is_none_or(|after| *seq > after));
        let fetches: Vec<_> = unread.map(|(index, (seq, listed))| async move { (index, seq, self.fetch(device, FileName::Segment { epoch, seq: *seq }, listed).await) }).collect();
        let mut fetched = futures_util::stream::iter(fetches).buffered(READ_AHEAD);
        while let Some((index, seq, document)) = fetched.next().await {
            // A snapshot read in the meantime covers it.
            if position.is_some_and(|position| *seq <= position) {
                continue;
            }
            let listed = segments[index].1;
            match document? {
                Ok(document) => {
                    self.merge(&document, Some((device, epoch, *seq, None)), report)?;
                    position = Some(*seq);
                }
                Err(Read::Newer) => {
                    // Never skipped: the rest waits for an update here.
                    report.newer = true;
                    return Ok(());
                }
                Err(Read::Missing) => {
                    // Compacted away between the listing and the read.
                    continue;
                }
                Err(Read::Bad) => {
                    let later = index + 1 < segments.len() || snapshot.as_ref().is_some_and(|(snapshot, _)| snapshot > seq);
                    let old = listed.last_modified.is_some_and(|at| self.now - at > DAMAGED_GRACE);
                    if !(later && old) {
                        // Not ready yet, or the newest: tried again next time.
                        return Ok(());
                    }
                    if let Some((snapshot_seq, snapshot_listed)) = snapshot.as_ref().filter(|(snapshot, _)| snapshot >= seq && !snapshot_read) {
                        if let Ok(document) = self.fetch(device, FileName::Snapshot { epoch, seq: *snapshot_seq }, snapshot_listed).await? {
                            self.merge(&document, Some((device, epoch, *snapshot_seq, Some(*snapshot_seq))), report)?;
                            position = Some(*snapshot_seq);
                            snapshot_read = true;
                            continue;
                        }
                    }
                    log::warn!("History sync: skipped {device}'s segment {seq}, which couldn't be read");
                    self.store.set_seen(device, epoch, *seq, None);
                    self.store.update_state(|state| {
                        state.damaged.insert(device.to_string(), *seq);
                    });
                    position = Some(*seq);
                }
            }
        }
        Ok(())
    }

    // MARK: - Writing

    /// Writes one sealed file of this device's, remembering its name until
    /// it's there so a retry isn't taken for a clone.
    async fn write(&self, name: FileName, json: &[u8], epoch: u32) -> Result<(), SyncError> {
        let sync_id = self.sync_id();
        let path = format::path(&sync_id, &self.device_id(), &name.name());
        let sealed = crypto::seal(&self.key, &path, name.file_type(), epoch, json);
        if matches!(name, FileName::Segment { .. }) {
            self.store.update_state(|state| state.pending = Some(name.name()));
        }
        self.remote.put(&format::key_of(&path), sealed).await?;
        Ok(())
    }

    async fn write_segments(&self, epoch: u32, report: &mut Report) -> Result<(), SyncError> {
        let dirty = self.store.dirty();
        if dirty.is_empty() {
            return Ok(());
        }
        let mut batches = vec![dirty];
        while let Some(batch) = batches.pop() {
            let seq = self.state().next_seq;
            let document = Document {
                snapshot: false,
                device: self.device_id(),
                seq,
                epoch,
                at: self.now,
                covers: BTreeMap::new(),
                entities: batch.clone(),
            };
            let json = document.to_json();
            if json.len() > crypto::MAX_SEGMENT_PLAINTEXT && batch.len() > 1 {
                // Too big for one segment: in two, in order.
                let mut first = batch;
                let second = first.split_off(first.len() / 2);
                batches.push(second);
                batches.push(first);
                continue;
            }
            self.write(FileName::Segment { epoch, seq }, &json, epoch).await?;
            self.store.update_state(|state| {
                state.next_seq = seq + 1;
                state.pending = None;
                state.segments_since_snapshot += 1;
                state.wrote_since_snapshot = true;
            });
            self.store.written(&batch);
            report.segments_written += 1;
        }
        Ok(())
    }

    /// A full snapshot, then compaction: the previous snapshot goes, own
    /// covered segments older than 14 days go, and folders of devices
    /// that left or were removed go once this snapshot covers them.
    async fn write_snapshot(&self, folders: &BTreeMap<String, Folder>, epoch: u32, report: &mut Report) -> Result<(), SyncError> {
        let state = self.state();
        let me = self.device_id();
        let seq = state.next_seq.saturating_sub(1);
        let entities = self.store.all_entities();
        let mut covers: BTreeMap<String, u64> = self.store.seen(epoch).into_iter().map(|(device, (seq, _))| (device, seq)).collect();
        covers.insert(me.clone(), seq);
        let document = Document { snapshot: true, device: me.clone(), seq, epoch, at: self.now, covers: covers.clone(), entities: entities.clone() };
        let name = FileName::Snapshot { epoch, seq };
        self.write(name, &document.to_json(), epoch).await?;
        self.store.written(&entities);
        self.store.update_state(|state| {
            state.snapshot_seq = Some(seq);
            state.snapshot_at = Some(self.now);
            state.segments_since_snapshot = 0;
            state.wrote_since_snapshot = false;
            state.needs_snapshot = false;
        });
        report.snapshot_written = true;

        let sync_id = self.sync_id();
        let mut doomed = Vec::new();
        if let Some(own) = folders.get(&me) {
            for (file, listed) in &own.files {
                let old_epoch = file.epoch().is_some_and(|file_epoch| file_epoch < epoch);
                let delete = match file {
                    FileName::Snapshot { .. } => *file != name,
                    FileName::Segment { epoch: file_epoch, seq: file_seq } => {
                        old_epoch || (*file_epoch == epoch && *file_seq <= seq && listed.last_modified.is_some_and(|at| self.now - at > SEGMENT_KEEP))
                    }
                    FileName::Device => false,
                };
                if delete {
                    doomed.push(listed.key.clone());
                }
            }
        }
        let removed = self.store.removed_devices();
        let left: Vec<String> = self.store.devices().into_iter().filter(|device| device.left).map(|device| device.id).collect();
        for (device, folder) in folders {
            if *device == me {
                continue;
            }
            let last = folder.segments(epoch).last().map(|(seq, _)| *seq).unwrap_or(0);
            let covered = covers.get(device).copied().unwrap_or(0) >= last;
            let gone = (removed.contains_key(device) || left.contains(device)) && covered;
            let abandoned = folder.segments(epoch).is_empty() && folder.newest_snapshot(epoch).is_none() && folder.newest.is_some_and(|at| self.now - at > ABANDONED);
            if gone || abandoned {
                doomed.extend(folder.files.iter().map(|(_, listed)| listed.key.clone()));
            }
        }
        if !doomed.is_empty() {
            if let Err(error) = self.remote.delete_many(&doomed).await {
                log::warn!("History sync: couldn't clean up {} files in {sync_id}: {error}", doomed.len());
            }
        }
        Ok(())
    }

    /// `device.aks`, when its contents changed, once a day, or `force`.
    pub async fn write_device_info(&self, epoch: u32, left: bool) -> Result<(), SyncError> {
        let signature = format!("{}|{}|{left}|{epoch}", self.me.name, self.me.app);
        let state = self.state();
        let due = left || state.device_written.as_deref() != Some(signature.as_str()) || state.device_written_at.is_none_or(|at| self.now - at >= DEVICE_INTERVAL);
        if !due {
            return Ok(());
        }
        let info = DeviceInfo { name: self.me.name.clone(), platform: format::PLATFORM.into(), app: self.me.app.clone(), at: self.now, left };
        self.write(FileName::Device, &info.to_json(), epoch).await?;
        let me = self.device_id();
        self.store.save_device(&Device {
            id: me,
            name: info.name,
            platform: info.platform,
            app: info.app,
            last_seen: Some(self.now),
            left,
            removed: false,
        });
        self.store.update_state(|state| {
            state.device_written = Some(signature);
            state.device_written_at = Some(self.now);
        });
        Ok(())
    }

    /// WebDAV temporary files left in this device's folder by a write that
    /// was cut short.
    async fn clean_up_temporary(&self, listing: &[Listed]) {
        let prefix = format!("{}{}/", format::group_prefix(&self.sync_id()), self.device_id());
        let stale: Vec<String> = listing
            .iter()
            .filter(|listed| {
                let Some(name) = listed.key.strip_prefix(&prefix) else { return false };
                name.starts_with('.') && name.contains(".tmp-") && listed.last_modified.is_some_and(|at| self.now - at > DAMAGED_GRACE)
            })
            .map(|listed| listed.key.clone())
            .collect();
        if !stale.is_empty() {
            let _ = self.remote.delete_many(&stale).await;
        }
    }

    // MARK: - Managing

    /// Change Passphrase, once everything was read (`run`) and the current
    /// passphrase was checked: new salt, epoch + 1, a full snapshot and
    /// `device.aks` in it, `sync.json` written and read back, then every
    /// file of an older epoch deleted. `new_key` is for `new_epoch`.
    pub async fn change_passphrase(&mut self, new_key: Key, salt: &[u8], iterations: u32) -> Result<u32, SyncError> {
        let header = self.read_header().await?.ok_or(SyncError::Missing)?;
        let sync_id = self.sync_id();
        if header.id != sync_id {
            return Err(self.pause(Pause::Reset));
        }
        let epoch = header.epoch + 1;
        self.key = new_key;
        self.store.update_state(|state| {
            state.epoch = epoch;
            state.needs_snapshot = true;
            state.device_written = None;
        });
        let listing = self.remote.list(&format::group_prefix(&sync_id)).await?;
        let mut report = Report::default();
        self.write_snapshot(&BTreeMap::new(), epoch, &mut report).await?;
        self.write_device_info(epoch, false).await?;
        let written = Header { epoch, salt: salt.to_vec(), iterations, check: crypto::check_value(&self.key, &sync_id, epoch), changed_at: self.now, ..header };
        self.remote.put(format::HEADER_KEY, written.to_json()).await?;
        tokio::time::sleep(self.remote.settle()).await;
        let back = self.read_header().await?;
        if back.as_ref() != Some(&written) {
            // Another device changed it at the same moment and won.
            return Err(self.pause(Pause::PassphraseChanged { by: None }));
        }
        let old: Vec<String> = listing
            .iter()
            .filter(|listed| format::parse_listed(&sync_id, &listed.key).and_then(|(_, name)| name.epoch()).is_some_and(|file_epoch| file_epoch < epoch))
            .map(|listed| listed.key.clone())
            .collect();
        if let Err(error) = self.remote.delete_many(&old).await {
            log::warn!("History sync: couldn't delete the old epoch's files: {error}");
        }
        Ok(epoch)
    }

    /// Remove a device from the group: a `device` tombstone, written with
    /// this device's next segment.
    pub fn remove_device(&self, device: &str) -> Result<(), SyncError> {
        self.store.local_part("device", device, DELETED, Some(json!({})), self.now)?;
        self.store.save_device(&Device { id: device.to_string(), removed: true, ..self.store.devices().into_iter().find(|known| known.id == device).unwrap_or_default() });
        Ok(())
    }

    /// Turn Off here: `device.aks` says so (best effort); the group's
    /// data is forgotten here, the history stays.
    pub async fn leave(&self) {
        let epoch = self.state().epoch;
        if let Err(error) = self.write_device_info(epoch, true).await {
            log::warn!("History sync: couldn't say this device left: {error:?}");
        }
        self.store.forget();
    }

    /// Delete Sync Data: everything under `.aktar/sync/`, for good (never
    /// through the trash), then off here.
    pub async fn reset(&self) -> Result<(), SyncError> {
        let keys: Vec<String> = self.remote.list(format::ROOT).await?.into_iter().map(|listed| listed.key).collect();
        // sync.json last, so a device reading in between sees a group
        // whose files go rather than none.
        let (header, rest): (Vec<String>, Vec<String>) = keys.into_iter().partition(|key| key == format::HEADER_KEY);
        self.remote.delete_many(&rest).await?;
        self.remote.delete_many(&header).await?;
        if self.read_header().await?.is_some() {
            self.remote.delete(format::HEADER_KEY).await?;
        }
        self.store.forget();
        Ok(())
    }
}
