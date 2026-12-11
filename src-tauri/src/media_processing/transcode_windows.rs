//! Windows: remuxing and re-encoding a video with Media Foundation. A
//! Source Reader reads the file (decoding it to NV12 and 16-bit PCM for a
//! re-encode, its own samples for a remux), and a Sink Writer writes the
//! MP4: H.264 at the source's size (at most 4K) and frame rate, High
//! quality's bitrate, AAC at 128 kbit/s. Only the first video and audio
//! tracks are kept.

use std::path::Path;

use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToUInt64};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use super::super::recording::{bitrate, output_size, Codec, Quality, AUDIO_BITRATE, SAMPLE_RATE};

/// Frame rate when the source doesn't say.
const DEFAULT_FRAME_RATE: u32 = 30;

/// Converts `source` to an MP4 at `target`. `remux` copies the streams as
/// they are (they must be H.264 and AAC); otherwise they're decoded and
/// encoded again. `progress` gets 0...1. Fails when Media Foundation
/// can't read the file; `target` is removed then.
pub fn transcode(source: &Path, target: &Path, remux: bool, progress: &(dyn Fn(f64) + Sync)) -> Result<(), String> {
    let result = with_media_foundation(|| run(source, target, remux, progress));
    if result.is_err() {
        let _ = std::fs::remove_file(target);
    }
    result
}

/// Runs `work` with COM and Media Foundation started on this thread (for
/// this call only).
pub(super) fn with_media_foundation<T>(work: impl FnOnce() -> windows::core::Result<T>) -> Result<T, String> {
    // SAFETY: COM and Media Foundation for this call only, balanced below.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let started = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() };
    let result = work().map_err(|error| error.to_string());
    // SAFETY: balancing the calls above.
    unsafe {
        if started {
            let _ = MFShutdown();
        }
        if com {
            CoUninitialize();
        }
    }
    result
}

pub(super) fn pack(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

pub(super) fn unpack(value: u64) -> (u32, u32) {
    ((value >> 32) as u32, value as u32)
}

pub(super) fn attributes(count: u32) -> windows::core::Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: out pointer to a local.
    unsafe { MFCreateAttributes(&mut attributes, count)? };
    attributes.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
}

/// A Direct3D 11 device for Media Foundation's decoders, encoders and
/// video processor, or none (then they work in memory).
pub(super) fn device_manager() -> Option<IMFDXGIDeviceManager> {
    let mut device: Option<ID3D11Device> = None;
    // SAFETY: out pointers to locals; the manager keeps the device alive.
    unsafe {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None).ok()?;
        let device = device?;
        if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
            let _ = multithread.SetMultithreadProtected(true);
        }
        let mut token = 0;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager).ok()?;
        let manager = manager?;
        manager.ResetDevice(&device, token).ok()?;
        Some(manager)
    }
}

/// `result` with what was being done in its message.
pub(super) fn with_step<T>(result: windows::core::Result<T>, step: &str) -> windows::core::Result<T> {
    result.map_err(|error| windows::core::Error::new(error.code(), format!("{step}: {}", error.message())))
}

pub(super) fn error(message: &str) -> windows::core::Error {
    windows::core::Error::new(windows::Win32::Foundation::E_FAIL, message)
}

/// The size and frames per second to encode a `width` x `height` video at
/// `frame_rate` (numerator, denominator; 0 when unknown).
pub(super) fn encoding_format(width: u32, height: u32, frame_rate: (u32, u32)) -> ((u32, u32), (u32, u32)) {
    let rate = if frame_rate.0 > 0 && frame_rate.1 > 0 { frame_rate } else { (DEFAULT_FRAME_RATE, 1) };
    (output_size(width, height), rate)
}

/// The whole frames per second of a rate (rounded, at least 1).
pub(super) fn whole_rate(rate: (u32, u32)) -> u32 {
    ((f64::from(rate.0) / f64::from(rate.1.max(1))).round() as u32).max(1)
}

/// The picture's size: the display aperture when the stream has one
/// (HEVC's frame size includes the encoder's padding rows), else the frame
/// size.
pub(super) fn display_size(media: &IMFMediaType) -> windows::core::Result<(u32, u32)> {
    let mut area = MFVideoArea::default();
    // SAFETY: the blob is read into a struct of its own size.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut((&mut area as *mut MFVideoArea).cast::<u8>(), std::mem::size_of::<MFVideoArea>());
        if media.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok() && area.Area.cx > 1 && area.Area.cy > 1 {
            return Ok((area.Area.cx as u32, area.Area.cy as u32));
        }
        Ok(unpack(media.GetUINT64(&MF_MT_FRAME_SIZE)?))
    }
}

/// The first video and audio streams of a Source Reader.
pub(super) fn find_streams(reader: &IMFSourceReader) -> (Option<u32>, Option<u32>) {
    let (mut video, mut audio) = (None, None);
    let mut index = 0;
    // SAFETY: asking the reader about its streams until there are no more.
    unsafe {
        while let Ok(media) = reader.GetNativeMediaType(index, 0) {
            match media.GetGUID(&MF_MT_MAJOR_TYPE) {
                Ok(major) if major == MFMediaType_Video && video.is_none() => video = Some(index),
                Ok(major) if major == MFMediaType_Audio && audio.is_none() => audio = Some(index),
                _ => {}
            }
            index += 1;
        }
    }
    (video, audio)
}

pub(super) fn media_type(major: &GUID, subtype: &GUID) -> windows::core::Result<IMFMediaType> {
    // SAFETY: setting attributes on a new media type.
    unsafe {
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        media.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        Ok(media)
    }
}

/// 48 kHz stereo, AAC or the 16-bit PCM it's made from.
pub(super) fn audio_type(aac: bool) -> windows::core::Result<IMFMediaType> {
    let media = media_type(&MFMediaType_Audio, if aac { &MFAudioFormat_AAC } else { &MFAudioFormat_PCM })?;
    // SAFETY: setting attributes on a new media type.
    unsafe {
        media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        if aac {
            media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_BITRATE / 8)?;
            media.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        } else {
            media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * 4)?;
        }
        Ok(media)
    }
}

/// A Source Reader and Sink Writer set up for one conversion: the first
/// video stream and (if any) the first audio stream, decoded to NV12 and
/// 16-bit PCM at 48 kHz for a re-encode, as they are for a remux.
pub(super) struct Pipeline {
    pub reader: IMFSourceReader,
    pub writer: IMFSinkWriter,
    pub video: u32,
    pub video_out: u32,
    /// (reader stream, writer stream).
    pub audio: Option<(u32, u32)>,
    /// 100 ns units, 0 when unknown.
    pub duration: u64,
    /// The source's frames per second (numerator, denominator).
    pub frame_rate: (u32, u32),
}

/// The source's length in 100 ns units, 0 when it doesn't say.
pub(super) fn duration_of(reader: &IMFSourceReader) -> u64 {
    // SAFETY: reading one attribute of the reader's source.
    unsafe {
        reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|mut value| {
                let duration = PropVariantToUInt64(&value).ok();
                let _ = PropVariantClear(&mut value);
                duration
            })
            .unwrap_or(0)
    }
}

pub(super) fn open(source: &Path, target: &Path, remux: bool) -> windows::core::Result<Pipeline> {
    // SAFETY: Media Foundation calls with media types built here.
    unsafe {
        // Decoding and encoding on the GPU when there is one (some
        // decoders, like the VP8 and VP9 ones, hand out only empty samples
        // without a Direct3D device).
        let manager = if remux { None } else { device_manager() };
        let settings = attributes(3)?;
        settings.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        if let Some(manager) = &manager {
            settings.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, manager)?;
        }
        if !remux {
            // Decoding to NV12 at the size asked for (scaling when needed).
            settings.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        }
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), &settings)?;
        let duration = duration_of(&reader);
        let (Some(video), audio) = find_streams(&reader) else { return Err(error("No video track")) };
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(video, true)?;
        if let Some(audio) = audio {
            reader.SetStreamSelection(audio, true)?;
        }

        let options = attributes(3)?;
        options.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        options.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        if let Some(manager) = &manager {
            options.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, manager)?;
        }
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(target.as_os_str()), None, &options)?;

        let native = reader.GetNativeMediaType(video, 0)?;
        let (width, height) = display_size(&native)?;
        let frame_rate = native.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).unwrap_or((0, 0));
        log::debug!("Transcoding {width}x{height} at {}/{} fps, remux {remux}", frame_rate.0, frame_rate.1);
        let video_out = if remux {
            writer.AddStream(&native)?
        } else {
            let (size, rate) = encoding_format(width, height, frame_rate);
            let decoded = media_type(&MFMediaType_Video, &MFVideoFormat_NV12)?;
            // Only the format and size: a frame rate or interlace mode
            // asked for here makes the video processor convert to it.
            decoded.SetUINT64(&MF_MT_FRAME_SIZE, pack(size.0, size.1))?;
            with_step(reader.SetCurrentMediaType(video, None, &decoded), "decoding the video")?;
            let encoded = media_type(&MFMediaType_Video, &MFVideoFormat_H264)?;
            encoded.SetUINT64(&MF_MT_FRAME_SIZE, pack(size.0, size.1))?;
            encoded.SetUINT64(&MF_MT_FRAME_RATE, pack(rate.0, rate.1))?;
            encoded.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            encoded.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            encoded.SetUINT32(&MF_MT_AVG_BITRATE, bitrate(size.0, size.1, whole_rate(rate), Quality::High, Codec::H264))?;
            encoded.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            let stream = writer.AddStream(&encoded)?;
            // Matroska says its frames may be interlaced; asking the
            // processor for progressive frames drops every other one, so
            // they're passed on as they are and called progressive.
            let input = MFCreateMediaType()?;
            reader.GetCurrentMediaType(video)?.CopyAllItems(&input)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            with_step(writer.SetInputMediaType(stream, &input, None), "encoding the video")?;
            stream
        };
        let audio = match audio {
            Some(audio) if remux => Some((audio, writer.AddStream(&reader.GetNativeMediaType(audio, 0)?)?)),
            Some(audio) => {
                reader.SetCurrentMediaType(audio, None, &audio_type(false)?)?;
                let stream = writer.AddStream(&audio_type(true)?)?;
                writer.SetInputMediaType(stream, &reader.GetCurrentMediaType(audio)?, None)?;
                Some((audio, stream))
            }
            None => None,
        };
        with_step(writer.BeginWriting(), "starting")?;
        Ok(Pipeline { reader, writer, video, video_out, audio, duration, frame_rate })
    }
}

fn run(source: &Path, target: &Path, remux: bool, progress: &(dyn Fn(f64) + Sync)) -> windows::core::Result<()> {
    let Pipeline { reader, writer, video, video_out, audio: audio_out, duration, .. } = open(source, target, remux)?;
    // SAFETY: samples go from the reader straight to the writer.
    unsafe {
        let mut open = 1 + usize::from(audio_out.is_some());
        let mut last_progress = -1.0;
        let mut frames = 0usize;
        while open > 0 {
            let mut index = 0;
            let mut flags = 0;
            let mut time = 0;
            let mut sample = None;
            with_step(
                reader.ReadSample(MF_SOURCE_READER_ANY_STREAM.0 as u32, 0, Some(&mut index), Some(&mut flags), Some(&mut time), Some(&mut sample)),
                "reading",
            )?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err(error("The file couldn't be read"));
            }
            let out = if index == video {
                video_out
            } else if let Some((_, stream)) = audio_out.filter(|(audio, _)| *audio == index) {
                stream
            } else {
                continue;
            };
            if flags & MF_SOURCE_READERF_STREAMTICK.0 as u32 != 0 {
                writer.SendStreamTick(out, time)?;
            }
            // The VP8 and VP9 decoders start with an empty sample, which the
            // writer refuses.
            if let Some(sample) = sample.filter(|sample| sample.GetTotalLength().is_ok_and(|length| length > 0)) {
                if index == video {
                    frames += 1;
                    let _ = sample.SetUINT32(&MFSampleExtension_Interlaced, 0);
                }
                with_step(writer.WriteSample(out, &sample), "writing")?;
                if index == video && duration > 0 {
                    let fraction = (time.max(0) as f64 / duration as f64).clamp(0.0, 1.0);
                    if fraction - last_progress >= 0.01 {
                        last_progress = fraction;
                        progress(fraction);
                    }
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                open -= 1;
            }
        }
        log::debug!("Transcoded {frames} video samples");
        with_step(writer.Finalize(), "finishing")?;
        progress(1.0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_sizes_and_rates() {
        assert_eq!(unpack(pack(1920, 1080)), (1920, 1080));
        assert_eq!(pack(30, 1), (30 << 32) | 1);
    }

    #[test]
    fn encodes_at_the_source_size_up_to_4k() {
        assert_eq!(encoding_format(1920, 1080, (60, 1)), ((1920, 1080), (60, 1)));
        assert_eq!(encoding_format(5120, 2880, (30000, 1001)), ((3840, 2160), (30000, 1001)));
        assert_eq!(encoding_format(1001, 501, (0, 0)), ((1000, 500), (30, 1)));
    }

    #[test]
    fn rounds_frame_rates() {
        assert_eq!(whole_rate((30000, 1001)), 30);
        assert_eq!(whole_rate((60, 1)), 60);
        assert_eq!(whole_rate((0, 0)), 1);
    }
}
