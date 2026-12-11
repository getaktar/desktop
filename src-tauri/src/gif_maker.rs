//! GIFs made from videos (the Mac repo's docs/recording-tools.md, part 1):
//! Record as GIF (the recording becomes a GIF at Stop), Convert to GIF (a
//! video in Recent Captures, the quick access card, the trim editor, the
//! Library) and the local API. A GIF is never recorded frame by frame: the
//! video is decoded (`media_processing::read_frames`, frames already at the
//! GIF's size) and handed to the shared encoder in crates/gif-core.
//!
//! The upload pipeline makes the GIF when an upload asks for one
//! (`UploadInput::make_gif`), showing "Making GIF... 40%" in the panel,
//! and the GIF goes up instead of the video, as a new upload.

use std::path::{Path, PathBuf};

use aktar_gif_core::{CancelFlag, GifEncoder, GifError, GifOptions, PixelFormat};
use serde::{Deserialize, Serialize};

use crate::t;

/// Past this many seconds a GIF asks first.
pub const LONG_GIF_SECONDS: f64 = 60.0;
pub const FRAME_RATES: [u32; 4] = aktar_gif_core::FRAME_RATES;
/// 0 is the video's own width.
pub const WIDTHS: [u32; 5] = aktar_gif_core::MAX_WIDTHS;

/// Settings > Screen Recording > GIF. Every field reads leniently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GifSettings {
    #[serde(deserialize_with = "lenient_frame_rate")]
    pub frame_rate: u32,
    /// The widest the GIF may be; 0 for the video's width. Never upscaled.
    #[serde(deserialize_with = "lenient_width")]
    pub width: u32,
    #[serde(deserialize_with = "lenient_quality")]
    pub quality: GifQuality,
    #[serde(deserialize_with = "lenient_true")]
    pub loops: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GifQuality {
    /// One palette per scene, no dithering.
    #[default]
    Standard,
    /// A palette per frame with dithering.
    High,
}

impl Default for GifSettings {
    fn default() -> Self {
        Self { frame_rate: 15, width: 960, quality: GifQuality::Standard, loops: true }
    }
}

fn lenient_frame_rate<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_u64().and_then(|rate| u32::try_from(rate).ok()).filter(|rate| FRAME_RATES.contains(rate)).unwrap_or(15))
}

fn lenient_width<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_u64().and_then(|width| u32::try_from(width).ok()).filter(|width| WIDTHS.contains(width)).unwrap_or(960))
}

fn lenient_quality<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<GifQuality, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

fn lenient_true<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_bool().unwrap_or(true))
}

impl GifSettings {
    pub fn options(&self) -> GifOptions {
        GifOptions {
            fps: self.frame_rate,
            max_width: self.width,
            quality: match self.quality {
                GifQuality::Standard => aktar_gif_core::Quality::Standard,
                GifQuality::High => aktar_gif_core::Quality::High,
            },
            loop_forever: self.loops,
            max_bytes: aktar_gif_core::DEFAULT_MAX_BYTES,
        }
    }
}

/// `Screen Recording ... .mp4` becomes `Screen Recording ... .gif`.
pub fn gif_name(filename: &str) -> String {
    crate::media_processing::renamed(filename, "gif")
}

/// What the user reads when a GIF couldn't be made.
pub fn message(error: &GifError) -> String {
    match error {
        GifError::TooLarge { limit_bytes } => t!("The GIF would be larger than {0} MB. Try a shorter part, a smaller width or a lower frame rate.", limit_bytes / 1_000_000),
        GifError::Cancelled => t!("Cancelled"),
        other => t!("The GIF couldn’t be made: {0}", other.to_string()),
    }
}

/// A GIF made in a folder of its own, removed with it.
#[derive(Debug)]
pub struct MadeGif {
    pub path: PathBuf,
    pub filename: String,
    folder: PathBuf,
}

impl Drop for MadeGif {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Makes a GIF of `source` at `target`. `progress` gets 0...1; `cancel`
/// stops it (the file is removed then, as on any error). Blocks.
pub fn make(source: &Path, target: &Path, settings: &GifSettings, progress: &(dyn Fn(f64) + Sync), cancel: &CancelFlag) -> Result<aktar_gif_core::GifSummary, String> {
    let info = crate::media_processing::media_info(source)?;
    let (width, height) = aktar_gif_core::output_size(info.width, info.height, settings.width);
    let mut encoder = GifEncoder::create(target, width, height, PixelFormat::Bgra, settings.options()).map_err(|error| message(&error))?;
    let mut failure: Option<GifError> = None;
    let mut last_time = 0.0f64;
    let duration = info.duration;
    let mut reported = -1.0;
    crate::media_processing::read_frames(source, width, height, 0.0, &mut |pixels, stride, time| {
        last_time = last_time.max(time);
        let ms = (time.max(0.0) * 1000.0).round() as u64;
        if encoder.wants_frame(ms) {
            if let Err(error) = encoder.add_frame(pixels, stride, ms) {
                failure = Some(error);
                return false;
            }
        }
        if duration > 0.0 {
            let fraction = (time / duration).clamp(0.0, 1.0);
            if fraction - reported >= 0.01 {
                reported = fraction;
                progress(fraction);
            }
        }
        !cancel.is_cancelled()
    })?;
    if let Some(error) = failure {
        return Err(message(&error));
    }
    if cancel.is_cancelled() {
        return Err(message(&GifError::Cancelled));
    }
    // The last frame lasts until the video's end.
    let end = if duration > last_time { duration } else { last_time + 1.0 / f64::from(settings.frame_rate) };
    let summary = encoder.finish((end * 1000.0).round() as u64).map_err(|error| message(&error))?;
    progress(1.0);
    log::info!("Made a GIF: {} frames, {} x {}, {} bytes", summary.frames, summary.width, summary.height, summary.bytes);
    Ok(summary)
}

/// Makes a GIF of `source` in a temporary folder of its own, named after
/// `filename`.
pub fn make_temporary(source: &Path, filename: &str, settings: &GifSettings, progress: &(dyn Fn(f64) + Sync), cancel: &CancelFlag) -> Result<MadeGif, String> {
    let folder = std::env::temp_dir().join("Aktar").join(format!("gif-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let name = gif_name(filename);
    let made = MadeGif { path: folder.join(&name), filename: name, folder };
    make(source, &made.path, settings, progress, cancel)?;
    Ok(made)
}

/// Cancels the flag when dropped: an upload task that's aborted (Cancel in
/// the panel) stops the GIF being made for it.
pub struct CancelOnDrop(pub CancelFlag);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The largest video downloaded to make a GIF from.
const MAX_SOURCE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Convert to GIF for an upload (the Library's upload menu, the local
/// API's `POST /v1/uploads/{id}/gif`): its capture's video when it's still
/// on this PC, else the file downloaded first. Goes up as a new upload.
pub async fn record_input(core: &crate::core::SharedCore, record: &crate::history::UploadRecord) -> Result<crate::uploads::UploadInput, String> {
    if !record.mime_type.starts_with("video/") {
        return Err(t!("Only videos can be made into GIFs."));
    }
    if let Some(input) = record.capture_id.as_deref().and_then(|id| crate::captures::gif_input(core, id)) {
        return Ok(input);
    }
    if record.encryption_key.is_some() {
        return Err(t!("This upload is encrypted, so Aktar can’t read it back."));
    }
    let folder = std::env::temp_dir().join("Aktar").join(format!("gif-source-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let name = crate::util::split_extension(&record.local_filename).1;
    let path = folder.join(format!("source.{}", if name.is_empty() { "mp4" } else { name }));
    if let Err(error) = crate::library::bulk::fetch_record(core, record, &path, MAX_SOURCE_BYTES).await {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(error);
    }
    Ok(crate::uploads::UploadInput {
        original_filename: record.local_filename.clone(),
        temporary: true,
        temporary_folder: Some(folder),
        make_gif: Some(core.settings.get().recording.gif),
        ..crate::uploads::UploadInput::from_path(path)
    })
}

/// "GIFs this long are large": asked before a GIF of more than a minute.
/// True to go on.
pub async fn confirm_long(core: &crate::core::SharedCore, seconds: f64) -> bool {
    if seconds <= LONG_GIF_SECONDS {
        return true;
    }
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let (sender, receiver) = tokio::sync::oneshot::channel();
    core.app
        .dialog()
        .message(t!("GIFs this long are large; an MP4 is usually 10 times smaller."))
        .title(t!("Make a {0} GIF?", crate::recording::elapsed_label(seconds)))
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(t!("Make GIF"), t!("Cancel")))
        .show(move |approved| {
            let _ = sender.send(approved);
        });
    receiver.await.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_leniently() {
        let settings: GifSettings = serde_json::from_str(r#"{"frameRate": 25, "width": 640, "quality": "high", "loops": false}"#).unwrap();
        assert_eq!(settings, GifSettings { frame_rate: 25, width: 640, quality: GifQuality::High, loops: false });
        let odd: GifSettings = serde_json::from_str(r#"{"frameRate": 31, "width": 777, "quality": "best", "loops": "yes"}"#).unwrap();
        assert_eq!(odd, GifSettings::default());
        let empty: GifSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, GifSettings::default());
        assert_eq!(serde_json::to_string(&GifSettings::default()).unwrap(), r#"{"frameRate":15,"width":960,"quality":"standard","loops":true}"#);
    }

    #[test]
    fn names_and_options() {
        assert_eq!(gif_name("Screen Recording 2026-12-10 at 10.00.00.mp4"), "Screen Recording 2026-12-10 at 10.00.00.gif");
        let options = GifSettings { quality: GifQuality::High, width: 0, ..GifSettings::default() }.options();
        assert_eq!(options.quality, aktar_gif_core::Quality::High);
        assert_eq!(options.max_width, 0);
        assert_eq!(options.max_bytes, 100_000_000);
    }
}
