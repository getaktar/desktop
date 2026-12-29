//! Aktar's own capture and editor (the Mac repo's docs/capture-editor.md):
//! the overlay that freezes the screens and picks an area (`overlay`), the
//! captures folder every capture is kept in (`CaptureStore`), the editor's
//! document (`document`), and the windows around them (`ui`: editor, pins,
//! the quick access card, the countdown).
//!
//! Every capture lives in `Captures/<id>/` in the app's local data folder
//! (`%LOCALAPPDATA%\com.getaktar.windows\Captures` on Windows,
//! `~/.local/share/com.getaktar.windows/Captures` on Linux): `original.png`
//! as captured, `document.json` once edited, `rendered.png` as last
//! exported, and `thumbnail.png`, a small copy for Recent Captures and the
//! quick access card (desktop only, made again when missing). Uploads made
//! from a capture keep its id (`UploadRecord::capture_id`) for Edit Again.
//!
//! A screen recording (`crate::recording`) is a capture too:
//! `recording.mp4` (or `recording.webm`), its first frame as `original.png`
//! (dated when the recording started, which names it), and
//! `recording.json` with its length. Edit and Pin don't apply to it.

pub mod combine;
pub mod commands;
pub mod document;
#[cfg(windows)]
mod drag_windows;
#[cfg(windows)]
pub(crate) mod grab_windows;
#[cfg(target_os = "linux")]
pub(crate) mod grab_linux;
pub mod overlay;
pub mod scrolling;
pub mod steps;
pub mod stitch;
pub mod ui;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::SharedCore;
use crate::quick_share::Origin;
use crate::t;
use crate::uploads::UploadInput;

/// "After a capture": what Enter (the overlay's default action) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AfterCapture {
    /// Upload right away (today's behaviour).
    #[default]
    Upload,
    /// Show the quick access card.
    QuickAccess,
    /// Open the editor.
    Editor,
}

/// Reads "After a capture", falling back to Upload for a value a newer
/// version wrote.
pub fn lenient_after_capture<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<AfterCapture, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// "Capture delay" choices, in seconds.
pub const DELAYS: [u32; 4] = [0, 3, 5, 10];
/// "Keep captures for" choices, in days; 0 keeps them.
pub const KEEP_DAYS: [u32; 4] = [7, 30, 90, 0];
pub const DEFAULT_KEEP_DAYS: u32 = 30;
/// How many captures Recent Captures lists.
pub const RECENT_COUNT: usize = 20;
/// The longest side of `thumbnail.png`.
const THUMBNAIL_SIZE: u32 = 320;

const ORIGINAL: &str = "original.png";
const DOCUMENT: &str = "document.json";
const RENDERED: &str = "rendered.png";
const THUMBNAIL: &str = "thumbnail.png";
/// Combine's images, one file per `image` item.
const LAYERS: &str = "layers";
const RECORDING_INFO: &str = "recording.json";
/// The recording's file, by extension.
const RECORDINGS: [&str; 2] = ["recording.mp4", "recording.webm"];
/// The trim editor's edit list (the Mac repo's docs/recording-tools.md,
/// part 3) and the video it made; the recording itself stays as it was.
const EDITS: &str = "edits.json";
const EDITED: [&str; 2] = ["edited.mp4", "edited.webm"];
/// A GIF recording's GIF, made when it's first needed here (Copy, Save).
const GIF: &str = "recording.gif";
/// The longest side of a recording's still.
const RECORDING_STILL_SIZE: u32 = 1280;

/// `recording.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordingInfo {
    duration_seconds: f64,
    /// "gif" for Record as GIF: the GIF is what's uploaded, copied and
    /// saved; the video stays as its source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<String>,
}

/// A capture in the folder, as Recent Captures and the quick access card
/// show it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureInfo {
    pub id: String,
    /// Unix milliseconds when it was captured.
    pub created_at: i64,
    /// It has a document (it was edited).
    pub edited: bool,
    /// The newest upload made from it, if any: its link and history id.
    pub url: Option<String>,
    pub record_id: Option<String>,
    pub width: u32,
    pub height: u32,
    /// A screen recording: its length in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// A recording made with Record as GIF.
    pub gif: bool,
}

/// The captures folder.
pub struct CaptureStore {
    root: PathBuf,
}

/// A capture id is a UUID and nothing else, so it never leaves the folder.
pub fn is_capture_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok() && id.len() == 36 && !id.contains(['/', '\\', '.'])
}

/// "Screenshot 2026-12-08 at 14.03.12.png", as captures are named.
pub fn capture_filename(created_at: i64) -> String {
    let time = chrono::DateTime::from_timestamp_millis(created_at).unwrap_or_default().with_timezone(&chrono::Local);
    format!("Screenshot {}.png", time.format("%Y-%m-%d at %H.%M.%S"))
}

fn write_atomically(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("{}.part", crate::util::new_id()));
    std::fs::write(&temporary, data)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// A PNG encoder for screenshots: one filter for every row instead of
/// trying all five on each takes a fraction of the time, for about the
/// same size.
pub fn fast_png<W: std::io::Write>(writer: W) -> image::codecs::png::PngEncoder<W> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    PngEncoder::new_with_quality(writer, CompressionType::Fast, FilterType::Sub)
}

pub fn encode_png(image: &image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    image.write_with_encoder(fast_png(&mut data)).map_err(|error| error.to_string())?;
    Ok(data)
}

impl CaptureStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    #[cfg(test)]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The capture's folder, when the id is a capture id and it's there.
    pub fn folder(&self, id: &str) -> Option<PathBuf> {
        is_capture_id(id).then(|| self.root.join(id)).filter(|folder| folder.join(ORIGINAL).is_file())
    }

    pub fn exists(&self, id: &str) -> bool {
        self.folder(id).is_some()
    }

    /// A new capture from a PNG; returns its id.
    pub fn create(&self, png: &[u8]) -> std::io::Result<String> {
        let id = uuid::Uuid::new_v4().to_string().to_uppercase();
        let folder = self.root.join(&id);
        std::fs::create_dir_all(&folder)?;
        write_atomically(&folder.join(ORIGINAL), png)?;
        Ok(id)
    }

    /// Combine's capture (`combine`): the background as the original, the
    /// layers' files, and the document that places them.
    /// `rendered` is the images flattened on the background, so the capture
    /// looks right before its first edit too.
    pub fn create_combined(&self, background: &[u8], rendered: &[u8], layers: &[(String, Vec<u8>)], document: &document::Document) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string().to_uppercase();
        let folder = self.root.join(&id);
        let written = (|| -> Result<(), String> {
            std::fs::create_dir_all(folder.join(LAYERS)).map_err(|error| error.to_string())?;
            for (src, png) in layers {
                if !document::is_layer_source(src) {
                    return Err(format!("Not a layer: {src}"));
                }
                write_atomically(&folder.join(src), png).map_err(|error| error.to_string())?;
            }
            let json = serde_json::to_vec_pretty(document).map_err(|error| error.to_string())?;
            write_atomically(&folder.join(DOCUMENT), &json).map_err(|error| error.to_string())?;
            write_atomically(&folder.join(RENDERED), rendered).map_err(|error| error.to_string())?;
            // The original last: a folder is a capture once it has one.
            write_atomically(&folder.join(ORIGINAL), background).map_err(|error| error.to_string())
        })();
        if let Err(error) = written {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(error);
        }
        Ok(id)
    }

    /// A layer's file (an `image` item's `src`), when it's there.
    pub fn layer(&self, id: &str, src: &str) -> Option<PathBuf> {
        document::is_layer_source(src).then(|| self.folder(id)).flatten().map(|folder| folder.join(src)).filter(|path| path.is_file())
    }

    pub fn original(&self, id: &str) -> Option<PathBuf> {
        self.folder(id).map(|folder| folder.join(ORIGINAL))
    }

    /// A new capture folder for a recording being made; returns its id
    /// and the file to record to. It's a capture once `add_recording` gave
    /// it its still.
    pub fn new_recording(&self, extension: &str) -> std::io::Result<(String, PathBuf)> {
        let id = uuid::Uuid::new_v4().to_string().to_uppercase();
        let folder = self.root.join(&id);
        std::fs::create_dir_all(&folder)?;
        let name = if extension == "webm" { RECORDINGS[1] } else { RECORDINGS[0] };
        Ok((id, folder.join(name)))
    }

    /// The recording is closed: its first frame becomes the capture's
    /// still, dated `started_at` (Unix milliseconds), and its length is
    /// kept.
    pub fn add_recording(&self, id: &str, still: &image::RgbaImage, started_at: i64, duration: f64, gif: bool) -> Result<(), String> {
        if !is_capture_id(id) {
            return Err("Not a capture".into());
        }
        let folder = self.root.join(id);
        if !RECORDINGS.iter().any(|name| folder.join(name).is_file()) {
            return Err(crate::t!("This capture is no longer on this PC."));
        }
        let small = if still.width().max(still.height()) > RECORDING_STILL_SIZE {
            image::DynamicImage::ImageRgba8(still.clone()).thumbnail(RECORDING_STILL_SIZE, RECORDING_STILL_SIZE).to_rgba8()
        } else {
            still.clone()
        };
        let info = RecordingInfo { duration_seconds: (duration * 10.0).round() / 10.0, format: gif.then(|| "gif".to_string()) };
        let info = serde_json::to_vec(&info).map_err(|error| error.to_string())?;
        write_atomically(&folder.join(RECORDING_INFO), &info).map_err(|error| error.to_string())?;
        let original = folder.join(ORIGINAL);
        write_atomically(&original, &encode_png(&small)?).map_err(|error| error.to_string())?;
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_millis(started_at.max(0) as u64);
        std::fs::File::options().write(true).open(&original).and_then(|file| file.set_modified(when)).map_err(|error| error.to_string())
    }

    /// A recording's file, when the capture is one.
    pub fn recording(&self, id: &str) -> Option<PathBuf> {
        let folder = self.folder(id)?;
        RECORDINGS.iter().map(|name| folder.join(name)).find(|path| path.is_file())
    }

    fn recording_info(folder: &Path) -> Option<RecordingInfo> {
        let data = std::fs::read(folder.join(RECORDING_INFO)).ok()?;
        serde_json::from_slice::<RecordingInfo>(&data).ok()
    }

    fn recording_duration(folder: &Path) -> Option<f64> {
        Self::recording_info(folder).map(|info| info.duration_seconds)
    }

    /// The recording's length as recording.json keeps it.
    pub fn duration(&self, id: &str) -> Option<f64> {
        Self::recording_duration(&self.folder(id)?)
    }

    /// A recording made with Record as GIF.
    pub fn is_gif_recording(&self, id: &str) -> bool {
        self.folder(id).and_then(|folder| Self::recording_info(&folder)).is_some_and(|info| info.format.as_deref() == Some("gif"))
    }

    /// The trim editor's edits, when it saved some.
    pub fn edits(&self, id: &str) -> Option<crate::video_edit::edits::Edits> {
        let data = std::fs::read(self.folder(id)?.join(EDITS)).ok()?;
        serde_json::from_slice::<crate::video_edit::edits::Edits>(&data).ok().map(crate::video_edit::edits::Edits::normalized)
    }

    /// Keeps the edits; with no change the edited video goes.
    pub fn save_edits(&self, id: &str, edits: &crate::video_edit::edits::Edits) -> Result<(), String> {
        let folder = self.folder(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
        if edits.is_unchanged() {
            let _ = std::fs::remove_file(folder.join(EDITS));
            self.remove_edited(id);
            return Ok(());
        }
        let json = serde_json::to_vec_pretty(edits).map_err(|error| error.to_string())?;
        write_atomically(&folder.join(EDITS), &json).map_err(|error| error.to_string())
    }

    /// The trim editor's video, when it made one.
    pub fn edited_video(&self, id: &str) -> Option<PathBuf> {
        let folder = self.folder(id)?;
        EDITED.iter().map(|name| folder.join(name)).find(|path| path.is_file())
    }

    /// Where the trim editor writes its video (`extension`: mp4 or webm).
    pub fn edited_path(&self, id: &str, extension: &str) -> Option<PathBuf> {
        Some(self.folder(id)?.join(if extension == "webm" { EDITED[1] } else { EDITED[0] }))
    }

    /// Drops the trim editor's video (and a GIF made from it).
    pub fn remove_edited(&self, id: &str) {
        if let Some(folder) = self.folder(id) {
            for name in EDITED.iter().chain([&GIF]) {
                let _ = std::fs::remove_file(folder.join(name));
            }
        }
    }

    /// The video as it is now: the trim editor's, else the recording.
    pub fn current_video(&self, id: &str) -> Option<PathBuf> {
        self.edited_video(id).or_else(|| self.recording(id))
    }

    /// A GIF recording's GIF, when it was made already.
    pub fn gif(&self, id: &str) -> Option<PathBuf> {
        Some(self.folder(id)?.join(GIF)).filter(|path| path.is_file())
    }

    pub fn gif_path(&self, id: &str) -> Option<PathBuf> {
        Some(self.folder(id)?.join(GIF))
    }

    /// The image as it is now: the last export, else the original.
    pub fn current_image(&self, id: &str) -> Option<PathBuf> {
        let folder = self.folder(id)?;
        let rendered = folder.join(RENDERED);
        Some(if rendered.is_file() { rendered } else { folder.join(ORIGINAL) })
    }

    pub fn document(&self, id: &str) -> Option<document::Document> {
        let data = std::fs::read(self.folder(id)?.join(DOCUMENT)).ok()?;
        document::Document::from_slice(&data).ok()
    }

    /// The editor's export: its document and the flat image, written
    /// together (the thumbnail is made again from the new image).
    pub fn save_edit(&self, id: &str, document: &document::Document, png: &[u8]) -> Result<(), String> {
        let folder = self.folder(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
        if document.is_read_only() {
            return Err(t!("This capture was edited with a newer version of Aktar. Update Aktar to change it."));
        }
        // The image is the document's export: the size its crop and
        // backdrop make.
        let canvas = document.canvas();
        let size = image::ImageReader::new(std::io::Cursor::new(png)).with_guessed_format().ok().and_then(|reader| reader.into_dimensions().ok());
        if size != Some((canvas.width.max(0) as u32, canvas.height.max(0) as u32)) {
            return Err(format!("The export is {size:?}, its document says {}x{}", canvas.width, canvas.height));
        }
        let json = serde_json::to_vec_pretty(document).map_err(|error| error.to_string())?;
        write_atomically(&folder.join(RENDERED), png).map_err(|error| error.to_string())?;
        write_atomically(&folder.join(DOCUMENT), &json).map_err(|error| error.to_string())?;
        let _ = std::fs::remove_file(folder.join(THUMBNAIL));
        Ok(())
    }

    /// When it was captured: the original's write time.
    fn created_at(folder: &Path) -> Option<i64> {
        let modified = std::fs::metadata(folder.join(ORIGINAL)).ok()?.modified().ok()?;
        Some(modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64)
    }

    /// When one capture was made, without looking at the others.
    pub fn created(&self, id: &str) -> Option<i64> {
        Self::created_at(&self.folder(id)?)
    }

    /// When it last changed: the newest of its files (an edit keeps a
    /// capture longer, as on the Mac).
    fn last_change(folder: &Path) -> Option<i64> {
        [ORIGINAL, DOCUMENT, RENDERED]
            .iter()
            .filter_map(|name| std::fs::metadata(folder.join(name)).ok()?.modified().ok())
            .max()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|age| age.as_millis() as i64)
    }

    /// Every capture's id and time, newest first.
    pub fn list(&self) -> Vec<(String, i64)> {
        let Ok(entries) = std::fs::read_dir(&self.root) else { return Vec::new() };
        let mut captures: Vec<(String, i64)> = entries
            .flatten()
            .filter_map(|entry| {
                let id = entry.file_name().to_string_lossy().into_owned();
                if !is_capture_id(&id) {
                    return None;
                }
                Some((id, Self::created_at(&entry.path())?))
            })
            .collect();
        captures.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        captures
    }

    /// The ids of every capture in the folder.
    pub fn ids(&self) -> HashSet<String> {
        self.list().into_iter().map(|(id, _)| id).collect()
    }

    pub fn info(&self, id: &str, latest: Option<&crate::history::UploadRecord>) -> Option<CaptureInfo> {
        let folder = self.folder(id)?;
        let image = if folder.join(RENDERED).is_file() { folder.join(RENDERED) } else { folder.join(ORIGINAL) };
        let (width, height) = image::image_dimensions(&image).unwrap_or((0, 0));
        Some(CaptureInfo {
            id: id.to_string(),
            created_at: Self::created_at(&folder).unwrap_or(0),
            edited: folder.join(DOCUMENT).is_file(),
            url: latest.map(|record| record.short_url.clone().unwrap_or_else(|| record.public_url.clone())),
            record_id: latest.map(|record| record.id.clone()),
            width,
            height,
            duration: RECORDINGS.iter().any(|name| folder.join(name).is_file()).then(|| {
                // The trim editor's length once it made a video.
                self.edits(id).filter(|_| EDITED.iter().any(|name| folder.join(name).is_file())).map(|edits| edits.output_duration()).unwrap_or_else(|| Self::recording_duration(&folder).unwrap_or(0.0))
            }),
            gif: Self::recording_info(&folder).is_some_and(|info| info.format.as_deref() == Some("gif")),
        })
    }

    /// A small PNG of the current image, made once and kept.
    pub fn thumbnail(&self, id: &str) -> Option<Vec<u8>> {
        let folder = self.folder(id)?;
        let path = folder.join(THUMBNAIL);
        if let Ok(data) = std::fs::read(&path) {
            return Some(data);
        }
        let image = image::open(self.current_image(id)?).ok()?;
        let small = if image.width().max(image.height()) > THUMBNAIL_SIZE { image.thumbnail(THUMBNAIL_SIZE, THUMBNAIL_SIZE) } else { image }.to_rgba8();
        let data = encode_png(&small).ok()?;
        let _ = write_atomically(&path, &data);
        Some(data)
    }

    /// Deletes captures not changed for `keep_days` (0 keeps them all), except
    /// those in `kept` (a starred upload's). Returns how many went.
    pub fn prune(&self, keep_days: u32, now: i64, kept: &HashSet<String>) -> usize {
        if keep_days == 0 {
            return 0;
        }
        let cutoff = now - i64::from(keep_days) * 24 * 60 * 60 * 1000;
        let mut removed = 0;
        for (id, created_at) in self.list() {
            let changed_at = Self::last_change(&self.root.join(&id)).unwrap_or(created_at);
            if changed_at < cutoff && !kept.contains(&id) && std::fs::remove_dir_all(self.root.join(&id)).is_ok() {
                removed += 1;
            }
        }
        // Folders left half-made (no original) by a crash.
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let id = entry.file_name().to_string_lossy().into_owned();
                if is_capture_id(&id) && !entry.path().join(ORIGINAL).exists() && !kept.contains(&id) {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        removed
    }
}

/// Keeps a window (a recording's control bar) out of screen captures.
#[cfg(windows)]
pub fn exclude_from_capture(hwnd: isize) -> bool {
    grab_windows::exclude_from_capture(hwnd)
}

/// Recent Captures: the newest captures with their uploads.
pub fn recent(core: &SharedCore) -> Vec<CaptureInfo> {
    core.captures
        .list()
        .into_iter()
        .take(RECENT_COUNT)
        .filter_map(|(id, _)| core.captures.info(&id, core.history.latest_for_capture(&id).as_ref()))
        .collect()
}

pub fn info(core: &SharedCore, id: &str) -> Option<CaptureInfo> {
    core.captures.info(id, core.history.latest_for_capture(id).as_ref())
}

/// "Keep captures for", on start and once a day.
pub fn schedule_cleanup(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let pruning = core.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                let days = pruning.settings.get().keep_captures_days;
                let mut kept = pruning.history.starred_capture_ids();
                // The recording being made has no still yet.
                kept.extend(crate::recording::session::current_capture_id());
                let removed = pruning.captures.prune(days, crate::util::now_millis(), &kept);
                if removed > 0 {
                    log::info!("Removed {removed} captures older than {days} days");
                    changed(&pruning);
                }
            })
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
        }
    });
}

/// The captures changed: the tray's Recent Captures and the windows that
/// list them follow.
pub fn changed(core: &SharedCore) {
    core.emit(EVENT_CAPTURES_CHANGED, ());
    let app = core.app.clone();
    let _ = core.app.run_on_main_thread(move || crate::tray::refresh_menu(&app));
}

/// Emitted when captures were added, edited, uploaded or removed.
pub const EVENT_CAPTURES_CHANGED: &str = "captures-changed";

// MARK: - Actions

/// Uploads the capture as it is now (the edited image, once edited),
/// named like captures are, with the capture's id on its record.
pub fn upload(core: &SharedCore, id: &str, origin: Origin) -> Result<(), String> {
    let input = upload_input(core, id)?;
    crate::uploads::enqueue_with(core, vec![input], None, origin);
    Ok(())
}

/// The capture as it is now, copied to the temp folder as an upload that
/// keeps the capture's id.
pub fn upload_input(core: &SharedCore, id: &str) -> Result<UploadInput, String> {
    if let Some(input) = recording_input(core, id) {
        return Ok(input);
    }
    let source = core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let created_at = core.captures.created(id).unwrap_or_else(crate::util::now_millis);
    let (copy, _) = crate::clipboard::new_capture_file("png").ok_or_else(|| t!("The upload could not be queued."))?;
    std::fs::copy(&source, &copy).map_err(|error| error.to_string())?;
    Ok(UploadInput { capture_id: Some(id.to_string()), ..crate::clipboard::temporary_input(copy, capture_filename(created_at)) })
}

/// A recording goes up from the captures folder itself (no copy of a
/// file that may be big), named as macOS names its recordings.
/// The trim editor's video when it made one (docs/recording-tools.md,
/// part 3); a GIF recording's upload makes its GIF first (part 1).
pub fn recording_input(core: &SharedCore, id: &str) -> Option<UploadInput> {
    let path = core.captures.current_video(id)?;
    let created_at = core.captures.created(id).unwrap_or_else(crate::util::now_millis);
    let extension = path.extension().and_then(|extension| extension.to_str()).unwrap_or("mp4").to_string();
    // A GIF made already (Copy, Save) goes up as it is.
    if core.captures.is_gif_recording(id) {
        if let Some(gif) = core.captures.gif(id) {
            return Some(UploadInput {
                original_filename: crate::recording::filename(created_at, "gif"),
                capture_id: Some(id.to_string()),
                ..UploadInput::from_path(gif)
            });
        }
    }
    Some(UploadInput {
        original_filename: crate::recording::filename(created_at, &extension),
        capture_id: Some(id.to_string()),
        make_gif: core.captures.is_gif_recording(id).then(|| core.settings.get().recording.gif),
        ..UploadInput::from_path(path)
    })
}

/// "Convert to GIF": the capture's video as a GIF upload.
pub fn gif_input(core: &SharedCore, id: &str) -> Option<UploadInput> {
    let mut input = recording_input(core, id)?;
    if input.make_gif.is_none() && input.original_filename.ends_with(".gif") {
        return Some(input);
    }
    input.make_gif = Some(core.settings.get().recording.gif);
    Some(input)
}

/// The edited image goes up over the record's file (Replace File): same
/// key, same link. A JPEG for a key that ends in .jpg or .jpeg, else the
/// PNG under the key's own name, as Replace File does with any file.
pub fn replace(core: &SharedCore, id: &str, record_id: &str) -> Result<(), String> {
    let source = core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let record = core.history.get(record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let key = record.object_key.to_ascii_lowercase();
    let extension = if key.ends_with(".jpg") || key.ends_with(".jpeg") { "jpg" } else { "png" };
    let (copy, _) = crate::clipboard::new_capture_file(extension).ok_or_else(|| t!("The upload could not be queued."))?;
    write_as(&source, &copy)?;
    crate::uploads::replace_upload_temporary(core, record_id, copy).map(drop)
}

/// A recording's file as it's copied and saved: the trim editor's video,
/// or for Record as GIF its GIF, made here once and kept. Blocks.
pub fn recording_file(core: &SharedCore, id: &str) -> Option<Result<PathBuf, String>> {
    let video = core.captures.current_video(id)?;
    if !core.captures.is_gif_recording(id) {
        return Some(Ok(video));
    }
    if let Some(gif) = core.captures.gif(id) {
        return Some(Ok(gif));
    }
    let target = core.captures.gif_path(id)?;
    let partial = target.with_extension("gif.part");
    let made = crate::gif_maker::make(&video, &partial, &core.settings.get().recording.gif, &|_| {}, &aktar_gif_core::CancelFlag::new())
        .and_then(|_| std::fs::rename(&partial, &target).map_err(|error| error.to_string()));
    Some(made.map(|_| target))
}

/// Puts the capture's current image on the clipboard.
pub fn copy(core: &SharedCore, id: &str) -> Result<(), String> {
    // A recording: the file itself.
    if let Some(path) = recording_file(core, id) {
        let path = path?;
        return crate::clipboard::with(|clipboard| clipboard.set().file_list(&[path])).map_err(|error| error.to_string())?.map_err(|error| error.to_string());
    }
    let path = core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let image = image::open(path).map_err(|error| error.to_string())?.to_rgba8();
    crate::clipboard::copy_rgba(&image)
}

/// "Save…": a PNG or JPEG copy wherever the user picks.
pub async fn save_as(core: &SharedCore, id: &str) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let path = core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let created_at = core.captures.created(id).unwrap_or_else(crate::util::now_millis);
    // A recording: a copy of its file.
    if core.captures.recording(id).is_some() {
        let (making, capture) = (core.clone(), id.to_string());
        let recording = tauri::async_runtime::spawn_blocking(move || recording_file(&making, &capture)).await.map_err(|error| error.to_string())?.ok_or_else(|| t!("This capture is no longer on this PC."))??;
        let extension = recording.extension().and_then(|extension| extension.to_str()).unwrap_or("mp4").to_string();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        core.app.dialog().file().set_file_name(crate::recording::filename(created_at, &extension)).add_filter(extension.to_uppercase(), &[extension.as_str()]).save_file(move |path| {
            let _ = sender.send(path);
        });
        let Some(target) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
        let target = target.into_path().map_err(|error| error.to_string())?;
        tauri::async_runtime::spawn_blocking(move || std::fs::copy(&recording, &target)).await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
        return Ok(true);
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    core.app
        .dialog()
        .file()
        .set_file_name(capture_filename(created_at))
        .add_filter("PNG", &["png"])
        .add_filter("JPEG", &["jpg", "jpeg"])
        .save_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(target) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
    let target = target.into_path().map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || write_as(&path, &target)).await.map_err(|error| error.to_string())??;
    Ok(true)
}

/// Writes the PNG at `source` to `target`, as a JPEG (on white) when its
/// extension says so.
pub fn write_as(source: &Path, target: &Path) -> Result<(), String> {
    let jpeg = target.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| {
        let extension = extension.to_ascii_lowercase();
        extension == "jpg" || extension == "jpeg"
    });
    if !jpeg {
        let target = if target.extension().is_none() { target.with_extension("png") } else { target.to_path_buf() };
        return std::fs::copy(source, target).map(drop).map_err(|error| error.to_string());
    }
    let image = image::open(source).map_err(|error| error.to_string())?.to_rgba8();
    let flattened = flatten_on_white(&image);
    let mut file = std::io::BufWriter::new(std::fs::File::create(target).map_err(|error| error.to_string())?);
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 92);
    flattened.write_with_encoder(encoder).map_err(|error| error.to_string())
}

/// JPEG has no transparency: the backdrop's rounded corners go white.
pub fn flatten_on_white(image: &image::RgbaImage) -> image::RgbImage {
    image::RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0;
        let blend = |channel: u8| ((u16::from(channel) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        image::Rgb([blend(r), blend(g), blend(b)])
    })
}

/// Runs an action on a capture by name (the overlay's toolbar, the quick
/// access card, Recent Captures, pins): `upload`, `copyLink`, `copy`,
/// `edit`, `pin`, `save`.
pub async fn run_action(core: &SharedCore, id: &str, action: &str, origin: Origin) -> Result<(), String> {
    match action {
        "upload" => upload(core, id, origin)?,
        "copyLink" => {
            let url = info(core, id).and_then(|info| info.url).ok_or_else(|| t!("This capture isn’t uploaded yet."))?;
            crate::clipboard::copy(&url);
        }
        "copy" => {
            let core = core.clone();
            let id = id.to_string();
            tauri::async_runtime::spawn_blocking(move || copy(&core, &id)).await.map_err(|error| error.to_string())??;
        }
        // A recording opens the trim editor; it can't be pinned.
        "pin" if core.captures.recording(id).is_some() => return Err(t!("Not available for recordings")),
        "edit" if core.captures.recording(id).is_some() => ui::open_video_editor(&core.app, id, None),
        "edit" => ui::open_editor(&core.app, id, None),
        // Convert to GIF (docs/recording-tools.md, part 1): a new upload.
        "gif" => {
            let input = gif_input(core, id).ok_or_else(|| t!("Only videos can be made into GIFs."))?;
            let seconds = core.captures.info(id, None).and_then(|info| info.duration).unwrap_or(0.0);
            if !crate::gif_maker::confirm_long(core, seconds).await {
                return Ok(());
            }
            crate::uploads::enqueue_with(core, vec![input], None, origin);
        }
        "pin" => ui::open_pin(&core.app, id, None),
        "save" => {
            save_as(core, id).await?;
        }
        other => return Err(format!("Unknown action {other}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> CaptureStore {
        CaptureStore::new(std::env::temp_dir().join(format!("aktar-captures-test-{}", crate::util::new_id())))
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        encode_png(&image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]))).unwrap()
    }

    #[test]
    fn creates_lists_and_edits_captures() {
        let store = store();
        let id = store.create(&png(40, 30)).unwrap();
        assert!(is_capture_id(&id) && store.exists(&id));
        assert_eq!(store.current_image(&id), store.original(&id));
        assert!(store.document(&id).is_none());
        let info = store.info(&id, None).unwrap();
        assert_eq!((info.width, info.height, info.edited, info.url), (40, 30, false, None));

        let document = document::Document::new(40, 30, 1.0, "2026-12-08T10:00:00Z");
        assert!(store.save_edit(&id, &document, &png(20, 10)).is_err(), "not the document's size");
        let mut document = document;
        document.crop = Some(document::Rect { x: 5.0, y: 5.0, width: 20.0, height: 10.0, extra: Default::default() });
        store.save_edit(&id, &document, &png(20, 10)).unwrap();
        assert_eq!(store.document(&id), Some(document.clone()));
        assert!(store.current_image(&id).unwrap().ends_with(RENDERED));
        let info = store.info(&id, None).unwrap();
        assert_eq!((info.width, info.height, info.edited), (20, 10, true));
        let thumbnail = store.thumbnail(&id).unwrap();
        assert_eq!(image::load_from_memory(&thumbnail).unwrap().width(), 20);

        // A newer version's document is never saved over.
        let mut newer = document;
        newer.version = 2;
        assert!(store.save_edit(&id, &newer, &png(1, 1)).is_err());
        assert_eq!(store.list().len(), 1);
        let _ = std::fs::remove_dir_all(store.root());
    }

    #[test]
    fn keeps_recordings() {
        let store = store();
        let (id, path) = store.new_recording("mp4").unwrap();
        assert!(path.ends_with("recording.mp4"));
        // Being recorded: no still yet, so not a capture, but not pruned
        // while kept.
        assert!(!store.exists(&id));
        let kept: HashSet<String> = [id.clone()].into();
        store.prune(30, crate::util::now_millis(), &kept);
        assert!(path.parent().unwrap().is_dir());
        std::fs::write(&path, b"movie").unwrap();
        assert!(store.add_recording("../x", &image::RgbaImage::new(2, 2), 0, 1.0, false).is_err());
        let started_at = 1_765_000_000_000;
        store.add_recording(&id, &image::RgbaImage::from_pixel(2000, 1000, image::Rgba([1, 2, 3, 255])), started_at, 12.345, false).unwrap();
        assert_eq!(store.recording(&id), Some(path.clone()));
        let info = store.info(&id, None).unwrap();
        assert_eq!((info.width, info.height, info.duration, info.created_at), (1280, 640, Some(12.3), started_at));
        assert_eq!(store.list(), vec![(id.clone(), started_at)]);
        assert_eq!(store.created(&id), Some(started_at));
        assert_eq!(store.created("../x"), None);
        // A screenshot isn't a recording.
        let shot = store.create(&png(4, 4)).unwrap();
        assert_eq!(store.recording(&shot), None);
        assert_eq!(store.info(&shot, None).unwrap().duration, None);
        let _ = std::fs::remove_dir_all(store.root());
    }

    #[test]
    fn ids_never_leave_the_folder() {
        let store = store();
        for id in ["../x", "", "a/b", "..", "C:\\x", "not-a-uuid"] {
            assert!(store.folder(id).is_none(), "{id}");
            assert!(!is_capture_id(id));
        }
    }

    #[test]
    fn prunes_old_captures_but_keeps_starred_ones() {
        let store = store();
        let old = store.create(&png(2, 2)).unwrap();
        let starred = store.create(&png(2, 2)).unwrap();
        let now = crate::util::now_millis();
        let later = now + 31 * 24 * 60 * 60 * 1000;
        let kept: HashSet<String> = [starred.clone()].into();
        assert_eq!(store.prune(0, later, &kept), 0, "forever keeps them");
        assert_eq!(store.prune(90, later, &kept), 0, "not 90 days old yet");
        assert_eq!(store.prune(30, later, &kept), 1);
        assert!(!store.exists(&old) && store.exists(&starred));
        let _ = std::fs::remove_dir_all(store.root());
    }

    #[test]
    fn names_and_jpeg_export() {
        assert!(capture_filename(0).starts_with("Screenshot ") && capture_filename(0).ends_with(".png"));
        let transparent = image::RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 0]));
        assert_eq!(flatten_on_white(&transparent).get_pixel(0, 0).0, [255, 255, 255]);
        let folder = std::env::temp_dir().join(format!("aktar-write-as-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("a.png");
        std::fs::write(&source, png(3, 3)).unwrap();
        write_as(&source, &folder.join("b.jpg")).unwrap();
        assert_eq!(image::ImageFormat::from_path(folder.join("b.jpg")).unwrap(), image::ImageFormat::Jpeg);
        assert!(image::open(folder.join("b.jpg")).is_ok());
        write_as(&source, &folder.join("c")).unwrap();
        assert!(folder.join("c.png").is_file());
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn after_capture_reads_leniently() {
        #[derive(Deserialize)]
        struct Holder {
            #[serde(deserialize_with = "lenient_after_capture")]
            value: AfterCapture,
        }
        let holder: Holder = serde_json::from_str(r#"{"value":"quickAccess"}"#).unwrap();
        assert_eq!(holder.value, AfterCapture::QuickAccess);
        let holder: Holder = serde_json::from_str(r#"{"value":"somethingNew"}"#).unwrap();
        assert_eq!(holder.value, AfterCapture::Upload);
    }
}
