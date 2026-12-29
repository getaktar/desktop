//! What the trim editor window asks of Rust: the video's facts and file,
//! the filmstrip's frames, the waveform, and saving (render, then upload,
//! replace, save, copy or make a GIF).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State, WebviewWindow};

use super::edits::Edits;
use crate::core::SharedCore;
use crate::t;

type Core<'a> = State<'a, SharedCore>;

/// The renders running, by capture: Cancel stops them.
static RENDERS: Mutex<Option<HashMap<String, Arc<AtomicBool>>>> = Mutex::new(None);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoEditorLoad {
    /// The recording itself (never the edited copy): the editor plays it
    /// through the asset protocol and skips what's cut.
    path: String,
    width: u32,
    height: u32,
    duration: f64,
    frame_rate: f64,
    has_audio: bool,
    /// The saved edits, or none before the first save.
    edits: Option<Edits>,
    /// Edit Again: the upload Save and Replace writes over, its name, and
    /// whether it's a GIF (then the GIF is made again from the edit).
    record_id: Option<String>,
    record_name: Option<String>,
    record_is_gif: bool,
    /// A Record as GIF recording: Upload makes the GIF.
    gif: bool,
}

#[tauri::command]
pub async fn video_editor_load(core: Core<'_>, capture_id: String, record_id: Option<String>) -> Result<VideoEditorLoad, String> {
    let source = core.captures.recording(&capture_id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let probing = source.clone();
    let info = tauri::async_runtime::spawn_blocking(move || crate::media_processing::media_info(&probing)).await.map_err(|error| error.to_string())??;
    // A file that doesn't say how long it is: recording.json does.
    let duration = if info.duration > 0.0 { info.duration } else { core.captures.duration(&capture_id).unwrap_or(0.0) };
    let record = record_id.as_deref().and_then(|id| core.history.get(id));
    Ok(VideoEditorLoad {
        path: source.to_string_lossy().into_owned(),
        width: info.width,
        height: info.height,
        duration,
        frame_rate: info.frame_rate,
        has_audio: info.has_audio,
        edits: core.captures.edits(&capture_id),
        record_id: record.as_ref().map(|record| record.id.clone()),
        record_name: record.as_ref().map(|record| record.local_filename.clone()),
        record_is_gif: record.as_ref().is_some_and(|record| record.mime_type == "image/gif"),
        gif: core.captures.is_gif_recording(&capture_id),
    })
}

/// The filmstrip: a JPEG data URL for each of `times` (seconds), `height`
/// pixels high. Frames that can't be read are empty strings.
#[tauri::command]
pub async fn video_editor_frames(core: Core<'_>, capture_id: String, times: Vec<f64>, height: u32) -> Result<Vec<String>, String> {
    let source = core.captures.recording(&capture_id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let height = height.clamp(16, 240);
    tauri::async_runtime::spawn_blocking(move || {
        let info = crate::media_processing::media_info(&source)?;
        let width = ((f64::from(info.width) * f64::from(height) / f64::from(info.height.max(1))).round() as u32).max(2) & !1;
        let height = height & !1;
        let times: Vec<f64> = times.iter().take(64).map(|at| at.max(0.0)).collect();
        let mut urls = Vec::with_capacity(times.len());
        crate::media_processing::frames_at(&source, width, height, &times, info.frame_rate, &mut |frame| urls.push(frame.ok().and_then(|frame| frame_url(frame).ok()).unwrap_or_default()));
        Ok(urls)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn frame_url(frame: image::RgbaImage) -> Result<String, String> {
    let rgb = image::DynamicImage::ImageRgba8(frame).to_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 70).encode_image(&rgb).map_err(|error| error.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg)))
}

/// The waveform: the loudest sample (0...1) in each of `buckets` equal
/// slices of the video. Empty without sound or when it can't be read.
#[tauri::command]
pub async fn video_editor_waveform(core: Core<'_>, capture_id: String, buckets: u32) -> Result<Vec<f32>, String> {
    let source = core.captures.recording(&capture_id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let buckets = buckets.clamp(1, 4000) as usize;
    tauri::async_runtime::spawn_blocking(move || {
        let never = AtomicBool::new(false);
        match crate::transcripts::audio::decode_into::<Loudness>(&source, &never) {
            Ok(loudness) => Ok(peaks(&loudness.blocks, buckets)),
            Err(_) => Ok(Vec::new()),
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The most blocks `Loudness` keeps: many more than the waveform has
/// buckets, so where a block ends doesn't show.
const MAX_BLOCKS: usize = 1 << 18;

/// The sound's loudest sample per block of `size`, all the waveform needs
/// of it. Blocks start at one sample (a short clip's waveform is exact)
/// and double whenever there are too many.
struct Loudness {
    blocks: Vec<f32>,
    size: usize,
    /// How many samples the last block has.
    filled: usize,
}

impl Default for Loudness {
    fn default() -> Self {
        Self { blocks: Vec::new(), size: 1, filled: 1 }
    }
}

impl crate::transcripts::audio::Sink for Loudness {
    fn take(&mut self, samples: &[f32]) {
        for sample in samples {
            if self.filled < self.size {
                if let Some(last) = self.blocks.last_mut() {
                    *last = last.max(sample.abs());
                }
                self.filled += 1;
                continue;
            }
            if self.blocks.len() == MAX_BLOCKS {
                self.blocks = self.blocks.as_chunks::<2>().0.iter().map(|[a, b]| a.max(*b)).collect();
                self.size *= 2;
            }
            self.blocks.push(sample.abs());
            self.filled = 1;
        }
    }
}

/// The loudest absolute sample in each of `buckets` slices.
pub fn peaks(samples: &[f32], buckets: usize) -> Vec<f32> {
    if samples.is_empty() || buckets == 0 {
        return Vec::new();
    }
    (0..buckets)
        .map(|bucket| {
            let start = bucket * samples.len() / buckets;
            let end = ((bucket + 1) * samples.len() / buckets).max(start + 1).min(samples.len());
            samples[start.min(samples.len() - 1)..end].iter().fold(0.0f32, |loudest, sample| loudest.max(sample.abs())).min(1.0)
        })
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SaveAction {
    /// Keep the edits only (closing the window).
    Save,
    Upload,
    /// Edit Again: over the record's file, same link.
    Replace,
    SaveAs,
    Copy,
    /// Export as GIF: a new upload.
    Gif,
}

/// Keeps `edits`, renders them when they change anything, then does
/// `action` with the result. Progress goes to the window as
/// `video-editor-progress` (0...1). False when the user backed out (Save
/// As, the long GIF question).
#[tauri::command]
pub async fn video_editor_save(core: Core<'_>, window: WebviewWindow, capture_id: String, edits: Edits, action: SaveAction, record_id: Option<String>) -> Result<bool, String> {
    let core = core.inner().clone();
    let source = core.captures.recording(&capture_id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let edits = edits.normalized();
    core.captures.save_edits(&capture_id, &edits)?;
    if !edits.is_unchanged() {
        render(&core, &window, &capture_id, &source, &edits).await?;
    }
    crate::captures::changed(&core);
    let origin = crate::quick_share::Origin::default();
    match action {
        SaveAction::Save => Ok(true),
        SaveAction::Upload => crate::captures::upload(&core, &capture_id, origin).map(|()| true),
        SaveAction::Replace => {
            let record_id = record_id.ok_or("No record")?;
            let record = core.history.get(&record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
            let video = core.captures.current_video(&capture_id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
            let extension = video.extension().and_then(|extension| extension.to_str()).unwrap_or("mp4").to_string();
            let (copy, _) = crate::clipboard::new_capture_file(&extension).ok_or_else(|| t!("The upload could not be queued."))?;
            std::fs::copy(&video, &copy).map_err(|error| error.to_string())?;
            // A GIF upload gets a GIF made from the edit.
            let gif = (record.mime_type == "image/gif").then(|| core.settings.get().recording.gif);
            crate::uploads::replace_upload_temporary_with(&core, &record_id, copy, gif).map(|_| true)
        }
        SaveAction::SaveAs => crate::captures::save_as(&core, &capture_id).await,
        SaveAction::Copy => {
            let (copying, id) = (core.clone(), capture_id.clone());
            tauri::async_runtime::spawn_blocking(move || crate::captures::copy(&copying, &id)).await.map_err(|error| error.to_string())?.map(|()| true)
        }
        SaveAction::Gif => {
            let seconds = edits.output_duration();
            if !crate::gif_maker::confirm_long(&core, seconds).await {
                return Ok(false);
            }
            let input = crate::captures::gif_input(&core, &capture_id).ok_or_else(|| t!("Only videos can be made into GIFs."))?;
            crate::uploads::enqueue_with(&core, vec![input], None, origin);
            Ok(true)
        }
    }
}

/// Convert to GIF on an upload that's a video (the Library's menu): its
/// capture's video, or the file downloaded first, made into a GIF as a new
/// upload. False when the long GIF question was declined.
#[tauri::command]
pub async fn record_convert_to_gif(core: Core<'_>, record_id: String) -> Result<bool, String> {
    let core = core.inner().clone();
    let record = core.history.get(&record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let input = crate::gif_maker::record_input(&core, &record).await?;
    let probing = input.path.clone();
    let seconds = tauri::async_runtime::spawn_blocking(move || crate::media_processing::media_info(&probing).map(|info| info.duration).unwrap_or(0.0)).await.unwrap_or(0.0);
    if !crate::gif_maker::confirm_long(&core, seconds).await {
        if let Some(folder) = &input.temporary_folder {
            let _ = std::fs::remove_dir_all(folder);
        }
        return Ok(false);
    }
    crate::uploads::enqueue_with(&core, vec![input], None, crate::quick_share::Origin::default());
    Ok(true)
}

/// Stops the render running for the capture.
#[tauri::command]
pub fn video_editor_cancel(capture_id: String) {
    if let Some(flag) = RENDERS.lock().unwrap().as_ref().and_then(|renders| renders.get(&capture_id)) {
        flag.store(true, Ordering::SeqCst);
    }
}

/// What the edited video is written as: MP4, or WebM on a Linux without
/// an H.264 encoder.
fn edited_extension() -> &'static str {
    #[cfg(target_os = "linux")]
    if !crate::recording::gst_linux::encoders().records_mp4() {
        return "webm";
    }
    "mp4"
}

async fn render(core: &SharedCore, window: &WebviewWindow, capture_id: &str, source: &Path, edits: &Edits) -> Result<(), String> {
    let extension = edited_extension();
    let target = core.captures.edited_path(capture_id, extension).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let partial: PathBuf = target.with_extension(format!("{extension}.part"));
    let cancel = Arc::new(AtomicBool::new(false));
    RENDERS.lock().unwrap().get_or_insert_with(HashMap::new).insert(capture_id.to_string(), cancel.clone());
    let (source, edits, rendering, window_for_progress) = (source.to_path_buf(), edits.clone(), partial.clone(), window.clone());
    let result = tauri::async_runtime::spawn_blocking(move || {
        let last = Mutex::new(-1.0f64);
        let progress = move |fraction: f64| {
            let mut last = last.lock().unwrap();
            if fraction - *last >= 0.01 || fraction >= 1.0 {
                *last = fraction;
                let _ = window_for_progress.emit_to(window_for_progress.label(), "video-editor-progress", fraction);
            }
        };
        crate::media_processing::render_edits(&source, &rendering, &edits, &progress, &cancel)
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|result| result);
    if let Some(renders) = RENDERS.lock().unwrap().as_mut() {
        renders.remove(capture_id);
    }
    if let Err(error) = result {
        let _ = std::fs::remove_file(&partial);
        return Err(if error == "cancelled" { t!("Cancelled") } else { t!("The video couldn’t be saved: {0}", error) });
    }
    core.captures.remove_edited(capture_id);
    std::fs::rename(&partial, &target).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_keeps_the_peaks_in_little_memory() {
        use crate::transcripts::audio::Sink;
        // Two minutes, in pieces, quiet but for one loud sample in each
        // twentieth.
        let mut samples = vec![0.01f32; 120 * 16_000];
        for bucket in 0..20 {
            samples[bucket * 96_000 + 48_000] = -(bucket as f32 + 1.0) / 20.0;
        }
        let mut loudness = Loudness::default();
        samples.chunks(1111).for_each(|piece| loudness.take(piece));
        assert_eq!(loudness.size, 8);
        assert!(loudness.blocks.len() <= MAX_BLOCKS);
        assert_eq!(peaks(&loudness.blocks, 20), peaks(&samples, 20));
        // A short clip's is exact.
        let mut short = Loudness::default();
        short.take(&samples[..100_000]);
        assert_eq!(peaks(&short.blocks, 4000), peaks(&samples[..100_000], 4000));
    }

    #[test]
    fn peaks_take_the_loudest_sample_per_bucket() {
        let samples = [0.1, -0.5, 0.2, 0.0, 0.9, -0.3, 0.05, 0.0];
        assert_eq!(peaks(&samples, 4), vec![0.5, 0.2, 0.9, 0.05]);
        assert_eq!(peaks(&samples, 1), vec![0.9]);
        assert_eq!(peaks(&[], 4), Vec::<f32>::new());
        // More buckets than samples: each still gets one.
        assert_eq!(peaks(&[0.4, -0.8], 4).len(), 4);
        assert_eq!(peaks(&[2.0], 1), vec![1.0]);
    }
}
