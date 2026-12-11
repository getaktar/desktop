//! Animated GIFs for Aktar (the Mac repo's docs/recording-tools.md, part 1
//! "GIF"): RGBA or BGRA frames with timestamps go in, a GIF file comes out.
//!
//! A GIF is always made from a video the app already has: each platform
//! decodes it (AVAssetReader, Media Foundation, GStreamer, MediaCodec) and
//! hands the frames to [`GifEncoder`]. This crate knows nothing of videos,
//! destinations or translations, so the desktop app, the Mac app (through
//! UniFFI) and the mobile app (through its native module) wrap the same
//! code. Its source of truth is the desktop repo (`crates/gif-core`); the
//! others keep exact copies.
//!
//! What it does for a small file:
//!
//! - Frames are sampled at the GIF's frame rate (extra frames are skipped,
//!   see [`GifEncoder::wants_frame`]) and scaled down to the maximum width
//!   (never up) by area averaging.
//! - Frame differencing: pixels unchanged since they were last drawn become
//!   transparent and each frame is cropped to the rectangle that changed,
//!   so a still screen costs almost nothing. A frame with no change at all
//!   is merged into the one before (a longer delay).
//! - Delays are in hundredths of a second; every frame's start is rounded
//!   on the timeline rather than its own length, so rounding errors don't
//!   add up and the GIF lasts as long as the video (to within 20 ms: no
//!   frame is shorter than that, browsers would slow it down).
//! - Quality Standard: one palette (Wu) for the first frame, reused until a
//!   scene change (more than half the picture changes), no dithering.
//!   Quality High: a palette (k-means) per frame and Floyd-Steinberg
//!   dithering.
//! - A size cap ([`GifOptions::max_bytes`]) stops with
//!   [`GifError::TooLarge`]; a [`CancelFlag`] stops with
//!   [`GifError::Cancelled`]. Either way, and whenever the encoder is
//!   dropped before [`GifEncoder::finish`], the partial file is removed.
//!
//! The public API only uses plain numbers, byte slices, paths and simple
//! enums, so it stays easy to wrap for FFI.

mod resize;
mod timing;

use std::fmt;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use quantette::dither::FloydSteinberg;
use quantette::kmeans::KmeansOptions;
use quantette::{ImageRef, PaletteBuf, PaletteSize, Pipeline, QuantizeMethod};

use quantette::deps::palette::Srgb;

pub use timing::output_size;

/// The size cap used when the caller has no other: 100 MB.
pub const DEFAULT_MAX_BYTES: u64 = 100 * 1000 * 1000;

/// The frame rates the GIF settings offer. Any rate from 1 to 50 works.
pub const FRAME_RATES: [u32; 4] = [10, 15, 20, 25];

/// The widths the GIF settings offer; 0 is the source's own width.
pub const MAX_WIDTHS: [u32; 5] = [0, 1280, 960, 640, 480];

/// Pixels whose channels all moved by no more than this since they were
/// last drawn count as unchanged: decoded video wobbles by a step or two
/// on a still screen.
const CHANGE_TOLERANCE: u8 = 3;

/// A frame where more than this share of the picture changed starts a new
/// scene (a new palette, Standard quality).
const SCENE_CHANGE_SHARE: f64 = 0.5;

/// Colors per palette: one index is kept for transparency.
const MAX_COLORS: u16 = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    /// One palette per scene, no dithering: smaller and faster.
    Standard,
    /// A palette per frame with dithering: smoother gradients and photos.
    High,
}

/// The byte order of the pixels handed to [`GifEncoder::add_frame`]. Alpha
/// is ignored: video frames are opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    /// What AVFoundation and Media Foundation (RGB32) give.
    Bgra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GifOptions {
    /// Frames per second, 1 to 50 (clamped). The settings offer
    /// [`FRAME_RATES`].
    pub fps: u32,
    /// The widest the GIF may be, 0 for the source's width. Never upscaled.
    pub max_width: u32,
    pub quality: Quality,
    /// Plays forever when true, once when false.
    pub loop_forever: bool,
    /// The encoder stops with [`GifError::TooLarge`] past this many bytes;
    /// 0 for no cap.
    pub max_bytes: u64,
}

impl Default for GifOptions {
    fn default() -> Self {
        GifOptions {
            fps: 15,
            max_width: 960,
            quality: Quality::Standard,
            loop_forever: true,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GifError {
    /// The source size is 0 or too big for a GIF (65535 pixels a side).
    InvalidSize { width: u32, height: u32 },
    /// A frame's buffer is shorter than its size says.
    FrameTooSmall { expected: u64, actual: u64 },
    /// `finish` was called before any frame.
    NoFrames,
    /// The GIF passed the size cap.
    TooLarge { limit_bytes: u64 },
    Cancelled,
    /// Creating or writing the file failed.
    Io { message: String },
}

impl fmt::Display for GifError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GifError::InvalidSize { width, height } => {
                write!(f, "a GIF can't be {width} x {height} pixels")
            }
            GifError::FrameTooSmall { expected, actual } => {
                write!(f, "the frame has {actual} bytes, {expected} were expected")
            }
            GifError::NoFrames => write!(f, "the video had no frames"),
            GifError::TooLarge { limit_bytes } => {
                write!(f, "the GIF would be larger than {} MB", limit_bytes / 1_000_000)
            }
            GifError::Cancelled => write!(f, "cancelled"),
            GifError::Io { message } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for GifError {}

impl From<std::io::Error> for GifError {
    fn from(error: std::io::Error) -> Self {
        GifError::Io { message: error.to_string() }
    }
}

impl From<gif::EncodingError> for GifError {
    fn from(error: gif::EncodingError) -> Self {
        GifError::Io { message: error.to_string() }
    }
}

/// Stops an encoder from another thread: the next `add_frame` or `finish`
/// fails with [`GifError::Cancelled`]. Clones share the flag.
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        CancelFlag::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What [`GifEncoder::finish`] made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GifSummary {
    pub width: u32,
    pub height: u32,
    /// Frames in the file (after merging unchanged ones).
    pub frames: u32,
    /// The total of the delays, in milliseconds (a multiple of 10).
    pub duration_ms: u64,
    pub bytes: u64,
}

/// Counts what goes to the file, for the size cap.
struct Counting<W: Write> {
    inner: W,
    written: u64,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// A frame waiting for the next one, which decides its delay.
struct Pending {
    start_cs: u64,
    left: u16,
    top: u16,
    width: u16,
    height: u16,
    indices: Vec<u8>,
    /// None: the global palette.
    palette: Option<Vec<u8>>,
    transparent: Option<u8>,
}

type Writer = gif::Encoder<Counting<BufWriter<File>>>;

/// Writes one GIF. Create it, add frames in time order, then `finish`.
pub struct GifEncoder {
    path: PathBuf,
    file: Option<File>,
    writer: Option<Writer>,
    options: GifOptions,
    format: PixelFormat,
    source_width: u32,
    source_height: u32,
    width: u32,
    height: u32,
    cancel: CancelFlag,
    sampler: timing::Sampler,
    /// The first frame's timestamp: the GIF's time zero.
    origin_ms: Option<u64>,
    /// The source color of every pixel when it was last drawn.
    drawn: Vec<[u8; 3]>,
    /// The palette of the current scene (Standard), without the
    /// transparent slot, and whether it is the global one.
    scene_palette: Vec<[u8; 3]>,
    scene_is_global: bool,
    pending: Option<Pending>,
    frames: u32,
    duration_cs: u64,
    finished: bool,
}

impl GifEncoder {
    /// Creates (or replaces) the file at `path` for frames of
    /// `source_width` x `source_height` pixels in `format`.
    pub fn create(
        path: impl AsRef<Path>,
        source_width: u32,
        source_height: u32,
        format: PixelFormat,
        options: GifOptions,
    ) -> Result<Self, GifError> {
        if source_width == 0 || source_height == 0 {
            return Err(GifError::InvalidSize { width: source_width, height: source_height });
        }
        let (width, height) = output_size(source_width, source_height, options.max_width);
        if width > u32::from(u16::MAX) || height > u32::from(u16::MAX) {
            return Err(GifError::InvalidSize { width, height });
        }
        let options = GifOptions { fps: options.fps.clamp(1, 50), ..options };
        let path = path.as_ref().to_path_buf();
        let file = File::create(&path)?;
        Ok(GifEncoder {
            path,
            file: Some(file),
            writer: None,
            sampler: timing::Sampler::new(options.fps),
            options,
            format,
            source_width,
            source_height,
            width,
            height,
            cancel: CancelFlag::new(),
            origin_ms: None,
            drawn: Vec::new(),
            scene_palette: Vec::new(),
            scene_is_global: false,
            pending: None,
            frames: 0,
            duration_cs: 0,
            finished: false,
        })
    }

    /// The GIF's size in pixels (the source scaled to the maximum width).
    pub fn output_width(&self) -> u32 {
        self.width
    }

    pub fn output_height(&self) -> u32 {
        self.height
    }

    /// A flag that cancels this encoder from any thread.
    pub fn cancel_flag(&self) -> CancelFlag {
        self.cancel.clone()
    }

    /// Whether a frame at `timestamp_ms` would be used. Decoders can ask
    /// before converting a frame; `add_frame` skips the others anyway.
    pub fn wants_frame(&self, timestamp_ms: u64) -> bool {
        let relative = timestamp_ms.saturating_sub(self.origin_ms.unwrap_or(timestamp_ms));
        let last_cs = self.pending.as_ref().map(|p| p.start_cs);
        self.sampler.wants(relative, last_cs)
    }

    /// Adds a frame shown from `timestamp_ms` (any clock, in time order;
    /// the first frame is time zero). `bytes_per_row` is the row stride,
    /// 0 for tightly packed rows. Returns whether the frame was used
    /// (false when it falls between two samples of the frame rate).
    pub fn add_frame(
        &mut self,
        pixels: &[u8],
        bytes_per_row: u32,
        timestamp_ms: u64,
    ) -> Result<bool, GifError> {
        if self.cancel.is_cancelled() {
            return Err(GifError::Cancelled);
        }
        if !self.wants_frame(timestamp_ms) {
            return Ok(false);
        }
        let stride = if bytes_per_row == 0 { self.source_width * 4 } else { bytes_per_row };
        let expected = u64::from(stride) * u64::from(self.source_height - 1)
            + u64::from(self.source_width) * 4;
        if stride < self.source_width * 4 || (pixels.len() as u64) < expected {
            return Err(GifError::FrameTooSmall { expected, actual: pixels.len() as u64 });
        }
        let origin = *self.origin_ms.get_or_insert(timestamp_ms);
        let relative = timestamp_ms.saturating_sub(origin);
        self.sampler.took(relative);

        let rgb = resize::to_rgb(
            pixels,
            stride as usize,
            self.source_width as usize,
            self.source_height as usize,
            self.width as usize,
            self.height as usize,
            self.format == PixelFormat::Bgra,
        );
        let start_cs = timing::centiseconds(relative);
        if self.drawn.is_empty() {
            self.first_frame(rgb, start_cs)?;
        } else {
            self.next_frame(&rgb, start_cs)?;
        }
        Ok(true)
    }

    /// Writes the last frame, lasting until `end_ms` (on the frames' clock:
    /// the video's end), and closes the file.
    pub fn finish(mut self, end_ms: u64) -> Result<GifSummary, GifError> {
        if self.cancel.is_cancelled() {
            return Err(GifError::Cancelled);
        }
        let Some(origin) = self.origin_ms else {
            return Err(GifError::NoFrames);
        };
        let end_cs = timing::centiseconds(end_ms.saturating_sub(origin));
        self.flush_pending(end_cs)?;
        let writer = self.writer.take().ok_or(GifError::NoFrames)?;
        let mut counting = writer.into_inner()?;
        counting.flush()?;
        let bytes = counting.written;
        drop(counting);
        self.check_size(bytes)?;
        if let Some(file) = self.file.take() {
            file.sync_all().ok();
        }
        self.finished = true;
        Ok(GifSummary {
            width: self.width,
            height: self.height,
            frames: self.frames,
            duration_ms: self.duration_cs * 10,
            bytes,
        })
    }

    fn first_frame(&mut self, rgb: Vec<[u8; 3]>, start_cs: u64) -> Result<(), GifError> {
        let palette = match self.options.quality {
            Quality::Standard => wu_palette(&rgb),
            Quality::High => kmeans_palette(&rgb),
        };
        let indices = map_to_palette(
            &rgb,
            self.width,
            self.height,
            &palette,
            self.options.quality == Quality::High,
        );
        let file = self.file.as_ref().ok_or(GifError::NoFrames)?.try_clone()?;
        let counting = Counting { inner: BufWriter::new(file), written: 0 };
        let mut writer = gif::Encoder::new(
            counting,
            self.width as u16,
            self.height as u16,
            &palette_bytes(&palette),
        )?;
        if self.options.loop_forever {
            writer.set_repeat(gif::Repeat::Infinite)?;
        }
        self.writer = Some(writer);
        self.scene_palette = palette;
        self.scene_is_global = true;
        self.drawn = rgb;
        self.pending = Some(Pending {
            start_cs,
            left: 0,
            top: 0,
            width: self.width as u16,
            height: self.height as u16,
            indices,
            palette: None,
            transparent: None,
        });
        Ok(())
    }

    fn next_frame(&mut self, rgb: &[[u8; 3]], start_cs: u64) -> Result<(), GifError> {
        let width = self.width as usize;
        let changed: Vec<bool> = rgb
            .iter()
            .zip(&self.drawn)
            .map(|(a, b)| differs(*a, *b))
            .collect();
        let Some(rect) = changed_rect(&changed, width) else {
            // Nothing changed: the frame before just lasts longer.
            return Ok(());
        };
        let changed_count = changed.iter().filter(|c| **c).count();

        let (x0, y0, x1, y1) = rect;
        let crop_w = x1 - x0;
        let crop_h = y1 - y0;
        let mut crop = Vec::with_capacity(crop_w * crop_h);
        let mut changed_pixels = Vec::with_capacity(changed_count);
        for y in y0..y1 {
            for x in x0..x1 {
                let i = y * width + x;
                crop.push(rgb[i]);
                if changed[i] {
                    changed_pixels.push(rgb[i]);
                }
            }
        }

        let (palette, local) = match self.options.quality {
            Quality::High => (kmeans_palette(&changed_pixels), true),
            Quality::Standard => {
                let share = changed_count as f64 / rgb.len() as f64;
                if share > SCENE_CHANGE_SHARE {
                    self.scene_palette = wu_palette(&changed_pixels);
                    self.scene_is_global = false;
                }
                (self.scene_palette.clone(), !self.scene_is_global)
            }
        };
        let mut indices = map_to_palette(
            &crop,
            crop_w as u32,
            crop_h as u32,
            &palette,
            self.options.quality == Quality::High,
        );
        let transparent = palette.len() as u8;
        let mut any_transparent = false;
        for (row, y) in (y0..y1).enumerate() {
            for (col, x) in (x0..x1).enumerate() {
                let i = y * width + x;
                if changed[i] {
                    self.drawn[i] = rgb[i];
                } else {
                    indices[row * crop_w + col] = transparent;
                    any_transparent = true;
                }
            }
        }

        self.flush_pending(start_cs)?;
        self.pending = Some(Pending {
            start_cs,
            left: x0 as u16,
            top: y0 as u16,
            width: crop_w as u16,
            height: crop_h as u16,
            indices,
            palette: local.then(|| palette_bytes(&palette)),
            transparent: any_transparent.then_some(transparent),
        });
        Ok(())
    }

    /// Writes the waiting frame, which lasts until `end_cs`.
    fn flush_pending(&mut self, end_cs: u64) -> Result<(), GifError> {
        let Some(pending) = self.pending.take() else {
            return Ok(());
        };
        if self.cancel.is_cancelled() {
            return Err(GifError::Cancelled);
        }
        let mut delays = timing::delays(pending.start_cs, end_cs).into_iter();
        let first = delays.next().unwrap_or(timing::MIN_DELAY_CS);
        let writer = self.writer.as_mut().ok_or(GifError::NoFrames)?;
        let frame = gif::Frame {
            delay: first,
            dispose: gif::DisposalMethod::Keep,
            transparent: pending.transparent,
            left: pending.left,
            top: pending.top,
            width: pending.width,
            height: pending.height,
            palette: pending.palette,
            buffer: std::borrow::Cow::Owned(pending.indices),
            ..gif::Frame::default()
        };
        writer.write_frame(&frame)?;
        self.frames += 1;
        self.duration_cs += u64::from(first);
        // Longer than a GIF delay can say (about 11 minutes): empty frames
        // carry the rest.
        for delay in delays {
            let filler = gif::Frame {
                delay,
                dispose: gif::DisposalMethod::Keep,
                transparent: Some(0),
                width: 1,
                height: 1,
                palette: Some(vec![0, 0, 0]),
                buffer: std::borrow::Cow::Owned(vec![0]),
                ..gif::Frame::default()
            };
            writer.write_frame(&filler)?;
            self.frames += 1;
            self.duration_cs += u64::from(delay);
        }
        let written = writer.get_ref().written;
        self.check_size(written)
    }

    fn check_size(&self, bytes: u64) -> Result<(), GifError> {
        let limit = self.options.max_bytes;
        if limit > 0 && bytes > limit {
            return Err(GifError::TooLarge { limit_bytes: limit });
        }
        Ok(())
    }
}

impl Drop for GifEncoder {
    fn drop(&mut self) {
        if !self.finished {
            // Nothing half-written stays behind.
            self.writer = None;
            self.file = None;
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn differs(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > CHANGE_TOLERANCE)
}

/// The smallest rectangle `(x0, y0, x1, y1)` (end exclusive) holding every
/// changed pixel, or None when nothing changed.
fn changed_rect(changed: &[bool], width: usize) -> Option<(usize, usize, usize, usize)> {
    let mut rect: Option<(usize, usize, usize, usize)> = None;
    for (y, row) in changed.chunks(width).enumerate() {
        let Some(first) = row.iter().position(|c| *c) else { continue };
        let last = row.iter().rposition(|c| *c).unwrap_or(first);
        rect = Some(match rect {
            None => (first, y, last + 1, y + 1),
            Some((x0, y0, x1, _)) => (x0.min(first), y0, x1.max(last + 1), y + 1),
        });
    }
    rect
}

fn to_srgb(pixels: &[[u8; 3]]) -> Vec<Srgb<u8>> {
    pixels.iter().map(|[r, g, b]| Srgb::new(*r, *g, *b)).collect()
}

fn palette_size() -> PaletteSize {
    PaletteSize::try_from(MAX_COLORS).unwrap_or(PaletteSize::MAX)
}

fn from_palette(palette: PaletteBuf<Srgb<u8>>) -> Vec<[u8; 3]> {
    let colors: Vec<[u8; 3]> =
        palette.into_vec().into_iter().map(|c| [c.red, c.green, c.blue]).collect();
    if colors.is_empty() {
        vec![[0, 0, 0]]
    } else {
        colors
    }
}

/// A fast palette (Wu's method) for Standard quality.
fn wu_palette(pixels: &[[u8; 3]]) -> Vec<[u8; 3]> {
    let colors = to_srgb(pixels);
    let palette = Pipeline::new()
        .palette_size(palette_size())
        .quantize_method(QuantizeMethod::Wu)
        .ditherer(None)
        .parallel(true)
        .input_slice(&colors)
        .map(|p| p.output_srgb8_palette());
    palette.map(from_palette).unwrap_or_else(|_| vec![[0, 0, 0]])
}

/// A better palette (k-means from Wu's) for High quality.
fn kmeans_palette(pixels: &[[u8; 3]]) -> Vec<[u8; 3]> {
    let colors = to_srgb(pixels);
    let palette = Pipeline::new()
        .palette_size(palette_size())
        .quantize_method(KmeansOptions::new())
        .ditherer(None)
        .parallel(true)
        .input_slice(&colors)
        .map(|p| p.output_srgb8_palette());
    palette.map(from_palette).unwrap_or_else(|_| vec![[0, 0, 0]])
}

/// Each pixel's index in `palette` (nearest color in Oklab), dithered or
/// not. Indices follow the palette's order.
fn map_to_palette(
    pixels: &[[u8; 3]],
    width: u32,
    height: u32,
    palette: &[[u8; 3]],
    dither: bool,
) -> Vec<u8> {
    let colors = to_srgb(pixels);
    let Ok(image) = ImageRef::new(width, height, colors.as_slice()) else {
        return vec![0; pixels.len()];
    };
    let Ok(custom) = PaletteBuf::try_from(to_srgb(palette)) else {
        return vec![0; pixels.len()];
    };
    let ditherer = if dither { Some(FloydSteinberg::new()) } else { None };
    let indexed = Pipeline::new()
        .palette_size(palette_size())
        .quantize_method(custom)
        .ditherer(ditherer)
        .parallel(true)
        .input_image(image)
        .output_srgb8_indexed_image();
    indexed.indices().to_vec()
}

/// A GIF color table: the colors (255 at most), then one more slot for
/// the transparent index, which is `palette.len()`.
fn palette_bytes(palette: &[[u8; 3]]) -> Vec<u8> {
    let mut bytes: Vec<u8> = palette.iter().flatten().copied().collect();
    bytes.extend_from_slice(&[0, 0, 0]);
    bytes
}

#[cfg(test)]
mod tests;
