//! Video and audio conversion per destination (the Mac repo's
//! docs/screen-recording.md, part 3). The same JSON on every platform:
//!
//! ```json
//! "videoProcessing": { "format": "original" | "mp4" },
//! "audioProcessing": { "format": "original" | "wav" }
//! ```
//!
//! What to do with a file is decided here (`video_plan`, `audio_plan`,
//! from the codecs `probe` reads out of an MP4 or MOV), and tested; WAV
//! is written here too (symphonia decodes AIFF, AIFC and CAF). Remuxing
//! and re-encoding video is the platform's: Media Foundation on Windows
//! (`transcode_windows`), GStreamer on Linux (`transcode_linux`).

// Linux reads its own fragmented recordings' length with it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod fragments;
#[cfg(target_os = "linux")]
mod media_linux;
#[cfg(windows)]
mod media_windows;
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub mod tempo;
#[cfg(target_os = "linux")]
mod transcode_linux;
#[cfg(windows)]
mod transcode_windows;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::t;

/// Videos converted to MP4 before they're uploaded to a destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoProcessing {
    #[serde(default, deserialize_with = "lenient_format")]
    pub format: VideoFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VideoFormat {
    #[default]
    Original,
    /// H.264 video and AAC audio in an MP4: plays everywhere.
    Mp4,
}

/// AIFF, AIFC and CAF converted to WAV before they're uploaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioProcessing {
    #[serde(default, deserialize_with = "lenient_format")]
    pub format: AudioFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioFormat {
    #[default]
    Original,
    Wav,
}

impl VideoProcessing {
    pub fn is_off(&self) -> bool {
        self.format == VideoFormat::Original
    }
}

impl AudioProcessing {
    pub fn is_off(&self) -> bool {
        self.format == AudioFormat::Original
    }
}

/// An unknown format reads as `original`, so a newer app's value doesn't
/// make the destination list unreadable.
fn lenient_format<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(deserializer: D) -> Result<T, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// What converting a file to the destination's format takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Already right (or not something this converts).
    Untouched,
    /// Same streams in a new container (MOV to MP4), no re-encoding.
    Remux,
    /// Decoded and encoded again (HEVC, ProRes, VP9 and the like to H.264).
    Reencode,
    /// AIFF / AIFC / CAF to WAV.
    Wav,
}

/// Containers whose tracks `probe` reads (ISO base media: MP4, MOV).
pub const ISO_VIDEO_EXTENSIONS: [&str; 4] = ["mov", "mp4", "m4v", "qt"];
/// Matroska and WebM, always re-encoded (the desktop reads no codecs in
/// them; the Mac leaves them alone, having no decoder for VP9).
pub const MATROSKA_EXTENSIONS: [&str; 2] = ["webm", "mkv"];
pub const WAV_SOURCE_EXTENSIONS: [&str; 4] = ["aif", "aiff", "aifc", "caf"];
/// Sample entry types that need no re-encoding: H.264 (`avc1`, `avc3`)
/// and AAC (`mp4a`).
const COMPATIBLE_VIDEO: [&str; 2] = ["avc1", "avc3"];
const COMPATIBLE_AUDIO: [&str; 1] = ["mp4a"];

/// The plan for a video in `extension` whose tracks use these codecs (the
/// sample entry types `probe` reads). No video track: untouched (an
/// audio-only MOV isn't this setting's business).
pub fn video_plan(extension: &str, video_codecs: &[String], audio_codecs: &[String]) -> Plan {
    let extension = extension.to_ascii_lowercase();
    if MATROSKA_EXTENSIONS.contains(&extension.as_str()) {
        return Plan::Reencode;
    }
    if !ISO_VIDEO_EXTENSIONS.contains(&extension.as_str()) || video_codecs.is_empty() {
        return Plan::Untouched;
    }
    let video_ok = video_codecs.iter().all(|codec| COMPATIBLE_VIDEO.contains(&codec.as_str()));
    let audio_ok = audio_codecs.iter().all(|codec| COMPATIBLE_AUDIO.contains(&codec.as_str()));
    match (video_ok && audio_ok, extension == "mp4") {
        (false, _) => Plan::Reencode,
        (true, true) => Plan::Untouched,
        (true, false) => Plan::Remux,
    }
}

pub fn audio_plan(extension: &str) -> Plan {
    if WAV_SOURCE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()) {
        Plan::Wav
    } else {
        Plan::Untouched
    }
}

/// `name.mov` becomes `name.mp4`.
pub fn renamed(filename: &str, extension: &str) -> String {
    let base = match filename.rfind('.') {
        Some(dot) if dot > 0 => &filename[..dot],
        _ => filename,
    };
    format!("{base}.{extension}")
}

fn extension_of(path: &Path) -> String {
    path.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_ascii_lowercase()
}

// MARK: - Reading an MP4's codecs

/// The sample entry types of an MP4's (or MOV's) video and audio tracks:
/// `avc1`, `hvc1`, `mp4a`, `lpcm`... None when it isn't one.
pub fn probe(path: &Path) -> Option<(Vec<String>, Vec<String>)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    // Only `moov` is read, wherever it is (start or end).
    let mut offset = 0u64;
    while offset + 8 <= length {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; 16];
        file.read_exact(&mut header[..8]).ok()?;
        let mut size = u64::from(u32::from_be_bytes(header[..4].try_into().ok()?));
        let mut header_size = 8;
        if size == 1 {
            file.read_exact(&mut header[8..16]).ok()?;
            size = u64::from_be_bytes(header[8..16].try_into().ok()?);
            header_size = 16;
        } else if size == 0 {
            size = length - offset;
        }
        if size < header_size {
            return None;
        }
        if &header[4..8] == b"moov" {
            // A moov past 64 MiB isn't a real one.
            let body_size = (size - header_size).min(64 * 1024 * 1024) as usize;
            let mut body = vec![0u8; body_size];
            file.read_exact(&mut body).ok()?;
            return Some(codecs_in_moov(&body));
        }
        offset += size;
    }
    None
}

/// The boxes directly inside `data`: (type, body).
fn boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut found = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size = u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        let kind = [data[at + 4], data[at + 5], data[at + 6], data[at + 7]];
        let (body_start, end) = match size {
            0 => (at + 8, data.len()),
            1 if at + 16 <= data.len() => {
                let large = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap_or_default());
                (at + 16, at.saturating_add(usize::try_from(large).unwrap_or(usize::MAX)))
            }
            size if size >= 8 => (at + 8, at.saturating_add(size)),
            _ => break,
        };
        if end > data.len() || body_start > end {
            break;
        }
        found.push((kind, &data[body_start..end]));
        at = end;
    }
    found
}

fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data).into_iter().find(|(found, _)| found == kind).map(|(_, body)| body)
}

fn codecs_in_moov(moov: &[u8]) -> (Vec<String>, Vec<String>) {
    let (mut video, mut audio) = (Vec::new(), Vec::new());
    for (kind, trak) in boxes(moov) {
        if &kind != b"trak" {
            continue;
        }
        let Some(mdia) = child(trak, b"mdia") else { continue };
        // hdlr: version and flags (4), pre_defined (4), handler_type (4).
        let handler = child(mdia, b"hdlr").and_then(|hdlr| hdlr.get(8..12)).map(<[u8]>::to_vec);
        // stsd: version and flags (4), entry_count (4), then the first
        // entry's size (4) and type (4).
        let entry = child(mdia, b"minf")
            .and_then(|minf| child(minf, b"stbl"))
            .and_then(|stbl| child(stbl, b"stsd"))
            .and_then(|stsd| stsd.get(12..16))
            .map(|kind| String::from_utf8_lossy(kind).into_owned());
        match (handler.as_deref(), entry) {
            (Some(b"vide"), Some(entry)) => video.push(entry),
            (Some(b"soun"), Some(entry)) => audio.push(entry),
            _ => {}
        }
    }
    (video, audio)
}

// MARK: - Converting

/// A converted copy in a folder of its own, removed with it.
#[derive(Debug)]
pub struct Converted {
    pub path: PathBuf,
    pub filename: String,
    folder: PathBuf,
}

impl Converted {
    /// The new extension ("mp4", "wav").
    pub fn extension(&self) -> &'static str {
        if self.filename.to_ascii_lowercase().ends_with(".wav") { "wav" } else { "mp4" }
    }
}

impl Drop for Converted {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// "Couldn't convert {name}: kept the original."
pub fn failure_message(filename: &str) -> String {
    t!("Couldn’t convert {0}: kept the original.", filename)
}

fn new_folder() -> std::io::Result<PathBuf> {
    let folder = std::env::temp_dir().join("Aktar").join(format!("convert-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// What a file needs for these settings, without doing it.
pub fn plan_for(path: &Path, video: Option<VideoProcessing>, audio: Option<AudioProcessing>) -> Plan {
    let extension = extension_of(path);
    if audio.is_some_and(|audio| !audio.is_off()) && audio_plan(&extension) == Plan::Wav {
        return Plan::Wav;
    }
    if video.is_none_or(|video| video.is_off()) {
        return Plan::Untouched;
    }
    if MATROSKA_EXTENSIONS.contains(&extension.as_str()) {
        return Plan::Reencode;
    }
    if !ISO_VIDEO_EXTENSIONS.contains(&extension.as_str()) {
        return Plan::Untouched;
    }
    match probe(path) {
        Some((video_codecs, audio_codecs)) => video_plan(&extension, &video_codecs, &audio_codecs),
        // Not readable as an MP4: the platform's decoder may still know it.
        None => Plan::Reencode,
    }
}

/// A converted copy of the file, or none when it goes up as it is. An
/// error is the message for the notification (the caller keeps the
/// original). `progress` gets 0...1 during a re-encode. Blocks: call it
/// off the async runtime's workers.
pub fn convert(path: &Path, filename: &str, video: Option<VideoProcessing>, audio: Option<AudioProcessing>, progress: &(dyn Fn(f64) + Sync)) -> Result<Option<Converted>, String> {
    let plan = plan_for(path, video, audio);
    let (extension, kind) = match plan {
        Plan::Untouched => return Ok(None),
        Plan::Wav => ("wav", plan),
        Plan::Remux | Plan::Reencode => ("mp4", plan),
    };
    let name = renamed(filename, extension);
    let folder = new_folder().map_err(|_| failure_message(filename))?;
    let converted = Converted { path: folder.join(&name), filename: name, folder };
    let result = match kind {
        Plan::Wav => convert_to_wav(path, &converted.path),
        _ => transcode(path, &converted.path, kind == Plan::Remux, progress),
    };
    match result {
        Ok(()) => Ok(Some(converted)),
        Err(error) => {
            log::warn!("Could not convert {filename}: {error}");
            Err(failure_message(filename))
        }
    }
}

#[cfg(target_os = "linux")]
fn transcode(source: &Path, target: &Path, remux: bool, progress: &(dyn Fn(f64) + Sync)) -> Result<(), String> {
    transcode_linux::transcode(source, target, remux, progress)
}

#[cfg(windows)]
fn transcode(source: &Path, target: &Path, remux: bool, progress: &(dyn Fn(f64) + Sync)) -> Result<(), String> {
    transcode_windows::transcode(source, target, remux, progress)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn transcode(_source: &Path, _target: &Path, _remux: bool, _progress: &(dyn Fn(f64) + Sync)) -> Result<(), String> {
    Err("No video encoder on this platform".into())
}

// MARK: - Reading and editing videos (the trim editor, GIFs)

/// What a video is: its picture's size, length and frame rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    /// Seconds; 0 when the file doesn't say.
    pub duration: f64,
    pub frame_rate: f64,
    pub has_audio: bool,
}

/// The video's size, length and frame rate. Blocks.
pub fn media_info(path: &Path) -> Result<MediaInfo, String> {
    #[cfg(windows)]
    return media_windows::info(path);
    #[cfg(target_os = "linux")]
    return media_linux::info(path);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = path;
        Err("No video decoder on this platform".into())
    }
}

/// Decoded frames from `start` seconds on, as BGRA at `width` x `height`:
/// `on_frame(pixels, stride, seconds)` until it returns false or the video
/// ends. Blocks.
pub fn read_frames(path: &Path, width: u32, height: u32, start: f64, on_frame: &mut dyn FnMut(&[u8], u32, f64) -> bool) -> Result<(), String> {
    let mut start = Some(start);
    read_frames_from(path, width, height, &mut || start.take(), on_frame)
}

/// `read_frames` from each second `next_start` gives, with the file opened
/// once.
fn read_frames_from(path: &Path, width: u32, height: u32, next_start: &mut dyn FnMut() -> Option<f64>, on_frame: &mut dyn FnMut(&[u8], u32, f64) -> bool) -> Result<(), String> {
    #[cfg(windows)]
    return media_windows::read_frames(path, width, height, next_start, on_frame);
    #[cfg(target_os = "linux")]
    return media_linux::read_frames(path, width, height, next_start, on_frame);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (path, width, height, next_start, on_frame);
        Err("No video decoder on this platform".into())
    }
}

/// The frame shown at each of `times` (seconds), `width` x `height`, given
/// to `on_frame` in that order. Blocks.
pub fn frames_at(path: &Path, width: u32, height: u32, times: &[f64], frame_rate: f64, on_frame: &mut dyn FnMut(Result<image::RgbaImage, String>)) {
    let mut rest = times;
    while !rest.is_empty() {
        let search = std::cell::RefCell::new(FrameSearch::new(rest, frame_rate));
        let read = {
            let mut given = 0;
            let result = read_frames_from(
                path,
                width,
                height,
                &mut || {
                    let start = search.borrow_mut().next_start();
                    // The frames found by now, while the reader is idle.
                    for found in search.borrow_mut().take_done() {
                        given += 1;
                        on_frame(found.map(|(pixels, stride)| rgba(&pixels, stride, width, height)).ok_or_else(|| "No frame there".to_string()));
                    }
                    start
                },
                &mut |pixels, stride, time| search.borrow_mut().take(pixels, stride, time),
            );
            result.map(|()| given).map_err(|error| (given, error))
        };
        match read {
            Ok(_) => return,
            // One frame that can't be read doesn't cost the others theirs.
            Err((given, error)) => {
                on_frame(Err(error));
                rest = &rest[(given + 1).min(rest.len())..];
            }
        }
    }
}

/// Finds the frame shown at each time: the first one from there on, else
/// the last one before it (a screen recording has no new frame while
/// nothing changes, and its sound can run past the last frame).
struct FrameSearch<'a> {
    times: &'a [f64],
    /// The time looked for, and how many places it was read from.
    index: usize,
    tries: usize,
    early: f64,
    found: Option<(Vec<u8>, u32)>,
    done: Vec<Option<(Vec<u8>, u32)>>,
}

impl<'a> FrameSearch<'a> {
    fn new(times: &'a [f64], frame_rate: f64) -> Self {
        Self { times, index: 0, tries: 0, early: 0.5 / frame_rate.max(1.0), found: None, done: Vec::new() }
    }

    /// Where to read from next: called first, and after each read's end.
    fn next_start(&mut self) -> Option<f64> {
        // An accurate seek past the last frame finds nothing: then from a
        // bit before.
        let starts = |at: f64| [at, (at - 2.0).max(0.0), 0.0];
        let ended = self.tries > 0 && (self.found.is_some() || self.tries == 3 || starts(self.times[self.index])[self.tries - 1] == 0.0);
        if ended {
            self.done.push(self.found.take());
            self.index += 1;
            self.tries = 0;
        }
        let at = *self.times.get(self.index)?;
        self.tries += 1;
        Some(starts(at)[self.tries - 1])
    }

    /// A frame read; whether the next one is wanted too.
    fn take(&mut self, pixels: &[u8], stride: u32, time: f64) -> bool {
        self.found = Some((pixels.to_vec(), stride));
        time + self.early < self.times[self.index]
    }

    fn take_done(&mut self) -> Vec<Option<(Vec<u8>, u32)>> {
        std::mem::take(&mut self.done)
    }
}

/// BGRA rows as an image.
fn rgba(pixels: &[u8], stride: u32, width: u32, height: u32) -> image::RgbaImage {
    let mut image = image::RgbaImage::new(width, height);
    for (y, row) in image.rows_mut().enumerate() {
        let line = &pixels[y * stride as usize..];
        for (x, pixel) in row.enumerate() {
            let i = x * 4;
            *pixel = image::Rgba([line[i + 2], line[i + 1], line[i], 255]);
        }
    }
    image
}

/// `source` with the trim editor's `edits` applied, written to `target`
/// (an MP4; WebM on Linux without an H.264 encoder). Blocks.
pub fn render_edits(source: &Path, target: &Path, edits: &crate::video_edit::edits::Edits, progress: &(dyn Fn(f64) + Sync), cancel: &std::sync::atomic::AtomicBool) -> Result<(), String> {
    #[cfg(windows)]
    return media_windows::render(source, target, edits, progress, cancel);
    #[cfg(target_os = "linux")]
    return media_linux::render(source, target, edits, progress, cancel);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (source, target, edits, progress, cancel);
        Err("No video encoder on this platform".into())
    }
}

// MARK: - WAV

/// The WAV a source's samples are written as: the same rate and channels;
/// 16-bit when the source is compressed (AIFC's codecs), else its own bit
/// depth (float stays float).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub float: bool,
}

impl WavFormat {
    /// From what the decoder says about the source's samples.
    pub fn for_source(sample_rate: u32, channels: u16, sample_format: Option<symphonia::core::audio::sample::SampleFormat>) -> Self {
        use symphonia::core::audio::sample::SampleFormat::*;
        let (bits, float) = match sample_format {
            Some(U8 | S8) => (8, false),
            Some(U16 | S16) => (16, false),
            Some(U24 | S24) => (24, false),
            Some(U32 | S32) => (32, false),
            Some(F32 | F64) => (32, true),
            None => (16, false),
        };
        Self { sample_rate, channels, bits, float }
    }

    /// The 44-byte RIFF header for `data_length` bytes of samples.
    pub fn header(&self, data_length: u32) -> Vec<u8> {
        let block_align = self.channels * (self.bits / 8);
        let mut header = Vec::with_capacity(44);
        header.extend(b"RIFF");
        header.extend(36u32.saturating_add(data_length).to_le_bytes());
        header.extend(b"WAVEfmt ");
        header.extend(16u32.to_le_bytes());
        header.extend((if self.float { 3u16 } else { 1u16 }).to_le_bytes());
        header.extend(self.channels.to_le_bytes());
        header.extend(self.sample_rate.to_le_bytes());
        header.extend((self.sample_rate * u32::from(block_align)).to_le_bytes());
        header.extend(block_align.to_le_bytes());
        header.extend(self.bits.to_le_bytes());
        header.extend(b"data");
        header.extend(data_length.to_le_bytes());
        header
    }

    /// One sample (-1...1) in this format, little-endian.
    pub fn write_sample(&self, sample: f32, out: &mut Vec<u8>) {
        let sample = sample.clamp(-1.0, 1.0);
        match (self.bits, self.float) {
            (32, true) => out.extend(sample.to_le_bytes()),
            // 8-bit WAV is unsigned.
            (8, _) => out.push(((sample * 127.0).round() as i32 + 128) as u8),
            (16, _) => out.extend(((sample * 32767.0).round() as i16).to_le_bytes()),
            (24, _) => out.extend(&((f64::from(sample) * 8_388_607.0).round() as i32).to_le_bytes()[..3]),
            _ => out.extend(((f64::from(sample) * 2_147_483_647.0).round() as i32).to_le_bytes()),
        }
    }
}

/// AIFF, AIFC or CAF at `source` as a WAV at `target`.
pub fn convert_to_wav(source: &Path, target: &Path) -> Result<(), String> {
    use std::io::{Seek, SeekFrom, Write};
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let file = std::fs::File::open(source).map_err(|error| error.to_string())?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    let extension = extension_of(source);
    if !extension.is_empty() {
        hint.with_extension(&extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|error| error.to_string())?;
    let track = format.default_track(TrackType::Audio).ok_or("no sound")?;
    let params = track.codec_params.as_ref().and_then(|params| params.audio()).ok_or("no sound")?.clone();
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|error| error.to_string())?;
    let channels = params.channels.as_ref().map_or(0, |channels| channels.count()) as u16;
    let mut wav: Option<WavFormat> = (channels > 0)
        .then(|| params.sample_rate.map(|rate| WavFormat::for_source(rate, channels, params.sample_format)))
        .flatten();

    let mut output = std::io::BufWriter::new(std::fs::File::create(target).map_err(|error| error.to_string())?);
    output.write_all(&[0u8; 44]).map_err(|error| error.to_string())?;
    let mut data_length: u64 = 0;
    let mut interleaved: Vec<f32> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(Error::IoError(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.to_string()),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(Error::DecodeError(_)) => continue,
            Err(error) => return Err(error.to_string()),
        };
        let format = *wav.get_or_insert_with(|| WavFormat::for_source(decoded.spec().rate(), decoded.spec().channels().count() as u16, params.sample_format));
        decoded.copy_to_vec_interleaved(&mut interleaved);
        bytes.clear();
        for sample in &interleaved {
            format.write_sample(*sample, &mut bytes);
        }
        output.write_all(&bytes).map_err(|error| error.to_string())?;
        data_length += bytes.len() as u64;
    }
    let wav = wav.ok_or("no sound")?;
    let data_length = u32::try_from(data_length).map_err(|_| "Too long for a WAV file".to_string())?;
    if data_length == 0 {
        return Err("no sound".into());
    }
    output.seek(SeekFrom::Start(0)).map_err(|error| error.to_string())?;
    output.write_all(&wav.header(data_length)).map_err(|error| error.to_string())?;
    output.flush().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codecs(list: &[&str]) -> Vec<String> {
        list.iter().map(|codec| codec.to_string()).collect()
    }

    #[test]
    fn h264_mp4_stays_as_it_is() {
        assert_eq!(video_plan("mp4", &codecs(&["avc1"]), &codecs(&["mp4a"])), Plan::Untouched);
        assert_eq!(video_plan("MP4", &codecs(&["avc1"]), &[]), Plan::Untouched);
    }

    #[test]
    fn h264_mov_is_remuxed() {
        assert_eq!(video_plan("mov", &codecs(&["avc1"]), &codecs(&["mp4a"])), Plan::Remux);
        assert_eq!(video_plan("m4v", &codecs(&["avc3"]), &[]), Plan::Remux);
    }

    #[test]
    fn other_codecs_are_reencoded() {
        assert_eq!(video_plan("mov", &codecs(&["hvc1"]), &codecs(&["mp4a"])), Plan::Reencode);
        assert_eq!(video_plan("mp4", &codecs(&["hev1"]), &[]), Plan::Reencode);
        // Linear PCM audio in a MOV can't go into an MP4 as it is.
        assert_eq!(video_plan("mov", &codecs(&["avc1"]), &codecs(&["lpcm"])), Plan::Reencode);
        assert_eq!(video_plan("webm", &[], &[]), Plan::Reencode);
    }

    #[test]
    fn audio_only_and_other_files_are_left_alone() {
        assert_eq!(video_plan("mov", &[], &codecs(&["mp4a"])), Plan::Untouched);
        assert_eq!(video_plan("avi", &codecs(&["hvc1"]), &[]), Plan::Untouched);
    }

    #[test]
    fn audio_plan_and_names() {
        for extension in ["aif", "AIFF", "aifc", "caf"] {
            assert_eq!(audio_plan(extension), Plan::Wav);
        }
        for extension in ["wav", "mp3", "m4a", "flac"] {
            assert_eq!(audio_plan(extension), Plan::Untouched);
        }
        assert_eq!(renamed("clip.final.mov", "mp4"), "clip.final.mp4");
        assert_eq!(renamed("sound", "wav"), "sound.wav");
        assert_eq!(renamed(".hidden", "wav"), ".hidden.wav");
    }

    #[test]
    fn settings_read_leniently() {
        let video: VideoProcessing = serde_json::from_str(r#"{"format":"mp4"}"#).unwrap();
        assert_eq!(video.format, VideoFormat::Mp4);
        let unknown: VideoProcessing = serde_json::from_str(r#"{"format":"webm"}"#).unwrap();
        assert!(unknown.is_off());
        let missing: VideoProcessing = serde_json::from_str("{}").unwrap();
        assert!(missing.is_off());
        let audio: AudioProcessing = serde_json::from_str(r#"{"format":"wav"}"#).unwrap();
        assert_eq!(audio.format, AudioFormat::Wav);
        assert_eq!(serde_json::to_string(&audio).unwrap(), r#"{"format":"wav"}"#);
    }

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut data = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        data.extend(kind);
        data.extend(body);
        data
    }

    /// A track with only what `probe` reads: its handler and first sample
    /// entry.
    fn track(handler: &[u8; 4], entry: &[u8; 4]) -> Vec<u8> {
        let hdlr = mp4_box(b"hdlr", &[&[0u8; 8][..], handler, &[0u8; 12]].concat());
        let stsd = mp4_box(b"stsd", &[&[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 16][..], entry, &[0u8; 8]].concat());
        let stbl = mp4_box(b"stbl", &stsd);
        let minf = mp4_box(b"minf", &stbl);
        let mdia = mp4_box(b"mdia", &[hdlr, minf].concat());
        mp4_box(b"trak", &mdia)
    }

    #[test]
    fn probes_the_tracks_of_an_mp4() {
        let moov = mp4_box(b"moov", &[mp4_box(b"mvhd", &[0u8; 100]), track(b"vide", b"hvc1"), track(b"soun", b"mp4a")].concat());
        let file = [mp4_box(b"ftyp", b"isomiso2"), mp4_box(b"mdat", &[1u8; 64]), moov].concat();
        let path = std::env::temp_dir().join(format!("aktar-probe-{}.mov", crate::util::new_id()));
        std::fs::write(&path, &file).unwrap();
        assert_eq!(probe(&path), Some((codecs(&["hvc1"]), codecs(&["mp4a"]))));
        let mp4 = Some(VideoProcessing { format: VideoFormat::Mp4 });
        assert_eq!(plan_for(&path, mp4, None), Plan::Reencode);
        assert_eq!(plan_for(&path, None, None), Plan::Untouched);
        std::fs::write(&path, b"not a movie").unwrap();
        assert_eq!(probe(&path), None);
        let _ = std::fs::remove_file(&path);
    }

    /// A big-endian 16-bit stereo AIFF: one second of a 440 Hz tone.
    fn aiff(rate: u32) -> Vec<u8> {
        let frames = rate;
        let mut samples = Vec::new();
        for index in 0..frames {
            let value = ((f64::from(index) * 2.0 * std::f64::consts::PI * 440.0 / f64::from(rate)).sin() * 0.5 * 32767.0) as i16;
            samples.extend(value.to_be_bytes());
            samples.extend(value.to_be_bytes());
        }
        // COMM: channels, frames, bits, 80-bit extended sample rate.
        let mut comm = Vec::new();
        comm.extend(2u16.to_be_bytes());
        comm.extend(frames.to_be_bytes());
        comm.extend(16u16.to_be_bytes());
        let exponent = 16383 + 31 - rate.leading_zeros() as u16;
        let mantissa = u64::from(rate) << (63 - (31 - rate.leading_zeros()));
        comm.extend(exponent.to_be_bytes());
        comm.extend(mantissa.to_be_bytes());
        let mut ssnd = vec![0u8; 8];
        ssnd.extend(samples);
        let chunk = |kind: &[u8], body: &[u8]| [kind, &(body.len() as u32).to_be_bytes(), body].concat();
        let body = [b"AIFF".to_vec(), chunk(b"COMM", &comm), chunk(b"SSND", &ssnd)].concat();
        [b"FORM".to_vec(), (body.len() as u32).to_be_bytes().to_vec(), body].concat()
    }

    #[test]
    fn aiff_becomes_wav() {
        let folder = std::env::temp_dir().join(format!("aktar-wav-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("tone.aiff");
        std::fs::write(&source, aiff(44_100)).unwrap();
        let converted = convert(&source, "tone.aiff", None, Some(AudioProcessing { format: AudioFormat::Wav }), &|_| {}).unwrap().unwrap();
        assert_eq!(converted.filename, "tone.wav");
        assert_eq!(converted.extension(), "wav");
        let data = std::fs::read(&converted.path).unwrap();
        assert_eq!(&data[..4], b"RIFF");
        assert_eq!(&data[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes([data[22], data[23]]), 2, "channels");
        assert_eq!(u32::from_le_bytes(data[24..28].try_into().unwrap()), 44_100, "rate");
        assert_eq!(u16::from_le_bytes([data[34], data[35]]), 16, "bits");
        assert_eq!(u32::from_le_bytes(data[40..44].try_into().unwrap()) as usize, 44_100 * 4);
        assert_eq!(data.len(), 44 + 44_100 * 4);
        // The samples came through: a quarter period in, the tone is up.
        let sample = |frame: usize| i16::from_le_bytes([data[44 + frame * 4], data[45 + frame * 4]]);
        assert!(sample(25) > 10_000, "{}", sample(25));
        let path = converted.path.clone();
        drop(converted);
        assert!(!path.exists(), "the copy goes with it");
        // Off, or another kind of file: nothing to do.
        assert!(convert(&source, "tone.aiff", None, None, &|_| {}).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn wav_headers_and_samples() {
        let format = WavFormat { sample_rate: 48_000, channels: 1, bits: 24, float: false };
        let header = format.header(6);
        assert_eq!(header.len(), 44);
        assert_eq!(u32::from_le_bytes(header[4..8].try_into().unwrap()), 42);
        assert_eq!(u32::from_le_bytes(header[28..32].try_into().unwrap()), 144_000);
        let mut out = Vec::new();
        format.write_sample(1.0, &mut out);
        format.write_sample(-1.0, &mut out);
        assert_eq!(out, [0xFF, 0xFF, 0x7F, 0x01, 0x00, 0x80]);
        let float = WavFormat { float: true, bits: 32, ..format };
        assert_eq!(u16::from_le_bytes([float.header(0)[20], float.header(0)[21]]), 3);
        let eight = WavFormat { bits: 8, ..format };
        let mut out = Vec::new();
        eight.write_sample(0.0, &mut out);
        assert_eq!(out, [128]);
    }

    /// Frames at 0, 1, 2 and 3 s: what's shown at a time, and past the end.
    #[test]
    fn finds_the_frame_shown_at_each_time() {
        let mut search = FrameSearch::new(&[1.0, 2.4, 9.0, 0.0], 10.0);
        let mut starts = Vec::new();
        while let Some(start) = search.next_start() {
            starts.push(start);
            for frame in 0..4u8 {
                let time = f64::from(frame);
                if time >= start && !search.take(&[frame], 4, time) {
                    break;
                }
            }
        }
        assert_eq!(starts, vec![1.0, 2.4, 9.0, 7.0, 0.0, 0.0]);
        let frames: Vec<u8> = search.take_done().into_iter().map(|found| found.unwrap().0[0]).collect();
        assert_eq!(frames, vec![1, 3, 3, 0]);
    }

    #[test]
    fn a_video_without_frames_ends_the_search() {
        let mut search = FrameSearch::new(&[5.0, 0.0], 30.0);
        let starts: Vec<f64> = std::iter::from_fn(|| search.next_start()).collect();
        assert_eq!(starts, vec![5.0, 3.0, 0.0, 0.0]);
        assert_eq!(search.take_done(), vec![None, None]);
    }

    /// The trim editor's render and frames on a real recording, on this
    /// platform's decoder (Media Foundation or GStreamer):
    /// `AKTAR_RENDER_SOURCE=/path/recording.mp4 cargo test renders_a_recording -- --ignored`.
    #[test]
    #[ignore]
    #[cfg(any(windows, target_os = "linux"))]
    fn renders_a_recording() {
        use crate::video_edit::edits::Edits;
        let source = PathBuf::from(std::env::var("AKTAR_RENDER_SOURCE").expect("AKTAR_RENDER_SOURCE"));
        let info = media_info(&source).unwrap();
        assert!(info.duration > 6.0, "needs a recording over 6 s");
        let never = std::sync::atomic::AtomicBool::new(false);
        let d = info.duration;
        let cases = [
            ("reencode", Edits { version: 1, duration: d, ranges: vec![[0.5, 2.5], [4.0, d - 0.5]], muted: vec![[1.0, 2.0]], speed: 1.5 }),
            ("passthrough", Edits { version: 1, duration: d, ranges: vec![[0.0, d - 1.0]], muted: vec![], speed: 1.0 }),
            ("slow", Edits { version: 1, duration: d, ranges: vec![[1.0, 3.0]], muted: vec![], speed: 0.5 }),
        ];
        for (name, edits) in cases {
            let target = std::env::temp_dir().join(format!("aktar-render-{name}.mp4"));
            let started = std::time::Instant::now();
            render_edits(&source, &target, &edits, &|_| {}, &never).unwrap();
            let out = media_info(&target).unwrap();
            println!("{name}: {:.3} s (expected {:.3}), {}x{}, audio {}, {:?}", out.duration, edits.output_duration(), out.width, out.height, out.has_audio, started.elapsed());
            assert!((out.duration - edits.output_duration()).abs() < 0.15, "{name}: {} vs {}", out.duration, edits.output_duration());
            assert_eq!(out.has_audio, info.has_audio, "{name}");
        }
        // The filmstrip's frames, read with the file opened once, are the
        // ones each gets on its own.
        let times = [0.0, d / 2.0, 1.0, d - 0.05, d + 1.0, d / 3.0];
        let (mut together, mut alone) = (Vec::new(), Vec::new());
        let started = std::time::Instant::now();
        frames_at(&source, 160, 90, &times, info.frame_rate, &mut |frame| together.push(frame.unwrap()));
        println!("{} frames in {:?}", times.len(), started.elapsed());
        let started = std::time::Instant::now();
        for at in times {
            frames_at(&source, 160, 90, &[at], info.frame_rate, &mut |frame| alone.push(frame.unwrap()));
        }
        println!("one by one in {:?}", started.elapsed());
        assert!(together == alone);
        assert!(together.iter().all(|frame| frame.dimensions() == (160, 90)));
    }
}
