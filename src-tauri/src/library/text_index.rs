//! Text in images (the Mac repo's docs/library.md, part 5): uploaded
//! images are read on this device and their text kept in a local index,
//! so searching "invoice 4471" finds the screenshot that shows it.
//!
//! The index is `upload_text` in history.sqlite, with an FTS5 table over
//! the folded text (`trigram`, so substrings and languages without spaces
//! match) kept in step by triggers. It's not sync data: the text of a
//! screenshot can hold secrets, so it never leaves this device (not in the
//! local API's answers, not in a transfer, not in the logs).
//!
//! The queue is the table's `pending` rows, read one image at a time by a
//! worker thread at low priority (`Indexer`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use super::fold;
use crate::core::SharedCore;
use crate::history::UploadRecord;

/// The text kept per image, cut at a line.
pub const MAX_TEXT_CHARACTERS: usize = 32_000;
/// Images larger than this aren't read.
pub const MAX_IMAGE_BYTES: i64 = 40 * 1024 * 1024;
/// The pixel limit used elsewhere (image processing).
pub const MAX_PIXELS: u64 = 100_000_000;
/// Past this, new uploads are queued to be downloaded instead of staged.
pub const MAX_STAGING_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// A failure is tried once more on the next launch, then left as failed.
const MAX_ATTEMPTS: i64 = 2;

pub fn prepare(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS upload_text (upload_id TEXT PRIMARY KEY NOT NULL, status TEXT NOT NULL,
             text TEXT, folded TEXT, engine TEXT, indexed_at INTEGER, attempts INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS upload_text_status ON upload_text (status, engine);
         CREATE VIRTUAL TABLE IF NOT EXISTS upload_text_fts USING fts5(folded,
             content='upload_text', content_rowid='rowid', tokenize='trigram');
         CREATE TRIGGER IF NOT EXISTS upload_text_ai AFTER INSERT ON upload_text BEGIN
             INSERT INTO upload_text_fts (rowid, folded) VALUES (new.rowid, new.folded);
         END;
         CREATE TRIGGER IF NOT EXISTS upload_text_ad AFTER DELETE ON upload_text BEGIN
             INSERT INTO upload_text_fts (upload_text_fts, rowid, folded) VALUES ('delete', old.rowid, old.folded);
         END;
         CREATE TRIGGER IF NOT EXISTS upload_text_au AFTER UPDATE ON upload_text BEGIN
             INSERT INTO upload_text_fts (upload_text_fts, rowid, folded) VALUES ('delete', old.rowid, old.folded);
             INSERT INTO upload_text_fts (rowid, folded) VALUES (new.rowid, new.folded);
         END;",
    )
}

/// What an image's row says (`pending` and `failed` are written in SQL).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Status {
    Pending,
    Done,
    /// Read, and no text found.
    None,
    Failed,
    /// Not read: not an image, encrypted, too large.
    Skipped,
}

impl Status {
    fn raw(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Done => "done",
            Status::None => "none",
            Status::Failed => "failed",
            Status::Skipped => "skipped",
        }
    }
}

/// A line of an image's text that matched, cut to 80 characters around
/// the match, with the match's range (in characters) for bold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snippet {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone)]
pub struct TextIndex {
    connection: Arc<Mutex<Connection>>,
}

impl TextIndex {
    pub fn new(connection: Arc<Mutex<Connection>>) -> Self {
        Self { connection }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection.lock().unwrap()
    }

    /// Queues an upload (again): a new upload, Replace File, Older Uploads.
    pub fn enqueue(&self, upload_id: &str) {
        if let Err(error) = self.lock().execute(
            "INSERT INTO upload_text (upload_id, status, attempts) VALUES (?1, 'pending', 0)
             ON CONFLICT (upload_id) DO UPDATE SET status = 'pending', text = NULL, folded = NULL, engine = NULL, indexed_at = NULL, attempts = 0",
            [upload_id],
        ) {
            log::error!("Could not queue an image for the text index: {error}");
        }
    }

    /// Queues the uploads that don't have a row already (Index Older
    /// Uploads), in one transaction. Returns how many.
    pub fn enqueue_missing<'a>(&self, upload_ids: impl Iterator<Item = &'a str>) -> usize {
        let mut connection = self.lock();
        let queued = (|| -> rusqlite::Result<usize> {
            let transaction = connection.transaction()?;
            let mut count = 0;
            {
                let mut statement =
                    transaction.prepare("INSERT INTO upload_text (upload_id, status, attempts) VALUES (?1, 'pending', 0) ON CONFLICT (upload_id) DO NOTHING")?;
                for upload_id in upload_ids {
                    count += statement.execute([upload_id])?;
                }
            }
            transaction.commit()?;
            Ok(count)
        })();
        queued.unwrap_or_else(|error| {
            log::error!("Could not queue older images for the text index: {error}");
            0
        })
    }

    /// The ids with a row of any status.
    pub fn known(&self) -> HashSet<String> {
        self.ids("SELECT upload_id FROM upload_text", [])
    }

    /// The oldest-queued pending upload that isn't in `skip`.
    pub fn next_pending(&self, skip: &HashSet<String>) -> Option<String> {
        let connection = self.lock();
        let mut statement = connection.prepare("SELECT upload_id FROM upload_text WHERE status = 'pending' ORDER BY rowid").ok()?;
        let mut ids = statement.query_map([], |row| row.get::<_, String>(0)).ok()?.filter_map(Result::ok);
        ids.find(|id| !skip.contains(id))
    }

    /// The text read from an image (none found: `text` empty), by `engine`.
    pub fn store(&self, upload_id: &str, text: &str, engine: &str, now: i64) {
        let text = capped(text);
        let (status, text, folded) = if text.trim().is_empty() {
            (Status::None, None, None)
        } else {
            let folded = fold(&text);
            (Status::Done, Some(text), Some(folded))
        };
        if let Err(error) = self.lock().execute(
            "INSERT INTO upload_text (upload_id, status, text, folded, engine, indexed_at, attempts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)
             ON CONFLICT (upload_id) DO UPDATE SET status = ?2, text = ?3, folded = ?4, engine = ?5, indexed_at = ?6",
            params![upload_id, status.raw(), text, folded, engine, now],
        ) {
            log::error!("Could not save to the text index: {error}");
        }
    }

    /// Marks an upload as not to be read.
    pub fn skip(&self, upload_id: &str) {
        self.set_status(upload_id, Status::Skipped);
    }

    fn set_status(&self, upload_id: &str, status: Status) {
        if let Err(error) = self.lock().execute("UPDATE upload_text SET status = ?2 WHERE upload_id = ?1", params![upload_id, status.raw()]) {
            log::error!("Could not update the text index: {error}");
        }
    }

    /// Reading failed: counted; the second failure (on a later launch)
    /// leaves it failed. True when it's failed for good now.
    pub fn failed_attempt(&self, upload_id: &str) -> bool {
        let connection = self.lock();
        let attempts: i64 = connection
            .query_row("UPDATE upload_text SET attempts = attempts + 1 WHERE upload_id = ?1 RETURNING attempts", [upload_id], |row| row.get(0))
            .unwrap_or(MAX_ATTEMPTS);
        if attempts >= MAX_ATTEMPTS {
            let _ = connection.execute("UPDATE upload_text SET status = 'failed' WHERE upload_id = ?1", [upload_id]);
            return true;
        }
        false
    }

    /// The upload left the history: its text goes.
    pub fn delete(&self, upload_id: &str) {
        if let Err(error) = self.lock().execute("DELETE FROM upload_text WHERE upload_id = ?1", [upload_id]) {
            log::error!("Could not update the text index: {error}");
        }
    }

    /// Clear Index (and the start of Rebuild Index). Transcripts (engine
    /// `speech`, docs/local-transcripts.md) stay.
    pub fn clear(&self) {
        if let Err(error) = self.lock().execute_batch("DELETE FROM upload_text WHERE engine IS NOT 'speech'; INSERT INTO upload_text_fts (upload_text_fts) VALUES ('rebuild');") {
            log::error!("Could not clear the text index: {error}");
        }
    }

    /// Images read (with or without text found), and still queued.
    pub fn counts(&self) -> (i64, i64) {
        self.lock()
            .query_row(
                "SELECT COUNT(CASE WHEN status IN ('done', 'none') THEN 1 END), COUNT(CASE WHEN status = 'pending' THEN 1 END) FROM upload_text WHERE engine IS NOT 'speech'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap_or((0, 0))
    }

    fn ids<P: rusqlite::Params>(&self, sql: &str, parameters: P) -> HashSet<String> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare(sql) else { return HashSet::new() };
        statement
            .query_map(parameters, |row| row.get::<_, String>(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// The uploads whose text contains `word` (already folded): FTS5 with
    /// the trigram tokenizer from 3 characters, `instr` below that.
    pub fn matching(&self, folded_word: &str) -> HashSet<String> {
        if folded_word.is_empty() {
            return HashSet::new();
        }
        if folded_word.chars().count() < 3 {
            return self.ids("SELECT upload_id FROM upload_text WHERE status = 'done' AND instr(folded, ?1) > 0", [folded_word]);
        }
        let quoted = format!("\"{}\"", folded_word.replace('"', "\"\""));
        self.ids(
            "SELECT t.upload_id FROM upload_text_fts f JOIN upload_text t ON t.rowid = f.rowid WHERE upload_text_fts MATCH ?1 AND t.status = 'done'",
            [quoted],
        )
    }

    /// Uploads with text found (`has:text`).
    pub fn with_text(&self) -> HashSet<String> {
        self.ids("SELECT upload_id FROM upload_text WHERE status = 'done'", [])
    }

    pub fn text(&self, upload_id: &str) -> Option<String> {
        self.lock()
            .query_row("SELECT text FROM upload_text WHERE upload_id = ?1 AND status = 'done'", [upload_id], |row| row.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// The OCR languages changed: images where nothing was found under the
    /// old ones are read once more. Others aren't.
    pub fn requeue_for_engine(&self, engine: &str) -> usize {
        self.lock()
            .execute("UPDATE upload_text SET status = 'pending', attempts = 0 WHERE status = 'none' AND (engine IS NULL OR engine != ?1)", [engine])
            .unwrap_or(0)
    }
}

/// At most `MAX_TEXT_CHARACTERS`, cut at the end of a line.
fn capped(text: &str) -> String {
    if text.chars().count() <= MAX_TEXT_CHARACTERS {
        return text.to_string();
    }
    let mut kept = String::new();
    for line in text.lines() {
        let next = if kept.is_empty() { line.chars().count() } else { kept.chars().count() + 1 + line.chars().count() };
        if next > MAX_TEXT_CHARACTERS {
            break;
        }
        if !kept.is_empty() {
            kept.push('\n');
        }
        kept.push_str(line);
    }
    if kept.is_empty() {
        // One huge line.
        kept = text.chars().take(MAX_TEXT_CHARACTERS).collect();
    }
    kept
}

/// The first line of `text` with a match of one of the folded `words`,
/// cut to 80 characters around it.
pub fn snippet(text: &str, words: &[String]) -> Option<Snippet> {
    const WIDTH: usize = 80;
    for line in text.lines() {
        for word in words {
            let Some((start, end)) = fold::find_in_line(line, word) else { continue };
            let characters: Vec<char> = line.chars().collect();
            if characters.len() <= WIDTH {
                return Some(Snippet { text: line.to_string(), start, end });
            }
            let length = end - start;
            let before = WIDTH.saturating_sub(length) / 2;
            let from = start.saturating_sub(before).min(characters.len().saturating_sub(WIDTH));
            let to = (from + WIDTH).min(characters.len());
            let mut cut: String = characters[from..to].iter().collect();
            let (mut start, mut end) = (start - from, (end - from).min(to - from));
            if from > 0 {
                cut.insert(0, '…');
                start += 1;
                end += 1;
            }
            if to < characters.len() {
                cut.push('…');
            }
            return Some(Snippet { text: cut, start, end });
        }
    }
    None
}

/// Whether an upload is an image the index reads: by its type, or by its
/// extension when the type is `application/octet-stream`.
pub fn is_image(record: &UploadRecord) -> bool {
    const TYPES: [&str; 10] = ["image/png", "image/jpeg", "image/jpg", "image/heic", "image/heif", "image/webp", "image/tiff", "image/bmp", "image/gif", "image/avif"];
    const EXTENSIONS: [&str; 11] = ["png", "jpg", "jpeg", "heic", "heif", "webp", "tif", "tiff", "bmp", "gif", "avif"];
    let mime = record.mime_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    if TYPES.contains(&mime.as_str()) {
        return true;
    }
    if mime == "application/octet-stream" || mime.is_empty() {
        let (_, extension) = crate::util::split_extension(&record.local_filename);
        return EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str());
    }
    false
}

/// Whether the index may read it: an image, not encrypted (its owner asked
/// for nothing readable to be kept), not in the trash, not too large.
pub fn is_indexable(record: &UploadRecord) -> bool {
    is_image(record) && !record.encrypted && record.trashed_at.is_none() && record.byte_size <= MAX_IMAGE_BYTES
}

// MARK: - Status for Settings

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    pub enabled: bool,
    pub indexed: i64,
    pub pending: i64,
    /// The reader isn't there: what to do about it (Windows without an OCR
    /// language, Linux without Tesseract).
    pub unavailable: Option<String>,
    /// True while the queue waits for power (battery saver, low battery).
    pub paused_for_power: bool,
}

pub fn status(core: &SharedCore) -> IndexStatus {
    let (indexed, pending) = core.history.text_index().counts();
    IndexStatus {
        enabled: core.settings.get().search_text_in_images,
        indexed,
        pending,
        unavailable: crate::text_reader::unavailable_hint(),
        paused_for_power: power::should_pause(),
    }
}

/// Index Older Uploads: how many images there are to read, and about how
/// much to download for them.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OlderUploads {
    pub count: usize,
    pub bytes: i64,
}

fn older_uploads(core: &SharedCore) -> Vec<UploadRecord> {
    let known = core.history.text_index().known();
    let destinations = core.destinations.all();
    core.history
        .all()
        .into_iter()
        .filter(|record| is_indexable(record) && !known.contains(&record.id))
        .filter(|record| destinations.iter().any(|destination| destination.id == record.destination_id))
        .collect()
}

pub fn older_uploads_plan(core: &SharedCore) -> OlderUploads {
    let records = older_uploads(core);
    OlderUploads { count: records.len(), bytes: records.iter().map(|record| record.byte_size.max(0)).sum() }
}

pub fn index_older_uploads(core: &SharedCore) -> usize {
    let index = core.history.text_index();
    let count = index.enqueue_missing(older_uploads(core).iter().map(|record| record.id.as_str()));
    core.text_indexer.wake();
    notify(core);
    count
}

/// Rebuild Index: everything again, as Older Uploads.
pub fn rebuild(core: &SharedCore) -> usize {
    clear(core);
    index_older_uploads(core)
}

/// Clear Index: the text and the staging folder.
pub fn clear(core: &SharedCore) {
    core.history.text_index().clear();
    let _ = std::fs::remove_dir_all(&core.text_indexer.staging);
    notify(core);
}

fn notify(core: &SharedCore) {
    core.notify(super::events::TEXT_INDEX_CHANGED);
}

// MARK: - New uploads

/// After an upload: the bytes that went up (after conversion, watermark
/// and metadata removal) are staged for reading with a hard link where the
/// file system allows, else a copy, so the upload's temporary file can go
/// and a watched folder may move the original. Past 2 GB of staged files,
/// it's queued to be downloaded instead.
pub fn stage_upload(core: &SharedCore, record: &UploadRecord, uploaded: &Path) {
    if !core.settings.get().search_text_in_images || !is_indexable(record) {
        return;
    }
    let staging = &core.text_indexer.staging;
    if std::fs::create_dir_all(staging).is_ok() && crate::thumbnails::disk_usage(staging) + record.byte_size.max(0) as u64 <= MAX_STAGING_BYTES {
        let target = staging.join(staging_name(&record.id));
        let _ = std::fs::remove_file(&target);
        if std::fs::hard_link(uploaded, &target).is_err() && std::fs::copy(uploaded, &target).is_err() {
            log::debug!("Could not stage {} for the text index", record.local_filename);
        }
    }
    core.history.text_index().enqueue(&record.id);
    core.text_indexer.wake();
}

/// A staged file's name: the record's id, which is a UUID.
fn staging_name(upload_id: &str) -> String {
    upload_id.chars().filter(|character| character.is_ascii_alphanumeric() || *character == '-').collect()
}

// MARK: - The worker

/// The queue's worker: one image at a time on a thread of its own at low
/// priority, paused while the setting is off or the PC saves power.
pub struct Indexer {
    pub staging: PathBuf,
    wake: Arc<(Mutex<bool>, Condvar)>,
    /// Failed this session: retried on the next launch.
    failed_now: Mutex<HashSet<String>>,
}

impl Indexer {
    pub fn new(staging: PathBuf) -> Self {
        Self { staging, wake: Arc::new((Mutex::new(false), Condvar::new())), failed_now: Mutex::new(HashSet::new()) }
    }

    pub fn wake(&self) {
        let (flag, condvar) = &*self.wake;
        *flag.lock().unwrap() = true;
        condvar.notify_all();
    }

    fn wait(&self, timeout: Duration) {
        let (flag, condvar) = &*self.wake;
        let guard = flag.lock().unwrap();
        let (mut guard, _) = condvar.wait_timeout_while(guard, timeout, |woken| !*woken).unwrap();
        *guard = false;
    }
}

/// Starts the worker; it runs as long as the app does.
pub fn start(core: &SharedCore) {
    let core = core.clone();
    let spawned = std::thread::Builder::new().name("text-index".into()).spawn(move || {
        lower_priority();
        // Out of the way of everything else starting up.
        std::thread::sleep(Duration::from_secs(10));
        let mut last_engine: Option<String> = None;
        loop {
            match step(&core, &mut last_engine) {
                Step::Worked => std::thread::sleep(Duration::from_millis(250)),
                Step::Idle => core.text_indexer.wait(Duration::from_secs(300)),
                Step::Paused => core.text_indexer.wait(Duration::from_secs(60)),
            }
        }
    });
    if let Err(error) = spawned {
        log::warn!("Could not start the text index: {error}");
    }
}

enum Step {
    Worked,
    Idle,
    Paused,
}

fn step(core: &SharedCore, last_engine: &mut Option<String>) -> Step {
    if !core.settings.get().search_text_in_images || power::should_pause() {
        return Step::Paused;
    }
    let Some(engine) = crate::text_reader::engine_label() else { return Step::Paused };
    let index = core.history.text_index();
    if last_engine.as_deref() != Some(engine.as_str()) {
        if index.requeue_for_engine(&engine) > 0 {
            notify(core);
        }
        *last_engine = Some(engine.clone());
    }
    let skip = core.text_indexer.failed_now.lock().unwrap().clone();
    let Some(id) = index.next_pending(&skip) else { return Step::Idle };
    let staged = core.text_indexer.staging.join(staging_name(&id));
    let Some(record) = core.history.get(&id) else {
        index.delete(&id);
        let _ = std::fs::remove_file(&staged);
        return Step::Worked;
    };
    if !is_indexable(&record) {
        index.skip(&id);
        let _ = std::fs::remove_file(&staged);
        notify(core);
        return Step::Worked;
    }
    let downloaded = core.text_indexer.staging.join(format!("{}.download", staging_name(&id)));
    let source = if staged.exists() {
        Ok(staged.clone())
    } else {
        tauri::async_runtime::block_on(download(core, &record, &downloaded)).map(|()| downloaded.clone())
    };
    let reading = source.map(|path| read(&path));
    let _ = std::fs::remove_file(&downloaded);
    match reading {
        Ok(Ok(Some(text))) => {
            index.store(&id, &text, &engine, crate::util::now_millis());
            let _ = std::fs::remove_file(&staged);
        }
        Ok(Ok(None)) => {
            // The reader went away (an OCR language removed, Tesseract
            // uninstalled): left queued for when it's back.
            return Step::Paused;
        }
        Ok(Err(Unreadable)) => {
            index.skip(&id);
            let _ = std::fs::remove_file(&staged);
        }
        Err(message) => {
            log::debug!("Could not read an image for the text index: {message}");
            core.text_indexer.failed_now.lock().unwrap().insert(id.clone());
            if index.failed_attempt(&id) {
                let _ = std::fs::remove_file(&staged);
            }
        }
    }
    notify(core);
    Step::Worked
}

/// The image can't be read here (a format this platform can't decode,
/// too many pixels): skipped.
struct Unreadable;

/// Some(text) (maybe empty: nothing found), None when the reader isn't
/// available, Err for an image it can't take.
fn read(path: &Path) -> Result<Option<String>, Unreadable> {
    if let Ok((width, height)) = image::image_dimensions(path) {
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Unreadable);
        }
    }
    match crate::text_reader::read_in_background(path) {
        crate::text_reader::Reading::Text(text) | crate::text_reader::Reading::Formatted { text, .. } => Ok(Some(text)),
        crate::text_reader::Reading::Nothing => Ok(Some(String::new())),
        crate::text_reader::Reading::Unavailable(_) => Ok(None),
        crate::text_reader::Reading::Unreadable => Err(Unreadable),
    }
}

/// Downloads an upload's file for reading: through its destination, or a
/// custom uploader's by its public link.
async fn download(core: &SharedCore, record: &UploadRecord, target: &Path) -> Result<(), String> {
    super::bulk::fetch_record(core, record, target, MAX_IMAGE_BYTES as u64).await
}

// MARK: - Power

/// When the queue waits: battery saver on, or on battery below 20 percent.
pub mod power {
    #[cfg(windows)]
    pub fn should_pause() -> bool {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        // SAFETY: `status` is a plain struct the call fills in.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return false;
        }
        let battery_saver = status.SystemStatusFlag == 1;
        let on_battery = status.ACLineStatus == 0;
        let low = status.BatteryLifePercent != 255 && status.BatteryLifePercent < 20;
        battery_saver || (on_battery && low)
    }

    #[cfg(target_os = "linux")]
    pub fn should_pause() -> bool {
        // power-profiles-daemon and tuned write the platform profile;
        // "low-power" is the power saver profile.
        let saver = std::fs::read_to_string("/sys/firmware/acpi/platform_profile").is_ok_and(|profile| profile.trim() == "low-power");
        saver || battery_low(std::path::Path::new("/sys/class/power_supply"))
    }

    #[cfg(target_os = "linux")]
    fn battery_low(root: &std::path::Path) -> bool {
        let Ok(entries) = std::fs::read_dir(root) else { return false };
        entries.flatten().any(|entry| {
            let read = |name: &str| std::fs::read_to_string(entry.path().join(name)).unwrap_or_default().trim().to_string();
            read("type") == "Battery" && read("status") == "Discharging" && read("capacity").parse::<u32>().is_ok_and(|capacity| capacity < 20)
        })
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub fn should_pause() -> bool {
        false
    }
}

/// The worker thread runs below normal priority.
pub(crate) fn lower_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        // SAFETY: the pseudo handle of the calling thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }
    // On Linux, Tesseract itself runs with `nice -n 10` (text_reader).
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> TextIndex {
        let connection = Connection::open_in_memory().unwrap();
        crate::history::prepare_for_tests(&connection);
        TextIndex::new(Arc::new(Mutex::new(connection)))
    }

    #[test]
    fn indexes_and_finds_text() {
        let index = index();
        index.enqueue("U1");
        index.enqueue("U2");
        index.enqueue("U3");
        assert_eq!(index.counts(), (0, 3));
        assert_eq!(index.next_pending(&HashSet::new()).as_deref(), Some("U1"));
        assert_eq!(index.next_pending(&HashSet::from(["U1".to_string()])).as_deref(), Some("U2"));
        index.store("U1", "Fatura\tNo 4471\nÇalışma takvimi", "winocr:tr", 10);
        index.store("U2", "Invoice 4471", "winocr:tr", 10);
        index.store("U3", "   ", "winocr:tr", 10);
        assert_eq!(index.counts(), (3, 0));
        // MATCH through the trigram table, on folded text.
        assert_eq!(index.matching(&fold("calisma")), HashSet::from(["U1".to_string()]));
        assert_eq!(index.matching(&fold("ÇALIŞMA")), HashSet::from(["U1".to_string()]));
        assert_eq!(index.matching("4471"), HashSet::from(["U1".to_string(), "U2".to_string()]));
        assert!(index.matching("nothing here").is_empty());
        // Shorter than a trigram: instr.
        assert_eq!(index.matching("no"), HashSet::from(["U1".to_string()]));
        assert_eq!(index.with_text(), HashSet::from(["U1".to_string(), "U2".to_string()]));
        // Updates keep the full-text table in step (the triggers).
        index.store("U2", "Receipt", "winocr:tr", 11);
        assert_eq!(index.matching("4471"), HashSet::from(["U1".to_string()]));
        assert_eq!(index.matching("receipt"), HashSet::from(["U2".to_string()]));
        // Deleted with its record.
        index.delete("U1");
        assert!(index.matching("4471").is_empty());
        assert_eq!(index.text("U2").as_deref(), Some("Receipt"));
        index.clear();
        assert!(index.matching("receipt").is_empty());
        assert_eq!(index.counts(), (0, 0));
    }

    #[test]
    fn older_uploads_are_queued_once() {
        let index = index();
        index.enqueue("U1");
        index.store("U1", "Invoice", "winocr:tr", 10);
        assert_eq!(index.enqueue_missing(["U1", "U2", "U3", "U2"].into_iter()), 2);
        assert_eq!(index.counts(), (1, 2));
        assert_eq!(index.text("U1").as_deref(), Some("Invoice"));
        assert_eq!(index.enqueue_missing(["U2"].into_iter()), 0);
    }

    #[test]
    fn retries_a_failure_once() {
        let index = index();
        index.enqueue("U1");
        assert!(!index.failed_attempt("U1"));
        assert_eq!(index.next_pending(&HashSet::new()).as_deref(), Some("U1"));
        assert!(index.failed_attempt("U1"));
        assert_eq!(index.next_pending(&HashSet::new()), None);
    }

    #[test]
    fn requeues_images_without_text_when_the_languages_change() {
        let index = index();
        index.store("U1", "", "tesseract:eng", 1);
        index.store("U2", "text", "tesseract:eng", 1);
        assert_eq!(index.requeue_for_engine("tesseract:eng"), 0);
        assert_eq!(index.requeue_for_engine("tesseract:eng+jpn"), 1);
        assert_eq!(index.next_pending(&HashSet::new()).as_deref(), Some("U1"));
    }

    #[test]
    fn caps_text_at_a_line() {
        let line = "x".repeat(1_000);
        let text = vec![line.as_str(); 40].join("\n");
        let kept = capped(&text);
        assert_eq!(kept.lines().count(), 31);
        assert!(kept.chars().count() <= MAX_TEXT_CHARACTERS);
        assert_eq!(capped("short"), "short");
    }

    #[test]
    fn makes_snippets() {
        let text = "Header\nTotal due: Çalışma 4471\nFooter";
        let snippet = snippet(text, &["calisma".to_string()]).unwrap();
        assert_eq!(snippet.text, "Total due: Çalışma 4471");
        assert_eq!((snippet.start, snippet.end), (11, 18));
        let long = format!("{}needle{}", "a".repeat(100), "b".repeat(100));
        let snippet = super::snippet(&long, &["needle".to_string()]).unwrap();
        let characters: Vec<char> = snippet.text.chars().collect();
        assert_eq!(characters[snippet.start..snippet.end].iter().collect::<String>(), "needle");
        assert!(snippet.text.starts_with('…') && snippet.text.ends_with('…'));
        assert!(super::snippet(text, &["absent".to_string()]).is_none());
    }

    #[test]
    fn decides_what_is_an_image() {
        let mut record: UploadRecord = crate::history::test_record("a.png", "image/png");
        assert!(is_indexable(&record));
        record.mime_type = "application/octet-stream".into();
        assert!(is_indexable(&record));
        record.local_filename = "a.pdf".into();
        assert!(!is_indexable(&record));
        let mut record = crate::history::test_record("a.png", "image/png");
        record.encrypted = true;
        assert!(!is_indexable(&record));
        let mut record = crate::history::test_record("a.png", "image/png");
        record.byte_size = MAX_IMAGE_BYTES + 1;
        assert!(!is_indexable(&record));
    }
}
