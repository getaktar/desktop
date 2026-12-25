//! Local transcripts and captions (the Mac repo's docs/local-transcripts.md,
//! Ofis AKT-69): after a video or audio upload, its speech is turned into
//! WebVTT captions on this PC (whisper.cpp, `engine`), uploaded next to the
//! file as `<file key>.vtt`, and shown by its share page
//! (`files[].captions`). Nothing goes to a cloud service. Off by default;
//! turning it on downloads the speech model first (`model`).
//!
//! One file at a time on a worker thread below normal priority. The queue
//! lives in memory: an upload staged for it (a hard link or copy of what
//! went up, in `Transcripts/staging`) that the app quit before reading is
//! dropped at the next launch, and Transcribe in the Library does it again.

pub mod audio;
pub mod engine;
pub mod languages;
pub mod model;
pub mod vtt;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::core::{events, SharedCore};
use crate::history::UploadRecord;
use crate::t;

/// Emitted when the setting's state, the model's download or a file's
/// progress changed.
pub const EVENT_TRANSCRIPTS_CHANGED: &str = "transcripts-changed";
/// The text index's engine name for a transcript (as on the Mac); Clear
/// Index and the image counts leave these rows.
pub const INDEX_ENGINE: &str = "speech";
/// Files bigger than this aren't downloaded for Transcribe.
const MAX_DOWNLOAD_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Which uploads can have a transcript (docs/local-transcripts.md, "Flow").
const MEDIA_EXTENSIONS: [&str; 20] =
    ["mp4", "m4v", "mov", "webm", "mkv", "avi", "mpg", "mpeg", "3gp", "mp3", "m4a", "aac", "wav", "aif", "aiff", "caf", "flac", "ogg", "oga", "opus"];

/// Video or audio, by type or (for a generic type) extension.
pub fn is_media(mime_type: &str, filename: &str) -> bool {
    let mime = crate::share_page::bare_mime(mime_type).to_ascii_lowercase();
    if mime.starts_with("video/") || mime.starts_with("audio/") {
        return true;
    }
    if mime.is_empty() || mime == "application/octet-stream" {
        let (_, extension) = crate::util::split_extension(crate::util::last_component(filename));
        return MEDIA_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str());
    }
    false
}

/// `<file key>.vtt`.
pub fn transcript_key(file_key: &str) -> String {
    format!("{file_key}.vtt")
}

/// Whether a record can get a transcript: video or audio, not encrypted,
/// not a file request's file, not in the trash, on a destination that
/// addresses files by key and links them by it (the .vtt goes next to it).
pub fn is_eligible(record: &UploadRecord, destination: Option<&crate::destinations::DestinationConfig>) -> bool {
    let capabilities = destination.map(|destination| destination.capabilities());
    is_media(&record.mime_type, &record.local_filename)
        && !record.encrypted
        && record.trashed_at.is_none()
        && !record.source.as_deref().is_some_and(|source| source.starts_with("request:"))
        && capabilities.is_some_and(|capabilities| capabilities.keys && capabilities.key_links)
}

/// What Settings and the Library show.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptsState {
    /// This build and PC can transcribe (else the setting is hidden).
    pub available: bool,
    pub enabled: bool,
    pub language: Option<String>,
    /// The model is downloaded.
    pub model_ready: bool,
    /// While the model downloads: bytes so far and in all.
    pub downloading: Option<(u64, u64)>,
    /// The last download's failure, until the next try.
    pub download_error: Option<String>,
    /// Records waiting or being transcribed, with the running one's
    /// progress (0 to 1; none while waiting).
    pub jobs: HashMap<String, Option<f32>>,
    /// ffmpeg is on PATH (for what Symphonia can't read).
    pub ffmpeg: bool,
    /// The languages to pick: whisper code and own name.
    pub languages: Vec<(String, String)>,
}

#[derive(Default)]
struct Download {
    received: u64,
    cancel: Arc<AtomicBool>,
}

pub struct Transcripts {
    /// `Transcripts/` in the local app data folder: the model and staging.
    pub folder: PathBuf,
    queue: Mutex<VecDeque<String>>,
    /// The record being transcribed, its progress and its Cancel.
    current: Mutex<Option<(String, f32, Arc<AtomicBool>)>>,
    download: Mutex<Option<Download>>,
    download_error: Mutex<Option<String>>,
    wake: (Mutex<bool>, Condvar),
}

impl Transcripts {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            queue: Mutex::new(VecDeque::new()),
            current: Mutex::new(None),
            download: Mutex::new(None),
            download_error: Mutex::new(None),
            wake: (Mutex::new(false), Condvar::new()),
        }
    }

    fn staging(&self) -> PathBuf {
        self.folder.join("staging")
    }

    fn staged(&self, record_id: &str) -> PathBuf {
        self.staging().join(record_id.chars().filter(|character| character.is_ascii_alphanumeric() || *character == '-').collect::<String>())
    }

    fn wake(&self) {
        let (flag, condvar) = &self.wake;
        *flag.lock().unwrap() = true;
        condvar.notify_all();
    }

    fn wait(&self, timeout: Duration) {
        let (flag, condvar) = &self.wake;
        let guard = flag.lock().unwrap();
        let (mut guard, _) = condvar.wait_timeout_while(guard, timeout, |woken| !*woken).unwrap();
        *guard = false;
    }

    fn enqueue(&self, record_id: &str) {
        let mut queue = self.queue.lock().unwrap();
        let running = self.current.lock().unwrap().as_ref().is_some_and(|(id, _, _)| id == record_id);
        if !running && !queue.iter().any(|id| id == record_id) {
            queue.push_back(record_id.to_string());
        }
        drop(queue);
        self.wake();
    }
}

pub fn state(core: &SharedCore) -> TranscriptsState {
    let settings = core.settings.get();
    let transcripts = &core.transcripts;
    let mut jobs: HashMap<String, Option<f32>> = transcripts.queue.lock().unwrap().iter().map(|id| (id.clone(), None)).collect();
    if let Some((id, progress, _)) = transcripts.current.lock().unwrap().as_ref() {
        jobs.insert(id.clone(), Some(*progress));
    }
    TranscriptsState {
        available: engine::available(),
        enabled: settings.transcribe_videos,
        language: settings.transcript_language.clone(),
        model_ready: model::is_ready(&transcripts.folder),
        downloading: transcripts.download.lock().unwrap().as_ref().map(|download| (download.received, model::SIZE)),
        download_error: transcripts.download_error.lock().unwrap().clone(),
        jobs,
        ffmpeg: audio::ffmpeg().is_some(),
        languages: languages::LANGUAGES.iter().map(|(code, _, name)| (code.to_string(), name.to_string())).collect(),
    }
}

fn changed(core: &SharedCore) {
    core.emit(EVENT_TRANSCRIPTS_CHANGED, ());
}

// MARK: - The setting

/// Turning "Transcribe videos on this device" on: the model is downloaded
/// first (with progress and Cancel); the setting is on once it's there,
/// and stays off when that fails. Off keeps the model.
pub fn set_enabled(core: &SharedCore, on: bool) {
    if !on {
        cancel_download(core);
        // Off drops the queue (the running file finishes).
        core.transcripts.queue.lock().unwrap().clear();
        core.settings.update(|settings| settings.transcribe_videos = false);
        core.notify(events::SETTINGS_CHANGED);
        changed(core);
        return;
    }
    if !engine::available() {
        return;
    }
    if model::is_ready(&core.transcripts.folder) {
        core.settings.update(|settings| settings.transcribe_videos = true);
        core.notify(events::SETTINGS_CHANGED);
        changed(core);
        return;
    }
    let cancel = {
        let mut download = core.transcripts.download.lock().unwrap();
        if download.is_some() {
            return;
        }
        let started = Download::default();
        let cancel = started.cancel.clone();
        *download = Some(started);
        cancel
    };
    *core.transcripts.download_error.lock().unwrap() = None;
    changed(core);
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        let mut last = std::time::Instant::now();
        let progress_core = core.clone();
        let result = model::download(&core.transcripts.folder, &cancel, move |received| {
            if let Some(download) = progress_core.transcripts.download.lock().unwrap().as_mut() {
                download.received = received;
            }
            if last.elapsed() > Duration::from_millis(250) {
                last = std::time::Instant::now();
                changed(&progress_core);
            }
        })
        .await;
        *core.transcripts.download.lock().unwrap() = None;
        match result {
            Ok(_) => {
                core.settings.update(|settings| settings.transcribe_videos = true);
                core.notify(events::SETTINGS_CHANGED);
            }
            Err(model::DownloadError::Cancelled) => {}
            Err(model::DownloadError::Failed(message)) => {
                log::warn!("The speech model didn't download: {message}");
                *core.transcripts.download_error.lock().unwrap() = Some(message);
            }
        }
        changed(&core);
    });
}

pub fn cancel_download(core: &SharedCore) {
    if let Some(download) = core.transcripts.download.lock().unwrap().as_ref() {
        download.cancel.store(true, Ordering::SeqCst);
    }
}

// MARK: - The flow

/// After an upload (or a Replace File) succeeded: a video or audio file
/// is staged and queued when the setting is on. `uploaded` is what went up.
/// A replaced file that had captions is transcribed again even with the
/// setting off (the model is there); when it can't be, its old captions go.
pub fn after_upload(core: &SharedCore, record: &UploadRecord, uploaded: &Path, replaced: bool) {
    let had_captions = replaced && record.transcript_key.is_some();
    let can_run = engine::available() && model::is_ready(&core.transcripts.folder);
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id);
    let eligible = is_eligible(record, destination.as_ref());
    if had_captions && !(can_run && eligible) {
        let core = core.clone();
        let id = record.id.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(error) = remove(&core, &id).await {
                log::warn!("Could not remove a replaced file's captions: {error}");
            }
        });
        return;
    }
    if !(core.settings.get().transcribe_videos || had_captions) || !can_run || !eligible {
        return;
    }
    let staging = core.transcripts.staging();
    let target = core.transcripts.staged(&record.id);
    let staged = std::fs::create_dir_all(&staging).is_ok() && {
        let _ = std::fs::remove_file(&target);
        std::fs::hard_link(uploaded, &target).is_ok() || std::fs::copy(uploaded, &target).is_ok()
    };
    if !staged {
        log::debug!("Could not stage {} for its transcript; it's downloaded instead", record.local_filename);
    }
    core.transcripts.enqueue(&record.id);
    changed(core);
}

/// Transcribe (Library): older records, or again after a failure.
pub fn transcribe(core: &SharedCore, ids: &[String]) -> Result<usize, String> {
    if !core.settings.get().transcribe_videos || !model::is_ready(&core.transcripts.folder) {
        return Err(t!("Turn on Transcribe videos on this device in Settings first."));
    }
    let destinations = core.destinations.all();
    let mut queued = 0;
    for id in ids {
        let Some(record) = core.history.get(id) else { continue };
        let destination = destinations.iter().find(|destination| destination.id == record.destination_id);
        if is_eligible(&record, destination) {
            core.transcripts.enqueue(id);
            queued += 1;
        }
    }
    changed(core);
    Ok(queued)
}

/// Cancel on a waiting or running file.
pub fn cancel(core: &SharedCore, record_id: &str) {
    core.transcripts.queue.lock().unwrap().retain(|id| id != record_id);
    if let Some((id, _, cancel)) = core.transcripts.current.lock().unwrap().as_ref() {
        if id == record_id {
            cancel.store(true, Ordering::SeqCst);
        }
    }
    let _ = std::fs::remove_file(core.transcripts.staged(record_id));
    changed(core);
}

/// Starts the worker; it runs as long as the app does. What was staged
/// before (the app quit mid-queue) is dropped.
pub fn start(core: &SharedCore) {
    let _ = std::fs::remove_dir_all(core.transcripts.staging());
    let _ = std::fs::remove_file(core.transcripts.folder.join(format!("{}.part", model::FILE_NAME)));
    let core = core.clone();
    let spawned = std::thread::Builder::new().name("transcripts".into()).spawn(move || {
        crate::library::text_index::lower_priority();
        loop {
            let next = core.transcripts.queue.lock().unwrap().pop_front();
            match next {
                Some(id) => run(&core, &id),
                None => core.transcripts.wait(Duration::from_secs(600)),
            }
        }
    });
    if let Err(error) = spawned {
        log::warn!("Could not start the transcripts worker: {error}");
    }
}

fn run(core: &SharedCore, id: &str) {
    let cancel = Arc::new(AtomicBool::new(false));
    *core.transcripts.current.lock().unwrap() = Some((id.to_string(), 0.0, cancel.clone()));
    changed(core);
    let staged = core.transcripts.staged(id);
    let result = transcribe_one(core, id, &staged, cancel.clone());
    let _ = std::fs::remove_file(&staged);
    *core.transcripts.current.lock().unwrap() = None;
    match result {
        Ok(()) => {}
        Err(message) if cancel.load(Ordering::Relaxed) => log::debug!("Transcript cancelled: {message}"),
        Err(message) => {
            log::warn!("Could not transcribe an upload: {message}");
            if let Some(record) = core.history.get(id) {
                crate::uploads::show_notification(core, &t!("Transcript failed"), &format!("{}: {message}", record.local_filename));
            }
        }
    }
    changed(core);
    core.notify(events::HISTORY_CHANGED);
}

fn set_progress(core: &SharedCore, id: &str, progress: f32) {
    if let Some(current) = core.transcripts.current.lock().unwrap().as_mut().filter(|(current, _, _)| current == id) {
        current.1 = progress;
    }
    changed(core);
}

fn transcribe_one(core: &SharedCore, id: &str, staged: &Path, cancel: Arc<AtomicBool>) -> Result<(), String> {
    let record = core.history.get(id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let (destination, storage) = crate::library::bulk::storage_for(core, &record.destination_id)?;
    if !is_eligible(&record, Some(&destination)) {
        return Ok(());
    }
    // The file: as it went up, else from the destination.
    let downloaded = core.transcripts.staging().join(format!("{}.download", crate::util::new_id()));
    let source = if staged.is_file() {
        staged.to_path_buf()
    } else {
        std::fs::create_dir_all(core.transcripts.staging()).map_err(|error| error.to_string())?;
        tauri::async_runtime::block_on(crate::library::bulk::fetch_record(core, &record, &downloaded, MAX_DOWNLOAD_BYTES))?;
        downloaded.clone()
    };
    let samples = audio::decode(&source, &cancel);
    let _ = std::fs::remove_file(&downloaded);
    let samples = match samples {
        Ok(samples) => samples,
        Err(audio::AudioError::TooLong) => return Err(t!("Too long to transcribe")),
        Err(audio::AudioError::Cancelled) => return Err("cancelled".into()),
        Err(audio::AudioError::Unreadable(reason)) => {
            log::debug!("No sound read from {}: {reason}", record.local_filename);
            return Err(if reason == "no sound" { t!("This file has no sound to transcribe.") } else { t!("The sound couldn’t be read from this file.") });
        }
    };
    set_progress(core, id, 0.02);
    let language = core.settings.get().transcript_language.filter(|code| languages::is_supported(code));
    let progress_core = core.clone();
    let progress_id = id.to_string();
    let heard = engine::transcribe(&model::path(&core.transcripts.folder), &samples, language.as_deref(), cancel.clone(), move |percent| {
        set_progress(&progress_core, &progress_id, (percent.clamp(0, 100) as f32 / 100.0).max(0.02));
    })?;
    drop(samples);
    let tag = languages::tag(&heard.language);
    let file = vtt::write(&heard.segments);
    let cues = vtt::parse(&file);
    let now = crate::util::now_millis();
    if cues.is_empty() {
        // Nothing said: no captions, nothing indexed (a replaced file's
        // old ones go).
        if record.transcript_key.is_some() {
            tauri::async_runtime::block_on(remove(core, id))?;
        }
        return Ok(());
    }
    core.history.text_index().store(id, &vtt::plain_text(&cues), INDEX_ENGINE, now);
    // Still there, and still the same file (not deleted or replaced while
    // it was read)?
    let Some(record) = core.history.get(id).filter(|current| current.object_key == record.object_key && current.trashed_at.is_none()) else { return Ok(()) };
    let key = transcript_key(&record.object_key);
    tauri::async_runtime::block_on(async {
        storage.put_bytes(&key, file.into_bytes(), vtt::CONTENT_TYPE).await.map_err(|error| error.to_string())?;
        core.history.set_transcript(id, Some(&key), Some(&tag));
        let caption = crate::share_page::Caption { url: link(&destination, &storage, &key).await, lang: Some(tag.clone()), label: Some(languages::label(&tag)) };
        if let Err(error) = rewrite_page(core, &record, &storage, Some(caption)).await {
            log::warn!("Could not add the captions to the share page: {error}");
        }
        Ok::<(), String>(())
    })?;
    if let Some(record) = core.history.get(id) {
        crate::cloudflare::purge_in_background(core, &destination, &record.public_url);
    }
    Ok(())
}

/// The link to a key as a page uses it: presigned when the destination's
/// links are temporary.
pub(crate) async fn link(destination: &crate::destinations::DestinationConfig, storage: &crate::storage::Backend, key: &str) -> String {
    let public = crate::output::resolve_public_url(&destination.public_base_url, key);
    match destination.temporary_link_seconds() {
        Some(seconds) => crate::uploads::signed_or(storage, key, seconds, public).await,
        None => public,
    }
}

/// Writes the record's page (or gallery) again with its file's captions
/// set (`Some`) or taken off (`None`), the rest as it was: the same path
/// Edit Gallery uses. A closed link's real page is the one changed.
async fn rewrite_page(core: &SharedCore, record: &UploadRecord, storage: &crate::storage::Backend, caption: Option<crate::share_page::Caption>) -> Result<(), String> {
    let Some(page_key) = record.share_page_key.as_deref() else { return Ok(()) };
    let _alone = core.galleries.alone(&record.destination_id, page_key).await;
    let key = core.history.page_write_key(&record.destination_id, page_key);
    let Some((bytes, _)) = storage.get_small(&key, 4 * 1024 * 1024).await.map_err(|error| error.to_string())? else { return Ok(()) };
    let html = String::from_utf8(bytes).map_err(|error| error.to_string())?;
    let Some(html) = with_captions(&html, &record.object_key, caption) else { return Ok(()) };
    storage.put_page(&key, html).await.map_err(|error| error.to_string())?;
    Ok(())
}

/// A page (`html`) written again with the captions of the file at `key`
/// set or taken off; None when it isn't a page showing that file.
pub fn with_captions(html: &str, key: &str, caption: Option<crate::share_page::Caption>) -> Option<String> {
    let mut page = crate::library::gallery_edit::page_data(html).as_ref().and_then(crate::share_page::Page::from_data)?;
    let file = page.file_for_key_mut(key)?;
    file.captions = caption.into_iter().collect();
    Some(crate::share_page::build_page(&page))
}

// MARK: - Library actions

/// Show Transcript: the cues as `[HH:MM:SS] text` lines, and the file.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    pub text: String,
    pub vtt: String,
    pub language: Option<String>,
    pub label: Option<String>,
    /// Each cue's time in seconds and its text, for playing and editing.
    pub cues: Vec<CueText>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CueText {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

fn transcript_of(record: &UploadRecord, vtt: String) -> Transcript {
    let cues = vtt::parse(&vtt);
    Transcript {
        text: vtt::timestamped_text(&cues),
        label: record.transcript_lang.as_deref().map(languages::label),
        language: record.transcript_lang.clone(),
        cues: cues.iter().map(|cue| CueText { start: cue.start, end: cue.end, text: cue.text() }).collect(),
        vtt,
    }
}

/// The record, its captions' key, its storage and the file's cues.
async fn load_cues(core: &SharedCore, record_id: &str) -> Result<(UploadRecord, String, crate::destinations::DestinationConfig, crate::storage::Backend, Vec<vtt::Cue>), String> {
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let key = record.transcript_key.clone().ok_or_else(|| t!("Couldn’t load the transcript"))?;
    let (destination, storage) = crate::library::bulk::storage_for(core, &record.destination_id)?;
    let (bytes, _) = storage.get_small(&key, 16 * 1024 * 1024).await.map_err(|error| error.to_string())?.ok_or_else(|| t!("The file isn’t there any more."))?;
    let cues = vtt::parse(&String::from_utf8_lossy(&bytes));
    Ok((record, key, destination, storage, cues))
}

pub async fn read(core: &SharedCore, record_id: &str) -> Result<Transcript, String> {
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let key = record.transcript_key.clone().ok_or_else(|| t!("Couldn’t load the transcript"))?;
    let (_, storage) = crate::library::bulk::storage_for(core, &record.destination_id)?;
    let (bytes, _) = storage.get_small(&key, 16 * 1024 * 1024).await.map_err(|error| error.to_string())?.ok_or_else(|| t!("The file isn’t there any more."))?;
    Ok(transcript_of(&record, String::from_utf8_lossy(&bytes).into_owned()))
}

/// Show Transcript's Save: the captions with the lines fixed by hand
/// (`texts`, one per cue) written back over the .vtt, at the same key so
/// the page's captions follow, and the index updated.
pub async fn save(core: &SharedCore, record_id: &str, texts: Vec<String>) -> Result<Transcript, String> {
    let (record, key, destination, storage, cues) = load_cues(core, record_id).await?;
    let fixed = vtt::edited(&cues, &texts).ok_or_else(|| t!("The captions changed while you were editing. Open the transcript again."))?;
    if fixed.is_empty() {
        return Err(t!("Every line is empty. To take the captions off, use Remove Captions."));
    }
    let file = vtt::write_cues(&fixed);
    storage.put_bytes(&key, file.clone().into_bytes(), vtt::CONTENT_TYPE).await.map_err(|error| error.to_string())?;
    core.history.text_index().store(record_id, &vtt::plain_text(&fixed), INDEX_ENGINE, crate::util::now_millis());
    crate::cloudflare::purge_in_background(core, &destination, &crate::output::resolve_public_url(&destination.public_base_url, &key));
    Ok(transcript_of(&record, file))
}

/// The formats Export writes.
fn export_text(cues: &[vtt::Cue], format: &str) -> Option<(String, &'static str, &'static str)> {
    match format {
        "vtt" => Some((vtt::write_cues(cues), "vtt", "WebVTT")),
        "srt" => Some((vtt::srt(cues), "srt", "SubRip")),
        "txt" => Some((vtt::timestamped_text(cues), "txt", "Text")),
        _ => None,
    }
}

/// Export as .vtt, .srt or .txt, with any unsaved edits (`texts`).
pub async fn export(core: &SharedCore, record_id: &str, texts: Option<Vec<String>>, format: &str) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let (record, _, _, _, cues) = load_cues(core, record_id).await?;
    let cues = match texts {
        Some(texts) => vtt::edited(&cues, &texts).ok_or_else(|| t!("The captions changed while you were editing. Open the transcript again."))?,
        None => cues,
    };
    let (text, extension, kind) = export_text(&cues, format).ok_or("Unknown format")?;
    let (stem, _) = crate::util::split_extension(&record.local_filename);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    core.app
        .dialog()
        .file()
        .set_file_name(format!("{stem}.{extension}"))
        .add_filter(if kind == "Text" { t!("Text") } else { kind.to_string() }, &[extension])
        .save_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(target) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
    let target = target.into_path().map_err(|error| error.to_string())?;
    std::fs::write(&target, text).map_err(|error| error.to_string())?;
    Ok(true)
}

/// Save As… `.vtt` or `.txt` (the timestamped text).
pub async fn save_as(core: &SharedCore, record_id: &str) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let transcript = read(core, record_id).await?;
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let (stem, _) = crate::util::split_extension(&record.local_filename);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    core.app
        .dialog()
        .file()
        .set_file_name(format!("{stem}.vtt"))
        .add_filter("WebVTT", &["vtt"])
        .add_filter(t!("Text"), &["txt"])
        .save_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(target) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
    let target = target.into_path().map_err(|error| error.to_string())?;
    let text = target.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extension.eq_ignore_ascii_case("txt"));
    std::fs::write(&target, if text { transcript.text } else { transcript.vtt }).map_err(|error| error.to_string())?;
    Ok(true)
}

/// Remove Captions: the .vtt goes, the page is written without them, and
/// the transcript leaves the text index.
pub async fn remove(core: &SharedCore, record_id: &str) -> Result<(), String> {
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let Some(key) = record.transcript_key.clone() else { return Ok(()) };
    let (destination, storage) = crate::library::bulk::storage_for(core, &record.destination_id)?;
    storage.delete(&key).await.map_err(|error| error.to_string())?;
    if let Err(error) = rewrite_page(core, &record, &storage, None).await {
        log::warn!("Could not take the captions off the share page: {error}");
    }
    core.history.set_transcript(record_id, None, None);
    core.history.text_index().delete(record_id);
    crate::cloudflare::purge_in_background(core, &destination, &crate::output::resolve_public_url(&destination.public_base_url, &key));
    core.notify(events::HISTORY_CHANGED);
    Ok(())
}

// MARK: - Commands

pub mod commands {
    use super::*;
    use tauri::State;

    type Core<'a> = State<'a, SharedCore>;

    #[tauri::command]
    pub fn transcripts_state(core: Core) -> TranscriptsState {
        state(&core)
    }

    /// The setting: on downloads the model first.
    #[tauri::command]
    pub fn transcripts_set_enabled(core: Core, on: bool) {
        set_enabled(&core, on);
    }

    /// Remove Speech Model: the setting goes off and the model's file goes.
    #[tauri::command]
    pub fn transcripts_remove_model(core: Core) {
        set_enabled(&core, false);
        model::remove(&core.transcripts.folder);
        changed(&core);
    }

    #[tauri::command]
    pub fn transcripts_cancel_download(core: Core) {
        cancel_download(&core);
    }

    /// Transcribe: how many were queued.
    #[tauri::command]
    pub fn transcripts_transcribe(core: Core, ids: Vec<String>) -> Result<usize, String> {
        transcribe(&core, &ids)
    }

    #[tauri::command]
    pub fn transcripts_cancel(core: Core, id: String) {
        cancel(&core, &id);
    }

    #[tauri::command]
    pub async fn transcript_read(core: Core<'_>, id: String) -> Result<Transcript, String> {
        read(&core, &id).await
    }

    #[tauri::command]
    pub async fn transcript_save_as(core: Core<'_>, id: String) -> Result<bool, String> {
        save_as(&core, &id).await
    }

    #[tauri::command]
    pub async fn transcript_save(core: Core<'_>, id: String, texts: Vec<String>) -> Result<Transcript, String> {
        save(&core, &id, texts).await
    }

    #[tauri::command]
    pub async fn transcript_export(core: Core<'_>, id: String, texts: Option<Vec<String>>, format: String) -> Result<bool, String> {
        export(&core, &id, texts, &format).await
    }

    #[tauri::command]
    pub async fn transcript_remove(core: Core<'_>, id: String) -> Result<(), String> {
        remove(&core, &id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_media() {
        assert!(is_media("video/mp4", "a.mp4"));
        assert!(is_media("audio/mpeg; x=1", "a"));
        assert!(is_media("application/octet-stream", "talk.M4A"));
        assert!(is_media("", "a.webm"));
        assert!(!is_media("image/png", "a.mp4"));
        assert!(!is_media("application/octet-stream", "a.zip"));
        assert_eq!(transcript_key("2026/12/a.mp4"), "2026/12/a.mp4.vtt");
    }

    #[test]
    fn rewrites_a_page_with_and_without_captions() {
        use crate::share_page::{build_page, data_json, Caption, Kind, Page, PageFile};
        let mut page = Page::new(Kind::Gallery, "en", 1_000);
        let file = |name: &str| PageFile {
            name: name.into(),
            url: format!("https://cdn.example.com/2026/{}?X-Amz-Signature=1", name.replace(' ', "%20")),
            size: 10,
            mime_type: "video/mp4".into(),
            note: Some("Intro".into()),
            ..PageFile::default()
        };
        page.files = Some(vec![file("a.mp4"), file("b b.mp4")]);
        page.title = Some("Demo".into());
        let html = build_page(&page);
        let caption = Caption { url: "https://cdn.example.com/2026/b%20b.mp4.vtt".into(), lang: Some("tr".into()), label: Some("Türkçe".into()) };
        let with = with_captions(&html, "2026/b b.mp4", Some(caption.clone())).unwrap();
        let mut expected = page.clone();
        expected.files.as_mut().unwrap()[1].captions = vec![caption];
        // The same as a page built with the captions from the start.
        assert_eq!(with, build_page(&expected));
        let data = crate::library::gallery_edit::page_data(&with).unwrap();
        assert_eq!(data["files"][1]["captions"][0]["lang"], "tr");
        assert!(data["files"][0].get("captions").is_none());
        // Taken off again: the page as it was.
        let without = with_captions(&with, "2026/b b.mp4", None).unwrap();
        assert_eq!(data_json(&Page::from_data(&crate::library::gallery_edit::page_data(&without).unwrap()).unwrap()), data_json(&page));
        assert!(with_captions(&html, "2026/c.mp4", None).is_none());
    }

    #[test]
    fn queues_each_file_once() {
        let transcripts = Transcripts::new(std::env::temp_dir().join("aktar-transcripts-test"));
        transcripts.enqueue("A");
        transcripts.enqueue("B");
        transcripts.enqueue("A");
        assert_eq!(transcripts.queue.lock().unwrap().len(), 2);
        *transcripts.current.lock().unwrap() = Some(("C".into(), 0.5, Arc::default()));
        transcripts.enqueue("C");
        assert_eq!(transcripts.queue.lock().unwrap().len(), 2, "running already");
        assert!(transcripts.staged("../x").ends_with("x"));
    }
}
