//! Video conversion on Linux (the Mac repo's docs/screen-recording.md,
//! part 3): GStreamer, with the H.264 and AAC encoders the recorder uses
//! (`recording::gst_linux`). A remux moves the parsed H.264 and AAC
//! streams into an MP4 as they are (`parsebin`); a re-encode decodes
//! whatever the system can (`decodebin`) and encodes H.264 at the
//! source's size (at most 4K) and "High" quality, with AAC sound. Without
//! an encoder it fails, and the caller keeps the original.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;

use crate::recording::gst_linux::{self, quoted};
use crate::recording::{self, Codec, Quality};

pub fn transcode(source: &Path, target: &Path, remux: bool, progress: &(dyn Fn(f64) + Sync)) -> Result<(), String> {
    if !gst_linux::init() {
        return Err("GStreamer isn't available".into());
    }
    let encoders = gst_linux::encoders();
    if !remux && !encoders.records_mp4() {
        return Err(crate::t!("Install an H.264 encoder for MP4"));
    }
    let source_text = source.to_str().ok_or("The file's path isn't UTF-8")?;
    let target_text = target.to_str().ok_or("The file's path isn't UTF-8")?;
    let reader = if remux { "parsebin" } else { "decodebin" };
    let description = format!("filesrc location={} ! {reader} name=input mp4mux name=mux faststart=true ! filesink location={}", quoted(source_text), quoted(target_text));
    let pipeline = gst::parse_launch(&description)
        .map_err(|error| error.to_string())?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "Not a pipeline".to_string())?;
    let input = pipeline.by_name("input").ok_or("No input")?;
    let mux = pipeline.by_name("mux").ok_or("No muxer")?;
    let failure: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let linking = (pipeline.downgrade(), mux.downgrade(), failure.clone());
    input.connect_pad_added(move |_, pad| {
        let (Some(pipeline), Some(mux)) = (linking.0.upgrade(), linking.1.upgrade()) else { return };
        if let Err(error) = link_stream(&pipeline, &mux, pad, remux, &encoders) {
            log::warn!("Conversion: {error}");
            *linking.2.lock().unwrap() = Some(error);
        }
    });
    pipeline.set_state(gst::State::Playing).map_err(|_| "The conversion couldn't start".to_string())?;
    let result = wait(&pipeline, progress);
    let _ = pipeline.set_state(gst::State::Null);
    if let Some(error) = failure.lock().unwrap().take() {
        return Err(error);
    }
    result
}

/// Links one of the input's streams to the muxer: H.264 and AAC as they
/// are (remux), or decoded video and sound through the encoders.
fn link_stream(pipeline: &gst::Pipeline, mux: &gst::Element, pad: &gst::Pad, remux: bool, encoders: &gst_linux::Encoders) -> Result<(), String> {
    let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
    let Some(structure) = caps.structure(0) else { return Ok(()) };
    let name = structure.name().to_string();
    let chain = if remux {
        match name.as_str() {
            // From a MOV, H.264 is already as MP4 wants it; h264parse
            // (plugins-bad) only checks it when it's there.
            "video/x-h264" if encoders.h264parse => "queue ! h264parse ! capsfilter caps=video/x-h264,stream-format=avc,alignment=au".to_string(),
            "video/x-h264" => "queue".to_string(),
            "audio/mpeg" => "queue ! aacparse".to_string(),
            // Anything else (a timecode or text track) stays behind.
            _ => return Ok(()),
        }
    } else if name == "video/x-raw" {
        let width = structure.get::<i32>("width").unwrap_or(1920).max(2) as u32;
        let height = structure.get::<i32>("height").unwrap_or(1080).max(2) as u32;
        let fps = structure.get::<gst::Fraction>("framerate").ok().filter(|rate| rate.numer() > 0 && rate.denom() > 0).map_or(30, |rate| (rate.numer() as f64 / rate.denom() as f64).round().max(1.0) as u32);
        let (width, height) = recording::output_size(width, height);
        let bitrate = recording::bitrate(width, height, fps.min(120), Quality::High, Codec::H264);
        let encoder = encoders.h264(bitrate, fps * recording::FRAGMENT_SECONDS, false).ok_or("No H.264 encoder")?;
        format!("queue ! videoconvert ! videoscale ! video/x-raw,format=I420,width={width},height={height},pixel-aspect-ratio=1/1 ! {encoder}")
    } else if name == "audio/x-raw" {
        let Some(aac) = encoders.aac else { return Err("No AAC encoder".into()) };
        format!("queue ! audioconvert ! audioresample ! {}", gst_linux::aac_description(aac))
    } else {
        return Ok(());
    };
    let bin = gst::parse_bin_from_description(&chain, true).map_err(|error| error.to_string())?;
    pipeline.add(&bin).map_err(|error| error.to_string())?;
    bin.sync_state_with_parent().map_err(|error| error.to_string())?;
    let sink = bin.static_pad("sink").ok_or("No sink pad")?;
    pad.link(&sink).map_err(|error| format!("{error:?}"))?;
    let template = if name.starts_with("video") { "video_%u" } else { "audio_%u" };
    let mux_pad = mux.request_pad_simple(template).ok_or("The muxer took no more streams")?;
    bin.static_pad("src").ok_or("No source pad")?.link(&mux_pad).map_err(|error| format!("{error:?}"))?;
    Ok(())
}

/// Waits for the end, telling how far it got.
fn wait(pipeline: &gst::Pipeline, progress: &(dyn Fn(f64) + Sync)) -> Result<(), String> {
    let bus = pipeline.bus().ok_or("No bus")?;
    loop {
        let message = bus.timed_pop_filtered(gst::ClockTime::from_mseconds(250), &[gst::MessageType::Eos, gst::MessageType::Error]);
        match message.as_ref().map(|message| message.view()) {
            Some(gst::MessageView::Eos(_)) => {
                progress(1.0);
                return Ok(());
            }
            Some(gst::MessageView::Error(error)) => return Err(error.error().to_string()),
            _ => {
                let position = pipeline.query_position::<gst::ClockTime>();
                let duration = pipeline.query_duration::<gst::ClockTime>();
                if let (Some(position), Some(duration)) = (position, duration) {
                    if duration.nseconds() > 0 {
                        progress((position.nseconds() as f64 / duration.nseconds() as f64).clamp(0.0, 1.0));
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a 2 second test video with GStreamer itself; None when the
    /// elements it needs aren't installed.
    fn sample(path: &Path, video: &str, audio: Option<&str>, muxer: &str) -> Option<()> {
        if !gst_linux::init() {
            return None;
        }
        let names = video.split(" ! ").chain(audio.into_iter().flat_map(|audio| audio.split(" ! "))).chain([muxer]).map(|part| part.split(' ').next().unwrap_or_default().to_string()).collect::<Vec<_>>();
        if names.iter().any(|name| !name.contains('/') && gst::ElementFactory::find(name).is_none()) {
            eprintln!("skipped: missing one of {names:?}");
            return None;
        }
        let mut description = format!("videotestsrc num-buffers=60 ! video/x-raw,width=320,height=240,framerate=30/1 ! {video} ! {muxer} name=mux ! filesink location={}", quoted(path.to_str()?));
        if let Some(audio) = audio {
            description.push_str(&format!(" audiotestsrc num-buffers=90 ! {audio} ! mux."));
        }
        let pipeline = gst::parse_launch(&description).ok()?;
        pipeline.set_state(gst::State::Playing).ok()?;
        let bus = pipeline.bus()?;
        let done = bus.timed_pop_filtered(gst::ClockTime::from_seconds(30), &[gst::MessageType::Eos, gst::MessageType::Error]);
        let _ = pipeline.set_state(gst::State::Null);
        matches!(done.as_ref().map(|message| message.view()), Some(gst::MessageView::Eos(_))).then_some(())
    }

    fn folder() -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("aktar-transcode-{}-{}", std::process::id(), uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn remuxes_h264_and_aac_from_a_mov() {
        let folder = folder();
        let source = folder.join("in.mov");
        let encoders = gst_linux::encoders();
        let (Some(h264), Some(aac)) = (encoders.h264, encoders.aac) else {
            eprintln!("skipped: no H.264 or AAC encoder");
            return;
        };
        let video = gst_linux::h264_description(h264, 1_000_000, 30, false, encoders.h264parse);
        if sample(&source, &video, Some(&gst_linux::aac_description(aac)), "qtmux").is_none() {
            return;
        }
        let target = folder.join("out.mp4");
        let last = std::sync::Mutex::new(0.0);
        transcode(&source, &target, true, &|value| *last.lock().unwrap() = value).unwrap();
        assert_eq!(*last.lock().unwrap(), 1.0);
        let (video, audio) = crate::media_processing::probe(&target).unwrap();
        assert_eq!((video, audio), (vec!["avc1".to_string()], vec!["mp4a".to_string()]));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn reencodes_a_webm_to_h264() {
        let folder = folder();
        let source = folder.join("in.webm");
        if sample(&source, "vp8enc deadline=1", Some("audioconvert ! opusenc"), "webmmux").is_none() {
            return;
        }
        let target = folder.join("out.mp4");
        let result = transcode(&source, &target, false, &|_| {});
        let encoders = gst_linux::encoders();
        if !encoders.records_mp4() || encoders.aac.is_none() {
            assert!(result.is_err());
            return;
        }
        result.unwrap();
        let (video, audio) = crate::media_processing::probe(&target).unwrap();
        assert_eq!((video, audio), (vec!["avc1".to_string()], vec!["mp4a".to_string()]));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
