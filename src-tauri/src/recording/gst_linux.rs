//! What the Linux recorder and the Linux video conversion share: GStreamer
//! itself, and which encoders it has (the Mac repo's
//! docs/screen-recording.md, "Decisions" 1: VA-API, then x264, then
//! OpenH264 for H.264; without one, WebM with VP8 and Opus).

use std::sync::OnceLock;

use gstreamer as gst;
use gstreamer::prelude::*;

/// Starts GStreamer once; false when it can't start.
pub fn init() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| match gst::init() {
        Ok(()) => true,
        Err(error) => {
            log::warn!("GStreamer didn't start: {error}");
            false
        }
    })
}

/// An H.264 encoder GStreamer has, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Encoder {
    /// VA-API, the `va` plugin (GStreamer 1.22 and later).
    Va,
    /// VA-API, the older `vaapi` plugin.
    Vaapi,
    X264,
    OpenH264,
}

/// An AAC encoder, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AacEncoder {
    Fdk,
    Libav,
    VoAac,
}

/// What this machine's GStreamer can record and convert with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoders {
    pub h264: Option<H264Encoder>,
    pub aac: Option<AacEncoder>,
    pub vp8: bool,
    pub opus: bool,
    pub mp4mux: bool,
    pub webmmux: bool,
    /// `h264parse` (plugins-bad): x264 does without it, the others don't.
    pub h264parse: bool,
}

fn has(name: &str) -> bool {
    gst::ElementFactory::find(name).is_some()
}

/// A hardware encoder is only real when it opens its device.
fn opens(name: &str) -> bool {
    let Ok(element) = gst::ElementFactory::make(name).build() else { return false };
    let ready = element.set_state(gst::State::Ready).is_ok();
    let _ = element.set_state(gst::State::Null);
    ready
}

/// Looks once (opening a VA-API device takes a moment).
pub fn encoders() -> Encoders {
    static FOUND: OnceLock<Encoders> = OnceLock::new();
    *FOUND.get_or_init(|| {
        if !init() {
            return Encoders { h264: None, aac: None, vp8: false, opus: false, mp4mux: false, webmmux: false, h264parse: false };
        }
        let h264 = if has("vah264enc") && opens("vah264enc") {
            Some(H264Encoder::Va)
        } else if has("vaapih264enc") && opens("vaapih264enc") {
            Some(H264Encoder::Vaapi)
        } else if has("x264enc") {
            Some(H264Encoder::X264)
        } else if has("openh264enc") {
            Some(H264Encoder::OpenH264)
        } else {
            None
        };
        let aac = if has("fdkaacenc") {
            Some(AacEncoder::Fdk)
        } else if has("avenc_aac") {
            Some(AacEncoder::Libav)
        } else if has("voaacenc") {
            Some(AacEncoder::VoAac)
        } else {
            None
        };
        let found = Encoders { h264, aac, vp8: has("vp8enc"), opus: has("opusenc"), mp4mux: has("mp4mux"), webmmux: has("webmmux"), h264parse: has("h264parse") };
        log::info!("GStreamer encoders: {found:?}");
        found
    })
}

impl Encoders {
    /// MP4 needs an H.264 encoder and the MP4 muxer.
    pub fn records_mp4(&self) -> bool {
        self.mp4mux && (self.h264 == Some(H264Encoder::X264) || (self.h264.is_some() && self.h264parse))
    }

    pub fn records_webm(&self) -> bool {
        self.vp8 && self.webmmux
    }

    /// The H.264 encoder's part of a pipeline (`h264_description`).
    pub fn h264(&self, bitrate: u32, key_frames: u32, realtime: bool) -> Option<String> {
        Some(h264_description(self.h264?, bitrate, key_frames, realtime, self.h264parse))
    }
}

/// The H.264 encoder's part of a pipeline description, at `bitrate` bits
/// per second with a key frame every `key_frames` frames, then parsed for
/// the MP4 muxer (x264 hands it over as the muxer wants it when there's no
/// `h264parse`). `realtime` for recording, else a slower, better preset.
pub fn h264_description(encoder: H264Encoder, bitrate: u32, key_frames: u32, realtime: bool, parse: bool) -> String {
    let kbps = (bitrate / 1000).max(1);
    let encode = match encoder {
        H264Encoder::Va => format!("vah264enc bitrate={kbps} key-int-max={key_frames} rate-control=cbr"),
        H264Encoder::Vaapi => format!("vaapih264enc bitrate={kbps} keyframe-period={key_frames} rate-control=cbr"),
        H264Encoder::X264 => {
            let preset = if realtime { "veryfast tune=zerolatency" } else { "faster" };
            format!("x264enc bitrate={kbps} key-int-max={key_frames} speed-preset={preset}")
        }
        H264Encoder::OpenH264 => format!("openh264enc bitrate={bitrate} gop-size={key_frames} rate-control=bitrate"),
    };
    let parser = if parse { "h264parse ! " } else { "" };
    // A capsfilter by name: bare caps can't end a bin's description.
    format!("{encode} ! {parser}capsfilter caps=video/x-h264,stream-format=avc,alignment=au")
}

/// The AAC encoder's part, 128 kbit/s, parsed for the MP4 muxer.
pub fn aac_description(encoder: AacEncoder) -> String {
    let bitrate = super::AUDIO_BITRATE;
    let encode = match encoder {
        AacEncoder::Fdk => format!("fdkaacenc bitrate={bitrate}"),
        AacEncoder::Libav => format!("avenc_aac bitrate={bitrate}"),
        AacEncoder::VoAac => format!("voaacenc bitrate={bitrate}"),
    };
    format!("{encode} ! aacparse")
}

/// Quotes a value for a pipeline description.
pub fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// I420 (planar Y, then U and V at half size) to RGBA, BT.601 limited
/// range, as the recorder's first frame.
pub fn i420_to_rgba(data: &[u8], width: u32, height: u32) -> Option<image::RgbaImage> {
    let (w, h) = (width as usize, height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let y_size = w * h;
    if data.len() < y_size + 2 * cw * ch {
        return None;
    }
    let (luma, chroma) = data.split_at(y_size);
    let (u_plane, v_plane) = chroma.split_at(cw * ch);
    let mut image = image::RgbaImage::new(width, height);
    for (index, pixel) in image.pixels_mut().enumerate() {
        let (x, y) = (index % w, index / w);
        let c = (y / 2) * cw + x / 2;
        let luma = (f32::from(luma[index]) - 16.0) * 1.164;
        let (u, v) = (f32::from(u_plane[c]) - 128.0, f32::from(v_plane[c]) - 128.0);
        let clamp = |value: f32| value.round().clamp(0.0, 255.0) as u8;
        *pixel = image::Rgba([clamp(luma + 1.596 * v), clamp(luma - 0.392 * u - 0.813 * v), clamp(luma + 2.017 * u), 255]);
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_encoders() {
        assert_eq!(
            h264_description(H264Encoder::X264, 8_000_000, 120, true, true),
            "x264enc bitrate=8000 key-int-max=120 speed-preset=veryfast tune=zerolatency ! h264parse ! capsfilter caps=video/x-h264,stream-format=avc,alignment=au"
        );
        assert!(h264_description(H264Encoder::OpenH264, 8_000_000, 60, false, true).starts_with("openh264enc bitrate=8000000 gop-size=60"));
        assert!(h264_description(H264Encoder::X264, 8_000_000, 60, false, false).ends_with("speed-preset=faster ! capsfilter caps=video/x-h264,stream-format=avc,alignment=au"));
        assert_eq!(aac_description(AacEncoder::Libav), "avenc_aac bitrate=128000 ! aacparse");
        assert_eq!(quoted(r#"a "b" \c"#), r#""a \"b\" \\c""#);
    }

    #[test]
    fn converts_i420() {
        // 2 x 2: white luma, neutral chroma.
        let data = [235, 235, 235, 235, 128, 128];
        let image = i420_to_rgba(&data, 2, 2).unwrap();
        assert_eq!(image.get_pixel(1, 1).0, [255, 255, 255, 255]);
        let black = i420_to_rgba(&[16, 16, 16, 16, 128, 128], 2, 2).unwrap();
        assert_eq!(black.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert!(i420_to_rgba(&[0; 5], 2, 2).is_none());
    }
}
