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

pub mod commands;
pub mod document;
#[cfg(windows)]
mod drag_windows;
#[cfg(windows)]
mod grab_windows;
#[cfg(target_os = "linux")]
mod grab_linux;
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

pub fn encode_png(image: &image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut data), image::ImageFormat::Png).map_err(|error| error.to_string())?;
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

    pub fn original(&self, id: &str) -> Option<PathBuf> {
        self.folder(id).map(|folder| folder.join(ORIGINAL))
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
                if is_capture_id(&id) && !entry.path().join(ORIGINAL).exists() {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        removed
    }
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
                let kept = pruning.history.starred_capture_ids();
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
    let source = core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let created_at = core.captures.list().into_iter().find(|(capture, _)| capture == id).map_or_else(crate::util::now_millis, |(_, at)| at);
    let (copy, _) = crate::clipboard::new_capture_file("png").ok_or_else(|| t!("The upload could not be queued."))?;
    std::fs::copy(&source, &copy).map_err(|error| error.to_string())?;
    Ok(UploadInput { capture_id: Some(id.to_string()), ..crate::clipboard::temporary_input(copy, capture_filename(created_at)) })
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

/// Puts the capture's current image on the clipboard.
pub fn copy(core: &SharedCore, id: &str) -> Result<(), String> {
    let path = core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let image = image::open(path).map_err(|error| error.to_string())?.to_rgba8();
    crate::clipboard::copy_rgba(&image)
}

/// "Save…": a PNG or JPEG copy wherever the user picks.
pub async fn save_as(core: &SharedCore, id: &str) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let path = core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let created_at = core.captures.list().into_iter().find(|(capture, _)| capture == id).map_or_else(crate::util::now_millis, |(_, at)| at);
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
        "edit" => ui::open_editor(&core.app, id, None),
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
