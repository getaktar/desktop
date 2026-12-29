//! Linux: what the trim editor and GIFs need from a video, with GStreamer
//! (the Mac repo's docs/recording-tools.md, parts 1 and 3).
//!
//! A decoding pipeline (`filesrc ! decodebin`, or `parsebin` for a
//! passthrough) ends in appsinks, so Rust sees every frame and every
//! stretch of sound with its time; `render` hands what it keeps, with new
//! times, to an encoding pipeline that starts with appsrcs (the recorder's
//! H.264 and AAC encoders into `mp4mux`, or VP8 and Opus into WebM where
//! there's no H.264 encoder). Kept ranges are flushing seeks with a stop;
//! speed changes the times and, for sound, goes through `tempo`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use super::tempo::Tempo;
use super::MediaInfo;
use crate::recording::gst_linux::{self, quoted};
use crate::recording::{self, Codec, Quality, SAMPLE_RATE};
use crate::video_edit::edits::Edits;

const CHANNELS: usize = 2;
/// A capsfilter by name: bare caps can't end a bin's description.
const AUDIO_CAPS: &str = "capsfilter caps=audio/x-raw,format=F32LE,rate=48000,channels=2,layout=interleaved";

fn ns(seconds: f64) -> gst::ClockTime {
    gst::ClockTime::from_nseconds((seconds.max(0.0) * 1e9).round() as u64)
}

fn secs(time: gst::ClockTime) -> f64 {
    time.nseconds() as f64 / 1e9
}

/// A decoding pipeline: the first video stream into the appsink `video`
/// through `video_chain`, the first audio stream into `audio` through
/// `audio_chain` (or thrown away when there's none).
struct Decoder {
    pipeline: gst::Pipeline,
    video: gst_app::AppSink,
    audio: Option<gst_app::AppSink>,
    has_audio: Arc<AtomicBool>,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn decoder(source: &Path, reader: &str, video_chain: &str, audio_chain: Option<&str>) -> Result<Decoder, String> {
    if !gst_linux::init() {
        return Err("GStreamer isn't available".into());
    }
    let location = source.to_str().ok_or("The file's path isn't UTF-8")?;
    let pipeline = gst::parse_launch(&format!("filesrc location={} ! {reader} name=input", quoted(location)))
        .map_err(|error| error.to_string())?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "Not a pipeline".to_string())?;
    let video = gst_app::AppSink::builder().sync(false).build();
    let audio = audio_chain.map(|_| gst_app::AppSink::builder().sync(false).build());
    let has_audio = Arc::new(AtomicBool::new(false));
    let linked = Arc::new(Mutex::new((false, false)));
    let input = pipeline.by_name("input").ok_or("No input")?;
    let (weak, video_chain, audio_chain) = (pipeline.downgrade(), video_chain.to_string(), audio_chain.map(str::to_string));
    let (video_sink, audio_sink, found_audio) = (video.clone(), audio.clone(), has_audio.clone());
    input.connect_pad_added(move |_, pad| {
        let Some(pipeline) = weak.upgrade() else { return };
        let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
        let Some(name) = caps.structure(0).map(|structure| structure.name().to_string()) else { return };
        let mut done = linked.lock().unwrap();
        let (chain, sink): (String, gst::Element) = if name.starts_with("video/") && !done.0 {
            done.0 = true;
            (format!("queue max-size-buffers=0 max-size-bytes=0 max-size-time=4000000000 ! {video_chain}"), video_sink.clone().upcast())
        } else if name.starts_with("audio/") && !done.1 {
            done.1 = true;
            found_audio.store(true, Ordering::SeqCst);
            match (&audio_chain, &audio_sink) {
                (Some(chain), Some(sink)) => (format!("queue max-size-buffers=0 max-size-bytes=0 max-size-time=4000000000 ! {chain}"), sink.clone().upcast()),
                _ => ("queue".to_string(), gst::ElementFactory::make("fakesink").property("sync", false).build().unwrap_or_else(|_| video_sink.clone().upcast())),
            }
        } else {
            // Another stream of a kind already taken: thrown away.
            ("queue".to_string(), match gst::ElementFactory::make("fakesink").property("sync", false).build() {
                Ok(sink) => sink,
                Err(_) => return,
            })
        };
        let Ok(bin) = gst::parse_bin_from_description(&chain, true) else { return };
        if pipeline.add_many([bin.upcast_ref::<gst::Element>(), &sink]).is_err() {
            return;
        }
        let _ = bin.link(&sink);
        let _ = sink.sync_state_with_parent();
        let _ = bin.sync_state_with_parent();
        if let Some(sink_pad) = bin.static_pad("sink") {
            let _ = pad.link(&sink_pad);
        }
    });
    Ok(Decoder { pipeline, video, audio, has_audio })
}

impl Decoder {
    /// Paused with the first frame waiting (preroll), or the error.
    fn preroll(&self) -> Result<(), String> {
        self.pipeline.set_state(gst::State::Paused).map_err(|_| "The video couldn't be read".to_string())?;
        let (result, _, _) = self.pipeline.state(gst::ClockTime::from_seconds(20));
        if result.is_err() {
            return Err(self.bus_error().unwrap_or_else(|| "The video couldn't be read".into()));
        }
        Ok(())
    }

    fn bus_error(&self) -> Option<String> {
        let bus = self.pipeline.bus()?;
        while let Some(message) = bus.pop_filtered(&[gst::MessageType::Error]) {
            if let gst::MessageView::Error(error) = message.view() {
                return Some(error.error().to_string());
            }
        }
        None
    }

    /// A flushing, accurate seek to `start`, stopping at `end` (none: the
    /// end of the file).
    fn seek(&self, start: f64, end: Option<f64>, flags: gst::SeekFlags) -> Result<(), String> {
        let stop: Option<gst::ClockTime> = end.map(ns);
        let start: Option<gst::ClockTime> = Some(ns(start));
        self.pipeline
            .seek(1.0, gst::SeekFlags::FLUSH | flags, gst::SeekType::Set, start, if stop.is_some() { gst::SeekType::Set } else { gst::SeekType::None }, stop)
            .map_err(|error| error.to_string())?;
        let _ = self.pipeline.state(gst::ClockTime::from_seconds(10));
        Ok(())
    }

    fn duration(&self) -> f64 {
        self.pipeline.query_duration::<gst::ClockTime>().map_or(0.0, secs)
    }
}

/// The video's caps once prerolled: size and frames per second.
fn video_format(sink: &gst_app::AppSink) -> Option<(u32, u32, f64)> {
    let caps = sink.static_pad("sink")?.current_caps()?;
    let structure = caps.structure(0)?;
    let width = structure.get::<i32>("width").ok()?.max(1) as u32;
    let height = structure.get::<i32>("height").ok()?.max(1) as u32;
    let rate = structure.get::<gst::Fraction>("framerate").ok().filter(|rate| rate.numer() > 0 && rate.denom() > 0).map_or(30.0, |rate| f64::from(rate.numer()) / f64::from(rate.denom()));
    Some((width, height, rate))
}

pub fn info(source: &Path) -> Result<MediaInfo, String> {
    let decoder = decoder(source, "decodebin", "videoconvert ! capsfilter caps=video/x-raw,format=I420", None)?;
    decoder.preroll()?;
    let (width, height, frame_rate) = video_format(&decoder.video).ok_or("No video track")?;
    // qtdemux counts only the first fragment of a fragmented MP4.
    let duration = decoder.duration().max(super::fragments::duration(source).unwrap_or(0.0));
    Ok(MediaInfo { width, height, duration, frame_rate, has_audio: decoder.has_audio.load(Ordering::SeqCst) })
}

/// From each second `next_start` gives: calls `on_frame` with each decoded
/// frame from there on (BGRA rows top to bottom, `width` x `height`, its
/// stride, its time in seconds), until it returns false or the video ends.
pub fn read_frames(source: &Path, width: u32, height: u32, next_start: &mut dyn FnMut() -> Option<f64>, on_frame: &mut dyn FnMut(&[u8], u32, f64) -> bool) -> Result<(), String> {
    let chain = format!("videoconvert ! videoscale ! capsfilter caps=video/x-raw,format=BGRA,width={width},height={height},pixel-aspect-ratio=1/1");
    let decoder = decoder(source, "decodebin", &chain, None)?;
    decoder.preroll()?;
    let mut moved = false;
    while let Some(start) = next_start() {
        // A pipeline that ran goes back for 0 too, paused so it doesn't
        // decode on meanwhile.
        if moved {
            decoder.pipeline.set_state(gst::State::Paused).map_err(|_| "The video couldn't be read".to_string())?;
        }
        if start > 0.0 || moved {
            decoder.seek(start, None, gst::SeekFlags::ACCURATE)?;
        }
        moved = true;
        read_until(&decoder, width, height, on_frame)?;
    }
    Ok(())
}

/// The frames from where `decoder` is, until `on_frame` returns false or
/// the video ends.
fn read_until(decoder: &Decoder, width: u32, height: u32, on_frame: &mut dyn FnMut(&[u8], u32, f64) -> bool) -> Result<(), String> {
    decoder.pipeline.set_state(gst::State::Playing).map_err(|_| "The video couldn't be read".to_string())?;
    let stride = width * 4;
    loop {
        let Some(sample) = decoder.video.try_pull_sample(gst::ClockTime::from_seconds(10)) else {
            if decoder.video.is_eos() {
                return Ok(());
            }
            return Err(decoder.bus_error().unwrap_or_else(|| "The video stopped".into()));
        };
        let Some(buffer) = sample.buffer() else { continue };
        let time = buffer.pts().map_or(0.0, secs);
        let map = buffer.map_readable().map_err(|error| error.to_string())?;
        if map.len() < (stride * height) as usize {
            continue;
        }
        if !on_frame(map.as_slice(), stride, time) {
            return Ok(());
        }
    }
}

/// Writes `source` with `edits` applied to `target`. `progress` gets
/// 0...1; `cancel` stops it. `target` is removed when it fails.
pub fn render(source: &Path, target: &Path, edits: &Edits, progress: &(dyn Fn(f64) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    let result = if edits.ranges.len() == 1 && (edits.speed - 1.0).abs() < 1e-9 && edits.muted_kept().is_empty() {
        match cut(source, target, edits, progress, cancel) {
            Ok(true) => Ok(()),
            Ok(false) => reencode(source, target, edits, progress, cancel),
            Err(error) => {
                log::info!("Trim editor: no passthrough ({error}), encoding");
                reencode(source, target, edits, progress, cancel)
            }
        }
    } else {
        reencode(source, target, edits, progress, cancel)
    };
    if result.is_err() {
        let _ = std::fs::remove_file(target);
    }
    result
}

fn wait_for_end(pipeline: &gst::Pipeline) -> Result<(), String> {
    let bus = pipeline.bus().ok_or("No bus")?;
    match bus.timed_pop_filtered(gst::ClockTime::from_seconds(120), &[gst::MessageType::Eos, gst::MessageType::Error]).as_ref().map(|message| message.view()) {
        Some(gst::MessageView::Eos(_)) => Ok(()),
        Some(gst::MessageView::Error(error)) => Err(error.error().to_string()),
        _ => Err("The file wasn't finished in time".into()),
    }
}

/// Only the end trimmed, or the start on a key frame: the H.264 and AAC
/// samples copied as they are. False when the start isn't a key frame (or
/// the streams aren't H.264 and AAC in MP4): the caller encodes instead.
fn cut(source: &Path, target: &Path, edits: &Edits, progress: &(dyn Fn(f64) + Sync), cancel: &AtomicBool) -> Result<bool, String> {
    let extension = source.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_ascii_lowercase();
    if !super::ISO_VIDEO_EXTENSIONS.contains(&extension.as_str()) || target.extension().is_some_and(|extension| extension != "mp4") {
        return Ok(false);
    }
    // parsebin's H.264 may be a byte stream; MP4 wants it as avc.
    let parse = if gst_linux::encoders().h264parse { "h264parse ! " } else { "" };
    let video_chain = format!("{parse}capsfilter caps=video/x-h264,stream-format=avc,alignment=au");
    let decoder = decoder(source, "parsebin", &video_chain, Some("aacparse ! capsfilter caps=audio/mpeg,mpegversion=4,stream-format=raw"))?;
    decoder.preroll()?;
    let (start, end) = (edits.ranges[0][0], edits.ranges[0][1]);
    if start > 0.0 {
        decoder.seek(start, None, gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_BEFORE)?;
    }
    let first = decoder.video.pull_preroll().map_err(|error| error.to_string())?;
    let key = first.buffer().and_then(|buffer| buffer.pts()).map_or(0.0, secs);
    let frame_rate = video_format(&decoder.video).map_or(30.0, |format| format.2);
    let key_frame = if start > 0.0 { Some(key) } else { None };
    if !edits.is_passthrough(key_frame, 1.0 / frame_rate) {
        return Ok(false);
    }
    let video_caps = first.caps().ok_or("No caps")?.to_owned();
    let audio = decoder.audio.clone().filter(|_| decoder.has_audio.load(Ordering::SeqCst));
    let audio_caps = match &audio {
        Some(sink) => Some(sink.pull_preroll().map_err(|error| error.to_string())?.caps().ok_or("No caps")?.to_owned()),
        None => None,
    };
    let location = target.to_str().ok_or("The file's path isn't UTF-8")?;
    let mut description = format!("appsrc name=vsrc format=time ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=0 ! mux. mp4mux name=mux faststart=true ! filesink location={}", quoted(location));
    if audio.is_some() {
        description.push_str(" appsrc name=asrc format=time ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=0 ! mux.");
    }
    let encoder = Encoder::new(&description, Some(video_caps), audio_caps)?;
    decoder.pipeline.set_state(gst::State::Playing).map_err(|_| "The video couldn't be read".to_string())?;
    let offset = gst::ClockTime::from_nseconds(ns(key).nseconds());
    let end_time = ns(end);
    let mut video_done = false;
    let mut audio_done = audio.is_none();
    while !(video_done && audio_done) {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        if !video_done {
            match decoder.video.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                Some(sample) => {
                    if let Some(buffer) = sample.buffer() {
                        let pts = buffer.pts().unwrap_or(gst::ClockTime::ZERO);
                        if pts >= end_time {
                            video_done = true;
                        } else {
                            progress(((secs(pts) - key) / (end - key).max(0.001)).clamp(0.0, 1.0));
                            encoder.push_shifted(&encoder.video, buffer, offset, 1.0, gst::ClockTime::ZERO)?;
                        }
                    }
                }
                None => video_done = decoder.video.is_eos(),
            }
        }
        if let (false, Some(sink)) = (audio_done, &audio) {
            match sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                Some(sample) => {
                    if let Some(buffer) = sample.buffer() {
                        let pts = buffer.pts().unwrap_or(gst::ClockTime::ZERO);
                        if pts >= end_time {
                            audio_done = true;
                        } else if pts >= offset {
                            if let Some(asrc) = &encoder.audio {
                                encoder.push_shifted(asrc, buffer, offset, 1.0, gst::ClockTime::ZERO)?;
                            }
                        }
                    }
                }
                None => audio_done = sink.is_eos(),
            }
        }
    }
    encoder.finish()?;
    progress(1.0);
    Ok(true)
}

/// An encoding (or muxing) pipeline fed from appsrcs `vsrc` and `asrc`.
struct Encoder {
    pipeline: gst::Pipeline,
    video: gst_app::AppSrc,
    audio: Option<gst_app::AppSrc>,
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Encoder {
    fn new(description: &str, video_caps: Option<gst::Caps>, audio_caps: Option<gst::Caps>) -> Result<Self, String> {
        let pipeline = gst::parse_launch(description)
            .map_err(|error| error.to_string())?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "Not a pipeline".to_string())?;
        let source = |name: &str| pipeline.by_name(name).and_then(|element| element.downcast::<gst_app::AppSrc>().ok());
        let video = source("vsrc").ok_or("No video source")?;
        let audio = source("asrc");
        // Raw frames wait for the encoder (a slow one would otherwise pile
        // them up in memory); compressed samples and sound never block.
        video.set_property("block", true);
        video.set_property("max-bytes", 64u64 * 1024 * 1024);
        if let Some(caps) = video_caps {
            video.set_caps(Some(&caps));
        }
        if let (Some(audio), Some(caps)) = (&audio, audio_caps) {
            audio.set_caps(Some(&caps));
            audio.set_property("max-bytes", 0u64);
        }
        pipeline.set_state(gst::State::Playing).map_err(|_| "The encoder couldn't start".to_string())?;
        Ok(Self { pipeline, video, audio })
    }

    /// A copy of `buffer` moved back by `offset`, slowed or sped up by
    /// `speed`, and moved forward by `at`.
    fn push_shifted(&self, source: &gst_app::AppSrc, buffer: &gst::BufferRef, offset: gst::ClockTime, speed: f64, at: gst::ClockTime) -> Result<(), String> {
        let mut copy = buffer.copy();
        {
            let copy = copy.make_mut();
            let shift = |time: gst::ClockTime| at + gst::ClockTime::from_nseconds((time.saturating_sub(offset).nseconds() as f64 / speed) as u64);
            if let Some(pts) = buffer.pts() {
                copy.set_pts(shift(pts));
            }
            if let Some(dts) = buffer.dts() {
                copy.set_dts(shift(dts));
            }
            if let Some(duration) = buffer.duration() {
                copy.set_duration(gst::ClockTime::from_nseconds((duration.nseconds() as f64 / speed) as u64));
            }
        }
        source.push_buffer(copy).map(drop).map_err(|error| format!("{error:?}"))
    }

    fn push(&self, source: &gst_app::AppSrc, data: Vec<u8>, pts: gst::ClockTime, duration: gst::ClockTime) -> Result<(), String> {
        let mut buffer = gst::Buffer::from_mut_slice(data);
        {
            let buffer = buffer.get_mut().ok_or("Buffer in use")?;
            buffer.set_pts(pts);
            buffer.set_duration(duration);
        }
        source.push_buffer(buffer).map(drop).map_err(|error| format!("{error:?}"))
    }

    fn finish(&self) -> Result<(), String> {
        let _ = self.video.end_of_stream();
        if let Some(audio) = &self.audio {
            let _ = audio.end_of_stream();
        }
        wait_for_end(&self.pipeline)
    }
}

fn reencode(source: &Path, target: &Path, edits: &Edits, progress: &(dyn Fn(f64) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    let probe = info(source)?;
    let (width, height) = recording::output_size(probe.width, probe.height);
    let fps = probe.frame_rate.round().clamp(1.0, 120.0) as u32;
    let video_chain = format!("videoconvert ! videoscale ! capsfilter caps=video/x-raw,format=I420,width={width},height={height},pixel-aspect-ratio=1/1");
    let decoder = decoder(source, "decodebin", &video_chain, Some(&format!("audioconvert ! audioresample ! {AUDIO_CAPS}")))?;
    decoder.preroll()?;
    let has_audio = decoder.has_audio.load(Ordering::SeqCst);
    let encoders = gst_linux::encoders();
    let location = target.to_str().ok_or("The file's path isn't UTF-8")?;
    let bitrate = recording::bitrate(width, height, fps, Quality::High, Codec::H264);
    let keyframes = fps * recording::FRAGMENT_SECONDS;
    let (video_encoder, audio_encoder, muxer) = if encoders.records_mp4() {
        let video = encoders.h264(bitrate, keyframes, false).ok_or("No H.264 encoder")?;
        let audio = encoders.aac.map(gst_linux::aac_description);
        (video, audio, "mp4mux name=mux faststart=true".to_string())
    } else if encoders.records_webm() {
        let video = format!("vp8enc deadline=1 target-bitrate={bitrate} keyframe-max-dist={keyframes}");
        let audio = encoders.opus.then(|| "opusenc".to_string());
        (video, audio, "webmmux name=mux".to_string())
    } else {
        return Err(crate::t!("Install an H.264 encoder for MP4"));
    };
    let video_caps = format!("video/x-raw,format=I420,width={width},height={height},framerate={fps}/1,pixel-aspect-ratio=1/1");
    let unlimited = "queue max-size-buffers=0 max-size-bytes=0 max-size-time=0";
    let mut description = format!("appsrc name=vsrc format=time ! queue ! videoconvert ! {video_encoder} ! {unlimited} ! mux. {muxer} ! filesink location={}", quoted(location));
    let audio_encoder = audio_encoder.filter(|_| has_audio);
    if let Some(audio) = &audio_encoder {
        description.push_str(&format!(" appsrc name=asrc format=time ! queue ! audioconvert ! audioresample ! {audio} ! {unlimited} ! mux."));
    }
    let audio_caps = audio_encoder.as_ref().map(|_| gst::Caps::builder("audio/x-raw").field("format", "F32LE").field("rate", 48_000i32).field("channels", 2i32).field("layout", "interleaved").build());
    let encoder = Encoder::new(&description, Some(video_caps.parse::<gst::Caps>().map_err(|error| error.to_string())?), audio_caps)?;
    let audio_sink = decoder.audio.clone().filter(|_| encoder.audio.is_some());
    let frame_bytes = (width * height + 2 * width.div_ceil(2) * height.div_ceil(2)) as usize;
    let half_frame = 0.5 / probe.frame_rate.max(1.0);
    let speed = edits.speed;
    let total = edits.output_duration().max(0.001);
    let rate = f64::from(SAMPLE_RATE);
    let mut audio_written: u64 = 0;
    let mut last_video: Option<gst::ClockTime> = None;
    let frame_length = gst::ClockTime::from_nseconds((1e9 / f64::from(fps)) as u64);
    for (range, offset) in edits.ranges.iter().zip(edits.output_offsets()) {
        let (start, end) = (range[0], range[1]);
        decoder.seek(start, Some(end), gst::SeekFlags::ACCURATE)?;
        decoder.pipeline.set_state(gst::State::Playing).map_err(|_| "The video couldn't be read".to_string())?;
        let mut tempo = Tempo::new(speed, CHANNELS);
        let limit = ((offset + (end - start) / speed) * rate).round() as u64;
        let write_audio = |samples: &[f32], written: &mut u64| -> Result<(), String> {
            let Some(asrc) = &encoder.audio else { return Ok(()) };
            let room = limit.saturating_sub(*written) as usize * CHANNELS;
            let samples = &samples[..samples.len().min(room)];
            if samples.is_empty() {
                return Ok(());
            }
            let frames = (samples.len() / CHANNELS) as u64;
            let bytes: Vec<u8> = samples.iter().flat_map(|value| value.to_le_bytes()).collect();
            let pts = gst::ClockTime::from_nseconds(*written * 1_000_000_000 / u64::from(SAMPLE_RATE));
            let duration = gst::ClockTime::from_nseconds(frames * 1_000_000_000 / u64::from(SAMPLE_RATE));
            encoder.push(asrc, bytes, pts, duration)?;
            *written += frames;
            Ok(())
        };
        let mut video_done = false;
        let mut audio_done = audio_sink.is_none();
        while !(video_done && audio_done) {
            if cancel.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            if !video_done {
                match decoder.video.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                    Some(sample) => {
                        if let Some(buffer) = sample.buffer() {
                            let at = buffer.pts().map_or(0.0, secs);
                            if at >= end {
                                video_done = true;
                            } else if at >= start - half_frame {
                                let pts = ns(offset + (at - start).max(0.0) / speed);
                                // At most the source's frame rate: faster
                                // playback drops frames (90% of a frame,
                                // so a slightly early one still goes).
                                let early = last_video.is_some_and(|last| pts < last + frame_length * 9 / 10);
                                let map = buffer.map_readable().map_err(|error| error.to_string())?;
                                if !early && map.len() >= frame_bytes {
                                    last_video = Some(pts);
                                    encoder.push(&encoder.video, map.as_slice()[..frame_bytes].to_vec(), pts, frame_length)?;
                                }
                                progress(((offset + (at - start) / speed) / total).clamp(0.0, 1.0));
                            }
                        }
                    }
                    None => video_done = decoder.video.is_eos(),
                }
            }
            if let (false, Some(sink)) = (audio_done, &audio_sink) {
                match sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                    Some(sample) => {
                        if let Some(buffer) = sample.buffer() {
                            let at = buffer.pts().map_or(0.0, secs);
                            let map = buffer.map_readable().map_err(|error| error.to_string())?;
                            let mut samples: Vec<f32> = map.as_slice().as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect();
                            let frames = samples.len() / CHANNELS;
                            let skip = (((start - at) * rate).round().max(0.0) as usize).min(frames);
                            let keep = (((end - at) * rate).round().max(0.0) as usize).min(frames);
                            if keep > skip {
                                for frame in skip..keep {
                                    if edits.is_muted_at(at + frame as f64 / rate) {
                                        samples[frame * CHANNELS..(frame + 1) * CHANNELS].fill(0.0);
                                    }
                                }
                                let stretched = tempo.push(&samples[skip * CHANNELS..keep * CHANNELS]);
                                write_audio(&stretched, &mut audio_written)?;
                            }
                            if at >= end {
                                audio_done = true;
                            }
                        }
                    }
                    None => audio_done = sink.is_eos(),
                }
            }
            if let Some(error) = decoder.bus_error() {
                return Err(error);
            }
        }
        if encoder.audio.is_some() {
            let rest = tempo.finish();
            write_audio(&rest, &mut audio_written)?;
            let missing = limit.saturating_sub(audio_written) as usize;
            write_audio(&vec![0.0; missing * CHANNELS], &mut audio_written)?;
        }
        decoder.pipeline.set_state(gst::State::Paused).map_err(|_| "The video couldn't be read".to_string())?;
    }
    encoder.finish()?;
    progress(1.0);
    Ok(())
}
