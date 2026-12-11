//! Screen recording on Linux (the Mac repo's docs/screen-recording.md,
//! "Platform notes"): one GStreamer pipeline from the screen to the file.
//!
//! - X11: `ximagesrc` reads the area (a window is recorded as its frame,
//!   which doesn't follow the window when it moves).
//! - Wayland: the ScreenCast portal gives a PipeWire stream of a monitor
//!   (the desktop asks which; its restore token is kept so the next
//!   recording doesn't ask again), read with `pipewiresrc` and cut to the
//!   area when the stream is the area's monitor.
//! - Sound: the default output's monitor and the microphone through
//!   PulseAudio (PipeWire's pulse server), mixed into one track.
//! - MP4: H.264 (`gst_linux::encoders`) and AAC into `mp4mux`, fragmented
//!   every 2 seconds and streamable, so it never goes back to rewrite what
//!   it wrote. Without an H.264 encoder: WebM with VP8 and Opus.
//!
//! The muxer writes into an `appsink`, and every byte it hands over is
//! appended to the file here: what's appended is final, which the upload
//! while recording counts on (`Progress::final_bytes`).

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use super::gst_linux::{self, quoted, Encoders};
use super::{Area, Capabilities, Microphone, Progress, Recorder, RecordingClock, Request, Target};
use crate::t;

/// The portal's restore token, in the app's local data folder.
const RESTORE_TOKEN_FILE: &str = "screencast-restore-token";
/// How long Stop waits for the muxer to write its last fragment.
const FINISH_TIMEOUT: Duration = Duration::from_secs(15);
/// How long Cancel waits for the end of the stream before closing anyway.
const DISCARD_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the portal's dialog may stay open.
const PORTAL_TIMEOUT: Duration = Duration::from_secs(300);

pub fn capabilities() -> Capabilities {
    let encoders = gst_linux::encoders();
    let wayland = crate::linux::is_wayland();
    let source = if wayland { gst::ElementFactory::find("pipewiresrc").is_some() } else { gst::ElementFactory::find("ximagesrc").is_some() };
    let mp4 = encoders.records_mp4();
    let problem = if !gst_linux::init() {
        Some("GStreamer isn't available".to_string())
    } else if !source {
        Some(if wayland { t!("Install {0} to record the screen.", "gstreamer1.0-pipewire") } else { t!("Install {0} to record the screen.", "gstreamer1.0-plugins-good") })
    } else if !mp4 && !encoders.records_webm() {
        Some(t!("Install an H.264 encoder for MP4"))
    } else {
        None
    };
    Capabilities {
        available: problem.is_none(),
        hevc: false,
        extension: if mp4 { "mp4".into() } else { "webm".into() },
        // Linux doesn't say how fast a monitor refreshes without the UI
        // thread; 30 and 60.
        frame_rates: super::frame_rates(60.0),
        window_mode: !wayland,
        needs_h264_encoder: !mp4,
        input_events: !wayland,
        problem,
    }
}

/// The microphones PulseAudio (or PipeWire's pulse server) has, without
/// the outputs' monitors.
pub fn microphones() -> Vec<Microphone> {
    if !gst_linux::init() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    let caps = gst::Caps::builder("audio/x-raw").build();
    monitor.add_filter(Some("Audio/Source"), Some(&caps));
    if monitor.start().is_err() {
        return Vec::new();
    }
    let devices = monitor.devices();
    monitor.stop();
    let mut found: Vec<Microphone> = devices
        .into_iter()
        .filter_map(|device| {
            let properties = device.properties();
            let class = properties.as_ref().and_then(|properties| properties.get::<String>("device.class").ok());
            if class.as_deref() == Some("monitor") {
                return None;
            }
            // pulsesrc's `device`: the source's name. Only the PulseAudio
            // provider's devices have it; PipeWire's list the same sources
            // again without it (asking for it there panics).
            device.find_property("internal-name")?;
            let id = device.property_value("internal-name").get::<String>().ok().filter(|name| !name.is_empty())?;
            if id.ends_with(".monitor") {
                return None;
            }
            Some(Microphone { id, name: device.display_name().to_string() })
        })
        .collect();
    found.dedup_by(|a, b| a.id == b.id);
    found
}

/// What's read from the screen.
enum Source {
    X11 { area: Area },
    PipeWire { fd: OwnedFd, node: u32, crop: Option<Crop>, size: (u32, u32) },
}

/// A PipeWire stream scaled to its monitor's pixels, then cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub scale_to: (u32, u32),
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// The margins that leave `area` of a monitor at `frame` (both physical
/// pixels of the virtual screen).
pub fn crop_for(area: Area, frame: Area) -> Option<Crop> {
    let area = super::clip_to_monitor(area, frame)?;
    let left = area.x - frame.x;
    let top = area.y - frame.y;
    Some(Crop {
        scale_to: (frame.width.max(2) as u32, frame.height.max(2) as u32),
        left,
        top,
        right: frame.width - left - area.width,
        bottom: frame.height - top - area.height,
    })
}

/// Whether a portal stream (logical position and size) is the monitor
/// with logical frame `logical`.
pub fn stream_is_monitor(position: Option<(i32, i32)>, size: Option<(i32, i32)>, logical: Area, streams: usize) -> bool {
    let near = |a: i32, b: i32| (a - b).abs() <= 2;
    match (position, size) {
        (Some((x, y)), _) => near(x, logical.x) && near(y, logical.y),
        // No position: only a single monitor of the same size.
        (None, Some((width, height))) => streams == 1 && near(width, logical.width) && near(height, logical.height),
        (None, None) => false,
    }
}

struct Shared {
    clock: Mutex<RecordingClock>,
    started: Instant,
    frames: AtomicU64,
    first_frame: Mutex<Option<image::RgbaImage>>,
    file: Mutex<Option<File>>,
    written: AtomicU64,
    /// The pipeline ended: Ok at the end of the stream, else its error.
    done: Mutex<Option<Result<(), String>>>,
    done_signal: Condvar,
    finishing: AtomicBool,
    progress: Arc<Progress>,
}

impl Shared {
    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn set_done(&self, result: Result<(), String>) {
        let mut done = self.done.lock().unwrap();
        if done.is_none() {
            *done = Some(result);
        }
        self.done_signal.notify_all();
    }
}

/// Pause without stopping the pipeline. A PipeWire stream from the
/// ScreenCast portal never starts again once `pipewiresrc` is paused (KDE
/// 6.6, PipeWire 1.6.2): the file stopped growing at Pause, and Stop then
/// hung. So the pipeline keeps playing, the encoded buffers of the paused
/// stretch are dropped before the muxer and later ones are moved back by
/// the time paused (the file has no gap); video waits for a key frame.
#[derive(Debug, Default)]
struct PauseGate {
    /// Paused stretches, in running time (nanoseconds).
    windows: Vec<(u64, u64)>,
    /// The start of the stretch going on now.
    open: Option<u64>,
    /// Video drops frames until a key frame after a resume.
    needs_key_frame: bool,
}

impl PauseGate {
    fn pause(&mut self, at: u64) {
        if self.open.is_none() {
            self.open = Some(at);
        }
    }

    fn resume(&mut self, at: u64) {
        if let Some(start) = self.open.take() {
            self.windows.push((start, at.max(start)));
            self.needs_key_frame = true;
        }
    }

    /// How far back a buffer at `pts` moves, or None to drop it.
    fn shift(&mut self, pts: u64, video: bool, key_frame: bool) -> Option<u64> {
        if self.open.is_some_and(|start| pts >= start) || self.windows.iter().any(|&(start, end)| pts >= start && pts < end) {
            return None;
        }
        let shift: u64 = self.windows.iter().filter(|&&(_, end)| end <= pts).map(|&(start, end)| end - start).sum();
        if video && shift > 0 && self.needs_key_frame {
            if !key_frame {
                return None;
            }
            self.needs_key_frame = false;
        }
        Some(shift)
    }
}

/// Puts the gate in front of every muxer input.
fn gate_muxer(pipeline: &gst::Pipeline, gate: &Arc<Mutex<PauseGate>>) -> Option<gst::Pad> {
    let mux = pipeline.by_name("mux")?;
    let mut video_pad = None;
    for pad in mux.sink_pads() {
        let video = pad.name().starts_with("video");
        if video {
            video_pad = Some(pad.clone());
        }
        let gate = gate.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            let Some(gst::PadProbeData::Buffer(buffer)) = info.data.as_mut() else { return gst::PadProbeReturn::Ok };
            let Some(pts) = buffer.pts() else { return gst::PadProbeReturn::Ok };
            let key_frame = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
            match gate.lock().unwrap().shift(pts.nseconds(), video, key_frame) {
                None => gst::PadProbeReturn::Drop,
                Some(0) => gst::PadProbeReturn::Ok,
                Some(shift) => {
                    let shift = gst::ClockTime::from_nseconds(shift);
                    let buffer = buffer.make_mut();
                    buffer.set_pts(pts.saturating_sub(shift));
                    if let Some(dts) = buffer.dts() {
                        buffer.set_dts(dts.saturating_sub(shift));
                    }
                    gst::PadProbeReturn::Ok
                }
            }
        });
    }
    video_pad
}

pub struct LinuxRecorder {
    pipeline: gst::Pipeline,
    /// PipeWire sources pause through this instead of the pipeline's state.
    gate: Option<Arc<Mutex<PauseGate>>>,
    /// The muxer's video input, to ask the encoder for a key frame.
    video_pad: Option<gst::Pad>,
    shared: Arc<Shared>,
    path: PathBuf,
    microphone_volume: Option<gst::Element>,
    /// The portal's session and its PipeWire connection stay open while
    /// recording.
    portal: Mutex<Option<PortalStream>>,
    /// The PipeWire connection `pipewiresrc` reads from.
    _pipewire: Option<OwnedFd>,
}

struct PortalStream {
    session: ashpd::desktop::Session<ashpd::desktop::screencast::Screencast>,
}

pub fn start(request: Request) -> Result<Box<dyn Recorder>, String> {
    if !gst_linux::init() {
        return Err("GStreamer isn't available".into());
    }
    let encoders = gst_linux::encoders();
    let mp4 = request.path.extension().is_some_and(|extension| extension == "mp4");
    let (source, portal) = if crate::linux::is_wayland() {
        let (source, portal) = open_portal(&request)?;
        (source, Some(portal))
    } else {
        let area = request.target.frame().ok_or("Nothing to record")?;
        (Source::X11 { area }, None)
    };
    let description = describe(&request, &source, &encoders, mp4)?;
    log::info!("Recording with: {description}");
    let pipeline = gst::parse_launch(&description)
        .map_err(|error| error.to_string())?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "Not a pipeline".to_string())?;
    let file = File::create(&request.path).map_err(|error| error.to_string())?;
    let shared = Arc::new(Shared {
        clock: Mutex::new(RecordingClock::default()),
        started: Instant::now(),
        frames: AtomicU64::new(0),
        first_frame: Mutex::new(None),
        file: Mutex::new(Some(file)),
        written: AtomicU64::new(0),
        done: Mutex::new(None),
        done_signal: Condvar::new(),
        finishing: AtomicBool::new(false),
        progress: request.progress.clone(),
    });
    let (width, height) = output_size(&request.target, &source);
    watch_frames(&pipeline, &shared, width, height)?;
    write_output(&pipeline, &shared)?;
    watch_bus(&pipeline, &shared);
    let microphone_volume = pipeline.by_name("micvolume");
    let (gate, video_pad) = match source {
        Source::PipeWire { .. } => {
            let gate = Arc::new(Mutex::new(PauseGate::default()));
            let video_pad = gate_muxer(&pipeline, &gate);
            (Some(gate), video_pad)
        }
        Source::X11 { .. } => (None, None),
    };
    if pipeline.set_state(gst::State::Playing).is_err() {
        let _ = pipeline.set_state(gst::State::Null);
        let _ = std::fs::remove_file(&request.path);
        let reason = shared.done.lock().unwrap().clone().and_then(Result::err).unwrap_or_else(|| "The pipeline didn't start".into());
        return Err(reason);
    }
    let pipewire = match source {
        Source::PipeWire { fd, .. } => Some(fd),
        Source::X11 { .. } => None,
    };
    Ok(Box::new(LinuxRecorder { pipeline, gate, video_pad, shared, path: request.path, microphone_volume, portal: Mutex::new(portal), _pipewire: pipewire }))
}

/// The video's size: the area's (or the stream's), scaled down to 4K.
fn output_size(target: &Target, source: &Source) -> (u32, u32) {
    match source {
        Source::X11 { area } => super::output_size(area.width.max(2) as u32, area.height.max(2) as u32),
        Source::PipeWire { crop: Some(crop), .. } => {
            let width = crop.scale_to.0 as i32 - crop.left - crop.right;
            let height = crop.scale_to.1 as i32 - crop.top - crop.bottom;
            super::output_size(width.max(2) as u32, height.max(2) as u32)
        }
        Source::PipeWire { size, .. } => match target {
            Target::Display { monitor } => super::output_size(monitor.frame.width.max(2) as u32, monitor.frame.height.max(2) as u32),
            _ => super::output_size(size.0, size.1),
        },
    }
}

/// The pipeline: screen, sound, encoders, muxer, `appsink`.
fn describe(request: &Request, source: &Source, encoders: &Encoders, mp4: bool) -> Result<String, String> {
    let options = &request.options;
    let fps = options.frame_rate;
    let (width, height) = output_size(&request.target, source);
    let bitrate = super::bitrate(width, height, fps, options.quality, super::Codec::H264);
    let key_frames = fps * super::FRAGMENT_SECONDS;
    let video_source = match source {
        Source::X11 { area } => format!(
            "ximagesrc use-damage=false show-pointer={} startx={} starty={} endx={} endy={} ! video/x-raw,framerate={fps}/1 ! videoconvert",
            options.shows_cursor,
            area.x.max(0),
            area.y.max(0),
            area.x.max(0) + area.width - 1,
            area.y.max(0) + area.height - 1,
        ),
        Source::PipeWire { fd, node, crop, .. } => {
            let mut chain = format!("pipewiresrc fd={} path={node} do-timestamp=true keepalive-time=1000 always-copy=true ! videoconvert ! videorate ! video/x-raw,framerate={fps}/1", fd.as_raw_fd());
            if let Some(crop) = crop {
                chain.push_str(&format!(
                    " ! videoscale ! video/x-raw,width={},height={},pixel-aspect-ratio=1/1 ! videocrop left={} top={} right={} bottom={}",
                    crop.scale_to.0, crop.scale_to.1, crop.left, crop.top, crop.right, crop.bottom
                ));
            }
            chain
        }
    };
    let video_encoder = if mp4 {
        encoders.h264(bitrate, key_frames, true).ok_or("No H.264 encoder")?
    } else {
        format!("vp8enc deadline=1 cpu-used=8 end-usage=cbr target-bitrate={bitrate} keyframe-max-dist={key_frames} threads=4")
    };
    let muxer = if mp4 {
        format!("mp4mux name=mux fragment-duration={} streamable=true", super::FRAGMENT_SECONDS * 1000)
    } else {
        "webmmux name=mux streamable=true".to_string()
    };
    let mut description = format!(
        "{video_source} ! videoscale ! video/x-raw,format=I420,width={width},height={height},pixel-aspect-ratio=1/1 ! identity name=frames ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=2000000000 ! {video_encoder} ! queue ! {muxer} ! appsink name=sink sync=false"
    );
    if options.has_audio() {
        let raw = format!("audioconvert ! audioresample ! audio/x-raw,format=F32LE,rate={},channels=2", super::SAMPLE_RATE);
        let audio_encoder = match (mp4, encoders.aac) {
            (true, Some(aac)) => gst_linux::aac_description(aac),
            // MP4 takes Opus too, when there's no AAC encoder.
            (true, None) | (false, _) if encoders.opus => format!("opusenc bitrate={}", super::AUDIO_BITRATE),
            _ => String::new(),
        };
        if !audio_encoder.is_empty() {
            description.push_str(&format!(" audiomixer name=amix ! audioconvert ! {audio_encoder} ! queue ! mux."));
            if options.system_audio {
                description.push_str(&format!(" pulsesrc device=@DEFAULT_MONITOR@ do-timestamp=true provide-clock=false ! {raw} ! queue ! amix."));
            }
            if let Some(microphone) = &options.microphone {
                let device = format!("device={} ", quoted(microphone));
                description.push_str(&format!(" pulsesrc {device}do-timestamp=true provide-clock=false ! {raw} ! volume name=micvolume ! queue ! amix."));
            }
        } else {
            log::warn!("No audio encoder: recording without sound");
        }
    }
    Ok(description)
}

/// Counts frames, starts the clock at the first and keeps it as the still.
fn watch_frames(pipeline: &gst::Pipeline, shared: &Arc<Shared>, width: u32, height: u32) -> Result<(), String> {
    let identity = pipeline.by_name("frames").ok_or("No frame counter")?;
    let pad = identity.static_pad("src").ok_or("No frame counter pad")?;
    let shared = shared.clone();
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(gst::PadProbeData::Buffer(buffer)) = &info.data {
            if shared.frames.fetch_add(1, Ordering::SeqCst) == 0 {
                shared.clock.lock().unwrap().start(shared.now());
                if let Ok(map) = buffer.map_readable() {
                    *shared.first_frame.lock().unwrap() = gst_linux::i420_to_rgba(map.as_slice(), width, height);
                }
            }
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

/// Appends what the muxer hands over to the file; every byte of it is
/// final.
fn write_output(pipeline: &gst::Pipeline, shared: &Arc<Shared>) -> Result<(), String> {
    let sink = pipeline.by_name("sink").ok_or("No sink")?.downcast::<gst_app::AppSink>().map_err(|_| "Not an appsink".to_string())?;
    let writer = shared.clone();
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                // An appsink can't seek, so a streamable muxer only ever
                // appends (a buffer's offset isn't a byte position here).
                let mut file = writer.file.lock().unwrap();
                let Some(file) = file.as_mut() else { return Err(gst::FlowError::Flushing) };
                if let Err(error) = file.write_all(map.as_slice()) {
                    writer.progress.end(t!("The recording failed: {0}", error.to_string()));
                    return Err(gst::FlowError::Error);
                }
                let count = map.size() as u64;
                writer.written.fetch_add(count, Ordering::SeqCst);
                writer.progress.add_final_bytes(count);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Ok(())
}

/// Errors and the end of the stream, from GStreamer's bus.
fn watch_bus(pipeline: &gst::Pipeline, shared: &Arc<Shared>) {
    let Some(bus) = pipeline.bus() else { return };
    let shared = shared.clone();
    let _ = std::thread::Builder::new().name("recording-bus".into()).spawn(move || loop {
        let Some(message) = bus.timed_pop_filtered(gst::ClockTime::from_mseconds(250), &[gst::MessageType::Eos, gst::MessageType::Error]) else {
            if shared.done.lock().unwrap().is_some() {
                return;
            }
            continue;
        };
        match message.view() {
            gst::MessageView::Eos(_) => {
                if !shared.finishing.load(Ordering::SeqCst) {
                    // The stream ended by itself: the portal's monitor or
                    // window went away.
                    shared.progress.end(t!("The window being recorded closed."));
                }
                shared.set_done(Ok(()));
                return;
            }
            gst::MessageView::Error(error) => {
                let text = error.error().to_string();
                log::warn!("Recording failed: {text} ({:?})", error.debug());
                if !shared.finishing.load(Ordering::SeqCst) {
                    shared.progress.end(t!("The recording failed: {0}", text.clone()));
                }
                shared.set_done(Err(text));
                return;
            }
            _ => {}
        }
    });
}

impl Recorder for LinuxRecorder {
    fn pause(&self) {
        self.shared.clock.lock().unwrap().pause(self.shared.now());
        if let Some(gate) = &self.gate {
            gate.lock().unwrap().pause(self.running_time());
            return;
        }
        // A paused pipeline's running time stands still, so the file has
        // no gap.
        let _ = self.pipeline.set_state(gst::State::Paused);
    }

    fn resume(&self) {
        self.shared.clock.lock().unwrap().resume(self.shared.now());
        if let Some(gate) = &self.gate {
            gate.lock().unwrap().resume(self.running_time());
            if let Some(pad) = &self.video_pad {
                // GstForceKeyUnit, upstream: the encoder starts a new GOP.
                let structure = gst::Structure::builder("GstForceKeyUnit").field("all-headers", true).build();
                pad.push_event(gst::event::CustomUpstream::new(structure));
            }
            return;
        }
        let _ = self.pipeline.set_state(gst::State::Playing);
    }

    fn elapsed(&self) -> f64 {
        self.shared.clock.lock().unwrap().elapsed(self.shared.now())
    }

    fn set_microphone_muted(&self, muted: bool) {
        if let Some(volume) = &self.microphone_volume {
            volume.set_property("mute", muted);
        }
    }

    fn finish(&self) -> Result<f64, String> {
        self.shared.finishing.store(true, Ordering::SeqCst);
        let duration = self.elapsed();
        if self.pipeline.current_state() == gst::State::Paused {
            let _ = self.pipeline.set_state(gst::State::Playing);
        }
        self.pipeline.send_event(gst::event::Eos::new());
        let result = {
            let done = self.shared.done.lock().unwrap();
            let (done, _) = self.shared.done_signal.wait_timeout_while(done, FINISH_TIMEOUT, |done| done.is_none()).unwrap();
            done.clone()
        };
        let _ = self.pipeline.set_state(gst::State::Null);
        self.close_portal();
        if let Some(file) = self.shared.file.lock().unwrap().take() {
            file.sync_all().map_err(|error| error.to_string())?;
        }
        if self.shared.frames.load(Ordering::SeqCst) == 0 || self.shared.written.load(Ordering::SeqCst) == 0 {
            let _ = std::fs::remove_file(&self.path);
            return Err(t!("no frames were recorded"));
        }
        match result {
            Some(Err(error)) => Err(error),
            // No end of stream in time: what's written is kept.
            None => {
                log::warn!("The recording's last fragment didn't come in time");
                Ok(duration)
            }
            Some(Ok(())) => Ok(duration),
        }
    }

    fn discard(&self) {
        self.shared.finishing.store(true, Ordering::SeqCst);
        // Ended first, as on Stop: pipewiresrc set to Null while it streams
        // can deadlock (PipeWire 1.6, GStreamer 1.28: its loop thread waits
        // on the lock the stopping thread holds), and Cancel and Restart
        // never came back.
        if self.pipeline.current_state() == gst::State::Paused {
            let _ = self.pipeline.set_state(gst::State::Playing);
        }
        self.pipeline.send_event(gst::event::Eos::new());
        {
            let done = self.shared.done.lock().unwrap();
            let _ = self.shared.done_signal.wait_timeout_while(done, DISCARD_TIMEOUT, |done| done.is_none()).unwrap();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
        self.close_portal();
        self.shared.file.lock().unwrap().take();
        let _ = std::fs::remove_file(&self.path);
    }

    fn first_frame(&self) -> Option<image::RgbaImage> {
        self.shared.first_frame.lock().unwrap().clone()
    }
}

impl LinuxRecorder {
    fn running_time(&self) -> u64 {
        self.pipeline.current_running_time().map_or(0, gst::ClockTime::nseconds)
    }

    fn close_portal(&self) {
        if let Some(portal) = self.portal.lock().unwrap().take() {
            let _ = crate::linux::block_on(async move { portal.session.close().await });
        }
    }
}

impl Drop for LinuxRecorder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

// MARK: - The ScreenCast portal

/// Asks the portal for a stream (a monitor, or with `Target::Portal`
/// whatever the user picks), with the restore token of the last one.
fn open_portal(request: &Request) -> Result<(Source, PortalStream), String> {
    use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType, StartCastOptions};
    use ashpd::desktop::PersistMode;

    let token_path = request.state_folder.join(RESTORE_TOKEN_FILE);
    let token = std::fs::read_to_string(&token_path).ok().map(|token| token.trim().to_string()).filter(|token| !token.is_empty());
    let shows_cursor = request.options.shows_cursor;
    let sources = if request.target == Target::Portal { SourceType::MONITOR | SourceType::WINDOW } else { SourceType::MONITOR };
    let opened = wait_on_portal(async move {
        let proxy = Screencast::new().await.map_err(|error| error.to_string())?;
        let cursors = proxy.available_cursor_modes().await.unwrap_or(CursorMode::HIDDEN);
        let cursor = if shows_cursor && cursors.contains(CursorMode::EMBEDDED) { CursorMode::EMBEDDED } else { CursorMode::HIDDEN };
        let session = proxy.create_session(Default::default()).await.map_err(|error| error.to_string())?;
        let mut options = SelectSourcesOptions::default().set_cursor_mode(cursor).set_sources(sources).set_multiple(false).set_persist_mode(PersistMode::ExplicitlyRevoked);
        if let Some(token) = token.as_deref() {
            options = options.set_restore_token(token);
        }
        proxy.select_sources(&session, options).await.map_err(|error| error.to_string())?;
        let streams = proxy
            .start(&session, None, StartCastOptions::default())
            .await
            .map_err(|error| error.to_string())?
            .response()
            .map_err(|error| match error {
                ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => t!("The recording was cancelled."),
                other => other.to_string(),
            })?;
        let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.map_err(|error| error.to_string())?;
        let found: Vec<StreamInfo> = streams.streams().iter().map(|stream| (stream.pipe_wire_node_id(), stream.position(), stream.size())).collect();
        Ok::<_, String>((session, fd, found, streams.restore_token().map(str::to_string)))
    })??;
    let (session, fd, streams, new_token) = opened;
    if let Some(token) = new_token {
        let _ = std::fs::create_dir_all(&request.state_folder);
        let _ = std::fs::write(&token_path, token);
    }
    let Some(&(node, position, size)) = streams.first() else { return Err("The portal gave no stream".into()) };
    let crop = match (&request.target, request.target.monitor()) {
        (Target::Area { area, .. } | Target::Window { frame: area, .. }, Some(monitor)) => {
            let logical = monitor.logical.unwrap_or(monitor.frame);
            if stream_is_monitor(position, size, logical, streams.len()) {
                crop_for(*area, monitor.frame)
            } else {
                // Another monitor than the area's (the user picked it, or
                // the restore token remembered it): all of it is recorded.
                log::warn!("The portal's stream isn't the area's monitor; recording all of it");
                None
            }
        }
        _ => None,
    };
    let size = size.map_or((1920, 1080), |(width, height)| (width.max(2) as u32, height.max(2) as u32));
    Ok((Source::PipeWire { fd, node, crop, size }, PortalStream { session }))
}

/// A portal stream: its PipeWire node, logical position and size.
type StreamInfo = (u32, Option<(i32, i32)>, Option<(i32, i32)>);

/// Runs a portal call that waits for the user, from a blocking thread.
fn wait_on_portal<T: Send + 'static>(future: impl std::future::Future<Output = T> + Send + 'static) -> Result<T, String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    tauri::async_runtime::spawn(async move {
        let result = crate::linux::on_portal_runtime(future).await;
        let _ = sender.send(result);
    });
    receiver.recv_timeout(PORTAL_TIMEOUT).ok().flatten().ok_or_else(|| "The screen cast portal didn't answer".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pause_gate_drops_the_paused_stretch_and_closes_the_gap() {
        const S: u64 = 1_000_000_000;
        let mut gate = PauseGate::default();
        assert_eq!(gate.shift(S, true, false), Some(0));
        gate.pause(2 * S);
        // Encoded before the pause, arriving after it: kept.
        assert_eq!(gate.shift(2 * S - 1, false, true), Some(0));
        assert_eq!(gate.shift(3 * S, false, true), None);
        gate.resume(5 * S);
        // Audio goes on at once, 3 s earlier.
        assert_eq!(gate.shift(5 * S, false, true), Some(3 * S));
        // Video waits for a key frame.
        assert_eq!(gate.shift(5 * S, true, false), None);
        assert_eq!(gate.shift(5 * S + 10, true, true), Some(3 * S));
        assert_eq!(gate.shift(5 * S + 20, true, false), Some(3 * S));
        // Late buffers from inside the pause still go.
        assert_eq!(gate.shift(4 * S, true, true), None);
        // A second pause adds up.
        gate.pause(6 * S);
        gate.resume(7 * S);
        assert_eq!(gate.shift(8 * S, false, true), Some(4 * S));
        // Resume without a pause does nothing.
        gate.resume(9 * S);
        assert_eq!(gate.windows.len(), 2);
    }

    #[test]
    fn crops_an_area_of_its_monitor() {
        let frame = Area { x: 1920, y: 0, width: 2560, height: 1440 };
        let crop = crop_for(Area { x: 2020, y: 100, width: 800, height: 600 }, frame).unwrap();
        assert_eq!(crop, Crop { scale_to: (2560, 1440), left: 100, top: 100, right: 1660, bottom: 740 });
        // Clipped to the monitor.
        let edge = crop_for(Area { x: 1800, y: -10, width: 300, height: 300 }, frame).unwrap();
        assert_eq!((edge.left, edge.top, edge.right, edge.bottom), (0, 0, 2380, 1150));
        assert!(crop_for(Area { x: 0, y: 0, width: 100, height: 100 }, frame).is_none());
    }

    /// Records 3 seconds of the X11 screen (`DISPLAY` must be set): run
    /// with `cargo test records_the_x11_screen -- --ignored`.
    #[test]
    #[ignore]
    fn records_the_x11_screen() {
        let folder = std::env::temp_dir().join(format!("aktar-recording-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let extension = capabilities().extension;
        let path = folder.join(format!("test.{extension}"));
        let progress = Arc::new(Progress::default());
        let monitor = super::super::Monitor { frame: Area { x: 0, y: 0, width: 1024, height: 768 }, scale: 1.0, logical: None };
        let options = super::super::RecordingSettings { microphone: std::env::var("AKTAR_TEST_MICROPHONE").ok(), ..Default::default() }.options();
        let request = Request {
            target: Target::Area { monitor, area: Area { x: 10, y: 20, width: 641, height: 481 } },
            options,
            path: path.clone(),
            progress: progress.clone(),
            state_folder: folder.clone(),
        };
        let recorder = start(request).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        recorder.pause();
        std::thread::sleep(Duration::from_millis(1000));
        recorder.resume();
        std::thread::sleep(Duration::from_millis(1500));
        let sent_while_recording = progress.final_bytes();
        let duration = recorder.finish().unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        eprintln!("{extension}: {duration:.2} s, {size} bytes, {sent_while_recording} final while recording");
        assert!((2.5..3.8).contains(&duration), "{duration}");
        assert_eq!(progress.final_bytes(), size);
        assert!(sent_while_recording > 0 && sent_while_recording <= size);
        let still = recorder.first_frame().unwrap();
        assert_eq!((still.width(), still.height()), (640, 480));
        if extension == "mp4" {
            let (video, audio) = crate::media_processing::probe(&path).unwrap();
            eprintln!("codecs: {video:?} {audio:?}");
            assert_eq!(video, vec!["avc1".to_string()]);
        }
        if std::env::var_os("AKTAR_KEEP_RECORDING").is_none() {
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    #[test]
    fn matches_a_stream_to_its_monitor() {
        let logical = Area { x: 1280, y: 0, width: 1280, height: 720 };
        assert!(stream_is_monitor(Some((1280, 0)), Some((1280, 720)), logical, 2));
        assert!(!stream_is_monitor(Some((0, 0)), Some((1280, 720)), logical, 2));
        assert!(stream_is_monitor(None, Some((1280, 720)), logical, 1));
        assert!(!stream_is_monitor(None, Some((1280, 720)), logical, 2));
        assert!(!stream_is_monitor(None, None, logical, 1));
    }
}
