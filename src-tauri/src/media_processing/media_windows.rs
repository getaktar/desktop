//! Windows: what the trim editor and GIFs need from a video, with Media
//! Foundation (the Mac repo's docs/recording-tools.md, parts 1 and 3).
//!
//! - `info`: size, length, frame rate.
//! - `read_frames`: decoded frames as BGRA at a given size (the Source
//!   Reader's video processor scales them), from a point on: GIFs and the
//!   editor's filmstrip.
//! - `render`: the edit list applied. A passthrough (only the end trimmed,
//!   or the start on a key frame) copies the samples as they are; anything
//!   else decodes the kept ranges and encodes them again with the Sink
//!   Writer (H.264, "High" bitrate, AAC), timestamps shifted and scaled
//!   for the speed, sound muted where asked and stretched without changing
//!   its pitch (`tempo`).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_I8;

use super::tempo::Tempo;
use super::transcode_windows::{attributes, display_size, duration_of, error, find_streams, media_type, open, pack, unpack, with_media_foundation, with_step, Pipeline};
use super::MediaInfo;
use crate::recording::SAMPLE_RATE;
use crate::video_edit::edits::Edits;

/// 100 ns units per second.
const HNS: f64 = 10_000_000.0;
const CHANNELS: usize = 2;

fn seconds(hns: i64) -> f64 {
    hns as f64 / HNS
}

fn hns(seconds: f64) -> i64 {
    (seconds * HNS).round() as i64
}

fn seek(reader: &IMFSourceReader, at: f64) -> windows::core::Result<()> {
    let mut position = PROPVARIANT::default();
    // SAFETY: a VT_I8 PROPVARIANT, as SetCurrentPosition wants with
    // GUID_NULL (100 ns units).
    unsafe {
        let inner = &mut *position.Anonymous.Anonymous;
        inner.vt = VT_I8;
        inner.Anonymous.hVal = hns(at.max(0.0));
        reader.SetCurrentPosition(&GUID::zeroed(), &position)
    }
}

fn flag(flags: u32, which: MF_SOURCE_READER_FLAG) -> bool {
    flags & which.0 as u32 != 0
}

pub fn info(source: &Path) -> Result<MediaInfo, String> {
    with_media_foundation(|| {
        // SAFETY: reading the source's description.
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), None)?;
            let duration = duration_of(&reader);
            let (video, audio) = find_streams(&reader);
            let video = video.ok_or_else(|| error("No video track"))?;
            let native = reader.GetNativeMediaType(video, 0)?;
            let (width, height) = display_size(&native)?;
            let rate = native.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).unwrap_or((0, 0));
            let frame_rate = if rate.0 > 0 && rate.1 > 0 { f64::from(rate.0) / f64::from(rate.1) } else { 30.0 };
            Ok(MediaInfo { width, height, duration: duration as f64 / HNS, frame_rate, has_audio: audio.is_some() })
        }
    })
}

/// From each second `next_start` gives: calls `on_frame` with each decoded
/// frame from there on (BGRA rows top to bottom, `width` x `height`, its
/// stride, its time in seconds), until it returns false or the video ends.
/// After a seek the first frames may be from a little before the start (the
/// key frame).
pub fn read_frames(source: &Path, width: u32, height: u32, next_start: &mut dyn FnMut() -> Option<f64>, on_frame: &mut dyn FnMut(&[u8], u32, f64) -> bool) -> Result<(), String> {
    with_media_foundation(|| {
        // SAFETY: Media Foundation calls with media types built here; the
        // buffers are read while locked.
        unsafe {
            let settings = attributes(1)?;
            settings.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), &settings)?;
            let (Some(video), _) = find_streams(&reader) else { return Err(error("No video track")) };
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(video, true)?;
            let wanted = media_type(&MFMediaType_Video, &MFVideoFormat_RGB32)?;
            wanted.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
            with_step(reader.SetCurrentMediaType(video, None, &wanted), "decoding the video")?;
            let current = reader.GetCurrentMediaType(video)?;
            let row = width as usize * 4;
            let default_stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|value| value as i32).unwrap_or(row as i32);
            let mut tight = vec![0u8; row * height as usize];
            let mut moved = false;
            while let Some(start) = next_start() {
                // A reader that was read from goes back for 0 too.
                if start > 0.0 || moved {
                    seek(&reader, start)?;
                }
                moved = true;
                loop {
                    let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                    with_step(reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample)), "reading")?;
                    if flag(flags, MF_SOURCE_READERF_ERROR) {
                        return Err(error("The file couldn't be read"));
                    }
                    if let Some(sample) = sample {
                        let buffer = sample.ConvertToContiguousBuffer()?;
                        copy_rows(&buffer, &mut tight, row, height as usize, default_stride)?;
                        if !on_frame(&tight, row as u32, seconds(time)) {
                            break;
                        }
                    }
                    if flag(flags, MF_SOURCE_READERF_ENDOFSTREAM) {
                        break;
                    }
                }
            }
            Ok(())
        }
    })
}

/// The buffer's rows, top first, into `target`.
unsafe fn copy_rows(buffer: &IMFMediaBuffer, target: &mut [u8], row: usize, height: usize, default_stride: i32) -> windows::core::Result<()> {
    // SAFETY: the caller's buffer is locked while it's read; rows are read
    // within its length.
    unsafe {
        if let Ok(two_d) = buffer.cast::<IMF2DBuffer>() {
            let (mut scan0, mut pitch) = (std::ptr::null_mut(), 0i32);
            if two_d.Lock2D(&mut scan0, &mut pitch).is_ok() {
                for y in 0..height {
                    let source = scan0.offset(y as isize * pitch as isize);
                    std::ptr::copy_nonoverlapping(source, target[y * row..].as_mut_ptr(), row);
                }
                let _ = two_d.Unlock2D();
                return Ok(());
            }
        }
        let (mut data, mut length) = (std::ptr::null_mut(), 0u32);
        buffer.Lock(&mut data, None, Some(&mut length))?;
        let stride = default_stride.unsigned_abs() as usize;
        if stride >= row && (length as usize) >= stride * height {
            for y in 0..height {
                let from = if default_stride < 0 { height - 1 - y } else { y };
                std::ptr::copy_nonoverlapping(data.add(from * stride), target[y * row..].as_mut_ptr(), row);
            }
        }
        buffer.Unlock()?;
        Ok(())
    }
}

/// The time of the key frame the source starts from when it's asked for
/// `at` seconds.
fn key_frame_before(source: &Path, at: f64) -> windows::core::Result<Option<f64>> {
    // SAFETY: the source's own samples are only looked at.
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), None)?;
        let (Some(video), _) = find_streams(&reader) else { return Ok(None) };
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(video, true)?;
        seek(&reader, at)?;
        for _ in 0..4 {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if sample.is_some() {
                return Ok(Some(seconds(time)));
            }
            if flag(flags, MF_SOURCE_READERF_ENDOFSTREAM) {
                break;
            }
        }
        Ok(None)
    }
}

/// Writes `source` with `edits` applied to `target` (an MP4). `progress`
/// gets 0...1; `cancel` stops it. `target` is removed when it fails.
pub fn render(source: &Path, target: &Path, edits: &Edits, progress: &(dyn Fn(f64) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    let result = with_media_foundation(|| {
        let frame_rate = info_rate(source);
        let key = if edits.needs_key_frame_check() { key_frame_before(source, edits.ranges[0][0])? } else { None };
        if edits.is_passthrough(key, 1.0 / frame_rate) {
            log::debug!("Trim editor: passthrough from {:?}", key);
            cut(source, target, key.unwrap_or(0.0), edits.ranges[0][1], progress, cancel)
        } else {
            reencode(source, target, edits, progress, cancel)
        }
    });
    if result.is_err() {
        let _ = std::fs::remove_file(target);
    }
    result
}

fn info_rate(source: &Path) -> f64 {
    // SAFETY: reading the source's description.
    unsafe {
        let Ok(reader) = MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), None) else { return 30.0 };
        let (Some(video), _) = find_streams(&reader) else { return 30.0 };
        let rate = reader.GetNativeMediaType(video, 0).and_then(|native| native.GetUINT64(&MF_MT_FRAME_RATE)).map(unpack).unwrap_or((0, 0));
        if rate.0 > 0 && rate.1 > 0 { f64::from(rate.0) / f64::from(rate.1) } else { 30.0 }
    }
}

fn cancelled() -> windows::core::Error {
    error("cancelled")
}

/// The samples from `start` (a key frame) to `end` copied as they are.
fn cut(source: &Path, target: &Path, start: f64, end: f64, progress: &(dyn Fn(f64) + Sync), cancel: &AtomicBool) -> windows::core::Result<()> {
    let Pipeline { reader, writer, video, video_out, audio, .. } = open(source, target, true)?;
    let (start_hns, end_hns) = (hns(start), hns(end));
    let length = (end - start).max(0.001);
    // SAFETY: samples go from the reader to the writer with new times.
    unsafe {
        if start > 0.0 {
            seek(&reader, start)?;
        }
        let mut video_done = false;
        let mut audio_done = audio.is_none();
        while !(video_done && audio_done) {
            if cancel.load(Ordering::SeqCst) {
                return Err(cancelled());
            }
            let (mut index, mut flags, mut time, mut sample) = (0u32, 0u32, 0i64, None);
            with_step(reader.ReadSample(MF_SOURCE_READER_ANY_STREAM.0 as u32, 0, Some(&mut index), Some(&mut flags), Some(&mut time), Some(&mut sample)), "reading")?;
            if flag(flags, MF_SOURCE_READERF_ERROR) {
                return Err(error("The file couldn't be read"));
            }
            let ended = flag(flags, MF_SOURCE_READERF_ENDOFSTREAM) || time >= end_hns;
            if index == video {
                if let Some(sample) = sample.filter(|_| time < end_hns) {
                    sample.SetSampleTime((time - start_hns).max(0))?;
                    writer.WriteSample(video_out, &sample)?;
                    progress(((seconds(time) - start) / length).clamp(0.0, 1.0));
                }
                video_done |= ended;
            } else if let Some((_, audio_out)) = audio.filter(|(audio, _)| *audio == index) {
                if let Some(sample) = sample.filter(|_| time >= start_hns && time < end_hns) {
                    sample.SetSampleTime(time - start_hns)?;
                    writer.WriteSample(audio_out, &sample)?;
                }
                audio_done |= ended;
            }
        }
        with_step(writer.Finalize(), "finishing")?;
        progress(1.0);
        Ok(())
    }
}

/// 16-bit PCM bytes to f32 samples.
fn pcm_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<2>().0.iter().map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0).collect()
}

/// An audio sample for the writer: f32 interleaved stereo as 16-bit PCM,
/// placed at frame `at` of the result.
unsafe fn pcm_sample(samples: &[f32], at: i64) -> windows::core::Result<IMFSample> {
    let bytes: Vec<u8> = samples.iter().flat_map(|value| ((value.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()).collect();
    // SAFETY: a new memory buffer filled within its length.
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len().max(1) as u32)?;
        let mut data = std::ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        let frames = (samples.len() / CHANNELS) as i64;
        sample.SetSampleTime(at * 10_000_000 / i64::from(SAMPLE_RATE))?;
        sample.SetSampleDuration(frames * 10_000_000 / i64::from(SAMPLE_RATE))?;
        Ok(sample)
    }
}

/// The sound of the result as it's written: frames handed to the writer,
/// at most up to where the current range ends.
struct AudioOut {
    stream: u32,
    written: i64,
    limit: i64,
}

impl AudioOut {
    unsafe fn write(&mut self, writer: &IMFSinkWriter, samples: &[f32]) -> windows::core::Result<()> {
        let room = (self.limit - self.written).max(0) as usize * CHANNELS;
        let samples = &samples[..samples.len().min(room)];
        for chunk in samples.chunks(4800 * CHANNELS) {
            // SAFETY: a sample made here, handed to the writer.
            unsafe { writer.WriteSample(self.stream, &pcm_sample(chunk, self.written)?)? };
            self.written += (chunk.len() / CHANNELS) as i64;
        }
        Ok(())
    }

    /// Silence up to the range's end, so the next range starts in step.
    unsafe fn fill(&mut self, writer: &IMFSinkWriter) -> windows::core::Result<()> {
        let missing = (self.limit - self.written).max(0) as usize;
        // SAFETY: as `write`.
        unsafe { self.write(writer, &vec![0.0; missing * CHANNELS]) }
    }
}

fn reencode(source: &Path, target: &Path, edits: &Edits, progress: &(dyn Fn(f64) + Sync), cancel: &AtomicBool) -> windows::core::Result<()> {
    let Pipeline { reader, writer, video, video_out, audio, frame_rate, .. } = open(source, target, false)?;
    let speed = edits.speed;
    let total = edits.output_duration().max(0.001);
    let rate = f64::from(SAMPLE_RATE);
    let half_frame = if frame_rate.0 > 0 && frame_rate.1 > 0 { 0.5 * f64::from(frame_rate.1) / f64::from(frame_rate.0) } else { 1.0 / 60.0 };
    // 90% of a source frame, so a frame that's a little early still goes.
    let min_gap = hns(1.8 * half_frame);
    let mut audio_out = audio.map(|(_, stream)| AudioOut { stream, written: 0, limit: 0 });
    let offsets = edits.output_offsets();
    let mut last_video: Option<i64> = None;
    // SAFETY: Media Foundation calls on the reader and writer made by
    // `open`; samples are passed on with new times.
    unsafe {
        for (range, offset) in edits.ranges.iter().zip(offsets) {
            let (start, end) = (range[0], range[1]);
            seek(&reader, start)?;
            let mut tempo = Tempo::new(speed, CHANNELS);
            if let Some(out) = audio_out.as_mut() {
                out.limit = ((offset + (end - start) / speed) * rate).round() as i64;
            }
            let mut video_done = false;
            let mut audio_done = audio.is_none();
            while !(video_done && audio_done) {
                if cancel.load(Ordering::SeqCst) {
                    return Err(cancelled());
                }
                let (mut index, mut flags, mut time, mut sample) = (0u32, 0u32, 0i64, None);
                with_step(reader.ReadSample(MF_SOURCE_READER_ANY_STREAM.0 as u32, 0, Some(&mut index), Some(&mut flags), Some(&mut time), Some(&mut sample)), "reading")?;
                if flag(flags, MF_SOURCE_READERF_ERROR) {
                    return Err(error("The file couldn't be read"));
                }
                let at = seconds(time);
                let ended = flag(flags, MF_SOURCE_READERF_ENDOFSTREAM);
                if index == video {
                    if let Some(sample) = sample.filter(|sample| sample.GetTotalLength().is_ok_and(|length| length > 0)) {
                        if at >= end {
                            video_done = true;
                        } else if at >= start - half_frame {
                            let out_time = hns(offset + (at - start).max(0.0) / speed);
                            // At most the source's frame rate: faster
                            // playback drops frames instead of packing
                            // them closer (and never two at one time).
                            if last_video.is_some_and(|last| out_time < last + min_gap) {
                                video_done |= ended;
                                continue;
                            }
                            last_video = Some(out_time);
                            sample.SetSampleTime(out_time)?;
                            if let Ok(duration) = sample.GetSampleDuration() {
                                sample.SetSampleDuration((duration as f64 / speed).round() as i64)?;
                            }
                            let _ = sample.SetUINT32(&MFSampleExtension_Interlaced, 0);
                            with_step(writer.WriteSample(video_out, &sample), "writing")?;
                            progress(((offset + (at - start) / speed) / total).clamp(0.0, 1.0));
                        }
                    }
                    video_done |= ended;
                } else if let (Some(out), Some((audio_index, _))) = (audio_out.as_mut(), audio) {
                    if index != audio_index {
                        continue;
                    }
                    if let Some(sample) = sample {
                        if at >= end {
                            audio_done = true;
                        } else {
                            let buffer = sample.ConvertToContiguousBuffer()?;
                            let (mut data, mut length) = (std::ptr::null_mut(), 0u32);
                            buffer.Lock(&mut data, None, Some(&mut length))?;
                            let mut samples = pcm_to_f32(std::slice::from_raw_parts(data, length as usize));
                            buffer.Unlock()?;
                            let frames = samples.len() / CHANNELS;
                            // Only the part inside the range.
                            let skip = (((start - at) * rate).round().max(0.0) as usize).min(frames);
                            let keep = (((end - at) * rate).round().max(0.0) as usize).min(frames);
                            if keep > skip {
                                for frame in skip..keep {
                                    if edits.is_muted_at(at + frame as f64 / rate) {
                                        samples[frame * CHANNELS..(frame + 1) * CHANNELS].fill(0.0);
                                    }
                                }
                                let stretched = tempo.push(&samples[skip * CHANNELS..keep * CHANNELS]);
                                out.write(&writer, &stretched)?;
                            }
                            if keep < frames {
                                audio_done = true;
                            }
                        }
                    }
                    audio_done |= ended;
                }
            }
            if let Some(out) = audio_out.as_mut() {
                let rest = tempo.finish();
                out.write(&writer, &rest)?;
                out.fill(&writer)?;
            }
        }
        with_step(writer.Finalize(), "finishing")?;
        progress(1.0);
        Ok(())
    }
}
