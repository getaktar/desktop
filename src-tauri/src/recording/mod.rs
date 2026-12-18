//! Screen recording (the Mac repo's docs/screen-recording.md, parts 1 and
//! 2): the settings, the numbers behind a recording (size, bitrate, frame
//! rates, names; `RecordingClock` takes pauses out of the timeline,
//! `AudioMixTimeline` mixes two audio sources), and the platform
//! recorders behind one small interface (`Recorder`):
//!
//! - Windows (`capture_windows`): Windows.Graphics.Capture frames encoded
//!   by a Media Foundation Sink Writer to a fragmented MP4, WASAPI loopback
//!   and microphone audio mixed into one AAC track.
//! - Linux (`capture_linux`): the ScreenCast portal's PipeWire stream (or
//!   the X11 screen) through GStreamer, H.264 when an encoder is installed,
//!   else WebM (VP9 or VP8 + Opus).
//!
//! `session` runs one recording from start to the captures folder, and
//! `live_upload` sends its bytes while it runs (part 2).

#[cfg(target_os = "linux")]
mod capture_linux;
#[cfg(target_os = "linux")]
pub mod gst_linux;
#[cfg(windows)]
mod capture_windows;
pub mod commands;
pub mod controls;
pub mod live_upload;
pub mod session;
pub mod keys;
pub mod tools;
#[cfg(windows)]
mod input_windows;
#[cfg(target_os = "linux")]
mod input_linux;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::captures::overlay::Area;

/// Settings > Recording. App-level; the overlay's Options change the same
/// values. Every field reads leniently (an odd value is the default).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordingSettings {
    #[serde(deserialize_with = "lenient_default")]
    pub codec: Codec,
    #[serde(deserialize_with = "lenient_frame_rate")]
    pub frame_rate: u32,
    #[serde(deserialize_with = "lenient_default")]
    pub quality: Quality,
    #[serde(deserialize_with = "lenient_true")]
    pub system_audio: bool,
    /// The microphone's device ID; none is off (the default).
    #[serde(deserialize_with = "lenient_default")]
    pub microphone: Option<String>,
    #[serde(deserialize_with = "lenient_true")]
    pub shows_cursor: bool,
    /// Part 2: the bytes go up while recording. On by default.
    #[serde(deserialize_with = "lenient_true")]
    pub upload_while_recording: bool,
    /// Video or GIF (the Mac repo's docs/recording-tools.md, part 1): a
    /// GIF recording is recorded as a video and made into a GIF at Stop.
    #[serde(deserialize_with = "lenient_default")]
    pub format: RecordingFormat,
    #[serde(deserialize_with = "lenient_default")]
    pub gif: crate::gif_maker::GifSettings,
    /// Part 2 of docs/recording-tools.md: the webcam bubble, clicks, the
    /// cursor highlight and keystrokes, all off by default.
    #[serde(deserialize_with = "lenient_default")]
    pub webcam: Option<String>,
    #[serde(deserialize_with = "lenient_default")]
    pub webcam_size: WebcamSize,
    #[serde(deserialize_with = "lenient_default")]
    pub webcam_shape: WebcamShape,
    #[serde(deserialize_with = "lenient_default")]
    pub webcam_corner: Corner,
    #[serde(deserialize_with = "lenient_default")]
    pub show_clicks: bool,
    #[serde(deserialize_with = "lenient_default")]
    pub highlight_cursor: bool,
    #[serde(deserialize_with = "lenient_default")]
    pub show_keystrokes: bool,
    #[serde(deserialize_with = "lenient_default")]
    pub keystrokes: KeystrokeMode,
    /// Windows asks nothing for a keyboard hook, so Aktar explains it once
    /// itself before the first recording with keystrokes.
    #[serde(deserialize_with = "lenient_default")]
    pub keystrokes_explained: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebcamSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl WebcamSize {
    /// The bubble's side in logical pixels (the Mac's points).
    pub fn pixels(self) -> f64 {
        match self {
            WebcamSize::Small => 160.0,
            WebcamSize::Medium => 240.0,
            WebcamSize::Large => 320.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebcamShape {
    #[default]
    Round,
    RoundedSquare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Corner {
    #[default]
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeystrokeMode {
    /// Keys with Ctrl, Alt or the Windows key (and function keys).
    #[default]
    Shortcuts,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordingFormat {
    #[default]
    Video,
    Gif,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            codec: Codec::H264,
            frame_rate: DEFAULT_FRAME_RATE,
            quality: Quality::Standard,
            system_audio: true,
            microphone: None,
            shows_cursor: true,
            upload_while_recording: true,
            format: RecordingFormat::Video,
            gif: crate::gif_maker::GifSettings::default(),
            webcam: None,
            webcam_size: WebcamSize::Medium,
            webcam_shape: WebcamShape::Round,
            webcam_corner: Corner::BottomLeft,
            show_clicks: false,
            highlight_cursor: false,
            show_keystrokes: false,
            keystrokes: KeystrokeMode::Shortcuts,
            keystrokes_explained: false,
        }
    }
}

impl RecordingSettings {
    /// The settings with anything out of range put back to its default.
    pub fn sanitized(mut self) -> Self {
        self.frame_rate = normalized_frame_rate(Some(self.frame_rate));
        self.microphone = self.microphone.filter(|id| !id.trim().is_empty());
        self.webcam = self.webcam.filter(|id| !id.trim().is_empty());
        self
    }

    /// What one recording is made with, read once when it starts.
    pub fn options(&self) -> RecordingOptions {
        RecordingOptions {
            codec: self.codec,
            frame_rate: self.frame_rate,
            quality: self.quality,
            system_audio: self.system_audio,
            microphone: self.microphone.clone(),
            shows_cursor: self.shows_cursor,
        }
    }
}

fn lenient_default<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(deserializer: D) -> Result<T, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

fn lenient_true<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_bool().unwrap_or(true))
}

fn lenient_frame_rate<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(normalized_frame_rate(value.as_u64().and_then(|rate| u32::try_from(rate).ok())))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Codec {
    #[default]
    H264,
    /// Only where an encoder exists (Windows with Media Foundation's HEVC
    /// encoder; never on Linux in v1).
    Hevc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Quality {
    #[default]
    Standard,
    High,
}

/// What one recording is made with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingOptions {
    pub codec: Codec,
    pub frame_rate: u32,
    pub quality: Quality,
    pub system_audio: bool,
    pub microphone: Option<String>,
    pub shows_cursor: bool,
}

impl RecordingOptions {
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn has_audio(&self) -> bool {
        self.system_audio || self.microphone.is_some()
    }
}

pub const FRAME_RATES: [u32; 3] = [30, 60, 120];
pub const DEFAULT_FRAME_RATE: u32 = 60;
/// Longest side of a recording; bigger areas are scaled down.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub const MAX_LONG_EDGE: u32 = 3840;
/// A recording ends by itself below this much free disk space.
pub const MINIMUM_FREE_BYTES: u64 = 1_000_000_000;
/// The audio every recorder hands to its AAC (or Opus) encoder.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub const SAMPLE_RATE: u32 = 48_000;
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub const AUDIO_BITRATE: u32 = 128_000;
/// Fragments of about this long (seconds), and key frames at most this far
/// apart.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub const FRAGMENT_SECONDS: u32 = 2;

pub fn normalized_frame_rate(value: Option<u32>) -> u32 {
    value.filter(|rate| FRAME_RATES.contains(rate)).unwrap_or(DEFAULT_FRAME_RATE)
}

/// The video's size for an area of `width` x `height` pixels: scaled down
/// to 4K on the longest side, both sides even (H.264 and HEVC need it), at
/// least 2.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub fn output_size(width: u32, height: u32) -> (u32, u32) {
    let (mut width, mut height) = (f64::from(width.max(2)), f64::from(height.max(2)));
    let long = width.max(height);
    if long > f64::from(MAX_LONG_EDGE) {
        let factor = f64::from(MAX_LONG_EDGE) / long;
        width *= factor;
        height *= factor;
    }
    let even = |value: f64| ((value.floor() as u32) & !1).max(2);
    (even(width), even(height))
}

/// Average bitrate: bits per pixel per frame (Standard 0.07, High 0.15),
/// HEVC 60% of H.264. At least 1 Mbit/s.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub fn bitrate(width: u32, height: u32, frame_rate: u32, quality: Quality, codec: Codec) -> u32 {
    let bits_per_pixel = if quality == Quality::High { 0.15 } else { 0.07 };
    let mut value = f64::from(width) * f64::from(height) * f64::from(frame_rate) * bits_per_pixel;
    if codec == Codec::Hevc {
        value *= 0.6;
    }
    (value.round() as u32).max(1_000_000)
}

/// The frame rates a display can show: 120 only when it refreshes at 120
/// Hz or more. `refresh_rate` 0 (unknown) is 60.
pub fn frame_rates(refresh_rate: f64) -> Vec<u32> {
    let rate = if refresh_rate > 0.0 { refresh_rate } else { 60.0 };
    FRAME_RATES.into_iter().filter(|&fps| f64::from(fps) <= rate + 1.0 || fps <= 60).collect()
}

/// The frame rate to use: the setting, or the highest the display allows
/// below it. Shared math with the Mac's tests; the recorders cap the rate
/// themselves.
#[allow(dead_code)]
pub fn frame_rate(wanted: u32, refresh_rate: f64) -> u32 {
    frame_rates(refresh_rate).into_iter().rfind(|&fps| fps <= wanted).unwrap_or(30)
}

/// `Screen Recording 2026-12-09 at 14.03.12.mp4`, as macOS names its own
/// (English, local time). `millis` is Unix milliseconds.
pub fn filename(millis: i64, extension: &str) -> String {
    let time = chrono::DateTime::from_timestamp_millis(millis).unwrap_or_default().with_timezone(&chrono::Local);
    format!("Screen Recording {}.{extension}", time.format("%Y-%m-%d at %H.%M.%S"))
}

/// `1:05`, `12:30`, `1:02:03` for the control bar and the tray.
pub fn elapsed_label(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 { seconds as u64 } else { 0 };
    let (hours, minutes, rest) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

/// Timestamps of a recording with pauses taken out, so the file has no
/// gap: every sample after a pause is moved back by the time paused.
/// Times are seconds of one monotonic clock (what the capture APIs stamp).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RecordingClock {
    started_at: Option<f64>,
    paused_at: Option<f64>,
    /// Time spent paused so far.
    paused_total: f64,
}

// Not every recorder asks the clock everything.
#[allow(dead_code)]
impl RecordingClock {
    pub fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    pub fn is_started(&self) -> bool {
        self.started_at.is_some()
    }

    /// The first video frame starts the recording.
    pub fn start(&mut self, time: f64) {
        if self.started_at.is_none() {
            self.started_at = Some(time);
        }
    }

    pub fn pause(&mut self, time: f64) {
        if self.started_at.is_some() && self.paused_at.is_none() {
            self.paused_at = Some(time);
        }
    }

    pub fn resume(&mut self, time: f64) {
        if let Some(paused_at) = self.paused_at.take() {
            self.paused_total += (time - paused_at).max(0.0);
        }
    }

    /// Where a sample taken at `time` goes in the file (seconds from the
    /// start), or none when it's dropped: before the start, or while paused.
    pub fn position(&self, time: f64) -> Option<f64> {
        let started_at = self.started_at?;
        if time < started_at || self.paused_at.is_some_and(|paused_at| time >= paused_at) {
            return None;
        }
        Some(time - started_at - self.paused_total)
    }

    /// Seconds recorded, as of `now` (stops counting while paused).
    pub fn elapsed(&self, now: f64) -> f64 {
        let Some(started_at) = self.started_at else { return 0.0 };
        let end = self.paused_at.unwrap_or(now);
        (end - started_at - self.paused_total).max(0.0)
    }
}

/// Mixes the system audio and the microphone into one stereo track:
/// browsers play only an MP4's first audio track, so two tracks would lose
/// one of them. Samples are f32 interleaved stereo at `sample_rate`,
/// placed by their position on the recording's timeline; what one source
/// hasn't delivered is silence.
#[derive(Debug, Clone)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct AudioMixTimeline {
    sample_rate: f64,
    /// The first frame not handed out yet.
    read_frame: i64,
    /// Summed samples from `read_frame` on.
    buffer: Vec<f32>,
}

// Linux mixes in GStreamer; `read_frame` is for the tests.
#[allow(dead_code)]
impl AudioMixTimeline {
    pub const CHANNELS: usize = 2;

    pub fn new(sample_rate: f64) -> Self {
        Self { sample_rate, read_frame: 0, buffer: Vec::new() }
    }

    pub fn read_frame(&self) -> i64 {
        self.read_frame
    }

    /// Adds `samples` (interleaved stereo) that start at `position` seconds
    /// of the recording. Anything before what was already handed out is
    /// dropped.
    pub fn add(&mut self, samples: &[f32], position: f64) {
        if samples.is_empty() {
            return;
        }
        let mut start_frame = (position * self.sample_rate).round() as i64;
        let mut source = samples;
        if start_frame < self.read_frame {
            let skip = (self.read_frame - start_frame) as usize * Self::CHANNELS;
            if skip >= source.len() {
                return;
            }
            source = &source[skip..];
            start_frame = self.read_frame;
        }
        let offset = (start_frame - self.read_frame) as usize * Self::CHANNELS;
        let needed = offset + source.len();
        if self.buffer.len() < needed {
            self.buffer.resize(needed, 0.0);
        }
        for (target, value) in self.buffer[offset..needed].iter_mut().zip(source) {
            *target += value;
        }
    }

    /// The mixed frames up to `position` seconds (silence where nothing
    /// arrived), clipped to -1...1, with the first frame's index.
    pub fn take(&mut self, position: f64) -> (i64, Vec<f32>) {
        let end_frame = (position * self.sample_rate).floor() as i64;
        let start = self.read_frame;
        if end_frame <= self.read_frame {
            return (start, Vec::new());
        }
        let count = (end_frame - self.read_frame) as usize * Self::CHANNELS;
        if self.buffer.len() < count {
            self.buffer.resize(count, 0.0);
        }
        let out = self.buffer.drain(..count).map(|value| value.clamp(-1.0, 1.0)).collect();
        self.read_frame = end_frame;
        (start, out)
    }
}

// MARK: - What's recorded

/// What a recording is of. Rectangles are physical pixels of the virtual
/// screen (X11 root coordinates on X11).
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A whole monitor.
    Display { monitor: Monitor },
    /// A fixed rectangle of one monitor (clipped to it).
    Area { monitor: Monitor, area: Area },
    /// One window, followed when it moves where the platform can (Windows);
    /// `frame` is where it was when recording started. `handle` is the
    /// HWND on Windows, the X11 window on X11.
    Window { handle: u64, frame: Area, monitor: Monitor },
    /// Wayland: the portal's own picker chooses a monitor or a window.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Portal,
}

/// A monitor as the overlay knows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub frame: Area,
    pub scale: f64,
    /// Linux: the monitor's logical place (what the ScreenCast portal
    /// reports a stream's position in).
    pub logical: Option<Area>,
}

impl Target {
    /// The rectangle recorded (none for the portal's picker).
    pub fn frame(&self) -> Option<Area> {
        match self {
            Target::Display { monitor } => Some(monitor.frame),
            Target::Area { area, .. } => Some(*area),
            Target::Window { frame, .. } => Some(*frame),
            Target::Portal => None,
        }
    }

    pub fn monitor(&self) -> Option<Monitor> {
        match self {
            Target::Display { monitor } | Target::Area { monitor, .. } | Target::Window { monitor, .. } => Some(*monitor),
            Target::Portal => None,
        }
    }
}

/// An area of a monitor, cut to it: an area across two monitors is
/// clipped to the one the drag started on. Even sizes are left to
/// `output_size`.
pub fn clip_to_monitor(area: Area, monitor: Area) -> Option<Area> {
    let left = area.x.max(monitor.x);
    let top = area.y.max(monitor.y);
    let right = area.x.saturating_add(area.width).min(monitor.x.saturating_add(monitor.width));
    let bottom = area.y.saturating_add(area.height).min(monitor.y.saturating_add(monitor.height));
    (right - left >= 2 && bottom - top >= 2).then_some(Area { x: left, y: top, width: right - left, height: bottom - top })
}

/// What a platform recorder can do, for Settings and the overlay.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Recording works here at all.
    pub available: bool,
    /// HEVC can be picked.
    pub hevc: bool,
    /// The file's extension: "mp4", or "webm" on Linux without an H.264
    /// encoder.
    pub extension: String,
    /// The frame rates offered (120 when a monitor refreshes that fast).
    pub frame_rates: Vec<u32>,
    /// A window can be recorded (not on Wayland).
    pub window_mode: bool,
    /// Linux without an H.264 encoder: "Install an H.264 encoder for MP4".
    pub needs_h264_encoder: bool,
    /// Clicks, the cursor highlight and keystrokes can be shown (Windows,
    /// Linux on X11; not Wayland, which has no global input).
    pub input_events: bool,
    /// Why recording isn't available, when it isn't.
    pub problem: Option<String>,
}

/// A microphone to pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

/// What a recorder and its session share while it runs.
#[derive(Debug, Default)]
pub struct Progress {
    /// Bytes appended to the file so far that will never change again (the
    /// part 2 upload sends whole parts of them).
    pub final_bytes: AtomicU64,
    /// The recording can't go on (the window closed, the stream ended).
    pub ended: AtomicBool,
    /// Why, for the notification.
    pub ended_reason: Mutex<Option<String>>,
    /// The writer went back and changed bytes before this offset (bytes
    /// counted final before; Windows fills in the movie header's duration
    /// at Stop). The parts holding them are sent again. 0: none.
    pub rewritten_below: AtomicU64,
}

impl Progress {
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn end(&self, reason: String) {
        *self.ended_reason.lock().unwrap() = Some(reason);
        self.ended.store(true, Ordering::SeqCst);
    }

    pub fn final_bytes(&self) -> u64 {
        self.final_bytes.load(Ordering::SeqCst)
    }

    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn add_final_bytes(&self, count: u64) {
        self.final_bytes.fetch_add(count, Ordering::SeqCst);
    }

    /// A write that went back over bytes already final (only Windows' writer does).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn note_rewrite(&self, end: u64) {
        self.rewritten_below.fetch_max(end, Ordering::SeqCst);
    }
}

/// What a platform recorder is started with.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub struct Request {
    pub target: Target,
    pub options: RecordingOptions,
    /// The file to write (its extension is `Capabilities::extension`).
    pub path: PathBuf,
    pub progress: std::sync::Arc<Progress>,
    /// The app's local data folder, for what a recorder keeps between
    /// recordings (Linux: the ScreenCast portal's restore token).
    #[cfg_attr(windows, allow(dead_code))]
    pub state_folder: PathBuf,
}

/// A running recording, whatever the platform. Every call may block a
/// little (they're made off the async runtime's workers).
pub trait Recorder: Send + Sync {
    fn pause(&self);
    fn resume(&self);
    /// Seconds recorded so far, pauses left out.
    fn elapsed(&self) -> f64;
    fn set_microphone_muted(&self, muted: bool);
    /// Closes the file: the last fragment is written. Returns the length
    /// in seconds; fails when nothing was recorded.
    fn finish(&self) -> Result<f64, String>;
    /// Stops and deletes the file.
    fn discard(&self);
    /// The first frame, for the captures folder's still, when the
    /// recorder has it.
    fn first_frame(&self) -> Option<image::RgbaImage>;
}

/// The platform's recorder.
#[cfg(windows)]
use capture_windows::capabilities as platform_capabilities;
#[cfg(windows)]
pub use capture_windows::{microphones, start as start_recorder};

#[cfg(target_os = "linux")]
use capture_linux::capabilities as platform_capabilities;
#[cfg(target_os = "linux")]
pub use capture_linux::{microphones, start as start_recorder};

/// What this platform's recorder can do. Looking for encoders takes a
/// while, so it's done once.
pub fn capabilities() -> Capabilities {
    static FOUND: std::sync::OnceLock<Capabilities> = std::sync::OnceLock::new();
    FOUND.get_or_init(platform_capabilities).clone()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform_capabilities() -> Capabilities {
    Capabilities { extension: "mp4".into(), frame_rates: frame_rates(60.0), problem: Some("Not on this platform".into()), ..Capabilities::default() }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn microphones() -> Vec<Microphone> {
    Vec::new()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn start_recorder(_request: Request) -> Result<Box<dyn Recorder>, String> {
    Err("Screen recording isn't available on this platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_even_and_capped_at_4k() {
        assert_eq!(output_size(1001, 601), (1000, 600));
        let (width, height) = output_size(6016, 3384);
        assert_eq!(width, 3840);
        assert_eq!(height % 2, 0);
        assert!(height <= 2160);
        assert_eq!(output_size(1, 0), (2, 2));
    }

    #[test]
    fn bitrate_follows_quality_and_codec() {
        let standard = bitrate(1920, 1080, 60, Quality::Standard, Codec::H264);
        assert_eq!(standard, (1920.0f64 * 1080.0 * 60.0 * 0.07).round() as u32);
        let high = bitrate(1920, 1080, 60, Quality::High, Codec::H264);
        assert!(high > standard * 2);
        let hevc = bitrate(1920, 1080, 60, Quality::Standard, Codec::Hevc);
        assert_eq!(hevc, (1920.0f64 * 1080.0 * 60.0 * 0.07 * 0.6).round() as u32);
        assert_eq!(bitrate(100, 100, 30, Quality::Standard, Codec::H264), 1_000_000);
    }

    #[test]
    fn frame_rates_need_a_fast_display_for_120() {
        assert_eq!(frame_rates(60.0), vec![30, 60]);
        assert_eq!(frame_rates(0.0), vec![30, 60]);
        assert_eq!(frame_rates(120.0), vec![30, 60, 120]);
        assert_eq!(frame_rate(120, 60.0), 60);
        assert_eq!(frame_rate(120, 120.0), 120);
        assert_eq!(frame_rate(30, 120.0), 30);
    }

    #[test]
    fn filename_and_elapsed_label() {
        use chrono::TimeZone;
        let date = chrono::Local.with_ymd_and_hms(2026, 12, 9, 14, 3, 12).unwrap();
        assert_eq!(filename(date.timestamp_millis(), "mp4"), "Screen Recording 2026-12-09 at 14.03.12.mp4");
        assert_eq!(filename(date.timestamp_millis(), "webm"), "Screen Recording 2026-12-09 at 14.03.12.webm");
        assert_eq!(elapsed_label(65.0), "1:05");
        assert_eq!(elapsed_label(750.9), "12:30");
        assert_eq!(elapsed_label(3723.0), "1:02:03");
        assert_eq!(elapsed_label(-3.0), "0:00");
    }

    #[test]
    fn settings_read_odd_values_as_defaults() {
        assert_eq!(normalized_frame_rate(None), 60);
        assert_eq!(normalized_frame_rate(Some(45)), 60);
        assert_eq!(normalized_frame_rate(Some(120)), 120);
        let settings: RecordingSettings = serde_json::from_str(r#"{"codec":"av1","frameRate":45,"quality":"ultra","systemAudio":"yes","microphone":7}"#).unwrap();
        assert_eq!(settings, RecordingSettings::default());
        let settings: RecordingSettings = serde_json::from_str(r#"{"codec":"hevc","frameRate":30,"quality":"high","systemAudio":false,"microphone":"mic-1","showsCursor":false,"uploadWhileRecording":false}"#).unwrap();
        assert_eq!(settings.codec, Codec::Hevc);
        assert_eq!(settings.frame_rate, 30);
        assert_eq!(settings.quality, Quality::High);
        assert!(!settings.system_audio && !settings.shows_cursor && !settings.upload_while_recording);
        assert_eq!(settings.options().microphone.as_deref(), Some("mic-1"));
        assert!(settings.options().has_audio());
        let empty_mic = RecordingSettings { microphone: Some(" ".into()), frame_rate: 7, ..RecordingSettings::default() }.sanitized();
        assert_eq!((empty_mic.microphone, empty_mic.frame_rate), (None, 60));
        // Written back as the Mac names them.
        let json = serde_json::to_value(RecordingSettings::default()).unwrap();
        assert_eq!(json["codec"], "h264");
        assert_eq!(json["uploadWhileRecording"], true);
        assert_eq!(json["format"], "video");
        assert_eq!(json["webcam"], serde_json::Value::Null);
        assert_eq!(json["showKeystrokes"], false);
        assert_eq!(json["keystrokes"], "shortcuts");
    }

    #[test]
    fn recording_tools_settings_read_leniently() {
        let settings: RecordingSettings = serde_json::from_str(
            r#"{"format":"gif","gif":{"frameRate":10},"webcam":"cam-1","webcamSize":"large","webcamShape":"roundedSquare","webcamCorner":"topRight","showClicks":true,"highlightCursor":true,"showKeystrokes":true,"keystrokes":"all"}"#,
        )
        .unwrap();
        assert_eq!(settings.format, RecordingFormat::Gif);
        assert_eq!(settings.gif.frame_rate, 10);
        assert_eq!(settings.webcam.as_deref(), Some("cam-1"));
        assert_eq!((settings.webcam_size, settings.webcam_shape, settings.webcam_corner), (WebcamSize::Large, WebcamShape::RoundedSquare, Corner::TopRight));
        assert!(settings.show_clicks && settings.highlight_cursor && settings.show_keystrokes);
        assert_eq!(settings.keystrokes, KeystrokeMode::All);
        let odd: RecordingSettings = serde_json::from_str(r#"{"format":"avi","gif":3,"webcam":5,"webcamSize":"huge","showClicks":"yes","keystrokes":"some"}"#).unwrap();
        assert_eq!(odd, RecordingSettings::default());
        assert_eq!(WebcamSize::Medium.pixels(), 240.0);
    }

    #[test]
    fn pauses_are_taken_out() {
        let mut clock = RecordingClock::default();
        assert_eq!(clock.position(100.0), None);
        clock.start(100.0);
        clock.start(105.0); // only the first frame starts it
        assert_eq!(clock.position(100.0), Some(0.0));
        assert_eq!(clock.position(103.0), Some(3.0));
        assert_eq!(clock.position(99.0), None);
        clock.pause(104.0);
        assert!(clock.is_paused());
        assert_eq!(clock.position(104.5), None);
        assert_eq!(clock.elapsed(200.0), 4.0);
        clock.resume(110.0);
        assert_eq!(clock.position(111.0), Some(5.0));
        assert_eq!(clock.elapsed(112.0), 6.0);
        clock.pause(120.0);
        clock.resume(121.0);
        assert_eq!(clock.position(122.0), Some(15.0));
    }

    #[test]
    fn resume_without_pause_changes_nothing() {
        let mut clock = RecordingClock::default();
        clock.start(10.0);
        clock.resume(20.0);
        assert_eq!(clock.position(30.0), Some(20.0));
    }

    #[test]
    fn two_sources_are_summed_and_clipped() {
        let mut mix = AudioMixTimeline::new(10.0);
        // 1 s = 10 frames of stereo.
        mix.add(&[0.5; 20], 0.0);
        mix.add(&[0.75; 10], 0.5);
        let (start, samples) = mix.take(1.0);
        assert_eq!(start, 0);
        assert_eq!(samples.len(), 20);
        assert_eq!(samples[..10], [0.5; 10]);
        assert_eq!(samples[10..], [1.0; 10]);
    }

    #[test]
    fn missing_audio_is_silence_and_late_audio_is_dropped() {
        let mut mix = AudioMixTimeline::new(10.0);
        let (_, first) = mix.take(0.5);
        assert_eq!(first, vec![0.0; 10]);
        // Starts 0.2 s before what was handed out: only the rest is kept.
        mix.add(&[0.25; 8], 0.3);
        let (start, second) = mix.take(1.0);
        assert_eq!(start, 5);
        assert_eq!(second[..4], [0.25; 4]);
        assert_eq!(second[4..], [0.0; 6]);
        assert!(mix.take(1.0).1.is_empty());
    }

    #[test]
    fn areas_are_clipped_to_their_monitor() {
        let monitor = Area { x: 0, y: 0, width: 1920, height: 1080 };
        assert_eq!(clip_to_monitor(Area { x: 1800, y: 100, width: 400, height: 50 }, monitor), Some(Area { x: 1800, y: 100, width: 120, height: 50 }));
        assert_eq!(clip_to_monitor(Area { x: 2000, y: 0, width: 10, height: 10 }, monitor), None);
        assert_eq!(clip_to_monitor(Area { x: 5, y: 5, width: 1, height: 10 }, monitor), None);
    }
}
