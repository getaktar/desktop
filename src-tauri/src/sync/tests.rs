//! Two (or three) devices in one process, each with its own history
//! database, syncing through storage in memory or a folder on disk
//! (docs/history-sync.md, "Testing").

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection};
use serde_json::Value;

use super::crypto::{self, Key};
use super::engine::{Engine, Me, Report, SyncError};
use super::format::{self, FileName};
use super::remote::{MemoryRemote, Remote};
use super::store::{LocalDestination, Pause, Resolver, SyncStore};
use crate::history::History;
use crate::library::store::{GroupKind, LibraryStore};

const A: &str = "AAAAAAAA-0000-4000-8000-000000000001";
const B: &str = "BBBBBBBB-0000-4000-8000-000000000002";
const C: &str = "CCCCCCCC-0000-4000-8000-000000000003";
const SYNC_ID: &str = "Q2v8Zr4NkT6pWm1XyB7cHd";
const KEY: Key = [42u8; 32];
const T0: i64 = 1_796_000_000_000;

struct Device {
    connection: Arc<Mutex<Connection>>,
    store: SyncStore,
    history: History,
    library: LibraryStore,
    locals: Vec<LocalDestination>,
    name: &'static str,
}

impl Device {
    fn new(name: &'static str) -> Self {
        let connection = Connection::open_in_memory().unwrap();
        crate::history::prepare_for_tests(&connection);
        Self::on(Arc::new(Mutex::new(connection)), name)
    }

    fn on(connection: Arc<Mutex<Connection>>, name: &'static str) -> Self {
        Device {
            store: SyncStore::new(connection.clone()),
            history: History::for_tests(connection.clone()),
            library: LibraryStore::new(connection.clone()),
            locals: vec![LocalDestination { id: "D1".into(), fingerprint: "s3|r2|images".into(), name: "R2".into(), kind: "s3".into(), is_default: true }],
            connection,
            name,
        }
    }

    fn engine<'a, R: Remote>(&'a self, remote: &'a R, key: Key, now: i64) -> Engine<'a, R> {
        let resolver = Resolver { locals: self.locals.clone(), directory: self.store.directory() };
        Engine { store: &self.store, remote, key, resolver, me: Me { name: self.name.into(), app: "0.22.0".into() }, now }
    }

    async fn sync<R: Remote>(&self, remote: &R, now: i64) -> Result<Report, SyncError> {
        self.engine(remote, KEY, now).run().await
    }

    fn upload(&self, id: &str, key: &str) {
        self.upload_to(id, "D1", key);
    }

    fn upload_to(&self, id: &str, destination: &str, key: &str) {
        self.connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO uploads (id, local_filename, object_key, public_url, destination_id, destination_name, mime_type, byte_size, created_at)
                 VALUES (?1, ?3, ?3, 'https://img.example.com/' || ?3, ?2, 'R2', 'image/png', 5, 1000)",
                params![id, destination, key],
            )
            .unwrap();
    }

    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.history.all().into_iter().map(|record| record.id).collect();
        ids.sort();
        ids
    }
}

async fn create(device: &Device, remote: &MemoryRemote, now: i64) {
    let mut engine = device.engine(remote, KEY, now);
    engine.create("D1", SYNC_ID, &[1; 16], 100_000, A).await.unwrap();
    engine.run().await.unwrap();
}

async fn join(device: &Device, remote: &MemoryRemote, id: &str, now: i64) -> Report {
    let mut engine = device.engine(remote, KEY, now);
    let header = engine.read_header().await.unwrap().unwrap();
    engine.join("D1", &header, id).unwrap();
    engine.run().await.unwrap()
}

fn own_files(remote: &MemoryRemote, device: &str) -> Vec<FileName> {
    remote.keys().iter().filter_map(|key| format::parse_listed(SYNC_ID, key)).filter(|(owner, _)| owner == device).map(|(_, name)| name).collect()
}

#[tokio::test]
async fn an_upload_on_one_device_appears_on_the_other() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("Mert's PC"), Device::new("Laptop"));
    a.upload("R1", "2026/a.png");
    create(&a, &remote, T0).await;
    let report = join(&b, &remote, B, T0 + 1_000).await;
    assert!(report.changed);
    assert_eq!(b.ids(), vec!["R1".to_string()]);
    let record = b.history.get("R1").unwrap();
    assert_eq!(record.public_url, "https://img.example.com/2026/a.png");
    // A's own files: a snapshot (first sync) and device.aks; B's too.
    assert!(own_files(&remote, A).iter().any(|name| matches!(name, FileName::Snapshot { .. })));
    assert!(own_files(&remote, B).contains(&FileName::Device));
    // B's devices list knows A's name.
    assert!(b.store.devices().iter().any(|device| device.id == A && device.name == "Mert's PC"));

    // A new upload on B reaches A in a segment.
    b.upload("R2", "2026/b.png");
    let wrote = b.sync(&remote, T0 + 2_000).await.unwrap();
    assert_eq!(wrote.segments_written, 1);
    a.sync(&remote, T0 + 3_000).await.unwrap();
    assert_eq!(a.ids(), vec!["R1".to_string(), "R2".to_string()]);
    // Origin: B made R2.
    assert_eq!(a.store.origins().get("R2").map(String::as_str), Some(B));
    assert_eq!(a.store.origins().get("R1"), None);
    // An idle sync writes nothing and reads nothing new.
    let before = remote.requests.load(Ordering::SeqCst);
    let idle = a.sync(&remote, T0 + 4_000).await.unwrap();
    assert_eq!((idle.files_read, idle.segments_written), (0, 0));
    assert_eq!(remote.requests.load(Ordering::SeqCst) - before, 2, "an idle sync is the header and one listing");
}

#[tokio::test]
async fn library_edits_merge_per_part() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0 + 1_000).await;

    // A tag on A, a note on B: both kept.
    let tag = a.library.create(GroupKind::Tag, "Bug", None, T0 + 2_000).unwrap();
    a.library.add_members(GroupKind::Tag, &tag.id, &["R1".into()], T0 + 2_000).unwrap();
    b.library.set_note("R1", "from B", T0 + 2_100).unwrap();
    a.sync(&remote, T0 + 3_000).await.unwrap();
    b.sync(&remote, T0 + 3_100).await.unwrap();
    a.sync(&remote, T0 + 3_200).await.unwrap();
    for device in [&a, &b] {
        let record = device.history.get("R1").unwrap();
        assert_eq!(record.note.as_deref(), Some("from B"), "{}", device.name);
        assert_eq!(record.tag_ids, vec![tag.id.clone()], "{}", device.name);
    }

    // The same part on both: the later edit wins.
    a.library.set_note("R1", "A's", T0 + 4_000).unwrap();
    b.library.set_note("R1", "B's, later", T0 + 5_000).unwrap();
    a.sync(&remote, T0 + 6_000).await.unwrap();
    b.sync(&remote, T0 + 6_100).await.unwrap();
    a.sync(&remote, T0 + 6_200).await.unwrap();
    assert_eq!(a.history.get("R1").unwrap().note.as_deref(), Some("B's, later"));
    assert_eq!(b.history.get("R1").unwrap().note.as_deref(), Some("B's, later"));

    // Delete on A against a later edit on B: deleted.
    a.connection.lock().unwrap().execute("DELETE FROM uploads WHERE id = 'R1'", []).unwrap();
    b.library.set_starred(&["R1".into()], true, T0 + 9_000).unwrap();
    a.sync(&remote, T0 + 7_000).await.unwrap();
    b.sync(&remote, T0 + 9_500).await.unwrap();
    a.sync(&remote, T0 + 9_600).await.unwrap();
    assert!(a.ids().is_empty());
    assert!(b.ids().is_empty());
}

#[tokio::test]
async fn a_wrong_passphrase_is_told_apart() {
    let remote = MemoryRemote::default();
    let a = Device::new("A");
    create(&a, &remote, T0).await;
    let b = Device::new("B");
    let mut engine = b.engine(&remote, [7u8; 32], T0);
    let header = engine.read_header().await.unwrap().unwrap();
    assert_eq!(engine.join("D1", &header, B), Err(SyncError::WrongPassphrase));
    assert!(!b.store.state().enabled);
    // The passphrase gives the key through the header's salt and iterations.
    let master = crypto::master_key("correct horse battery staple", &header.salt, header.iterations);
    assert!(!crypto::key_matches(&crypto::data_key(&master, &header.id), &header.id, header.epoch, &header.check));
}

#[tokio::test]
async fn starting_twice_joins_instead() {
    let remote = MemoryRemote { conditional: true, ..Default::default() };
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    let mut engine = b.engine(&remote, KEY, T0);
    assert_eq!(engine.create("D1", "OTHER", &[2; 16], 100_000, B).await, Err(SyncError::Exists));
    // Without conditional writes: checked first.
    let plain = MemoryRemote { files: remote.files.clone(), ..Default::default() };
    let mut engine = b.engine(&plain, KEY, T0);
    assert_eq!(engine.create("D1", "OTHER", &[2; 16], 100_000, B).await, Err(SyncError::Exists));
}

#[tokio::test]
async fn offline_edits_on_both_meet_when_back() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0 + 1_000).await;
    remote.offline.store(true, Ordering::SeqCst);
    a.upload("RA", "a.png");
    b.upload("RB", "b.png");
    assert!(matches!(a.sync(&remote, T0 + 2_000).await, Err(SyncError::Remote(_))));
    assert!(matches!(b.sync(&remote, T0 + 2_000).await, Err(SyncError::Remote(_))));
    remote.offline.store(false, Ordering::SeqCst);
    a.sync(&remote, T0 + 3_000).await.unwrap();
    b.sync(&remote, T0 + 3_100).await.unwrap();
    a.sync(&remote, T0 + 3_200).await.unwrap();
    assert_eq!(a.ids(), vec!["RA".to_string(), "RB".to_string()]);
    assert_eq!(b.ids(), a.ids());
}

#[tokio::test]
async fn clock_skew_is_warned_about_and_the_hybrid_clock_keeps_order() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    // B's clock is two days ahead.
    let ahead = T0 + 2 * 86_400_000;
    b.library.set_note("R1", "from the future", ahead).unwrap();
    b.sync(&remote, ahead).await.unwrap();
    let report = a.sync(&remote, T0 + 1_000).await.unwrap();
    let (device, millis) = report.clock_ahead.unwrap();
    assert_eq!(device, B);
    assert!(millis > 40 * 3_600_000);
    assert_eq!(a.history.get("R1").unwrap().note.as_deref(), Some("from the future"));
    // A's own later edit doesn't jump its clock two days: it loses to
    // B's stamp until B's clock is fixed, as the warning says.
    a.library.set_note("R1", "A, a minute later", T0 + 60_000).unwrap();
    a.sync(&remote, T0 + 61_000).await.unwrap();
    assert!(a.store.state().last_u < T0 + 3_700_000);
    assert_eq!(a.history.get("R1").unwrap().note.as_deref(), Some("from the future"));

    // A clock a little behind: an edit made after seeing another device's
    // is ordered after it all the same.
    let (c, d) = (Device::new("C"), Device::new("D"));
    let remote = MemoryRemote::default();
    c.upload("R1", "a.png");
    create(&c, &remote, T0).await;
    join(&d, &remote, B, T0).await;
    c.library.set_note("R1", "C at T0+50s", T0 + 50_000).unwrap();
    c.sync(&remote, T0 + 50_000).await.unwrap();
    // D is 40 seconds behind: its "now" is T0+20s when it edits after.
    d.sync(&remote, T0 + 10_000).await.unwrap();
    d.library.set_note("R1", "D after seeing C", T0 + 20_000).unwrap();
    d.sync(&remote, T0 + 20_000).await.unwrap();
    c.sync(&remote, T0 + 60_000).await.unwrap();
    assert_eq!(c.history.get("R1").unwrap().note.as_deref(), Some("D after seeing C"));
}

#[tokio::test]
async fn interrupted_and_damaged_writes() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    let next = a.store.state().next_seq;

    // Killed during a PUT: half a file is there; the retry writes the
    // same seq with a new nonce, and isn't taken for a clone.
    a.upload("R1", "a.png");
    remote.set_now(T0 + 1_000);
    remote.cut_next_put.store(true, Ordering::SeqCst);
    assert!(a.sync(&remote, T0 + 1_000).await.is_err());
    assert_eq!(a.store.state().next_seq, next);
    // B sees the half file: not ready yet, nothing advanced.
    b.sync(&remote, T0 + 1_500).await.unwrap();
    assert!(b.ids().is_empty());
    let report = a.sync(&remote, T0 + 2_000).await.unwrap();
    assert!(!report.cloned);
    assert_eq!(a.store.state().next_seq, next + 1);
    b.sync(&remote, T0 + 2_500).await.unwrap();
    assert_eq!(b.ids(), vec!["R1".to_string()]);

    // A bit-flipped segment, then a good one after it.
    a.upload("R2", "b.png");
    remote.set_now(T0 + 3_000);
    a.sync(&remote, T0 + 3_000).await.unwrap();
    let flipped_key = format::key_of(&format::path(SYNC_ID, A, &FileName::Segment { epoch: 1, seq: next + 1 }.name()));
    let mut bytes = remote.read_raw(&flipped_key).unwrap();
    bytes[40] ^= 1;
    remote.write_raw(&flipped_key, bytes, T0 + 3_000);
    a.upload("R3", "c.png");
    a.sync(&remote, T0 + 4_000).await.unwrap();
    // Within the hour: B waits for it.
    b.sync(&remote, T0 + 5_000).await.unwrap();
    assert_eq!(b.ids(), vec!["R1".to_string()]);
    assert!(b.store.state().damaged.is_empty());
    // Over an hour old, with a later file that opens: skipped, the gap
    // logged and shown.
    b.sync(&remote, T0 + 2 * 3_600_000).await.unwrap();
    assert_eq!(b.ids(), vec!["R1".to_string(), "R3".to_string()]);
    assert_eq!(b.store.state().damaged.get(A), Some(&(next + 1)));
    // Once A writes a snapshot that covers it, B has everything and the
    // notice goes.
    a.store.update_state(|state| state.needs_snapshot = true);
    a.sync(&remote, T0 + 2 * 3_600_000 + 1).await.unwrap();
    b.store.set_seen(A, 1, 0, None);
    b.store.update_state(|state| state.first_sync_done = true);
    let connection = b.connection.clone();
    connection.lock().unwrap().execute("DELETE FROM sync_seen", []).unwrap();
    b.sync(&remote, T0 + 2 * 3_600_000 + 2).await.unwrap();
    assert_eq!(b.ids(), vec!["R1".to_string(), "R2".to_string(), "R3".to_string()]);
    assert!(b.store.state().damaged.is_empty());

    // A truncated file and a WebDAV temporary file left behind.
    let truncated = format::key_of(&format::path(SYNC_ID, A, &FileName::Segment { epoch: 1, seq: 9_999 }.name()));
    remote.write_raw(&truncated, vec![0x41, 0x4B, 0x53], T0);
    let temporary = format::key_of(&format::path(SYNC_ID, B, ".s-1-0000000005.aks.tmp-abcdefgh"));
    remote.write_raw(&temporary, vec![1, 2, 3], T0);
    b.sync(&remote, T0 + 3 * 3_600_000).await.unwrap();
    assert!(remote.read_raw(&temporary).is_none(), "the stale temporary file is cleaned up");
}

#[tokio::test]
async fn compaction_and_catching_up_through_the_snapshot() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    // 205 segments, one upload each.
    for index in 0..205 {
        a.upload(&format!("R{index:03}"), &format!("{index}.png"));
        remote.set_now(T0 + index);
        a.sync(&remote, T0 + index).await.unwrap();
    }
    let state = a.store.state();
    assert!(state.snapshot_seq.unwrap() >= 200, "a snapshot after 200 segments");
    assert!(state.segments_since_snapshot < 10);
    // Fifteen days later, the next snapshot deletes the covered segments.
    a.upload("LATE", "late.png");
    a.store.update_state(|state| state.needs_snapshot = true);
    a.sync(&remote, T0 + 15 * 86_400_000).await.unwrap();
    let segments = own_files(&remote, A).into_iter().filter(|name| matches!(name, FileName::Segment { .. })).count();
    assert_eq!(segments, 0);
    let snapshots = own_files(&remote, A).into_iter().filter(|name| matches!(name, FileName::Snapshot { .. })).count();
    assert_eq!(snapshots, 1, "the previous snapshot is gone");
    // B never read them: it catches up through the snapshot.
    let report = b.sync(&remote, T0 + 15 * 86_400_000 + 1).await.unwrap();
    assert_eq!(report.files_read, 1);
    assert_eq!(b.ids().len(), 206);

    // Own snapshot deleted by hand: written again.
    let snapshot = remote.keys().into_iter().find(|key| key.contains(&format!("{A}/snap-"))).unwrap();
    remote.files.lock().unwrap().remove(&snapshot);
    let report = a.sync(&remote, T0 + 15 * 86_400_000 + 2).await.unwrap();
    assert!(report.snapshot_written);
    assert!(own_files(&remote, A).iter().any(|name| matches!(name, FileName::Snapshot { .. })));
}

#[tokio::test]
async fn a_passphrase_change_while_the_other_device_is_offline() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    b.upload("RB", "b.png");
    b.sync(&remote, T0 + 1_000).await.unwrap();
    a.sync(&remote, T0 + 1_500).await.unwrap();

    let new_key = [43u8; 32];
    let mut engine = a.engine(&remote, KEY, T0 + 2_000);
    let epoch = engine.change_passphrase(new_key, &[9; 16], 100_000).await.unwrap();
    assert_eq!(epoch, 2);
    // Every file of epoch 1 is gone.
    assert!(remote.keys().iter().filter_map(|key| format::parse_listed(SYNC_ID, key)).all(|(_, name)| name.epoch().is_none_or(|epoch| epoch == 2)));

    // B: an edit made meanwhile, then it sees the change.
    b.upload("RB2", "c.png");
    let result = b.sync(&remote, T0 + 3_000).await;
    assert!(matches!(result, Err(SyncError::Paused(Pause::PassphraseChanged { by: Some(_) }))), "{result:?}");
    // Paused until the new passphrase: nothing written meanwhile.
    assert!(matches!(b.sync(&remote, T0 + 3_100).await, Err(SyncError::Paused(_))));
    // Rejoin with the new key: a full snapshot in the new epoch carries
    // what B did in between.
    let engine = b.engine(&remote, new_key, T0 + 4_000);
    let header = engine.read_header().await.unwrap().unwrap();
    assert_eq!(b.engine(&remote, KEY, T0).rejoin(&header), Err(SyncError::WrongPassphrase));
    engine.rejoin(&header).unwrap();
    b.engine(&remote, new_key, T0 + 4_000).run().await.unwrap();
    a.engine(&remote, new_key, T0 + 5_000).run().await.unwrap();
    assert_eq!(a.ids(), vec!["R1".to_string(), "RB".to_string(), "RB2".to_string()]);
    assert_eq!(b.ids(), a.ids());
}

#[tokio::test]
async fn simultaneous_passphrase_changes_leave_one_winner() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    let mut engine = a.engine(&remote, KEY, T0 + 1_000);
    engine.change_passphrase([50; 32], &[5; 16], 100_000).await.unwrap();
    // B changes too, from the old epoch: it reads the header A wrote and
    // goes to epoch 3; A then finds the passphrase changed.
    let mut engine = b.engine(&remote, KEY, T0 + 1_001);
    let epoch = engine.change_passphrase([51; 32], &[6; 16], 100_000).await.unwrap();
    assert_eq!(epoch, 3);
    let result = a.engine(&remote, [50; 32], T0 + 2_000).run().await;
    assert!(matches!(result, Err(SyncError::Paused(Pause::PassphraseChanged { .. }))));
}

#[tokio::test]
async fn removing_a_device_turns_sync_off_there() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    let engine = a.engine(&remote, KEY, T0 + 1_000);
    engine.remove_device(B).unwrap();
    a.sync(&remote, T0 + 1_000).await.unwrap();
    let result = b.sync(&remote, T0 + 2_000).await;
    assert!(matches!(result, Err(SyncError::Paused(Pause::Removed { by: Some(ref name) })) if name == "A"), "{result:?}");
    // A's next compaction deletes B's folder.
    a.store.update_state(|state| state.needs_snapshot = true);
    a.sync(&remote, T0 + 3_000).await.unwrap();
    assert!(own_files(&remote, B).is_empty());
}

#[tokio::test]
async fn turning_off_and_resetting() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    // B leaves: its device.aks says so; its history stays.
    b.engine(&remote, KEY, T0 + 1_000).leave().await;
    assert!(!b.store.state().enabled);
    assert_eq!(b.ids(), vec!["R1".to_string()]);
    a.sync(&remote, T0 + 2_000).await.unwrap();
    assert!(a.store.devices().iter().any(|device| device.id == B && device.left));
    // A compaction that covers B removes its folder.
    a.store.update_state(|state| state.needs_snapshot = true);
    a.sync(&remote, T0 + 3_000).await.unwrap();
    assert!(own_files(&remote, B).is_empty());

    // Reset from A: everything under .aktar/sync/ goes; C (still on)
    // sees it was reset.
    let c = Device::new("C");
    join(&c, &remote, C, T0 + 4_000).await;
    a.engine(&remote, KEY, T0 + 5_000).reset().await.unwrap();
    assert!(remote.keys().iter().all(|key| !key.starts_with(format::ROOT)));
    assert!(!a.store.state().enabled);
    assert!(matches!(c.sync(&remote, T0 + 6_000).await, Err(SyncError::Paused(Pause::Reset))));
    assert_eq!(a.ids(), vec!["R1".to_string()]);
}

#[tokio::test]
async fn a_missing_header_with_this_devices_files_still_there_is_a_storage_error() {
    // A wrong endpoint or a proxy answering 404 for sync.json: B's own
    // folder is still there, so it's not a reset.
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    let header = remote.read_raw(format::HEADER_KEY).unwrap();
    remote.files.lock().unwrap().remove(format::HEADER_KEY);
    match b.sync(&remote, T0 + 1_000).await {
        Err(SyncError::Remote(error)) => assert!(error.message.contains("sync.json"), "{}", error.message),
        other => panic!("expected a storage error, got {other:?}"),
    }
    let state = b.store.state();
    assert!(state.enabled);
    assert_eq!(state.pause, None);
    assert_eq!(state.sync_id.as_deref(), Some(SYNC_ID));
    assert_eq!(state.device_id.as_deref(), Some(B));
    // Another group's header there: the same.
    let mut other: Value = serde_json::from_slice(&header).unwrap();
    other["id"] = Value::from("Zz9Zz9Zz9Zz9Zz9Zz9Zz9Z");
    remote.write_raw(format::HEADER_KEY, serde_json::to_vec(&other).unwrap(), T0);
    assert!(matches!(b.sync(&remote, T0 + 2_000).await, Err(SyncError::Remote(_))));
    assert_eq!(b.store.state().pause, None);
    // The header back: syncing carries on.
    remote.write_raw(format::HEADER_KEY, header, T0);
    b.sync(&remote, T0 + 3_000).await.unwrap();
}

#[tokio::test]
async fn a_missing_header_and_an_empty_own_folder_is_a_reset() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    let own = format!("{}{B}/", format::group_prefix(SYNC_ID));
    remote.files.lock().unwrap().retain(|key, _| key != format::HEADER_KEY && !key.starts_with(&own));
    assert!(matches!(b.sync(&remote, T0 + 1_000).await, Err(SyncError::Paused(Pause::Reset))));
    assert_eq!(b.store.state().pause, Some(Pause::Reset));
}

#[tokio::test]
async fn a_copied_data_folder_syncs_as_a_new_device() {
    let remote = MemoryRemote::default();
    let a = Device::new("A");
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    // C is a copy of A's database (a restored backup, a copied profile).
    let path = std::env::temp_dir().join(format!("aktar-sync-clone-{}.sqlite", crate::util::new_id()));
    a.connection.lock().unwrap().execute("VACUUM INTO ?1", [path.to_string_lossy()]).unwrap();
    let c = Device::on(Arc::new(Mutex::new(Connection::open(&path).unwrap())), "C");
    // A writes on; then C, still thinking it's A, finds A's newer segment.
    a.upload("R2", "b.png");
    a.sync(&remote, T0 + 1_000).await.unwrap();
    c.upload("R3", "c.png");
    let report = c.sync(&remote, T0 + 2_000).await.unwrap();
    assert!(report.cloned);
    let new_id = c.store.state().device_id.unwrap();
    assert_ne!(new_id, A);
    assert!(own_files(&remote, &new_id).iter().any(|name| matches!(name, FileName::Snapshot { .. })));
    a.sync(&remote, T0 + 3_000).await.unwrap();
    assert_eq!(a.ids(), vec!["R1".to_string(), "R2".to_string(), "R3".to_string()]);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn newer_files_are_never_skipped_silently() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    // A file with "v": 2 from A, then a normal one.
    let seq = a.store.state().next_seq;
    let path = format::path(SYNC_ID, A, &FileName::Segment { epoch: 1, seq }.name());
    let json = format!(r#"{{"v":2,"type":"segment","device":"{A}","seq":{seq},"epoch":1,"at":0,"entities":{{}}}}"#);
    remote.write_raw(&format::key_of(&path), crypto::seal(&KEY, &path, crypto::FileType::Segment, 1, json.as_bytes()), T0);
    a.store.update_state(|state| state.next_seq = seq + 1);
    a.upload("R1", "a.png");
    a.sync(&remote, T0 + 1_000).await.unwrap();
    let report = b.sync(&remote, T0 + 10 * 3_600_000).await.unwrap();
    assert!(report.newer);
    assert!(b.ids().is_empty(), "nothing past the newer file is read");
    assert_eq!(b.store.seen(1).get(A).map(|(seq, _)| *seq), Some(seq - 1));
    // A version byte of 2: the same.
    let mut sealed = remote.read_raw(&format::key_of(&path)).unwrap();
    sealed[4] = 2;
    remote.write_raw(&format::key_of(&path), sealed, T0);
    assert!(b.sync(&remote, T0 + 10 * 3_600_000).await.unwrap().newer);
}

#[tokio::test]
async fn records_of_destinations_not_here_and_hand_made_twins() {
    let remote = MemoryRemote::default();
    let (a, mut b) = (Device::new("A"), Device::new("B"));
    // A has D1 and D2; B has a hand-made D9 on D1's bucket, and no D2.
    let mut a_locals = a.locals.clone();
    a_locals.push(LocalDestination { id: "D2".into(), fingerprint: "webdav|dav.example.com|".into(), name: "Dav".into(), kind: "webdav".into(), is_default: false });
    let a = Device { locals: a_locals, ..a };
    b.locals = vec![LocalDestination { id: "D9".into(), fingerprint: "s3|r2|images".into(), name: "Images".into(), kind: "s3".into(), is_default: true }];
    a.upload_to("R1", "D1", "a.png");
    a.upload_to("R2", "D2", "b.png");
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    let r1 = b.history.get("R1").unwrap();
    let r2 = b.history.get("R2").unwrap();
    assert_eq!(r1.destination_id, "D9", "matched by fingerprint");
    assert_eq!(r2.destination_id, "D2", "not on this device");
    // Adding D2 here later: the row becomes normal on the next resolve.
    b.locals.push(LocalDestination { id: "D7".into(), fingerprint: "webdav|dav.example.com|".into(), name: "Dav".into(), kind: "webdav".into(), is_default: false });
    let resolver = Resolver { locals: b.locals.clone(), directory: b.store.directory() };
    b.store.reresolve(&resolver).unwrap();
    assert_eq!(b.history.get("R2").unwrap().destination_id, "D7");
    // Nothing flaps: the sync data keeps A's ids.
    b.sync(&remote, T0 + 1_000).await.unwrap();
    let entities = b.store.all_entities();
    let file = |id: &str| entities.iter().find(|entity| entity.id == id).unwrap().parts["file"].v.clone().unwrap();
    assert_eq!(file("R1")["destinationID"], "D1");
    assert_eq!(file("R2")["destinationID"], "D2");
}

#[tokio::test]
async fn first_sync_dedupes_the_same_upload_on_two_devices() {
    let remote = MemoryRemote::default();
    let (a, mut b) = (Device::new("A"), Device::new("B"));
    b.locals = vec![LocalDestination { id: "D9".into(), fingerprint: "s3|r2|images".into(), name: "Images".into(), kind: "s3".into(), is_default: true }];
    // Both have the same file (a ShareX history import on each, say).
    a.upload_to("E2", "D1", "2026/12/a.png");
    b.upload_to("E1", "D9", "2026/12/a.png");
    b.library.set_note("E1", "theirs", T0).unwrap();
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0 + 1_000).await;
    a.sync(&remote, T0 + 2_000).await.unwrap();
    assert_eq!(a.ids(), vec!["E1".to_string()]);
    assert_eq!(b.ids(), vec!["E1".to_string()]);
    assert_eq!(a.history.get("E1").unwrap().note.as_deref(), Some("theirs"));
}

#[tokio::test]
async fn unknown_parts_and_types_survive_a_round_trip() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    // A newer app wrote a part and a type this version doesn't know.
    let seq = 900;
    let path = format::path(SYNC_ID, C, &FileName::Segment { epoch: 1, seq }.name());
    let json = format!(
        r#"{{"v":1,"type":"segment","device":"{C}","seq":{seq},"epoch":1,"at":0,"entities":{{"record":[{{"id":"R1","parts":{{"rating":{{"u":5,"d":"{C}","v":{{"stars":4}}}}}}}}],"gadget":[{{"id":"G1","parts":{{"info":{{"u":5,"d":"{C}","v":[1,2]}}}}}}]}}}}"#
    );
    remote.write_raw(&format::key_of(&path), crypto::seal(&KEY, &path, crypto::FileType::Segment, 1, json.as_bytes()), T0);
    a.sync(&remote, T0 + 1_000).await.unwrap();
    // A local edit on A, then a snapshot that B reads.
    a.library.set_note("R1", "edited", T0 + 2_000).unwrap();
    a.store.update_state(|state| state.needs_snapshot = true);
    a.sync(&remote, T0 + 3_000).await.unwrap();
    // C's folder goes away (it left long ago): only A's snapshot has it.
    remote.files.lock().unwrap().retain(|key, _| !key.contains(C));
    join(&b, &remote, B, T0 + 4_000).await;
    let entities = b.store.all_entities();
    let record = entities.iter().find(|entity| entity.id == "R1").unwrap();
    assert_eq!(record.parts["rating"].v, Some(serde_json::json!({ "stars": 4 })));
    assert!(entities.iter().any(|entity| entity.entity_type == "gadget" && entity.parts["info"].v == Some(Value::from(vec![1, 2]))));
    assert_eq!(b.history.get("R1").unwrap().note.as_deref(), Some("edited"));
}

#[tokio::test]
async fn two_devices_through_a_local_folder() {
    use crate::destinations::{DestinationConfig, ProviderPreset};
    let folder = std::env::temp_dir().join(format!("aktar-sync-folder-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).unwrap();
    let config: DestinationConfig = serde_json::from_value(serde_json::json!({
        "id": "D1", "name": "Folder", "preset": "localFolder", "endpoint": folder.to_string_lossy(), "region": "", "bucket": "",
        "publicBaseURL": "", "objectPathTemplate": "{filename}", "forcePathStyle": false
    }))
    .unwrap();
    assert_eq!(config.preset, ProviderPreset::LocalFolder);
    assert!(super::remote::eligible(&config).is_ok());
    let remote = super::remote::BackendRemote::new(crate::storage::backend(&config, &Default::default()).unwrap());
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    let mut engine = a.engine(&remote, KEY, T0);
    engine.probe().await.unwrap();
    engine.create("D1", SYNC_ID, &[1; 16], 100_000, A).await.unwrap();
    engine.run().await.unwrap();
    let mut engine = b.engine(&remote, KEY, T0);
    let header = engine.read_header().await.unwrap().unwrap();
    engine.join("D1", &header, B).unwrap();
    engine.run().await.unwrap();
    assert_eq!(b.ids(), vec!["R1".to_string()]);
    b.library.set_starred(&["R1".into()], true, T0 + 1_000).unwrap();
    b.sync(&remote, T0 + 1_000).await.unwrap();
    a.sync(&remote, T0 + 2_000).await.unwrap();
    assert!(a.history.get("R1").unwrap().starred_at.is_some());
    assert!(folder.join(".aktar/sync/sync.json").exists());
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn hides_and_protects_the_sync_folder() {
    assert!(format::is_sync_key(".aktar/sync/G/D/s-1-0000000001.aks"));
    assert!(format::is_hidden_folder(".aktar/"));
    let seen: HashMap<&str, bool> = [(".aktar/requests/", false), (".aktar/sync/", true), ("aktar/sync/", false)].into_iter().collect();
    for (folder, hidden) in seen {
        assert_eq!(format::is_sync_key(folder), hidden, "{folder}");
    }
}

/// Segments are fetched a few at once, but merged in order, and one that
/// isn't ready stops the ones after it.
#[tokio::test]
async fn segments_read_ahead_are_merged_in_order() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0).await;
    let first = a.store.state().next_seq;
    for index in 0..10 {
        a.library.set_note("R1", &format!("note {index}"), T0 + 1_000 + index).unwrap();
        a.upload(&format!("N{index}"), &format!("{index}.png"));
        remote.set_now(T0 + 1_000 + index);
        a.sync(&remote, T0 + 1_000 + index).await.unwrap();
    }
    // The seventh was cut off a moment ago.
    let key = format::key_of(&format::path(SYNC_ID, A, &FileName::Segment { epoch: 1, seq: first + 6 }.name()));
    let whole = remote.read_raw(&key).unwrap();
    remote.write_raw(&key, whole[..whole.len() / 2].to_vec(), T0 + 2_000);
    let report = b.sync(&remote, T0 + 3_000).await.unwrap();
    assert_eq!(report.files_read, 6);
    assert_eq!(b.history.get("R1").unwrap().note.as_deref(), Some("note 5"));
    assert_eq!(b.store.seen(1).get(A).map(|(seq, _)| *seq), Some(first + 5));
    remote.write_raw(&key, whole, T0 + 2_000);
    assert_eq!(b.sync(&remote, T0 + 4_000).await.unwrap().files_read, 4);
    assert_eq!(b.history.get("R1").unwrap().note.as_deref(), Some("note 9"));
    assert_eq!(b.ids(), a.ids());
}

/// An edit made between two idle syncs is written by the next one, and one
/// made while a sync waits for the storage isn't lost either.
#[tokio::test]
async fn edits_between_idle_syncs_are_written() {
    let remote = MemoryRemote::default();
    let (a, b) = (Device::new("A"), Device::new("B"));
    a.upload("R1", "a.png");
    create(&a, &remote, T0).await;
    join(&b, &remote, B, T0 + 1).await;
    for round in 0..4 {
        let now = T0 + 10_000 * (round + 1);
        // Idle runs, which leave the marker where it is.
        a.sync(&remote, now).await.unwrap();
        assert_eq!(a.sync(&remote, now + 1).await.unwrap().segments_written, 0);
        a.library.set_note("R1", &format!("round {round}"), now + 2).unwrap();
        assert_eq!(a.sync(&remote, now + 3).await.unwrap().segments_written, 1, "round {round}");
        // What came from A isn't written back by B.
        assert_eq!(b.sync(&remote, now + 4).await.unwrap().segments_written, 0);
        assert_eq!(b.history.get("R1").unwrap().note.as_deref(), Some(format!("round {round}").as_str()));
    }
    // Interrupted after collecting: the change is still waiting.
    a.library.set_starred(&["R1".into()], true, T0 + 90_000).unwrap();
    remote.cut_next_put.store(true, Ordering::SeqCst);
    assert!(a.sync(&remote, T0 + 90_001).await.is_err());
    assert_eq!(a.sync(&remote, T0 + 90_002).await.unwrap().segments_written, 1);
    b.sync(&remote, T0 + 90_003).await.unwrap();
    assert!(b.history.get("R1").unwrap().starred_at.is_some());
}
